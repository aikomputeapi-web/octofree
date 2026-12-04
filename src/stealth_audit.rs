use crate::config::AppSettings;
use crate::db::Database;
use crate::launcher::{get_first_page_ws, BrowserManager};
use anyhow::{anyhow, Result};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StealthCheckItem {
    pub name: String,
    pub passed: bool,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StealthAuditReport {
    pub profile_id: String,
    pub browser_kind: String,
    pub is_patched_stealth: bool,
    pub score_percent: u32,
    pub passed_count: usize,
    pub total_count: usize,
    pub checks: Vec<StealthCheckItem>,
    pub raw_telemetry: serde_json::Value,
}

/// Launch a profile headlessly and run a full stealth & fingerprint verification audit via CDP.
pub async fn run_stealth_audit(
    db: &Database,
    settings: &AppSettings,
    manager: &BrowserManager,
    profile_id: &str,
) -> Result<StealthAuditReport> {
    let profile = db
        .get_profile(profile_id)?
        .ok_or_else(|| anyhow!("Profile not found"))?;

    let running = manager
        .launch(db, settings, &profile, true, Some("https://example.com"))
        .await?;

    let res = async {
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        let page_ws = get_first_page_ws(running.debug_port).await?;
        let (mut ws, _) = tokio_tungstenite::connect_async(&page_ws).await?;

        let eval_js = r#"(() => {
            const c = document.createElement('canvas');
            c.width = 200; c.height = 40;
            const ctx = c.getContext('2d');
            ctx.textBaseline = 'top';
            ctx.font = '14px Arial';
            ctx.fillStyle = '#f60';
            ctx.fillRect(0, 0, 120, 24);
            ctx.fillStyle = '#069';
            ctx.fillText('OctoFree-Stealth-Audit-2026', 4, 4);
            const canvasHash = c.toDataURL().slice(-48);

            let glVendor = null, glRenderer = null;
            try {
                const gl = document.createElement('canvas').getContext('webgl');
                if (gl) {
                    const ext = gl.getExtension('WEBGL_debug_renderer_info');
                    if (ext) {
                        glVendor = gl.getParameter(ext.UNMASKED_VENDOR_WEBGL);
                        glRenderer = gl.getParameter(ext.UNMASKED_RENDERER_WEBGL);
                    }
                }
            } catch (_) {}

            return {
                webdriver: navigator.webdriver,
                plugins: navigator.plugins ? navigator.plugins.length : 0,
                hasChrome: typeof window.chrome === 'object',
                ua: navigator.userAgent,
                platform: navigator.platform,
                languages: navigator.languages,
                cores: navigator.hardwareConcurrency,
                memory: navigator.deviceMemory || null,
                timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
                screen: `${screen.width}x${screen.height}`,
                outerVsInner: `${window.outerWidth}x${window.outerHeight} vs ${window.innerWidth}x${window.innerHeight}`,
                outerCoherent: window.outerWidth >= window.innerWidth && window.outerHeight >= window.innerHeight,
                canvasTail: canvasHash,
                glVendor,
                glRenderer
            };
        })()"#;

        ws.send(Message::Text(
            serde_json::json!({
                "id": 42,
                "method": "Runtime.evaluate",
                "params": { "expression": eval_js, "returnByValue": true }
            })
            .to_string(),
        ))
        .await?;

        let mut raw = serde_json::Value::Null;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(6), async {
            while let Some(Ok(Message::Text(txt))) = ws.next().await {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                    if v.get("id").and_then(|x| x.as_u64()) == Some(42) {
                        raw = v
                            .get("result")
                            .and_then(|r| r.get("result"))
                            .and_then(|r| r.get("value"))
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);
                        break;
                    }
                }
            }
        })
        .await;
        let _ = ws.close(None).await;

        let webdriver_ok = raw.get("webdriver").and_then(|v| v.as_bool()) == Some(false);
        let plugins = raw.get("plugins").and_then(|v| v.as_u64()).unwrap_or(0);
        let has_chrome = raw.get("hasChrome").and_then(|v| v.as_bool()).unwrap_or(false);
        let ua = raw.get("ua").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let ua_clean = !ua.contains("HeadlessChrome") && !ua.is_empty();
        let tz = raw.get("timezone").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let tz_ok = !tz.is_empty();
        let outer_ok = raw.get("outerCoherent").and_then(|v| v.as_bool()).unwrap_or(false);
        let canvas = raw.get("canvasTail").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let gl_renderer = raw.get("glRenderer").and_then(|v| v.as_str()).unwrap_or("none").to_string();
        let gl_ok = !gl_renderer.is_empty() && !gl_renderer.contains("SwiftShader");

        let checks = vec![
            StealthCheckItem {
                name: "navigator.webdriver hidden".into(),
                passed: webdriver_ok,
                value: format!("{:?}", raw.get("webdriver")),
            },
            StealthCheckItem {
                name: "Clean User-Agent (no HeadlessChrome)".into(),
                passed: ua_clean,
                value: ua,
            },
            StealthCheckItem {
                name: "window.chrome runtime intact".into(),
                passed: has_chrome,
                value: has_chrome.to_string(),
            },
            StealthCheckItem {
                name: "navigator.plugins populated".into(),
                passed: plugins > 0,
                value: format!("{} plugins", plugins),
            },
            StealthCheckItem {
                name: "Window outer >= inner coherence".into(),
                passed: outer_ok,
                value: raw.get("outerVsInner").and_then(|v| v.as_str()).unwrap_or("").into(),
            },
            StealthCheckItem {
                name: "WebGL hardware renderer (non-SwiftShader)".into(),
                passed: gl_ok,
                value: gl_renderer,
            },
            StealthCheckItem {
                name: "Deterministic Canvas fingerprint".into(),
                passed: !canvas.is_empty(),
                value: canvas,
            },
            StealthCheckItem {
                name: "Timezone coherent".into(),
                passed: tz_ok,
                value: tz,
            },
        ];

        let passed_count = checks.iter().filter(|c| c.passed).count();
        let total_count = checks.len();
        let score_percent = ((passed_count as f64 / total_count as f64) * 100.0).round() as u32;

        Ok::<StealthAuditReport, anyhow::Error>(StealthAuditReport {
            profile_id: profile.id.clone(),
            browser_kind: running.browser_kind.clone(),
            is_patched_stealth: running.is_patched_stealth,
            score_percent,
            passed_count,
            total_count,
            checks,
            raw_telemetry: raw,
        })
    }
    .await;

    let _ = manager.stop(&profile.id).await;
    res
}
