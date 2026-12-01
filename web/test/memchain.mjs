// A chain in memory, served through the explorer API that web/chain.mjs reads: the real Chain
// class, its quorum rule and the real swap code run against it, with no node and no waiting.
// It keeps the rules the swap depends on: an output is spent once, a transaction whose lock
// time has not passed is refused, an unconfirmed transaction is replaced only by one that
// pays more, and what is in a block stays there.
//
//   const ledger = new Ledger(swap, { time });
//   const chain = new Chain(ledger.explorers(3), { fetchFn: ledger.fetch, verifySpend });
//
// An explorer can be told to lie or go silent: ledger.lie("http://e1", (path, honest) => ...).

export class Ledger {
  constructor(swap, { time = 1_800_000_000, name = "c" } = {}) {
    Object.assign(this, { swap, time, name, height: 100, txs: new Map(), spent: new Map(), feeRate: 1, liars: new Map() });
    this.fetch = (url, init = {}) => this.#serve(new URL(url), init);
  }

  explorers(n) { return Array.from({ length: n }, (_, i) => `http://${this.name}${i}`); }
  lie(base, fn) { if (fn) this.liars.set(base, fn); else this.liars.delete(base); }
  get mediantime() { return this.time - 3600; }

  #info(hex) {
    const i = this.swap({ op: "tx_info", tx: hex });
    i.addresses = i.outputs.map((o) => { try { return this.swap({ op: "script_address", script: o.script, network: "regtest" }).address; } catch { return null; } });
    return i;
  }

  // A payment from outside the swap (a user's wallet): accepted as it is, unconfirmed.
  fund(hex) {
    const info = this.#info(hex);
    this.txs.set(info.txid, { hex, info, height: null });
    for (const i of info.inputs) this.spent.set(`${i.txid}:${i.vout}`, info.txid);
    return info.txid;
  }

  #fee(info) {
    let inSum = 0;
    for (const i of info.inputs) inSum += this.txs.get(i.txid).info.outputs[i.vout].value;
    return inSum - info.outputs.reduce((s, o) => s + o.value, 0);
  }

  // What a node does with a transaction it is handed. Returns the txid or throws its refusal.
  send(hex) {
    const info = this.#info(hex);
    if (this.txs.has(info.txid)) return info.txid;
    if (info.lock_time >= 500_000_000 && info.lock_time >= this.mediantime) throw new Error("non-final");
    const rivals = new Set();
    for (const i of info.inputs) {
      const prev = this.txs.get(i.txid);
      if (!prev || !prev.info.outputs[i.vout]) throw new Error("missing-inputs");
      const by = this.spent.get(`${i.txid}:${i.vout}`);
      if (by) rivals.add(by);
    }
    for (const r of rivals) {
      const rival = this.txs.get(r);
      if (rival.height !== null) throw new Error("missing-inputs");
      if (this.#fee(info) <= this.#fee(rival.info)) throw new Error("insufficient fee, rejecting replacement");
    }
    for (const r of rivals) this.#drop(r);
    this.txs.set(info.txid, { hex, info, height: null });
    for (const i of info.inputs) this.spent.set(`${i.txid}:${i.vout}`, info.txid);
    return info.txid;
  }

  #drop(txid) {
    const t = this.txs.get(txid);
    for (const i of t.info.inputs) if (this.spent.get(`${i.txid}:${i.vout}`) === txid) this.spent.delete(`${i.txid}:${i.vout}`);
    this.txs.delete(txid);
  }

  // `n` blocks, ten minutes apart; the first takes everything waiting, unless `only` names what it takes.
  mine(n = 1, only = null) {
    for (let k = 0; k < n; k++) {
      this.height += 1;
      this.time += 600;
      if (k === 0) for (const [txid, t] of this.txs) if (t.height === null && (!only || only.includes(txid))) t.height = this.height;
    }
  }

  // Time passes with blocks being made: the chain's clock follows.
  advance(to) { if (to > this.time) { this.height += Math.ceil((to - this.time) / 600); this.time = to; } }

  confirmations(txid) { const t = this.txs.get(txid); return !t || t.height === null ? 0 : this.height - t.height + 1; }
  // Confirmed value at an address, as a wallet would count it.
  received(address) {
    let sum = 0;
    for (const t of this.txs.values()) if (t.height !== null) t.info.outputs.forEach((o, n) => { if (t.info.addresses[n] === address) sum += o.value; });
    return sum;
  }

  #status(t) { return t.height === null ? { confirmed: false } : { confirmed: true, block_height: t.height, block_hash: `h${t.height}` }; }

  #route(method, path, body) {
    let m;
    if (path === "/api/blocks/tip/height") return String(this.height);
    if ((m = path.match(/^\/api\/block-height\/(\d+)$/))) return `h${m[1]}`;
    if ((m = path.match(/^\/api\/block\/h(\d+)$/))) return { id: `h${m[1]}`, height: Number(m[1]), timestamp: this.time, mediantime: this.mediantime };
    if (path === "/api/v1/fees/recommended") return { fastestFee: this.feeRate };
    if (method === "POST" && path === "/api/tx") return this.send(String(body).trim());
    if ((m = path.match(/^\/api\/tx\/([0-9a-f]{64})\/(hex|status)$/))) {
      const t = this.txs.get(m[1]);
      return !t ? null : m[2] === "hex" ? t.hex : this.#status(t);
    }
    if ((m = path.match(/^\/api\/tx\/([0-9a-f]{64})\/outspends$/))) {
      const t = this.txs.get(m[1]);
      if (!t) return null;
      return t.info.outputs.map((_, n) => {
        const by = this.spent.get(`${m[1]}:${n}`);
        return by ? { spent: true, txid: by, status: this.#status(this.txs.get(by)) } : { spent: false };
      });
    }
    if ((m = path.match(/^\/api\/address\/([a-z0-9]+)\/(utxo|txs)$/))) {
      const out = [], seen = [];
      for (const [txid, t] of this.txs) {
        let touches = false;
        t.info.outputs.forEach((o, n) => {
          if (t.info.addresses[n] !== m[1]) return;
          touches = true;
          if (!this.spent.has(`${txid}:${n}`)) out.push({ txid, vout: n, value: o.value, status: this.#status(t) });
        });
        if (touches || t.info.inputs.some((i) => this.txs.get(i.txid)?.info.addresses[i.vout] === m[1])) seen.push({ txid, vin: t.info.inputs.map((i) => ({ txid: i.txid, vout: i.vout })), status: this.#status(t) });
      }
      return m[2] === "utxo" ? out : seen;
    }
    return null;
  }

  async #serve(url, init) {
    const path = url.pathname, method = init.method || "GET";
    const reply = (v) => v === null ? new Response("not found", { status: 404 }) : new Response(typeof v === "string" ? v : JSON.stringify(v), { status: 200 });
    const liar = this.liars.get(url.origin);
    // A liar is asked first what it does with a transaction it is handed: one that is down or
    // refuses never passes it on.
    if (liar && method === "POST") {
      const said = liar(path, undefined, method);
      if (said === "down") throw new Error("connection refused");
      if (said !== undefined) return reply(said);
    }
    let honest;
    try { honest = this.#route(method, path, init.body); } catch (e) { return new Response(e.message, { status: 400 }); }
    if (!liar || method === "POST") return reply(honest);
    const said = liar(path, honest, method);
    if (said === "down") throw new Error("connection refused");
    return reply(said);
  }
}
