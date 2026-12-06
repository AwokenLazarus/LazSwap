// The server and its watchtower against the real swap code (web/lazswap.wasm) and chains
// that exist only in memory.   node --test server/test/
import { boardHtml } from "../src/board.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { loadSwap } from "../../web/lazswap.mjs";
import { MemoryStore } from "../src/store.mjs";
import { handle, HttpError, BETA_CAP, MAX_ACTIVE } from "../src/api.mjs";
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
  // Outputs spent on this chain in a buried block: "txid:vout".
  async spentFor(txid, vout) { return (this.gone ||= new Set()).has(`${txid}:${vout}`); }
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
  const { id } = await handle(env, "POST", "/api/listings", { terms, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, proof_v: seller.proof_v, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN), email });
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

// A listing request with a deposit of its own (seed): one deposit backs one live listing.
const listingBody = async (seed, t = terms) => {
  const s = swap({ op: "seller_new", terms: t, seed: key(seed), recv_a: addr(1).script, refund_b: addr(2).script });
  return { terms: t, listing: s.listing, deposit_pubkey: s.deposit_pubkey, deposit_proof: s.deposit_proof, proof_v: s.proof_v, deposit_sats: s.deposit_sats, auth_hash: await sha(SELLER_TOKEN) };
};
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
  assert.match(env.mails[1].text, /within the next 5 hours/);
  // Each email links the transaction it speaks of, and says the page collects by itself.
  assert.match(env.mails[0].text, new RegExp(`https://mempool.space/tx/${lockA.txid}`));
  assert.match(env.mails[1].text, new RegExp(`https://mempool.lazarus-xbt.xyz/tx/${visit.lock_b_tx.txid}`));
  assert.match(env.mails[1].text, /no button to press/);
  // The seller was told how long it has: the buyer's 48 hours less the 20 it must leave.
  assert.match(env.mails[0].text, /within the next 28 hours, to complete it:/);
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
  const good = { terms, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, proof_v: seller.proof_v, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN) };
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
  // The seller of an existing listing is never shut out (once a hold and its grace are over).
  env.clock += 70 * 60;
  await post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN);

  // A listing that names someone else's address as its deposit is refused: the proof is by key.
  env.open = true;
  const other = swap({ op: "seller_new", terms, seed: key(33), recv_a: addr(1).script, refund_b: addr(2).script });
  await assert.rejects(handle(env, "POST", "/api/listings", { ...good, deposit_pubkey: other.deposit_pubkey }, "y"), /listing/);
  await assert.rejects(handle(env, "POST", "/api/listings", { ...good, deposit_proof: other.deposit_proof, proof_v: other.proof_v }, "y"), /listing/);
  // The first listing's proof, posted again now that it has ended, is refused: a swap key lists once.
  await assert.rejects(handle(env, "POST", "/api/listings", good, "y"), (e) => e.status === 409 && /already backs listing/.test(e.message));
  const fresh = swap({ op: "seller_new", terms, seed: key(34), recv_a: addr(1).script, refund_b: addr(2).script });
  const made = await handle(env, "POST", "/api/listings", { ...good, listing: fresh.listing, deposit_pubkey: fresh.deposit_pubkey, deposit_proof: fresh.deposit_proof, proof_v: fresh.proof_v, deposit_script: other.deposit_script }, "y");
  assert.equal((await get(env, `/api/listings/${made.id}`)).deposit_script, fresh.deposit_script, "the address is derived from the key, not taken from the request");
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
  const good = { terms, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, proof_v: seller.proof_v, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN) };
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
  const { id: id2 } = await handle(env, "POST", "/api/listings", { ...(await listingBody(71)), terms: { ...terms, service_fee: { ppm: 100000, min_sats: 546, script: seller.listing.recv_a } } }, "1.2.3.4");
  assert.equal((await get(env, `/api/listings/${id2}`)).terms.service_fee, null);
  await assert.rejects(post(env, `/api/listings/${id}/cancel`, {}, TAKER_TOKEN), /not your listing/);
  await post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN);
  await assert.rejects(get(env, "/api/listings/nope"), (e) => e instanceof HttpError && e.status === 404);
  await assert.rejects(get(env, "/api/other"), (e) => e.status === 404);
  // The eleventh listing in an hour from one address is refused.
  for (let i = 0; i < 10; i++) await handle(env, "POST", "/api/listings", await listingBody(200 + i), "9.9.9.9");
  await assert.rejects(handle(env, "POST", "/api/listings", await listingBody(210), "9.9.9.9"), (e) => e.status === 429);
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
    const seller = swap({ op: "seller_new", terms, seed: (40_000 + n).toString(16).padStart(64, "0"), recv_a: addr(1).script, refund_b: addr(2).script });
    return handle(env, "POST", "/api/listings", { terms, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, proof_v: seller.proof_v, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN) }, `ip${n}`, null);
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
  await post1(150 + MAX_UNFUNDED);
  // A seller can still cancel a listing it never funded.
  const mine = await list(env, null, 33, false);
  assert.deepEqual(await post(env, `/api/listings/${mine.id}/cancel`, {}, SELLER_TOKEN), {});
});

// A swap up to the point where the taker has collected lock B and the watchtower has sent
// the seller's payout once, unconfirmed.
async function collected(env) {
  const { id, seller } = await list(env);
  const { taker, lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  await post(env, `/api/listings/${id}/take`, request);
  env.clock += 600;
  const visit = visitOf(seller, request.take, env.clock);
  env.chains.xbt.add(visit.lock_b_tx.hex);
  await post(env, `/api/listings/${id}/locked`, lockedBody(visit), SELLER_TOKEN);
  const claim = swap({ op: "taker_claim", state: taker.state, locked: visit.locked, now: env.clock });
  env.chains.xbt.add(claim.claim_b_tx.hex, { confirmations: 0 });
  await watch(env);
  const ladder = swap({ op: "finish", finisher: visit.finisher, seen: claim.claim_b_tx.hex }).claim_a_txs;
  return { id, request, visit, ladder };
}

test("a payout that does not confirm is sent again at a higher fee, and never refunded against", async () => {
  const env = world();
  const { id, request, ladder } = await collected(env);
  assert.equal(ladder.length, 2, "30,000 sats at 5 sat/vB: the agreed fee and three times it");
  assert.deepEqual(env.chains.btc.sent, [ladder[0].hex]);
  assert.match((await env.store.get("listing", id)).swap.log.at(-1).what, /fee step 1 of 2/);

  // Under two hours: the same step again. Two hours on, unconfirmed: the next one.
  env.clock += 2 * 3600 - 700;
  await watch(env);
  assert.equal(env.chains.btc.sent.at(-1), ladder[0].hex);
  env.clock += 800;
  await watch(env);
  assert.equal(env.chains.btc.sent.at(-1), ladder[1].hex);
  assert.equal((await env.store.get("listing", id)).swap.claim_a_txid, ladder[1].txid);
  assert.match((await env.store.get("listing", id)).swap.log.at(-1).what, /fee step 2 of 2/);

  // Past the taker's refund time with the payout still waiting: the watchtower does not send
  // the taker's refund against it. It goes on sending the payout.
  env.clock = env.chains.btc.time = env.chains.xbt.time = request.take.refund_a_time + 3600 + 1;
  await watch(env);
  await watch(env);
  assert.ok(!env.chains.btc.sent.includes(request.refund_a_tx), "no refund against a payout that is on its way");
  assert.equal(env.chains.btc.sent.at(-1), ladder[1].hex);
  assert.equal((await env.store.list("refund", ["pending"])).length, 1, "and the refund stays on watch, in case the payout never lands");

  // Whichever step confirms ends it: here the first one, though a higher one was sent later.
  confirm(env.chains.btc, ladder[0].txid, 2);
  const before = env.chains.btc.sent.length;
  await watch(env);
  const l = await env.store.get("listing", id);
  assert.equal(l.outcome, "completed");
  assert.equal(l.status, "done");
  assert.equal(l.swap.claim_a_txid, ladder[0].txid);
  assert.equal(env.chains.btc.sent.length, before, "nothing more is sent once a payout is buried");
  await watch(env);
  assert.equal((await env.store.list("refund", ["pending"])).length, 0);
});

test("with little time left the highest fee goes out at once", async () => {
  const env = world();
  // The taker collects late: under six hours before its own refund time.
  const { id, seller } = await list(env);
  const { taker, lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  await post(env, `/api/listings/${id}/take`, request);
  const visit = visitOf(seller, request.take, env.clock);
  env.chains.xbt.add(visit.lock_b_tx.hex);
  await post(env, `/api/listings/${id}/locked`, lockedBody(visit), SELLER_TOKEN);
  const claim = swap({ op: "taker_claim", state: taker.state, locked: visit.locked, now: env.clock });
  // The claim reaches the watchtower only now.
  env.clock = request.take.refund_a_time - 6 * 3600 + 1;
  env.chains.xbt.add(claim.claim_b_tx.hex, { confirmations: 2 });
  await watch(env);
  const ladder = swap({ op: "finish", finisher: visit.finisher, seen: claim.claim_b_tx.hex }).claim_a_txs;
  assert.deepEqual(env.chains.btc.sent, [ladder.at(-1).hex]);
});

test("a seller's lock that never appears is given up on, and taken back up if it turns up", async () => {
  const env = world();
  const { id, seller } = await list(env);
  const { lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  await post(env, `/api/listings/${id}/take`, request);
  const visit = visitOf(seller, request.take, env.clock);
  // The seller reports its lock and never publishes it.
  await post(env, `/api/listings/${id}/locked`, lockedBody(visit), SELLER_TOKEN);
  const status = async () => (await env.store.get("listing", id)).status;
  env.clock += 2 * 3600;
  await watch(env);
  assert.equal(await status(), "locked", "two hours exactly is not yet too long");
  env.clock += 1;
  await watch(env);
  assert.equal(await status(), "abandoned");
  assert.match((await env.store.get("listing", id)).swap.log.at(-1).what, /not on chain/);
  // Still watched: it turns up late, and is a locked swap again.
  env.clock += 3600;
  env.chains.xbt.add(visit.lock_b_tx.hex);
  await watch(env);
  assert.equal(await status(), "locked");

  // One that never turns up is watched until two days past the taker's refund time, no longer.
  const env2 = world();
  const two = await list(env2);
  const t2 = await takeIt(env2, two.id, two.seller.listing);
  env2.chains.btc.add(t2.lockA.hex);
  await post(env2, `/api/listings/${two.id}/take`, t2.request);
  await post(env2, `/api/listings/${two.id}/locked`, lockedBody(visitOf(two.seller, t2.request.take, env2.clock)), SELLER_TOKEN);
  env2.clock += 2 * 3600 + 1;
  await watch(env2);
  env2.clock = t2.request.take.refund_a_time + 2 * 86400;
  await watch(env2);
  assert.equal((await env2.store.get("listing", two.id)).status, "abandoned", "at the limit, not past it");
  env2.clock += 1;
  await watch(env2);
  const gone = await env2.store.get("listing", two.id);
  assert.equal(gone.status, "expired");
  assert.equal(gone.outcome, "seller's lock never appeared");
});

test("refunds go out after their time and not at it; a taken listing ends when its buyer's lock runs out", async () => {
  const env = world();
  const { id, seller } = await list(env);
  const { lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  await post(env, `/api/listings/${id}/take`, { ...request, email: "buyer@example.org" });
  // The chain's median time (an hour behind its tip in this world) exactly at the refund time: not yet.
  env.clock = request.take.refund_a_time;
  env.chains.btc.time = request.take.refund_a_time + 3600;
  await watch(env);
  assert.equal(env.chains.btc.sent.length, 0);
  assert.equal((await env.store.get("listing", id)).status, "taken", "at its refund time the listing is still taken");
  assert.ok(await env.store.get("email", `${id}/taker`));
  env.clock += 1;
  env.chains.btc.time += 1;
  await watch(env);
  assert.deepEqual(env.chains.btc.sent, [request.refund_a_tx]);
  const l = await env.store.get("listing", id);
  assert.equal(l.status, "expired");
  assert.equal(l.outcome, "seller never answered");
  assert.equal(await env.store.get("email", `${id}/taker`), null, "the buyer's address is dropped with the listing");
  assert.equal(await env.store.get("email", id), null);

  // The seller's refund likewise: after its time, not at it.
  const env2 = world();
  const two = await list(env2);
  const t2 = await takeIt(env2, two.id, two.seller.listing);
  env2.chains.btc.add(t2.lockA.hex);
  await post(env2, `/api/listings/${two.id}/take`, t2.request);
  const visit = visitOf(two.seller, t2.request.take, env2.clock);
  env2.chains.xbt.add(visit.lock_b_tx.hex);
  await post(env2, `/api/listings/${two.id}/locked`, lockedBody(visit), SELLER_TOKEN);
  env2.clock = visit.locked.refund_b_time;
  env2.chains.xbt.time = visit.locked.refund_b_time + 3600;
  await watch(env2);
  assert.equal(env2.chains.xbt.sent.length, 0);
  env2.chains.xbt.time += 1;
  await watch(env2);
  assert.deepEqual(env2.chains.xbt.sent, [visit.refund_b_tx.hex]);

  // A refund whose lock has left the chain is forgotten a week after its time, not before.
  const env3 = world();
  const three = await list(env3);
  const t3 = await takeIt(env3, three.id, three.seller.listing);
  env3.chains.btc.add(t3.lockA.hex);
  await post(env3, `/api/listings/${three.id}/take`, t3.request);
  env3.clock = env3.chains.btc.time = t3.request.take.refund_a_time + 7 * 86400;
  await watch(env3);
  assert.equal((await env3.store.list("refund", ["pending"])).length, 1);
  env3.clock += 1;
  await watch(env3);
  assert.equal((await env3.store.list("refund", ["pending"])).length, 0);
});

test("a taken listing whose refund was never put on watch gets it put there", async () => {
  const env = world();
  const { id, seller } = await list(env);
  const { lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  await post(env, `/api/listings/${id}/take`, request);
  // As if the server had stopped between writing the take and keeping the refund.
  const l = await env.store.get("listing", id);
  l.swap.refund_kept = false;
  await env.store.put("listing", id, "taken", l);
  for (const r of await env.store.list("refund", ["pending"])) await env.store.delete("refund", r.id);
  await watch(env);
  assert.equal((await env.store.list("refund", ["pending"])).length, 1);
  assert.equal((await env.store.get("listing", id)).swap.refund_kept, true);
});

// ---- limits and edges that mutation testing found untested

const ip = (n) => `ip-${n}`;
const reserveAs = (env, id, who, from = "x") => handle(env, "POST", `/api/listings/${id}/reserve`, { auth_hash: who }, from, null);

test("holds: who may hold, how often, and when a hold ends", async () => {
  const env = world();
  const { id } = await list(env, null);
  const a = await sha("a".repeat(40)), b = await sha("b".repeat(40));
  const first = await reserveAs(env, id, a);
  assert.equal(first.reserved_until, env.clock + 20 * 60);
  // The holder extends twice more (three holds in all), then no further.
  env.clock += 60;
  await reserveAs(env, id, a);
  env.clock += 60;
  const third = await reserveAs(env, id, a);
  await assert.rejects(reserveAs(env, id, a), (e) => e.status === 429 && /as long as one buyer may/.test(e.message));
  // At the very second the hold ends it is free again, though the watchtower has not run.
  env.clock = third.reserved_until - 1;
  await assert.rejects(reserveAs(env, id, b), (e) => e.status === 409);
  assert.equal((await get(env, "/api/listings")).listings[0].status, "reserved");
  env.clock = third.reserved_until;
  assert.equal((await get(env, "/api/listings")).listings[0].status, "open", "the board shows it open the moment the hold has run out");
  await reserveAs(env, id, b);
  // The watchtower releases a lapsed hold at its end, not before.
  const env2 = world();
  const two = await list(env2, null);
  const held = await reserveAs(env2, two.id, a);
  env2.clock = held.reserved_until - 1;
  await watch(env2);
  assert.equal((await env2.store.get("listing", two.id)).status, "reserved");
  env2.clock = held.reserved_until;
  await watch(env2);
  assert.equal((await env2.store.get("listing", two.id)).status, "open");
  // Having let a hold lapse, the same taker waits two hours; another taker does not.
  env2.clock = held.reserved_until + 2 * 3600 - 20 * 60 - 1;
  await assert.rejects(reserveAs(env2, two.id, a), (e) => e.status === 429 && /recently without paying/.test(e.message));
  env2.clock += 1;
  await reserveAs(env2, two.id, a);
  // There is no daily limit per listing: a dozen unpaid holds in a row do not shut it for the
  // day (audit 2026-12-02, H1); each hold simply ends after twenty minutes.
  const env3 = world();
  const three = await list(env3, null);
  let last;
  for (let n = 0; n < 12; n++) {
    last = await reserveAs(env3, three.id, await sha(String(n).padStart(40, "h")), ip(n));
    env3.clock = last.reserved_until;
  }
  const honest = await reserveAs(env3, three.id, await sha("z".repeat(40)), ip(99));
  assert.equal(honest.reserved_until, env3.clock + 20 * 60, "the thirteenth buyer holds it like the first");
  // One address may ask six times an hour.
  const env4 = world();
  const four = await list(env4, null);
  for (let n = 0; n < 6; n++) await reserveAs(env4, four.id, a, "same").catch((e) => assert.notEqual(e.message, "too many requests, try later"));
  await assert.rejects(reserveAs(env4, four.id, a, "same"), (e) => e.status === 429 && /too many requests/.test(e.message));
  await assert.rejects(reserveAs(env4, "nope", a), (e) => e.status === 404);
  await assert.rejects(handle(env4, "POST", `/api/listings/${four.id}/reserve`, { auth_hash: "zz" }, "y"), (e) => e.status === 400);
});

test("what a request must look like: hex, tokens, terms, paths", async () => {
  const env = world();
  const seller = swap({ op: "seller_new", terms, seed: key(21), recv_a: addr(1).script, refund_b: addr(2).script });
  const good = { terms, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, proof_v: seller.proof_v, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN) };
  let n = 0;
  const refused = async (change, why) => assert.rejects(handle(env, "POST", "/api/listings", change(structuredClone(good)), ip(n++)), (e) => e.status === 400 && why.test(e.message), why.source);
  await refused((g) => { g.auth_hash = g.auth_hash.slice(2); return g; }, /auth_hash: 32 bytes/);
  await refused((g) => { g.auth_hash += "00"; return g; }, /auth_hash/);
  await refused((g) => { g.auth_hash = g.auth_hash.toUpperCase(); return g; }, /auth_hash/);
  await refused((g) => { g.auth_hash = 5; return g; }, /auth_hash/);
  await refused((g) => { g.listing.ks = g.listing.ks.slice(2); return g; }, /listing.ks/);
  await refused((g) => { g.listing.recv_a = ""; return g; }, /listing.recv_a/);
  await refused((g) => { g.listing.recv_a = "0"; return g; }, /listing.recv_a/);
  await refused((g) => { g.listing.recv_a = "00".repeat(35); return g; }, /listing.recv_a/);
  await refused((g) => { g.deposit_proof = "00".repeat(81); return g; }, /deposit_proof/);
  await refused((g) => { g.deposit_sats = g.terms.amount_b - 1; return g; }, /deposit_sats/);
  await refused((g) => { g.deposit_sats = 1.5e7 + 0.5; return g; }, /deposit_sats/);
  await refused((g) => { g.terms = null; return g; }, /terms/);
  await refused((g) => { g.terms = "x"; return g; }, /terms/);
  await refused((g) => { g.terms.chain_a = "xbt"; return g; }, /pair/);
  await refused((g) => { g.terms.chain_b = "ltc"; return g; }, /pair/);
  for (const field of ["amount_a", "amount_b", "fee_rate_a", "fee_rate_b"]) for (const v of [0, -5, 1.5, "7", null]) await refused((g) => { g.terms[field] = v; return g; }, /terms/);
  await refused((g) => { g.email = "a@b"; return g; }, /email/);
  await refused((g) => { g.email = `${"a".repeat(250)}@b.io`; return g; }, /email/);
  await refused((g) => { g.email = 7; return g; }, /email/);
  // What the caller sends beyond the known fields is not kept.
  const made = await handle(env, "POST", "/api/listings", { ...good, terms: { ...terms, service_fee: { ppm: 99, min_sats: 1, script: "00" }, extra: 1 }, funded: true, status: "open" }, ip(n++));
  const kept = await env.store.get("listing", made.id);
  assert.equal(kept.terms.service_fee, null);
  assert.equal(kept.terms.extra, undefined);
  assert.equal(kept.funded, false);
  assert.equal(kept.status, "unfunded");
  // Both pairs are accepted.
  const other = swap({ op: "seller_new", terms: { ...terms, chain_a: "xbt", chain_b: "btc", amount_a: 9_000_000, amount_b: 30_000 }, seed: key(22), recv_a: addr(1).script, refund_b: addr(2).script });
  await handle(env, "POST", "/api/listings", { ...good, terms: { ...terms, chain_a: "xbt", chain_b: "btc", amount_a: 9_000_000, amount_b: 30_000 }, listing: other.listing, deposit_pubkey: other.deposit_pubkey, deposit_proof: other.deposit_proof, proof_v: other.proof_v, deposit_sats: other.deposit_sats }, ip(n++));

  // A token is 32 to 128 characters; anything else is nobody.
  const id = made.id;
  for (const token of [null, "", "s".repeat(31), "s".repeat(129), 12345678901234567890123456789012n, SELLER_TOKEN + "x"]) {
    await assert.rejects(handle(env, "POST", `/api/listings/${id}/cancel`, {}, "t", token), (e) => e.status === 403, String(token).length + " characters");
  }
  const long = "L".repeat(128), short = "S".repeat(32);
  for (const [token, seed] of [[long, 23], [short, 24]]) {
    const s = swap({ op: "seller_new", terms, seed: key(seed), recv_a: addr(1).script, refund_b: addr(2).script });
    const { id: mine } = await handle(env, "POST", "/api/listings", { ...good, listing: s.listing, deposit_pubkey: s.deposit_pubkey, deposit_proof: s.deposit_proof, proof_v: s.proof_v, deposit_sats: s.deposit_sats, auth_hash: await sha(token) }, ip(n++));
    assert.deepEqual(await handle(env, "POST", `/api/listings/${mine}/cancel`, {}, "t", token), {});
  }

  // Paths and methods that are not the API's.
  for (const [method, path] of [["GET", "/api/nothing"], ["POST", "/api/health"], ["GET", "/api/refunds"], ["DELETE", "/api/listings"], ["GET", `/api/listings/${id}/take`], ["POST", `/api/listings/${id}`], ["POST", `/api/listings/${id}/unknown`], ["POST", `/api/listings/${id}/cancel/more`], ["GET", `/api/listings/${id}/swap/more`], ["GET", "/api/listings/ZZZ"], ["GET", `/api/listings/${id}0`]]) {
    await assert.rejects(handle(env, method, path, {}, "p", SELLER_TOKEN), (e) => e.status === 404, `${method} ${path}`);
  }
  assert.equal((await handle(env, "GET", `/api/listings/${id}`, null, "p")).id, id);
  assert.equal((await handle(env, "GET", `/api/listings/${id}/`, null, "p")).id, id, "a trailing slash is the same path");
});

test("the board, the health report and the rate limits", async () => {
  const env = world();
  assert.deepEqual(await get(env, "/api/health"), { now: env.clock, open: true, watch_age: null, watch: null });
  const { id } = await list(env, null);
  // (The worker writes each run's report where the health check reads it.)
  await env.store.put("meta", "watch", "last", { updated: env.clock, report: await watch(env) });
  env.clock += 90;
  const health = await get(env, "/api/health");
  assert.equal(health.watch_age, 90);
  assert.equal(health.watch.funded, 1);
  assert.deepEqual(health.watch.errors, []);
  env.open = 0;
  assert.equal((await get(env, "/api/health")).open, false);
  env.open = true;
  // A listing is on the board while it can still be held (until RESERVE_SECS before its end),
  // and the watchtower ends it when it expires.
  const { RESERVE_SECS } = await import("../src/api.mjs");
  const l = await env.store.get("listing", id);
  env.clock = l.expires - RESERVE_SECS;
  assert.equal((await get(env, "/api/listings")).listings.length, 1);
  env.clock = l.expires - 1;
  assert.equal((await get(env, "/api/listings")).listings.length, 0);
  await watch(env);
  assert.equal((await env.store.get("listing", id)).status, "open");
  env.clock = l.expires;
  assert.equal((await get(env, "/api/listings")).listings.length, 0);
  await watch(env);
  assert.equal((await env.store.get("listing", id)).status, "expired");
  // Reading is limited to 600 an hour from one address; listing to 10; taking to 20; leaving refunds to 10.
  const env2 = world();
  for (let i = 0; i < 600; i++) await handle(env2, "GET", "/api/listings", null, "reader");
  await assert.rejects(handle(env2, "GET", "/api/listings", null, "reader"), (e) => e.status === 429);
  await handle(env2, "GET", "/api/listings", null, "another");
  const seller = swap({ op: "seller_new", terms, seed: key(21), recv_a: addr(1).script, refund_b: addr(2).script });
  const body = { terms, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, proof_v: seller.proof_v, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN) };
  for (let i = 0; i < 10; i++) await handle(env2, "POST", "/api/listings", await listingBody(220 + i), "lister");
  await assert.rejects(handle(env2, "POST", "/api/listings", await listingBody(230), "lister"), (e) => e.status === 429);
  for (let i = 0; i < 20; i++) await handle(env2, "POST", "/api/listings/000000000000000000/take", {}, "taker").catch((e) => assert.equal(e.status, 404));
  await assert.rejects(handle(env2, "POST", "/api/listings/000000000000000000/take", {}, "taker"), (e) => e.status === 429);
  for (let i = 0; i < 10; i++) await handle(env2, "POST", "/api/refunds", {}, "refunder").catch((e) => assert.equal(e.status, 400));
  await assert.rejects(handle(env2, "POST", "/api/refunds", {}, "refunder"), (e) => e.status === 429);
  // The hour over, the count starts again.
  env2.clock += 3600;
  await handle(env2, "GET", "/api/listings", null, "reader");
});

test("the watchtower's notes, counts and housekeeping", async () => {
  const env = world();
  const { id, ladder } = await collected(env);
  assert.ok(ladder.length);
  // Notes are kept short and few: the last fifty, 200 characters each.
  for (let i = 0; i < 60; i++) { env.clock += 60; await watch(env); }
  const log = (await env.store.get("listing", id)).swap.log;
  assert.equal(log.length, 50);
  assert.ok(log.every((n) => n.what.length <= 200 && typeof n.at === "number"));
  assert.ok(log.at(-1).at > log[0].at, "the newest are the ones kept");
  // An explorer's long refusal is cut down in the note.
  env.chains.btc.broadcast = async () => ({ accepted: 0, errors: ["x".repeat(900)] });
  env.clock += 60;
  await watch(env);
  assert.equal((await env.store.get("listing", id)).swap.log.at(-1).what.length, 200);
  // The report counts what the run looked at and what it finished.
  const env2 = world();
  await list(env2, null, 61);
  await list(env2, null, 31);
  const c = await collected(env2);
  let report = await watch(env2);
  assert.equal(report.locked, 1);
  assert.equal(report.done, 0);
  assert.equal(report.funded, 2, "the two listings on the board; the one being swapped is no longer counted");
  confirm(env2.chains.btc, c.ladder[0].txid, 2);
  const runs = [await watch(env2), await watch(env2), await watch(env2)];
  assert.deepEqual(runs.map((r) => r.done), [1, 0, 0], "finished once");
  assert.deepEqual(runs.map((r) => r.locked), [1, 0, 0], "and not looked at again");
  assert.equal(runs.reduce((n, r) => n + r.refunds, 0), 1, "the buyer's refund is struck off once, when its lock is spent for good");
  // A chain that cannot be read is reported, shortly, and changes nothing.
  const env3 = world();
  const three = await list(env3, null);
  env3.chains.xbt.utxos = async () => { throw new Error("y".repeat(500)); };
  report = await watch(env3);
  assert.equal(report.errors.length, 1);
  assert.ok(report.errors[0].startsWith(`funds ${three.id}: yyy`) && report.errors[0].length <= 150);
  assert.equal((await env3.store.get("listing", three.id)).status, "open", "a listing whose funds could not be read stays where it was");
  assert.equal((await env3.store.get("listing", three.id)).funded, true);
  // Old rate-limit counters are cleared in the first minute of each hour, and only then.
  const env4 = world();
  let pruned = 0;
  env4.store.prune = async (now) => { pruned++; assert.equal(now, env4.clock); };
  for (const [second, expected] of [[0, 1], [59, 2], [60, 2], [1800, 2], [3599, 2]]) {
    env4.clock = Math.floor(NOW / 3600) * 3600 + 3600 + second;
    await watch(env4);
    assert.equal(pruned, expected, `at second ${second}`);
  }
});

test("a listing leaves the board when its deposit does, and its two-hour clock starts then", async () => {
  const env = world();
  const { UNFUNDED_TTL } = await import("../src/api.mjs");
  const { id, seller } = await list(env, null);
  env.clock += 10 * 3600; // long funded
  await watch(env);
  env.chains.xbt.coins.set(seller.deposit_address, []);
  env.clock += 60;
  await watch(env);
  let l = await env.store.get("listing", id);
  assert.equal(l.status, "unfunded");
  assert.equal(l.unfunded_since, env.clock);
  // Exactly two hours after the deposit left: still there. One second more: ended.
  env.clock = l.unfunded_since + UNFUNDED_TTL;
  await watch(env);
  assert.equal((await env.store.get("listing", id)).status, "unfunded");
  env.clock += 1;
  await watch(env);
  l = await env.store.get("listing", id);
  assert.equal(l.status, "expired");
  assert.equal(l.outcome, "never funded");
  // A new listing's clock runs from its making.
  const env2 = world();
  const two = await list(env2, "seller@example.org", 21, false);
  env2.clock += UNFUNDED_TTL;
  await watch(env2);
  assert.equal((await env2.store.get("listing", two.id)).status, "unfunded");
  assert.ok(await env2.store.get("email", two.id));
  env2.clock += 1;
  await watch(env2);
  assert.equal((await env2.store.get("listing", two.id)).status, "expired");
  assert.equal(await env2.store.get("email", two.id), null, "its email goes with it");
  // Funded in time: on the board, with no clock running.
  const env3 = world();
  const three = await list(env3, null, 21, false);
  env3.clock += UNFUNDED_TTL - 5;
  env3.chains.xbt.coins.set(three.seller.deposit_address, [{ txid: "dd".repeat(32), vout: 1, value: three.seller.deposit_sats - 1, confirmed: true }]);
  await watch(env3);
  assert.equal((await env3.store.get("listing", three.id)).status, "unfunded", "one satoshi short is not funded");
  env3.chains.xbt.coins.set(three.seller.deposit_address, [{ txid: "dd".repeat(32), vout: 1, value: three.seller.deposit_sats, confirmed: true }]);
  await watch(env3);
  env3.clock += 10 * UNFUNDED_TTL;
  await watch(env3);
  assert.equal((await env3.store.get("listing", three.id)).status, "open");
});

// ---- one listing, one swap: requests that come twice, late, or at the same moment

test("a listing changed by another request in between is not written over", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  const one = await takeIt(env, id, seller.listing, 22), two = await takeIt(env, id, seller.listing, 23);
  two.request.auth_hash = await sha("u".repeat(40));
  env.chains.btc.add(one.lockA.hex);
  env.chains.btc.add(two.lockA.hex);
  // Two buyers' takes arrive together: each reads the listing as open, then each writes.
  const results = await Promise.allSettled([post(env, `/api/listings/${id}/take`, one.request), post(env, `/api/listings/${id}/take`, two.request)]);
  const won = results.filter((r) => r.status === "fulfilled").length;
  assert.equal(won, 1, "exactly one take holds the listing");
  const lost = results.find((r) => r.status === "rejected").reason;
  assert.equal(lost.status, 409);
  const kept = await env.store.get("listing", id);
  const winner = results[0].status === "fulfilled" ? one : two;
  assert.equal(kept.swap.lock_a_txid, winner.lockA.txid, "and the listing holds the winner's take, whole");
  assert.equal(kept.swap.take.kt, winner.request.take.kt);
  // The same for a write that started from a stale read: refused, nothing changed.
  const env2 = world();
  const b = await list(env2, null);
  const realPut = env2.store.put.bind(env2.store);
  let raced = false;
  env2.store.put = async (kind, key, status, doc, from) => {
    if (kind === "listing" && status === "reserved" && !raced) { raced = true; await handle(env2, "POST", `/api/listings/${b.id}/cancel`, {}, "s", SELLER_TOKEN); }
    return realPut(kind, key, status, doc, from);
  };
  await assert.rejects(reserveAs(env2, b.id, await sha("a".repeat(40))), (e) => e.status === 409 && /changed meanwhile/.test(e.message));
  assert.equal((await env2.store.get("listing", b.id)).status, "cancelled");
});

test("a seller's lock is taken once; later reports, rejections and cancellations change nothing", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  const { lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  // Before any take: nothing to lock, nothing to reject.
  const visit0 = visitOf(seller, request.take, env.clock);
  await assert.rejects(post(env, `/api/listings/${id}/locked`, lockedBody(visit0), SELLER_TOKEN), (e) => e.status === 409);
  await assert.rejects(post(env, `/api/listings/${id}/reject`, {}, SELLER_TOKEN), (e) => e.status === 409);
  await post(env, `/api/listings/${id}/take`, request);
  await assert.rejects(post(env, `/api/listings/${id}/reject`, {}, TAKER_TOKEN), (e) => e.status === 403);
  await assert.rejects(post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN), (e) => e.status === 409, "a taken listing cannot be cancelled");
  await assert.rejects(post(env, `/api/listings/${id}/locked`, { locked: "x", finisher: visit0.finisher, refund_b_tx: visit0.refund_b_tx.hex }, SELLER_TOKEN), (e) => e.status === 400);
  await assert.rejects(post(env, `/api/listings/${id}/locked`, { locked: visit0.locked, finisher: 7, refund_b_tx: visit0.refund_b_tx.hex }, SELLER_TOKEN), (e) => e.status === 400);
  await assert.rejects(post(env, `/api/listings/${id}/locked`, { locked: visit0.locked, refund_b_tx: visit0.refund_b_tx.hex }, SELLER_TOKEN), (e) => e.status === 400);
  env.chains.xbt.add(visit0.lock_b_tx.hex);
  await post(env, `/api/listings/${id}/locked`, lockedBody(visit0), SELLER_TOKEN);
  const first = await env.store.get("listing", id);
  // A second lock for the same take (another device, a later clock): refused, the first stands.
  const again = swap({ op: "seller_lock", state: seller.state, take: request.take, utxos: [{ txid: "ee".repeat(32), vout: 0, value: seller.deposit_sats }], now: env.clock + 900 });
  await assert.rejects(post(env, `/api/listings/${id}/locked`, lockedBody(again), SELLER_TOKEN), (e) => e.status === 409);
  await assert.rejects(post(env, `/api/listings/${id}/reject`, {}, SELLER_TOKEN), (e) => e.status === 409, "a locked swap cannot be rejected");
  await assert.rejects(post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN), (e) => e.status === 409);
  const after = await env.store.get("listing", id);
  assert.equal(after.swap.lock_b_txid, first.swap.lock_b_txid);
  assert.deepEqual(after.swap.finisher, first.swap.finisher);
  assert.equal(after.status, "locked");
});

test("a rejected take leaves its refund on watch, and the seller is mailed once however often the listing is taken", async () => {
  const env = world();
  const { id, seller } = await list(env, "seller@example.org");
  const one = await takeIt(env, id, seller.listing, 22);
  env.chains.btc.add(one.lockA.hex);
  await post(env, `/api/listings/${id}/take`, one.request);
  assert.equal(env.mails.length, 1);
  // As if the take's refund had not been put on watch yet.
  const l = await env.store.get("listing", id);
  l.swap.refund_kept = false;
  await env.store.put("listing", id, "taken", l);
  for (const r of await env.store.list("refund", ["pending"])) await env.store.delete("refund", r.id);
  await post(env, `/api/listings/${id}/reject`, {}, SELLER_TOKEN);
  assert.equal((await env.store.list("refund", ["pending"])).length, 1, "the rejection put it there");
  const open = await env.store.get("listing", id);
  assert.equal(open.status, "open");
  assert.equal(open.swap, null);
  // Taken again by someone else: no second mail to the address the lister typed.
  const two = await takeIt(env, id, seller.listing, 23);
  two.request.auth_hash = await sha("u".repeat(40));
  env.chains.btc.add(two.lockA.hex);
  await post(env, `/api/listings/${id}/take`, two.request);
  assert.equal(env.mails.length, 1);
  assert.equal((await env.store.list("refund", ["pending"])).length, 2, "each buyer's refund is watched under its own record");
  // A listing made without an email mails nobody; a failing mail server stops nothing.
  const env2 = world();
  const quiet = await list(env2, null);
  const t = await takeIt(env2, quiet.id, quiet.seller.listing);
  env2.chains.btc.add(t.lockA.hex);
  await post(env2, `/api/listings/${quiet.id}/take`, t.request);
  assert.equal(env2.mails.length, 0);
  const env3 = world();
  env3.mail = async () => { throw new Error("smtp down"); };
  const loud = await list(env3, "seller@example.org");
  const t3 = await takeIt(env3, loud.id, loud.seller.listing);
  env3.chains.btc.add(t3.lockA.hex);
  assert.deepEqual(await post(env3, `/api/listings/${loud.id}/take`, { ...t3.request, email: "buyer@example.org" }), {});
  assert.equal((await env3.store.get("listing", loud.id)).status, "taken");
});

test("a refund is kept only for a confirmed payment on a chain that can be read", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  const { taker, lockA, request } = await takeIt(env, id, seller.listing);
  const body = { chain: "btc", lock_txid: lockA.txid, script: taker.lock_a_witness_script, kt: taker.kt, ks: taker.ks, refund_tx: request.refund_a_tx };
  env.chains.btc.add(lockA.hex, { confirmations: 0 });
  await assert.rejects(post(env, "/api/refunds", body), (e) => e.status === 425, "in a mempool is not confirmed");
  for (const chain of ["ltc", undefined, "BTC", ""]) await assert.rejects(post(env, "/api/refunds", { ...body, chain }), (e) => e.status === 400 && /chain/.test(e.message));
  const tx = env.chains.btc.tx;
  env.chains.btc.tx = async () => { throw new Error("no quorum"); };
  await assert.rejects(post(env, "/api/refunds", body), (e) => e.status === 503);
  await assert.rejects(post(env, `/api/listings/${id}/take`, request), (e) => e.status === 503, "nor is a take accepted while the chain cannot be read");
  assert.equal((await env.store.get("listing", id)).status, "open");
  env.chains.btc.tx = tx;
  confirm(env.chains.btc, lockA.txid, 1);
  await post(env, "/api/refunds", body);
  await post(env, "/api/refunds", body);
  assert.equal((await env.store.list("refund", ["pending"])).length, 1, "left twice, kept once");
  assert.ok(env.swap);
});

// ---- shapes and edges: every refusal is a plain "bad request", never a crash

test("misshapen requests are refused as bad requests, whatever their shape", async () => {
  const env = world();
  const seller = swap({ op: "seller_new", terms, seed: key(21), recv_a: addr(1).script, refund_b: addr(2).script });
  const good = { terms, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, proof_v: seller.proof_v, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN) };
  let n = 0;
  const bad400 = async (body, why) => assert.rejects(handle(env, "POST", "/api/listings", body, `shape-${n++}`), (e) => { assert.equal(e instanceof HttpError && e.status, 400, `${why}: ${e.message}`); return true; });
  // Things that are not strings where hex is wanted. (A list of hex digits has a length too.)
  for (const v of [null, undefined, 7, {}, ["a", "b"], Array.from({ length: 64 }, () => "a"), true]) {
    await bad400({ ...good, auth_hash: v }, "auth_hash");
    await bad400({ ...good, deposit_pubkey: v }, "deposit_pubkey");
    await bad400({ ...good, deposit_proof: v }, "deposit_proof");
    await bad400({ ...good, listing: { ...good.listing, ks: v } }, "ks");
    await bad400({ ...good, listing: { ...good.listing, recv_a: v } }, "recv_a");
  }
  for (const listing of [null, undefined, 5, "x", []]) await bad400({ ...good, listing }, "listing");
  for (const t of [undefined, 5, true, [], "terms"]) await bad400({ ...good, terms: t }, "terms");
  // Odd-length and over-long hex; the longest allowed is allowed.
  await bad400({ ...good, deposit_proof: "abc" }, "odd hex");
  await bad400({ ...good, deposit_proof: "ab".repeat(81) }, "81 bytes");
  await assert.rejects(handle(env, "POST", "/api/listings", { ...good, deposit_proof: "ab".repeat(80) }, `shape-${n++}`), (e) => e.status === 400 && /^listing: /.test(e.message), "80 bytes pass the shape check and fail the proof");
  await assert.rejects(handle(env, "POST", "/api/listings", { ...good, listing: { ...good.listing, recv_a: "00".repeat(34) } }, `shape-${n++}`), (e) => e.status === 400 && /^listing: /.test(e.message), "34 bytes of script pass the shape check");
  // A deposit that covers exactly what is sold is enough to list; an email of 254 characters is one.
  const exact = await handle(env, "POST", "/api/listings", { ...good, deposit_sats: terms.amount_b, email: `${"a".repeat(249)}@b.io` }, `shape-${n++}`);
  assert.equal((await env.store.get("listing", exact.id)).deposit_sats, terms.amount_b);
  assert.equal((await env.store.get("email", exact.id)).email.length, 254);
  // The listing's price is what is wanted per unit sold, and the public view carries no secrets.
  const view = await get(env, `/api/listings/${exact.id}`);
  assert.equal(view.price, terms.amount_a / terms.amount_b);
  // Unfunded, it also says when it ends if nothing arrives (2026-12-05); nothing else is added.
  assert.deepEqual(Object.keys(view).sort(), ["bot", "created", "deposit_proof", "deposit_pubkey", "deposit_sats", "deposit_script", "expires", "funded", "id", "listing", "price", "proof_v", "status", "terms", "unfunded_ends", "updated"]);
  assert.equal(view.unfunded_ends, view.created + 2 * 3600);
  assert.equal(view.expires - view.created, 30 * 24 * 3600);

  // Takes, lock reports and refunds of the wrong shape.
  const { id, seller: s2 } = await list(env, null, 31);
  const t = await takeIt(env, id, s2.listing);
  env.chains.btc.add(t.lockA.hex);
  for (const take of [null, undefined, 5, "x", true]) await assert.rejects(post(env, `/api/listings/${id}/take`, { ...t.request, take }), (e) => e.status === 400);
  for (const refund of [null, 5, "xyz", "ab".repeat(1001)]) await assert.rejects(post(env, `/api/listings/${id}/take`, { ...t.request, refund_a_tx: refund }), (e) => e.status === 400);
  for (const email of [5, {}, "nope", "a b@c.io"]) await assert.rejects(post(env, `/api/listings/${id}/take`, { ...t.request, email }), (e) => e.status === 400 && /email/.test(e.message));
  assert.equal((await env.store.get("listing", id)).status, "open", "none of these touched the listing");
  await post(env, `/api/listings/${id}/take`, t.request);
  const visit = visitOf(s2, t.request.take, env.clock);
  for (const [lk, f] of [[null, visit.finisher], [visit.locked, null], ["x", visit.finisher], [visit.locked, "x"], [5, 5], [undefined, undefined]]) {
    await assert.rejects(post(env, `/api/listings/${id}/locked`, { locked: lk, finisher: f, refund_b_tx: visit.refund_b_tx.hex }, SELLER_TOKEN), (e) => { assert.equal(e.status, 400, e.message); return true; });
  }
  assert.equal((await env.store.get("listing", id)).status, "taken");
  // Ids that are not ids.
  for (const bad of ["", "abc", "g".repeat(18), "0".repeat(17), "0".repeat(19), "A".repeat(18)]) await assert.rejects(get(env, `/api/listings/${bad || "%20"}`), (e) => e.status === 404);
});

test("holds and cancellations at their exact seconds", async () => {
  const env = world();
  const { id } = await list(env, null);
  const a = await sha("a".repeat(40));
  const held = await reserveAs(env, id, a);
  // The seller may cancel only once the hold, and the 45 minutes its holder may still take it
  // in, have run out (first live swap, 2026-12-04): not one second before.
  // A hold never extended, on a listing with life left, has the short grace (Mike, 2026-12-06).
  const { TAKE_GRACE, SHORT_GRACE, graceOf } = await import("../src/api.mjs");
  assert.equal(graceOf(await env.store.get("listing", id)), SHORT_GRACE);
  assert.ok(SHORT_GRACE < TAKE_GRACE);
  env.clock = held.reserved_until - 1;
  await assert.rejects(post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN), (e) => e.status === 409);
  env.clock = held.reserved_until + SHORT_GRACE - 1;
  await assert.rejects(post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN), (e) => e.status === 409);
  env.clock = held.reserved_until + SHORT_GRACE;
  assert.deepEqual(await post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN), {});
  // A take from someone else is let in from that same second.
  const env2 = world();
  const two = await list(env2, null);
  const h2 = await reserveAs(env2, two.id, a);
  const t = await takeIt(env2, two.id, two.seller.listing);
  t.request.auth_hash = await sha("u".repeat(40));
  env2.chains.btc.add(t.lockA.hex);
  env2.clock = h2.reserved_until - 1;
  await assert.rejects(post(env2, `/api/listings/${two.id}/take`, t.request), (e) => e.status === 409);
  env2.clock = h2.reserved_until;
  assert.deepEqual(await post(env2, `/api/listings/${two.id}/take`, t.request), {});
  // A first hold is never refused as "held recently": that is for a taker who let one lapse.
  const env3 = world();
  const three = await list(env3, null);
  const first = await reserveAs(env3, three.id, a);
  assert.ok(first.reserved_until);
  assert.equal((await env3.store.get("listing", three.id)).holds.takers[a].n, 1);
  // The list of who held it is kept to forty names.
  const env4 = world();
  const four = await list(env4, null);
  const l = await env4.store.get("listing", four.id);
  l.holds = { day: env4.clock, n: 0, takers: Object.fromEntries(Array.from({ length: 40 }, (_, i) => [`${i}`.padStart(64, "0"), { n: 1, last: 0 }])) };
  await env4.store.put("listing", four.id, "open", l);
  await reserveAs(env4, four.id, a);
  const takers = Object.keys((await env4.store.get("listing", four.id)).holds.takers);
  assert.equal(takers.length, 40);
  assert.ok(takers.includes(a) && !takers.includes("0".repeat(64)), "the oldest name made way");
});

test("a buyer who leaves no email leaves no record of one", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  const { lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  await post(env, `/api/listings/${id}/take`, request);
  assert.equal(await env.store.get("email", `${id}/taker`), null);
  assert.equal(await env.store.get("email", id), null);
  const visit = visitOf(seller, request.take, env.clock);
  env.chains.xbt.add(visit.lock_b_tx.hex);
  await post(env, `/api/listings/${id}/locked`, lockedBody(visit), SELLER_TOKEN);
  assert.equal(env.mails.length, 0);
});

// ---- a further pass over the survivors: exact messages, exact counts, exact keys

test("a listing that is taken says so, whatever old hold it carries", async () => {
  const env = world();
  const { MAX_BODY, UNFUNDED_TTL } = await import("../src/api.mjs");
  assert.equal(MAX_BODY, 65536);
  assert.equal(UNFUNDED_TTL, 7200);
  const { id, seller } = await list(env, null);
  const a = await sha(TAKER_TOKEN), b = await sha("b".repeat(40));
  const t = await takeIt(env, id, seller.listing);
  env.chains.btc.add(t.lockA.hex);
  const hold = await reserveAs(env, id, a);
  await post(env, `/api/listings/${id}/take`, t.request);
  // The record the take leaves: an empty log, the refund on watch under the payment's own key.
  const kept = await env.store.get("listing", id);
  assert.deepEqual(kept.swap.log, []);
  assert.deepEqual((await env.store.list("refund", ["pending"])).map((r) => r.id), [`${id}-${t.lockA.txid.slice(0, 24)}`]);
  // Long after that hold's time: the listing is taken, and every request is told exactly that.
  env.clock = hold.reserved_until + 3 * 3600;
  const is = (e) => e.status === 409 && e.message === "the listing is taken";
  await assert.rejects(post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN), is);
  await assert.rejects(reserveAs(env, id, a), is);
  await assert.rejects(reserveAs(env, id, b, "other"), is);
  const second = await takeIt(env, id, seller.listing, 23);
  second.request.auth_hash = b;
  env.chains.btc.add(second.lockA.hex);
  await assert.rejects(post(env, `/api/listings/${id}/take`, second.request), is);
  await assert.rejects(post(env, `/api/listings/${id}/take`, t.request), is, "nor is the same take taken twice");
  // Paths that are nearly right, on a listing that has a swap to show.
  for (const [method, path] of [["POST", `/api/listings/${id}/swap`], ["GET", `/api/listings/${id}/take`], ["GET", `/api/listings/${id}/locked`], ["GET", `/api/listings/${id}/swap/more`], ["GET", "/api/health/more"], ["POST", "/api/refunds/more"], ["GET", "/api/listings/more/than/three/parts"]]) {
    await assert.rejects(handle(env, method, path, {}, "p", SELLER_TOKEN), (e) => e.status === 404 && e.message === "not found", `${method} ${path}`);
  }
  assert.equal((await handle(env, "GET", `/api/listings/${id}/swap`, null, "p", SELLER_TOKEN)).you, "seller");
  // Rejected within the hold's time: the board shows it open at once, not "being taken".
  const env2 = world();
  const two = await list(env2, null);
  const t2 = await takeIt(env2, two.id, two.seller.listing);
  env2.chains.btc.add(t2.lockA.hex);
  await reserveAs(env2, two.id, a);
  await post(env2, `/api/listings/${two.id}/take`, t2.request);
  await post(env2, `/api/listings/${two.id}/reject`, {}, SELLER_TOKEN);
  assert.equal((await get(env2, "/api/listings")).listings[0].status, "open");
  // A refund left by hand is kept under its own transaction's id.
  const env3 = world();
  const three = await list(env3, null);
  const t3 = await takeIt(env3, three.id, three.seller.listing);
  env3.chains.btc.add(t3.lockA.hex);
  await post(env3, "/api/refunds", { chain: "btc", lock_txid: t3.lockA.txid, script: t3.taker.lock_a_witness_script, kt: t3.taker.kt, ks: t3.taker.ks, refund_tx: t3.request.refund_a_tx });
  assert.deepEqual((await env3.store.list("refund", ["pending"])).map((r) => r.id), [`x-${swap({ op: "txid", tx: t3.request.refund_a_tx }).txid.slice(0, 24)}`]);
});

test("the watchtower's report counts exactly what happened, and a confirmed payout is no error", async () => {
  const env = world();
  // One listing nobody funded, one funded.
  await list(env, null, 21, false);
  let report = await watch(env);
  assert.equal(report.funded, 0, "an unfunded listing is not counted as funded");
  await list(env, null, 31);
  assert.equal((await watch(env)).funded, 1);
  // A swap whose payout has one confirmation: looked at, not finished, no error, and its note says so.
  const env2 = world();
  const c = await collected(env2);
  confirm(env2.chains.btc, c.ladder[0].txid, 1);
  report = await watch(env2);
  assert.deepEqual(report.errors, []);
  assert.deepEqual([report.locked, report.done, report.refunds], [1, 0, 0], "a refund still on watch is not counted as struck off");
  assert.equal((await env2.store.get("listing", c.id)).swap.log.at(-1).what, "payout to the seller: 1 confirmations");
  assert.equal((await env2.store.list("refund", ["pending"])).length, 1);
});

// ---- every write of a listing is conditional on the state it was read in

// Runs `request` with a second request slipped in between its read and its write of the listing.
async function raced(env, kindOfWrite, between, request) {
  const put = env.store.put.bind(env.store);
  let done = false;
  env.store.put = async (kind, key, status, doc, from) => {
    if (kind === "listing" && status === kindOfWrite && !done) { done = true; await between(); }
    return put(kind, key, status, doc, from);
  };
  try { return await request(); } finally { env.store.put = put; }
}

test("cancel, lock report and reject each refuse to write over a listing that changed meanwhile", async () => {
  // Cancel, while a buyer's hold lands in between.
  let env = world();
  let { id, seller } = await list(env, "seller@example.org");
  const a = await sha("a".repeat(40));
  await assert.rejects(raced(env, "cancelled", () => reserveAs(env, id, a), () => post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN)), (e) => e.status === 409 && /changed meanwhile/.test(e.message));
  assert.equal((await env.store.get("listing", id)).status, "reserved", "the hold stands");
  assert.ok(await env.store.get("email", id), "and the seller's email is still there for the take that may follow");

  // A lock report, while the seller's other browser rejects the take.
  env = world();
  ({ id, seller } = await list(env, null));
  let t = await takeIt(env, id, seller.listing);
  env.chains.btc.add(t.lockA.hex);
  await post(env, `/api/listings/${id}/take`, t.request);
  let visit = visitOf(seller, t.request.take, env.clock);
  await assert.rejects(raced(env, "locked", () => post(env, `/api/listings/${id}/reject`, {}, SELLER_TOKEN), () => post(env, `/api/listings/${id}/locked`, lockedBody(visit), SELLER_TOKEN)), (e) => e.status === 409);
  let l = await env.store.get("listing", id);
  assert.equal(l.status, "open");
  assert.equal(l.swap, null, "no lock was written onto a listing that is open again");

  // A reject, while the seller's other browser reports its lock.
  env = world();
  ({ id, seller } = await list(env, null));
  t = await takeIt(env, id, seller.listing);
  env.chains.btc.add(t.lockA.hex);
  await post(env, `/api/listings/${id}/take`, t.request);
  visit = visitOf(seller, t.request.take, env.clock);
  await assert.rejects(raced(env, "open", () => post(env, `/api/listings/${id}/locked`, lockedBody(visit), SELLER_TOKEN), () => post(env, `/api/listings/${id}/reject`, {}, SELLER_TOKEN)), (e) => e.status === 409);
  l = await env.store.get("listing", id);
  assert.equal(l.status, "locked");
  assert.equal(l.swap.lock_b_txid, visit.lock_b_tx.txid, "the lock and its finisher are still there");
  assert.ok(l.swap.finisher);
});

test("a cancelled listing's email is deleted; each address has its own allowance", async () => {
  const env = world();
  const { id } = await list(env, "seller@example.org");
  assert.ok(await env.store.get("email", id));
  await post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN);
  assert.equal(await env.store.get("email", id), null);
  // One address using up its takes or refund requests does not use up another's, nor the other kind.
  const env2 = world();
  for (let i = 0; i < 20; i++) await handle(env2, "POST", "/api/listings/000000000000000000/take", {}, "one").catch(() => {});
  await assert.rejects(handle(env2, "POST", "/api/listings/000000000000000000/take", {}, "one"), (e) => e.status === 429);
  await assert.rejects(handle(env2, "POST", "/api/listings/000000000000000000/take", {}, "two"), (e) => e.status === 404);
  await assert.rejects(handle(env2, "POST", "/api/refunds", {}, "one"), (e) => e.status === 400, "takes used up; refund requests are counted apart");
  for (let i = 0; i < 9; i++) await handle(env2, "POST", "/api/refunds", {}, "one").catch(() => {});
  await assert.rejects(handle(env2, "POST", "/api/refunds", {}, "one"), (e) => e.status === 429);
  await assert.rejects(handle(env2, "POST", "/api/refunds", {}, "two"), (e) => e.status === 400);
});

test("a seller that declines signs the buyer's payment back; the buyer finds it and the listing reopens", async () => {
  const env = world();
  const { id, seller } = await list(env, "seller@example.org");
  const one = await takeIt(env, id, seller.listing, 22);
  env.chains.btc.add(one.lockA.hex);
  await post(env, `/api/listings/${id}/take`, { ...one.request, email: "buyer@example.org" });
  const declined = swap({ op: "seller_decline", state: seller.state, take: one.request.take });
  // Only the seller may decline, only while the listing is taken, and only with a real signature.
  await assert.rejects(post(env, `/api/listings/${id}/decline`, { cancel_sig: declined.cancel_sig }, TAKER_TOKEN), (e) => e.status === 403);
  const sig = declined.cancel_sig, at = sig.length - 12;
  const forged = sig.slice(0, at) + (sig[at] === "0" ? "1" : "0") + sig.slice(at + 1);
  await assert.rejects(post(env, `/api/listings/${id}/decline`, { cancel_sig: forged }, SELLER_TOKEN), (e) => e.status === 400);
  await assert.rejects(post(env, `/api/listings/${id}/decline`, { cancel_sig: "zz" }, SELLER_TOKEN), (e) => e.status === 400);
  assert.deepEqual(await post(env, `/api/listings/${id}/decline`, { cancel_sig: declined.cancel_sig }, SELLER_TOKEN), {});
  // The listing is open again, and the buyer is mailed once.
  const l = await env.store.get("listing", id);
  assert.equal(l.status, "open");
  assert.equal(l.swap, null);
  assert.equal(env.mails.filter((m) => m.to === "buyer@example.org").length, 1);
  assert.ok(!("declines" in (await get(env, `/api/listings/${id}`))), "nobody else sees it");
  // The buyer's page finds the signature, completes the cancel and gets the same transaction.
  const view = await get(env, `/api/listings/${id}/swap`, TAKER_TOKEN);
  assert.equal(view.status, "declined");
  const cancel = swap({ op: "taker_cancel", state: one.taker.state, lock_a_tx: one.lockA.hex, cancel_sig: view.cancel_sig });
  assert.equal(cancel.txid, view.cancel_txid);
  // A second decline of the same take is not possible: the listing is not taken any more.
  await assert.rejects(post(env, `/api/listings/${id}/decline`, { cancel_sig: declined.cancel_sig }, SELLER_TOKEN), (e) => e.status === 409);
  // The timed refund stays on watch; once the cancel is buried, the watchtower is done with it.
  assert.equal((await env.store.list("refund", ["pending"])).length, 1);
  env.chains.btc.add(cancel.hex, { confirmations: 2 });
  await watch(env);
  assert.equal((await env.store.list("refund", ["pending"])).length, 0, "a buried cancel ends the refund's watch");
  // Someone else can take the listing now, and the first buyer still finds its cancel.
  const two = await takeIt(env, id, seller.listing, 23);
  two.request.auth_hash = await sha("u".repeat(40));
  env.chains.btc.add(two.lockA.hex);
  await post(env, `/api/listings/${id}/take`, two.request);
  assert.equal((await get(env, `/api/listings/${id}/swap`, TAKER_TOKEN)).status, "declined");
  assert.equal((await get(env, `/api/listings/${id}/swap`, "u".repeat(40))).status, "taken");
});

test("while LazSwap is a beta a listing carries at most 0.03 SPM and 10 XBT", async () => {
  // The Worker passes the cap in every environment it builds.
  assert.match(readFileSync(new URL("../src/worker.mjs", import.meta.url), "utf8"), /\bcap: BETA_CAP,/);
  assert.deepEqual(BETA_CAP, { btc: 3_000_000, xbt: 1_000_000_000 });
  const env = { ...world(), cap: BETA_CAP };
  env.now = () => env.clock;
  const try_ = async (t) => {
    const seller = swap({ op: "seller_new", terms: t, seed: key(41), recv_a: addr(1).script, refund_b: addr(2).script });
    return post(env, "/api/listings", { terms: t, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, proof_v: seller.proof_v, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN) });
  };
  assert.ok((await try_({ ...terms, amount_a: 3_000_000, amount_b: 1_000_000_000 })).id, "exactly at both caps");
  await assert.rejects(try_({ ...terms, amount_a: 3_000_001 }), (e) => e.status === 400 && /0.03 SPM/.test(e.message));
  await assert.rejects(try_({ ...terms, amount_b: 1_000_000_001 }), (e) => e.status === 400 && /10 XBT/.test(e.message));
  await assert.rejects(try_({ ...terms, chain_a: "xbt", chain_b: "btc", amount_a: 9_000_000, amount_b: 3_000_001 }), (e) => e.status === 400 && /0.03 SPM/.test(e.message));
});

test("a declined payment can never be taken again, however many declines come after it", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  const one = await takeIt(env, id, seller.listing, 22);
  env.chains.btc.add(one.lockA.hex);
  await post(env, `/api/listings/${id}/take`, one.request);
  const declined = swap({ op: "seller_decline", state: seller.state, take: one.request.take });
  await post(env, `/api/listings/${id}/decline`, { cancel_sig: declined.cancel_sig }, SELLER_TOKEN);
  // The buyer, holding the cancel, offers the very same payment again: a seller page that has
  // forgotten the decline (another device, an older backup) must never be asked to lock for it.
  await assert.rejects(post(env, `/api/listings/${id}/take`, one.request), (e) => e.status === 409 && /declined/.test(e.message));
  // Nor after the listing's own list of declines has moved on past it.
  for (let n = 0; n < 21; n++) {
    const t = await takeIt(env, id, seller.listing, 100 + n);
    t.request.auth_hash = await sha(`v${n}`.padEnd(40, "x"));
    env.chains.btc.add(t.lockA.hex);
    // From many addresses, as an attacker would: one address may take 20 times an hour.
    await handle(env, "POST", `/api/listings/${id}/take`, t.request, `198.51.100.${n}`);
    const d = swap({ op: "seller_decline", state: seller.state, take: t.request.take });
    await post(env, `/api/listings/${id}/decline`, { cancel_sig: d.cancel_sig }, SELLER_TOKEN);
  }
  assert.ok(!(await env.store.get("listing", id)).declines.some((d) => d.lock_a_txid === swap({ op: "txid", tx: one.lockA.hex }).txid), "it has left the listing's list");
  await assert.rejects(handle(env, "POST", `/api/listings/${id}/take`, one.request, "203.0.113.9"), (e) => e.status === 409 && /declined/.test(e.message));
});

test("a payment that is already spent is never offered to a seller", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  const one = await takeIt(env, id, seller.listing, 22);
  env.chains.btc.add(one.lockA.hex);
  // The payment has gone back to the buyer already (here: a cancel the seller once signed).
  const sig = swap({ op: "seller_decline", state: seller.state, take: one.request.take }).cancel_sig;
  const cancel = swap({ op: "taker_cancel", state: one.taker.state, lock_a_tx: one.lockA.hex, cancel_sig: sig });
  env.chains.btc.add(cancel.hex);
  await assert.rejects(post(env, `/api/listings/${id}/take`, one.request), (e) => e.status === 409 && /already been spent/.test(e.message));
  assert.equal((await env.store.get("listing", id)).status, "open", "the listing is untouched");
});

test("one deposit backs one live listing at a time, even when two are made at once", async () => {
  const env = world();
  const body = await listingBody(81);
  const make = (ip) => handle(env, "POST", "/api/listings", body, ip);
  const { id } = await make("10.0.0.1");
  await assert.rejects(make("10.0.0.2"), (e) => e.status === 409 && e.message.includes(id));
  // Two at the same instant: one wins.
  const env2 = world();
  const both = await Promise.allSettled([handle(env2, "POST", "/api/listings", body, "a"), handle(env2, "POST", "/api/listings", body, "b")]);
  assert.equal(both.filter((r) => r.status === "fulfilled").length, 1);
  // Once the listing is over, its proof is spent (deep review, 2026-12-05): anyone can copy a proof
  // from the board, and it does not sign the terms. The deposit backs a new listing only under a
  // fresh swap key, which takes the deposit's own key to sign (the page's resize does this).
  await post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN);
  await assert.rejects(make("10.0.0.3"), (e) => e.status === 409 && /already backs listing/.test(e.message));
  await assert.rejects(handle(env, "POST", "/api/listings", { ...body, terms: { ...body.terms, amount_a: body.terms.amount_a + 1 }, auth_hash: await sha("thief") }, "10.0.0.5"), (e) => e.status === 400 || e.status === 409, "nor under other terms and another token");
});

test("with as many swaps in flight as the watchtower is asked to carry, new holds and takes wait", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  for (let n = 0; n < MAX_ACTIVE; n++) await env.store.put("listing", `busy${n}`, n % 2 ? "taken" : "locked", { updated: env.clock });
  await assert.rejects(reserveAs(env, id, await sha("q".repeat(40))), (e) => e.status === 503 && /busy/.test(e.message));
  const t = await takeIt(env, id, seller.listing);
  env.chains.btc.add(t.lockA.hex);
  await assert.rejects(post(env, `/api/listings/${id}/take`, t.request), (e) => e.status === 503);
  // One finishes: there is room again.
  await env.store.put("listing", "busy0", "done", { updated: env.clock });
  assert.ok((await reserveAs(env, id, await sha("q".repeat(40)))).reserved_until > env.clock);
});

test("the price route passes a sane market price on and refuses a broken one", async () => {
  const env = world();
  await assert.rejects(get(env, "/api/price"), (e) => e.status === 503);
  env.price = async () => ({ bid: 0.0028, ask: 0.0029, last: 0.00285, source: "test" });
  const p = await get(env, "/api/price");
  assert.equal(p.mid, 0.00285);
  assert.equal(p.last, 0.00285);
  for (const bad of [{ bid: 0, ask: 0.003 }, { bid: 0.003, ask: 0.002 }, { bid: NaN, ask: 0.003 }, { bid: 2, ask: 3 }]) {
    env.price = async () => bad;
    await assert.rejects(get(env, "/api/price"), (e) => e.status === 503);
  }
  env.price = async () => { throw new Error("down"); };
  await assert.rejects(get(env, "/api/price"), (e) => e.status === 503);
});

test("a short-lived listing: no hold keeps its price past its end, and only its last holder may take after it (bot audit H1)", async () => {
  const { MIN_TTL, RESERVE_SECS, TAKE_GRACE } = await import("../src/api.mjs");
  const env = world();
  const body = await listingBody(150);
  await assert.rejects(handle(env, "POST", "/api/listings", { ...body, ttl: MIN_TTL - 1 }, "a"), /ttl/);
  await assert.rejects(handle(env, "POST", "/api/listings", { ...body, ttl: 1.5 }, "a"), /ttl/);
  const s = swap({ op: "seller_new", terms, seed: key(150), recv_a: addr(1).script, refund_b: addr(2).script });
  const { id } = await handle(env, "POST", "/api/listings", { ...body, ttl: MIN_TTL }, "a");
  env.chains.xbt.coins.set(s.deposit_address, [{ txid: "dd".repeat(32), vout: 1, value: s.deposit_sats, confirmed: true }]);
  await watch(env);
  const l = await get(env, `/api/listings/${id}`);
  assert.equal(l.expires, env.clock + MIN_TTL);

  // A hold starts with room to spare; extending it near the end is refused, as is a fresh hold.
  const mine = await sha(TAKER_TOKEN), other = await sha("o".repeat(40));
  await post(env, `/api/listings/${id}/reserve`, { auth_hash: mine });
  env.clock = l.expires - RESERVE_SECS + 1;
  await assert.rejects(post(env, `/api/listings/${id}/reserve`, { auth_hash: mine }), /ends soon/);
  await assert.rejects(post(env, `/api/listings/${id}/reserve`, { auth_hash: other }), /ends soon|reserved/);

  // Past the end: a stranger may not take; the last holder may, within the grace.
  const { lockA, request } = await takeIt(env, id, l.listing);
  env.chains.btc.add(lockA.hex, { confirmations: 1 });
  env.clock = l.expires + 60;
  await watch(env);
  const strangerReq = { ...request, auth_hash: other };
  await assert.rejects(post(env, `/api/listings/${id}/take`, strangerReq), /expired/);
  assert.equal((await get(env, "/api/listings")).listings.length, 0, "an ended listing is off the board");
  env.clock = l.expires + TAKE_GRACE + 1;
  await assert.rejects(post(env, `/api/listings/${id}/take`, request), /expired/);
  env.clock = l.expires + TAKE_GRACE - 60;
  await post(env, `/api/listings/${id}/take`, request);
  assert.equal((await get(env, `/api/listings/${id}`)).status, "taken");
});

test("a listing nobody held ends at its end; one with a holder ends after the grace", async () => {
  const { MIN_TTL, TAKE_GRACE } = await import("../src/api.mjs");
  const env = world();
  const made = [];
  for (const seed of [160, 161]) {
    const s = swap({ op: "seller_new", terms, seed: key(seed), recv_a: addr(1).script, refund_b: addr(2).script });
    const { id } = await handle(env, "POST", "/api/listings", { ...(await listingBody(seed)), ttl: MIN_TTL }, "a");
    env.chains.xbt.coins.set(s.deposit_address, [{ txid: "dd".repeat(32), vout: 1, value: s.deposit_sats, confirmed: true }]);
    made.push(id);
  }
  await watch(env);
  await post(env, `/api/listings/${made[1]}/reserve`, { auth_hash: await sha(TAKER_TOKEN) });
  env.clock += MIN_TTL + 1;
  await watch(env);
  assert.equal((await get(env, `/api/listings/${made[0]}`)).status, "expired");
  assert.notEqual((await get(env, `/api/listings/${made[1]}`)).status, "expired");
  env.clock += TAKE_GRACE;
  await watch(env);
  assert.equal((await get(env, `/api/listings/${made[1]}`)).status, "expired");
});

test("an open listing too near its end to be held is not shown on the board", async () => {
  const { MIN_TTL, RESERVE_SECS } = await import("../src/api.mjs");
  const env = world();
  const s = swap({ op: "seller_new", terms, seed: key(170), recv_a: addr(1).script, refund_b: addr(2).script });
  const { id } = await handle(env, "POST", "/api/listings", { ...(await listingBody(170)), ttl: MIN_TTL }, "a");
  env.chains.xbt.coins.set(s.deposit_address, [{ txid: "dd".repeat(32), vout: 1, value: s.deposit_sats, confirmed: true }]);
  await watch(env);
  assert.equal((await get(env, "/api/listings")).listings.length, 1);
  env.clock += MIN_TTL - RESERVE_SECS + 1;
  assert.equal((await get(env, "/api/listings")).listings.length, 0);
  assert.equal((await get(env, `/api/listings/${id}`)).status, "open", "still open to its last holder's take");
});

test("the operator's rights hold only for the pinned wallets: several listings on one, up to a cap, even when raced", async () => {
  const { MAX_OPERATOR_LISTINGS } = await import("../src/api.mjs");
  const env = world();
  env.operatorHash = await sha("p".repeat(40));
  const OP = "p".repeat(40);
  // One wallet (seed 180) under listings of different sizes.
  const bodyFor = async (n, seed = 180) => {
    const t = { ...terms, amount_a: 30_000 + n, amount_b: 9_000_000 + n * 1000 };
    // The bot's wallet backs each listing under a fresh swap key (the same deposit key).
    const base = swap({ op: "seller_new", terms: { ...t, amount_b: 9_900_000 }, seed: key(seed), recv_a: addr(1).script, refund_b: addr(2).script });
    const s = seed === 181 ? swap({ op: "seller_relist", state: base.state, terms: t, seed: (70_000 + n).toString(16).padStart(64, "0"), recv_a: addr(1).script }) : swap({ op: "seller_new", terms: t, seed: key(seed), recv_a: addr(1).script, refund_b: addr(2).script });
    return { terms: t, listing: s.listing, deposit_pubkey: s.deposit_pubkey, deposit_proof: s.deposit_proof, proof_v: s.proof_v, deposit_sats: s.deposit_sats, auth_hash: await sha(SELLER_TOKEN + n), script: s.deposit_script };
  };
  // Not pinned: the code gives nothing, neither several listings nor more than ten an hour.
  await handle(env, "POST", "/api/listings", await bodyFor(0), "u", null, OP);
  await assert.rejects(handle(env, "POST", "/api/listings", await bodyFor(1), "u", null, OP), /already backs listing/);
  for (let i = 0; i < 8; i++) await handle(env, "POST", "/api/listings", await bodyFor(0, 200 + i), "u", null, OP);
  await assert.rejects(handle(env, "POST", "/api/listings", await bodyFor(0, 210), "u", null, OP), (e) => e.status === 429);
  // Pinned: 20 at once, and exactly the cap get through.
  env.operatorDeposits = [(await bodyFor(0, 181)).script];
  const asked = await Promise.allSettled(Array.from({ length: 20 }, async (_, n) => handle(env, "POST", "/api/listings", await bodyFor(n, 181), "v", null, OP)));
  const made = asked.filter((r) => r.status === "fulfilled").map((r) => r.value.id);
  assert.equal(made.length, MAX_OPERATOR_LISTINGS, asked.map((r) => r.reason?.message).join("; "));
  // Without the code the same wallet has no such rights.
  // Without the code the same wallet lists nothing at all (deep review, 2026-12-05).
  await assert.rejects(handle(env, "POST", "/api/listings", { ...(await bodyFor(50, 181)), id: "ab".repeat(9) }, "w", null, "q".repeat(40)), (e) => e.status === 403);
  await assert.rejects(handle(env, "POST", "/api/listings", await bodyFor(51, 181), "w"), (e) => e.status === 403);
  // A swap in progress still holds its place; an ended listing frees it.
  const l = await env.store.get("listing", made[0]);
  await env.store.put("listing", made[0], "locked", l);
  await assert.rejects(handle(env, "POST", "/api/listings", await bodyFor(60, 181), "v", null, OP), /already backs 8/);
  await env.store.put("listing", made[0], "done", l);
  await handle(env, "POST", "/api/listings", await bodyFor(61, 181), "v", null, OP);
});

test("the bot names its own listing, so a lost answer can be looked up; the name is used once", async () => {
  const env = world();
  env.operatorHash = await sha("p".repeat(40));
  const body = await listingBody(190), id = "0123456789abcdef01";
  env.operatorDeposits = [swap({ op: "seller_new", terms, seed: key(190), recv_a: addr(1).script, refund_b: addr(2).script }).deposit_script];
  assert.deepEqual(await handle(env, "POST", "/api/listings", { ...body, id }, "a", null, "p".repeat(40)), { id });
  await assert.rejects(handle(env, "POST", "/api/listings", { ...body, id }, "a", null, "p".repeat(40)), (e) => e.status === 409 && /already exists/.test(e.message));
  assert.equal((await get(env, `/api/listings/${id}`)).listing.ks, body.listing.ks);
  // Anyone else's choice of name is ignored.
  const other = await handle(env, "POST", "/api/listings", { ...(await listingBody(191)), id: "ff".repeat(9) }, "a");
  assert.notEqual(other.id, "ff".repeat(9));
});

test("only the operator can send an alert, and only a few a day", async () => {
  const env = world();
  env.operatorHash = await sha("p".repeat(40)); env.alertTo = "ops@example.org";
  const alert = (code, text = "x") => handle(env, "POST", "/api/operator/alert", { text }, "a", null, code);
  await assert.rejects(alert("q".repeat(40)), (e) => e.status === 404);
  await assert.rejects(alert("p".repeat(40), ""), /text/);
  for (let i = 0; i < 8; i++) await alert("p".repeat(40));
  await assert.rejects(alert("p".repeat(40)), (e) => e.status === 429);
  assert.equal(env.mails.length, 8);
  assert.equal(env.mails[0].to, "ops@example.org");
});

// ---- Replay and the emailed backup (Mike, 2026-12-04)

test("a Bitcoin payment that also exists on the XBT chain is not passed to the seller", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  const { lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  env.chains.xbt.add(lockA.hex); // the same payment, replayed on XBT
  await assert.rejects(post(env, `/api/listings/${id}/take`, request), (e) => e.status === 400 && /copied to the XBT chain/.test(e.message));
  assert.notEqual((await env.store.get("listing", id)).status, "taken");
});

test("the backup is relayed only encrypted, to a checked address, a few times", async () => {
  const env = world();
  const blob = `LAZSWAP-BACKUP-1:${"A".repeat(24)}:${"B".repeat(16)}:${"C".repeat(400)}`;
  await post(env, "/api/backup", { email: "me@example.org", backup: blob });
  assert.equal(env.mails.length, 1);
  assert.equal(env.mails[0].to, "me@example.org");
  assert.match(env.mails[0].text, /BEGIN LAZSWAP BACKUP/);
  assert.match(env.mails[0].text, /cannot read it/);
  // Anything that is not the encrypted form is refused: a plain backup never goes by email.
  await assert.rejects(post(env, "/api/backup", { email: "me@example.org", backup: JSON.stringify({ lazswap_backup: 1, records: [] }) }), /backup/);
  await assert.rejects(post(env, "/api/backup", { email: "not an address", backup: blob }), /email/);
  await assert.rejects(post(env, "/api/backup", { email: "me@example.org", backup: `LAZSWAP-BACKUP-1:A:B:${"C".repeat(50_000)}` }), /backup/);
  for (let i = 0; i < 5; i++) await post(env, "/api/backup", { email: "me@example.org", backup: blob }).catch(() => {});
  await assert.rejects(post(env, "/api/backup", { email: "me@example.org", backup: blob }), (e) => e.status === 429);
});

test("a hold used by a take that was then turned down does not keep the seller from cancelling", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  await reserveAs(env, id, await sha(TAKER_TOKEN));
  const { lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  await post(env, `/api/listings/${id}/take`, request);
  await post(env, `/api/listings/${id}/reject`, {}, SELLER_TOKEN);
  assert.equal((await env.store.get("listing", id)).status, "open");
  assert.deepEqual(await post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN), {}, "cancelled at once");
});

test("a Bitcoin payment spending a coin the XBT chain also has is refused, and an unreadable XBT chain refuses for now", async () => {
  const env = world();
  const { id, seller } = await list(env, null);
  const { lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  // Not copied itself, but the coin it spends ("cc…", from before the split) is on XBT too.
  env.chains.xbt.add(swap({ op: "pay", chain: "xbt", key: key(5), utxos: [{ txid: "ee".repeat(32), vout: 0, value: 60_000 }], dest: addr(9).script, amount: 50_000, fee_rate: 5000, change: addr(9).script }).hex);
  const parent = [...env.chains.xbt.txs.keys()][0];
  env.chains.xbt.txs.set("cc".repeat(32), env.chains.xbt.txs.get(parent));
  await assert.rejects(post(env, `/api/listings/${id}/take`, request), (e) => e.status === 400 && /copied to the XBT chain/.test(e.message));
  // The same coin, already moved on XBT in a buried block (its owner split their coins): the
  // payment can never be copied there, and the take goes through (a buyer's report, 2026-12-06:
  // refused although the coin had been moved on XBT weeks before).
  (env.chains.xbt.gone ||= new Set()).add(`${"cc".repeat(32)}:0`);
  await post(env, `/api/listings/${id}/take`, request);
  assert.equal((await get(env, `/api/listings/${id}`)).status, "taken");
  // XBT unreadable: not "no copy", a refusal for now.
  const env2 = world();
  const two = await list(env2, null);
  const t2 = await takeIt(env2, two.id, two.seller.listing);
  env2.chains.btc.add(t2.lockA.hex);
  env2.chains.xbt.tx = async () => { throw new Error("down"); };
  await assert.rejects(post(env2, `/api/listings/${two.id}/take`, t2.request), (e) => e.status === 503);
});

test("the price carries dollar values when the USD price can be had, and none when it cannot", async () => {
  const env = world();
  env.price = async () => ({ bid: 0.0027, ask: 0.0029, last: 0.0028, source: "NonKYC" });
  env.usd = async () => 50_000;
  const p = await get(env, "/api/price");
  assert.equal(p.btc_usd, 50_000);
  assert.ok(Math.abs(p.xbt_usd - 50_000 * 0.0028) < 1e-9);
  env.usd = async () => { throw new Error("down"); };
  const q = await get(env, "/api/price");
  assert.equal(q.btc_usd, null);
  assert.equal(q.xbt_usd, null);
  assert.equal(q.mid, 0.0028, "the market price still comes");
  env.usd = async () => 3; // nonsense is not shown
  assert.equal((await get(env, "/api/price")).btc_usd, null);
});

test("the board labels the Lazarus bot's own listings and leaves every other listing as it was", async () => {
  const env = world();
  const { id: other } = await list(env, null, 21);
  const before = await env.store.get("listing", other);
  // The bot's wallet is the deposit of a listing made from seed 31.
  const bot = swap({ op: "seller_new", terms, seed: key(31), recv_a: addr(1).script, refund_b: addr(2).script });
  env.operatorDeposits = [swap({ op: "address", address: bot.deposit_address, network: "main" }).script];
  env.operatorHash = await sha("p".repeat(40));
  const botBody = { terms, listing: bot.listing, deposit_pubkey: bot.deposit_pubkey, deposit_proof: bot.deposit_proof, proof_v: bot.proof_v, deposit_sats: bot.deposit_sats, auth_hash: await sha(SELLER_TOKEN) };
  // Its proof, copied from the board, lists nothing without the bot's own code (deep review, 2026-12-05).
  await assert.rejects(handle(env, "POST", "/api/listings", { ...botBody, terms: { ...terms, amount_a: terms.amount_a + 1 }, auth_hash: await sha("thief") }, "z"), (e) => e.status === 400 || e.status === 403); // the proof signs its terms: other terms fail it outright
  await assert.rejects(handle(env, "POST", "/api/listings", { ...botBody, auth_hash: await sha("thief") }, "z"), (e) => e.status === 403, "the same terms, without the bot's code");
  const { id: mine } = await handle(env, "POST", "/api/listings", botBody, "b", null, "p".repeat(40));
  env.chains.xbt.coins.set(bot.deposit_address, [{ txid: "ee".repeat(32), vout: 0, value: bot.deposit_sats, confirmed: true }]);
  await watch(env);
  const board = (await get(env, "/api/listings")).listings;
  assert.equal(board.find((l) => l.id === mine).bot, true);
  assert.equal(board.find((l) => l.id === other).bot, false);
  assert.equal((await get(env, `/api/listings/${mine}`)).bot, true);
  const bare = ({ rev, updated, ...rest }) => rest; // the watchtower's own look counts a revision
  assert.deepEqual(bare(await env.store.get("listing", other)), bare(before), "nothing stored changes");
});

test("the market view shows price history and finished swaps as amounts and times only", async () => {
  const env = world();
  env.candles = async () => ({ hours: [[1000, 0.0027], [4600, 0.0028], [8200, "x"], [9000, 2]], quarters: [[1000, 0.0027]], source: "NonKYC" });
  const { id } = await list(env, null, 21);
  const l = await env.store.get("listing", id);
  await env.store.put("listing", id, "done", { ...l, status: "done", outcome: "completed", updated: 5000 }, [l.status]);
  // A swap whose seller was refunded is "done" too, and was no trade.
  const { id: back } = await list(env, null, 22);
  const l2 = await env.store.get("listing", back);
  await env.store.put("listing", back, "done", { ...l2, status: "done", outcome: "seller refunded", updated: 6000 }, [l2.status]);
  // The Market view reads small trade records; swaps completed before those existed are entered
  // once by the watchtower (deep review, 2026-12-05).
  assert.equal((await get(env, "/api/market")).swaps.length, 0);
  await env.store.delete("meta", "trades-backfilled"); // as on the first run after this change
  await watch(env);
  assert.deepEqual(Object.keys(await env.store.get("trade", id)).sort(), ["btc", "id", "kind", "sold", "status", "updated", "xbt"], "amounts and a time, nothing else");
  const m = await get(env, "/api/market");
  assert.deepEqual(m.prices.hours, [[1000, 0.0027], [4600, 0.0028]], "bad points are left out");
  assert.equal(m.swaps.length, 1);
  assert.deepEqual(Object.keys(m.swaps[0]).sort(), ["at", "btc", "sold", "xbt"], "no ids, no addresses");
  assert.equal(m.swaps[0].at, 5000);
  // No price history: the swaps are still shown.
  env.candles = async () => { throw new Error("down"); };
  const n = await get(env, "/api/market");
  assert.equal(n.prices, null);
  assert.equal(n.swaps.length, 1);
});

test("the no-JavaScript listings page escapes what it shows and labels the bot", () => {
  const l = (o) => ({ id: "x", status: "open", funded: true, bot: false, terms: { chain_a: "btc", chain_b: "xbt", amount_a: 140_000, amount_b: 50_000_000 }, ...o });
  const html = boardHtml({ listings: [l({ bot: true }), l({ status: "reserved", terms: { chain_a: "xbt", chain_b: "btc", amount_a: 289_800_000, amount_b: 800_000 } })], price: { mid: 0.0028, btc_usd: 90_000, xbt_usd: 252 } });
  assert.match(html, /Lazarus bot/);
  assert.match(html, /Trader/);
  assert.match(html, /being taken/);
  assert.match(html, /1 SPM = 357\.1 XBT/);
  assert.doesNotMatch(html, /<script|\son[a-z]+=/i, "no script, no handlers");
  // Nothing from a listing reaches the page unescaped.
  const evil = boardHtml({ listings: [l({ terms: { chain_a: "<b>", chain_b: "xbt", amount_a: "<img src=x onerror=1>", amount_b: 1 } })], price: null });
  assert.doesNotMatch(evil, /<img|<b>/);
  assert.match(evil, /No market price right now/);
  const zh = boardHtml({ listings: [], price: null, zh: true });
  assert.match(zh, /lang="zh-CN"/);
  assert.match(zh, /暂时没有挂单/);
});

test("a listing whose deposit is already confirmed goes on the board when it is made (note 11)", async () => {
  const env = world();
  const make = (seed) => {
    const seller = swap({ op: "seller_new", terms, seed: key(seed), recv_a: addr(1).script, refund_b: addr(2).script });
    return { seller, post: async () => (await handle(env, "POST", "/api/listings", { terms, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, proof_v: seller.proof_v, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN) })).id };
  };
  // Funded and confirmed before it is listed: open at once, no watchtower run.
  const a = make(51);
  env.chains.xbt.coins.set(a.seller.deposit_address, [{ txid: "d1".repeat(32), vout: 0, value: a.seller.deposit_sats, confirmed: true }]);
  const ida = await a.post();
  assert.equal((await env.store.get("listing", ida)).status, "open");
  assert.ok((await get(env, "/api/listings")).listings.some((l) => l.id === ida));
  // Only unconfirmed coins, or too few: unfunded until the watchtower sees enough confirmed.
  const b = make(52);
  env.chains.xbt.coins.set(b.seller.deposit_address, [{ txid: "d2".repeat(32), vout: 0, value: b.seller.deposit_sats, confirmed: false }]);
  assert.equal((await env.store.get("listing", await b.post())).status, "unfunded");
  const c = make(53);
  env.chains.xbt.coins.set(c.seller.deposit_address, [{ txid: "d3".repeat(32), vout: 0, value: c.seller.deposit_sats - 1, confirmed: true }]);
  assert.equal((await env.store.get("listing", await c.post())).status, "unfunded");
  // The chain cannot be read: the listing is still made, unfunded.
  const d = make(54);
  const utxos = env.chains.xbt.utxos;
  env.chains.xbt.utxos = async () => { throw new Error("explorer down"); };
  const idd = await d.post();
  env.chains.xbt.utxos = utxos;
  assert.equal((await env.store.get("listing", idd)).status, "unfunded");
});

test("a deposit holding at least half its amount waits a day for the rest, not two hours (2026-12-05)", async () => {
  const { UNFUNDED_TTL, PART_FUNDED_TTL } = await import("../src/api.mjs");
  const at = (env, seller, value, confirmed = true) => env.chains.xbt.coins.set(seller.deposit_address, value ? [{ txid: "e1".repeat(32), vout: 0, value, confirmed }] : []);
  // Short by the wallet's fee: still unfunded after two hours, but kept.
  const env = world();
  const { id, seller } = await list(env, null, 21, false);
  at(env, seller, seller.deposit_sats - 575);
  env.clock += UNFUNDED_TTL + 60;
  await watch(env);
  assert.equal((await env.store.get("listing", id)).status, "unfunded");
  // Only the 575 that is missing: still short, because the second coin pays its own input fee
  // (68 vB at the listing's rate), or the lock would fail.
  const { depositCoins } = await import("../../web/chain.mjs");
  const first = { txid: "e1".repeat(32), vout: 0, value: seller.deposit_sats - 575, confirmed: true };
  env.chains.xbt.coins.set(seller.deposit_address, [first, { txid: "e2".repeat(32), vout: 0, value: 1000, confirmed: true }]);
  const need = depositCoins([first], seller.deposit_sats, terms.fee_rate_b).missing;
  assert.equal(need, Math.max(1000, 575 + Math.ceil((68 * terms.fee_rate_b) / 1000)), "the 575, the second coin's input fee, and at least the 1,000-sat floor");
  if (need > 1000) {
    await watch(env);
    assert.equal((await env.store.get("listing", id)).status, "unfunded");
  }
  // The rest with its fee arrives: on the board.
  env.chains.xbt.coins.set(seller.deposit_address, [first, { txid: "e2".repeat(32), vout: 0, value: Math.max(need, 1000), confirmed: true }]);
  await watch(env);
  assert.equal((await env.store.get("listing", id)).status, "open");
  // Never topped up: ends after the day.
  const env2 = world();
  const two = await list(env2, null, 21, false);
  at(env2, two.seller, Math.ceil(two.seller.deposit_sats / 2));
  env2.clock += PART_FUNDED_TTL;
  await watch(env2);
  assert.equal((await env2.store.get("listing", two.id)).status, "unfunded");
  env2.clock += 1;
  await watch(env2);
  assert.equal((await env2.store.get("listing", two.id)).status, "expired");
  // Half, but unconfirmed: cheap to send and to replace, so only the two hours (review 43).
  const env4 = world();
  const four = await list(env4, null, 21, false);
  at(env4, four.seller, four.seller.deposit_sats, false);
  env4.clock += UNFUNDED_TTL + 1;
  await watch(env4);
  assert.equal((await env4.store.get("listing", four.id)).status, "expired");
  // A chain read that fails ends nothing: the half-funded listing is still there after two hours
  // of failed reads, and the day applies again once the chain answers (review 43).
  const env5 = world();
  const five = await list(env5, null, 21, false);
  at(env5, five.seller, Math.ceil(five.seller.deposit_sats / 2));
  await watch(env5);
  const utxos = env5.chains.xbt.utxos;
  env5.chains.xbt.utxos = async () => { throw new Error("explorer down"); };
  env5.clock += UNFUNDED_TTL + 60;
  await watch(env5);
  assert.equal((await env5.store.get("listing", five.id)).status, "unfunded");
  env5.chains.xbt.utxos = utxos;
  await watch(env5);
  assert.equal((await env5.store.get("listing", five.id)).status, "unfunded");
  // Under half: the two hours as before.
  const env3 = world();
  const three = await list(env3, null, 21, false);
  at(env3, three.seller, Math.floor(three.seller.deposit_sats / 2) - 1);
  env3.clock += UNFUNDED_TTL + 1;
  await watch(env3);
  assert.equal((await env3.store.get("listing", three.id)).status, "expired");
});

test("a deposit in several coins is funded only when it also covers each extra coin's input fee (2026-12-05)", async () => {
  const { depositCoins, depositNeed, INPUT_VB } = await import("../../web/chain.mjs");
  const rate = 16_000, ds = 928_648, fee = Math.ceil((INPUT_VB * rate) / 1000);
  const c = (value, n = 1, confirmed = true) => ({ txid: n.toString(16).padStart(64, "0"), vout: 0, value, confirmed });
  // The live case: 925,625 and a top-up of exactly the 3,023 missing: not enough for two inputs.
  assert.equal(depositCoins([c(925_625, 1), c(3_023, 2)], ds, rate).ok, false);
  assert.equal(depositCoins([c(925_625, 1)], ds, rate).missing, 3_023 + fee);
  assert.equal(depositCoins([c(925_625, 1), c(3_023 + fee, 2)], ds, rate).ok, true);
  assert.equal(depositNeed(ds, rate, 3), ds + 2 * fee);
  // One coin of the full amount: as before.
  assert.equal(depositCoins([c(ds, 1)], ds, rate).ok, true);
  // Unconfirmed coins and dust are not counted; dust cannot make a funded deposit unfunded.
  assert.equal(depositCoins([c(ds, 1, false)], ds, rate).ok, false);
  const dusted = depositCoins([c(ds, 1), c(999, 2), c(fee, 3)], ds, rate);
  assert.equal(dusted.ok, true);
  assert.equal(dusted.coins.length, 1);
  // At most 20 coins, the largest.
  const many = Array.from({ length: 25 }, (_, i) => c(100_000 + i, i + 1));
  assert.equal(depositCoins(many, 1_000_000, rate).coins.length, 20);
  assert.equal(depositCoins(many, 1_000_000, rate).coins[0].value, 100_024);
});

test("at twenty coins a top-up is priced to take the smallest one's place (review 44, Kimi)", async () => {
  const { depositCoins, depositNeed } = await import("../../web/chain.mjs");
  const rate = 16_000, ds = 2_000_000;
  const c = (value, n) => ({ txid: n.toString(16).padStart(64, "0"), vout: 0, value, confirmed: true });
  const twenty = Array.from({ length: 20 }, (_, i) => c(90_000, i + 1));
  const r = depositCoins(twenty, ds, rate);
  assert.equal(r.ok, false);
  assert.equal(r.missing, depositNeed(ds, rate, 20) - (r.sum - 90_000), "the new coin replaces a 90,000 one");
  // Too small to be chosen: nothing changes.
  assert.equal(depositCoins([...twenty, c(90_000, 99)], ds, rate).ok, false);
  // Chosen, in place of a smaller one, but not enough.
  assert.equal(depositCoins([...twenty, c(r.missing - 1, 99)], ds, rate).ok, false);
  // Exactly what was asked: funded, still twenty coins.
  const done = depositCoins([...twenty, c(r.missing, 99)], ds, rate);
  assert.equal(done.ok, true);
  assert.equal(done.coins.length, 20);
});

test("a seller whose deposit is confirmed but short is mailed once, after ten minutes, and the taken mail still comes (2026-12-05)", async () => {
  const env = world();
  const { id, seller } = await list(env, "seller@example.org", 21, false);
  env.chains.xbt.coins.set(seller.deposit_address, [{ txid: "f1".repeat(32), vout: 0, value: seller.deposit_sats - 575, confirmed: true }]);
  await watch(env);
  assert.equal(env.mails.length, 0, "not at once: a seller on the page has it resized first");
  env.clock += 599;
  await watch(env);
  assert.equal(env.mails.length, 0);
  env.clock += 1;
  await watch(env);
  assert.equal(env.mails.length, 1);
  assert.equal(env.mails[0].to, "seller@example.org");
  assert.equal(env.mails[0].subject, "Your LazSwap listing needs one more step");
  assert.match(env.mails[0].text, /a little short/);
  assert.match(env.mails[0].text, /the listing ends at \d{4}-\d\d-\d\d \d\d:\d\d UTC/);
  env.clock += 3600;
  await watch(env);
  assert.equal(env.mails.length, 1, "once, ever");
  // The "taken" mail is kept apart: it still goes when a buyer pays.
  const e = await env.store.get("email", id);
  assert.ok(e.short_sent && !e.sent);
  // No address given: nothing is sent.
  const env2 = world();
  const two = await list(env2, null, 21, false);
  env2.chains.xbt.coins.set(two.seller.deposit_address, [{ txid: "f2".repeat(32), vout: 0, value: two.seller.deposit_sats - 575, confirmed: true }]);
  await watch(env2);
  env2.clock += 601;
  await watch(env2);
  assert.equal(env2.mails.length, 0);
});

test("an unfunded listing's end is whichever comes first: the deposit rule or the listing's own end (review 46, Kimi)", async () => {
  const { unfundedEnds, UNFUNDED_TTL, PART_FUNDED_TTL, TAKE_GRACE } = await import("../src/api.mjs");
  const base = { created: 1000, deposit_sats: 100_000 };
  assert.equal(unfundedEnds({ ...base, expires: 1000 + 30 * 86_400 }), 1000 + UNFUNDED_TTL);
  assert.equal(unfundedEnds({ ...base, expires: 1000 + 30 * 86_400, deposit_seen: 50_000 }), 1000 + PART_FUNDED_TTL);
  // A listing made to last an hour ends at its hour, whatever the deposit rule says.
  assert.equal(unfundedEnds({ ...base, expires: 1000 + 3600, deposit_seen: 50_000 }), 1000 + 3600);
  assert.equal(unfundedEnds({ ...base, expires: 1000 + 3600, reserved_by: "x" }), 1000 + 3600 + TAKE_GRACE);
});

test("a rejected buyer's address is forgotten", async () => {
  // Deep review, 2026-12-05.
  const env = world();
  const { id } = await list(env, null, 21);
  await env.store.put("email", `${id}/taker`, "kept", { updated: env.clock, email: "first@example.org" });
  const l = await env.store.get("listing", id);
  await env.store.put("listing", id, "taken", { ...l, status: "taken", swap: { refund_kept: true, refund_a_time: env.clock + 86400, log: [] } });
  await post(env, `/api/listings/${id}/reject`, {}, SELLER_TOKEN);
  assert.equal(await env.store.get("email", `${id}/taker`), null, "the next buyer's lock is not mailed to the first");
});

test("a listing that could not be made can be posted again after the grace; a retry after the listing ended is told its id", async () => {
  // Review 54 (both reviewers).
  const env = world();
  const { MAX_UNFUNDED } = await import("../src/api.mjs");
  const body = await listingBody(90);
  // The listing write fails once (as when the unfunded cap fills between the check and the write).
  const claim = env.store.claim.bind(env.store);
  let failed = false;
  env.store.claim = async (kind, ...rest) => { if (kind === "listing" && !failed) { failed = true; return false; } return claim(kind, ...rest); };
  await assert.rejects(handle(env, "POST", "/api/listings", body, "a"), (e) => e.status === 429);
  // Nothing is undone at once (no delete can race another request's listing); the same proof
  // posts again after the grace, taking the key and the place over.
  await assert.rejects(handle(env, "POST", "/api/listings", body, "a"), (e) => e.status === 409 && /another request/.test(e.message));
  env.clock += 61;
  const { id } = await handle(env, "POST", "/api/listings", body, "a");
  assert.equal((await env.store.get("ks", body.listing.ks)).status, id);
  assert.ok(MAX_UNFUNDED > 0 && id);
  // Ended, then posted again (an answer lost long ago): the id comes back, and no second listing.
  await post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN);
  await assert.rejects(handle(env, "POST", "/api/listings", body, "a"), (e) => e.status === 409 && e.message.includes(id));
});

test("a key left without its listing by a crash is taken over by the retry, once no request could still be writing it", async () => {
  // Review 54c.
  const env = world();
  const body = await listingBody(91);
  await env.store.claim("ks", body.listing.ks, "aa".repeat(9), { updated: env.clock });
  await assert.rejects(handle(env, "POST", "/api/listings", body, "a"), (e) => e.status === 409 && /another request/.test(e.message));
  env.clock += 600;
  const { id } = await handle(env, "POST", "/api/listings", body, "a");
  assert.equal((await env.store.get("ks", body.listing.ks)).status, id);
  await assert.rejects(handle(env, "POST", "/api/listings", { ...body, auth_hash: await sha("thief") }, "b"), (e) => e.status === 409 && e.message.includes(id), "and then it is a used key like any other");
});

test("two posts of one named bot listing at once: the one that loses leaves the winner's key and place alone", async () => {
  // Review 54e (both reviewers).
  const env = world();
  env.operatorHash = await sha("p".repeat(40));
  const body = await listingBody(192), id = "0123456789abcdef02";
  const script = swap({ op: "seller_new", terms, seed: key(192), recv_a: addr(1).script, refund_b: addr(2).script }).deposit_script;
  env.operatorDeposits = [script];
  const post2 = () => handle(env, "POST", "/api/listings", { ...body, id }, "a", null, "p".repeat(40));
  const both = await Promise.allSettled([post2(), post2()]);
  assert.equal(both.filter((r) => r.status === "fulfilled").length, 1, both.map((r) => r.reason?.message).join("; "));
  assert.equal((await env.store.get("ks", body.listing.ks))?.status, id, "the key still names the listing");
  assert.ok((await env.store.get("listing", id)));
  const places = [];
  for (let n = 0; n < 8; n++) { const d = await env.store.get("deposit", `${script}/${n}`); if (d) places.push(d.status); }
  assert.ok(places.includes(id), "the listing keeps a place");
  // And the proof cannot open a second listing under another name.
  await assert.rejects(handle(env, "POST", "/api/listings", { ...body, id: "0123456789abcdef03" }, "a", null, "p".repeat(40)), (e) => e.status === 409 && e.message.includes(id));
});

test("two holds at once: one buyer gets the listing, the other is told to try again", async () => {
  // Deep review, 2026-12-05: both were answered with a hold, and both would have paid.
  const env = world();
  const { id } = await list(env, null, 21);
  const hold = async (who) => post(env, `/api/listings/${id}/reserve`, { auth_hash: await sha(who) });
  const both = await Promise.allSettled([hold("one"), hold("two")]);
  assert.equal(both.filter((r) => r.status === "fulfilled").length, 1, both.map((r) => r.reason?.message).join("; "));
  assert.ok(both.some((r) => r.status === "rejected" && r.reason.status === 409));
  // A write made from an older copy does not land over a newer one of the same status.
  const stale = await env.store.get("listing", id);
  assert.equal(await env.store.put("listing", id, "reserved", { ...stale, reserved_by: "x" }, ["reserved"], null, (stale.rev || 0) - 1), false);
  assert.equal(await env.store.put("listing", id, "reserved", stale, ["reserved"], null, stale.rev || 0), true);
});

test("mail to one address is capped a day, whatever asks for it", async () => {
  // Deep review, 2026-12-05.
  const { MAIL_PER_ADDRESS } = await import("../src/api.mjs");
  const env = world();
  const sent = [];
  env.mail = async (to) => { sent.push(to); };
  const blob = "LAZSWAP-BACKUP-1:QUJD:QUJD:QUJD";
  let refused = 0;
  for (let i = 0; i < MAIL_PER_ADDRESS + 3; i++) {
    env.clock += 1;
    await handle(env, "POST", "/api/backup", { email: `Victim+${i}@example.org`, backup: blob }, `ip${i}`).catch((e) => { if (e.status === 429) refused++; else throw e; });
  }
  assert.ok(sent.length <= MAIL_PER_ADDRESS, `${sent.length} sent`);
  assert.ok(refused >= 3);
});

test("limits count an IPv6 address by its /56, written out in full", async () => {
  const { ipKey } = await import("../src/api.mjs");
  assert.equal(ipKey("203.0.113.9"), "203.0.113.9");
  assert.equal(ipKey("2001:db8::1:2:3:4"), ipKey("2001:db8:0:0:9:9:9:9"), "host bits are not in the key");
  assert.equal(ipKey("2001:db8:aa:bb12:1::1"), ipKey("2001:db8:aa:bbff::7"), "one /56");
  assert.notEqual(ipKey("2001:db8:aa:bb12::1"), ipKey("2001:db8:aa:cc12::1"));
});

test("one address holds one listing at a time", async () => {
  // Deep review, 2026-12-05.
  const env = world();
  const one = await list(env, null, 21), two = await list(env, null, 22);
  const hold = async (id, who, ip) => handle(env, "POST", `/api/listings/${id}/reserve`, { auth_hash: await sha(who) }, ip);
  await hold(one.id, "a", "1.1.1.1");
  await assert.rejects(hold(two.id, "b", "1.1.1.1"), (e) => e.status === 429 && /another listing/.test(e.message));
  await hold(two.id, "c", "2.2.2.2");
  await hold(one.id, "a", "1.1.1.1"); // its own, again
  // The hold has run out, but its listing still cannot be cancelled for the grace after it: the
  // address waits that long too (review 57c).
  env.clock += 21 * 60;
  await assert.rejects(hold(two.id, "d", "1.1.1.1"), (e) => e.status === 429);
  env.clock += 46 * 60;
  await hold(two.id, "d", "1.1.1.1");
});

test("two holds of different listings at once from one address: one gets its listing", async () => {
  // Review 57 (both reviewers).
  const env = world();
  const one = await list(env, null, 21), two = await list(env, null, 22);
  const hold = async (id, who) => handle(env, "POST", `/api/listings/${id}/reserve`, { auth_hash: await sha(who) }, "9.9.9.9");
  const both = await Promise.allSettled([hold(one.id, "a"), hold(two.id, "b")]);
  assert.equal(both.filter((r) => r.status === "fulfilled").length, 1, both.map((r) => r.reason?.message).join("; "));
  const held = [await env.store.get("listing", one.id), await env.store.get("listing", two.id)].filter((l) => l.status === "reserved");
  assert.equal(held.length, 1);
  // A hold that the listing refused gives the address's place back.
  const env2 = world();
  const x = await list(env2, null, 21), y = await list(env2, null, 22);
  await handle(env2, "POST", `/api/listings/${x.id}/reserve`, { auth_hash: await sha("first") }, "1.1.1.1");
  await assert.rejects(handle(env2, "POST", `/api/listings/${x.id}/reserve`, { auth_hash: await sha("second") }, "2.2.2.2"), (e) => e.status === 409);
  await handle(env2, "POST", `/api/listings/${y.id}/reserve`, { auth_hash: await sha("second") }, "2.2.2.2");
});

test("a hold tried again and refused keeps the address's place for the first hold's grace", async () => {
  // Review 57e.
  const env = world();
  const one = await list(env, null, 21), two = await list(env, null, 22);
  const hold = async (id, who, ip) => handle(env, "POST", `/api/listings/${id}/reserve`, { auth_hash: await sha(who) }, ip);
  await hold(one.id, "a", "1.1.1.1");
  env.clock += 21 * 60; // the hold is over; the listing's grace is not
  await hold(one.id, "z", "3.3.3.3"); // someone else holds it now
  await assert.rejects(hold(one.id, "a", "1.1.1.1"), (e) => e.status === 409);
  await assert.rejects(hold(two.id, "a2", "1.1.1.1"), (e) => e.status === 429, "still within the first hold's grace");
});

test("the grace after a hold: short if it could have been extended and was not, long if it was extended or could not be", async () => {
  // Mike, 2026-12-06.
  const { TAKE_GRACE, SHORT_GRACE, RESERVE_SECS, graceOf } = await import("../src/api.mjs");
  const env = world();
  const { id } = await list(env, null, 21);
  const hold = async (i, who, ip) => handle(env, "POST", `/api/listings/${i}/reserve`, { auth_hash: await sha(who) }, ip);
  await hold(id, "a", "1.1.1.1");
  assert.equal(graceOf(await env.store.get("listing", id)), SHORT_GRACE);
  env.clock += 10 * 60;
  await hold(id, "a", "1.1.1.1"); // extended: a payment is confirming
  assert.equal(graceOf(await env.store.get("listing", id)), TAKE_GRACE);
  // A listing too near its end for its hold to be extended: the long grace from the first hold.
  const two = await list(env, null, 22);
  const l = await env.store.get("listing", two.id);
  await env.store.put("listing", two.id, l.status, { ...l, expires: env.clock + RESERVE_SECS + 5 * 60 });
  await hold(two.id, "b", "2.2.2.2");
  assert.equal(graceOf(await env.store.get("listing", two.id)), TAKE_GRACE);
  // A listing held before the grace was recorded keeps the long one.
  assert.equal(graceOf({}), TAKE_GRACE);
});

test("a listing's proof signs its terms: posted under other terms it is refused, and the board says which form it is", async () => {
  // Deep review, 2026-12-05 (the owner's pick, 2026-12-06).
  const env = world();
  const seller = swap({ op: "seller_new", terms, seed: key(93), recv_a: addr(1).script, refund_b: addr(2).script });
  assert.equal(seller.proof_v, 2);
  const body = { terms, listing: seller.listing, deposit_pubkey: seller.deposit_pubkey, deposit_proof: seller.deposit_proof, proof_v: 2, deposit_sats: seller.deposit_sats, auth_hash: await sha(SELLER_TOKEN) };
  for (const t of [{ ...terms, amount_a: terms.amount_a - 1000 }, { ...terms, amount_b: terms.amount_b + 1000 }, { ...terms, fee_rate_b: terms.fee_rate_b + 1 }]) {
    await assert.rejects(handle(env, "POST", "/api/listings", { ...body, terms: t, deposit_sats: seller.deposit_sats + 2000 }, "t"), (e) => e.status === 400 && /^listing: /.test(e.message));
  }
  // Called a first-form proof, it is not one either.
  await assert.rejects(handle(env, "POST", "/api/listings", { ...body, proof_v: 1 }, "t"), (e) => e.status === 400 && /^listing: /.test(e.message));
  const { id } = await handle(env, "POST", "/api/listings", body, "t");
  assert.equal((await get(env, `/api/listings/${id}`)).proof_v, 2);
});

test("a completed swap whose trade record could not be written is tried again, and is not closed without it", async () => {
  // Review 65 (Kimi, 2026-12-06): written after the listing was closed, one failed write left the
  // swap out of the Market history for good.
  const env = world();
  const { id, seller } = await list(env);
  const { taker, lockA, request } = await takeIt(env, id, seller.listing);
  env.chains.btc.add(lockA.hex);
  await post(env, `/api/listings/${id}/take`, request);
  const visit = visitOf(seller, request.take, env.clock);
  env.chains.xbt.add(visit.lock_b_tx.hex);
  await post(env, `/api/listings/${id}/locked`, lockedBody(visit), SELLER_TOKEN);
  const claim = swap({ op: "taker_claim", state: taker.state, locked: visit.locked, now: env.clock });
  env.chains.xbt.add(claim.claim_b_tx.hex, { confirmations: 3 });
  await watch(env);
  confirm(env.chains.btc, swap({ op: "txid", tx: env.chains.btc.sent[0] }).txid, 2);
  const claimDoc = env.store.claim.bind(env.store);
  let failed = 0;
  env.store.claim = async (kind, ...rest) => { if (kind === "trade" && !failed++) throw new Error("D1 is down"); return claimDoc(kind, ...rest); };
  const report = await watch(env);
  assert.equal(report.errors.length, 1);
  assert.equal((await env.store.get("listing", id)).status, "locked", "still open: looked at again next run");
  assert.equal(await env.store.get("trade", id), null);
  await watch(env);
  assert.equal((await env.store.get("listing", id)).outcome, "completed");
  assert.ok(await env.store.get("trade", id));
  assert.equal((await get(env, "/api/market")).swaps.length, 1);
});

test("a later hold by someone else does not shorten the earlier holder's grace before the seller may cancel", async () => {
  // Review 62 (Kimi, 2026-12-06).
  const { TAKE_GRACE, SHORT_GRACE, RESERVE_SECS } = await import("../src/api.mjs");
  const env = world();
  const { id } = await list(env, null, 21);
  const hold = async (who, ip) => handle(env, "POST", `/api/listings/${id}/reserve`, { auth_hash: await sha(who) }, ip);
  await hold("a", "1.1.1.1");
  env.clock += 10 * 60;
  const first = await hold("a", "1.1.1.1"); // extended: the long grace
  const safe = first.reserved_until + TAKE_GRACE;
  env.clock = first.reserved_until + 60; // the hold is over, its grace is not
  const second = await hold("z", "3.3.3.3"); // a first hold: the short grace of its own
  assert.ok(second.reserved_until + SHORT_GRACE < safe);
  env.clock = second.reserved_until + SHORT_GRACE + 1;
  await assert.rejects(post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN), (e) => e.status === 409 && /holds this listing/.test(e.message), "the earlier buyer may still take");
  env.clock = safe;
  await post(env, `/api/listings/${id}/cancel`, {}, SELLER_TOKEN);
  assert.equal((await env.store.get("listing", id)).status, "cancelled");
  assert.ok(RESERVE_SECS > 0);
});

test("only the operator can mail the bot's daily report, and only a few a day", async () => {
  const env = world();
  env.operatorHash = await sha("p".repeat(40)); env.alertTo = "ops@example.org";
  const report = (code, text = "TOTAL 30.1 XBT") => handle(env, "POST", "/api/operator/report", { text }, "a", null, code);
  await assert.rejects(report("q".repeat(40)), (e) => e.status === 404);
  await assert.rejects(report("p".repeat(40), ""), /text/);
  await assert.rejects(report("p".repeat(40), "x".repeat(4001)), /text/);
  for (let i = 0; i < 3; i++) await report("p".repeat(40));
  await assert.rejects(report("p".repeat(40)), (e) => e.status === 429);
  assert.equal(env.mails.length, 3);
  assert.equal(env.mails[0].to, "ops@example.org");
  assert.match(env.mails[0].subject, /daily report/);
  // It does not use up the alerts.
  await handle(env, "POST", "/api/operator/alert", { text: "x" }, "a", null, "p".repeat(40));
  assert.equal(env.mails.length, 4);
});

test("a day's report is mailed once, however often the bot asks, and again only if the mail failed", async () => {
  const env = world();
  env.operatorHash = await sha("p".repeat(40)); env.alertTo = "ops@example.org";
  const day = Math.floor(env.now() / 86400);
  const report = (d, text = "TOTAL 30.1 XBT") => handle(env, "POST", "/api/operator/report", { text, day: d }, "a", null, "p".repeat(40));
  // The answer to the first is lost on its way: the bot asks again, and no second mail goes out.
  assert.deepEqual(await report(day), {});
  assert.deepEqual(await report(day), { already: true });
  assert.deepEqual(await report(day, "TOTAL 30.2 XBT"), { already: true });
  assert.equal(env.mails.length, 1);
  // A mail that fails gives the day back: the next try is mailed.
  const mail = env.mail;
  env.mail = async () => { throw new Error("smtp is down"); };
  await assert.rejects(report(day + 1), /smtp is down/);
  env.mail = mail;
  assert.deepEqual(await report(day + 1), {});
  assert.deepEqual(await report(day + 1), { already: true });
  assert.equal(env.mails.length, 2);
  // A day that is not near today's, or no whole number, is refused; none at all mails as before.
  await assert.rejects(report(day + 2), /day/);
  await assert.rejects(report(day - 2), /day/);
  await assert.rejects(report(1.5), /day/);
  await assert.rejects(report("x"), /day/);
  assert.equal(env.mails.length, 2);
});
