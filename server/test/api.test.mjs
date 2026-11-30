// The server and its watchtower against the real swap code (web/lazswap.wasm) and chains
// that exist only in memory.   node --test server/test/
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { loadSwap } from "../../web/lazswap.mjs";
import { MemoryStore } from "../src/store.mjs";
import { handle, HttpError } from "../src/api.mjs";
import { watch } from "../src/watch.mjs";

const swap = await loadSwap(readFileSync(new URL("../../web/lazswap.wasm", import.meta.url)));
const key = (n) => n.toString(16).padStart(2, "0").repeat(32);
const NOW = 1_800_000_000;

// A chain as the readers of web/chain.mjs present it.
class FakeChain {
  constructor() { this.txs = new Map(); this.time = NOW; this.sent = []; this.coins = new Map(); }
  add(hex, { confirmations = 1 } = {}) {
    const txid = swap({ op: "txid", tx: hex }).txid;
    this.txs.set(txid, { txid, hex, confirmations });
    return txid;
  }
  async tip() { return { height: 1000, hash: "00", time: this.time, mediantime: this.time - 3600 }; }
  async tx(txid) { return this.txs.get(txid) || null; }
  async utxos(address) { return this.coins.get(address) || []; }
  async spender(txid, vout) {
    for (const t of this.txs.values()) {
      if (swap({ op: "spends", tx: t.hex, txid, vout }).spends) return { txid: t.txid, hex: t.hex, confirmed: t.confirmations > 0 };
    }
    return null;
  }
  async broadcast(hex) { this.sent.push(hex); this.add(hex, { confirmations: 0 }); return { accepted: 2, errors: [] }; }
}

function world() {
  const env = { store: new MemoryStore(), swap, chains: { btc: new FakeChain(), xbt: new FakeChain() }, clock: NOW, mails: [], network: "main" };
  env.now = () => env.clock;
  env.mail = async (to, subject, text) => { env.mails.push({ to, subject, text }); };
  return env;
}

const addr = (n) => swap({ op: "key", key: key(n) });
const terms = { chain_a: "btc", chain_b: "xbt", amount_a: 30_000, amount_b: 9_000_000, fee_rate_a: 5000, fee_rate_b: 2000, service_fee: null };
const sha = async (t) => [...new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(t)))].map((b) => b.toString(16).padStart(2, "0")).join("");
const SELLER_TOKEN = "s".repeat(40), TAKER_TOKEN = "t".repeat(40);

// A seller's page lists; returns what the page keeps.
async function list(env, email = "seller@example.org") {
  const seller = swap({ op: "seller_new", terms, seed: key(21), recv_a: addr(1).script, refund_b: addr(2).script });
  const { id } = await handle(env, "POST", "/api/listings", { terms, listing: seller.listing, deposit_script: seller.deposit_script, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN), email });
  return { id, seller };
}

// A taker's page pays lock A (the payment appears on chain A) and takes the listing.
async function takeIt(env, id, listing) {
  const taker = swap({ op: "taker_new", terms, seed: key(22), listing, recv_b: addr(3).script, refund_a: addr(4).script, now: env.clock });
  const lockA = swap({ op: "pay", chain: "btc", key: key(5), utxos: [{ txid: "cc".repeat(32), vout: 0, value: 50_000 }], dest: taker.lock_a_script, amount: 30_000, fee_rate: 5000, change: addr(4).script });
  const body = { take: swap({ op: "taker_take", state: taker.state, lock_a_tx: lockA.hex }), auth_hash: await sha(TAKER_TOKEN), lock_a_txid: lockA.txid, lock_a_script: taker.lock_a_script };
  const request = { take: body.take.take, refund_a_tx: body.take.refund_a_tx.hex, auth_hash: body.auth_hash, lock_a_txid: lockA.txid, lock_a_script: taker.lock_a_script };
  return { taker, lockA, request };
}

test("a swap runs through the server, and the watchtower pays the seller", async () => {
  const env = world();
  const { id, seller } = await list(env);
  let board = await handle(env, "GET", "/api/listings");
  assert.equal(board.listings.length, 1);
  assert.equal(board.listings[0].funded, false);
  assert.equal(JSON.stringify(board).includes("auth"), false, "no token hash on the board");
  assert.equal(JSON.stringify(board).includes("example.org"), false, "no email on the board");

  // The seller funds the deposit address; the watchtower marks the listing funded.
  env.chains.xbt.coins.set(seller.deposit_address, [{ txid: "dd".repeat(32), vout: 1, value: seller.deposit_sats, confirmed: true }]);
  await watch(env);
  board = await handle(env, "GET", "/api/listings");
  assert.equal(board.listings[0].funded, true);

  // A take whose payment is not on chain is not accepted.
  const { taker, lockA, request } = await takeIt(env, id, board.listings[0].listing);
  await assert.rejects(handle(env, "POST", `/api/listings/${id}/take`, request), /not on chain/);
  env.chains.btc.add(lockA.hex);
  await handle(env, "POST", `/api/listings/${id}/take`, request);
  assert.equal(env.mails.length, 1);
  assert.equal(env.mails[0].to, "seller@example.org");
  assert.match(env.mails[0].text, /never asks for keys/);
  assert.equal((await handle(env, "GET", "/api/listings")).listings.length, 0, "a taken listing leaves the board");
  await assert.rejects(handle(env, "POST", `/api/listings/${id}/take`, request), /taken/);

  // Only the two parties read the swap.
  await assert.rejects(handle(env, "GET", `/api/listings/${id}/swap`, null, "x", { token: "w".repeat(40) }), /not your swap/);
  const forSeller = await handle(env, "GET", `/api/listings/${id}/swap`, null, "x", { token: SELLER_TOKEN });
  assert.equal(forSeller.you, "seller");

  // The seller's visit, from what the server relayed.
  env.clock += 600;
  const visit = swap({ op: "seller_lock", state: seller.state, take: forSeller.take, utxos: [{ txid: "dd".repeat(32), vout: 1, value: seller.deposit_sats }], now: env.clock });
  const lockBScript = swap({ op: "find_output_script", tx: visit.lock_b_tx.hex, value: terms.amount_b }).script;
  env.chains.xbt.add(visit.lock_b_tx.hex);
  const lockedBody = { token: SELLER_TOKEN, locked: visit.locked, finisher: visit.finisher, refund_b_tx: visit.refund_b_tx.hex, lock_b_txid: visit.lock_b_tx.txid, lock_b_script: lockBScript, lock_b_tx: visit.lock_b_tx.hex };
  await assert.rejects(handle(env, "POST", `/api/listings/${id}/locked`, { ...lockedBody, token: TAKER_TOKEN }), /not your listing/);
  await handle(env, "POST", `/api/listings/${id}/locked`, lockedBody);
  assert.equal(await env.store.get("email", id), null, "the email is dropped once it has served");

  // Nothing to do yet: the taker has not collected, and the refund is not due.
  await watch(env);
  assert.equal(env.chains.btc.sent.length + env.chains.xbt.sent.length, 0);

  // The taker collects. The watchtower sees it in the mempool and pays the seller.
  const forTaker = await handle(env, "GET", `/api/listings/${id}/swap`, null, "x", { token: TAKER_TOKEN });
  const claim = swap({ op: "taker_claim", state: taker.state, locked: forTaker.locked, now: env.clock });
  env.chains.xbt.add(claim.claim_b_tx.hex, { confirmations: 0 });
  const report = await watch(env);
  assert.deepEqual(report.errors, []);
  assert.equal(env.chains.btc.sent.length, 1, "the payout to the seller was published");
  const paid = swap({ op: "find_output", tx: env.chains.btc.sent[0], script: addr(1).script });
  assert.ok(paid.value > 28_000 && paid.value < 30_000, `the seller is paid in full less the mining fee: ${paid.value}`);
  // Once it confirms the swap is done, and it is not published again.
  env.chains.btc.txs.get(paid.txid).confirmations = 1;
  await watch(env);
  await watch(env);
  assert.equal(env.chains.btc.sent.length, 1);
  assert.equal((await env.store.get("listing", id)).status, "done");
});

test("the watchtower refunds both sides when a swap stalls", async () => {
  // The seller never answers: the taker's refund goes out after its time.
  let env = world();
  let { id } = await list(env);
  let { lockA, request } = await takeIt(env, id, (await handle(env, "GET", "/api/listings")).listings[0].listing);
  env.chains.btc.add(lockA.hex);
  await handle(env, "POST", `/api/listings/${id}/take`, request);
  await watch(env);
  assert.equal(env.chains.btc.sent.length, 0, "not before its time");
  env.chains.btc.time = request.take.refund_a_time + 3600 + 1;
  await watch(env);
  assert.deepEqual(env.chains.btc.sent, [request.refund_a_tx]);
  env.chains.btc.txs.get(swap({ op: "txid", tx: request.refund_a_tx }).txid).confirmations = 1;
  await watch(env);
  assert.equal((await env.store.get("listing", id)).status, "expired");

  // The seller locks and the taker never collects: the seller's refund goes out after its time.
  env = world();
  const listed = await list(env);
  id = listed.id;
  ({ lockA, request } = await takeIt(env, id, listed.seller.listing));
  env.chains.btc.add(lockA.hex);
  await handle(env, "POST", `/api/listings/${id}/take`, request);
  const visit = swap({ op: "seller_lock", state: listed.seller.state, take: request.take, utxos: [{ txid: "dd".repeat(32), vout: 1, value: listed.seller.deposit_sats }], now: env.clock });
  env.chains.xbt.add(visit.lock_b_tx.hex);
  await handle(env, "POST", `/api/listings/${id}/locked`, { token: SELLER_TOKEN, locked: visit.locked, finisher: visit.finisher, refund_b_tx: visit.refund_b_tx.hex,
    lock_b_txid: visit.lock_b_tx.txid, lock_b_script: swap({ op: "find_output_script", tx: visit.lock_b_tx.hex, value: terms.amount_b }).script, lock_b_tx: visit.lock_b_tx.hex });
  await watch(env);
  assert.equal(env.chains.xbt.sent.length, 0);
  env.chains.xbt.time = visit.locked.refund_b_time + 3600 + 1;
  await watch(env);
  assert.deepEqual(env.chains.xbt.sent, [visit.refund_b_tx.hex]);
  // The refund confirms: the swap is over, and nothing is paid to anyone on chain A.
  env.chains.xbt.txs.get(visit.refund_b_tx.txid).confirmations = 1;
  await watch(env);
  assert.equal((await env.store.get("listing", id)).status, "done");
  assert.equal(env.chains.btc.sent.length, 0);
});

test("bad requests are turned away", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  const good = { terms, listing: seller.listing, deposit_script: seller.deposit_script, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN) };
  const refuse = (change, pattern) => assert.rejects(handle(env, "POST", "/api/listings", { ...good, ...change }, "1.2.3.4"), pattern);
  await refuse({ terms: { ...terms, chain_b: "btc" } }, /pair/);
  await refuse({ terms: { ...terms, amount_a: 100 } }, /terms/);
  await refuse({ terms: { ...terms, fee_rate_a: 0 } }, /terms/);
  await refuse({ terms: { ...terms, amount_a: 1.5 } }, /numbers/);
  await refuse({ listing: { ks: "zz", recv_a: seller.listing.recv_a } }, /listing.ks/);
  await refuse({ email: "not an email" }, /email/);
  await refuse({ email: "a@b.c\nBcc: x@y.z" }, /email/);
  await refuse({ auth_hash: "ab" }, /auth_hash/);
  // A fee smuggled into the terms is dropped: swaps between users are free.
  const { id: id2 } = await handle(env, "POST", "/api/listings", { ...good, terms: { ...terms, service_fee: { ppm: 100000, min_sats: 546, script: seller.listing.recv_a } } }, "1.2.3.4");
  assert.equal((await handle(env, "GET", `/api/listings/${id2}`)).terms.service_fee, null);
  await assert.rejects(handle(env, "POST", `/api/listings/${id}/cancel`, { token: TAKER_TOKEN }), /not your listing/);
  await handle(env, "POST", `/api/listings/${id}/cancel`, { token: SELLER_TOKEN });
  await assert.rejects(handle(env, "GET", "/api/listings/nope"), (e) => e instanceof HttpError && e.status === 404);
  await assert.rejects(handle(env, "GET", "/api/other"), (e) => e.status === 404);
  // The eleventh listing in an hour from one address is refused.
  for (let i = 0; i < 8; i++) await handle(env, "POST", "/api/listings", good, "9.9.9.9");
  await handle(env, "POST", "/api/listings", good, "9.9.9.9");
  await handle(env, "POST", "/api/listings", good, "9.9.9.9");
  await assert.rejects(handle(env, "POST", "/api/listings", good, "9.9.9.9"), (e) => e.status === 429);
});

test("a listing is held for the taker who reserved it", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  const { lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  const other = { ...request, auth_hash: await sha("o".repeat(40)) };
  const held = await handle(env, "POST", `/api/listings/${id}/reserve`, { auth_hash: request.auth_hash });
  assert.ok(held.reserved_until > env.clock);
  assert.equal((await handle(env, "GET", "/api/listings")).listings[0].status, "reserved");
  await assert.rejects(handle(env, "POST", `/api/listings/${id}/reserve`, { auth_hash: other.auth_hash }), /reserved/);
  await assert.rejects(handle(env, "POST", `/api/listings/${id}/take`, other), /reserved/, "another taker cannot jump the hold");
  // The hold runs out: the listing shows as open again and someone else may reserve it.
  env.clock = held.reserved_until + 1;
  await watch(env);
  assert.equal((await handle(env, "GET", "/api/listings")).listings[0].status, "open");
  await handle(env, "POST", `/api/listings/${id}/reserve`, { auth_hash: other.auth_hash });
  await assert.rejects(handle(env, "POST", `/api/listings/${id}/take`, request), /reserved/);
  env.clock += 46 * 60;
  // A lapsed hold does not stop a taker who has paid.
  await handle(env, "POST", `/api/listings/${id}/take`, request);
  assert.equal((await env.store.get("listing", id)).status, "taken");
});
