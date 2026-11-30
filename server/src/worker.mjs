// The Cloudflare Worker around api.mjs and watch.mjs: HTTP in, JSON out, and a timer.
import wasm from "../../web/lazswap.wasm";
import { loadSwap } from "../../web/lazswap.mjs";
import { Chain, EXPLORERS } from "../../web/chain.mjs";
import { D1Store } from "./store.mjs";
import { handle, HttpError, MAX_BODY } from "./api.mjs";
import { watch } from "./watch.mjs";

let swapPromise;

async function environment(env) {
  swapPromise ||= loadSwap(wasm);
  const swap = await swapPromise;
  const verifySpend = (hex, txid, vout) => { try { return swap({ op: "spends", tx: hex, txid, vout }).spends ? swap({ op: "txid", tx: hex }).txid : null; } catch { return null; } };
  return {
    store: new D1Store(env.DB),
    swap,
    chains: { btc: new Chain(EXPLORERS.btc, { verifySpend }), xbt: new Chain(EXPLORERS.xbt, { verifySpend }) },
    now: () => Math.floor(Date.now() / 1000),
    network: "main",
    mail: async (to, subject, text) => {
      if (!env.MAIL) throw new Error("mail is not set up");
      await env.MAIL.send({ to, from: { email: env.MAIL_FROM, name: "LazSwap" }, subject, text });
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
        const text = await request.text();
        if (text.length > MAX_BODY) throw new HttpError(413, "too large");
        try { body = JSON.parse(text); } catch { throw new HttpError(400, "not JSON"); }
        if (!body || typeof body !== "object") throw new HttpError(400, "not an object");
      }
      const ip = request.headers.get("cf-connecting-ip") || "unknown";
      const out = await handle(await environment(env), request.method, url.pathname, body, ip, request.headers.get("x-lazswap-token"));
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
