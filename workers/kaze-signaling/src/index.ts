/**
 * Kaze Link — Servidor de Sinalização HTTPS (Cloudflare Workers + Durable Objects Free Tier)
 *
 * - Zero armazenamento de vídeo, áudio, input ou arquivos (todo tráfego é P2P QUIC E2EE).
 * - Coordena códigos efêmeros, presença de amigos/dispositivos e UDP hole punching bilateral.
 * - Compatível com o plano GRATUITO da Cloudflare (sem cartão de crédito).
 */

export interface Env {
  SIGNALING_HUB: DurableObjectNamespace;
}

interface HostRecord {
  access_code: string;
  permanent_id: string;
  fingerprint: string;
  device_name: string;
  local_addrs: string[];
  public_addr: string | null;
  nat_type: string;
  expires_at_ms: number;
  updated_at_ms: number;
}

interface PresenceRecord {
  permanent_id: string;
  fingerprint: string;
  device_name: string;
  local_addrs: string[];
  public_addr: string | null;
  nat_type: string;
  last_seen_ms: number;
}

interface PunchSignal {
  client_name: string;
  client_fingerprint: string;
  client_local_addrs: string[];
  client_public_addr: string | null;
  ts_ms: number;
}

interface FriendRequestRecord {
  id: string;
  from_id: string;
  from_name: string;
  to_id: string;
  status: "pending" | "accepted" | "rejected";
  ts_ms: number;
}

function json(data: unknown, status = 200): Response {
  return new Response(JSON.stringify(data), {
    status,
    headers: {
      "content-type": "application/json; charset=utf-8",
      "cache-control": "no-store",
      "x-content-type-options": "nosniff",
    },
  });
}

function normCode(raw: unknown): string {
  return String(raw ?? "")
    .trim()
    .toUpperCase()
    .replace(/\s+/g, "");
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url);
    if (request.method === "GET" && url.pathname === "/health") {
      return json({ ok: true, service: "kaze-signaling", version: "1.0.1", now_ms: Date.now() });
    }
    const id = env.SIGNALING_HUB.idFromName("global-hub-v1");
    const stub = env.SIGNALING_HUB.get(id);
    return stub.fetch(request);
  },
};

export class SignalingHub {
  private hostsByCode = new Map<string, HostRecord>();
  private hostsByPermId = new Map<string, HostRecord>();
  private presenceByPermId = new Map<string, PresenceRecord>();
  private punchesByPermId = new Map<string, PunchSignal[]>();
  private friendRequests: FriendRequestRecord[] = [];
  private rateMap = new Map<string, { count: number; resetAt: number }>();

  constructor(private readonly state: DurableObjectState) {
    void this.state;
  }

  private checkRate(ip: string, limit = 120): boolean {
    const now = Date.now();
    const cur = this.rateMap.get(ip);
    if (!cur || now > cur.resetAt) {
      this.rateMap.set(ip, { count: 1, resetAt: now + 60_000 });
      return true;
    }
    cur.count += 1;
    return cur.count <= limit;
  }

  private purgeExpired(): void {
    const now = Date.now();
    for (const [code, rec] of this.hostsByCode.entries()) {
      if (rec.expires_at_ms <= now) {
        this.hostsByCode.delete(code);
        const byId = this.hostsByPermId.get(rec.permanent_id);
        if (byId && byId.access_code === code) {
          this.hostsByPermId.delete(rec.permanent_id);
        }
      }
    }
    for (const [pid, pres] of this.presenceByPermId.entries()) {
      if (now - pres.last_seen_ms > 90_000) {
        this.presenceByPermId.delete(pid);
      }
    }
    for (const [pid, list] of this.punchesByPermId.entries()) {
      const fresh = list.filter((p) => now - p.ts_ms <= 20_000);
      if (fresh.length === 0) {
        this.punchesByPermId.delete(pid);
      } else {
        this.punchesByPermId.set(pid, fresh);
      }
    }
    if (this.friendRequests.length > 500) {
      this.friendRequests = this.friendRequests.slice(-500);
    }
  }

  async fetch(request: Request): Promise<Response> {
    this.purgeExpired();
    const ip = request.headers.get("cf-connecting-ip") || "unknown";
    if (!this.checkRate(ip)) {
      return json({ ok: false, error: "rate_limited" }, 429);
    }

    const url = new URL(request.url);
    const path = url.pathname;

    if (request.method === "GET" && path === "/health") {
      return json({ ok: true, service: "kaze-signaling", now_ms: Date.now() });
    }

    if (request.method === "POST" && path === "/v1/host/register") {
      const body = (await request.json().catch(() => null)) as Record<string, unknown> | null;
      if (!body) return json({ ok: false, error: "invalid_json" }, 400);
      const access_code = normCode(body.access_code);
      const permanent_id = normCode(body.permanent_id);
      if (!access_code || !permanent_id) {
        return json({ ok: false, error: "missing_code_or_id" }, 400);
      }
      const ttl = Math.min(Math.max(Number(body.ttl_secs ?? 600), 30), 3600);
      const now = Date.now();
      const rec: HostRecord = {
        access_code,
        permanent_id,
        fingerprint: String(body.fingerprint ?? "").slice(0, 128),
        device_name: String(body.device_name ?? "Kaze-PC").slice(0, 64),
        local_addrs: Array.isArray(body.local_addrs)
          ? body.local_addrs.map(String).slice(0, 8)
          : [],
        public_addr: body.public_addr ? String(body.public_addr).slice(0, 64) : null,
        nat_type: String(body.nat_type ?? "unknown").slice(0, 32),
        expires_at_ms: now + ttl * 1000,
        updated_at_ms: now,
      };
      // Remove código anterior do mesmo permanent_id
      const prev = this.hostsByPermId.get(permanent_id);
      if (prev && prev.access_code !== access_code) {
        this.hostsByCode.delete(prev.access_code);
      }
      this.hostsByCode.set(access_code, rec);
      this.hostsByPermId.set(permanent_id, rec);
      this.presenceByPermId.set(permanent_id, {
        permanent_id,
        fingerprint: rec.fingerprint,
        device_name: rec.device_name,
        local_addrs: rec.local_addrs,
        public_addr: rec.public_addr,
        nat_type: rec.nat_type,
        last_seen_ms: now,
      });
      return json({ ok: true, access_code, permanent_id, expires_at_ms: rec.expires_at_ms });
    }

    if (request.method === "POST" && path === "/v1/host/heartbeat") {
      const body = (await request.json().catch(() => null)) as Record<string, unknown> | null;
      if (!body) return json({ ok: false, error: "invalid_json" }, 400);
      const permanent_id = normCode(body.permanent_id);
      const access_code = normCode(body.access_code);
      if (!permanent_id) return json({ ok: false, error: "missing_id" }, 400);
      const now = Date.now();
      const existing = (access_code ? this.hostsByCode.get(access_code) : undefined) ?? this.hostsByPermId.get(permanent_id);
      if (existing) {
        existing.expires_at_ms = now + 600_000;
        existing.updated_at_ms = now;
        if (Array.isArray(body.local_addrs)) existing.local_addrs = body.local_addrs.map(String).slice(0, 8);
        if (body.public_addr) existing.public_addr = String(body.public_addr).slice(0, 64);
        if (body.nat_type) existing.nat_type = String(body.nat_type).slice(0, 32);
      }
      this.presenceByPermId.set(permanent_id, {
        permanent_id,
        fingerprint: String(body.fingerprint ?? existing?.fingerprint ?? "").slice(0, 128),
        device_name: String(body.device_name ?? existing?.device_name ?? "Kaze-PC").slice(0, 64),
        local_addrs: Array.isArray(body.local_addrs)
          ? body.local_addrs.map(String).slice(0, 8)
          : existing?.local_addrs ?? [],
        public_addr: body.public_addr
          ? String(body.public_addr).slice(0, 64)
          : existing?.public_addr ?? null,
        nat_type: String(body.nat_type ?? existing?.nat_type ?? "unknown").slice(0, 32),
        last_seen_ms: now,
      });
      return json({ ok: true, now_ms: now });
    }

    if (request.method === "POST" && path === "/v1/host/unregister") {
      const body = (await request.json().catch(() => null)) as Record<string, unknown> | null;
      const code = normCode(body?.access_code);
      const pid = normCode(body?.permanent_id);
      if (code) this.hostsByCode.delete(code);
      if (pid) this.hostsByPermId.delete(pid);
      return json({ ok: true });
    }

    if (request.method === "POST" && path === "/v1/code/resolve") {
      const body = (await request.json().catch(() => null)) as Record<string, unknown> | null;
      if (!body) return json({ ok: false, error: "invalid_json" }, 400);
      const code = normCode(body.code ?? body.access_code);
      if (!code) return json({ found: false, reason: "invalid_code" }, 400);

      const rec = this.hostsByCode.get(code) ?? this.hostsByPermId.get(code);
      if (!rec) {
        const pres = this.presenceByPermId.get(code);
        if (pres) {
          return json({ found: false, reason: "host_paused", device_name: pres.device_name });
        }
        return json({ found: false, reason: "not_found" });
      }

      // Enfileira sinal de UDP hole punching para o Host disparar de volta ao cliente
      if (body.client_public_addr || (Array.isArray(body.client_local_addrs) && body.client_local_addrs.length > 0)) {
        const list = this.punchesByPermId.get(rec.permanent_id) ?? [];
        list.push({
          client_name: String(body.client_name ?? "Kaze-Viewer").slice(0, 64),
          client_fingerprint: String(body.client_fingerprint ?? "").slice(0, 128),
          client_local_addrs: Array.isArray(body.client_local_addrs)
            ? body.client_local_addrs.map(String).slice(0, 8)
            : [],
          client_public_addr: body.client_public_addr ? String(body.client_public_addr).slice(0, 64) : null,
          ts_ms: Date.now(),
        });
        this.punchesByPermId.set(rec.permanent_id, list.slice(-8));
      }

      return json({
        found: true,
        reason: "ok",
        host: {
          access_code: rec.access_code,
          permanent_id: rec.permanent_id,
          fingerprint: rec.fingerprint,
          device_name: rec.device_name,
          local_addrs: rec.local_addrs,
          public_addr: rec.public_addr,
          nat_type: rec.nat_type,
        },
      });
    }

    if (request.method === "GET" && path === "/v1/host/poll") {
      const pid = normCode(url.searchParams.get("permanent_id"));
      const code = normCode(url.searchParams.get("code"));
      const key = pid || this.hostsByCode.get(code)?.permanent_id || "";
      if (!key) return json({ punches: [] });
      const punches = this.punchesByPermId.get(key) ?? [];
      this.punchesByPermId.delete(key);
      return json({ punches });
    }

    // --- Amigos & Presença ---
    if (request.method === "POST" && path === "/v1/friends/request") {
      const body = (await request.json().catch(() => null)) as Record<string, unknown> | null;
      if (!body) return json({ ok: false, error: "invalid_json" }, 400);
      const from_id = normCode(body.from_id);
      const to_id = normCode(body.to_id);
      if (!from_id || !to_id || from_id === to_id) {
        return json({ ok: false, error: "invalid_ids" }, 400);
      }
      const existing = this.friendRequests.find(
        (r) => r.from_id === from_id && r.to_id === to_id && r.status === "pending"
      );
      if (!existing) {
        this.friendRequests.push({
          id: `${from_id}-${to_id}-${Date.now()}`,
          from_id,
          from_name: String(body.from_name ?? "Kaze-PC").slice(0, 64),
          to_id,
          status: "pending",
          ts_ms: Date.now(),
        });
      }
      return json({ ok: true });
    }

    if (request.method === "GET" && path === "/v1/friends/inbox") {
      const id = normCode(url.searchParams.get("id"));
      const incoming = this.friendRequests.filter((r) => r.to_id === id && r.status === "pending");
      const accepted_outgoing = this.friendRequests.filter((r) => r.from_id === id && r.status === "accepted");
      return json({ incoming, accepted_outgoing });
    }

    if (request.method === "POST" && path === "/v1/friends/respond") {
      const body = (await request.json().catch(() => null)) as Record<string, unknown> | null;
      if (!body) return json({ ok: false, error: "invalid_json" }, 400);
      const from_id = normCode(body.from_id);
      const to_id = normCode(body.to_id);
      const accept = Boolean(body.accept);
      for (const r of this.friendRequests) {
        if (r.from_id === from_id && r.to_id === to_id && r.status === "pending") {
          r.status = accept ? "accepted" : "rejected";
        }
      }
      return json({ ok: true });
    }

    if (request.method === "POST" && path === "/v1/presence/query") {
      const body = (await request.json().catch(() => null)) as Record<string, unknown> | null;
      const ids = Array.isArray(body?.ids) ? body!.ids.map(normCode).slice(0, 64) : [];
      const items = ids.map((id) => {
        const host = this.hostsByPermId.get(id);
        const pres = this.presenceByPermId.get(id);
        return {
          permanent_id: id,
          online: Boolean(host || pres),
          host_active: Boolean(host),
          device_name: host?.device_name ?? pres?.device_name ?? "",
          local_addrs: host?.local_addrs ?? pres?.local_addrs ?? [],
          public_addr: host?.public_addr ?? pres?.public_addr ?? null,
          nat_type: host?.nat_type ?? pres?.nat_type ?? "unknown",
        };
      });
      return json({ items });
    }

    return json({ ok: false, error: "not_found" }, 404);
  }
}
