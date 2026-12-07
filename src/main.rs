mod api;
mod branding;
mod cloud_node;
mod config;
mod cookie_robot;
mod db;
mod fingerprint;
mod launcher;
mod plugins;
mod proxy_bridge;
mod stealth_audit;
mod sync;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::sync::{Arc, RwLock};
use uuid::Uuid;

#[derive(Parser)]
#[command(
    name = "octofree",
    version = "1.0.0",
    about = "OctoFree — Free, open-source, ultra-lightweight anti-detect browser & cloud profile manager in Rust"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the OctoFree local server & Web UI (default: http://127.0.0.1:58888)
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 58888)]
        port: u16,
        #[arg(long, default_value_t = false)]
        open: bool,
    },
    /// Run as a remote Cloud Browser Node (registers with Cloudflare Control Plane & streams headless stealth Chromium)
    CloudNode {
        #[arg(long, default_value = "0.0.0.0")]
        host: String,
        #[arg(long, default_value_t = 58888)]
        port: u16,
        #[arg(long, env = "OCTOFREE_NODE_PUBLIC_URL", default_value = "")]
        public_url: String,
        #[arg(long, env = "OCTOFREE_NODE_REGION", default_value = "us-east")]
        region: String,
        #[arg(long, env = "OCTOFREE_MAX_CONCURRENT", default_value_t = 10)]
        max_concurrent: usize,
    },
    /// List all local profiles
    List,
    /// Create a new stealth profile
    Create {
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "windows")]
        os: String,
        #[arg(long)]
        proxy: Option<String>,
        #[arg(long)]
        tag: Vec<String>,
    },
    /// Bulk-create N profiles (benchmark 100+ profiles effortlessly)
    BulkCreate {
        #[arg(long, default_value_t = 100)]
        count: usize,
        #[arg(long, default_value = "Profile")]
        prefix: String,
        #[arg(long, default_value = "windows")]
        os: String,
    },
    /// Launch a profile by ID
    Launch {
        profile_id: String,
        #[arg(long, default_value_t = false)]
        headless: bool,
        #[arg(long)]
        url: Option<String>,
    },
    /// Run automated Stealth & Fingerprint verification audit on a profile
    VerifyStealth {
        profile_id: String,
    },
    /// Run Cookie Robot on a profile
    CookieRobot {
        profile_id: String,
        #[arg(long)]
        urls: Vec<String>,
        #[arg(long, default_value_t = 3)]
        dwell: u64,
    },
    /// Push a profile to Cloudflare R2 + KV cloud sync
    SyncPush {
        profile_id: String,
    },
    /// Pull all profiles from Cloudflare R2 + KV cloud sync
    SyncPull,
    /// Create a one-click encrypted share token for a profile
    Share {
        profile_id: String,
        #[arg(long, default_value = "clone")]
        mode: String,
        #[arg(long, default_value_t = 72)]
        hours: u32,
    },
    /// Import a shared profile from a share token or URL
    ImportShare {
        token: String,
    },
    /// Benchmark creating & querying 150 profiles in SQLite
    Benchmark {
        #[arg(long, default_value_t = 150)]
        count: usize,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "octofree=info".into()),
        )
        .init();

    let cli = Cli::parse();
    let paths = config::AppPaths::init()?;
    let settings = paths.load_settings();
    let db = db::Database::open(&paths.db_path)?;
    let manager = launcher::BrowserManager::new(paths.clone());

    match cli.command.unwrap_or(Commands::Serve {
        host: settings.host.clone(),
        port: settings.port,
        open: false,
    }) {
        Commands::Serve { host, port, open } => {
            let mut active_settings = settings;
            active_settings.port = port;
            let state = api::AppState {
                paths: paths.clone(),
                db,
                manager: manager.clone(),
                settings: Arc::new(RwLock::new(active_settings.clone())),
            };
            let app = api::build_router(state);
            let addr = format!("{}:{}", host, port);
            let listener = tokio::net::TcpListener::bind(&addr).await?;
            let url = format!("http://{}:{}", host, port);
            println!("OctoFree v{} listening on {}", env!("CARGO_PKG_VERSION"), url);
            if open {
                // Launch OctoFree Manager in a dedicated chromeless native app window (--app=)
                // so it looks and feels like a standalone desktop app with zero Electron bloat.
                let app_dir = paths.root.join("app-shell");
                let _ = std::fs::create_dir_all(&app_dir);
                if let Some(browser) = config::detect_browser(active_settings.browser_binary.as_deref()) {
                    let _ = std::process::Command::new(&browser.path)
                        .args([
                            &format!("--app={}", url),
                            &format!("--user-data-dir={}", app_dir.to_string_lossy()),
                            "--window-size=1360,860",
                            "--force-dark-mode",
                            "--no-first-run",
                            "--no-default-browser-check",
                        ])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn();
                } else {
                    #[cfg(windows)]
                    {
                        let _ = std::process::Command::new("cmd")
                            .args(["/C", "start", &url])
                            .spawn();
                    }
                }
            }
            let mgr_shutdown = manager.clone();
            axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = tokio::signal::ctrl_c().await;
                    let stopped = mgr_shutdown.stop_all().await;
                    println!("\nShutting down OctoFree (stopped {} browsers).", stopped);
                })
                .await?;
        }
        Commands::CloudNode {
            host,
            port,
            public_url,
            region,
            max_concurrent,
        } => {
            let node_id = format!("node_{}", &Uuid::new_v4().simple().to_string()[..8]);
            cloud_node::spawn_cloud_node_heartbeat(
                settings.cloud_url.clone(),
                settings.workspace_key.clone(),
                node_id.clone(),
                public_url.clone(),
                region.clone(),
                max_concurrent,
                manager.clone(),
            );
            let state = api::AppState {
                paths,
                db,
                manager: manager.clone(),
                settings: Arc::new(RwLock::new(settings)),
            };
            let app = api::build_router(state);
            let addr = format!("{}:{}", host, port);
            let listener = tokio::net::TcpListener::bind(&addr).await?;
            println!(
                "OctoFree Cloud Browser Node [{}] listening on http://{} (region={})",
                node_id, addr, region
            );
            axum::serve(listener, app).await?;
        }
        Commands::List => {
            let profiles = db.list_profiles(false, None, None)?;
            println!("Total profiles: {}", profiles.len());
            for p in profiles {
                println!(
                    "{} | {:<24} | {:<7} | seed={} | tags={:?}",
                    p.id, p.title, p.fingerprint.os, p.fingerprint.seed, p.tags
                );
            }
        }
        Commands::Create {
            title,
            os,
            proxy,
            tag,
        } => {
            let now = chrono::Utc::now().to_rfc3339();
            let id = format!("prf_{}", &Uuid::new_v4().simple().to_string()[..12]);
            let p = db::Profile {
                id: id.clone(),
                title,
                description: String::new(),
                status: "Ready".into(),
                color: "#3b82f6".into(),
                pinned: false,
                tags: tag,
                start_pages: vec![],
                bookmarks: vec![],
                extensions: vec![],
                proxy_id: None,
                inline_proxy: proxy,
                fingerprint: fingerprint::FingerprintConfig::generate(Some(&os)),
                cookies_json: None,
                password_protected: false,
                cloud_synced: false,
                last_synced_at: None,
                deleted_at: None,
                created_at: now.clone(),
                updated_at: now,
            };
            db.upsert_profile(&p)?;
            println!("{}", serde_json::to_string_pretty(&p)?);
        }
        Commands::BulkCreate { count, prefix, os } => {
            let t0 = std::time::Instant::now();
            let created = db.bulk_create_profiles(count, &prefix, &os, vec!["bulk".into()])?;
            println!(
                "Created {} profiles in {:.2}ms",
                created.len(),
                t0.elapsed().as_secs_f64() * 1000.0
            );
        }
        Commands::Launch {
            profile_id,
            headless,
            url,
        } => {
            let p = db
                .get_profile(&profile_id)?
                .ok_or_else(|| anyhow::anyhow!("Profile {} not found", profile_id))?;
            let info = manager
                .launch(&db, &settings, &p, headless, url.as_deref())
                .await?;
            println!("{}", serde_json::to_string_pretty(&info)?);
            println!("Press Ctrl+C to close browser...");
            let _ = tokio::signal::ctrl_c().await;
            let _ = manager.stop(&profile_id).await;
        }
        Commands::VerifyStealth { profile_id } => {
            let report = stealth_audit::run_stealth_audit(&db, &settings, &manager, &profile_id).await?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Commands::CookieRobot {
            profile_id,
            urls,
            dwell,
        } => {
            let res = cookie_robot::run_cookie_robot(&db, &settings, &manager, &profile_id, urls, dwell).await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::SyncPush { profile_id } => {
            let res = sync::push_profile_to_cloud(&paths, &settings, &db, &profile_id).await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::SyncPull => {
            let res = sync::pull_profiles_from_cloud(&paths, &settings, &db, None).await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::Share {
            profile_id,
            mode,
            hours,
        } => {
            let res = sync::create_share_link(&paths, &settings, &db, &profile_id, &mode, hours, 10).await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::ImportShare { token } => {
            let prof = sync::import_share_token(&paths, &settings, &db, &token, None).await?;
            println!("{}", serde_json::to_string_pretty(&prof)?);
        }
        Commands::Benchmark { count } => {
            let tmp_db_path = std::env::temp_dir().join(format!("octofree_bench_{}.db", Uuid::new_v4()));
            let bench_db = db::Database::open(&tmp_db_path)?;
            let t0 = std::time::Instant::now();
            let created = bench_db.bulk_create_profiles(count, "Bench", "windows", vec!["bench".into()])?;
            let create_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let t1 = std::time::Instant::now();
            let listed = bench_db.list_profiles(false, None, None)?;
            let list_ms = t1.elapsed().as_secs_f64() * 1000.0;

            let t2 = std::time::Instant::now();
            let searched = bench_db.list_profiles(false, Some("Bench #100"), None)?;
            let search_ms = t2.elapsed().as_secs_f64() * 1000.0;

            drop(bench_db);
            let _ = std::fs::remove_file(&tmp_db_path);
            let _ = std::fs::remove_file(tmp_db_path.with_extension("db-wal"));
            let _ = std::fs::remove_file(tmp_db_path.with_extension("db-shm"));

            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "profiles_created": created.len(),
                    "create_ms": (create_ms * 100.0).round() / 100.0,
                    "list_all_count": listed.len(),
                    "list_all_ms": (list_ms * 100.0).round() / 100.0,
                    "search_hits": searched.len(),
                    "search_ms": (search_ms * 100.0).round() / 100.0
                }))?
            );
        }
    }
    Ok(())
}
