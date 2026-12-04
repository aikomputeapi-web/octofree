export interface Env {
  OCTO_KV: KVNamespace;
  OCTO_R2: R2Bucket;
  APP_NAME: string;
}

interface Workspace {
  id: string;
  name: string;
  api_key: string;
  created_at: string;
  members: WorkspaceMember[];
}

interface WorkspaceMember {
  id: string;
  name: string;
  role: "owner" | "admin" | "member";
  token: string;
  allowed_tags: string[]; // empty = all tags
  added_at: string;
}

interface ShareRecord {
  token: string;
  workspace_id: string;
  profile_id: string;
  profile_meta: Record<string, unknown>;
  mode: "clone" | "transfer" | "team";
  created_at: string;
  expires_at: string;
  max_uses: number;
  uses: number;
  has_blob: boolean;
  blob_key: string;
}

interface CloudNode {
  id: string;
  workspace_id: string;
  name: string;
  public_url: string;
  region: string;
  max_concurrent: number;
  active_sessions: number;
  node_secret: string;
  last_seen: string;
}

const CORS_HEADERS: Record<string, string> = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Methods": "GET, POST, PUT, PATCH, DELETE, OPTIONS",
  "Access-Control-Allow-Headers": "Content-Type, Authorization, X-Workspace-Key, X-Octo-Key",
};

function json(data: unknown, status = 200): Response {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "Content-Type": "application/json", ...CORS_HEADERS },
  });
}

function err(message: string, status = 400): Response {
  return json({ ok: false, error: message }, status);
}

function randomHex(bytes = 16): string {
  const buf = new Uint8Array(bytes);
  crypto.getRandomValues(buf);
  return Array.from(buf, (b) => b.toString(16).padStart(2, "0")).join("");
}

async function resolveAuth(
  req: Request,
  env: Env
): Promise<{ workspace: Workspace; member: WorkspaceMember } | null> {
  const raw =
    req.headers.get("X-Workspace-Key") ||
    req.headers.get("X-Octo-Key") ||
    req.headers.get("Authorization")?.replace(/^Bearer\s+/i, "") ||
    new URL(req.url).searchParams.get("key") ||
    "";
  const key = raw.trim();
  if (!key) return null;

  const wsId = await env.OCTO_KV.get(`key:${key}`);
  if (!wsId) return null;
  const wsRaw = await env.OCTO_KV.get(`ws:${wsId}`);
  if (!wsRaw) return null;
  const ws: Workspace = JSON.parse(wsRaw);

  if (ws.api_key === key) {
    return {
      workspace: ws,
      member: {
        id: "owner",
        name: "Owner",
        role: "owner",
        token: key,
        allowed_tags: [],
        added_at: ws.created_at,
      },
    };
  }
  const member = ws.members.find((m) => m.token === key);
  if (!member) return null;
  return { workspace: ws, member };
}

function canAccessProfile(member: WorkspaceMember, meta: Record<string, unknown>): boolean {
  if (member.role === "owner" || member.role === "admin") return true;
  if (!member.allowed_tags || member.allowed_tags.length === 0) return true;
  const tags = Array.isArray(meta.tags) ? (meta.tags as string[]) : [];
  return tags.some((t) => member.allowed_tags.includes(t));
}

export default {
  async fetch(req: Request, env: Env): Promise<Response> {
    if (req.method === "OPTIONS") {
      return new Response(null, { status: 204, headers: CORS_HEADERS });
    }

    const url = new URL(req.url);
    const path = url.pathname.replace(/\/+$/, "") || "/";

    // 1. Root landing / health
    if (path === "/" && req.method === "GET") {
      return new Response(PORTAL_HTML, {
        headers: { "Content-Type": "text/html; charset=utf-8", ...CORS_HEADERS },
      });
    }

    if (path === "/api/health" && req.method === "GET") {
      return json({
        ok: true,
        service: env.APP_NAME || "OctoFree Cloud",
        version: "1.0.0",
        edge: "cloudflare-workers",
        storage: "r2+kv",
        free_tier_capacity: "unlimited_profiles",
        timestamp: new Date().toISOString(),
      });
    }

    // 2. Create Workspace (open, free, no paywall)
    if (path === "/api/workspaces" && req.method === "POST") {
      const body = (await req.json().catch(() => ({}))) as { name?: string };
      const id = `ws_${randomHex(8)}`;
      const api_key = `octo_ws_${randomHex(20)}`;
      const now = new Date().toISOString();
      const ws: Workspace = {
        id,
        name: (body.name || "My OctoFree Workspace").slice(0, 80),
        api_key,
        created_at: now,
        members: [],
      };
      await env.OCTO_KV.put(`ws:${id}`, JSON.stringify(ws));
      await env.OCTO_KV.put(`key:${api_key}`, id);
      return json({ ok: true, workspace: ws }, 201);
    }

    // 3. Public Share Link Resolution (no workspace auth needed — token IS the capability)
    const shareBlobMatch = path.match(/^\/api\/shares\/([a-zA-Z0-9_-]+)\/blob$/);
    if (shareBlobMatch && req.method === "GET") {
      const token = shareBlobMatch[1];
      const raw = await env.OCTO_KV.get(`share:${token}`);
      if (!raw) return err("Share token not found or expired", 404);
      const rec: ShareRecord = JSON.parse(raw);
      if (new Date(rec.expires_at).getTime() < Date.now()) {
        return err("Share token expired", 410);
      }
      if (!rec.has_blob) return err("No profile archive attached to this share", 404);
      const obj = await env.OCTO_R2.get(rec.blob_key);
      if (!obj) return err("Profile archive missing in R2", 404);
      return new Response(obj.body, {
        headers: {
          "Content-Type": "application/octet-stream",
          "X-Octo-Profile-Id": rec.profile_id,
          ...CORS_HEADERS,
        },
      });
    }

    const shareGetMatch = path.match(/^\/api\/shares\/([a-zA-Z0-9_-]+)$/);
    if (shareGetMatch && req.method === "GET") {
      const token = shareGetMatch[1];
      const raw = await env.OCTO_KV.get(`share:${token}`);
      if (!raw) return err("Share token not found or expired", 404);
      const rec: ShareRecord = JSON.parse(raw);
      if (new Date(rec.expires_at).getTime() < Date.now()) {
        return err("Share token expired", 410);
      }
      if (rec.max_uses > 0 && rec.uses >= rec.max_uses) {
        return err("Share token reached maximum uses", 410);
      }
      rec.uses += 1;
      await env.OCTO_KV.put(`share:${token}`, JSON.stringify(rec));
      return json({
        ok: true,
        share: {
          token: rec.token,
          profile_id: rec.profile_id,
          profile_meta: rec.profile_meta,
          mode: rec.mode,
          has_blob: rec.has_blob,
          uses: rec.uses,
          max_uses: rec.max_uses,
          expires_at: rec.expires_at,
          blob_url: rec.has_blob ? `${url.origin}/api/shares/${token}/blob` : null,
        },
      });
    }

    // === All endpoints below require Workspace API Key or Member Token ===
    const auth = await resolveAuth(req, env);
    if (!auth) {
      return err("Unauthorized — pass X-Workspace-Key header", 401);
    }
    const { workspace, member } = auth;

    // 4. Workspace & Team Management
    if (path === "/api/workspace" && req.method === "GET") {
      return json({
        ok: true,
        workspace: {
          id: workspace.id,
          name: workspace.name,
          created_at: workspace.created_at,
          role: member.role,
          members:
            member.role === "owner" || member.role === "admin"
              ? workspace.members
              : workspace.members.map((m) => ({
                  id: m.id,
                  name: m.name,
                  role: m.role,
                  allowed_tags: m.allowed_tags,
                })),
        },
      });
    }

    if (path === "/api/workspace/members" && req.method === "POST") {
      if (member.role !== "owner" && member.role !== "admin") {
        return err("Only owners/admins can add team members", 403);
      }
      const body = (await req.json().catch(() => ({}))) as {
        name?: string;
        role?: "admin" | "member";
        allowed_tags?: string[];
      };
      const newMember: WorkspaceMember = {
        id: `mem_${randomHex(6)}`,
        name: (body.name || "Team Member").slice(0, 60),
        role: body.role === "admin" ? "admin" : "member",
        token: `octo_mem_${randomHex(18)}`,
        allowed_tags: Array.isArray(body.allowed_tags) ? body.allowed_tags : [],
        added_at: new Date().toISOString(),
      };
      workspace.members.push(newMember);
      await env.OCTO_KV.put(`ws:${workspace.id}`, JSON.stringify(workspace));
      await env.OCTO_KV.put(`key:${newMember.token}`, workspace.id);
      return json({ ok: true, member: newMember }, 201);
    }

    const delMemberMatch = path.match(/^\/api\/workspace\/members\/([a-zA-Z0-9_-]+)$/);
    if (delMemberMatch && req.method === "DELETE") {
      if (member.role !== "owner" && member.role !== "admin") {
        return err("Only owners/admins can remove members", 403);
      }
      const targetId = delMemberMatch[1];
      const idx = workspace.members.findIndex((m) => m.id === targetId);
      if (idx === -1) return err("Member not found", 404);
      const removed = workspace.members.splice(idx, 1)[0];
      await env.OCTO_KV.delete(`key:${removed.token}`);
      await env.OCTO_KV.put(`ws:${workspace.id}`, JSON.stringify(workspace));
      return json({ ok: true, removed: targetId });
    }

    // 5. Cloud Profile Metadata & Encrypted Blob Sync (handles 100+ / 10,000+ profiles)
    if (path === "/api/profiles" && req.method === "GET") {
      const prefix = `prof:${workspace.id}:`;
      const list = await env.OCTO_KV.list({ prefix, limit: 1000 });
      const profiles: Record<string, unknown>[] = [];
      // Parallel batch fetch
      const vals = await Promise.all(list.keys.map((k) => env.OCTO_KV.get(k.name)));
      for (const raw of vals) {
        if (!raw) continue;
        const meta = JSON.parse(raw) as Record<string, unknown>;
        if (canAccessProfile(member, meta)) {
          profiles.push(meta);
        }
      }
      return json({ ok: true, count: profiles.length, profiles });
    }

    const profBlobMatch = path.match(/^\/api\/profiles\/([a-zA-Z0-9_-]+)\/blob$/);
    if (profBlobMatch) {
      const profileId = profBlobMatch[1];
      const blobKey = `${workspace.id}/${profileId}.tar.gz.enc`;

      if (req.method === "PUT") {
        const buf = await req.arrayBuffer();
        await env.OCTO_R2.put(blobKey, buf, {
          httpMetadata: { contentType: "application/octet-stream" },
          customMetadata: {
            workspace_id: workspace.id,
            profile_id: profileId,
            updated_at: new Date().toISOString(),
          },
        });
        return json({ ok: true, profile_id: profileId, size_bytes: buf.byteLength, blob_key: blobKey });
      }

      if (req.method === "GET") {
        const obj = await env.OCTO_R2.get(blobKey);
        if (!obj) return err("Profile archive not found in cloud", 404);
        return new Response(obj.body, {
          headers: {
            "Content-Type": "application/octet-stream",
            "X-Octo-Size": String(obj.size),
            ...CORS_HEADERS,
          },
        });
      }
    }

    const profMatch = path.match(/^\/api\/profiles\/([a-zA-Z0-9_-]+)$/);
    if (profMatch) {
      const profileId = profMatch[1];
      const kvKey = `prof:${workspace.id}:${profileId}`;

      if (req.method === "PUT") {
        const meta = (await req.json().catch(() => null)) as Record<string, unknown> | null;
        if (!meta) return err("Invalid JSON body", 400);
        meta.id = profileId;
        meta.synced_at = new Date().toISOString();
        meta.synced_by = member.name;
        await env.OCTO_KV.put(kvKey, JSON.stringify(meta));
        return json({ ok: true, profile: meta });
      }

      if (req.method === "GET") {
        const raw = await env.OCTO_KV.get(kvKey);
        if (!raw) return err("Profile not found", 404);
        const meta = JSON.parse(raw) as Record<string, unknown>;
        if (!canAccessProfile(member, meta)) return err("Forbidden by tag policy", 403);
        return json({ ok: true, profile: meta });
      }

      if (req.method === "DELETE") {
        await env.OCTO_KV.delete(kvKey);
        await env.OCTO_R2.delete(`${workspace.id}/${profileId}.tar.gz.enc`);
        return json({ ok: true, deleted: profileId });
      }
    }

    // 6. Create & Revoke Share Links
    if (path === "/api/shares" && req.method === "POST") {
      const body = (await req.json().catch(() => ({}))) as {
        profile_id: string;
        profile_meta?: Record<string, unknown>;
        mode?: "clone" | "transfer" | "team";
        expires_in_hours?: number;
        max_uses?: number;
      };
      if (!body.profile_id) return err("profile_id required", 400);

      let meta = body.profile_meta;
      if (!meta) {
        const existing = await env.OCTO_KV.get(`prof:${workspace.id}:${body.profile_id}`);
        if (existing) meta = JSON.parse(existing);
        else meta = { id: body.profile_id };
      }

      const blobKey = `${workspace.id}/${body.profile_id}.tar.gz.enc`;
      const head = await env.OCTO_R2.head(blobKey);

      const token = `octo_share_${randomHex(12)}`;
      const hours = Math.min(Math.max(body.expires_in_hours || 72, 1), 720);
      const expiresAt = new Date(Date.now() + hours * 3600_000).toISOString();

      const rec: ShareRecord = {
        token,
        workspace_id: workspace.id,
        profile_id: body.profile_id,
        profile_meta: meta!,
        mode: body.mode || "clone",
        created_at: new Date().toISOString(),
        expires_at: expiresAt,
        max_uses: body.max_uses ?? 10,
        uses: 0,
        has_blob: head !== null,
        blob_key: blobKey,
      };
      await env.OCTO_KV.put(`share:${token}`, JSON.stringify(rec), {
        expirationTtl: hours * 3600,
      });
      return json(
        {
          ok: true,
          token,
          share_url: `${url.origin}/api/shares/${token}`,
          expires_at: expiresAt,
          has_blob: rec.has_blob,
        },
        201
      );
    }

    const shareDelMatch = path.match(/^\/api\/shares\/([a-zA-Z0-9_-]+)$/);
    if (shareDelMatch && req.method === "DELETE") {
      await env.OCTO_KV.delete(`share:${shareDelMatch[1]}`);
      return json({ ok: true, revoked: shareDelMatch[1] });
    }

    // 7. Cloud Browser Node Registry & Remote Browser Session Orchestration
    if (path === "/api/cloud-nodes/register" && req.method === "POST") {
      const body = (await req.json().catch(() => ({}))) as Partial<CloudNode>;
      const id = body.id || `node_${randomHex(6)}`;
      const node: CloudNode = {
        id,
        workspace_id: workspace.id,
        name: body.name || `Cloud Node (${body.region || "global"})`,
        public_url: (body.public_url || "").replace(/\/+$/, ""),
        region: body.region || "us-east",
        max_concurrent: body.max_concurrent || 10,
        active_sessions: body.active_sessions || 0,
        node_secret: body.node_secret || "",
        last_seen: new Date().toISOString(),
      };
      if (!node.public_url) return err("public_url required", 400);
      await env.OCTO_KV.put(`node:${workspace.id}:${id}`, JSON.stringify(node), {
        expirationTtl: 180,
      });
      return json({ ok: true, node }, 201);
    }

    if (path === "/api/cloud-nodes" && req.method === "GET") {
      const prefix = `node:${workspace.id}:`;
      const list = await env.OCTO_KV.list({ prefix });
      const nodes: CloudNode[] = [];
      for (const k of list.keys) {
        const raw = await env.OCTO_KV.get(k.name);
        if (raw) {
          const n: CloudNode = JSON.parse(raw);
          nodes.push({ ...n, node_secret: "" });
        }
      }
      return json({ ok: true, count: nodes.length, nodes });
    }

    if (path === "/api/cloud-sessions/start" && req.method === "POST") {
      const body = (await req.json().catch(() => ({}))) as {
        profile_id: string;
        node_id?: string;
        start_url?: string;
      };
      if (!body.profile_id) return err("profile_id required", 400);

      // Find best available cloud node
      const prefix = `node:${workspace.id}:`;
      const list = await env.OCTO_KV.list({ prefix });
      const nodes: CloudNode[] = [];
      for (const k of list.keys) {
        const raw = await env.OCTO_KV.get(k.name);
        if (raw) nodes.push(JSON.parse(raw));
      }
      const target = body.node_id
        ? nodes.find((n) => n.id === body.node_id)
        : nodes
            .filter((n) => n.active_sessions < n.max_concurrent)
            .sort((a, b) => a.active_sessions - b.active_sessions)[0];

      if (!target) {
        return err(
          "No online cloud browser nodes registered in this workspace. Run `octofree cloud-node` or deploy Dockerfile.cloud-node.",
          503
        );
      }

      // Forward start command to the cloud node
      const resp = await fetch(`${target.public_url}/api/cloud/launch`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          ...(target.node_secret ? { "X-Node-Secret": target.node_secret } : {}),
        },
        body: JSON.stringify({
          profile_id: body.profile_id,
          start_url: body.start_url,
          cloud_url: url.origin,
          workspace_key: workspace.api_key,
        }),
      });
      const data = await resp.json().catch(() => ({ ok: false, error: "Invalid node response" }));
      return json({ ok: resp.ok, node: { id: target.id, name: target.name, region: target.region }, ...(data as object) }, resp.status);
    }

    return err("Not found", 404);
  },
};

const PORTAL_HTML = `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width,initial-scale=1" />
  <title>OctoFree Cloud — Open-Source Anti-Detect Sync &amp; Cloud Browsers</title>
  <style>
    body{margin:0;font-family:system-ui,-apple-system,Segoe UI,sans-serif;background:#0b0f17;color:#e6edf3;display:grid;place-items:center;min-height:100vh}
    .card{max-width:640px;width:92%;background:#131a27;border:1px solid #243047;border-radius:14px;padding:28px;box-shadow:0 16px 40px rgba(0,0,0,.4)}
    h1{margin:0 0 8px;font-size:24px;display:flex;align-items:center;gap:10px}
    .badge{background:#1d4ed8;color:#fff;font-size:12px;padding:3px 9px;border-radius:999px;font-weight:600}
    p{color:#94a3b8;line-height:1.5;font-size:14px}
    code{background:#0b0f17;padding:2px 6px;border-radius:5px;color:#7dd3fc;font-size:13px}
    .grid{display:grid;grid-template-columns:1fr 1fr;gap:12px;margin-top:18px}
    .stat{background:#0f1520;border:1px solid #1e293b;border-radius:10px;padding:12px}
    .stat b{display:block;font-size:16px;color:#38bdf8}
    .stat span{font-size:12px;color:#94a3b8}
    button{margin-top:18px;background:#2563eb;color:#fff;border:none;padding:10px 16px;border-radius:8px;font-weight:600;cursor:pointer}
    button:hover{background:#1d4ed8}
    pre{background:#0b0f17;border:1px solid #1e293b;border-radius:8px;padding:12px;font-size:12px;overflow:auto;color:#a7f3d0;display:none}
  </style>
</head>
<body>
  <div class="card">
    <h1>OctoFree Cloud <span class="badge">FREE &amp; OPEN SOURCE</span></h1>
    <p>Edge sync, E2E encrypted profile sharing, team workspaces, and remote Cloud Browser orchestration powered by Cloudflare Workers + R2 + KV.</p>
    <div class="grid">
      <div class="stat"><b>Unlimited</b><span>Profiles &amp; Team Shares ($0 tier)</span></div>
      <div class="stat"><b>AES-256-GCM</b><span>End-to-End Encrypted Blobs</span></div>
      <div class="stat"><b>Cloud Nodes</b><span>Live Interactive CDP Streaming</span></div>
      <div class="stat"><b>Rust Core</b><span>&lt;15 MB RAM Local &amp; Cloud Engine</span></div>
    </div>
    <button onclick="createWs()">Create Free Cloud Workspace Key</button>
    <pre id="out"></pre>
  </div>
  <script>
    async function createWs(){
      const r = await fetch('/api/workspaces',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({name:'OctoFree Workspace'})});
      const d = await r.json();
      const el = document.getElementById('out');
      el.style.display='block';
      el.textContent = JSON.stringify(d, null, 2);
    }
  </script>
</body>
</html>`;
