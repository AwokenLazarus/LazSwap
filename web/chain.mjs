// Reading a chain through block explorers that speak the mempool.space API, and not trusting
// any one of them: a fact counts when `quorum` explorers agree on it. The one thing taken from
// a single explorer is a transaction's bytes where the bytes prove the point themselves (a
// spend of a given output), and then `verifySpend` checks them.
// Used by the page and by the server.

export const EXPLORERS = {
  xbt: ["https://mempool.lazarus-xbt.xyz", "https://mempool.guide", "https://mempool.kilombino.com"],
  btc: ["https://mempool.space", "https://blockstream.info", "https://mempool.emzy.de"],
};

export class NoQuorum extends Error {}

export class Chain {
  // `bases` are explorer origins. `verifySpend(hex, txid, vout)` returns the id of the
  // transaction `hex` if it spends that output, else null (the wasm module does this).
  // `fetchFn` is fetch (injected for tests).
  constructor(bases, { quorum = Math.min(2, bases.length), fetchFn = (...args) => fetch(...args), timeoutMs = 15000, verifySpend = null } = {}) {
    // (A browser's fetch must not be called as a method of another object, hence the wrapper.)
    Object.assign(this, { bases, quorum, fetchFn, timeoutMs, verifySpend });
  }

  async #get(base, path, as = "json") {
    const res = await this.fetchFn(`${base}/api${path}`, { signal: AbortSignal.timeout(this.timeoutMs) });
    if (res.status === 404) return null;
    if (!res.ok) throw new Error(`${base}${path}: ${res.status}`);
    return as === "json" ? res.json() : (await res.text()).trim();
  }

  // Asks every explorer; returns the answers of those that replied, as [base, value]. A 404 is
  // an answer (null).
  async #all(path, as) {
    const settled = await Promise.allSettled(this.bases.map((b) => this.#get(b, path, as)));
    return settled.map((r, i) => [this.bases[i], r]).filter(([, r]) => r.status === "fulfilled").map(([b, r]) => [b, r.value]);
  }

  // The value `quorum` explorers agree on (compared through `key`), or throws NoQuorum.
  async #agreed(path, as, key = (v) => JSON.stringify(v)) {
    const answers = await this.#all(path, as);
    const counts = new Map();
    for (const [, v] of answers) {
      const k = key(v);
      const c = counts.get(k);
      // The first answer with a key is the one kept: every part that matters is in the key.
      counts.set(k, c ? { n: c.n + 1, v: c.v } : { n: 1, v });
    }
    const best = [...counts.values()].sort((a, b) => b.n - a.n)[0];
    if (!best || best.n < this.quorum) throw new NoQuorum(`explorers do not agree on ${path} (${answers.length} answered)`);
    return best.v;
  }

  // Height and time of the chain's latest block: the highest block a quorum has reached.
  async tip() {
    const heights = (await this.#all("/blocks/tip/height", "text")).map(([, h]) => Number(h)).filter(Number.isSafeInteger).sort((a, b) => b - a);
    if (heights.length < this.quorum) throw new NoQuorum("explorers do not answer");
    const height = heights[this.quorum - 1];
    const hash = await this.#agreed(`/block-height/${height}`, "text");
    const block = await this.#agreed(`/block/${hash}`, "json", (b) => `${b?.id}/${b?.timestamp}/${b?.mediantime}`);
    if (!Number.isSafeInteger(block?.timestamp) || !Number.isSafeInteger(block?.mediantime)) throw new NoQuorum("explorers gave no block time");
    return { height, hash, time: block.timestamp, mediantime: block.mediantime };
  }

  // A transaction's bytes and where it stands. Returns null when a quorum says there is no
  // such transaction, and throws NoQuorum when the explorers cannot be made to agree: "not
  // there" and "could not find out" are different answers. `confirmations` is 0 for a
  // transaction not agreed to be in a block.
  async tx(txid) {
    const hex = await this.#agreed(`/tx/${txid}/hex`, "text");
    if (!hex) return null;
    let confirmations = 0, blockHash = null;
    const status = await this.#agreed(`/tx/${txid}/status`, "json", (s) => `${s?.confirmed}/${s?.block_hash}/${s?.block_height}`).catch(() => null);
    if (status?.confirmed === true && Number.isSafeInteger(status.block_height) && status.block_height >= 0) {
      confirmations = Math.max(0, (await this.tip()).height - status.block_height + 1);
      blockHash = status.block_hash;
    }
    return { txid, hex, confirmations, blockHash };
  }

  // Coins at an address: [{txid, vout, value, confirmed}], as a quorum reports them.
  async utxos(address) {
    const list = await this.#agreed(`/address/${address}/utxo`, "json", (l) => JSON.stringify((l || []).map((u) => `${u.txid}:${u.vout}:${u.value}:${u.status?.confirmed}`).sort()));
    return (list || []).map((u) => ({ txid: u.txid, vout: u.vout, value: u.value, confirmed: u.status?.confirmed === true }));
  }

  // The transaction that spends output `vout` of `txid`, or null when a quorum says the output
  // is unspent and no explorer can show a spend. What is returned is proven by its own bytes
  // (`verifySpend`); `confirmed` is true only when a quorum says the spend is in a block.
  // Throws NoQuorum when the explorers neither agree that it is unspent nor produce the spend.
  async spender(txid, vout, address = null) {
    if (!this.verifySpend) throw new Error("spender needs verifySpend");
    const answers = await this.#all(`/tx/${txid}/outspends`, "json");
    const entries = answers.map(([, list]) => (Array.isArray(list) ? list[vout] : null)).filter((e) => e && typeof e.spent === "boolean");
    const unspent = entries.filter((e) => !e.spent).length, confirmed = entries.filter((e) => e.spent && e.status?.confirmed === true).length;
    const candidates = new Set(entries.map((e) => e.txid).filter((t) => typeof t === "string" && /^[0-9a-f]{64}$/.test(t)));
    if (address) {
      // Also what any explorer lists for the output's address: catches a spend only some have seen.
      for (const [, txs] of await this.#all(`/address/${address}/txs`, "json")) {
        for (const t of Array.isArray(txs) ? txs : []) if (Array.isArray(t?.vin) && t.vin.some((i) => i?.txid === txid && i?.vout === vout) && /^[0-9a-f]{64}$/.test(t.txid)) candidates.add(t.txid);
      }
    }
    for (const candidate of candidates) {
      for (const [, hex] of await this.#all(`/tx/${candidate}/hex`, "text")) {
        const proven = hex && this.verifySpend(hex, txid, vout);
        if (proven) return { txid: proven, hex, confirmed: confirmed >= this.quorum };
      }
    }
    if (unspent >= this.quorum) return null;
    throw new NoQuorum(`explorers do not agree whether ${txid}:${vout} is spent`);
  }

  // Sends a transaction to every explorer. Returns how many took it (already-known counts).
  async broadcast(hex) {
    const settled = await Promise.allSettled(this.bases.map(async (b) => {
      const res = await this.fetchFn(`${b}/api/tx`, { method: "POST", body: hex, signal: AbortSignal.timeout(this.timeoutMs) });
      const text = await res.text();
      if (!res.ok && !/\balready\b/i.test(text)) throw new Error(text.slice(0, 200));
      return true;
    }));
    const accepted = settled.filter((r) => r.status === "fulfilled").length;
    const errors = settled.filter((r) => r.status === "rejected").map((r) => String(r.reason?.message || r.reason));
    return { accepted, errors };
  }

  // Sats per 1000 vbytes to be in one of the next blocks: the median of what a quorum reports,
  // so that one explorer cannot push it either way. Throws NoQuorum without enough answers.
  async feeRate() {
    const one = async (b) => {
      const v1 = await this.#get(b, "/v1/fees/recommended").catch(() => null);
      if (Number(v1?.fastestFee) > 0) return Number(v1.fastestFee);
      const est = await this.#get(b, "/fee-estimates");
      const n = Number(est?.["2"] ?? est?.["1"]);
      if (!(n > 0)) throw new Error("no estimate");
      return n;
    };
    const rates = (await Promise.allSettled(this.bases.map(one))).filter((r) => r.status === "fulfilled").map((r) => r.value).sort((a, b) => a - b);
    if (rates.length < this.quorum) throw new NoQuorum("no fee estimate");
    return Math.ceil(rates[Math.floor((rates.length - 1) / 2)] * 1000);
  }
}
