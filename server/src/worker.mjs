// The Cloudflare Worker around api.mjs and watch.mjs: HTTP in, JSON out, and a timer.
import { boardHtml } from "./board.mjs";
import wasm from "../../web/lazswap.wasm";
import { loadSwap } from "../../web/lazswap.mjs";
import { Chain, EXPLORERS, TIP_TTL_MS } from "../../web/chain.mjs";

// An explorer that accepts a connection and then says nothing is given up on after this long. The
// page waits 15 s; the watchtower asks many questions in one run, and with one slow explorer of
// three every one of them waited the whole time though two had answered (deep review, 2026-12-05).
const EXPLORER_TIMEOUT_MS = 5000;
import { D1Store } from "./store.mjs";
import { handle, HttpError, MAX_BODY, BETA_CAP, ipKey } from "./api.mjs";
import { watch } from "./watch.mjs";
import { sendMail } from "./smtp.mjs";
import { readLimited } from "./body.mjs";

let swapPromise;

async function environment(env) {
  swapPromise ||= loadSwap(wasm);
  const swap = await swapPromise;
  const verifySpend = (hex, txid, vout) => { try { return swap({ op: "spends", tx: hex, txid, vout }).spends ? swap({ op: "txid", tx: hex }).txid : null; } catch { return null; } };
  return {
    store: new D1Store(env.DB),
    swap,
    chains: { btc: new Chain(EXPLORERS.btc, { verifySpend, tipTtlMs: TIP_TTL_MS, timeoutMs: EXPLORER_TIMEOUT_MS }), xbt: new Chain(EXPLORERS.xbt, { verifySpend, tipTtlMs: TIP_TTL_MS, timeoutMs: EXPLORER_TIMEOUT_MS }) },
    now: () => Math.floor(Date.now() / 1000),
    network: "main",
    open: env.OPEN === "1",
    // The most one listing may carry while LazSwap is a beta.
    cap: BETA_CAP,
    operatorHash: env.OPERATOR_HASH || null,
    // The bot's two wallets (public addresses): the only deposits the operator's rights cover.
    operatorDeposits: (env.OPERATOR_WALLETS || "").split(",").map((a) => a.trim()).filter(Boolean).map((address) => swap({ op: "address", address, network: "main" }).script),
    // Where the bot asks for a person: a Worker secret, never in the code.
    alertTo: env.ALERT_TO || env.SMTP_USER,
    // NonKYC's public XBT/BTC ticker (no key): best bid, best ask, last trade.
    price: async () => {
      const r = await fetch("https://api.nonkyc.io/api/v2/market/getbysymbol/XBT_BTC", { signal: AbortSignal.timeout(5000), cf: { cacheTtl: 60 } });
      if (!r.ok) throw new Error(`price HTTP ${r.status}`);
      const t = await r.json();
      return { bid: Number(t.bestBid), ask: Number(t.bestAsk), last: Number(t.lastPrice), source: "NonKYC" };
    },
    // NonKYC's public XBT/BTC price history (no key), for the Market charts: 30 days of hourly
    // closes and the last day in quarter hours, each as [unix seconds, BTC per XBT].
    candles: async () => {
      const get = async (resolution, count) => {
        const r = await fetch(`https://api.nonkyc.io/api/v2/market/candles?symbol=XBT_BTC&resolution=${resolution}&countBack=${count}&firstDataRequest=1`, { signal: AbortSignal.timeout(8000), cf: { cacheTtl: 300 } });
        if (!r.ok) throw new Error(`candles HTTP ${r.status}`);
        return ((await r.json()).bars || []).map((b) => [Math.floor(Number(b.time) / 1000), Number(b.close)]);
      };
      const [hours, quarters] = await Promise.all([get(60, 720), get(15, 96)]);
      return { hours, quarters, source: "NonKYC" };
    },
    // Bitcoin in US dollars, for showing listings' dollar value (mempool.space, public, no key).
    usd: async () => {
      const r = await fetch("https://mempool.space/api/v1/prices", { signal: AbortSignal.timeout(5000), cf: { cacheTtl: 120 } });
      if (!r.ok) throw new Error(`usd HTTP ${r.status}`);
      return Number((await r.json()).USD);
    },
    mail: async (to, subject, text) => {
      if (!env.SMTP_TOKEN) throw new Error("mail is not set up");
      await sendMail({ host: env.SMTP_HOST, port: env.SMTP_PORT, user: env.SMTP_USER, token: env.SMTP_TOKEN, to, subject, text });
    },
  };
}

const json = (status, body) => new Response(JSON.stringify(body), {
  status,
  headers: { "content-type": "application/json", "cache-control": "no-store", "x-content-type-options": "nosniff" },
});

// Public reads served from Cloudflare's cache, and for how long.
const CACHED = { "/api/health": 10, "/api/listings": 10, "/api/price": 60, "/api/market": 300, "/api/board.html": 30 };
// The no-JavaScript listings page: no script, form, frame or inline style may run on it.
const HTML_HEADERS = {
  "content-type": "text/html; charset=utf-8",
  "content-security-policy": "default-src 'none'; style-src 'self'; font-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
  "x-content-type-options": "nosniff",
  "referrer-policy": "no-referrer",
};

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);
    // The two public reads anyone may repeat (the board and the health report) are served from
    // Cloudflare's cache for a few seconds: a flood of them costs no database reads (audit
    // 2026-12-02, H3). Nothing private is ever cached: both are the same for every caller.
    const cacheable = request.method === "GET" && Object.hasOwn(CACHED, url.pathname);
    // Cached by path alone (and the board's language): any other query string would make a new
    // cache entry, and each miss costs database reads (deep review, 2026-12-05).
    const cacheKey = new Request(`${url.origin}${url.pathname}${url.pathname === "/api/board.html" && url.searchParams.get("lang") === "zh" ? "?lang=zh" : ""}`, { method: "GET" });
    if (cacheable) {
      const hit = await caches.default.match(cacheKey);
      // A cached copy comes back with the zone's browser lifetime (4 hours), not ours: set ours again,
      // or a browser could keep showing old listings (the no-JavaScript page reloads every minute).
      if (hit) {
        const fresh = new Response(hit.body, hit);
        fresh.headers.set("cache-control", `public, max-age=${CACHED[url.pathname]}`);
        return fresh;
      }
    }
    try {
      const raw = request.headers.get("cf-connecting-ip") || "unknown";
      // One IPv6 customer has a whole /56 or more: limits count by that, not by the single address.
      const ip = ipKey(raw);
      if (env.API_LIMIT && !(await env.API_LIMIT.limit({ key: ip })).success) throw new HttpError(429, "too many requests, try later");
      if (!["GET", "POST"].includes(request.method)) throw new HttpError(405, "method not allowed");
      let body = null;
      if (request.method === "POST") {
        // The page and the API share an origin; a form on another site cannot post JSON here.
        if (!(request.headers.get("content-type") || "").startsWith("application/json")) throw new HttpError(415, "send JSON");
        // Refused before reading where the size is declared; otherwise read in pieces and cut off
        // at the limit, never held whole (audit 2026-12-02, M4).
        if (Number(request.headers.get("content-length") || 0) > MAX_BODY) throw new HttpError(413, "too large");
        const text = await readLimited(request, MAX_BODY);
        try { body = JSON.parse(text); } catch { throw new HttpError(400, "not JSON"); }
        if (!body || typeof body !== "object") throw new HttpError(400, "not an object");
      }
      // The operator's check that mail goes out: sends one message to LazSwap's own address.
      if (url.pathname === "/api/admin/mailtest" && request.method === "POST") {
        const given = request.headers.get("x-lazswap-admin") || "";
        if (!env.ADMIN_TOKEN || given.length !== env.ADMIN_TOKEN.length || !crypto.subtle.timingSafeEqual(new TextEncoder().encode(given), new TextEncoder().encode(env.ADMIN_TOKEN))) throw new HttpError(404, "not found");
        const e = await environment(env);
        try { await e.mail(env.SMTP_USER, "LazSwap mail test (from the server)", "This is a test of LazSwap's alert mail, sent by the server. No action needed."); } catch (err) { throw new HttpError(502, String(err.message).slice(0, 200)); }
        return json(200, { sent: true });
      }
      // The listings as plain HTML, for visitors with JavaScript off (Mike, 2026-12-05). Read only.
      if (url.pathname === "/api/board.html") {
        if (request.method !== "GET") throw new HttpError(405, "method not allowed");
        const e = await environment(env);
        const { listings } = await handle(e, "GET", "/api/listings", null, ip);
        let price = null;
        try { price = await handle(e, "GET", "/api/price", null, ip); } catch { price = null; }
        const page = new Response(boardHtml({ listings, price, zh: url.searchParams.get("lang") === "zh" }), { status: 200, headers: { ...HTML_HEADERS, "cache-control": `public, max-age=${CACHED["/api/board.html"]}` } });
        ctx?.waitUntil(caches.default.put(cacheKey, page.clone()));
        return page;
      }
      const out = await handle(await environment(env), request.method, url.pathname, body, ip, request.headers.get("x-lazswap-token"), request.headers.get("x-lazswap-operator"));
      if (cacheable) {
        const shared = new Response(JSON.stringify(out), { status: 200, headers: { "content-type": "application/json", "cache-control": `public, max-age=${CACHED[url.pathname]}`, "x-content-type-options": "nosniff" } });
        ctx?.waitUntil(caches.default.put(cacheKey, shared.clone()));
        return shared;
      }
      return json(200, out);
    } catch (e) {
      if (e instanceof HttpError) return json(e.status, { error: e.message });
      console.error("unhandled", e?.stack || e);
      return json(500, { error: "server error" });
    }
  },

  async scheduled(_event, env, ctx) {
    ctx.waitUntil((async () => {
      const e = await environment(env);
      let report;
      try { report = await watch(e); } catch (err) { report = { errors: [`watch: ${String(err?.message || err).slice(0, 200)}`] }; }
      // Kept for /api/health, so that a stopped or failing watchtower is seen from outside.
      await e.store.put("meta", "watch", "last", { updated: e.now(), report });
      if (report.errors.length || report.locked || report.refunds) console.log("watch", JSON.stringify(report));
    })());
  },
};
