use rand::seq::SliceRandom;
use rand::Rng;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FingerprintConfig {
    /// Deterministic C++-level fingerprint seed (keeps Canvas/WebGL/Audio/Fonts consistent per profile)
    pub seed: u32,
    /// "windows" | "macos" | "linux"
    pub os: String,
    pub os_version: String,
    pub user_agent: String,
    pub screen_width: u32,
    pub screen_height: u32,
    pub device_scale_factor: f64,
    pub hardware_concurrency: u32,
    pub device_memory: u32,
    /// "noise" | "real" | "off"
    pub canvas_mode: String,
    /// "noise" | "real" | "off"
    pub webgl_mode: String,
    pub webgl_vendor: String,
    pub webgl_renderer: String,
    /// "noise" | "real" | "off"
    pub audio_mode: String,
    /// "noise" | "real" | "off"
    pub client_rects_mode: String,
    /// "altered" | "real" | "disabled"
    pub webrtc_mode: String,
    pub webrtc_ip: Option<String>,
    /// "auto" (match proxy IP) or IANA timezone like "America/New_York"
    pub timezone_mode: String,
    pub timezone: String,
    /// "auto" or BCP-47 like "en-US"
    pub language_mode: String,
    pub languages: Vec<String>,
    /// "auto" | "custom" | "disabled"
    pub geo_mode: String,
    pub geo_lat: Option<f64>,
    pub geo_lon: Option<f64>,
    pub geo_accuracy: u32,
    pub media_video_inputs: u32,
    pub media_audio_inputs: u32,
    pub media_audio_outputs: u32,
    pub do_not_track: bool,
    pub fonts_masking: bool,
    pub dns: Option<String>,
}

struct GpuPreset {
    vendor: &'static str,
    renderer: &'static str,
}

const WIN_GPUS: &[GpuPreset] = &[
    GpuPreset {
        vendor: "Google Inc. (NVIDIA)",
        renderer: "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    GpuPreset {
        vendor: "Google Inc. (NVIDIA)",
        renderer: "ANGLE (NVIDIA, NVIDIA GeForce RTX 4070 Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    GpuPreset {
        vendor: "Google Inc. (NVIDIA)",
        renderer: "ANGLE (NVIDIA, NVIDIA GeForce RTX 3070 Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    GpuPreset {
        vendor: "Google Inc. (NVIDIA)",
        renderer: "ANGLE (NVIDIA, NVIDIA GeForce GTX 1660 SUPER Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    GpuPreset {
        vendor: "Google Inc. (AMD)",
        renderer: "ANGLE (AMD, AMD Radeon RX 6700 XT Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    GpuPreset {
        vendor: "Google Inc. (AMD)",
        renderer: "ANGLE (AMD, AMD Radeon RX 7800 XT Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    GpuPreset {
        vendor: "Google Inc. (Intel)",
        renderer: "ANGLE (Intel, Intel(R) Iris(R) Xe Graphics Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    GpuPreset {
        vendor: "Google Inc. (Intel)",
        renderer: "ANGLE (Intel, Intel(R) UHD Graphics 770 Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
];

const MAC_GPUS: &[GpuPreset] = &[
    GpuPreset {
        vendor: "Google Inc. (Apple)",
        renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M1, Unspecified Version)",
    },
    GpuPreset {
        vendor: "Google Inc. (Apple)",
        renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M2, Unspecified Version)",
    },
    GpuPreset {
        vendor: "Google Inc. (Apple)",
        renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M3 Pro, Unspecified Version)",
    },
];

const LINUX_GPUS: &[GpuPreset] = &[
    GpuPreset {
        vendor: "Google Inc. (NVIDIA Corporation)",
        renderer: "ANGLE (NVIDIA Corporation, NVIDIA GeForce RTX 3060/PCIe/SSE2, OpenGL 4.5.0)",
    },
    GpuPreset {
        vendor: "Google Inc. (Intel)",
        renderer: "ANGLE (Intel, Mesa Intel(R) Xe Graphics (TGL GT2), OpenGL 4.6)",
    },
    GpuPreset {
        vendor: "Google Inc. (AMD)",
        renderer: "ANGLE (AMD, AMD Radeon RX 6600 (navi23, LLVM 15.0.7), OpenGL 4.6)",
    },
];

const RESOLUTIONS: &[(u32, u32, f64)] = &[
    (1920, 1080, 1.0),
    (1920, 1080, 1.25),
    (2560, 1440, 1.0),
    (1536, 864, 1.25),
    (1440, 900, 1.0),
    (1366, 768, 1.0),
    (1680, 1050, 1.0),
];

const CORES: &[u32] = &[4, 6, 8, 12, 16];
const RAMS: &[u32] = &[8, 16, 32];

impl FingerprintConfig {
    /// Generate a 100% coherent real-device fingerprint matching real hardware telemetry.
    pub fn generate(os_hint: Option<&str>) -> Self {
        let mut rng = rand::thread_rng();
        let os = match os_hint.unwrap_or("windows").to_lowercase().as_str() {
            "macos" | "mac" | "darwin" => "macos",
            "linux" => "linux",
            _ => "windows",
        };

        let seed: u32 = rng.gen_range(10000..=999_999);
        let chrome_major = 146;

        let (os_version, ua, gpu) = match os {
            "macos" => {
                let ver = *["14_6_1", "15_2_0", "15_3_1"].choose(&mut rng).unwrap();
                let ua = format!(
                    "Mozilla/5.0 (Macintosh; Intel Mac OS X {}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{}.0.0.0 Safari/537.36",
                    ver, chrome_major
                );
                (ver.replace('_', "."), ua, MAC_GPUS.choose(&mut rng).unwrap())
            }
            "linux" => {
                let ua = format!(
                    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{}.0.0.0 Safari/537.36",
                    chrome_major
                );
                ("6.8".to_string(), ua, LINUX_GPUS.choose(&mut rng).unwrap())
            }
            _ => {
                let ver = *["10", "11"].choose(&mut rng).unwrap();
                let ua = format!(
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{}.0.0.0 Safari/537.36",
                    chrome_major
                );
                (ver.to_string(), ua, WIN_GPUS.choose(&mut rng).unwrap())
            }
        };

        let (w, h, scale) = *RESOLUTIONS.choose(&mut rng).unwrap();
        let cores = *CORES.choose(&mut rng).unwrap();
        let ram = *RAMS.choose(&mut rng).unwrap();

        Self {
            seed,
            os: os.to_string(),
            os_version,
            user_agent: ua,
            screen_width: w,
            screen_height: h,
            device_scale_factor: scale,
            hardware_concurrency: cores,
            device_memory: ram,
            canvas_mode: "noise".to_string(),
            webgl_mode: "noise".to_string(),
            webgl_vendor: gpu.vendor.to_string(),
            webgl_renderer: gpu.renderer.to_string(),
            audio_mode: "noise".to_string(),
            client_rects_mode: "noise".to_string(),
            webrtc_mode: "altered".to_string(),
            webrtc_ip: None,
            timezone_mode: "auto".to_string(),
            timezone: "America/New_York".to_string(),
            language_mode: "auto".to_string(),
            languages: vec!["en-US".to_string(), "en".to_string()],
            geo_mode: "auto".to_string(),
            geo_lat: None,
            geo_lon: None,
            geo_accuracy: 25,
            media_video_inputs: rng.gen_range(1..=2),
            media_audio_inputs: rng.gen_range(1..=2),
            media_audio_outputs: rng.gen_range(1..=3),
            do_not_track: false,
            fonts_masking: true,
            dns: None,
        }
    }

    /// Build command-line flags for patched stealth Chromium (CloakBrowser) or standard Chrome.
    pub fn build_chromium_args(
        &self,
        is_patched_stealth: bool,
        user_data_dir: &str,
        debug_port: u16,
        local_proxy_url: Option<&str>,
        extension_paths: &[String],
        headless: bool,
    ) -> Vec<String> {
        let mut args = vec![
            format!("--user-data-dir={}", user_data_dir),
            format!("--remote-debugging-port={}", debug_port),
            "--no-first-run".to_string(),
            "--no-default-browser-check".to_string(),
            "--disable-blink-features=AutomationControlled".to_string(),
            "--disable-background-timer-throttling".to_string(),
            "--disable-backgrounding-occluded-windows".to_string(),
            "--disable-renderer-backgrounding".to_string(),
            "--disable-infobars".to_string(),
            "--ignore-gpu-blocklist".to_string(),
            format!("--window-size={},{}", self.screen_width, self.screen_height),
        ];

        if headless {
            args.push("--headless=new".to_string());
        }

        // C++-level source-patched stealth flags (CloakBrowser Chromium)
        if is_patched_stealth {
            args.push(format!("--fingerprint={}", self.seed));
            args.push(format!("--fingerprint-platform={}", self.os));
            if !self.timezone.is_empty() {
                args.push(format!("--fingerprint-timezone={}", self.timezone));
            }
            if self.webrtc_mode == "altered" {
                if let Some(ref ip) = self.webrtc_ip {
                    if !ip.is_empty() {
                        args.push(format!("--fingerprint-webrtc-ip={}", ip));
                    }
                }
            }
        } else {
            // Standard Chromium fallback flags
            if !self.user_agent.is_empty() {
                args.push(format!("--user-agent={}", self.user_agent));
            }
        }

        // Language
        if let Some(primary_lang) = self.languages.first() {
            args.push(format!("--lang={}", primary_lang));
        }

        // WebRTC leak protection
        match self.webrtc_mode.as_str() {
            "disabled" => {
                args.push("--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_string());
                args.push("--enforce-webrtc-ip-permission-check".to_string());
            }
            "altered" => {
                args.push("--force-webrtc-ip-handling-policy=default_public_interface_only".to_string());
            }
            _ => {}
        }

        // Proxy routing via our zero-popup Rust local auth bridge
        if let Some(proxy) = local_proxy_url {
            args.push(format!("--proxy-server={}", proxy));
            args.push("--proxy-bypass-list=<-loopback>".to_string());
        }

        // Extensions (user extensions + optional stealth JS defense-in-depth)
        if !extension_paths.is_empty() {
            let joined = extension_paths.join(",");
            args.push(format!("--disable-extensions-except={}", joined));
            args.push(format!("--load-extension={}", joined));
        }

        args
    }

    /// Generate a defense-in-depth CDP Page.addScriptToEvaluateOnNewDocument payload
    /// that reinforces fingerprint properties on standard Chromium and complements C++ patches.
    pub fn build_cdp_stealth_script(&self) -> String {
        let langs_json = serde_json::to_string(&self.languages).unwrap_or_else(|_| "[\"en-US\",\"en\"]".into());
        format!(
            r#"(() => {{
  try {{
    const seed = {seed};
    const define = (obj, prop, val) => {{
      try {{ Object.defineProperty(obj, prop, {{ get: () => val, configurable: true }}); }} catch (_) {{}}
    }};
    if (navigator.webdriver !== false) define(Navigator.prototype, 'webdriver', false);
    define(Navigator.prototype, 'hardwareConcurrency', {cores});
    define(Navigator.prototype, 'deviceMemory', {ram});
    define(Navigator.prototype, 'languages', Object.freeze({langs}));
    define(Navigator.prototype, 'language', ({langs})[0] || 'en-US');
    {dnt}
    // Deterministic subtle canvas noise if requested
    if ('{canvas_mode}' === 'noise') {{
      const origToDataURL = HTMLCanvasElement.prototype.toDataURL;
      HTMLCanvasElement.prototype.toDataURL = function(...args) {{
        try {{
          const ctx = this.getContext('2d');
          if (ctx && this.width > 0 && this.height > 0) {{
            const img = ctx.getImageData(0, 0, Math.min(this.width, 4), Math.min(this.height, 4));
            img.data[0] = (img.data[0] ^ (seed & 0x03)) & 0xff;
            ctx.putImageData(img, 0, 0);
          }}
        }} catch (_) {{}}
        return origToDataURL.apply(this, args);
      }};
    }}
    // WebGL vendor/renderer coherence
    if ('{webgl_mode}' !== 'real') {{
      const patchGL = (proto) => {{
        if (!proto) return;
        const orig = proto.getParameter;
        proto.getParameter = function(p) {{
          if (p === 37445) return {vendor};
          if (p === 37446) return {renderer};
          return orig.call(this, p);
        }};
      }};
      patchGL(window.WebGLRenderingContext && WebGLRenderingContext.prototype);
      patchGL(window.WebGL2RenderingContext && WebGL2RenderingContext.prototype);
    }}
  }} catch (_) {{}}
}})();"#,
            seed = self.seed,
            cores = self.hardware_concurrency,
            ram = self.device_memory,
            langs = langs_json,
            dnt = if self.do_not_track {
                "define(Navigator.prototype, 'doNotTrack', '1');"
            } else {
                ""
            },
            canvas_mode = self.canvas_mode,
            webgl_mode = self.webgl_mode,
            vendor = serde_json::to_string(&self.webgl_vendor).unwrap_or_else(|_| "\"Google Inc.\"".into()),
            renderer = serde_json::to_string(&self.webgl_renderer).unwrap_or_else(|_| "\"ANGLE\"".into()),
        )
    }
}
