# OctoFree — Free, Open-Source, Rust-Powered Anti-Detect Browser

**100% free & MIT-licensed Octo Browser alternative** built in **Rust** for blazing speed, tiny binary size, and near-zero idle RAM, backed by **Cloudflare Workers + R2 + KV** for unlimited cloud profile sync, encrypted profile sharing, team workspaces, and remote Cloud Browser execution.

## Why OctoFree?

| Feature | Octo Browser (Paid) | OctoFree (MIT Open Source) |
| --- | --- | --- |
| **Price for 100+ Profiles** | €79–€169 / month | **$0 / month forever** (local SQLite WAL + Cloudflare free tier) |
| **Core Engine** | Heavy Electron (~300 MB RAM) | **Pure Rust** (~8–15 MB idle RAM, single native binary) |
| **Stealth Kernel** | Patched Chromium | **C++-patched Stealth Chromium** (CloakBrowser) + CDP defense-in-depth |
| **Proxy Auth Bridge** | Built-in | **Pure-Rust Tokio HTTP/SOCKS5 auth forwarder** (zero auth popups) |
| **Profile Sharing & Sync** | Paid tiers only | **AES-256-GCM E2E Encrypted** via Cloudflare Workers + R2 + KV |
| **Cloud Browsers** | Paid add-on | **Interactive Live CDP Screencast Viewer** + Docker Cloud Nodes |
| **Cookie Robot** | Built-in | **Built-in headless CDP Cookie Robot** |
| **Local Automation API** | REST + CDP | **Octo-compatible REST + CDP WebSocket** (`127.0.0.1:58888`) |

## Quick Start

```powershell
# Launch OctoFree Web UI & Local API (opens http://127.0.0.1:58888)
octofree serve --open

# Create 100 stealth profiles in milliseconds
octofree bulk-create --count 100 --prefix Account --os windows

# Run automated stealth verification audit on a profile
octofree verify-stealth <profile_id>

# Run Cookie Robot to warm a profile headlessly
octofree cookie-robot <profile_id> --urls https://wikipedia.org https://news.ycombinator.com

# Share a profile with cookies/fingerprint via AES-256-GCM Cloudflare R2 link
octofree share <profile_id>
octofree import-share octo_share_...
```

## Cloud Browsers (Run Browsers in the Cloud)

1. Click **Cloud** on any profile in the UI to launch a headless stealth Chromium instance and control it live in your browser via WebSocket CDP Screencast (mouse, keyboard, scroll, navigation).
2. Deploy remote cloud nodes anywhere (Railway, Fly.io, Render, or any $5 Linux VPS):
   ```bash
   docker compose up -d
   ```
   Each node auto-registers with your Cloudflare Workers Control Plane (`octofree-cloud.<subdomain>.workers.dev`).

## Cloud Sync & Sharing (Cloudflare Free Tier)

Deploy your own Cloudflare Workers + R2 + KV control plane in 1 command:
```bash
cd cloudflare && npx wrangler deploy
```
All profile data dirs (skipping disposable caches) are compressed and encrypted locally with **AES-256-GCM** before upload.

## Build from Source

```bash
cargo build --release
```

## License

MIT — Free forever.
