// The Cloudflare Worker around api.mjs and watch.mjs: HTTP in, JSON out, and a timer.
import wasm from "../../web/lazswap.wasm";
import { loadSwap } from "../../web/lazswap.mjs";
import { Chain, EXPLORERS, TIP_TTL_MS } from "../../web/chain.mjs";
import { D1Store } from "./store.mjs";
import { handle, HttpError, MAX_BODY, BETA_CAP } from "./api.mjs";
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
    chains: { btc: new Chain(EXPLORERS.btc, { verifySpend, tipTtlMs: TIP_TTL_MS }), xbt: new Chain(EXPLORERS.xbt, { verifySpend, tipTtlMs: TIP_TTL_MS }) },
    now: () => Math.floor(Date.now() / 1000),
    network: "main",
    open: env.OPEN === "1",
    // The most one listing may carry while LazSwap is a beta.
    cap: BETA_CAP,
    operatorHash: env.OPERATOR_HASH || null,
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

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    try {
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
      const raw = request.headers.get("cf-connecting-ip") || "unknown";
      // One IPv6 customer has a whole /64: limits count by that, not by the single address.
      const ip = raw.includes(":") ? raw.split(":").slice(0, 4).join(":") : raw;
      // The operator's check that mail goes out: sends one message to LazSwap's own address.
      if (url.pathname === "/api/admin/mailtest" && request.method === "POST") {
        const given = request.headers.get("x-lazswap-admin") || "";
        if (!env.ADMIN_TOKEN || given.length !== env.ADMIN_TOKEN.length || !crypto.subtle.timingSafeEqual(new TextEncoder().encode(given), new TextEncoder().encode(env.ADMIN_TOKEN))) throw new HttpError(404, "not found");
        const e = await environment(env);
        try { await e.mail(env.SMTP_USER, "LazSwap mail test (from the server)", "This is a test of LazSwap's alert mail, sent by the server. No action needed."); } catch (err) { throw new HttpError(502, String(err.message).slice(0, 200)); }
        return json(200, { sent: true });
      }
      const out = await handle(await environment(env), request.method, url.pathname, body, ip, request.headers.get("x-lazswap-token"), request.headers.get("x-lazswap-operator"));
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
