use crate::config::{detect_browser, AppPaths, AppSettings};
use crate::db::{Database, Profile};
use crate::proxy_bridge::{check_proxy, start_proxy_bridge, ProxyBridgeHandle};
use anyhow::{anyhow, Result};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunningInfo {
    pub profile_id: String,
    pub pid: u32,
    pub debug_port: u16,
    pub ws_endpoint: String,
    pub browser_kind: String,
    pub is_patched_stealth: bool,
    pub headless: bool,
    pub started_at: String,
}

struct RunningSession {
    info: RunningInfo,
    child: Child,
    proxy_bridge: Option<ProxyBridgeHandle>,
}

#[derive(Clone)]
pub struct BrowserManager {
    paths: AppPaths,
    sessions: Arc<Mutex<HashMap<String, RunningSession>>>,
}

impl BrowserManager {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub async fn list_running(&self) -> Vec<RunningInfo> {
        let mut map = self.sessions.lock().await;
        // Prune exited processes
        let mut dead = Vec::new();
        for (id, sess) in map.iter_mut() {
            if let Ok(Some(_)) = sess.child.try_wait() {
                dead.push(id.clone());
            }
        }
        for id in dead {
            if let Some(mut s) = map.remove(&id) {
                if let Some(ref mut b) = s.proxy_bridge {
                    b.stop();
                }
            }
        }
        map.values().map(|s| s.info.clone()).collect()
    }

    pub async fn get_running(&self, profile_id: &str) -> Option<RunningInfo> {
        let mut map = self.sessions.lock().await;
        if let Some(sess) = map.get_mut(profile_id) {
            if let Ok(Some(_)) = sess.child.try_wait() {
                if let Some(mut s) = map.remove(profile_id) {
                    if let Some(ref mut b) = s.proxy_bridge {
                        b.stop();
                    }
                }
                return None;
            }
            return Some(sess.info.clone());
        }
        None
    }

    pub async fn launch(
        &self,
        db: &Database,
        settings: &AppSettings,
        profile: &Profile,
        headless: bool,
        extra_start_url: Option<&str>,
    ) -> Result<RunningInfo> {
        if let Some(existing) = self.get_running(&profile.id).await {
            return Ok(existing);
        }

        let detected = detect_browser(settings.browser_binary.as_deref())
            .ok_or_else(|| anyhow!("No Chromium/Chrome/CloakBrowser binary found. Configure browser_binary in Settings."))?;

        let user_data_dir = self.paths.profile_dir(&profile.id);
        std::fs::create_dir_all(&user_data_dir)?;

        // Apply OctoFree branded dark theme, profile accent color, profile name pill & bookmark bar
        let _ = crate::branding::apply_profile_branding(&user_data_dir, profile, settings.port);

        // Resolve proxy URL
        let raw_proxy_url = if let Some(ref inline) = profile.inline_proxy {
            if !inline.trim().is_empty() {
                Some(inline.trim().to_string())
            } else {
                None
            }
        } else if let Some(ref pid) = profile.proxy_id {
            db.get_proxy(pid)?.and_then(|p| p.to_url())
        } else {
            None
        };

        let mut fp = profile.fingerprint.clone();

        // If proxy is set and timezone/webrtc is auto, try fast GeoIP check
        let mut proxy_bridge: Option<ProxyBridgeHandle> = None;
        let effective_proxy_arg = if let Some(ref purl) = raw_proxy_url {
            if fp.timezone_mode == "auto" || (fp.webrtc_mode == "altered" && fp.webrtc_ip.is_none()) {
                let geo = check_proxy(Some(purl)).await;
                if geo.ok {
                    if fp.timezone_mode == "auto" {
                        if let Some(tz) = geo.timezone {
                            fp.timezone = tz;
                        }
                    }
                    if fp.webrtc_mode == "altered" && fp.webrtc_ip.is_none() {
                        fp.webrtc_ip = geo.ip;
                    }
                    if fp.geo_mode == "auto" {
                        fp.geo_lat = geo.lat;
                        fp.geo_lon = geo.lon;
                    }
                }
            }
            if let Some(handle) = start_proxy_bridge(purl).await? {
                let u = handle.local_url.clone();
                proxy_bridge = Some(handle);
                Some(u)
            } else {
                Some(purl.clone())
            }
        } else {
            None
        };

        let debug_port = find_free_port()?;
        let mut args = fp.build_chromium_args(
            detected.is_patched_stealth,
            &user_data_dir.to_string_lossy(),
            debug_port,
            effective_proxy_arg.as_deref(),
            &profile.extensions,
            headless,
        );

        // Add start pages (defaults to OctoFree's branded Profile Start Page!)
        if !headless {
            args.push("--force-dark-mode".to_string());
        }
        if let Some(u) = extra_start_url {
            if !u.trim().is_empty() {
                args.push(u.trim().to_string());
            }
        } else if !profile.start_pages.is_empty() {
            for u in &profile.start_pages {
                if !u.trim().is_empty() {
                    args.push(u.trim().to_string());
                }
            }
        } else if !headless {
            args.push(format!("http://127.0.0.1:{}/ntp/{}", settings.port, profile.id));
        } else {
            args.push("about:blank".to_string());
        }

        let mut cmd = Command::new(&detected.path);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let child = cmd.spawn().map_err(|e| anyhow!("Failed to spawn {}: {}", detected.path, e))?;
        let pid = child.id();

        // Wait for CDP endpoint to be ready
        let ws_endpoint = wait_for_cdp(debug_port).await.unwrap_or_else(|_| {
            format!("http://127.0.0.1:{}", debug_port)
        });

        // Inject CDP defense-in-depth stealth script + cookies + geolocation on first target
        if let Ok(page_ws) = get_first_page_ws(debug_port).await {
            let _ = apply_cdp_overrides(&page_ws, &fp, profile.cookies_json.as_deref()).await;
        }

        let info = RunningInfo {
            profile_id: profile.id.clone(),
            pid,
            debug_port,
            ws_endpoint,
            browser_kind: detected.kind,
            is_patched_stealth: detected.is_patched_stealth,
            headless,
            started_at: chrono::Utc::now().to_rfc3339(),
        };

        let mut map = self.sessions.lock().await;
        map.insert(
            profile.id.clone(),
            RunningSession {
                info: info.clone(),
                child,
                proxy_bridge,
            },
        );
        Ok(info)
    }

    pub async fn stop(&self, profile_id: &str) -> Result<bool> {
        let mut map = self.sessions.lock().await;
        if let Some(mut sess) = map.remove(profile_id) {
            kill_process_tree(sess.info.pid, &mut sess.child);
            if let Some(ref mut b) = sess.proxy_bridge {
                b.stop();
            }
            return Ok(true);
        }
        Ok(false)
    }

    pub async fn stop_all(&self) -> usize {
        let mut map = self.sessions.lock().await;
        let count = map.len();
        for (_, mut sess) in map.drain() {
            kill_process_tree(sess.info.pid, &mut sess.child);
            if let Some(ref mut b) = sess.proxy_bridge {
                b.stop();
            }
        }
        count
    }
}

fn kill_process_tree(pid: u32, child: &mut Child) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = child.kill();
    }
    let _ = child.wait();
}

pub fn find_free_port() -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

pub async fn wait_for_cdp(port: u16) -> Result<String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(2))
        .build()?;
    let url = format!("http://127.0.0.1:{}/json/version", port);
    for _ in 0..40 {
        if let Ok(resp) = client.get(&url).send().await {
            if let Ok(v) = resp.json::<serde_json::Value>().await {
                if let Some(ws) = v.get("webSocketDebuggerUrl").and_then(|x| x.as_str()) {
                    return Ok(ws.to_string());
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    Err(anyhow!("CDP did not become ready on port {}", port))
}

pub async fn get_first_page_ws(port: u16) -> Result<String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(2))
        .build()?;
    let url = format!("http://127.0.0.1:{}/json/list", port);
    let list: Vec<serde_json::Value> = client.get(&url).send().await?.json().await?;
    for item in &list {
        if item.get("type").and_then(|t| t.as_str()) == Some("page") {
            if let Some(ws) = item.get("webSocketDebuggerUrl").and_then(|x| x.as_str()) {
                return Ok(ws.to_string());
            }
        }
    }
    Err(anyhow!("No page target found on port {}", port))
}

async fn apply_cdp_overrides(
    page_ws: &str,
    fp: &crate::fingerprint::FingerprintConfig,
    cookies_json: Option<&str>,
) -> Result<()> {
    let (mut ws, _) = tokio_tungstenite::connect_async(page_ws).await?;
    let mut id = 1u64;

    // 1. Register stealth defense-in-depth script for new documents
    let script = fp.build_cdp_stealth_script();
    let msg1 = serde_json::json!({
        "id": id,
        "method": "Page.addScriptToEvaluateOnNewDocument",
        "params": { "source": script }
    });
    ws.send(Message::Text(msg1.to_string())).await?;
    id += 1;

    // 2. Timezone override via CDP (works even on stock Chrome!)
    if !fp.timezone.is_empty() {
        let msg = serde_json::json!({
            "id": id,
            "method": "Emulation.setTimezoneOverride",
            "params": { "timezoneId": fp.timezone }
        });
        ws.send(Message::Text(msg.to_string())).await?;
        id += 1;
    }

    // 3. Geolocation override if coordinates set
    if fp.geo_mode != "disabled" {
        if let (Some(lat), Some(lon)) = (fp.geo_lat, fp.geo_lon) {
            let msg = serde_json::json!({
                "id": id,
                "method": "Emulation.setGeolocationOverride",
                "params": {
                    "latitude": lat,
                    "longitude": lon,
                    "accuracy": fp.geo_accuracy
                }
            });
            ws.send(Message::Text(msg.to_string())).await?;
            id += 1;
        }
    }

    // 4. Import saved cookies if present
    if let Some(c_str) = cookies_json {
        if let Ok(cookies) = serde_json::from_str::<serde_json::Value>(c_str) {
            if cookies.is_array() {
                let msg = serde_json::json!({
                    "id": id,
                    "method": "Network.setCookies",
                    "params": { "cookies": cookies }
                });
                ws.send(Message::Text(msg.to_string())).await?;
                let _ = id;
            }
        }
    }

    // Drain a few responses briefly without blocking
    let _ = tokio::time::timeout(std::time::Duration::from_millis(300), async {
        for _ in 0..4 {
            let _ = ws.next().await;
        }
    })
    .await;
    let _ = ws.close(None).await;
    Ok(())
}
