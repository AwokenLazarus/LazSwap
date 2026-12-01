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
  constructor() { this.txs = new Map(); this.time = NOW; this.sent = []; this.coins = new Map(); this.junk = []; }
  add(hex, { confirmations = 1 } = {}) {
    const txid = swap({ op: "txid", tx: hex }).txid;
    this.txs.set(txid, { txid, hex, confirmations });
    return txid;
  }
  async tip() { return { height: 1000, hash: "00", time: this.time, mediantime: this.time - 3600 }; }
  async tx(txid) { return this.txs.get(txid) || null; }
  async utxos(address) { return this.coins.get(address) || []; }
  // As web/chain.mjs `spends`: what looks like a spend of the output, unproven.
  async spends(txid, vout) {
    const candidates = [...this.txs.values()].filter((t) => swap({ op: "spends", tx: t.hex, txid, vout }).spends).map((t) => ({ txid: t.txid, hex: t.hex }));
    return { unspent: candidates.length ? false : true, candidates: [...candidates, ...this.junk] };
  }
  async broadcast(hex) { this.sent.push(hex); this.add(hex, { confirmations: 0 }); return { accepted: 2, errors: [] }; }
}

function world() {
  const env = { store: new MemoryStore(), swap, chains: { btc: new FakeChain(), xbt: new FakeChain() }, clock: NOW, mails: [], network: "main", open: true };
  env.now = () => env.clock;
  env.mail = async (to, subject, text) => { env.mails.push({ to, subject, text }); };
  return env;
}

const addr = (n) => swap({ op: "key", key: key(n) });
const terms = { chain_a: "btc", chain_b: "xbt", amount_a: 30_000, amount_b: 9_000_000, fee_rate_a: 5000, fee_rate_b: 2000, service_fee: null };
const sha = async (t) => [...new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(t)))].map((b) => b.toString(16).padStart(2, "0")).join("");
const SELLER_TOKEN = "s".repeat(40), TAKER_TOKEN = "t".repeat(40);

// A seller's page lists; returns what the page keeps.
// With `fund` the deposit is on chain and the watchtower has seen it: the listing is on the board.
async function list(env, email = "seller@example.org", seed = 21, fund = true) {
  const seller = swap({ op: "seller_new", terms, seed: key(seed), recv_a: addr(1).script, refund_b: addr(2).script });
  const { id } = await handle(env, "POST", "/api/listings", { terms, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN), email });
  if (fund) {
    env.chains.xbt.coins.set(seller.deposit_address, [{ txid: "dd".repeat(32), vout: 1, value: seller.deposit_sats, confirmed: true }]);
    await watch(env);
  }
  return { id, seller };
}

// A taker's page pays lock A (the payment appears on chain A) and builds its take.
async function takeIt(env, id, listing, seed = 22) {
  const taker = swap({ op: "taker_new", terms, seed: key(seed), listing, recv_b: addr(3).script, refund_a: addr(4).script, now: env.clock });
  const lockA = swap({ op: "pay", chain: "btc", key: key(5), utxos: [{ txid: "cc".repeat(32), vout: 0, value: 50_000 }], dest: taker.lock_a_script, amount: 30_000, fee_rate: 5000, change: addr(4).script });
  const made = swap({ op: "taker_take", state: taker.state, lock_a_tx: lockA.hex });
  return { taker, lockA, request: { take: made.take, refund_a_tx: made.refund_a_tx.hex, auth_hash: await sha(TAKER_TOKEN) } };
}

const visitOf = (seller, take, now) => swap({ op: "seller_lock", state: seller.state, take, utxos: [{ txid: "dd".repeat(32), vout: 1, value: seller.deposit_sats }], now });
const lockedBody = (visit) => ({ locked: visit.locked, finisher: visit.finisher, refund_b_tx: visit.refund_b_tx.hex });
const post = (env, path, body, token) => handle(env, "POST", path, body, "x", token);
const get = (env, path, token) => handle(env, "GET", path, null, "x", token);
const confirm = (chain, txid, n = 2) => { chain.txs.get(txid).confirmations = n; };

test("a swap runs through the server, and the watchtower pays the seller", async () => {
  const env = world();
  const { id, seller } = await list(env, "seller@example.org", 21, false);
  // A listing is not on the board, and cannot be held or taken, until its deposit is confirmed.
  let board = await get(env, "/api/listings");
  assert.equal(board.listings.length, 0);
  assert.equal((await get(env, `/api/listings/${id}`)).funded, false);
  await assert.rejects(post(env, `/api/listings/${id}/reserve`, { auth_hash: await sha(TAKER_TOKEN) }), /unfunded/);

  // Unconfirmed coins at the deposit address are not funds yet; confirmed ones are.
  env.chains.xbt.coins.set(seller.deposit_address, [{ txid: "dd".repeat(32), vout: 1, value: seller.deposit_sats, confirmed: false }]);
  await watch(env);
  assert.equal((await get(env, "/api/listings")).listings.length, 0);
  env.chains.xbt.coins.get(seller.deposit_address)[0].confirmed = true;
  await watch(env);
  board = await get(env, "/api/listings");
  assert.equal(board.listings.length, 1);
  assert.equal(board.listings[0].funded, true);
  assert.equal(JSON.stringify(board).includes("auth"), false, "no token hash on the board");
  assert.equal(JSON.stringify(board).includes("example.org"), false, "no email on the board");

  // A take whose payment is not on chain is not accepted.
  const { taker, lockA, request } = await takeIt(env, id, board.listings[0].listing);
  await assert.rejects(post(env, `/api/listings/${id}/take`, request), (e) => e.status === 425);
  // Nor one that is only in a mempool: it could still be replaced.
  env.chains.btc.add(lockA.hex, { confirmations: 0 });
  await assert.rejects(post(env, `/api/listings/${id}/take`, request), (e) => e.status === 425);
  confirm(env.chains.btc, lockA.txid, 1);
  await assert.rejects(post(env, `/api/listings/${id}/take`, { ...request, email: "not an address" }), /email/);
  await post(env, `/api/listings/${id}/take`, { ...request, email: "buyer@example.org" });
  assert.equal(env.mails.length, 1);
  assert.equal(env.mails[0].to, "seller@example.org");
  assert.match(env.mails[0].text, /never asks for keys/);
  assert.equal((await get(env, "/api/listings")).listings.length, 0, "a taken listing leaves the board");
  await assert.rejects(post(env, `/api/listings/${id}/take`, request), /taken/);

  // Only the two parties read the swap, by a token that is not in the URL.
  await assert.rejects(get(env, `/api/listings/${id}/swap`, "w".repeat(40)), /not your swap/);
  await assert.rejects(get(env, `/api/listings/${id}/swap`, null), /not your swap/);
  const forSeller = await get(env, `/api/listings/${id}/swap`, SELLER_TOKEN);
  assert.equal(forSeller.you, "seller");

  // The seller's visit, from what the server relayed.
  env.clock += 600;
  const visit = visitOf(seller, forSeller.take, env.clock);
  env.chains.xbt.add(visit.lock_b_tx.hex);
  await assert.rejects(post(env, `/api/listings/${id}/locked`, lockedBody(visit), TAKER_TOKEN), /not your listing/);
  await post(env, `/api/listings/${id}/locked`, lockedBody(visit), SELLER_TOKEN);
  assert.equal(await env.store.get("email", id), null, "the email is dropped once it has served");
  // The buyer is told its turn has come, once, and its address is dropped too.
  assert.equal(env.mails.length, 2);
  assert.equal(env.mails[1].to, "buyer@example.org");
  assert.match(env.mails[1].text, /within the next 8 hours/);
  assert.match(env.mails[1].text, /never asks for keys/);
  assert.equal(await env.store.get("email", `${id}/taker`), null);
  assert.equal(JSON.stringify(await get(env, `/api/listings/${id}/swap`, SELLER_TOKEN)).includes("example.org"), false, "neither party sees the other's email");

  // Nothing to do yet: the taker has not collected, and no refund is due.
  await watch(env);
  assert.equal(env.chains.btc.sent.length + env.chains.xbt.sent.length, 0);

  // The taker collects. The watchtower sees it in the mempool and pays the seller.
  const forTaker = await get(env, `/api/listings/${id}/swap`, TAKER_TOKEN);
  const claim = swap({ op: "taker_claim", state: taker.state, locked: forTaker.locked, now: env.clock });
  env.chains.xbt.add(claim.claim_b_tx.hex, { confirmations: 0 });
  const report = await watch(env);
  assert.deepEqual(report.errors, []);
  assert.equal(env.chains.btc.sent.length, 1, "the payout to the seller was published");
  const paid = swap({ op: "find_output", tx: env.chains.btc.sent[0], script: addr(1).script });
  assert.ok(paid.value > 28_000 && paid.value < 30_000, `the seller is paid in full less the mining fee: ${paid.value}`);
  // One confirmation is not the end: it is sent again until it is buried.
  confirm(env.chains.btc, paid.txid, 1);
  await watch(env);
  assert.equal((await env.store.get("listing", id)).status, "locked");
  confirm(env.chains.btc, paid.txid, 2);
  await watch(env);
  assert.equal((await env.store.get("listing", id)).status, "done");
  // The taker's refund is taken off the watch once its lock is spent for good.
  await watch(env);
  assert.equal((await env.store.list("refund", ["pending"])).length, 0);
  assert.ok(!env.chains.btc.sent.includes(request.refund_a_tx), "the taker's refund was never published");
});

test("the watchtower refunds both sides when a swap stalls", async () => {
  // The seller never answers: the taker's refund goes out after its time.
  let env = world();
  let { id, seller } = await list(env);
  let { lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  await post(env, `/api/listings/${id}/take`, request);
  await watch(env);
  assert.equal(env.chains.btc.sent.length, 0, "not before its time");
  env.clock = env.chains.btc.time = request.take.refund_a_time + 3600 + 1;
  await watch(env);
  assert.deepEqual(env.chains.btc.sent, [request.refund_a_tx]);
  assert.equal((await env.store.get("listing", id)).status, "expired");
  // It stays on watch until the refund is confirmed.
  assert.equal((await env.store.list("refund", ["pending"])).length, 1);
  confirm(env.chains.btc, swap({ op: "txid", tx: request.refund_a_tx }).txid);
  await watch(env);
  assert.equal((await env.store.list("refund", ["pending"])).length, 0);

  // The seller locks and the taker never collects: both refunds go out, each after its time.
  env = world();
  ({ id, seller } = await list(env));
  ({ lockA, request } = await takeIt(env, id, seller.listing));
  env.chains.btc.add(lockA.hex);
  await post(env, `/api/listings/${id}/take`, request);
  const visit = visitOf(seller, request.take, env.clock);
  env.chains.xbt.add(visit.lock_b_tx.hex);
  await post(env, `/api/listings/${id}/locked`, lockedBody(visit), SELLER_TOKEN);
  await watch(env);
  assert.equal(env.chains.xbt.sent.length, 0);
  env.clock = env.chains.xbt.time = visit.locked.refund_b_time + 3600 + 1;
  await watch(env);
  assert.deepEqual(env.chains.xbt.sent, [visit.refund_b_tx.hex]);
  // An unconfirmed refund ends nothing.
  await watch(env);
  assert.equal((await env.store.get("listing", id)).status, "locked");
  confirm(env.chains.xbt, visit.refund_b_tx.txid);
  await watch(env);
  assert.equal((await env.store.get("listing", id)).status, "done");
  assert.equal(env.chains.btc.sent.length, 0, "nothing is paid on chain A");
  // The taker's refund is still on watch, and goes out when its own time comes.
  assert.equal((await env.store.list("refund", ["pending"])).length, 1);
  env.clock = env.chains.btc.time = request.take.refund_a_time + 3600 + 1;
  await watch(env);
  assert.deepEqual(env.chains.btc.sent, [request.refund_a_tx]);
});

test("what an explorer makes up neither ends a swap nor hides how it really ended", async () => {
  const env = world();
  const { id, seller } = await list(env);
  const { taker, lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  await post(env, `/api/listings/${id}/take`, request);
  const visit = visitOf(seller, request.take, env.clock);
  env.chains.xbt.add(visit.lock_b_tx.hex);
  await post(env, `/api/listings/${id}/locked`, lockedBody(visit), SELLER_TOKEN);

  // An explorer offers "spends" of both locks: bytes that name the outpoints and carry no
  // valid signature. They are first in line, ahead of anything real.
  const fake = (lockTx) => {
    const info = swap({ op: "tx_info", tx: lockTx });
    return swap({ op: "pay", chain: "btc", key: key(9), utxos: [{ txid: info.txid, vout: 0, value: 30_000 }, { txid: info.txid, vout: 1, value: 30_000 }], dest: addr(9).script, amount: 20_000, fee_rate: 2000, change: addr(9).script });
  };
  const junkB = fake(visit.lock_b_tx.hex), junkA = fake(lockA.hex);
  env.chains.xbt.junk = [{ txid: junkB.txid, hex: junkB.hex }];
  env.chains.btc.junk = [{ txid: junkA.txid, hex: junkA.hex }];
  env.chains.xbt.txs.set(junkB.txid, { txid: junkB.txid, hex: junkB.hex, confirmations: 9 });
  await watch(env);
  assert.equal((await env.store.get("listing", id)).status, "locked", "not written off");

  // The taker really collects. The junk does not hide it: the seller is paid.
  const claim = swap({ op: "taker_claim", state: taker.state, locked: visit.locked, now: env.clock });
  env.chains.xbt.add(claim.claim_b_tx.hex, { confirmations: 0 });
  let report = await watch(env);
  assert.deepEqual(report.errors, []);
  assert.equal(env.chains.btc.sent.length, 1, "the payout to the seller was published");
  // The seller's refund, public because it was sent and lost the race, is no reason to call it refunded.
  env.chains.xbt.add(visit.refund_b_tx.hex, { confirmations: 0 });
  confirm(env.chains.xbt, claim.claim_b_tx.txid, 3);
  await watch(env);
  assert.equal((await env.store.get("listing", id)).status, "locked");
  confirm(env.chains.btc, swap({ op: "txid", tx: env.chains.btc.sent[0] }).txid, 2);
  await watch(env);
  assert.equal((await env.store.get("listing", id)).outcome, "completed");

  // And when the chain cannot be read, nothing changes and it is reported.
  const env2 = world();
  const two = await list(env2);
  const t2 = await takeIt(env2, two.id, two.seller.listing);
  env2.chains.btc.add(t2.lockA.hex);
  await post(env2, `/api/listings/${two.id}/take`, t2.request);
  const v2 = visitOf(two.seller, t2.request.take, env2.clock);
  env2.chains.xbt.add(v2.lock_b_tx.hex);
  await post(env2, `/api/listings/${two.id}/locked`, lockedBody(v2), SELLER_TOKEN);
  env2.chains.xbt.spends = async () => { throw new Error("explorers do not agree"); };
  report = await watch(env2);
  assert.ok(report.errors.length >= 1);
  assert.equal((await env2.store.get("listing", two.id)).status, "locked");
});

test("a refund that is due is sent even when an explorer claims the lock is spent", async () => {
  const env = world();
  const { id, seller } = await list(env);
  const { lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  await post(env, `/api/listings/${id}/take`, request);
  const info = swap({ op: "tx_info", tx: lockA.hex });
  const junk = swap({ op: "pay", chain: "btc", key: key(9), utxos: [{ txid: info.txid, vout: 0, value: 30_000 }, { txid: info.txid, vout: 1, value: 30_000 }], dest: addr(9).script, amount: 20_000, fee_rate: 2000, change: addr(9).script });
  env.chains.btc.junk = [{ txid: junk.txid, hex: junk.hex }];
  env.clock = env.chains.btc.time = request.take.refund_a_time + 3600 + 1;
  await watch(env);
  assert.deepEqual(env.chains.btc.sent, [request.refund_a_tx]);
});

test("while LazSwap is not open only the operator starts anything; a lister must hold the deposit key", async () => {
  const env = world();
  env.open = false;
  env.operatorHash = await sha("p".repeat(40));
  const seller = swap({ op: "seller_new", terms, seed: key(21), recv_a: addr(1).script, refund_b: addr(2).script });
  const good = { terms, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN) };
  const asOp = (path, body) => handle(env, "POST", path, body, "x", null, "p".repeat(40));
  await assert.rejects(handle(env, "POST", "/api/listings", good, "x"), (e) => e.status === 403);
  await assert.rejects(handle(env, "POST", "/api/listings", good, "x", null, "q".repeat(40)), (e) => e.status === 403);
  const { id } = await asOp("/api/listings", good);
  env.chains.xbt.coins.set(seller.deposit_address, [{ txid: "dd".repeat(32), vout: 1, value: seller.deposit_sats, confirmed: true }]);
  await watch(env);
  await assert.rejects(post(env, `/api/listings/${id}/reserve`, { auth_hash: await sha(TAKER_TOKEN) }), (e) => e.status === 403);
  await asOp(`/api/listings/${id}/reserve`, { auth_hash: await sha(TAKER_TOKEN) });
  assert.equal((await get(env, "/api/listings")).listings.length, 1, "anyone may look");
  assert.equal((await get(env, "/api/health")).open, false);
  // The seller of an existing listing is never shut out.
  env.clock += 50 * 60;
  await post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN);

  // A listing that names someone else's address as its deposit is refused: the proof is by key.
  env.open = true;
  const other = swap({ op: "seller_new", terms, seed: key(33), recv_a: addr(1).script, refund_b: addr(2).script });
  await assert.rejects(handle(env, "POST", "/api/listings", { ...good, deposit_pubkey: other.deposit_pubkey }, "y"), /listing/);
  await assert.rejects(handle(env, "POST", "/api/listings", { ...good, deposit_proof: other.deposit_proof }, "y"), /listing/);
  const made = await handle(env, "POST", "/api/listings", { ...good, deposit_script: other.deposit_script }, "y");
  assert.equal((await get(env, `/api/listings/${made.id}`)).deposit_script, seller.deposit_script, "the address is derived from the key, not taken from the request");
});

test("a taker the server never accepted can still leave its refund with the watchtower", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  const { taker, lockA, request } = await takeIt(env, id, seller.listing);
  const body = { chain: "btc", lock_txid: lockA.txid, script: taker.lock_a_witness_script, kt: taker.kt, ks: taker.ks, refund_tx: request.refund_a_tx };
  await assert.rejects(post(env, "/api/refunds", body), (e) => e.status === 425);
  env.chains.btc.add(lockA.hex);
  await assert.rejects(post(env, "/api/refunds", { ...body, refund_tx: lockA.hex }), /refund/);
  await assert.rejects(post(env, "/api/refunds", { ...body, kt: seller.listing.ks }), /refund/);
  await post(env, "/api/refunds", body);
  env.clock = env.chains.btc.time = request.take.refund_a_time + 3600 + 1;
  await watch(env);
  assert.deepEqual(env.chains.btc.sent, [request.refund_a_tx]);
});

test("takes and seller visits that do not check out never touch a listing", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  const { lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  const still = async (status) => assert.equal((await env.store.get("listing", id)).status, status);
  const refuse = async (change, pattern) => { await assert.rejects(post(env, `/api/listings/${id}/take`, change(structuredClone(request))), pattern); await still("open"); };

  // Any transaction's id is not a payment: the take must name a payment to this swap's lock.
  await refuse((r) => { r.take.lock_a_tx.output[0].value -= 1; return r; }, /take/);
  await refuse((r) => { r.take.refund_a_time = Number.MAX_SAFE_INTEGER; return r; }, /take/);
  await refuse((r) => { r.take.refund_a_time += 1; return r; }, /take/);
  await refuse((r) => { r.take.claim_a_esig = "00".repeat(162); return r; }, /take/);
  await refuse((r) => { r.take.lock_a_tx = null; return r; }, /take/);
  await refuse((r) => { r.take.kt = seller.listing.ks; return r; }, /take/);
  await refuse((r) => { r.refund_a_tx = lockA.hex; return r; }, /refund_a_tx/);
  // A take made for another listing does not fit this one.
  const other = await list(env, null, 31);
  await assert.rejects(post(env, `/api/listings/${other.id}/take`, request), /take/);

  await post(env, `/api/listings/${id}/take`, request);
  const visit = visitOf(seller, request.take, env.clock);
  const refuseLocked = async (change, pattern) => { await assert.rejects(post(env, `/api/listings/${id}/locked`, change(structuredClone(lockedBody(visit))), SELLER_TOKEN), pattern); await still("taken"); };
  await refuseLocked((b) => { b.locked.lock_b_tx.output[0].value -= 1; return b; }, /locked/);
  await refuseLocked((b) => { b.locked.claim_b_esig = "00".repeat(162); return b; }, /locked/);
  await refuseLocked((b) => { b.finisher.claim_a_tx.output[0].value -= 1; return b; }, /locked/);
  await refuseLocked((b) => { b.finisher.claim_a_sig_s = "3006020101020101" + "01"; return b; }, /locked/);
  await refuseLocked((b) => { b.refund_b_tx = request.refund_a_tx; return b; }, /locked/);
  await refuseLocked((b) => { b.locked.refund_b_time += 40 * 3600; return b; }, /locked/);
  await refuseLocked(() => ({ locked: {}, finisher: {}, refund_b_tx: "00" }), /locked/);
  await post(env, `/api/listings/${id}/locked`, lockedBody(visit), SELLER_TOKEN);
  await still("locked");

  // A seller's lock that is not on chain is set aside, and still looked at: when it turns up
  // after all, the swap is watched again. The taker's refund stays on watch throughout.
  env.clock += 2 * 3600 + 60;
  await watch(env);
  await still("abandoned");
  assert.equal((await env.store.list("refund", ["pending"])).length, 1);
  env.chains.xbt.add(visit.lock_b_tx.hex);
  await watch(env);
  await still("locked");
});

test("bad requests are turned away", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  const good = { terms, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN) };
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
  assert.equal((await get(env, `/api/listings/${id2}`)).terms.service_fee, null);
  await assert.rejects(post(env, `/api/listings/${id}/cancel`, {}, TAKER_TOKEN), /not your listing/);
  await post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN);
  await assert.rejects(get(env, "/api/listings/nope"), (e) => e instanceof HttpError && e.status === 404);
  await assert.rejects(get(env, "/api/other"), (e) => e.status === 404);
  // The eleventh listing in an hour from one address is refused.
  for (let i = 0; i < 10; i++) await handle(env, "POST", "/api/listings", good, "9.9.9.9");
  await assert.rejects(handle(env, "POST", "/api/listings", good, "9.9.9.9"), (e) => e.status === 429);
});

test("a listing is held for the taker who reserved it", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  const { lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  const other = { ...request, auth_hash: await sha("o".repeat(40)) };
  const held = await post(env, `/api/listings/${id}/reserve`, { auth_hash: request.auth_hash });
  assert.ok(held.reserved_until > env.clock);
  assert.equal((await get(env, "/api/listings")).listings[0].status, "reserved");
  await assert.rejects(post(env, `/api/listings/${id}/reserve`, { auth_hash: other.auth_hash }), /reserved/);
  await assert.rejects(post(env, `/api/listings/${id}/take`, other), /reserved/, "another taker cannot jump the hold");
  await assert.rejects(post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN), /reserved/);
  // The holder may extend its hold while its payment waits for a block.
  env.clock += 30 * 60;
  const again = await post(env, `/api/listings/${id}/reserve`, { auth_hash: request.auth_hash });
  assert.ok(again.reserved_until > held.reserved_until);
  // The hold runs out: the listing shows as open again, and the seller may cancel.
  env.clock = again.reserved_until + 1;
  await watch(env);
  assert.equal((await get(env, "/api/listings")).listings[0].status, "open");
  // A taker cannot hold a listing over and over without paying.
  await assert.rejects(post(env, `/api/listings/${id}/reserve`, { auth_hash: request.auth_hash }), (e) => e.status === 409 || e.status === 429);
  // A lapsed hold does not stop a taker who has paid.
  await post(env, `/api/listings/${id}/reserve`, { auth_hash: other.auth_hash });
  env.clock += 46 * 60;
  await post(env, `/api/listings/${id}/take`, request);
  assert.equal((await env.store.get("listing", id)).status, "taken");
});

test("listings nobody funds stay off the board, are few, and do not last", async () => {
  const env = world();
  const { MAX_UNFUNDED, UNFUNDED_TTL } = await import("../src/api.mjs");
  // A funded listing first, then a crowd of empty ones from many addresses.
  const real = await list(env, null, 21);
  const post1 = async (n) => {
    const seller = swap({ op: "seller_new", terms, seed: key(40 + (n % 200)), recv_a: addr(1).script, refund_b: addr(2).script });
    return handle(env, "POST", "/api/listings", { terms, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN) }, `ip${n}`, null);
  };
  for (let n = 0; n < MAX_UNFUNDED; n++) await post1(n);
  await assert.rejects(post1(MAX_UNFUNDED), (e) => e.status === 429 && /waiting for their deposit/.test(e.message));
  // The board shows the one that is funded, and the watchtower still looks at it every run.
  assert.deepEqual((await get(env, "/api/listings")).listings.map((l) => l.id), [real.id]);
  env.chains.xbt.coins.set(real.seller.deposit_address, []);
  await watch(env);
  assert.equal((await get(env, "/api/listings")).listings.length, 0, "a listing whose deposit left is off the board on the next run");
  env.chains.xbt.coins.set(real.seller.deposit_address, [{ txid: "dd".repeat(32), vout: 1, value: real.seller.deposit_sats, confirmed: true }]);
  // Its turn among the unfunded comes round; it is back within the hour.
  for (let i = 0; i < 25 && !(await get(env, "/api/listings")).listings.length; i++) { env.clock += 60; await watch(env); }
  assert.deepEqual((await get(env, "/api/listings")).listings.map((l) => l.id), [real.id]);

  // Two hours on, the empty ones are gone and there is room again.
  env.clock += UNFUNDED_TTL;
  for (let i = 0; i < 25; i++) { env.clock += 60; await watch(env); }
  assert.equal((await env.store.list("listing", ["unfunded"], 500)).length, 0);
  assert.deepEqual((await get(env, "/api/listings")).listings.map((l) => l.id), [real.id], "the funded one is untouched");
  await post1(1);
  // A seller can still cancel a listing it never funded.
  const mine = await list(env, null, 33, false);
  assert.deepEqual(await post(env, `/api/listings/${mine.id}/cancel`, {}, SELLER_TOKEN), {});
});
