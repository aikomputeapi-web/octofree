use anyhow::{anyhow, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyCheckResult {
    pub ok: bool,
    pub ip: Option<String>,
    pub country: Option<String>,
    pub country_code: Option<String>,
    pub city: Option<String>,
    pub timezone: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub isp: Option<String>,
    pub latency_ms: u64,
    pub error: Option<String>,
}

/// Live proxy check: resolves egress IP, GeoIP (country/city/timezone/lat/lon/ISP), and latency.
pub async fn check_proxy(proxy_url: Option<&str>) -> ProxyCheckResult {
    let start = Instant::now();
    let mut builder = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12));

    if let Some(p) = proxy_url {
        if !p.trim().is_empty() {
            match reqwest::Proxy::all(p) {
                Ok(pr) => builder = builder.proxy(pr),
                Err(e) => {
                    return ProxyCheckResult {
                        ok: false,
                        ip: None,
                        country: None,
                        country_code: None,
                        city: None,
                        timezone: None,
                        lat: None,
                        lon: None,
                        isp: None,
                        latency_ms: start.elapsed().as_millis() as u64,
                        error: Some(format!("Invalid proxy URL: {}", e)),
                    }
                }
            }
        }
    }

    let client = match builder.build() {
        Ok(c) => c,
        Err(e) => {
            return ProxyCheckResult {
                ok: false,
                ip: None,
                country: None,
                country_code: None,
                city: None,
                timezone: None,
                lat: None,
                lon: None,
                isp: None,
                latency_ms: start.elapsed().as_millis() as u64,
                error: Some(e.to_string()),
            }
        }
    };

    // Query ipwho.is (free, HTTPS, no key needed, returns timezone + lat/lon + ISP)
    match client.get("https://ipwho.is/").send().await {
        Ok(resp) => {
            let latency_ms = start.elapsed().as_millis() as u64;
            if let Ok(v) = resp.json::<serde_json::Value>().await {
                let ip = v.get("ip").and_then(|x| x.as_str()).map(String::from);
                let country = v.get("country").and_then(|x| x.as_str()).map(String::from);
                let country_code = v.get("country_code").and_then(|x| x.as_str()).map(String::from);
                let city = v.get("city").and_then(|x| x.as_str()).map(String::from);
                let timezone = v
                    .get("timezone")
                    .and_then(|t| t.get("id"))
                    .and_then(|x| x.as_str())
                    .map(String::from);
                let lat = v.get("latitude").and_then(|x| x.as_f64());
                let lon = v.get("longitude").and_then(|x| x.as_f64());
                let isp = v
                    .get("connection")
                    .and_then(|c| c.get("isp"))
                    .and_then(|x| x.as_str())
                    .map(String::from);
                return ProxyCheckResult {
                    ok: ip.is_some(),
                    ip,
                    country,
                    country_code,
                    city,
                    timezone,
                    lat,
                    lon,
                    isp,
                    latency_ms,
                    error: None,
                };
            }
            ProxyCheckResult {
                ok: false,
                ip: None,
                country: None,
                country_code: None,
                city: None,
                timezone: None,
                lat: None,
                lon: None,
                isp: None,
                latency_ms,
                error: Some("Failed to parse GeoIP JSON".into()),
            }
        }
        Err(e) => ProxyCheckResult {
            ok: false,
            ip: None,
            country: None,
            country_code: None,
            city: None,
            timezone: None,
            lat: None,
            lon: None,
            isp: None,
            latency_ms: start.elapsed().as_millis() as u64,
            error: Some(e.to_string()),
        },
    }
}

/// Handle to a running local authenticated proxy bridge.
/// Dropping or calling `stop()` shuts down the ephemeral listener immediately.
pub struct ProxyBridgeHandle {
    pub local_url: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl ProxyBridgeHandle {
    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for ProxyBridgeHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Start a zero-popup local HTTP proxy on 127.0.0.1:<ephemeral> that forwards
/// all browser traffic to an authenticated upstream HTTP or SOCKS5 proxy.
/// If the proxy has no credentials, returns the proxy URL directly with no bridge overhead.
pub async fn start_proxy_bridge(upstream_url: &str) -> Result<Option<ProxyBridgeHandle>> {
    let parsed = Url::parse(upstream_url).map_err(|e| anyhow!("Bad proxy URL: {}", e))?;
    let user = parsed.username();
    let pass = parsed.password().unwrap_or("");
    if user.is_empty() && pass.is_empty() {
        return Ok(None); // No auth needed — Chromium can connect directly
    }

    let scheme = parsed.scheme().to_lowercase();
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow!("Proxy missing host"))?
        .to_string();
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| anyhow!("Proxy missing port"))?;
    let upstream_addr = format!("{}:{}", host, port);
    let user_s = percent_decode(user);
    let pass_s = percent_decode(pass);

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let local_port = listener.local_addr()?.port();
    let local_url = format!("http://127.0.0.1:{}", local_port);
    let (tx, mut rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accept = listener.accept() => {
                    if let Ok((client, _)) = accept {
                        let addr = upstream_addr.clone();
                        let u = user_s.clone();
                        let p = pass_s.clone();
                        let sch = scheme.clone();
                        tokio::spawn(async move {
                            let _ = handle_client(client, &sch, &addr, &u, &p).await;
                        });
                    }
                }
            }
        }
    });

    Ok(Some(ProxyBridgeHandle {
        local_url,
        shutdown_tx: Some(tx),
    }))
}

fn percent_decode(s: &str) -> String {
    url::form_urlencoded::parse(format!("x={}", s).as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| s.to_string())
}

async fn handle_client(
    mut client: TcpStream,
    scheme: &str,
    upstream_addr: &str,
    user: &str,
    pass: &str,
) -> Result<()> {
    let mut buf = vec![0u8; 8192];
    let n = client.read(&mut buf).await?;
    if n == 0 {
        return Ok(());
    }
    let req_bytes = &buf[..n];
    let req_str = String::from_utf8_lossy(req_bytes);
    let first_line = req_str.lines().next().unwrap_or("");
    let parts: Vec<&str> = first_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let method = parts[0];
    let target = parts[1];

    if scheme.starts_with("socks5") {
        // Connect to upstream SOCKS5 and perform RFC 1929 user/pass auth
        let (dest_host, dest_port) = if method.eq_ignore_ascii_case("CONNECT") {
            parse_host_port(target, 443)?
        } else if let Ok(u) = Url::parse(target) {
            (
                u.host_str().unwrap_or("").to_string(),
                u.port_or_known_default().unwrap_or(80),
            )
        } else {
            return Err(anyhow!("Unsupported target {}", target));
        };

        let mut upstream = TcpStream::connect(upstream_addr).await?;
        // Greeting: version 5, 1 method: 0x02 (user/pass)
        upstream.write_all(&[0x05, 0x01, 0x02]).await?;
        let mut resp = [0u8; 2];
        upstream.read_exact(&mut resp).await?;
        if resp[0] != 0x05 || resp[1] != 0x02 {
            return Err(anyhow!("SOCKS5 server rejected user/pass auth"));
        }
        // Sub-negotiation RFC 1929
        let mut auth = Vec::with_capacity(3 + user.len() + pass.len());
        auth.push(0x01);
        auth.push(user.len() as u8);
        auth.extend_from_slice(user.as_bytes());
        auth.push(pass.len() as u8);
        auth.extend_from_slice(pass.as_bytes());
        upstream.write_all(&auth).await?;
        upstream.read_exact(&mut resp).await?;
        if resp[1] != 0x00 {
            return Err(anyhow!("SOCKS5 auth failed"));
        }
        // CONNECT request (domain name)
        let mut req = Vec::with_capacity(7 + dest_host.len());
        req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, dest_host.len() as u8]);
        req.extend_from_slice(dest_host.as_bytes());
        req.extend_from_slice(&dest_port.to_be_bytes());
        upstream.write_all(&req).await?;
        let mut head = [0u8; 4];
        upstream.read_exact(&mut head).await?;
        if head[1] != 0x00 {
            return Err(anyhow!("SOCKS5 connect failed: {}", head[1]));
        }
        // Drain bound address
        match head[3] {
            0x01 => {
                let mut skip = [0u8; 6];
                upstream.read_exact(&mut skip).await?;
            }
            0x03 => {
                let mut len = [0u8; 1];
                upstream.read_exact(&mut len).await?;
                let mut skip = vec![0u8; len[0] as usize + 2];
                upstream.read_exact(&mut skip).await?;
            }
            0x04 => {
                let mut skip = [0u8; 18];
                upstream.read_exact(&mut skip).await?;
            }
            _ => {}
        }

        if method.eq_ignore_ascii_case("CONNECT") {
            client
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await?;
        } else {
            upstream.write_all(req_bytes).await?;
        }
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    } else {
        // Upstream HTTP/HTTPS proxy: inject Proxy-Authorization Basic header
        let creds = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", user, pass));
        let auth_header = format!("Proxy-Authorization: Basic {}\r\n", creds);

        let mut upstream = TcpStream::connect(upstream_addr).await?;
        if let Some(pos) = req_str.find("\r\n") {
            let mut out = Vec::with_capacity(req_bytes.len() + auth_header.len());
            out.extend_from_slice(&req_bytes[..pos + 2]);
            out.extend_from_slice(auth_header.as_bytes());
            out.extend_from_slice(&req_bytes[pos + 2..]);
            upstream.write_all(&out).await?;
        } else {
            upstream.write_all(req_bytes).await?;
        }
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    }
    Ok(())
}

fn parse_host_port(target: &str, default_port: u16) -> Result<(String, u16)> {
    if let Some((h, p)) = target.rsplit_once(':') {
        let port = p.parse::<u16>().unwrap_or(default_port);
        Ok((h.trim_matches(['[', ']']).to_string(), port))
    } else {
        Ok((target.to_string(), default_port))
    }
}
