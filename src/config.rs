use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub port: u16,
    pub host: String,
    pub browser_binary: Option<String>,
    pub cloud_url: String,
    pub workspace_key: String,
    pub encryption_passphrase: String,
    pub auto_sync_on_close: bool,
    pub default_start_url: String,
    #[serde(default)]
    pub enabled_plugins: Vec<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            port: 58888,
            host: "127.0.0.1".to_string(),
            browser_binary: None,
            cloud_url: std::env::var("OCTOFREE_CLOUD_URL")
                .unwrap_or_else(|_| "https://octofree-cloud.michaelcord17.workers.dev".to_string()),
            workspace_key: std::env::var("OCTOFREE_WORKSPACE_KEY").unwrap_or_default(),
            encryption_passphrase: std::env::var("OCTOFREE_ENCRYPTION_KEY")
                .unwrap_or_else(|_| "octofree-local-default-key-change-me".to_string()),
            auto_sync_on_close: false,
            default_start_url: "https://browserleaks.com/javascript".to_string(),
            enabled_plugins: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub root: PathBuf,
    pub db_path: PathBuf,
    pub profiles_dir: PathBuf,
    pub extensions_dir: PathBuf,
    pub settings_path: PathBuf,
    pub stealth_ext_dir: PathBuf,
}

impl AppPaths {
    pub fn init() -> Result<Self> {
        let base = if let Ok(custom) = std::env::var("OCTOFREE_DATA_DIR") {
            PathBuf::from(custom)
        } else {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".octofree")
        };

        let profiles_dir = base.join("profiles");
        let extensions_dir = base.join("extensions");
        let stealth_ext_dir = base.join("stealth_ext");
        fs::create_dir_all(&profiles_dir)?;
        fs::create_dir_all(&extensions_dir)?;
        fs::create_dir_all(&stealth_ext_dir)?;

        Ok(Self {
            db_path: base.join("octofree.db"),
            settings_path: base.join("settings.json"),
            root: base,
            profiles_dir,
            extensions_dir,
            stealth_ext_dir,
        })
    }

    pub fn load_settings(&self) -> AppSettings {
        if let Ok(raw) = fs::read_to_string(&self.settings_path) {
            if let Ok(s) = serde_json::from_str::<AppSettings>(&raw) {
                return s;
            }
        }
        let def = AppSettings::default();
        let _ = self.save_settings(&def);
        def
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        let json = serde_json::to_string_pretty(settings)?;
        fs::write(&self.settings_path, json)?;
        Ok(())
    }

    pub fn profile_dir(&self, profile_id: &str) -> PathBuf {
        self.profiles_dir.join(profile_id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedBrowser {
    pub path: String,
    pub kind: String, // "cloakbrowser-stealth", "chrome", "edge", "chromium"
    pub is_patched_stealth: bool,
}

/// Auto-detect the best available browser binary.
/// Priority:
/// 1. User-configured binary
/// 2. CloakBrowser community stealth Chromium (~/.cloakbrowser/chromium-*) — C++-level fingerprint patches!
/// 3. System Google Chrome / Chromium / Edge
pub fn detect_browser(configured: Option<&str>) -> Option<DetectedBrowser> {
    if let Some(p) = configured {
        if !p.trim().is_empty() && Path::new(p).exists() {
            let is_stealth = p.to_lowercase().contains("cloakbrowser");
            return Some(DetectedBrowser {
                path: p.to_string(),
                kind: if is_stealth {
                    "cloakbrowser-stealth".into()
                } else {
                    "custom".into()
                },
                is_patched_stealth: is_stealth,
            });
        }
    }

    // 1. Check CloakBrowser stealth Chromium (prefer non-pro community builds so zero license needed!)
    if let Some(home) = dirs::home_dir() {
        let cb_root = home.join(".cloakbrowser");
        if cb_root.exists() {
            if let Ok(entries) = fs::read_dir(&cb_root) {
                let mut community_bins: Vec<PathBuf> = Vec::new();
                let mut other_bins: Vec<PathBuf> = Vec::new();
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if !name.starts_with("chromium-") {
                        continue;
                    }
                    let exe = if cfg!(windows) {
                        entry.path().join("chrome.exe")
                    } else if cfg!(target_os = "macos") {
                        entry
                            .path()
                            .join("Chromium.app/Contents/MacOS/Chromium")
                    } else {
                        entry.path().join("chrome")
                    };
                    if exe.exists() {
                        if name.contains("-pro") {
                            other_bins.push(exe);
                        } else {
                            community_bins.push(exe);
                        }
                    }
                }
                community_bins.sort();
                if let Some(best) = community_bins.last() {
                    return Some(DetectedBrowser {
                        path: best.to_string_lossy().to_string(),
                        kind: "cloakbrowser-stealth".into(),
                        is_patched_stealth: true,
                    });
                }
                other_bins.sort();
                if let Some(best) = other_bins.last() {
                    return Some(DetectedBrowser {
                        path: best.to_string_lossy().to_string(),
                        kind: "cloakbrowser-stealth".into(),
                        is_patched_stealth: true,
                    });
                }
            }
        }
    }

    // 2. Fallback to system Chrome / Chromium / Edge
    let candidates: Vec<(&str, &str)> = if cfg!(windows) {
        vec![
            (r"C:\Program Files\Google\Chrome\Application\chrome.exe", "chrome"),
            (r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe", "chrome"),
            (r"C:\Program Files\Chromium\Application\chrome.exe", "chromium"),
            (r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe", "edge"),
        ]
    } else if cfg!(target_os = "macos") {
        vec![
            ("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "chrome"),
            ("/Applications/Chromium.app/Contents/MacOS/Chromium", "chromium"),
            ("/Applications/Brave Browser.app/Contents/MacOS/Brave Browser", "brave"),
        ]
    } else {
        vec![
            ("/usr/bin/chromium", "chromium"),
            ("/usr/bin/chromium-browser", "chromium"),
            ("/usr/bin/google-chrome", "chrome"),
            ("/usr/bin/google-chrome-stable", "chrome"),
        ]
    };

    for (path, kind) in candidates {
        if Path::new(path).exists() {
            return Some(DetectedBrowser {
                path: path.to_string(),
                kind: kind.to_string(),
                is_patched_stealth: false,
            });
        }
    }
    None
}
