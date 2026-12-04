use crate::launcher::get_first_page_ws;
use axum::extract::ws::{Message as WsMsg, WebSocket};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message as CdpMsg;

/// Bridges an interactive browser WebSocket client (in OctoFree Web UI) directly to
/// a running stealth Chromium instance via CDP Page.startScreencast + Input.dispatch*.
/// Gives real-time low-latency remote browser control in the cloud with zero VNC overhead!
pub async fn handle_cloud_stream(mut client_ws: WebSocket, debug_port: u16) {
    let page_ws = match get_first_page_ws(debug_port).await {
        Ok(u) => u,
        Err(e) => {
            let _ = client_ws
                .send(WsMsg::Text(
                    serde_json::json!({ "type": "error", "error": e.to_string() }).to_string(),
                ))
                .await;
            return;
        }
    };

    let (cdp_stream, _) = match tokio_tungstenite::connect_async(&page_ws).await {
        Ok(s) => s,
        Err(e) => {
            let _ = client_ws
                .send(WsMsg::Text(
                    serde_json::json!({ "type": "error", "error": e.to_string() }).to_string(),
                ))
                .await;
            return;
        }
    };

    let (mut cdp_tx, mut cdp_rx) = cdp_stream.split();
    let (mut ui_tx, mut ui_rx) = client_ws.split();

    // Enable Page domain and start JPEG screencast
    let init_cmds = [
        serde_json::json!({ "id": 1, "method": "Page.enable" }),
        serde_json::json!({
            "id": 2,
            "method": "Page.startScreencast",
            "params": {
                "format": "jpeg",
                "quality": 70,
                "maxWidth": 1366,
                "maxHeight": 768,
                "everyNthFrame": 1
            }
        }),
    ];
    for cmd in init_cmds {
        let _ = cdp_tx.send(CdpMsg::Text(cmd.to_string())).await;
    }

    let (ack_tx, mut ack_rx) = tokio::sync::mpsc::channel::<String>(32);

    // Task 1: CDP -> Browser UI (screencast frames + URL updates)
    let cdp_to_ui = tokio::spawn(async move {
        let mut ack_id = 1000u64;
        while let Some(Ok(msg)) = cdp_rx.next().await {
            if let CdpMsg::Text(txt) = msg {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                    if v.get("method").and_then(|m| m.as_str()) == Some("Page.screencastFrame") {
                        if let Some(params) = v.get("params") {
                            let session_id = params.get("sessionId").and_then(|s| s.as_u64()).unwrap_or(0);
                            let data = params.get("data").and_then(|s| s.as_str()).unwrap_or("");
                            let meta = params.get("metadata").cloned().unwrap_or(serde_json::json!({}));

                            // Ack immediately so Chromium keeps streaming smoothly
                            ack_id += 1;
                            let ack = serde_json::json!({
                                "id": ack_id,
                                "method": "Page.screencastFrameAck",
                                "params": { "sessionId": session_id }
                            });
                            let _ = ack_tx.send(ack.to_string()).await;

                            let frame_msg = serde_json::json!({
                                "type": "frame",
                                "data": data,
                                "metadata": meta
                            });
                            if ui_tx.send(WsMsg::Text(frame_msg.to_string())).await.is_err() {
                                break;
                            }
                        }
                    } else if v.get("method").and_then(|m| m.as_str()) == Some("Page.frameNavigated") {
                        if let Some(url) = v
                            .get("params")
                            .and_then(|p| p.get("frame"))
                            .and_then(|f| f.get("url"))
                            .and_then(|u| u.as_str())
                        {
                            let _ = ui_tx
                                .send(WsMsg::Text(
                                    serde_json::json!({ "type": "url", "url": url }).to_string(),
                                ))
                                .await;
                        }
                    }
                }
            }
        }
    });

    // Task 2: Browser UI + ACKs -> CDP (mouse, keyboard, scroll, navigation)
    let ui_to_cdp = tokio::spawn(async move {
        let mut cmd_id = 5000u64;
        loop {
            tokio::select! {
                Some(ack_txt) = ack_rx.recv() => {
                    if cdp_tx.send(CdpMsg::Text(ack_txt)).await.is_err() {
                        break;
                    }
                }
                ui_msg = ui_rx.next() => {
                    match ui_msg {
                        Some(Ok(WsMsg::Text(txt))) => {
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                                cmd_id += 1;
                                let kind = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
                                let cdp_cmd = match kind {
                                    "navigate" => {
                                        let mut u = v.get("url").and_then(|x| x.as_str()).unwrap_or("https://example.com").trim().to_string();
                                        if !u.starts_with("http://") && !u.starts_with("https://") && !u.starts_with("about:") {
                                            u = format!("https://{}", u);
                                        }
                                        Some(serde_json::json!({
                                            "id": cmd_id,
                                            "method": "Page.navigate",
                                            "params": { "url": u }
                                        }))
                                    }
                                    "reload" => Some(serde_json::json!({ "id": cmd_id, "method": "Page.reload" })),
                                    "mouse" => {
                                        let event_type = v.get("event").and_then(|x| x.as_str()).unwrap_or("mouseMoved");
                                        let x = v.get("x").and_then(|x| x.as_f64()).unwrap_or(0.0);
                                        let y = v.get("y").and_then(|x| x.as_f64()).unwrap_or(0.0);
                                        let button = v.get("button").and_then(|x| x.as_str()).unwrap_or("left");
                                        let click_count = v.get("clickCount").and_then(|x| x.as_i64()).unwrap_or(1);
                                        let delta_x = v.get("deltaX").and_then(|x| x.as_f64()).unwrap_or(0.0);
                                        let delta_y = v.get("deltaY").and_then(|x| x.as_f64()).unwrap_or(0.0);
                                        Some(serde_json::json!({
                                            "id": cmd_id,
                                            "method": "Input.dispatchMouseEvent",
                                            "params": {
                                                "type": event_type,
                                                "x": x,
                                                "y": y,
                                                "button": button,
                                                "clickCount": click_count,
                                                "deltaX": delta_x,
                                                "deltaY": delta_y
                                            }
                                        }))
                                    }
                                    "key" => {
                                        let event_type = v.get("event").and_then(|x| x.as_str()).unwrap_or("keyDown");
                                        let key = v.get("key").and_then(|x| x.as_str()).unwrap_or("");
                                        let text = v.get("text").and_then(|x| x.as_str()).unwrap_or("");
                                        let code = v.get("code").and_then(|x| x.as_str()).unwrap_or("");
                                        Some(serde_json::json!({
                                            "id": cmd_id,
                                            "method": "Input.dispatchKeyEvent",
                                            "params": {
                                                "type": event_type,
                                                "key": key,
                                                "code": code,
                                                "text": text
                                            }
                                        }))
                                    }
                                    "type_text" => {
                                        let text = v.get("text").and_then(|x| x.as_str()).unwrap_or("");
                                        Some(serde_json::json!({
                                            "id": cmd_id,
                                            "method": "Input.insertText",
                                            "params": { "text": text }
                                        }))
                                    }
                                    _ => None,
                                };
                                if let Some(cmd) = cdp_cmd {
                                    if cdp_tx.send(CdpMsg::Text(cmd.to_string())).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                        Some(Ok(WsMsg::Close(_))) | None => break,
                        _ => {}
                    }
                }
            }
        }
        let _ = cdp_tx
            .send(CdpMsg::Text(
                serde_json::json!({ "id": 99999, "method": "Page.stopScreencast" }).to_string(),
            ))
            .await;
    });

    tokio::select! {
        _ = cdp_to_ui => {}
        _ = ui_to_cdp => {}
    }
}

/// Background heartbeat loop for `octofree cloud-node` mode: keeps this node registered
/// with the Cloudflare Workers Control Plane so remote users can launch cloud browsers on it.
pub fn spawn_cloud_node_heartbeat(
    cloud_url: String,
    workspace_key: String,
    node_id: String,
    public_url: String,
    region: String,
    max_concurrent: usize,
    manager: crate::launcher::BrowserManager,
) {
    if workspace_key.trim().is_empty() || public_url.trim().is_empty() {
        return;
    }
    tokio::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap();
        let base = cloud_url.trim_end_matches('/').to_string();
        loop {
            let active = manager.list_running().await.len();
            let _ = client
                .post(format!("{}/api/cloud-nodes/register", base))
                .header("X-Workspace-Key", &workspace_key)
                .json(&serde_json::json!({
                    "id": node_id,
                    "name": format!("OctoFree Node ({})", region),
                    "public_url": public_url,
                    "region": region,
                    "max_concurrent": max_concurrent,
                    "active_sessions": active
                }))
                .send()
                .await;
            tokio::time::sleep(std::time::Duration::from_secs(45)).await;
        }
    });
}
