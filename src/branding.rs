use crate::db::Profile;
use anyhow::Result;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

/// Convert a `#RRGGBB` hex color into Chromium's signed 32-bit ARGB integer (`0xFFRRGGBB` as i32).
fn hex_to_chrome_argb(hex: &str) -> i32 {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() == 6 {
        if let Ok(rgb) = u32::from_str_radix(clean, 16) {
            return (0xFF00_0000u32 | rgb) as i32;
        }
    }
    // Default OctoFree electric blue (#3b82f6)
    0xFF3B_82F6u32 as i32
}

/// Apply Octo-style custom browser branding to a Chromium profile directory
/// purely via native Chromium `Preferences`, `Local State`, and `Bookmarks`.
/// Zero extensions or website JS injected — 100% stealth-safe!
pub fn apply_profile_branding(user_data_dir: &Path, profile: &Profile, server_port: u16) -> Result<()> {
    let default_dir = user_data_dir.join("Default");
    fs::create_dir_all(&default_dir)?;

    let ntp_url = format!("http://127.0.0.1:{}/ntp/{}", server_port, profile.id);
    let argb = hex_to_chrome_argb(&profile.color);
    let display_name = format!("OctoFree · {}", profile.title);

    // 1. Merge into Default/Preferences
    let prefs_path = default_dir.join("Preferences");
    let mut prefs: Value = fs::read_to_string(&prefs_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));

    if let Some(root) = prefs.as_object_mut() {
        // Profile name + clean exit state + disable password/signin nags
        let prof_obj = root
            .entry("profile")
            .or_insert_with(|| json!({}))
            .as_object_mut();
        if let Some(po) = prof_obj {
            po.insert("name".into(), json!(display_name));
            po.insert("exit_type".into(), json!("Normal"));
            po.insert("exited_cleanly".into(), json!(true));
            po.insert("password_manager_enabled".into(), json!(false));
        }

        // Native Chromium Dark Theme + per-profile accent color (Chrome Material You theme!)
        let browser_obj = root
            .entry("browser")
            .or_insert_with(|| json!({}))
            .as_object_mut();
        if let Some(bo) = browser_obj {
            bo.insert("has_seen_welcome_page".into(), json!(true));
            bo.insert("show_home_button".into(), json!(true));
            bo.insert("custom_chrome_frame".into(), json!(true));
            let theme_obj = bo
                .entry("theme")
                .or_insert_with(|| json!({}))
                .as_object_mut();
            if let Some(to) = theme_obj {
                to.insert("color_scheme2".into(), json!(2)); // 2 = Dark
                to.insert("user_color2".into(), json!(argb));
                to.insert("color_variant2".into(), json!(1)); // 1 = TonalSpot
                to.insert("is_grayscale2".into(), json!(false));
            }
        }

        // Branded homepage + bookmark bar always visible
        root.insert("homepage".into(), json!(ntp_url));
        root.insert("homepage_is_newtabpage".into(), json!(false));
        root.insert("credentials_enable_service".into(), json!(false));

        let bm_bar = root
            .entry("bookmark_bar")
            .or_insert_with(|| json!({}))
            .as_object_mut();
        if let Some(bb) = bm_bar {
            bb.insert("show_on_all_tabs".into(), json!(true));
        }

        let signin = root
            .entry("signin")
            .or_insert_with(|| json!({}))
            .as_object_mut();
        if let Some(si) = signin {
            si.insert("allowed".into(), json!(false));
            si.insert("allowed_on_next_startup".into(), json!(false));
        }
    }
    fs::write(&prefs_path, serde_json::to_string(&prefs)?)?;

    // 2. Update Local State so top-right profile pill shows profile name immediately
    let local_state_path = user_data_dir.join("Local State");
    let mut ls: Value = fs::read_to_string(&local_state_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    if let Some(root) = ls.as_object_mut() {
        let p_obj = root
            .entry("profile")
            .or_insert_with(|| json!({}))
            .as_object_mut();
        if let Some(po) = p_obj {
            let ic = po
                .entry("info_cache")
                .or_insert_with(|| json!({}))
                .as_object_mut();
            if let Some(icm) = ic {
                let def = icm
                    .entry("Default")
                    .or_insert_with(|| json!({}))
                    .as_object_mut();
                if let Some(dm) = def {
                    dm.insert("name".into(), json!(profile.title));
                    dm.insert("shortcut_name".into(), json!(display_name));
                    dm.insert("is_using_default_name".into(), json!(false));
                    dm.insert("profile_highlight_color".into(), json!(argb));
                }
            }
        }
    }
    fs::write(&local_state_path, serde_json::to_string(&ls)?)?;

    // 3. Seed OctoFree Bookmark Bar on first run (never overwrites user bookmarks)
    let bm_path = default_dir.join("Bookmarks");
    if !bm_path.exists() {
        let mut children = vec![
            json!({ "id": "10", "name": "OctoFree Home", "type": "url", "url": ntp_url }),
            json!({ "id": "11", "name": "IP & WebRTC Check", "type": "url", "url": "https://browserleaks.com/ip" }),
            json!({ "id": "12", "name": "Pixelscan", "type": "url", "url": "https://pixelscan.net/" }),
            json!({ "id": "13", "name": "BrowserLeaks JS", "type": "url", "url": "https://browserleaks.com/javascript" }),
        ];
        for (i, u) in profile.bookmarks.iter().enumerate() {
            if !u.trim().is_empty() {
                children.push(json!({
                    "id": format!("{}", 20 + i),
                    "name": u.trim(),
                    "type": "url",
                    "url": u.trim()
                }));
            }
        }
        let bm_json = json!({
            "version": 1,
            "roots": {
                "bookmark_bar": { "children": children, "id": "1", "name": "Bookmarks bar", "type": "folder" },
                "other": { "children": [], "id": "2", "name": "Other bookmarks", "type": "folder" },
                "synced": { "children": [], "id": "3", "name": "Mobile bookmarks", "type": "folder" }
            }
        });
        fs::write(&bm_path, serde_json::to_string_pretty(&bm_json)?)?;
    }

    Ok(())
}
