// Local-only abuse and correctness reproductions from the 2026-12-02 audit. No live service.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { loadSwap } from "../../web/lazswap.mjs";
import { MemoryStore } from "../src/store.mjs";
import { handle } from "../src/api.mjs";
import { watch } from "../src/watch.mjs";
import { Chain as Explorer } from "../../web/chain.mjs";
import { verifier } from "../../web/flow.mjs";

const swap = await loadSwap(readFileSync(new URL("../../web/lazswap.wasm", import.meta.url)));
const key = (n) => n.toString(16).padStart(2, "0").repeat(32);
const NOW = 1_800_000_000;
const addr = (n) => swap({ op: "key", key: key(n) });
const terms = { chain_a: "btc", chain_b: "xbt", amount_a: 30_000, amount_b: 9_000_000, fee_rate_a: 5000, fee_rate_b: 2000, service_fee: null };
const sha = async (text) => [...new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)))].map((b) => b.toString(16).padStart(2, "0")).join("");

class Chain {
  constructor() { this.txs = new Map(); this.coins = new Map(); this.time = NOW; }
  async tx(txid) { return this.txs.get(txid) || null; }
  async spentFor() { return false; }
  async utxos(address) { return this.coins.get(address) || []; }
  async tip() { return { height: 1000, time: this.time, mediantime: this.time - 3600 }; }
  async spends() { return { unspent: true, candidates: [] }; }
  async broadcast() { return { accepted: 1, errors: [] }; }
}

function world() {
  const env = { store: new MemoryStore(), swap, chains: { btc: new Chain(), xbt: new Chain() }, clock: NOW, mails: [], network: "main", open: true };
  env.now = () => env.clock;
  env.mail = async (to, subject, text) => { env.mails.push({ to, subject, text }); };
  return env;
}

async function listing(seed = 21) {
  const seller = swap({ op: "seller_new", terms, seed: key(seed), recv_a: addr(1).script, refund_b: addr(2).script });
  return { seller, body: { terms, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, proof_v: seller.proof_v, deposit_sats: seller.deposit_sats, auth_hash: await sha("s".repeat(40)), email: "seller@example.org" } };
}

async function create(env, body, ip) {
  return handle(env, "POST", "/api/listings", body, ip);
}

test("RECHECK H2: one live listing per deposit stops board flooding", async () => {
  const env = world();
  const { seller, body } = await listing();
  const honest = (await create(env, body, "honest")).id;
  env.chains.xbt.coins.set(seller.deposit_address, [{ txid: "dd".repeat(32), vout: 1, value: seller.deposit_sats, confirmed: true }]);
  await watch(env);
  const spam = await Promise.allSettled(Array.from({ length: 200 }, (_, n) => create(env, body, `spam-${n}`)));
  assert.ok(spam.every((r) => r.status === "rejected" && r.reason.status === 409));
  const board = await handle(env, "GET", "/api/listings", null, "reader");
  assert.deepEqual(board.listings.map((l) => l.id), [honest]);
});

test("RECHECK H1: fresh identities can keep renewing unpaid holds without a daily cutoff", async () => {
  const env = world();
  const { seller, body } = await listing();
  const { id } = await create(env, body, "seller");
  env.chains.xbt.coins.set(seller.deposit_address, [{ txid: "dd".repeat(32), vout: 1, value: seller.deposit_sats, confirmed: true }]);
  await watch(env);
  for (let n = 0; n < 36; n++) {
    const held = await handle(env, "POST", `/api/listings/${id}/reserve`, { auth_hash: await sha(`attacker-${n}`) }, "attacker");
    assert.equal(held.reserved_until - env.clock, 20 * 60);
    env.clock += 20 * 60 + 1;
  }
});

test("AUDIT: the minimum-lock notification states the actual seller deadline and refund", async () => {
  const env = world();
  const { seller, body } = await listing();
  const { id } = await create(env, body, "seller");
  env.chains.xbt.coins.set(seller.deposit_address, [{ txid: "dd".repeat(32), vout: 1, value: seller.deposit_sats, confirmed: true }]);
  await watch(env);
  const taker = swap({ op: "taker_new", terms, seed: key(22), listing: seller.listing, recv_b: addr(3).script, refund_a: addr(4).script, now: env.clock, lock_secs: 22 * 3600 });
  const lock = swap({ op: "pay", chain: "btc", key: key(5), utxos: [{ txid: "cc".repeat(32), vout: 0, value: 50_000 }], dest: taker.lock_a_script, amount: 30_000, fee_rate: 5000, change: addr(4).script });
  env.chains.btc.txs.set(lock.txid, { txid: lock.txid, hex: lock.hex, confirmations: 1 });
  const made = swap({ op: "taker_take", state: taker.state, lock_a_tx: lock.hex });
  await handle(env, "POST", `/api/listings/${id}/take`, { take: made.take, refund_a_tx: made.refund_a_tx.hex, auth_hash: await sha("t".repeat(40)) }, "buyer");
  assert.match(env.mails[0].text, /within the next 2 hours/i);
  assert.match(env.mails[0].text, /after 22 hours/i);
});

test("RECHECK M1: concurrent distinct deposits cannot bypass the 200-unfunded-listing cap", async () => {
  const env = world();
  const bodies = await Promise.all(Array.from({ length: 250 }, (_, n) => listing(n + 1).then((x) => x.body)));
  const results = await Promise.allSettled(bodies.map((body, n) => create(env, body, `ip-${n}`)));
  const accepted = results.filter((r) => r.status === "fulfilled").length;
  assert.ok(accepted <= 200, `${accepted} listings were accepted`);
});

class CountingStore extends MemoryStore {
  constructor(counter) { super(); this.counter = counter; }
  async get(...args) { this.counter.d1++; return super.get(...args); }
  async put(...args) { this.counter.d1++; return super.put(...args); }
  async list(...args) { this.counter.d1++; return super.list(...args); }
  async oldest(...args) { this.counter.d1++; return super.oldest(...args); }
  async delete(...args) { this.counter.d1++; return super.delete(...args); }
  async prune(...args) { this.counter.d1++; return super.prune(...args); }
  async bump(...args) { this.counter.d1++; return super.bump(...args); }
}

test("RECHECK C1: measure ordinary and maximum-active watchtower runs", async () => {
  const { seller, body } = await listing();
  const txs = new Map(), spendsByLock = new Map(), unconfirmed = new Set(), block = "11".repeat(32), counter = { fetch: 0, d1: 0 };
  const fetchFn = async (url, init = {}) => {
    counter.fetch++;
    const path = new URL(url).pathname.replace(/^\/api/, "");
    if (init.method === "POST") return new Response("txid");
    if (path === "/blocks/tip/height") return new Response("1000");
    if (path === `/block-height/1000`) return new Response(block);
    if (path === `/block/${block}`) return new Response(JSON.stringify({ id: block, timestamp: NOW, mediantime: NOW - 3600 }));
    if (path === `/address/${seller.deposit_address}/utxo`) return new Response(JSON.stringify([{ txid: "dd".repeat(32), vout: 1, value: seller.deposit_sats, status: { confirmed: true } }]));
    if (path.endsWith("/txs")) return new Response("[]");
    if (path.endsWith("/outspends")) {
      const txid = path.split("/")[2], candidate = spendsByLock.get(txid);
      return new Response(JSON.stringify([candidate ? { spent: true, txid: candidate } : { spent: false }]));
    }
    let m = path.match(/^\/tx\/([0-9a-f]{64})\/hex$/);
    if (m && txs.has(m[1])) return new Response(txs.get(m[1]));
    m = path.match(/^\/tx\/([0-9a-f]{64})\/status$/);
    if (m && txs.has(m[1])) {
      const confirmed = !unconfirmed.has(m[1]);
      return new Response(JSON.stringify({ confirmed, ...(confirmed ? { block_height: 999, block_hash: block } : {}) }));
    }
    return new Response("not found", { status: 404 });
  };
  const bases = ["https://a.example", "https://b.example", "https://c.example"];
  const verifySpend = verifier(swap);
  // The XBT chain has never seen the buyer's Bitcoin payment (it is not replayed there).
  const btcOnly = new Set();
  const elsewhere = (url, init) => ([...btcOnly].some((t) => String(url).includes(`/tx/${t}/`)) ? Promise.resolve(new Response("not found", { status: 404 })) : fetchFn(url, init));
  const chains = Object.fromEntries(["btc", "xbt"].map((coin) => [coin, new Explorer(bases, { fetchFn: coin === "btc" ? fetchFn : elsewhere, verifySpend, tipTtlMs: 20_000 })]));
  const env = { store: new CountingStore(counter), swap, chains, clock: NOW, network: "main", open: true, mail: async () => {} };
  env.now = () => env.clock;

  const { id } = await create(env, body, "seller");
  await watch(env);
  const taker = swap({ op: "taker_new", terms, seed: key(22), listing: seller.listing, recv_b: addr(3).script, refund_a: addr(4).script, now: env.clock });
  const lock = swap({ op: "pay", chain: "btc", key: key(5), utxos: [{ txid: "cc".repeat(32), vout: 0, value: 50_000 }], dest: taker.lock_a_script, amount: 30_000, fee_rate: 5000, change: addr(4).script });
  txs.set(lock.txid, lock.hex);
  btcOnly.add(lock.txid);
  const made = swap({ op: "taker_take", state: taker.state, lock_a_tx: lock.hex });
  await handle(env, "POST", `/api/listings/${id}/take`, { take: made.take, refund_a_tx: made.refund_a_tx.hex, auth_hash: await sha("t".repeat(40)) }, "buyer");
  const visit = swap({ op: "seller_lock", state: seller.state, take: made.take, utxos: [{ txid: "dd".repeat(32), vout: 1, value: seller.deposit_sats }], now: env.clock });
  txs.set(visit.lock_b_tx.txid, visit.lock_b_tx.hex);
  await handle(env, "POST", `/api/listings/${id}/locked`, { locked: visit.locked, finisher: visit.finisher, refund_b_tx: visit.refund_b_tx.hex }, "seller", "s".repeat(40));

  for (const chain of Object.values(chains)) chain.tipCache = null;
  counter.fetch = counter.d1 = 0;
  const report = await watch(env);
  await env.store.put("meta", "watch", "last", { updated: env.now(), report });
  assert.deepEqual(report.errors, []);
  console.log(`RECHECK C1 ordinary: ${counter.fetch} explorer fetches + ${counter.d1} D1 calls = ${counter.fetch + counter.d1} subrequests`);
  assert.ok(counter.fetch + counter.d1 <= 1000);

  const claim = swap({ op: "taker_claim", state: taker.state, locked: visit.locked, now: env.clock });
  txs.set(claim.claim_b_tx.txid, claim.claim_b_tx.hex);
  unconfirmed.add(claim.claim_b_tx.txid);
  spendsByLock.set(visit.lock_b_tx.txid, claim.claim_b_tx.txid);
  const original = await env.store.get("listing", id);
  const refund = await env.store.get("refund", `${id}-${lock.txid.slice(0, 24)}`);
  for (let n = 1; n < 25; n++) {
    const clone = n.toString(16).padStart(18, "0");
    await env.store.put("listing", clone, "locked", { ...original, id: clone });
    await env.store.put("refund", `extra-${n}`, "pending", { ...refund, id: `extra-${n}` });
  }
  for (let round = 1; round <= 3; round++) {
    env.clock += 60;
    for (const chain of Object.values(chains)) chain.tipCache = null;
    counter.fetch = counter.d1 = 0;
    const busy = await watch(env);
    await env.store.put("meta", "watch", "last", { updated: env.now(), report: busy });
    assert.deepEqual(busy.errors, []);
    console.log(`RECHECK C1 round ${round}: ${busy.locked} claimed swaps + ${busy.locked} refund records; ${counter.fetch} explorer fetches + ${counter.d1} D1 calls = ${counter.fetch + counter.d1} subrequests`);
    assert.ok(counter.fetch + counter.d1 <= 1000, "the maximum active set exceeds the configured 1000-subrequest budget");
  }
  const watched = await env.store.list("listing", ["locked"], 25);
  assert.equal(watched.filter((l) => l.swap.payout_first_sent).length, 25);
});

test("RECHECK H6: concurrent takes cannot exceed the 25-active-swap cap", async () => {
  const env = world();
  const made = await Promise.all(Array.from({ length: 26 }, (_, n) => listing(n + 1)));
  for (const { seller } of made) {
    env.chains.xbt.coins.set(seller.deposit_address, [{ txid: "dd".repeat(32), vout: 1, value: seller.deposit_sats, confirmed: true }]);
  }
  const ids = [];
  for (const { body } of made) ids.push((await create(env, body, `seller-${ids.length}`)).id);
  for (let n = 0; n < 3; n++) { env.clock += 60; await watch(env); }

  const requests = await Promise.all(made.map(async ({ seller }, n) => {
    const taker = swap({ op: "taker_new", terms, seed: key(n + 101), listing: seller.listing, recv_b: addr(3).script, refund_a: addr(4).script, now: env.clock });
    const lock = swap({ op: "pay", chain: "btc", key: key(5), utxos: [{ txid: "cc".repeat(32), vout: 0, value: 50_000 }], dest: taker.lock_a_script, amount: 30_000, fee_rate: 5000, change: addr(4).script });
    env.chains.btc.txs.set(lock.txid, { txid: lock.txid, hex: lock.hex, confirmations: 1 });
    const take = swap({ op: "taker_take", state: taker.state, lock_a_tx: lock.hex });
    return { take: take.take, refund_a_tx: take.refund_a_tx.hex, auth_hash: await sha(`taker-${n}`) };
  }));
  const results = await Promise.allSettled(requests.map((request, n) => handle(env, "POST", `/api/listings/${ids[n]}/take`, request, `ip-${n}`)));
  const accepted = results.filter((r) => r.status === "fulfilled").length;
  assert.ok(accepted <= 25, `${accepted} concurrent takes were accepted`);
});
