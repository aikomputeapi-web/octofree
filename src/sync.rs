use crate::config::{AppPaths, AppSettings};
use crate::db::{Database, Profile};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{anyhow, Result};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Cursor;
use std::path::Path;

/// Directories inside Chromium user-data-dir that are disposable caches — skip them
/// so profile archives stay tiny (~100KB–2MB) and sync in <1 second!
const SKIP_DIRS: &[&str] = &[
    "Cache",
    "Code Cache",
    "GPUCache",
    "GrShaderCache",
    "GraphiteDawnCache",
    "ShaderCache",
    "DawnWebGPUCache",
    "DawnGraphiteCache",
    "Crashpad",
    "component_crx_cache",
    "BrowserMetrics",
    "Safe Browsing",
    "OptimizationGuidePredictionModels",
    "WidevineCdm",
    "OnDeviceHeadSuggestModel",
    "Service Worker",
];

fn derive_key(passphrase: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(passphrase.as_bytes());
    let res = hasher.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&res);
    key
}

/// Pack a profile's user-data-dir (skipping caches) into a gzipped tar and encrypt with AES-256-GCM.
/// Format: [12-byte nonce][ciphertext+tag]
pub fn pack_and_encrypt_profile(profile_dir: &Path, passphrase: &str) -> Result<Vec<u8>> {
    let mut tar_gz = Vec::new();
    {
        let enc = GzEncoder::new(&mut tar_gz, Compression::fast());
        let mut tar = tar::Builder::new(enc);
        if profile_dir.exists() {
            append_filtered_dir(&mut tar, profile_dir, Path::new(""))?;
        }
        tar.finish()?;
    }

    let key = derive_key(passphrase);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| anyhow!("Cipher init: {}", e))?;
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, tar_gz.as_ref())
        .map_err(|e| anyhow!("Encrypt failed: {}", e))?;

    let mut out = Vec::with_capacity(12 + ciphertext.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Decrypt an AES-256-GCM profile blob and extract it into `profile_dir`.
pub fn decrypt_and_unpack_profile(blob: &[u8], profile_dir: &Path, passphrase: &str) -> Result<()> {
    if blob.len() < 13 {
        return Err(anyhow!("Encrypted blob too short"));
    }
    let key = derive_key(passphrase);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| anyhow!("Cipher init: {}", e))?;
    let nonce = Nonce::from_slice(&blob[..12]);
    let plaintext = cipher
        .decrypt(nonce, &blob[12..])
        .map_err(|_| anyhow!("Decryption failed — wrong encryption passphrase or corrupted archive"))?;

    std::fs::create_dir_all(profile_dir)?;
    let dec = GzDecoder::new(Cursor::new(plaintext));
    let mut archive = tar::Archive::new(dec);
    archive.unpack(profile_dir)?;
    Ok(())
}

fn append_filtered_dir<W: std::io::Write>(
    tar: &mut tar::Builder<W>,
    abs_dir: &Path,
    rel_prefix: &Path,
) -> Result<()> {
    let entries = match std::fs::read_dir(abs_dir) {
        Ok(e) => e,
        Err(_) => return Ok(()),
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if SKIP_DIRS.iter().any(|s| name_str.eq_ignore_ascii_case(s)) {
            continue;
        }
        if name_str.starts_with("Singleton") || name_str.ends_with(".lock") || name_str == "LOCK" {
            continue;
        }
        let abs_path = entry.path();
        let rel_path = rel_prefix.join(&name);
        if abs_path.is_dir() {
            append_filtered_dir(tar, &abs_path, &rel_path)?;
        } else if abs_path.is_file() {
            // Skip files > 25MB (e.g. huge media caches)
            if let Ok(meta) = entry.metadata() {
                if meta.len() > 25 * 1024 * 1024 {
                    continue;
                }
            }
            let _ = tar.append_path_with_name(&abs_path, &rel_path);
        }
    }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ShareResponse {
    pub ok: bool,
    pub token: Option<String>,
    pub share_url: Option<String>,
    pub expires_at: Option<String>,
    pub has_blob: Option<bool>,
    pub error: Option<String>,
}

/// Push a profile's metadata + encrypted data directory to Cloudflare Workers + R2.
pub async fn push_profile_to_cloud(
    paths: &AppPaths,
    settings: &AppSettings,
    db: &Database,
    profile_id: &str,
) -> Result<serde_json::Value> {
    if settings.workspace_key.trim().is_empty() {
        return Err(anyhow!("No Cloud Workspace Key configured. Create or paste one in Cloud Sync."));
    }
    let mut profile = db
        .get_profile(profile_id)?
        .ok_or_else(|| anyhow!("Profile not found"))?;

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()?;
    let base = settings.cloud_url.trim_end_matches('/');

    // 1. Upload metadata to Cloudflare KV
    let meta_resp = client
        .put(format!("{}/api/profiles/{}", base, profile.id))
        .header("X-Workspace-Key", &settings.workspace_key)
        .json(&profile)
        .send()
        .await?;
    if !meta_resp.status().is_success() {
        let txt = meta_resp.text().await.unwrap_or_default();
        return Err(anyhow!("Cloud metadata upload failed: {}", txt));
    }

    // 2. Pack, encrypt, and upload browser data dir to Cloudflare R2
    let pdir = paths.profile_dir(&profile.id);
    let mut blob_size = 0usize;
    if pdir.exists() {
        let blob = pack_and_encrypt_profile(&pdir, &settings.encryption_passphrase)?;
        blob_size = blob.len();
        let blob_resp = client
            .put(format!("{}/api/profiles/{}/blob", base, profile.id))
            .header("X-Workspace-Key", &settings.workspace_key)
            .header("Content-Type", "application/octet-stream")
            .body(blob)
            .send()
            .await?;
        if !blob_resp.status().is_success() {
            let txt = blob_resp.text().await.unwrap_or_default();
            return Err(anyhow!("Cloud R2 blob upload failed: {}", txt));
        }
    }

    profile.cloud_synced = true;
    profile.last_synced_at = Some(chrono::Utc::now().to_rfc3339());
    profile.updated_at = chrono::Utc::now().to_rfc3339();
    db.upsert_profile(&profile)?;

    Ok(serde_json::json!({
        "ok": true,
        "profile_id": profile.id,
        "blob_bytes": blob_size,
        "synced_at": profile.last_synced_at
    }))
}

/// Pull all profiles (or a specific profile) from Cloudflare KV + R2 into local SQLite & disk.
pub async fn pull_profiles_from_cloud(
    paths: &AppPaths,
    settings: &AppSettings,
    db: &Database,
    only_profile_id: Option<&str>,
) -> Result<serde_json::Value> {
    if settings.workspace_key.trim().is_empty() {
        return Err(anyhow!("No Cloud Workspace Key configured"));
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()?;
    let base = settings.cloud_url.trim_end_matches('/');

    let list_val: serde_json::Value = client
        .get(format!("{}/api/profiles", base))
        .header("X-Workspace-Key", &settings.workspace_key)
        .send()
        .await?
        .json()
        .await?;

    let arr = list_val
        .get("profiles")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();

    let mut pulled = 0usize;
    let mut blobs_unpacked = 0usize;

    for item in arr {
        let mut prof: Profile = match serde_json::from_value(item) {
            Ok(p) => p,
            Err(_) => continue,
        };
        if let Some(target) = only_profile_id {
            if prof.id != target {
                continue;
            }
        }
        prof.cloud_synced = true;
        db.upsert_profile(&prof)?;
        pulled += 1;

        // Try downloading R2 blob
        if let Ok(resp) = client
            .get(format!("{}/api/profiles/{}/blob", base, prof.id))
            .header("X-Workspace-Key", &settings.workspace_key)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(bytes) = resp.bytes().await {
                    let pdir = paths.profile_dir(&prof.id);
                    if decrypt_and_unpack_profile(&bytes, &pdir, &settings.encryption_passphrase).is_ok() {
                        blobs_unpacked += 1;
                    }
                }
            }
        }
    }

    Ok(serde_json::json!({
        "ok": true,
        "pulled_profiles": pulled,
        "blobs_unpacked": blobs_unpacked
    }))
}

/// Create a one-click share token for a profile (uploads latest encrypted snapshot first).
pub async fn create_share_link(
    paths: &AppPaths,
    settings: &AppSettings,
    db: &Database,
    profile_id: &str,
    mode: &str,
    expires_in_hours: u32,
    max_uses: u32,
) -> Result<ShareResponse> {
    // Ensure latest snapshot is pushed
    let _ = push_profile_to_cloud(paths, settings, db, profile_id).await?;
    let profile = db
        .get_profile(profile_id)?
        .ok_or_else(|| anyhow!("Profile not found"))?;

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let base = settings.cloud_url.trim_end_matches('/');

    let resp: ShareResponse = client
        .post(format!("{}/api/shares", base))
        .header("X-Workspace-Key", &settings.workspace_key)
        .json(&serde_json::json!({
            "profile_id": profile.id,
            "profile_meta": profile,
            "mode": mode,
            "expires_in_hours": expires_in_hours,
            "max_uses": max_uses
        }))
        .send()
        .await?
        .json()
        .await?;

    Ok(resp)
}

/// Import a shared profile from a share token or share URL into local SQLite + disk.
pub async fn import_share_token(
    paths: &AppPaths,
    settings: &AppSettings,
    db: &Database,
    token_or_url: &str,
    passphrase_override: Option<&str>,
) -> Result<Profile> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()?;
    let base = settings.cloud_url.trim_end_matches('/');
    let url = if token_or_url.starts_with("http://") || token_or_url.starts_with("https://") {
        token_or_url.trim().to_string()
    } else {
        format!("{}/api/shares/{}", base, token_or_url.trim())
    };

    let data: serde_json::Value = client.get(&url).send().await?.json().await?;
    if !data.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        let msg = data
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("Share import failed");
        return Err(anyhow!("{}", msg));
    }

    let share = data
        .get("share")
        .ok_or_else(|| anyhow!("Malformed share response"))?;
    let mut prof: Profile = serde_json::from_value(
        share
            .get("profile_meta")
            .cloned()
            .ok_or_else(|| anyhow!("Missing profile_meta"))?,
    )?;

    // Assign a fresh local ID on clone so it never clobbers existing local profiles
    let mode = share.get("mode").and_then(|v| v.as_str()).unwrap_or("clone");
    if mode == "clone" {
        prof.id = format!(
            "prf_{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        prof.title = format!("{} (Shared)", prof.title);
    }
    prof.updated_at = chrono::Utc::now().to_rfc3339();
    db.upsert_profile(&prof)?;

    // Download & unpack encrypted blob if attached
    if let Some(blob_url) = share.get("blob_url").and_then(|v| v.as_str()) {
        if let Ok(resp) = client.get(blob_url).send().await {
            if resp.status().is_success() {
                if let Ok(bytes) = resp.bytes().await {
                    let pass = passphrase_override.unwrap_or(&settings.encryption_passphrase);
                    let pdir = paths.profile_dir(&prof.id);
                    let _ = decrypt_and_unpack_profile(&bytes, &pdir, pass);
                }
            }
        }
    }

    Ok(prof)
}
