use crate::cloud_node::handle_cloud_stream;
use crate::config::{detect_browser, AppPaths, AppSettings};
use crate::cookie_robot::run_cookie_robot;
use crate::db::{Database, Profile, ProfileTemplate, ProxyConfig};
use crate::fingerprint::FingerprintConfig;
use crate::launcher::BrowserManager;
#[cfg(feature = "plugin-hellworld")]
use crate::plugins::hellworld;
use crate::plugins::PluginInfo;
use crate::proxy_bridge::check_proxy;
use crate::stealth_audit::run_stealth_audit;
use crate::sync::{
    create_share_link, import_share_token, pull_profiles_from_cloud, push_profile_to_cloud,
};
use axum::extract::{Path, Query, State, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Json};
use axum::routing::{delete, get, post, put};
use axum::Router;
use chrono::Utc;
use serde::Deserialize;
use std::sync::{Arc, RwLock};
use tower_http::cors::CorsLayer;
use uuid::Uuid;

const UI_HTML: &str = include_str!("ui/index.html");
const NTP_HTML: &str = include_str!("ui/ntp.html");

#[derive(Clone)]
pub struct AppState {
    pub paths: AppPaths,
    pub db: Database,
    pub manager: BrowserManager,
    pub settings: Arc<RwLock<AppSettings>>,
}

pub fn build_router(state: AppState) -> Router {
    let router = Router::new()
        // Embedded Octo-style SPA Web UI + Branded Profile Start Page
        .route("/", get(|| async { Html(UI_HTML) }))
        .route("/ntp/:id", get(|| async { Html(NTP_HTML) }))
        // System & Settings
        .route("/api/health", get(health))
        .route("/api/settings", get(get_settings).put(update_settings))
        .route("/api/fingerprint/generate", get(gen_fingerprint))
        // Profiles (full Octo Browser parity)
        .route("/api/profiles", get(list_profiles).post(create_profile))
        .route("/api/profiles/quick", post(quick_create_profile))
        .route("/api/profiles/bulk-create", post(bulk_create_profiles))
        .route("/api/profiles/bulk-action", post(bulk_action_profiles))
        .route("/api/profiles/:id", get(get_profile).put(update_profile).delete(delete_profile))
        .route("/api/profiles/:id/restore", post(restore_profile))
        .route("/api/profiles/:id/clone", post(clone_profile))
        // Launch / Stop / Cloud Stream / Octo-compatible endpoints
        .route("/api/profiles/:id/start", post(start_profile))
        .route("/api/profiles/:id/stop", post(stop_profile))
        .route("/api/profiles/:id/cloud-start", post(start_cloud_profile))
        .route("/api/profiles/:id/stream", get(stream_profile_ws))
        .route("/api/profiles/:id/stealth-audit", post(stealth_audit_profile))
        .route("/api/profiles/:id/cookie-robot", post(cookie_robot_profile))
        .route("/api/running", get(list_running))
        .route("/api/running/stop-all", post(stop_all_running))
        // Octo Browser Local API compatibility aliases
        .route("/api/profiles/active", get(list_running))
        // Cloud Sync & Sharing (Cloudflare Workers + R2 + KV)
        .route("/api/cloud/workspace/create", post(create_cloud_workspace))
        .route("/api/cloud/profiles/:id/push", post(cloud_push_profile))
        .route("/api/cloud/pull", post(cloud_pull_profiles))
        .route("/api/cloud/shares", post(cloud_create_share))
        .route("/api/cloud/shares/import", post(cloud_import_share))
        .route("/api/cloud/nodes", get(cloud_list_nodes))
        .route("/api/cloud/launch", post(cloud_node_launch))
        // Proxies
        .route("/api/proxies", get(list_proxies).post(create_proxy))
        .route("/api/proxies/:id", put(update_proxy).delete(delete_proxy))
        .route("/api/proxies/check", post(check_proxy_handler))
        // Templates
        .route("/api/templates", get(list_templates).post(create_template))
        .route("/api/templates/:id", delete(delete_template))
        // Optional Proxy Provider Plugins (runtime toggle + compile-time feature flag)
        .route("/api/plugins/proxy", get(list_proxy_plugins))
        .route("/api/plugins/toggle", post(toggle_plugin));

    #[cfg(feature = "plugin-hellworld")]
    let router = router
        .route("/api/plugins/hellworld/state", get(hw_state))
        .route("/api/plugins/hellworld/connect", post(hw_connect))
        .route("/api/plugins/hellworld/creds", post(hw_set_creds))
        .route("/api/plugins/hellworld/generate", post(hw_generate));

    router
        .layer(CorsLayer::permissive())
        .with_state(state)
}

async fn health(State(st): State<AppState>) -> impl IntoResponse {
    let settings = st.settings.read().unwrap().clone();
    let browser = detect_browser(settings.browser_binary.as_deref());
    let (active, trash) = st.db.profile_counts().unwrap_or((0, 0));
    let running = st.manager.list_running().await.len();
    Json(serde_json::json!({
        "ok": true,
        "app": "OctoFree",
        "version": env!("CARGO_PKG_VERSION"),
        "engine": "Rust + SQLite WAL + Tokio",
        "browser": browser,
        "profiles_active": active,
        "profiles_trash": trash,
        "browsers_running": running,
        "cloud_configured": !settings.workspace_key.trim().is_empty(),
        "cloud_url": settings.cloud_url
    }))
}

async fn get_settings(State(st): State<AppState>) -> impl IntoResponse {
    let s = st.settings.read().unwrap().clone();
    Json(serde_json::json!({ "ok": true, "settings": s }))
}

async fn update_settings(
    State(st): State<AppState>,
    Json(new_s): Json<AppSettings>,
) -> impl IntoResponse {
    if let Err(e) = st.paths.save_settings(&new_s) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"ok": false, "error": e.to_string()})));
    }
    *st.settings.write().unwrap() = new_s.clone();
    (StatusCode::OK, Json(serde_json::json!({ "ok": true, "settings": new_s })))
}

#[derive(Deserialize)]
struct FpQuery {
    os: Option<String>,
}

async fn gen_fingerprint(Query(q): Query<FpQuery>) -> impl IntoResponse {
    let fp = FingerprintConfig::generate(q.os.as_deref());
    Json(serde_json::json!({ "ok": true, "fingerprint": fp }))
}

#[derive(Deserialize)]
struct ListQuery {
    trash: Option<bool>,
    search: Option<String>,
    tag: Option<String>,
}

async fn list_profiles(
    State(st): State<AppState>,
    Query(q): Query<ListQuery>,
) -> impl IntoResponse {
    match st
        .db
        .list_profiles(q.trash.unwrap_or(false), q.search.as_deref(), q.tag.as_deref())
    {
        Ok(profiles) => {
            let running = st.manager.list_running().await;
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true,
                    "count": profiles.len(),
                    "profiles": profiles,
                    "running": running
                })),
            )
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

async fn get_profile(State(st): State<AppState>, Path(id): Path<String>) -> impl IntoResponse {
    match st.db.get_profile(&id) {
        Ok(Some(p)) => {
            let running = st.manager.get_running(&id).await;
            (StatusCode::OK, Json(serde_json::json!({ "ok": true, "profile": p, "running": running })))
        }
        Ok(None) => (StatusCode::NOT_FOUND, Json(serde_json::json!({ "ok": false, "error": "Profile not found" }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

#[derive(Deserialize)]
struct CreateProfileReq {
    title: Option<String>,
    description: Option<String>,
    status: Option<String>,
    color: Option<String>,
    tags: Option<Vec<String>>,
    start_pages: Option<Vec<String>>,
    bookmarks: Option<Vec<String>>,
    extensions: Option<Vec<String>>,
    proxy_id: Option<String>,
    inline_proxy: Option<String>,
    os: Option<String>,
    fingerprint: Option<FingerprintConfig>,
    cookies_json: Option<String>,
}

async fn create_profile(
    State(st): State<AppState>,
    Json(req): Json<CreateProfileReq>,
) -> impl IntoResponse {
    let now = Utc::now().to_rfc3339();
    let id = format!("prf_{}", &Uuid::new_v4().simple().to_string()[..12]);
    let fp = req
        .fingerprint
        .unwrap_or_else(|| FingerprintConfig::generate(req.os.as_deref()));
    let profile = Profile {
        id: id.clone(),
        title: req.title.unwrap_or_else(|| format!("Profile {}", &id[4..8])),
        description: req.description.unwrap_or_default(),
        status: req.status.unwrap_or_else(|| "Ready".into()),
        color: req.color.unwrap_or_else(|| "#3b82f6".into()),
        pinned: false,
        tags: req.tags.unwrap_or_default(),
        start_pages: req.start_pages.unwrap_or_default(),
        bookmarks: req.bookmarks.unwrap_or_default(),
        extensions: req.extensions.unwrap_or_default(),
        proxy_id: req.proxy_id,
        inline_proxy: req.inline_proxy,
        fingerprint: fp,
        cookies_json: req.cookies_json,
        password_protected: false,
        cloud_synced: false,
        last_synced_at: None,
        deleted_at: None,
        created_at: now.clone(),
        updated_at: now,
    };
    match st.db.upsert_profile(&profile) {
        Ok(_) => (StatusCode::CREATED, Json(serde_json::json!({ "ok": true, "profile": profile }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

async fn quick_create_profile(State(st): State<AppState>) -> impl IntoResponse {
    let (active, _) = st.db.profile_counts().unwrap_or((0, 0));
    let now = Utc::now().to_rfc3339();
    let id = format!("prf_{}", &Uuid::new_v4().simple().to_string()[..12]);
    let profile = Profile {
        id,
        title: format!("Quick Profile #{}", active + 1),
        description: "Auto-generated stealth profile".into(),
        status: "Ready".into(),
        color: "#3b82f6".into(),
        pinned: false,
        tags: vec!["quick".into()],
        start_pages: vec![],
        bookmarks: vec![],
        extensions: vec![],
        proxy_id: None,
        inline_proxy: None,
        fingerprint: FingerprintConfig::generate(Some("windows")),
        cookies_json: None,
        password_protected: false,
        cloud_synced: false,
        last_synced_at: None,
        deleted_at: None,
        created_at: now.clone(),
        updated_at: now,
    };
    match st.db.upsert_profile(&profile) {
        Ok(_) => (StatusCode::CREATED, Json(serde_json::json!({ "ok": true, "profile": profile }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

#[derive(Deserialize)]
struct BulkCreateReq {
    count: usize,
    prefix: Option<String>,
    os: Option<String>,
    tags: Option<Vec<String>>,
}

async fn bulk_create_profiles(
    State(st): State<AppState>,
    Json(req): Json<BulkCreateReq>,
) -> impl IntoResponse {
    let count = req.count.clamp(1, 500);
    let prefix = req.prefix.unwrap_or_else(|| "Profile".into());
    let os = req.os.unwrap_or_else(|| "windows".into());
    let tags = req.tags.unwrap_or_default();
    match st.db.bulk_create_profiles(count, &prefix, &os, tags) {
        Ok(created) => (
            StatusCode::CREATED,
            Json(serde_json::json!({ "ok": true, "created": created.len(), "profiles": created })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

#[derive(Deserialize)]
struct BulkActionReq {
    action: String, // "delete" | "hard_delete" | "restore" | "tag" | "assign_proxy" | "stop"
    ids: Vec<String>,
    tag: Option<String>,
    proxy_id: Option<String>,
}

async fn bulk_action_profiles(
    State(st): State<AppState>,
    Json(req): Json<BulkActionReq>,
) -> impl IntoResponse {
    let mut affected = 0usize;
    for id in &req.ids {
        match req.action.as_str() {
            "delete" => {
                let _ = st.manager.stop(id).await;
                if st.db.soft_delete_profile(id).unwrap_or(false) {
                    affected += 1;
                }
            }
            "hard_delete" => {
                let _ = st.manager.stop(id).await;
                let _ = std::fs::remove_dir_all(st.paths.profile_dir(id));
                if st.db.hard_delete_profile(id).unwrap_or(false) {
                    affected += 1;
                }
            }
            "restore" => {
                if st.db.restore_profile(id).unwrap_or(false) {
                    affected += 1;
                }
            }
            "stop" => {
                if st.manager.stop(id).await.unwrap_or(false) {
                    affected += 1;
                }
            }
            "tag" => {
                if let Some(ref t) = req.tag {
                    if let Ok(Some(mut p)) = st.db.get_profile(id) {
                        if !p.tags.contains(t) {
                            p.tags.push(t.clone());
                            p.updated_at = Utc::now().to_rfc3339();
                            let _ = st.db.upsert_profile(&p);
                            affected += 1;
                        }
                    }
                }
            }
            "assign_proxy" => {
                if let Ok(Some(mut p)) = st.db.get_profile(id) {
                    p.proxy_id = req.proxy_id.clone();
                    p.updated_at = Utc::now().to_rfc3339();
                    let _ = st.db.upsert_profile(&p);
                    affected += 1;
                }
            }
            _ => {}
        }
    }
    Json(serde_json::json!({ "ok": true, "affected": affected }))
}

async fn update_profile(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(mut profile): Json<Profile>,
) -> impl IntoResponse {
    profile.id = id;
    profile.updated_at = Utc::now().to_rfc3339();
    match st.db.upsert_profile(&profile) {
        Ok(_) => (StatusCode::OK, Json(serde_json::json!({ "ok": true, "profile": profile }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

#[derive(Deserialize)]
struct DeleteQuery {
    hard: Option<bool>,
}

async fn delete_profile(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DeleteQuery>,
) -> impl IntoResponse {
    let _ = st.manager.stop(&id).await;
    if q.hard.unwrap_or(false) {
        let _ = std::fs::remove_dir_all(st.paths.profile_dir(&id));
        let ok = st.db.hard_delete_profile(&id).unwrap_or(false);
        Json(serde_json::json!({ "ok": ok, "hard_deleted": id }))
    } else {
        let ok = st.db.soft_delete_profile(&id).unwrap_or(false);
        Json(serde_json::json!({ "ok": ok, "trashed": id }))
    }
}

async fn restore_profile(State(st): State<AppState>, Path(id): Path<String>) -> impl IntoResponse {
    let ok = st.db.restore_profile(&id).unwrap_or(false);
    Json(serde_json::json!({ "ok": ok, "restored": id }))
}

async fn clone_profile(State(st): State<AppState>, Path(id): Path<String>) -> impl IntoResponse {
    match st.db.get_profile(&id) {
        Ok(Some(mut p)) => {
            p.id = format!("prf_{}", &Uuid::new_v4().simple().to_string()[..12]);
            p.title = format!("{} (Copy)", p.title);
            p.fingerprint = FingerprintConfig::generate(Some(&p.fingerprint.os));
            let now = Utc::now().to_rfc3339();
            p.created_at = now.clone();
            p.updated_at = now;
            p.cloud_synced = false;
            p.last_synced_at = None;
            let _ = st.db.upsert_profile(&p);
            (StatusCode::CREATED, Json(serde_json::json!({ "ok": true, "profile": p })))
        }
        _ => (StatusCode::NOT_FOUND, Json(serde_json::json!({ "ok": false, "error": "Profile not found" }))),
    }
}

#[derive(Deserialize, Default)]
struct StartReq {
    headless: Option<bool>,
    start_url: Option<String>,
}

async fn start_profile(
    State(st): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<StartReq>>,
) -> impl IntoResponse {
    let req = body.map(|b| b.0).unwrap_or_default();
    let profile = match st.db.get_profile(&id) {
        Ok(Some(p)) => p,
        _ => return (StatusCode::NOT_FOUND, Json(serde_json::json!({ "ok": false, "error": "Profile not found" }))),
    };
    let settings = st.settings.read().unwrap().clone();
    match st
        .manager
        .launch(&st.db, &settings, &profile, req.headless.unwrap_or(false), req.start_url.as_deref())
        .await
    {
        Ok(info) => (StatusCode::OK, Json(serde_json::json!({ "ok": true, "running": info }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

/// Start profile in interactive Cloud Browser mode (headless stealth Chromium + live WebSocket screencast!)
async fn start_cloud_profile(
    State(st): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<StartReq>>,
) -> impl IntoResponse {
    let req = body.map(|b| b.0).unwrap_or_default();
    let profile = match st.db.get_profile(&id) {
        Ok(Some(p)) => p,
        _ => return (StatusCode::NOT_FOUND, Json(serde_json::json!({ "ok": false, "error": "Profile not found" }))),
    };
    let settings = st.settings.read().unwrap().clone();
    let start_url = req
        .start_url
        .or_else(|| profile.start_pages.first().cloned())
        .unwrap_or_else(|| "https://browserleaks.com/javascript".into());
    match st
        .manager
        .launch(&st.db, &settings, &profile, true, Some(&start_url))
        .await
    {
        Ok(info) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "mode": "cloud_stream",
                "running": info,
                "stream_path": format!("/api/profiles/{}/stream", id)
            })),
        ),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

async fn stream_profile_ws(
    State(st): State<AppState>,
    Path(id): Path<String>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    let running = st.manager.get_running(&id).await;
    if let Some(info) = running {
        ws.on_upgrade(move |socket| handle_cloud_stream(socket, info.debug_port))
            .into_response()
    } else {
        (StatusCode::NOT_FOUND, "Profile is not running").into_response()
    }
}

async fn stop_profile(State(st): State<AppState>, Path(id): Path<String>) -> impl IntoResponse {
    let stopped = st.manager.stop(&id).await.unwrap_or(false);
    let settings = st.settings.read().unwrap().clone();
    if stopped && settings.auto_sync_on_close && !settings.workspace_key.trim().is_empty() {
        let _ = push_profile_to_cloud(&st.paths, &settings, &st.db, &id).await;
    }
    Json(serde_json::json!({ "ok": true, "stopped": stopped }))
}

async fn list_running(State(st): State<AppState>) -> impl IntoResponse {
    let running = st.manager.list_running().await;
    Json(serde_json::json!({ "ok": true, "count": running.len(), "running": running }))
}

async fn stop_all_running(State(st): State<AppState>) -> impl IntoResponse {
    let count = st.manager.stop_all().await;
    Json(serde_json::json!({ "ok": true, "stopped": count }))
}

async fn stealth_audit_profile(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let settings = st.settings.read().unwrap().clone();
    match run_stealth_audit(&st.db, &settings, &st.manager, &id).await {
        Ok(report) => (StatusCode::OK, Json(serde_json::json!({ "ok": true, "report": report }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

#[derive(Deserialize)]
struct CookieRobotReq {
    urls: Vec<String>,
    dwell_secs: Option<u64>,
}

async fn cookie_robot_profile(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<CookieRobotReq>,
) -> impl IntoResponse {
    let settings = st.settings.read().unwrap().clone();
    match run_cookie_robot(&st.db, &settings, &st.manager, &id, req.urls, req.dwell_secs.unwrap_or(3)).await {
        Ok(res) => (StatusCode::OK, Json(serde_json::json!({ "ok": true, "result": res }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

// === Cloud Sync, Sharing & Remote Cloud Nodes ===

#[derive(Deserialize)]
struct CreateWsReq {
    name: Option<String>,
}

async fn create_cloud_workspace(
    State(st): State<AppState>,
    Json(req): Json<CreateWsReq>,
) -> impl IntoResponse {
    let mut settings = st.settings.read().unwrap().clone();
    let client = reqwest::Client::new();
    let base = settings.cloud_url.trim_end_matches('/');
    match client
        .post(format!("{}/api/workspaces", base))
        .json(&serde_json::json!({ "name": req.name.unwrap_or_else(|| "OctoFree Workspace".into()) }))
        .send()
        .await
    {
        Ok(resp) => {
            let val: serde_json::Value = resp.json().await.unwrap_or(serde_json::json!({"ok": false}));
            if let Some(key) = val.get("workspace").and_then(|w| w.get("api_key")).and_then(|k| k.as_str()) {
                settings.workspace_key = key.to_string();
                let _ = st.paths.save_settings(&settings);
                *st.settings.write().unwrap() = settings;
            }
            (StatusCode::OK, Json(val))
        }
        Err(e) => (StatusCode::BAD_GATEWAY, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

async fn cloud_push_profile(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let settings = st.settings.read().unwrap().clone();
    match push_profile_to_cloud(&st.paths, &settings, &st.db, &id).await {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

async fn cloud_pull_profiles(State(st): State<AppState>) -> impl IntoResponse {
    let settings = st.settings.read().unwrap().clone();
    match pull_profiles_from_cloud(&st.paths, &settings, &st.db, None).await {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

#[derive(Deserialize)]
struct CreateShareReq {
    profile_id: String,
    mode: Option<String>,
    expires_in_hours: Option<u32>,
    max_uses: Option<u32>,
}

async fn cloud_create_share(
    State(st): State<AppState>,
    Json(req): Json<CreateShareReq>,
) -> impl IntoResponse {
    let settings = st.settings.read().unwrap().clone();
    match create_share_link(
        &st.paths,
        &settings,
        &st.db,
        &req.profile_id,
        req.mode.as_deref().unwrap_or("clone"),
        req.expires_in_hours.unwrap_or(72),
        req.max_uses.unwrap_or(10),
    )
    .await
    {
        Ok(res) => (StatusCode::OK, Json(serde_json::to_value(res).unwrap())),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

#[derive(Deserialize)]
struct ImportShareReq {
    token: String,
    passphrase: Option<String>,
}

async fn cloud_import_share(
    State(st): State<AppState>,
    Json(req): Json<ImportShareReq>,
) -> impl IntoResponse {
    let settings = st.settings.read().unwrap().clone();
    match import_share_token(&st.paths, &settings, &st.db, &req.token, req.passphrase.as_deref()).await {
        Ok(prof) => (StatusCode::OK, Json(serde_json::json!({ "ok": true, "profile": prof }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

async fn cloud_list_nodes(State(st): State<AppState>) -> impl IntoResponse {
    let settings = st.settings.read().unwrap().clone();
    if settings.workspace_key.trim().is_empty() {
        return Json(serde_json::json!({ "ok": true, "count": 0, "nodes": [] }));
    }
    let client = reqwest::Client::new();
    let base = settings.cloud_url.trim_end_matches('/');
    match client
        .get(format!("{}/api/cloud-nodes", base))
        .header("X-Workspace-Key", &settings.workspace_key)
        .send()
        .await
    {
        Ok(r) => Json(r.json().await.unwrap_or(serde_json::json!({"ok": false}))),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
    }
}

#[derive(Deserialize)]
struct CloudNodeLaunchReq {
    profile_id: String,
    start_url: Option<String>,
    cloud_url: Option<String>,
    workspace_key: Option<String>,
}

/// Called by Cloudflare Worker to launch a profile on this Cloud Browser Node.
async fn cloud_node_launch(
    State(st): State<AppState>,
    Json(req): Json<CloudNodeLaunchReq>,
) -> impl IntoResponse {
    let mut settings = st.settings.read().unwrap().clone();
    if let Some(u) = req.cloud_url {
        settings.cloud_url = u;
    }
    if let Some(k) = req.workspace_key {
        settings.workspace_key = k;
    }
    // Pull latest profile from R2 before launch
    let _ = pull_profiles_from_cloud(&st.paths, &settings, &st.db, Some(&req.profile_id)).await;
    let profile = match st.db.get_profile(&req.profile_id) {
        Ok(Some(p)) => p,
        _ => return (StatusCode::NOT_FOUND, Json(serde_json::json!({ "ok": false, "error": "Profile not found" }))),
    };
    match st
        .manager
        .launch(&st.db, &settings, &profile, true, req.start_url.as_deref())
        .await
    {
        Ok(info) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "running": info,
                "stream_path": format!("/api/profiles/{}/stream", req.profile_id)
            })),
        ),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

// === Proxies ===

async fn list_proxies(State(st): State<AppState>) -> impl IntoResponse {
    match st.db.list_proxies() {
        Ok(proxies) => Json(serde_json::json!({ "ok": true, "proxies": proxies })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
    }
}

#[derive(Deserialize)]
struct ProxyReq {
    title: Option<String>,
    protocol: Option<String>,
    host: String,
    port: u16,
    username: Option<String>,
    password: Option<String>,
    change_ip_url: Option<String>,
}

async fn create_proxy(State(st): State<AppState>, Json(req): Json<ProxyReq>) -> impl IntoResponse {
    let pr = ProxyConfig {
        id: format!("prx_{}", &Uuid::new_v4().simple().to_string()[..10]),
        title: req.title.unwrap_or_else(|| format!("{}:{}", req.host, req.port)),
        protocol: req.protocol.unwrap_or_else(|| "http".into()),
        host: req.host,
        port: req.port,
        username: req.username,
        password: req.password,
        change_ip_url: req.change_ip_url,
        last_ip: None,
        country: None,
        city: None,
        timezone: None,
        latency_ms: None,
        created_at: Utc::now().to_rfc3339(),
    };
    match st.db.upsert_proxy(&pr) {
        Ok(_) => (StatusCode::CREATED, Json(serde_json::json!({ "ok": true, "proxy": pr }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

async fn update_proxy(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(mut pr): Json<ProxyConfig>,
) -> impl IntoResponse {
    pr.id = id;
    match st.db.upsert_proxy(&pr) {
        Ok(_) => (StatusCode::OK, Json(serde_json::json!({ "ok": true, "proxy": pr }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

async fn delete_proxy(State(st): State<AppState>, Path(id): Path<String>) -> impl IntoResponse {
    let ok = st.db.delete_proxy(&id).unwrap_or(false);
    Json(serde_json::json!({ "ok": ok }))
}

#[derive(Deserialize)]
struct CheckProxyReq {
    proxy_url: Option<String>,
    proxy_id: Option<String>,
}

async fn check_proxy_handler(
    State(st): State<AppState>,
    Json(req): Json<CheckProxyReq>,
) -> impl IntoResponse {
    let mut proxy_rec = None;
    let url = if let Some(ref pid) = req.proxy_id {
        if let Ok(Some(pr)) = st.db.get_proxy(pid) {
            let u = pr.to_url();
            proxy_rec = Some(pr);
            u
        } else {
            None
        }
    } else {
        req.proxy_url.clone()
    };

    let res = check_proxy(url.as_deref()).await;
    if let Some(mut pr) = proxy_rec {
        if res.ok {
            pr.last_ip = res.ip.clone();
            pr.country = res.country.clone();
            pr.city = res.city.clone();
            pr.timezone = res.timezone.clone();
            pr.latency_ms = Some(res.latency_ms);
            let _ = st.db.upsert_proxy(&pr);
        }
    }
    Json(serde_json::json!({ "ok": res.ok, "result": res }))
}

// === Templates ===

async fn list_templates(State(st): State<AppState>) -> impl IntoResponse {
    match st.db.list_templates() {
        Ok(templates) => Json(serde_json::json!({ "ok": true, "templates": templates })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
    }
}

#[derive(Deserialize)]
struct CreateTemplateReq {
    name: String,
    os: Option<String>,
    tags: Option<Vec<String>>,
    start_pages: Option<Vec<String>>,
    extensions: Option<Vec<String>>,
    proxy_id: Option<String>,
}

async fn create_template(
    State(st): State<AppState>,
    Json(req): Json<CreateTemplateReq>,
) -> impl IntoResponse {
    let t = ProfileTemplate {
        id: format!("tpl_{}", &Uuid::new_v4().simple().to_string()[..10]),
        name: req.name,
        os: req.os.unwrap_or_else(|| "windows".into()),
        tags: req.tags.unwrap_or_default(),
        start_pages: req.start_pages.unwrap_or_default(),
        extensions: req.extensions.unwrap_or_default(),
        proxy_id: req.proxy_id,
        created_at: Utc::now().to_rfc3339(),
    };
    match st.db.upsert_template(&t) {
        Ok(_) => (StatusCode::CREATED, Json(serde_json::json!({ "ok": true, "template": t }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

async fn delete_template(State(st): State<AppState>, Path(id): Path<String>) -> impl IntoResponse {
    let ok = st.db.delete_template(&id).unwrap_or(false);
    Json(serde_json::json!({ "ok": ok }))
}


// === Optional Proxy Provider Plugins ===

async fn list_proxy_plugins(State(st): State<AppState>) -> impl IntoResponse {
    let settings = st.settings.read().unwrap().clone();
    #[allow(unused_mut)]
    let mut plugins: Vec<PluginInfo> = Vec::new();

    #[cfg(feature = "plugin-hellworld")]
    {
        let hw = hellworld::load_store(&st.paths.root);
        let enabled = settings.enabled_plugins.iter().any(|p| p == "hellworld");
        plugins.push(PluginInfo {
            id: "hellworld".into(),
            name: "Hellworld.io Proxy Generator".into(),
            version: "1.0.0".into(),
            description: "Optional plugin: connect your hellworld.io account, sync active plan credentials & GB balances, and generate 28-provider proxies directly inside New/Edit Profile → Proxy.".into(),
            optional: true,
            enabled,
            connected: !hw.creds.is_empty(),
            provider_count: hellworld::all_providers().len(),
            synced_plans: hw.creds.len(),
        });
    }

    Json(serde_json::json!({ "ok": true, "plugins": plugins }))
}

#[derive(Deserialize)]
struct TogglePluginReq {
    id: String,
    enabled: bool,
}

async fn toggle_plugin(
    State(st): State<AppState>,
    Json(req): Json<TogglePluginReq>,
) -> impl IntoResponse {
    let mut settings = st.settings.read().unwrap().clone();
    if req.enabled {
        if !settings.enabled_plugins.iter().any(|p| p == &req.id) {
            settings.enabled_plugins.push(req.id.clone());
        }
    } else {
        settings.enabled_plugins.retain(|p| p != &req.id);
    }
    if let Err(e) = st.paths.save_settings(&settings) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        );
    }
    *st.settings.write().unwrap() = settings.clone();
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "id": req.id,
            "enabled": req.enabled,
            "enabled_plugins": settings.enabled_plugins
        })),
    )
}

#[cfg(feature = "plugin-hellworld")]
async fn hw_state(State(st): State<AppState>) -> impl IntoResponse {
    let settings = st.settings.read().unwrap().clone();
    let enabled = settings.enabled_plugins.iter().any(|p| p == "hellworld");
    let store = hellworld::load_store(&st.paths.root);
    let masked_creds: std::collections::HashMap<String, serde_json::Value> = store
        .creds
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                serde_json::json!({
                    "user": v.user,
                    "has_pass": !v.pass.is_empty(),
                    "extra_count": v.extra.len()
                }),
            )
        })
        .collect();
    Json(serde_json::json!({
        "ok": true,
        "enabled": enabled,
        "connected": !store.creds.is_empty(),
        "email": store.email,
        "last_synced_at": store.last_synced_at,
        "creds": masked_creds,
        "usage": store.usage,
        "providers": hellworld::all_providers()
    }))
}

#[cfg(feature = "plugin-hellworld")]
#[derive(Deserialize)]
struct HwConnectReq {
    #[serde(default)]
    email: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    token: Option<String>,
}

#[cfg(feature = "plugin-hellworld")]
async fn hw_connect(
    State(st): State<AppState>,
    Json(req): Json<HwConnectReq>,
) -> impl IntoResponse {
    match hellworld::connect_and_sync(&st.paths.root, &req.email, &req.password, req.token.as_deref()).await {
        Ok((store, mapped, skipped)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "email": store.email,
                "mapped_plans": mapped,
                "skipped_templates": skipped,
                "active_providers": store.creds.keys().collect::<Vec<_>>(),
                "usage": store.usage,
                "last_synced_at": store.last_synced_at
            })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

#[cfg(feature = "plugin-hellworld")]
#[derive(Deserialize)]
struct HwCredsReq {
    provider: String,
    user: String,
    pass: String,
}

#[cfg(feature = "plugin-hellworld")]
async fn hw_set_creds(
    State(st): State<AppState>,
    Json(req): Json<HwCredsReq>,
) -> impl IntoResponse {
    let mut store = hellworld::load_store(&st.paths.root);
    if req.user.trim().is_empty() && req.pass.trim().is_empty() {
        store.creds.remove(&req.provider);
    } else {
        store.creds.insert(
            req.provider.clone(),
            hellworld::HwCredEntry {
                user: req.user.trim().to_string(),
                pass: req.pass,
                extra: vec![],
            },
        );
    }
    match hellworld::save_store(&st.paths.root, &store) {
        Ok(_) => (StatusCode::OK, Json(serde_json::json!({ "ok": true, "provider": req.provider }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

#[cfg(feature = "plugin-hellworld")]
#[derive(Deserialize)]
struct HwGenerateApiReq {
    #[serde(flatten)]
    gen: hellworld::GenerateProxyReq,
    #[serde(default)]
    save_to_library: bool,
    #[serde(default)]
    title_prefix: Option<String>,
}

#[cfg(feature = "plugin-hellworld")]
async fn hw_generate(
    State(st): State<AppState>,
    Json(req): Json<HwGenerateApiReq>,
) -> impl IntoResponse {
    match hellworld::generate_proxies(&st.paths.root, &req.gen) {
        Ok(list) => {
            let mut saved_ids = Vec::new();
            if req.save_to_library {
                for (idx, item) in list.iter().enumerate() {
                    let prefix = req
                        .title_prefix
                        .clone()
                        .unwrap_or_else(|| format!("HW {}", item.provider));
                    let pr = ProxyConfig {
                        id: format!("prx_{}", &Uuid::new_v4().simple().to_string()[..10]),
                        title: if list.len() > 1 {
                            format!("{} #{}", prefix, idx + 1)
                        } else {
                            prefix
                        },
                        protocol: item.protocol.clone(),
                        host: item.host.clone(),
                        port: item.port,
                        username: Some(item.username.clone()),
                        password: Some(item.password.clone()),
                        change_ip_url: None,
                        last_ip: None,
                        country: if req.gen.country.trim().is_empty() {
                            None
                        } else {
                            Some(req.gen.country.trim().to_uppercase())
                        },
                        city: if req.gen.city.trim().is_empty() {
                            None
                        } else {
                            Some(req.gen.city.trim().to_string())
                        },
                        timezone: None,
                        latency_ms: None,
                        created_at: Utc::now().to_rfc3339(),
                    };
                    if st.db.upsert_proxy(&pr).is_ok() {
                        saved_ids.push(pr.id);
                    }
                }
            }
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true,
                    "count": list.len(),
                    "proxies": list,
                    "saved_proxy_ids": saved_ids
                })),
            )
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}
