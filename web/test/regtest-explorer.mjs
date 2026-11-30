// A block explorer for a regtest node: just enough of the mempool.space API for chain.mjs.
// Test use only. It knows every transaction by scanning all blocks and the mempool on each
// request, which a regtest chain of a few hundred blocks allows.
import http from "node:http";

export function explorer(rpcUrl, auth, port) {
  const rpc = async (method, params = []) => {
    const res = await fetch(rpcUrl, { method: "POST", headers: { authorization: auth, "content-type": "application/json" }, body: JSON.stringify({ method, params, id: 1 }) });
    const body = await res.json();
    if (body.error) throw Object.assign(new Error(body.error.message), { rpc: body.error });
    return body.result;
  };
  let cache = { height: -1, txs: new Map() };

  // txid -> { tx (verbose), height | null }
  async function index() {
    const height = await rpc("getblockcount");
    if (height < cache.height) cache = { height: -1, txs: new Map() };
    for (let h = cache.height + 1; h <= height; h++) {
      const block = await rpc("getblock", [await rpc("getblockhash", [h]), 2]);
      for (const tx of block.tx) cache.txs.set(tx.txid, { tx, height: h, hash: block.hash });
    }
    cache.height = height;
    const all = new Map(cache.txs);
    for (const txid of await rpc("getrawmempool")) {
      const tx = await rpc("getrawtransaction", [txid, true]).catch(() => null);
      if (tx) all.set(txid, { tx, height: null, hash: null });
    }
    return { height, all };
  }

  const status = (e) => (e.height === null ? { confirmed: false } : { confirmed: true, block_height: e.height, block_hash: e.hash });

  async function route(method, path, body) {
    let m;
    if (path === "/api/blocks/tip/height") return String(await rpc("getblockcount"));
    if ((m = path.match(/^\/api\/block-height\/(\d+)$/))) return rpc("getblockhash", [Number(m[1])]);
    if ((m = path.match(/^\/api\/block\/([0-9a-f]{64})$/))) {
      const b = await rpc("getblockheader", [m[1]]);
      return { id: b.hash, height: b.height, timestamp: b.time, mediantime: b.mediantime };
    }
    if (path === "/api/v1/fees/recommended") return { fastestFee: 1 };
    if (method === "POST" && path === "/api/tx") return rpc("sendrawtransaction", [body.trim(), 0]);
    const { all } = await index();
    if ((m = path.match(/^\/api\/tx\/([0-9a-f]{64})\/(hex|status)$/))) {
      const e = all.get(m[1]);
      if (!e) return null;
      return m[2] === "hex" ? e.tx.hex : status(e);
    }
    if ((m = path.match(/^\/api\/tx\/([0-9a-f]{64})\/outspends$/))) {
      const e = all.get(m[1]);
      if (!e) return null;
      return e.tx.vout.map((o) => {
        const by = [...all.values()].find((x) => x.tx.vin.some((i) => i.txid === m[1] && i.vout === o.n));
        return by ? { spent: true, txid: by.tx.txid, status: status(by) } : { spent: false };
      });
    }
    if ((m = path.match(/^\/api\/address\/([a-z0-9]+)\/(utxo|txs)$/))) {
      const mine = (o) => o.scriptPubKey?.address === m[1];
      const spent = new Set();
      for (const e of all.values()) for (const i of e.tx.vin) if (i.txid) spent.add(`${i.txid}:${i.vout}`);
      if (m[2] === "utxo") {
        const out = [];
        for (const e of all.values()) for (const o of e.tx.vout) if (mine(o) && !spent.has(`${e.tx.txid}:${o.n}`)) out.push({ txid: e.tx.txid, vout: o.n, value: Math.round(o.value * 1e8), status: status(e) });
        return out;
      }
      const funding = new Set([...all.values()].filter((e) => e.tx.vout.some(mine)).map((e) => e.tx.txid));
      return [...all.values()].filter((e) => funding.has(e.tx.txid) || e.tx.vin.some((i) => funding.has(i.txid) && mine(all.get(i.txid).tx.vout[i.vout])))
        .map((e) => ({ txid: e.tx.txid, vin: e.tx.vin.map((i) => ({ txid: i.txid, vout: i.vout })), status: status(e) }));
    }
    return null;
  }

  const server = http.createServer(async (req, res) => {
    let body = "";
    for await (const chunk of req) body += chunk;
    try {
      const out = await route(req.method, new URL(req.url, "http://x").pathname, body);
      if (out === null) { res.writeHead(404).end("not found"); return; }
      const text = typeof out === "string" ? out : JSON.stringify(out);
      res.writeHead(200, { "content-type": typeof out === "string" ? "text/plain" : "application/json" }).end(text);
    } catch (e) {
      res.writeHead(400).end(JSON.stringify({ error: e.message }));
    }
  });
  return new Promise((resolve) => server.listen(port, "127.0.0.1", () => resolve({ rpc, close: () => server.close(), base: `http://127.0.0.1:${port}` })));
}
