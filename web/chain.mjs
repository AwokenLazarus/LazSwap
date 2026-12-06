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

// How many spends of one output one explorer's address history may put forward.
export const HISTORY_PER_EXPLORER = 6;
// How long the watchtower takes a chain's tip as current within one run.
export const TIP_TTL_MS = 20_000;

export class Chain {
  // `bases` are explorer origins. `verifySpend(hex, txid, vout)` returns the id of the
  // transaction `hex` if it spends that output, else null (the wasm module does this).
  // `fetchFn` is fetch (injected for tests).
  // `tipTtlMs` keeps a tip that long (0: ask every time); the server's watchtower sets it to
  // save calls within one run.
  constructor(bases, { quorum = Math.min(2, bases.length), fetchFn = (...args) => fetch(...args), timeoutMs = 15000, verifySpend = null, tipTtlMs = 0 } = {}) {
    // (A browser's fetch must not be called as a method of another object, hence the wrapper.)
    Object.assign(this, { bases, quorum, fetchFn, timeoutMs, verifySpend, tipTtlMs });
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
    // Asked many times in one look at a swap; the answer is kept for TIP_TTL_MS.
    if (this.tipTtlMs && this.tipCache && Date.now() - this.tipCache.at < this.tipTtlMs) return this.tipCache.tip;
    const tip = await this.#tip();
    this.tipCache = { at: Date.now(), tip };
    return tip;
  }

  async #tip() {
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

  // Whether output `vout` of `txid` has been spent on this chain by a transaction buried
  // `depth` blocks deep. Any explorer may name the spender; the spender itself is then read by
  // quorum, must have the depth, and its bytes must spend that output. False when no such spender
  // is found (unspent, spent only in a mempool, or not known), which callers treat as "may still
  // be spent later". Throws when the chain cannot be read.
  async spentFor(txid, vout, depth = 6) {
    const answers = await this.#all(`/tx/${txid}/outspends`, "json");
    if (answers.length < this.quorum) throw new NoQuorum(`explorers do not answer for /tx/${txid}/outspends (${answers.length} answered)`);
    const named = new Set();
    for (const [, list] of answers) {
      const e = Array.isArray(list) ? list[vout] : null;
      if (e?.spent === true && typeof e.txid === "string" && /^[0-9a-f]{64}$/.test(e.txid)) named.add(e.txid);
    }
    for (const id of named) {
      const s = await this.tx(id);
      if (s && s.confirmations >= depth && inputsOf(s.hex).some(([t, v]) => t === txid && v === vout)) return true;
    }
    return false;
  }

  // Whether ANY explorer shows this transaction, in a block or in its mempool. Not agreement: one
  // answer is enough, and one explorer can say yes to anything. For the one question where a
  // single sighting matters: has a transaction that carries a secret reached anyone at all.
  async anySees(txid) {
    const answers = await this.#all(`/tx/${txid}/hex`, "text");
    return answers.some(([, v]) => typeof v === "string" && v.length > 0);
  }

  // Coins at an address: [{txid, vout, value, confirmed}], as a quorum reports them.
  async utxos(address) {
    // Agreement is on the confirmed coins only (deep review, 2026-12-05): unconfirmed ones differ
    // between explorers by nature, and anyone could send each explorer a different unconfirmed
    // payment to an address to keep its coins from being read at all. The unconfirmed coins
    // returned are every one any explorer reports (review 55): what reads them is on the careful
    // side (a coin still at the deposit is left alone on the other chain; a top-up on its way
    // delays a resize), so one explorer leaving a coin out must not hide it.
    const path = `/address/${address}/utxo`;
    const answers = await this.#all(path, "json");
    const id = (u) => `${u.txid}:${u.vout}`;
    const sure = (l) => (Array.isArray(l) ? l : []).filter((u) => u?.status?.confirmed === true);
    const counts = new Map();
    for (const [, l] of answers) {
      const k = JSON.stringify(sure(l).map((u) => `${id(u)}:${u.value}`).sort());
      const c = counts.get(k);
      counts.set(k, c ? { n: c.n + 1, v: c.v } : { n: 1, v: sure(l) });
    }
    const best = [...counts.values()].sort((x, y) => y.n - x.n)[0];
    if (!best || best.n < this.quorum) throw new NoQuorum(`explorers do not agree on ${path} (${answers.length} answered)`);
    const out = best.v.map((u) => ({ txid: u.txid, vout: u.vout, value: u.value, confirmed: true }));
    const seen = new Set(out.map(id));
    for (const [, l] of answers) {
      for (const u of Array.isArray(l) ? l : []) {
        if (u?.status?.confirmed === true || typeof u?.txid !== "string" || !Number.isSafeInteger(u.vout) || !Number.isSafeInteger(u.value) || seen.has(id(u))) continue;
        seen.add(id(u));
        out.push({ txid: u.txid, vout: u.vout, value: u.value, confirmed: false });
      }
    }
    return out;
  }

  // What the explorers show about output `vout` of `txid` being spent:
  //   unspent     true when a quorum says it is unspent, false when a quorum says it is spent,
  //               null when they do not agree;
  //   candidates  every transaction any explorer offers as the spend, whose bytes at least name
  //               the output: [{txid, hex}]. These are NOT yet proven: bytes that name an
  //               outpoint can be made up. The caller judges each by its signatures
  //               (`lockSpends` below) and ignores the rest.
  async spends(txid, vout, address = null) {
    if (!this.verifySpend) throw new Error("spends needs verifySpend");
    const answers = await this.#all(`/tx/${txid}/outspends`, "json");
    // Which explorers named each candidate. What explorers say spent the output comes first, and
    // every one is judged: each explorer names at most one. Address history comes after, at most
    // HISTORY_PER_EXPLORER from each explorer, so that one explorer filling its history with
    // made-up spends cannot push out what the others name (audit 2026-12-02, C2).
    const named = new Map();
    const add = (id, base) => { if (typeof id === "string" && /^[0-9a-f]{64}$/.test(id)) { if (!named.has(id)) named.set(id, new Set()); named.get(id).add(base); } };
    const entries = [];
    for (const [base, list] of answers) {
      const e = Array.isArray(list) ? list[vout] : null;
      if (e && typeof e.spent === "boolean") { entries.push(e); add(e.txid, base); }
    }
    const no = entries.filter((e) => !e.spent).length, yes = entries.length - no;
    if (address) {
      for (const [base, txs] of await this.#all(`/address/${address}/txs`, "json")) {
        let n = 0;
        for (const t of Array.isArray(txs) ? txs : []) {
          if (n >= HISTORY_PER_EXPLORER) break;
          if (Array.isArray(t?.vin) && t.vin.some((i) => i?.txid === txid && i?.vout === vout) && typeof t.txid === "string" && /^[0-9a-f]{64}$/.test(t.txid)) { add(t.txid, base); n += 1; }
        }
      }
    }
    // A candidate's bytes prove themselves (they must spend the output; the caller then judges
    // their signatures), so one copy is enough: asked first of an explorer that named it.
    const candidates = new Map();
    for (const [id, by] of named) {
      for (const base of [...by, ...this.bases.filter((b) => !by.has(b))]) {
        const hex = await this.#get(base, `/tx/${id}/hex`, "text").catch(() => null);
        const real = typeof hex === "string" && hex.length < 20000 && this.verifySpend(hex, txid, vout);
        if (real) { if (!candidates.has(real)) candidates.set(real, { txid: real, hex }); break; }
      }
    }
    return { unspent: no >= this.quorum ? true : yes >= this.quorum ? false : null, candidates: [...candidates.values()] };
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

// How a lock has been spent, if it has, judged by signatures. `lock` is
// { chain, txid, vout, address, hex, script, kt, ks, owner }: the lock's transaction and output,
// its witness script and the keys in it. Returns
//   { unspent, claim, refund }  where claim / refund are { txid, hex, confirmations } or null.
// A candidate that is neither a real claim nor a real refund is ignored: nothing an explorer
// makes up can stand in for a spend, or hide one that another explorer shows. `confirmations`
// is what a quorum says of that very transaction.
export async function lockSpends(chain, swap, lock) {
  const seen = await chain.spends(lock.txid, lock.vout, lock.address);
  const out = { unspent: seen.unspent, claim: null, refund: null };
  for (const c of seen.candidates) {
    let kind;
    try { kind = swap({ op: "spend_kind", chain: lock.chain, lock_tx: lock.hex, script: lock.script, kt: lock.kt, ks: lock.ks, owner: lock.owner, seen: c.hex }).kind; } catch { continue; }
    const confirmations = (await chain.tx(c.txid).catch(() => null))?.confirmations ?? 0;
    if (!out[kind] || out[kind].confirmations < confirmations) out[kind] = { txid: c.txid, hex: c.hex, confirmations };
  }
  return out;
}

// The seller's payout exists at several fees (the agreed one, then higher). A payout that has
// waited this long unconfirmed is replaced by the next one up, and with less than
// BUMP_ALL_BEFORE left before the buyer's refund time the highest goes out at once.
export const BUMP_AFTER = 2 * 3600;
export const BUMP_ALL_BEFORE = 6 * 3600;

// The buyer's claim has a ladder of its own, on a shorter clock: its window is three hours.
export const CLAIM_BUMP_AFTER = 30 * 60;
export const CLAIM_BUMP_ALL_BEFORE = 2 * 3600;

export function ladderStep(steps, waited, left, after = BUMP_AFTER, allBefore = BUMP_ALL_BEFORE) {
  if (left < allBefore) return steps - 1;
  return Math.max(0, Math.min(steps - 1, Math.floor(waited / after)));
}

// Sees to a transaction that exists at several fees: the seller's payout (`ladder` is what
// the swap code's "finish" returns as claim_a_txs) or the buyer's claim (claim_b_txs, with
// `after` and `allBefore` set to the claim's shorter clock). If one of them is confirmed,
// reports it and sends nothing. Otherwise sends the step that is due and reports that one.
export async function payOut(chain, ladder, { firstSent, now, refundTime, after = BUMP_AFTER, allBefore = BUMP_ALL_BEFORE }) {
  const seen = await Promise.all(ladder.map((t) => chain.tx(t.txid).catch(() => null)));
  let best = -1;
  seen.forEach((t, n) => { if (t?.confirmations > 0 && (best < 0 || t.confirmations > seen[best].confirmations)) best = n; });
  if (best >= 0) return { txid: ladder[best].txid, confirmations: seen[best].confirmations, step: best, sent: null };
  // The step that is due by the clock. If no explorer will take it (a full mempool takes
  // nothing under its floor, as real nodes showed), the next step up is tried at once.
  let step = ladderStep(ladder.length, now - firstSent, refundTime - now, after, allBefore);
  let sent = await chain.broadcast(ladder[step].hex);
  while (!sent.accepted && step + 1 < ladder.length) {
    step += 1;
    sent = await chain.broadcast(ladder[step].hex);
  }
  return { txid: ladder[step].txid, confirmations: 0, step, sent };
}

// Whether a payment made on one chain can be copied onto the other (`there`): the two chains
// share their history up to the split, so a payment that spends only coins from before it is
// valid on both. It can be copied if it is already there, or if every coin it spends exists
// there and is not spent there for good. A coin the other chain never had, or one already spent
// there in a buried block (its owner moved it, as people do to split their coins), makes the
// copy impossible for ever (2026-12-06: the check asked only whether the spent coins' parent
// transactions existed on the other chain, which is true of every coin from before the split,
// moved or not; a buyer who had split their coins weeks earlier was refused). Throws when the
// other chain cannot be read: that is not an answer.
export async function replayable(there, txid, hex) {
  if (await there.tx(txid)) return true;
  for (const [t, v] of inputsOf(hex)) {
    if (!(await there.tx(t))) return false;
    if (await there.spentFor(t, v)) return false;
  }
  return true;
}

// ---- Raw transactions (shared by the page and the server)

// What a raw transaction pays, in sats, summed over its outputs.
export function paidBy(hex) {
  let i = 8;
  if (hex.slice(i, i + 4) === "0001") i += 4;
  const varint = () => {
    const b = parseInt(hex.slice(i, i + 2), 16); i += 2;
    if (b < 0xfd) return b;
    const n = { 0xfd: 2, 0xfe: 4, 0xff: 8 }[b];
    let v = 0;
    for (let k = n - 1; k >= 0; k--) v = v * 256 + parseInt(hex.slice(i + 2 * k, i + 2 * k + 2), 16);
    i += 2 * n;
    return v;
  };
  // (The length is read first: `i += 2 * varint()` would add to the `i` from before the read.)
  for (let k = 0, n = varint(); k < n; k++) { i += 72; const len = varint(); i += 2 * len + 8; }
  let sum = 0;
  for (let k = 0, n = varint(); k < n; k++) {
    let v = 0;
    for (let j = 7; j >= 0; j--) v = v * 256 + parseInt(hex.slice(i + 2 * j, i + 2 * j + 2), 16);
    sum += v;
    i += 16;
    const len = varint();
    i += 2 * len;
  }
  return sum;
}

// The outpoints a raw transaction spends, as [txid, vout] (txid in the usual display order).
export function inputsOf(hex) {
  let i = 8; // version
  const byte = () => parseInt(hex.slice(i, i + 2), 16);
  if (hex.slice(i, i + 4) === "0001") i += 4; // segwit marker and flag
  const varint = () => {
    const b = byte(); i += 2;
    if (b < 0xfd) return b;
    const n = { 0xfd: 2, 0xfe: 4, 0xff: 8 }[b];
    let v = 0;
    for (let k = n - 1; k >= 0; k--) v = v * 256 + parseInt(hex.slice(i + 2 * k, i + 2 * k + 2), 16);
    i += 2 * n;
    return v;
  };
  const count = varint(), out = [];
  for (let k = 0; k < count; k++) {
    const txid = hex.slice(i, i + 64).match(/../g).reverse().join("");
    const vout = parseInt(hex.slice(i + 64, i + 72).match(/../g).reverse().join(""), 16);
    i += 72;
    const len = varint(); // read first: `i += 2 * varint()` would use `i` from before the read
    i += 2 * len + 8; // script, sequence
    out.push([txid, vout]);
  }
  return out;
}

// ---- a listing's deposit (2026-12-05)
//
// `deposit_sats` (the swap engine's `deposit_for`) pays the seller's lock from ONE coin. Each
// further coin the lock spends adds an input of 68 virtual bytes (41 bytes and a 108-weight
// witness) at the listing's `fee_rate_b`. A deposit topped up in a second payment (a wallet that
// took its fee out of the first) needs that much more, or the lock comes up short and fails.
export const INPUT_VB = 68;
export const DEPOSIT_MAX_INPUTS = 20;
const inputFee = (feeRate) => Math.ceil((INPUT_VB * feeRate) / 1000);

/** What the deposit must hold when the lock spends `n` coins. */
export function depositNeed(depositSats, feeRate, n) {
  return depositSats + Math.max(0, n - 1) * inputFee(feeRate);
}

/** The coins the seller's lock spends: every confirmed coin worth more than its own input fee
 *  (and at least 1,000 sats), the largest DEPOSIT_MAX_INPUTS of them, as the lock has always spent
 *  every coin (nothing left for a second lock). Each is worth more than its fee, so one more never
 *  hurts. `ok`: they cover `depositNeed`; if not, `missing` is what one more coin must bring. */
export function depositCoins(coins, depositSats, feeRate) {
  const floor = Math.max(1000, inputFee(feeRate) + 1);
  const out = coins.filter((u) => u.confirmed && u.value >= floor)
    .sort((x, y) => y.value - x.value || (x.txid < y.txid ? -1 : x.txid > y.txid ? 1 : x.vout - y.vout))
    .slice(0, DEPOSIT_MAX_INPUTS)
    .map((u) => ({ txid: u.txid, vout: u.vout, value: u.value }));
  const sum = out.reduce((s, u) => s + u.value, 0);
  const ok = out.length > 0 && sum >= depositNeed(depositSats, feeRate, out.length);
  if (ok) return { ok, coins: out, sum, missing: 0 };
  // The top-up is a coin of its own: it must clear the same floor, or it would be left out.
  if (out.length < DEPOSIT_MAX_INPUTS) return { ok, coins: out, sum, missing: Math.max(floor, depositNeed(depositSats, feeRate, out.length + 1) - sum) };
  // At the most coins a lock spends, a new coin can only take the smallest one's place, and only
  // if it is larger (review 44, Kimi: a 21st input can never be built).
  const smallest = out[out.length - 1].value;
  return { ok, coins: out, sum, missing: Math.max(floor, smallest + 1, depositNeed(depositSats, feeRate, out.length) - (sum - smallest)) };
}
