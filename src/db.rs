use crate::fingerprint::FingerprintConfig;
use anyhow::Result;
use chrono::Utc;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyConfig {
    pub id: String,
    pub title: String,
    /// "direct" | "http" | "https" | "socks5"
    pub protocol: String,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub change_ip_url: Option<String>,
    pub last_ip: Option<String>,
    pub country: Option<String>,
    pub city: Option<String>,
    pub timezone: Option<String>,
    pub latency_ms: Option<u64>,
    pub created_at: String,
}

impl ProxyConfig {
    pub fn to_url(&self) -> Option<String> {
        if self.protocol == "direct" || self.host.trim().is_empty() {
            return None;
        }
        let scheme = match self.protocol.to_lowercase().as_str() {
            "socks5" | "socks5h" => "socks5",
            "https" => "https",
            _ => "http",
        };
        if let (Some(u), Some(p)) = (&self.username, &self.password) {
            if !u.is_empty() {
                return Some(format!("{}://{}:{}@{}:{}", scheme, u, p, self.host, self.port));
            }
        }
        Some(format!("{}://{}:{}", scheme, self.host, self.port))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub title: String,
    pub description: String,
    pub status: String, // "New" | "Ready" | "Active" | "Warming" | "Banned"
    pub color: String,
    pub pinned: bool,
    pub tags: Vec<String>,
    pub start_pages: Vec<String>,
    pub bookmarks: Vec<String>,
    pub extensions: Vec<String>,
    pub proxy_id: Option<String>,
    pub inline_proxy: Option<String>,
    pub fingerprint: FingerprintConfig,
    pub cookies_json: Option<String>,
    pub password_protected: bool,
    pub cloud_synced: bool,
    pub last_synced_at: Option<String>,
    pub deleted_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileTemplate {
    pub id: String,
    pub name: String,
    pub os: String,
    pub tags: Vec<String>,
    pub start_pages: Vec<String>,
    pub extensions: Vec<String>,
    pub proxy_id: Option<String>,
    pub created_at: String,
}

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;
             PRAGMA cache_size=-16000;

             CREATE TABLE IF NOT EXISTS proxies (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                protocol TEXT NOT NULL,
                host TEXT NOT NULL,
                port INTEGER NOT NULL,
                username TEXT,
                password TEXT,
                change_ip_url TEXT,
                last_ip TEXT,
                country TEXT,
                city TEXT,
                timezone TEXT,
                latency_ms INTEGER,
                created_at TEXT NOT NULL
             );

             CREATE TABLE IF NOT EXISTS profiles (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'New',
                color TEXT NOT NULL DEFAULT '#3b82f6',
                pinned INTEGER NOT NULL DEFAULT 0,
                tags_json TEXT NOT NULL DEFAULT '[]',
                start_pages_json TEXT NOT NULL DEFAULT '[]',
                bookmarks_json TEXT NOT NULL DEFAULT '[]',
                extensions_json TEXT NOT NULL DEFAULT '[]',
                proxy_id TEXT,
                inline_proxy TEXT,
                fingerprint_json TEXT NOT NULL,
                cookies_json TEXT,
                password_protected INTEGER NOT NULL DEFAULT 0,
                cloud_synced INTEGER NOT NULL DEFAULT 0,
                last_synced_at TEXT,
                deleted_at TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_profiles_deleted ON profiles(deleted_at);
             CREATE INDEX IF NOT EXISTS idx_profiles_updated ON profiles(updated_at DESC);

             CREATE TABLE IF NOT EXISTS templates (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                os TEXT NOT NULL DEFAULT 'windows',
                tags_json TEXT NOT NULL DEFAULT '[]',
                start_pages_json TEXT NOT NULL DEFAULT '[]',
                extensions_json TEXT NOT NULL DEFAULT '[]',
                proxy_id TEXT,
                created_at TEXT NOT NULL
             );",
        )?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn list_profiles(&self, include_trash: bool, search: Option<&str>, tag: Option<&str>) -> Result<Vec<Profile>> {
        let conn = self.conn.lock().unwrap();
        let sql = if include_trash {
            "SELECT id,title,description,status,color,pinned,tags_json,start_pages_json,bookmarks_json,extensions_json,proxy_id,inline_proxy,fingerprint_json,cookies_json,password_protected,cloud_synced,last_synced_at,deleted_at,created_at,updated_at FROM profiles WHERE deleted_at IS NOT NULL ORDER BY deleted_at DESC"
        } else {
            "SELECT id,title,description,status,color,pinned,tags_json,start_pages_json,bookmarks_json,extensions_json,proxy_id,inline_proxy,fingerprint_json,cookies_json,password_protected,cloud_synced,last_synced_at,deleted_at,created_at,updated_at FROM profiles WHERE deleted_at IS NULL ORDER BY pinned DESC, updated_at DESC"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], row_to_profile)?;
        let mut out = Vec::new();
        let search_l = search.map(|s| s.to_lowercase()).filter(|s| !s.is_empty());
        let tag_f = tag.filter(|t| !t.is_empty());
        for r in rows {
            let p = r?;
            if let Some(ref q) = search_l {
                let hit = p.title.to_lowercase().contains(q)
                    || p.description.to_lowercase().contains(q)
                    || p.id.to_lowercase().contains(q)
                    || p.tags.iter().any(|t| t.to_lowercase().contains(q));
                if !hit {
                    continue;
                }
            }
            if let Some(tf) = tag_f {
                if !p.tags.iter().any(|t| t == tf) {
                    continue;
                }
            }
            out.push(p);
        }
        Ok(out)
    }

    pub fn get_profile(&self, id: &str) -> Result<Option<Profile>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id,title,description,status,color,pinned,tags_json,start_pages_json,bookmarks_json,extensions_json,proxy_id,inline_proxy,fingerprint_json,cookies_json,password_protected,cloud_synced,last_synced_at,deleted_at,created_at,updated_at FROM profiles WHERE id=?1",
        )?;
        let mut rows = stmt.query_map(params![id], row_to_profile)?;
        if let Some(r) = rows.next() {
            Ok(Some(r?))
        } else {
            Ok(None)
        }
    }

    pub fn upsert_profile(&self, p: &Profile) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO profiles (
                id,title,description,status,color,pinned,tags_json,start_pages_json,bookmarks_json,extensions_json,
                proxy_id,inline_proxy,fingerprint_json,cookies_json,password_protected,cloud_synced,last_synced_at,
                deleted_at,created_at,updated_at
            ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)
            ON CONFLICT(id) DO UPDATE SET
                title=excluded.title, description=excluded.description, status=excluded.status,
                color=excluded.color, pinned=excluded.pinned, tags_json=excluded.tags_json,
                start_pages_json=excluded.start_pages_json, bookmarks_json=excluded.bookmarks_json,
                extensions_json=excluded.extensions_json, proxy_id=excluded.proxy_id,
                inline_proxy=excluded.inline_proxy, fingerprint_json=excluded.fingerprint_json,
                cookies_json=excluded.cookies_json, password_protected=excluded.password_protected,
                cloud_synced=excluded.cloud_synced, last_synced_at=excluded.last_synced_at,
                deleted_at=excluded.deleted_at, updated_at=excluded.updated_at",
            params![
                p.id,
                p.title,
                p.description,
                p.status,
                p.color,
                p.pinned as i32,
                serde_json::to_string(&p.tags)?,
                serde_json::to_string(&p.start_pages)?,
                serde_json::to_string(&p.bookmarks)?,
                serde_json::to_string(&p.extensions)?,
                p.proxy_id,
                p.inline_proxy,
                serde_json::to_string(&p.fingerprint)?,
                p.cookies_json,
                p.password_protected as i32,
                p.cloud_synced as i32,
                p.last_synced_at,
                p.deleted_at,
                p.created_at,
                p.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn soft_delete_profile(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let now = Utc::now().to_rfc3339();
        let n = conn.execute(
            "UPDATE profiles SET deleted_at=?1, updated_at=?1 WHERE id=?2",
            params![now, id],
        )?;
        Ok(n > 0)
    }

    pub fn restore_profile(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let now = Utc::now().to_rfc3339();
        let n = conn.execute(
            "UPDATE profiles SET deleted_at=NULL, updated_at=?1 WHERE id=?2",
            params![now, id],
        )?;
        Ok(n > 0)
    }

    pub fn hard_delete_profile(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute("DELETE FROM profiles WHERE id=?1", params![id])?;
        Ok(n > 0)
    }

    pub fn bulk_create_profiles(&self, count: usize, prefix: &str, os: &str, tags: Vec<String>) -> Result<Vec<Profile>> {
        let mut created = Vec::with_capacity(count);
        let now = Utc::now().to_rfc3339();
        let colors = ["#3b82f6", "#8b5cf6", "#10b981", "#f59e0b", "#ef4444", "#06b6d4", "#ec4899"];
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for i in 1..=count {
            let id = format!("prf_{}", Uuid::new_v4().simple().to_string()[..12].to_string());
            let fp = FingerprintConfig::generate(Some(os));
            let p = Profile {
                id: id.clone(),
                title: format!("{} #{:03}", prefix, i),
                description: String::new(),
                status: "Ready".into(),
                color: colors[i % colors.len()].into(),
                pinned: false,
                tags: tags.clone(),
                start_pages: vec![],
                bookmarks: vec![],
                extensions: vec![],
                proxy_id: None,
                inline_proxy: None,
                fingerprint: fp,
                cookies_json: None,
                password_protected: false,
                cloud_synced: false,
                last_synced_at: None,
                deleted_at: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            };
            tx.execute(
                "INSERT INTO profiles (
                    id,title,description,status,color,pinned,tags_json,start_pages_json,bookmarks_json,extensions_json,
                    proxy_id,inline_proxy,fingerprint_json,cookies_json,password_protected,cloud_synced,last_synced_at,
                    deleted_at,created_at,updated_at
                ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
                params![
                    p.id, p.title, p.description, p.status, p.color, 0,
                    serde_json::to_string(&p.tags)?, "[]", "[]", "[]",
                    Option::<String>::None, Option::<String>::None,
                    serde_json::to_string(&p.fingerprint)?, Option::<String>::None,
                    0, 0, Option::<String>::None, Option::<String>::None,
                    p.created_at, p.updated_at
                ],
            )?;
            created.push(p);
        }
        tx.commit()?;
        Ok(created)
    }

    pub fn profile_counts(&self) -> Result<(usize, usize)> {
        let conn = self.conn.lock().unwrap();
        let active: i64 = conn.query_row("SELECT COUNT(*) FROM profiles WHERE deleted_at IS NULL", [], |r| r.get(0))?;
        let trash: i64 = conn.query_row("SELECT COUNT(*) FROM profiles WHERE deleted_at IS NOT NULL", [], |r| r.get(0))?;
        Ok((active as usize, trash as usize))
    }

    // === Proxies ===
    pub fn list_proxies(&self) -> Result<Vec<ProxyConfig>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id,title,protocol,host,port,username,password,change_ip_url,last_ip,country,city,timezone,latency_ms,created_at FROM proxies ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], row_to_proxy)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_proxy(&self, id: &str) -> Result<Option<ProxyConfig>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id,title,protocol,host,port,username,password,change_ip_url,last_ip,country,city,timezone,latency_ms,created_at FROM proxies WHERE id=?1",
        )?;
        let mut rows = stmt.query_map(params![id], row_to_proxy)?;
        if let Some(r) = rows.next() {
            Ok(Some(r?))
        } else {
            Ok(None)
        }
    }

    pub fn upsert_proxy(&self, pr: &ProxyConfig) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO proxies (id,title,protocol,host,port,username,password,change_ip_url,last_ip,country,city,timezone,latency_ms,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
             ON CONFLICT(id) DO UPDATE SET
               title=excluded.title, protocol=excluded.protocol, host=excluded.host, port=excluded.port,
               username=excluded.username, password=excluded.password, change_ip_url=excluded.change_ip_url,
               last_ip=excluded.last_ip, country=excluded.country, city=excluded.city,
               timezone=excluded.timezone, latency_ms=excluded.latency_ms",
            params![
                pr.id, pr.title, pr.protocol, pr.host, pr.port as i64, pr.username, pr.password,
                pr.change_ip_url, pr.last_ip, pr.country, pr.city, pr.timezone,
                pr.latency_ms.map(|v| v as i64), pr.created_at
            ],
        )?;
        Ok(())
    }

    pub fn delete_proxy(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute("DELETE FROM proxies WHERE id=?1", params![id])?;
        Ok(n > 0)
    }

    // === Templates ===
    pub fn list_templates(&self) -> Result<Vec<ProfileTemplate>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id,name,os,tags_json,start_pages_json,extensions_json,proxy_id,created_at FROM templates ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            let tags_s: String = r.get(3)?;
            let sp_s: String = r.get(4)?;
            let ext_s: String = r.get(5)?;
            Ok(ProfileTemplate {
                id: r.get(0)?,
                name: r.get(1)?,
                os: r.get(2)?,
                tags: serde_json::from_str(&tags_s).unwrap_or_default(),
                start_pages: serde_json::from_str(&sp_s).unwrap_or_default(),
                extensions: serde_json::from_str(&ext_s).unwrap_or_default(),
                proxy_id: r.get(6)?,
                created_at: r.get(7)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn upsert_template(&self, t: &ProfileTemplate) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO templates (id,name,os,tags_json,start_pages_json,extensions_json,proxy_id,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(id) DO UPDATE SET
               name=excluded.name, os=excluded.os, tags_json=excluded.tags_json,
               start_pages_json=excluded.start_pages_json, extensions_json=excluded.extensions_json,
               proxy_id=excluded.proxy_id",
            params![
                t.id, t.name, t.os,
                serde_json::to_string(&t.tags)?,
                serde_json::to_string(&t.start_pages)?,
                serde_json::to_string(&t.extensions)?,
                t.proxy_id, t.created_at
            ],
        )?;
        Ok(())
    }

    pub fn delete_template(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute("DELETE FROM templates WHERE id=?1", params![id])?;
        Ok(n > 0)
    }
}

fn row_to_profile(r: &rusqlite::Row) -> rusqlite::Result<Profile> {
    let tags_s: String = r.get(6)?;
    let sp_s: String = r.get(7)?;
    let bm_s: String = r.get(8)?;
    let ext_s: String = r.get(9)?;
    let fp_s: String = r.get(12)?;
    let fp = serde_json::from_str(&fp_s).unwrap_or_else(|_| FingerprintConfig::generate(Some("windows")));
    Ok(Profile {
        id: r.get(0)?,
        title: r.get(1)?,
        description: r.get(2)?,
        status: r.get(3)?,
        color: r.get(4)?,
        pinned: r.get::<_, i32>(5)? != 0,
        tags: serde_json::from_str(&tags_s).unwrap_or_default(),
        start_pages: serde_json::from_str(&sp_s).unwrap_or_default(),
        bookmarks: serde_json::from_str(&bm_s).unwrap_or_default(),
        extensions: serde_json::from_str(&ext_s).unwrap_or_default(),
        proxy_id: r.get(10)?,
        inline_proxy: r.get(11)?,
        fingerprint: fp,
        cookies_json: r.get(13)?,
        password_protected: r.get::<_, i32>(14)? != 0,
        cloud_synced: r.get::<_, i32>(15)? != 0,
        last_synced_at: r.get(16)?,
        deleted_at: r.get(17)?,
        created_at: r.get(18)?,
        updated_at: r.get(19)?,
    })
}

fn row_to_proxy(r: &rusqlite::Row) -> rusqlite::Result<ProxyConfig> {
    Ok(ProxyConfig {
        id: r.get(0)?,
        title: r.get(1)?,
        protocol: r.get(2)?,
        host: r.get(3)?,
        port: r.get::<_, i64>(4)? as u16,
        username: r.get(5)?,
        password: r.get(6)?,
        change_ip_url: r.get(7)?,
        last_ip: r.get(8)?,
        country: r.get(9)?,
        city: r.get(10)?,
        timezone: r.get(11)?,
        latency_ms: r.get::<_, Option<i64>>(12)?.map(|v| v as u64),
        created_at: r.get(13)?,
    })
}
