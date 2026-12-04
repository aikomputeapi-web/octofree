use crate::config::AppSettings;
use crate::db::Database;
use crate::launcher::{get_first_page_ws, BrowserManager};
use anyhow::{anyhow, Result};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CookieRobotResult {
    pub profile_id: String,
    pub urls_visited: usize,
    pub cookies_collected: usize,
    pub duration_ms: u64,
    pub visited: Vec<String>,
}

/// Built-in Cookie Robot: warms a profile headlessly by visiting a list of URLs
/// with natural scrolling and dwell time, then saves collected cookies into the profile.
pub async fn run_cookie_robot(
    db: &Database,
    settings: &AppSettings,
    manager: &BrowserManager,
    profile_id: &str,
    urls: Vec<String>,
    dwell_secs: u64,
) -> Result<CookieRobotResult> {
    let start = std::time::Instant::now();
    let mut profile = db
        .get_profile(profile_id)?
        .ok_or_else(|| anyhow!("Profile not found"))?;

    let target_urls = if urls.is_empty() {
        vec![
            "https://www.wikipedia.org/".to_string(),
            "https://news.ycombinator.com/".to_string(),
            "https://www.bbc.com/".to_string(),
        ]
    } else {
        urls
    };

    let running = manager
        .launch(db, settings, &profile, true, Some("about:blank"))
        .await?;

    let result = async {
        let page_ws = get_first_page_ws(running.debug_port).await?;
        let (mut ws, _) = tokio_tungstenite::connect_async(&page_ws).await?;
        let mut msg_id = 100u64;
        let mut visited = Vec::new();

        // Enable Page & Network domains
        for method in ["Page.enable", "Network.enable"] {
            ws.send(Message::Text(
                serde_json::json!({ "id": msg_id, "method": method }).to_string(),
            ))
            .await?;
            msg_id += 1;
        }

        let dwell = dwell_secs.clamp(1, 15);
        for url in &target_urls {
            let clean = if url.starts_with("http://") || url.starts_with("https://") {
                url.clone()
            } else {
                format!("https://{}", url)
            };
            ws.send(Message::Text(
                serde_json::json!({
                    "id": msg_id,
                    "method": "Page.navigate",
                    "params": { "url": clean }
                })
                .to_string(),
            ))
            .await?;
            msg_id += 1;

            tokio::time::sleep(std::time::Duration::from_secs(dwell)).await;

            // Simulate gentle human scroll
            ws.send(Message::Text(
                serde_json::json!({
                    "id": msg_id,
                    "method": "Runtime.evaluate",
                    "params": { "expression": "window.scrollBy({top: 320, behavior: 'smooth'})" }
                })
                .to_string(),
            ))
            .await?;
            msg_id += 1;
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
            visited.push(clean);
        }

        // Collect all cookies
        let cookie_req_id = msg_id;
        ws.send(Message::Text(
            serde_json::json!({
                "id": cookie_req_id,
                "method": "Network.getAllCookies"
            })
            .to_string(),
        ))
        .await?;

        let mut cookies_val = serde_json::Value::Array(vec![]);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(Ok(Message::Text(txt))) = ws.next().await {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                    if v.get("id").and_then(|x| x.as_u64()) == Some(cookie_req_id) {
                        if let Some(c) = v.get("result").and_then(|r| r.get("cookies")) {
                            cookies_val = c.clone();
                        }
                        break;
                    }
                }
            }
        })
        .await;

        let _ = ws.close(None).await;
        let count = cookies_val.as_array().map(|a| a.len()).unwrap_or(0);
        profile.cookies_json = Some(serde_json::to_string(&cookies_val)?);
        profile.status = "Ready".to_string();
        profile.updated_at = chrono::Utc::now().to_rfc3339();
        db.upsert_profile(&profile)?;

        Ok::<CookieRobotResult, anyhow::Error>(CookieRobotResult {
            profile_id: profile.id.clone(),
            urls_visited: visited.len(),
            cookies_collected: count,
            duration_ms: start.elapsed().as_millis() as u64,
            visited,
        })
    }
    .await;

    // Always clean up the headless browser
    let _ = manager.stop(&profile.id).await;
    result
}
