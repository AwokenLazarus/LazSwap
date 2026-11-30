// Reading a chain through block explorers that speak the mempool.space API, and not trusting
// any one of them: a fact counts when `quorum` explorers that answered agree on it.
// Used by the page and by the server.

export const EXPLORERS = {
  xbt: ["https://mempool.lazarus-xbt.xyz", "https://mempool.guide", "https://mempool.kilombino.com"],
  btc: ["https://mempool.space", "https://blockstream.info"],
};

export class Chain {
  // `bases` are explorer origins; `fetchFn` is fetch (injected for tests).
  constructor(bases, { quorum = Math.min(2, bases.length), fetchFn = (...args) => fetch(...args), timeoutMs = 15000 } = {}) {
    // (A browser's fetch must not be called as a method of another object, hence the wrapper.)
    Object.assign(this, { bases, quorum, fetchFn, timeoutMs });
  }

  async #get(base, path, as = "json") {
    const res = await this.fetchFn(`${base}/api${path}`, { signal: AbortSignal.timeout(this.timeoutMs) });
    if (res.status === 404) return null;
    if (!res.ok) throw new Error(`${base}${path}: ${res.status}`);
    return as === "json" ? res.json() : (await res.text()).trim();
  }

  // Asks every explorer; returns the answers of those that replied, as [base, value].
  async #all(path, as) {
    const settled = await Promise.allSettled(this.bases.map((b) => this.#get(b, path, as)));
    return settled.map((r, i) => [this.bases[i], r]).filter(([, r]) => r.status === "fulfilled").map(([b, r]) => [b, r.value]);
  }

  // The value `quorum` explorers agree on (compared through `key`), or throws.
  async #agreed(path, as, key = (v) => JSON.stringify(v)) {
    const answers = await this.#all(path, as);
    const counts = new Map();
    for (const [, v] of answers) {
      const k = key(v);
      counts.set(k, { n: (counts.get(k)?.n || 0) + 1, v });
    }
    const best = [...counts.values()].sort((a, b) => b.n - a.n)[0];
    if (!best || best.n < this.quorum) throw new Error(`explorers do not agree on ${path} (${answers.length} answered)`);
    return best.v;
  }

  // Height and time of the chain's latest block. The lowest height that a quorum has reached.
  async tip() {
    const heights = (await this.#all("/blocks/tip/height", "text")).map(([, h]) => Number(h)).filter(Number.isFinite).sort((a, b) => b - a);
    if (heights.length < this.quorum) throw new Error("explorers do not answer");
    const height = heights[this.quorum - 1];
    const hash = await this.#agreed(`/block-height/${height}`, "text");
    const block = await this.#agreed(`/block/${hash}`, "json", (b) => `${b?.id}/${b?.timestamp}/${b?.mediantime}`);
    return { height, hash, time: block.timestamp, mediantime: block.mediantime };
  }

  // A transaction's bytes and where it stands, or null if no quorum knows it. `confirmations`
  // is 0 for a transaction only seen in mempools.
  async tx(txid) {
    const hex = await this.#agreed(`/tx/${txid}/hex`, "text").catch(() => null);
    if (!hex) return null;
    const status = await this.#agreed(`/tx/${txid}/status`, "json", (s) => `${s?.confirmed}/${s?.block_hash}`).catch(() => ({ confirmed: false }));
    let confirmations = 0;
    if (status?.confirmed) confirmations = Math.max(0, (await this.tip()).height - status.block_height + 1);
    return { txid, hex, confirmations, blockHash: status?.block_hash || null };
  }

  // Coins at an address: [{txid, vout, value, confirmed}], as a quorum reports them.
  async utxos(address) {
    const list = await this.#agreed(`/address/${address}/utxo`, "json", (l) => JSON.stringify((l || []).map((u) => `${u.txid}:${u.vout}:${u.value}:${u.status.confirmed}`).sort()));
    return (list || []).map((u) => ({ txid: u.txid, vout: u.vout, value: u.value, confirmed: u.status.confirmed }));
  }

  // The transaction that spends output `vout` of `txid`, found through the output's address,
  // from any explorer that knows it (a spend is checked by its bytes, so one witness is enough).
  // Returns {txid, hex, confirmed} or null.
  async spender(txid, vout, address) {
    for (const [, txs] of await this.#all(`/address/${address}/txs`, "json")) {
      const hit = (txs || []).find((t) => t.vin.some((i) => i.txid === txid && i.vout === vout));
      if (!hit) continue;
      for (const [, hex] of await this.#all(`/tx/${hit.txid}/hex`, "text")) {
        if (hex) return { txid: hit.txid, hex, confirmed: !!hit.status?.confirmed };
      }
    }
    return null;
  }

  // Sends a transaction to every explorer. Returns how many took it (already-known counts).
  async broadcast(hex) {
    const settled = await Promise.allSettled(this.bases.map(async (b) => {
      const res = await this.fetchFn(`${b}/api/tx`, { method: "POST", body: hex, signal: AbortSignal.timeout(this.timeoutMs) });
      const text = await res.text();
      if (!res.ok && !/already|known|exists/i.test(text)) throw new Error(text.slice(0, 200));
      return true;
    }));
    const accepted = settled.filter((r) => r.status === "fulfilled").length;
    const errors = settled.filter((r) => r.status === "rejected").map((r) => String(r.reason?.message || r.reason));
    return { accepted, errors };
  }

  async feeRate() {
    // Sats per 1000 vbytes for the next block, the highest a quorum member reports.
    const rates = (await this.#all("/v1/fees/recommended", "json")).map(([, f]) => Number(f?.fastestFee)).filter((n) => n > 0);
    if (!rates.length) throw new Error("no fee estimate");
    return Math.max(...rates) * 1000;
  }
}
