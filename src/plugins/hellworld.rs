use anyhow::{anyhow, Result};
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const BASE_URL: &str = "https://hellworld.io";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HwCredEntry {
    pub user: String,
    pub pass: String,
    #[serde(default)]
    pub extra: Vec<HwSimpleCred>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HwSimpleCred {
    pub user: String,
    pub pass: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HwUsage {
    pub limit_gb: f64,
    pub used_gb: f64,
    pub end_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HwStore {
    pub email: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub last_synced_at: Option<String>,
    #[serde(default)]
    pub creds: HashMap<String, HwCredEntry>,
    #[serde(default)]
    pub usage: HashMap<String, HwUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HwProviderMeta {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub grammar_on: &'static str, // "user" | "pass"
    pub target_modes: Vec<&'static str>,
    pub sticky: bool,
    pub server_region: bool,
    pub static_gateway: bool,
    pub note: &'static str,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GenerateProxyReq {
    pub provider: String,
    #[serde(default = "def_http")]
    pub protocol: String, // "http" | "socks5"
    #[serde(default = "def_sticky")]
    pub session_type: String, // "sticky" | "rotating"
    #[serde(default = "def_lifetime")]
    pub lifetime: String, // "1m" | "10m" | "30m" | "1h" | "6h" | "24h"
    #[serde(default = "def_sess_time")]
    pub session_time: u32, // minutes
    #[serde(default = "def_mode")]
    pub target_mode: String, // "default" | "country" | "city" | "asn" | "zip"
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub city: String,
    #[serde(default)]
    pub zip: String,
    #[serde(default)]
    pub asn: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub isp: String,
    #[serde(default = "def_region")]
    pub server_region: String, // "default" | "eu" | "asia"
    #[serde(default)]
    pub host_override: String,
    #[serde(default)]
    pub port_override: String,
    #[serde(default)]
    pub user_override: String,
    #[serde(default)]
    pub pass_override: String,
    #[serde(default = "def_count")]
    pub count: usize,
}

fn def_http() -> String { "http".into() }
fn def_sticky() -> String { "sticky".into() }
fn def_lifetime() -> String { "30m".into() }
fn def_sess_time() -> u32 { 30 }
fn def_mode() -> String { "default".into() }
fn def_region() -> String { "default".into() }
fn def_count() -> usize { 1 }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneratedProxy {
    pub provider: String,
    pub protocol: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub session_id: String,
    pub url: String,
    pub line: String,
}

pub fn store_path(octofree_root: &Path) -> PathBuf {
    let dir = octofree_root.join("plugins");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("hellworld.json")
}

pub fn load_store(octofree_root: &Path) -> HwStore {
    let p = store_path(octofree_root);
    if let Ok(raw) = std::fs::read_to_string(&p) {
        if let Ok(s) = serde_json::from_str::<HwStore>(&raw) {
            return s;
        }
    }
    HwStore::default()
}

pub fn save_store(octofree_root: &Path, store: &HwStore) -> Result<()> {
    let p = store_path(octofree_root);
    std::fs::write(p, serde_json::to_string_pretty(store)?)?;
    Ok(())
}

/// Login to hellworld.io (or use an existing Bearer token) and pull all active proxy plans + GB balances.
pub async fn connect_and_sync(
    octofree_root: &Path,
    email: &str,
    password: &str,
    bearer_token: Option<&str>,
) -> Result<(HwStore, usize, usize)> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36")
        .build()?;

    let token = if let Some(t) = bearer_token.filter(|s| !s.trim().is_empty()) {
        t.trim().trim_start_matches("Bearer ").to_string()
    } else {
        let login_resp = client
            .post(format!("{}/hellworld/user/login", BASE_URL))
            .header("Origin", BASE_URL)
            .header("Referer", format!("{}/login", BASE_URL))
            .header("Accept", "application/json, text/plain, */*")
            .json(&serde_json::json!({
                "userEmail": email.trim(),
                "userPassword": password
            }))
            .send()
            .await?;

        let status = login_resp.status();
        let body_txt = login_resp.text().await?;
        let j: serde_json::Value = serde_json::from_str(&body_txt).unwrap_or(serde_json::Value::Null);

        let data_val = match j.get("data") {
            Some(serde_json::Value::String(s)) => serde_json::from_str::<serde_json::Value>(s).unwrap_or(serde_json::Value::Null),
            Some(v) => v.clone(),
            None => serde_json::Value::Null,
        };

        data_val
            .get("token")
            .and_then(|v| v.as_str())
            .or_else(|| j.get("token").and_then(|v| v.as_str()))
            .map(String::from)
            .ok_or_else(|| {
                let msg = j
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("Login failed");
                anyhow!("Hellworld login failed (HTTP {}): {}", status.as_u16(), msg)
            })?
    };

    // Fetch active plans
    let plans_resp = client
        .get(format!("{}/hellworld/flow/getList", BASE_URL))
        .header("Authorization", format!("Bearer {}", token))
        .header("Origin", BASE_URL)
        .header("Referer", format!("{}/", BASE_URL))
        .header("Accept", "application/json, text/plain, */*")
        .send()
        .await?;

    let p_status = plans_resp.status();
    let pj: serde_json::Value = plans_resp.json().await?;
    let code_ok = pj.get("code").and_then(|c| c.as_i64()) == Some(200)
        || pj.get("code").and_then(|c| c.as_str()) == Some("200");
    if !p_status.is_success() || !code_ok {
        let msg = pj
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("Failed to fetch plans");
        return Err(anyhow!("Hellworld plans fetch failed: {}", msg));
    }

    let plans = pj
        .get("data")
        .and_then(|d| d.as_array())
        .cloned()
        .unwrap_or_default();

    let mut store = load_store(octofree_root);
    store.email = email.trim().to_string();
    store.token = token;
    store.last_synced_at = Some(chrono::Utc::now().to_rfc3339());

    let valid_ids: Vec<&'static str> = all_providers().iter().map(|p| p.id).collect();
    let mut mapped = 0usize;
    let mut skipped = 0usize;
    let mut new_usage: HashMap<String, HwUsage> = HashMap::new();

    for plan in &plans {
        let flow_type = plan.get("flowType").and_then(|v| v.as_str()).unwrap_or("");
        if !valid_ids.contains(&flow_type) {
            skipped += 1;
            continue;
        }
        let user = plan.get("flowNo").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let pass = plan.get("flowPwd").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if user.is_empty() && pass.is_empty() {
            skipped += 1;
            continue;
        }

        let entry = store.creds.entry(flow_type.to_string()).or_insert_with(|| HwCredEntry {
            user: String::new(),
            pass: String::new(),
            extra: vec![],
        });
        if entry.user.is_empty() && entry.pass.is_empty() {
            entry.user = user;
            entry.pass = pass;
        } else if entry.user != user || entry.pass != pass {
            if !entry.extra.iter().any(|x| x.user == user && x.pass == pass) {
                entry.extra.push(HwSimpleCred { user, pass });
            }
        }
        mapped += 1;

        let limit_gb = plan.get("flowLimit").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let used_gb = plan.get("flowUsed").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let end_time = plan
            .get("flowEndTime")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let u = new_usage.entry(flow_type.to_string()).or_insert_with(|| HwUsage {
            limit_gb: 0.0,
            used_gb: 0.0,
            end_time: String::new(),
        });
        u.limit_gb += limit_gb;
        u.used_gb = ((u.used_gb + used_gb) * 1000.0).round() / 1000.0;
        if end_time > u.end_time {
            u.end_time = end_time;
        }
    }
    store.usage = new_usage;
    save_store(octofree_root, &store)?;
    Ok((store, mapped, skipped))
}

pub fn all_providers() -> Vec<HwProviderMeta> {
    vec![
        // Residential
        HwProviderMeta { id: "Geofast", label: "Geofast", group: "Residential", grammar_on: "user", target_modes: vec!["default", "country"], sticky: true, server_region: false, static_gateway: false, note: "Country targeting; -session- sticky (10 chars)." },
        HwProviderMeta { id: "HD-Geonode", label: "Geonode", group: "Residential", grammar_on: "user", target_modes: vec!["default", "country", "city", "asn"], sticky: true, server_region: false, static_gateway: false, note: "Sticky port 10000 / rotating 9000; US states full name." },
        HwProviderMeta { id: "OG-geonode", label: "Geonode (OG pool)", group: "Residential", grammar_on: "user", target_modes: vec!["default", "country", "city", "asn"], sticky: true, server_region: false, static_gateway: false, note: "Original Geonode pool." },
        HwProviderMeta { id: "HD-Oxylab", label: "Oxlabs", group: "Residential", grammar_on: "pass", target_modes: vec!["default", "country", "city"], sticky: true, server_region: true, static_gateway: false, note: "Grammar on password; default/eu/asia pools." },
        HwProviderMeta { id: "HD-Smart", label: "Smartproxy", group: "Residential", grammar_on: "pass", target_modes: vec!["default", "country", "zip"], sticky: true, server_region: true, static_gateway: false, note: "Grammar on password; country + US ZIP." },
        HwProviderMeta { id: "HD-Lumi", label: "Lumi (Bright Data)", group: "Residential", grammar_on: "pass", target_modes: vec!["default", "country", "city", "asn"], sticky: true, server_region: true, static_gateway: false, note: "Grammar on password; US 2-letter states, ZIP, OS." },
        HwProviderMeta { id: "HD-Packetstream", label: "PacketStream", group: "Residential", grammar_on: "pass", target_modes: vec!["default", "country"], sticky: true, server_region: true, static_gateway: false, note: "Grammar on password; GB->UK." },
        HwProviderMeta { id: "HD-Iproyal", label: "IPRoyal", group: "Residential", grammar_on: "pass", target_modes: vec!["default", "country", "city"], sticky: true, server_region: true, static_gateway: false, note: "Grammar on password; _state/_city/_session/_device." },
        HwProviderMeta { id: "HD-Netnut", label: "NetNut", group: "Residential", grammar_on: "pass", target_modes: vec!["default", "country", "city"], sticky: true, server_region: true, static_gateway: false, note: "Grammar on password; numeric -sid-." },
        HwProviderMeta { id: "HD-Goat", label: "Goatx", group: "Residential", grammar_on: "pass", target_modes: vec!["default", "country"], sticky: true, server_region: false, static_gateway: false, note: "Per-country pool host (usax/geox/ukx/...)." },
        HwProviderMeta { id: "ET-Hearth", label: "Hearth", group: "Residential", grammar_on: "user", target_modes: vec!["default", "country", "city"], sticky: true, server_region: false, static_gateway: false, note: "country->region->city->isp; sticky ttl 1..240m." },
        // Mobile
        HwProviderMeta { id: "FP-Mobile", label: "Mobile 4G", group: "Mobile", grammar_on: "user", target_modes: vec!["default", "country"], sticky: true, server_region: false, static_gateway: false, note: "-package-mobile; -time-N for non-30m." },
        HwProviderMeta { id: "US-Mobile", label: "US Mobile", group: "Mobile", grammar_on: "user", target_modes: vec!["default"], sticky: true, server_region: false, static_gateway: false, note: "US-only mobile pool." },
        HwProviderMeta { id: "ET-Mobile", label: "ET Mobile", group: "Mobile", grammar_on: "user", target_modes: vec!["default", "country"], sticky: true, server_region: false, static_gateway: false, note: "-sid-N-ttl-Nm sticky." },
        // Unlimited
        HwProviderMeta { id: "FP-UnlimitedISP", label: "Unlimited ISP", group: "Unlimited", grammar_on: "user", target_modes: vec!["default", "country"], sticky: true, server_region: false, static_gateway: false, note: "US only; -time-N-session-N." },
        HwProviderMeta { id: "FP-UnlimitedISP-EU", label: "Unlimited ISP EU", group: "Unlimited", grammar_on: "user", target_modes: vec!["default", "country"], sticky: true, server_region: false, static_gateway: false, note: "FR/NL only." },
        HwProviderMeta { id: "FP-UnlimitedResidential", label: "Unlimited Residential", group: "Unlimited", grammar_on: "user", target_modes: vec!["default", "country", "city"], sticky: true, server_region: false, static_gateway: true, note: "Dedicated server IP (set host:port override)." },
        // Datacenter / ISP
        HwProviderMeta { id: "FP-Datacenter", label: "Datacenter", group: "Datacenter", grammar_on: "user", target_modes: vec!["default"], sticky: false, server_region: false, static_gateway: true, note: "Static gateway from dashboard." },
        HwProviderMeta { id: "FP-IPv6Datacenter", label: "IPv6 Datacenter", group: "Datacenter", grammar_on: "user", target_modes: vec!["default"], sticky: false, server_region: false, static_gateway: true, note: "Static IPv6 gateway from dashboard." },
        HwProviderMeta { id: "FP-IPv6Residential", label: "IPv6 Residential", group: "Residential", grammar_on: "user", target_modes: vec!["default"], sticky: false, server_region: false, static_gateway: true, note: "Static IPv6 residential from dashboard." },
        HwProviderMeta { id: "FP-ISP", label: "ISP (static)", group: "ISP", grammar_on: "user", target_modes: vec!["default"], sticky: false, server_region: false, static_gateway: true, note: "Pre-provisioned static ISP line." },
        HwProviderMeta { id: "HD-ISP", label: "ISP V1 (static)", group: "ISP", grammar_on: "user", target_modes: vec!["default"], sticky: false, server_region: false, static_gateway: true, note: "Pre-provisioned static ISP line." },
        HwProviderMeta { id: "HD-ISP-V3", label: "ISP V3 (static)", group: "ISP", grammar_on: "user", target_modes: vec!["default"], sticky: false, server_region: false, static_gateway: true, note: "Pre-provisioned static ISP line." },
        // F-Series
        HwProviderMeta { id: "F-Netnut", label: "F-Netnut", group: "F-Series", grammar_on: "user", target_modes: vec!["default", "country", "city", "asn"], sticky: true, server_region: false, static_gateway: false, note: "fresi gateway; sticky -time-long." },
        HwProviderMeta { id: "F-Iproyal", label: "F-IPRoyal", group: "F-Series", grammar_on: "user", target_modes: vec!["default", "country", "city"], sticky: true, server_region: false, static_gateway: false, note: "fresi gateway; sticky -time-{sec}." },
        HwProviderMeta { id: "F-Oxylab", label: "F-Oxylab", group: "F-Series", grammar_on: "user", target_modes: vec!["default", "country", "city", "asn", "zip"], sticky: true, server_region: false, static_gateway: false, note: "fresi gateway; -state-{cc}_{state}." },
        HwProviderMeta { id: "F-Lumi", label: "F-Lumi", group: "F-Series", grammar_on: "user", target_modes: vec!["default", "country", "city", "asn"], sticky: true, server_region: false, static_gateway: false, note: "fresi gateway; 2-letter state." },
        HwProviderMeta { id: "F-Private", label: "F-Private", group: "F-Series", grammar_on: "user", target_modes: vec!["default", "country", "city"], sticky: true, server_region: false, static_gateway: false, note: "fresi gateway; sticky -time-{sec}." },
    ]
}

fn rand_alnum(n: usize) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    (0..n).map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char).collect()
}

fn rand_num(n: usize) -> String {
    let mut rng = rand::thread_rng();
    (0..n).map(|_| char::from(b'0' + rng.gen_range(0..10))).collect()
}

fn lifetime_minutes(lt: &str) -> u32 {
    match lt {
        "1m" => 1,
        "10m" => 10,
        "30m" => 30,
        "1h" => 60,
        "6h" => 360,
        "24h" => 1440,
        _ => 30,
    }
}

fn us_state_pair(input: &str) -> Option<(&'static str, &'static str)> {
    const STATES: &[(&str, &str)] = &[
        ("alabama", "al"), ("alaska", "ak"), ("arizona", "az"), ("arkansas", "ar"), ("california", "ca"),
        ("colorado", "co"), ("connecticut", "ct"), ("delaware", "de"), ("districtofcolumbia", "dc"),
        ("florida", "fl"), ("georgia", "ga"), ("hawaii", "hi"), ("idaho", "id"), ("illinois", "il"),
        ("indiana", "in"), ("iowa", "ia"), ("kansas", "ks"), ("kentucky", "ky"), ("louisiana", "la"),
        ("maine", "me"), ("maryland", "md"), ("massachusetts", "ma"), ("michigan", "mi"), ("minnesota", "mn"),
        ("mississippi", "ms"), ("missouri", "mo"), ("montana", "mt"), ("nebraska", "ne"), ("nevada", "nv"),
        ("newhampshire", "nh"), ("newjersey", "nj"), ("newmexico", "nm"), ("newyork", "ny"),
        ("northcarolina", "nc"), ("northdakota", "nd"), ("ohio", "oh"), ("oklahoma", "ok"),
        ("oregon", "or"), ("pennsylvania", "pa"), ("rhodeisland", "ri"), ("southcarolina", "sc"),
        ("southdakota", "sd"), ("tennessee", "tn"), ("texas", "tx"), ("utah", "ut"), ("vermont", "vt"),
        ("virginia", "va"), ("washington", "wa"), ("westvirginia", "wv"), ("wisconsin", "wi"), ("wyoming", "wy"),
    ];
    let norm: String = input.to_lowercase().chars().filter(|c| c.is_ascii_alphabetic()).collect();
    if norm.is_empty() {
        return None;
    }
    STATES.iter().copied().find(|(full, code)| *full == norm || *code == norm)
}

fn resolve_gateway(provider: &str, protocol: &str, sticky: bool, region: &str, country: &str) -> Result<(String, u16)> {
    let socks = protocol == "socks5";
    let pair: (&str, u16) = match provider {
        "Geofast" => if socks { ("geofast.hellworld.io", 9696) } else { ("geofast.hellworld.io", 6969) },
        "HD-Geonode" => ("geonode.hellworld.io", if sticky { 10000 } else { 9000 }),
        "OG-geonode" => ("og-geonode.hellworld.io", if sticky { 10000 } else { 9000 }),
        "HD-Oxylab" => match (region, socks) {
            ("eu", false) => ("oxyeu.hellworld.io", 7778),
            ("eu", true) => ("socksoxyeu.hellworld.io", 7781),
            ("asia", false) => ("oxyasia.hellworld.io", 7779),
            ("asia", true) => ("socksoxyasia.hellworld.io", 7782),
            (_, true) => ("socksoxy.hellworld.io", 7780),
            _ => ("oxylabpro.hellworld.io", 7777),
        },
        "HD-Smart" => match (region, socks) {
            ("eu", false) => ("smrteu.hellworld.io", 7002),
            ("eu", true) => ("sockssmrteu.hellworld.io", 7005),
            ("asia", false) => ("smrtasia.hellworld.io", 7003),
            ("asia", true) => ("sockssmrtasia.hellworld.io", 7006),
            (_, true) => ("sockssmrt.hellworld.io", 7004),
            _ => ("smartpro.hellworld.io", 7000),
        },
        "HD-Lumi" => match (region, socks) {
            ("eu", false) => ("brdeu.hellworld.io", 22226),
            ("eu", true) => ("socksbrdeu.hellworld.io", 22229),
            ("asia", false) => ("brdasia.hellworld.io", 22227),
            ("asia", true) => ("socksbrdasia.hellworld.io", 22230),
            (_, true) => ("socksbrd.hellworld.io", 22228),
            _ => ("brd.hellworld.io", 22225),
        },
        "HD-Packetstream" => match (region, socks) {
            ("eu", false) => ("pkteu.hellworld.io", 31113),
            ("eu", true) => ("sockspkteu.hellworld.io", 31116),
            ("asia", false) => ("pktasia.hellworld.io", 31114),
            ("asia", true) => ("sockspktasia.hellworld.io", 31117),
            (_, true) => ("sockspkt.hellworld.io", 31115),
            _ => ("pkt.hellworld.io", 31112),
        },
        "HD-Iproyal" => match (region, socks) {
            ("eu", false) => ("iproyal-eu.hellworld.io", 12323),
            ("eu", true) => ("iproyalsocks5-eu.hellworld.io", 12326),
            ("asia", false) => ("iproyal-aisa.hellworld.io", 12322),
            ("asia", true) => ("iproyalsocks5-aisa.hellworld.io", 12325),
            (_, true) => ("iproyalsocks5.hellworld.io", 12324),
            _ => ("iproyal.hellworld.io", 12321),
        },
        "HD-Netnut" => match (region, socks) {
            ("eu", false) => ("netnutproeu.hellworld.io", 6501),
            ("eu", true) => ("socksnetnutproeu.hellworld.io", 6504),
            ("asia", false) => ("netnutproaisa.hellworld.io", 6502),
            ("asia", true) => ("socksnetnutproasia.hellworld.io", 6505),
            (_, true) => ("socksnetnutpro.hellworld.io", 6503),
            _ => ("netnutpro.hellworld.io", 6500),
        },
        "HD-Goat" => {
            let cc = if country.trim().is_empty() { "USX".to_string() } else { country.trim().to_uppercase() };
            match cc.as_str() {
                "USX" => if socks { return Err(anyhow!("Goatx USX pool is HTTP-only; use US for SOCKS5")); } else { ("usax.hellworld.io", 6000) },
                "DEX" => if socks { return Err(anyhow!("Goatx DEX pool is HTTP-only")); } else { ("dex.hellworld.io", 6006) },
                "GBX" => if socks { return Err(anyhow!("Goatx GBX pool is HTTP-only")); } else { ("ukx.hellworld.io", 6003) },
                "NLX" => if socks { return Err(anyhow!("Goatx NLX pool is HTTP-only")); } else { ("nlx.hellworld.io", 6008) },
                "DE" | "GB" | "NL" | "FR" | "ES" | "IT" | "PL" | "SE" | "CH" => if socks { ("socksgeoxeu.hellworld.io", 6015) } else { ("geoxeu.hellworld.io", 6012) },
                "JP" | "SG" | "AU" | "KR" | "IN" | "HK" => if socks { ("socksgeoxasia.hellworld.io", 6016) } else { ("geoxasia.hellworld.io", 6013) },
                _ => if socks { ("socksgeox.hellworld.io", 6014) } else { ("geox.hellworld.io", 6011) },
            }
        }
        "ET-Hearth" => ("ethearth.hellworld.io", 5000),
        "FP-Mobile" => if socks { ("fpmobile.hellworld.io", 1080) } else { ("fpmobile.hellworld.io", 8080) },
        "US-Mobile" => if socks { ("us-mobile.hellworld.io", 11000) } else { ("us-mobile.hellworld.io", 10000) },
        "ET-Mobile" => ("etmobile.hellworld.io", 5000),
        "FP-UnlimitedISP" => if socks { ("v3ispunlimited.hellworld.io", 31) } else { ("v3ispunlimited.hellworld.io", 30) },
        "FP-UnlimitedISP-EU" => if socks { ("eu-isp.hellworld.io", 31) } else { ("eu-isp.hellworld.io", 30) },
        "F-Netnut" | "F-Iproyal" | "F-Oxylab" | "F-Lumi" | "F-Private" => {
            if socks { ("fresi.hellworld.io", 11000) } else { ("fresi.hellworld.io", 10000) }
        }
        _ => return Err(anyhow!("{}: static/dedicated gateway — provide host & port override from your Hellworld dashboard", provider)),
    };
    Ok((pair.0.to_string(), pair.1))
}

fn build_chunk(req: &GenerateProxyReq, sid: &str, sticky: bool) -> Result<String> {
    let cc_raw = req.country.trim();
    let cc_up = cc_raw.to_uppercase();
    let cc_lo = cc_raw.to_lowercase();
    let is_rand = cc_raw.is_empty() || cc_up == "RANDOM";
    let mode = req.target_mode.as_str();
    let city = req.city.trim();
    let state = req.state.trim();
    let zip = req.zip.trim();
    let asn: String = req.asn.trim().trim_start_matches(['A', 'S', 'a', 's']).to_string();
    let os = req.os.trim().to_lowercase();
    let mut c = String::new();

    match req.provider.as_str() {
        "Geofast" => {
            if !is_rand { c.push_str(&format!("-country-{}", cc_up)); }
            if sticky { c.push_str(&format!("-session-{}", sid)); }
        }
        "HD-Geonode" | "OG-geonode" => {
            if mode == "asn" && !is_rand && !asn.is_empty() {
                c.push_str(&format!("-country-{}-asn-{}", cc_lo, asn));
            } else if mode == "city" && !is_rand {
                c.push_str(&format!("-country-{}", cc_lo));
                if !state.is_empty() && cc_up == "US" {
                    let full = us_state_pair(state).map(|(f, _)| f).ok_or_else(|| anyhow!("Invalid US state: {}", state))?;
                    c.push_str(&format!("-state-{}", full));
                }
                if !city.is_empty() {
                    c.push_str(&format!("-city-{}", city.to_lowercase().replace(' ', "")));
                }
            } else if !is_rand {
                c.push_str(&format!("-country-{}", cc_lo));
            }
            if !os.is_empty() { c.push_str(&format!("-os-{}", os)); }
            if sticky {
                c.push_str(&format!("-session-{}-lifetime-{}", sid, lifetime_minutes(&req.lifetime)));
            }
        }
        "HD-Oxylab" => {
            if mode == "city" && !is_rand {
                c.push_str(&format!("-country-{}", cc_lo));
                if !city.is_empty() {
                    c.push_str(&format!("_city-{}", city.replace(' ', "_")));
                } else if !state.is_empty() {
                    c.push_str(&format!("_state-{}", state.to_lowercase()));
                }
            } else if !is_rand {
                c.push_str(&format!("-country-{}", cc_lo));
            }
            if sticky {
                c.push_str(&format!("_session-{}_lifetime-{}", sid, req.lifetime));
            }
        }
        "HD-Smart" => {
            if mode == "zip" {
                c.push_str("-cc-us");
                if zip.len() >= 5 { c.push_str(&format!("-zip-{}", &zip[..5])); }
            } else if !is_rand {
                c.push_str(&format!("-country-{}", cc_lo));
            }
            if sticky {
                c.push_str(&format!("_session-{}_lifetime-{}", sid, req.lifetime));
            }
        }
        "HD-Lumi" => {
            if mode == "city" && !is_rand {
                c.push_str(&format!("-country-{}", cc_lo));
                if !state.is_empty() {
                    let code = us_state_pair(state).map(|(_, cd)| cd).ok_or_else(|| anyhow!("Lumi state must be a US state"))?;
                    c.push_str(&format!("-state-{}", code));
                }
                if !city.is_empty() { c.push_str(&format!("-city-{}", city.to_lowercase())); }
                if zip.len() >= 5 && cc_up == "US" { c.push_str(&format!("-zip-{}", &zip[..5])); }
            } else if mode == "asn" && !is_rand {
                c.push_str(&format!("-country-{}", cc_lo));
                if !asn.is_empty() { c.push_str(&format!("-asn-{}", asn)); }
            } else if !is_rand {
                c.push_str(&format!("-country-{}", cc_lo));
            }
            if !os.is_empty() { c.push_str(&format!("-os-{}", os)); }
            if sticky { c.push_str(&format!("-session-{}", sid)); }
        }
        "HD-Packetstream" => {
            let g = if cc_up == "GB" { "UK".to_string() } else { cc_up.clone() };
            if sticky {
                if !is_rand { c.push_str(&format!("-sticky-country-{}-session-{}", g, sid)); }
                else { c.push_str(&format!("-sticky-session-{}", sid)); }
            } else if !is_rand {
                c.push_str(&format!("-rot-country-{}", g));
            }
        }
        "HD-Iproyal" => {
            if mode == "city" && !is_rand {
                c.push_str(&format!("-country-{}", cc_lo));
                if !state.is_empty() { c.push_str(&format!("_state-{}", state.to_lowercase())); }
                if !city.is_empty() { c.push_str(&format!("_city-{}", city.to_lowercase())); }
            } else if !is_rand {
                c.push_str(&format!("-country-{}", cc_lo));
            }
            if sticky { c.push_str(&format!("_session-{}", sid)); }
            if !os.is_empty() { c.push_str(&format!("_device-{}", os)); }
        }
        "HD-Netnut" => {
            let g = if cc_up == "GB" { "uk".to_string() } else { cc_lo.clone() };
            if mode == "city" && !is_rand {
                let st = state.to_lowercase();
                if !st.is_empty() && !city.is_empty() { c.push_str(&format!("-res-{}_{}_{}", g, st, city)); }
                else if !st.is_empty() { c.push_str(&format!("-res-{}_{}", g, st)); }
                else if !city.is_empty() { c.push_str(&format!("-res_sc-{}_{}", g, city)); }
                else { c.push_str(&format!("-res-{}", g)); }
            } else if !is_rand {
                c.push_str(&format!("-res-{}", g));
            }
            if sticky { c.push_str(&format!("-sid-{}", sid)); }
        }
        "HD-Goat" => {
            let code = if is_rand { "usx".to_string() } else { cc_lo.clone() };
            if sticky { c.push_str(&format!("-country-{}_session-{}", code, sid)); }
            else { c.push_str(&format!("-country-{}", code)); }
        }
        "ET-Hearth" => {
            if !is_rand {
                c.push_str(&format!("-country-{}", cc_lo));
                if !state.is_empty() {
                    c.push_str(&format!("-region-{}", state));
                    if !city.is_empty() {
                        c.push_str(&format!("-city-{}", city));
                        if !req.isp.trim().is_empty() { c.push_str(&format!("-isp-{}", req.isp.trim())); }
                    }
                }
            }
            if sticky {
                let ttl = req.session_time.clamp(1, 240);
                c.push_str(&format!("-sid-{}-ttl-{}m", sid, ttl));
            }
        }
        "FP-Mobile" => {
            c.push_str("-package-mobile");
            if !is_rand { c.push_str(&format!("-country-{}", cc_up)); }
            if sticky {
                c.push_str(&format!("-session-{}", sid));
                if req.session_time != 30 { c.push_str(&format!("-time-{}", req.session_time)); }
            }
        }
        "US-Mobile" => {
            if sticky {
                c.push_str(&format!("-session-{}", sid));
                if req.session_time != 30 { c.push_str(&format!("-time-{}", req.session_time)); }
            }
        }
        "ET-Mobile" => {
            if !is_rand { c.push_str(&format!("-country-{}", cc_lo)); }
            if sticky { c.push_str(&format!("-sid-{}-ttl-{}m", sid, req.session_time.max(1))); }
        }
        "FP-UnlimitedISP" | "FP-UnlimitedISP-EU" => {
            if !is_rand { c.push_str(&format!("-country-{}", cc_up)); }
            if sticky { c.push_str(&format!("-time-{}-session-{}", req.session_time, sid)); }
        }
        "FP-UnlimitedResidential" => {
            c.push_str("-zone-custom");
            if !is_rand {
                c.push_str(&format!("-region-{}", cc_up));
                if mode == "city" && !city.is_empty() { c.push_str(&format!("-city-{}", city)); }
            }
            if sticky {
                c.push_str(&format!("-session-{}-sessTime-{}-sessAuto-1", sid, req.session_time));
            }
        }
        "F-Netnut" | "F-Iproyal" | "F-Oxylab" | "F-Lumi" | "F-Private" => {
            if mode == "zip" {
                c.push_str("-country-us");
                if !zip.is_empty() { c.push_str(&format!("-zip-{}", zip)); }
            } else if mode == "asn" && !is_rand {
                c.push_str(&format!("-country-{}", cc_lo));
                if !asn.is_empty() { c.push_str(&format!("-asn-{}", asn)); }
            } else if mode == "city" && !is_rand {
                c.push_str(&format!("-country-{}", cc_lo));
                if !state.is_empty() {
                    let st_lo = state.to_lowercase();
                    if req.provider == "F-Oxylab" {
                        c.push_str(&format!("-state-{}_{}", cc_lo, st_lo));
                    } else if req.provider == "F-Lumi" {
                        let code = us_state_pair(state).map(|(_, cd)| cd).unwrap_or(st_lo.as_str());
                        c.push_str(&format!("-state-{}", code));
                    } else {
                        c.push_str(&format!("-state-{}", st_lo));
                    }
                }
                if !city.is_empty() { c.push_str(&format!("-city-{}", city)); }
            } else if !is_rand {
                c.push_str(&format!("-country-{}", cc_lo));
            }
            if sticky {
                c.push_str(&format!("-session-{}", sid));
                match req.provider.as_str() {
                    "F-Netnut" => c.push_str("-time-long"),
                    "F-Lumi" => {}
                    _ => c.push_str(&format!("-time-{}", req.session_time.max(1) * 60)),
                }
            }
        }
        _ => {}
    }
    Ok(c)
}

pub fn generate_proxies(octofree_root: &Path, req: &GenerateProxyReq) -> Result<Vec<GeneratedProxy>> {
    let store = load_store(octofree_root);
    let meta = all_providers()
        .into_iter()
        .find(|p| p.id == req.provider)
        .ok_or_else(|| anyhow!("Unknown Hellworld provider: {}", req.provider))?;

    let saved = store.creds.get(&req.provider);
    let base_user = if !req.user_override.trim().is_empty() {
        req.user_override.trim().to_string()
    } else if let Some(c) = saved {
        c.user.clone()
    } else {
        return Err(anyhow!(
            "No credentials saved for {}. Connect your Hellworld.io account or enter credentials.",
            req.provider
        ));
    };
    let base_pass = if !req.pass_override.trim().is_empty() {
        req.pass_override.trim().to_string()
    } else if let Some(c) = saved {
        c.pass.clone()
    } else {
        String::new()
    };

    let proto = if req.protocol == "socks5" { "socks5" } else { "http" };
    let sticky = meta.sticky && req.session_type != "rotating";

    let (host, port) = if !req.host_override.trim().is_empty() {
        let p = req.port_override.trim().parse::<u16>().unwrap_or(8080);
        (req.host_override.trim().to_string(), p)
    } else {
        resolve_gateway(&req.provider, proto, sticky, &req.server_region, &req.country)?
    };

    let count = req.count.clamp(1, 100);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let sid = if !sticky {
            String::new()
        } else {
            match req.provider.as_str() {
                "HD-Netnut" => rand_num(8),
                "Geofast" | "FP-Mobile" | "US-Mobile" => rand_alnum(10),
                "HD-Lumi" => rand_alnum(12),
                "HD-Packetstream" => rand_alnum(7),
                "FP-UnlimitedResidential" => rand_alnum(17),
                _ => rand_alnum(8),
            }
        };

        let chunk = build_chunk(req, &sid, sticky)?;
        let (username, password) = if meta.grammar_on == "pass" {
            (base_user.clone(), format!("{}{}", base_pass, chunk))
        } else {
            (format!("{}{}", base_user, chunk), base_pass.clone())
        };

        let url = format!("{}://{}:{}@{}:{}", proto, username, password, host, port);
        let line = format!("{}:{}:{}:{}", host, port, username, password);
        out.push(GeneratedProxy {
            provider: req.provider.clone(),
            protocol: proto.to_string(),
            host: host.clone(),
            port,
            username,
            password,
            session_id: sid,
            url,
            line,
        });
    }

    Ok(out)
}
