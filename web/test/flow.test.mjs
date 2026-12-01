// The page's logic end to end, both users, against the real server code and the real swap
// code, on two chains held in memory (memchain.mjs) and read through three explorers each.
// The same scenarios as flow-regtest.mjs, which runs them on real nodes; these run in
// milliseconds, so they can be many, and so the page's logic can be mutation-tested.
//   node --test web/test/flow.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { loadSwap } from "../lazswap.mjs";
import { Chain } from "../chain.mjs";
import { Flow, verifier } from "../flow.mjs";
import { Ledger } from "./memchain.mjs";
import { MemoryStore } from "../../server/src/store.mjs";
import { handle, HttpError } from "../../server/src/api.mjs";
import { watch } from "../../server/src/watch.mjs";

const swap = await loadSwap(readFileSync(new URL("../lazswap.wasm", import.meta.url)));
const verifySpend = verifier(swap);
const key = (n) => n.toString(16).padStart(2, "0").repeat(32);
const addr = (n) => swap({ op: "key", key: key(n), network: "regtest" });
let coin = 0;

function world() {
  const ledgers = { btc: new Ledger(swap, { name: "btc" }), xbt: new Ledger(swap, { name: "xbt" }) };
  const chains = () => ({ btc: new Chain(ledgers.btc.explorers(3), { fetchFn: ledgers.btc.fetch, verifySpend }), xbt: new Chain(ledgers.xbt.explorers(3), { fetchFn: ledgers.xbt.fetch, verifySpend }) });
  const clock = () => Math.max(ledgers.btc.time, ledgers.xbt.time);
  const mails = [];
  const server = { store: new MemoryStore(), swap, chains: chains(), now: clock, network: "regtest", mail: async (to, subject, text) => { mails.push({ to, subject, text }); }, open: true };
  const party = () => {
    const mem = new Map();
    const store = { get: async (k) => structuredClone(mem.get(k)), set: async (k, v) => { mem.set(k, structuredClone(v)); }, keys: async () => [...mem.keys()] };
    const api = async (method, path, body, token) => {
      try { return await handle(server, method, path, body ?? null, "test", token ?? null); } catch (e) {
        if (e instanceof HttpError) throw Object.assign(new Error(e.message), { status: e.status });
        throw e;
      }
    };
    return new Flow({ swap, chains: chains(), api, store, clock, network: "regtest", confirmations: { btc: 1, xbt: 2 } });
  };
  // A user's own wallet paying `sats` to `address` on `chain`.
  const pay = (chain, address, sats, extra = 50_000) => {
    const dest = swap({ op: "address", address, network: "regtest" }).script;
    const tx = swap({ op: "pay", chain, key: key(90), utxos: [{ txid: (++coin).toString(16).padStart(64, "0"), vout: 0, value: sats + extra }], dest, amount: sats, fee_rate: 2000, change: addr(91).script });
    return ledgers[chain].fund(tx.hex);
  };
  const advance = (to) => { ledgers.btc.advance(to); ledgers.xbt.advance(to); };
  return { ledgers, server, party, pay, advance, mails, clock };
}

const until = async (what, fn, tries = 12) => {
  for (let i = 0; i < tries; i++) { const r = await fn(); if (r) return r; }
  throw new Error(`never happened: ${what}`);
};

// A listing made, funded and on the board; a taker who has paid and whose take the server
// holds. `stop` names how far to go.
async function start(w, sell, { amount = 40_000_000, want = 15_000_000, email } = {}) {
  const buy = sell === "xbt" ? "btc" : "xbt";
  const seller = w.party(), taker = w.party();
  const names = { sellerGets: addr(1).address, sellerRefund: addr(2).address, takerGets: addr(3).address, takerRefund: addr(4).address };
  let s = await seller.list({ sell, amount, want, receive: names.sellerGets, refund: names.sellerRefund, email });
  assert.equal(s.phase, "listed");
  s = await seller.sellerStep(s);
  assert.equal(s.funded, false);
  assert.match(s.note, new RegExp(`Waiting for ${s.deposit_sats} sats`));
  w.pay(sell, s.deposit_address, s.deposit_sats);
  s = await seller.sellerStep(s);
  assert.equal(s.funded, false, "an unconfirmed deposit is not funds");
  w.ledgers[sell].mine();
  s = await seller.sellerStep(s);
  assert.equal(s.funded, true);
  assert.match(s.note, /Funded and on the board/);
  await watch(w.server);
  const [listing] = (await taker.api("GET", "/api/listings")).listings;
  assert.equal(listing.funded, true);
  return { sell, buy, seller, taker, s, listing, amount, want, ...names };
}

async function taken(w, x, { email } = {}) {
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund, email });
  assert.equal(t.phase, "pay");
  assert.equal((await x.taker.api("GET", "/api/listings")).listings[0].status, "reserved");
  w.pay(x.buy, t.lock_a_address, t.amount);
  t = await x.taker.takerStep(t);
  assert.equal(t.phase, "pay", t.note);
  assert.match(t.note, /first confirmation/);
  w.ledgers[x.buy].mine();
  t = await x.taker.takerStep(t);
  assert.equal(t.phase, "taken", t.note);
  assert.equal(t.twin, false);
  w.ledgers[x.buy].mine(x.taker.confirmations[x.buy] - 1 || 0);
  return t;
}

async function sellerLocks(w, x) {
  let s = await x.seller.sellerStep(x.s);
  assert.equal(s.phase, "taken", s.note);
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "locking", s.note);
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "locked", s.note);
  assert.equal(s.reported, true);
  const file = x.seller.safetyFile(s);
  assert.ok(file.refund_tx && file.finisher && file.how);
  return s;
}

for (const sell of ["xbt", "btc"]) {
  test(`selling ${sell}: completes, with nobody present at the end`, async () => {
    const w = world();
    const x = await start(w, sell, { email: "seller@example.org" });
    let t = await taken(w, x, { email: "buyer@example.org" });
    assert.equal(w.mails.length, 1);
    assert.equal(w.mails[0].to, "seller@example.org");
    let s = await sellerLocks(w, x);
    assert.equal(w.mails.at(-1).to, "buyer@example.org");
    t = await x.taker.takerStep(t);
    assert.match(t.note, /0 of \d confirmations|not on chain yet/);
    w.ledgers[sell].mine(x.taker.confirmations[sell]);
    t = await until("the taker collects", async () => { t = await x.taker.takerStep(t); return t.phase === "claiming" && /on their way/.test(t.note) ? t : null; });
    const report = await watch(w.server);
    assert.deepEqual(report.errors, []);
    // One confirmation is not the end for either page; two are.
    w.ledgers[sell].mine(); w.ledgers[x.buy].mine();
    t = await x.taker.takerStep(t);
    assert.equal(t.phase, "claiming", t.note);
    s = await x.seller.sellerStep(s);
    assert.equal(s.phase, "locked", s.note);
    assert.match(s.note, /1 of 2 confirmations/);
    w.ledgers[sell].mine(); w.ledgers[x.buy].mine();
    t = await x.taker.takerStep(t);
    assert.equal(t.phase, "done");
    const got = w.ledgers[sell].received(x.takerGets), paid = w.ledgers[x.buy].received(x.sellerGets);
    assert.ok(got > x.amount - 2000 && got <= x.amount, `the taker has the seller's coin: ${got}`);
    assert.ok(paid > x.want - 3000 && paid <= x.want, `the seller is paid in full less mining fees, no service fee: ${paid}`);
    await watch(w.server);
    assert.equal((await w.server.store.get("listing", s.id)).status, "done");
    s = await x.seller.sellerStep(s);
    assert.equal(s.phase, "done");
    assert.match(s.note, /You have been paid/);
    // Nothing went anywhere else: both refund addresses are empty.
    assert.equal(w.ledgers[sell].received(x.sellerRefund) + w.ledgers[x.buy].received(x.takerRefund), 0);
  });

  test(`selling ${sell}: the seller never answers and the buyer is refunded`, async () => {
    const w = world();
    const x = await start(w, sell);
    const t = await taken(w, x);
    await watch(w.server);
    w.advance(t.refund_time + 3600);
    await watch(w.server);
    assert.equal(w.ledgers[x.buy].received(x.takerRefund), 0, "not at its time: after it");
    w.advance(t.refund_time + 3601);
    await watch(w.server);
    w.ledgers[x.buy].mine();
    assert.ok(w.ledgers[x.buy].received(x.takerRefund) > x.want - 2000, "the taker's payment came back");
    await watch(w.server);
    // The seller, back late, finds the listing gone and takes the deposit home.
    let s = await x.seller.sellerStep(x.s);
    assert.match(s.note, /ran out of time|expired/);
    s = await x.seller.cancel(s);
    assert.match(s.note, /on its way back/);
    w.ledgers[sell].mine();
    assert.ok(w.ledgers[sell].received(x.sellerRefund) > x.amount - 2000);
    assert.match((await x.seller.cancel(s)).note, /Nothing is left/);
  });

  test(`selling ${sell}: the buyer never collects and both are refunded`, async () => {
    const w = world();
    const x = await start(w, sell);
    let t = await taken(w, x);
    let s = await sellerLocks(w, x);
    w.ledgers[sell].mine(x.taker.confirmations[sell]);
    w.advance(s.refund_time + 3601);
    await watch(w.server); // the seller's refund
    s = await x.seller.sellerStep(s);
    assert.match(s.note, /did not collect in time/);
    w.ledgers[sell].mine(2);
    assert.ok(w.ledgers[sell].received(x.sellerRefund) > x.amount - 2000, "the seller's coins came back");
    s = await x.seller.sellerStep(s);
    assert.equal(s.phase, "refunded");
    await watch(w.server);
    // The buyer's page, opened late, does not collect: too little time, then none.
    t = await x.taker.takerStep(t);
    assert.notEqual(t.phase, "claiming", t.note);
    w.advance(t.refund_time + 3601);
    t = await x.taker.takerStep(t);
    w.ledgers[x.buy].mine(2);
    assert.ok(w.ledgers[x.buy].received(x.takerRefund) > x.want - 2000, "the taker's payment came back");
    assert.equal(w.ledgers[x.buy].received(x.sellerGets), 0);
    assert.equal(w.ledgers[sell].received(x.takerGets), 0);
  });
}

// ---- the adversaries the property names

// One explorer per chain answers as it likes; the other two are honest.
const LIES = {
  "says nothing exists": (path, honest) => (/\/tx\/|\/address\//.test(path) ? (path.endsWith("/utxo") || path.endsWith("/txs") ? [] : null) : honest),
  "is down": () => "down",
  "says every output is spent by a made-up transaction": (path, honest) => (path.endsWith("/outspends") && Array.isArray(honest) ? honest.map(() => ({ spent: true, txid: "ab".repeat(32), status: { confirmed: true, block_height: 1, block_hash: "h1" } })) : honest),
  "says nothing is ever spent or confirmed": (path, honest) => (path.endsWith("/outspends") && Array.isArray(honest) ? honest.map(() => ({ spent: false })) : path.endsWith("/status") ? { confirmed: false } : honest),
  "is far ahead": (path, honest) => (path === "/api/blocks/tip/height" ? String(Number(honest) + 500) : honest),
  "refuses every transaction": (path, honest, method) => (method === "POST" ? null : honest),
};

for (const [what, lie] of Object.entries(LIES)) {
  test(`one explorer on each chain ${what}: the swap still completes and both are paid`, async () => {
    const w = world();
    w.ledgers.btc.lie("http://btc1", lie);
    w.ledgers.xbt.lie("http://xbt2", lie);
    const x = await start(w, "xbt");
    let t = await taken(w, x);
    let s = await sellerLocks(w, x);
    w.ledgers.xbt.mine(x.taker.confirmations.xbt);
    t = await until("the taker collects", async () => { t = await x.taker.takerStep(t); return t.phase === "claiming" ? t : null; });
    assert.deepEqual((await watch(w.server)).errors, []);
    w.ledgers.xbt.mine(2); w.ledgers.btc.mine(2);
    t = await x.taker.takerStep(t);
    assert.equal(t.phase, "done", t.note);
    await watch(w.server);
    s = await x.seller.sellerStep(s);
    assert.equal(s.phase, "done", s.note);
    assert.ok(w.ledgers.xbt.received(x.takerGets) > x.amount - 2000);
    assert.ok(w.ledgers.btc.received(x.sellerGets) > x.want - 3000);
  });
}

test("two lying explorers can stop a swap but the page then does nothing, and nobody loses a coin", async () => {
  const w = world();
  const x = await start(w, "xbt");
  const t = await taken(w, x);
  // Two of the buyer's-chain explorers hide the buyer's payment from the seller.
  const hide = LIES["says nothing exists"];
  w.ledgers.btc.lie("http://btc0", hide);
  w.ledgers.btc.lie("http://btc1", hide);
  let s = x.s;
  for (let i = 0; i < 3; i++) s = await x.seller.sellerStep(s).catch(() => s);
  assert.notEqual(s.phase, "locking");
  assert.notEqual(s.phase, "locked");
  assert.equal(w.ledgers.xbt.received(x.sellerRefund), 0, "the seller's coins have not moved");
  // With the explorers honest again the swap goes on from where it was.
  w.ledgers.btc.lie("http://btc0", null);
  w.ledgers.btc.lie("http://btc1", null);
  s = await until("the seller locks", async () => { s = await x.seller.sellerStep(s); return s.phase === "locked" ? s : null; });
  assert.ok(t.refund_time > s.refund_time);
});

// ---- the server withholds

test("a server that goes silent after the take: each page finishes or unwinds on its own", async () => {
  const w = world();
  const x = await start(w, "xbt");
  let t = await taken(w, x);
  let s = await sellerLocks(w, x);
  w.ledgers.xbt.mine(x.taker.confirmations.xbt);
  // From here the watchtower never runs again.
  t = await until("the taker collects", async () => { t = await x.taker.takerStep(t); return t.phase === "claiming" ? t : null; });
  // The seller's own page sees the claim and pays itself.
  s = await x.seller.sellerStep(s);
  assert.match(s.note, /buyer has collected/);
  w.ledgers.btc.mine(2); w.ledgers.xbt.mine(2);
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "done");
  t = await x.taker.takerStep(t);
  assert.equal(t.phase, "done");
  assert.ok(w.ledgers.btc.received(x.sellerGets) > x.want - 3000);

  // And the unwinding, with no watchtower: each page sends its own refund when it is due.
  const w2 = world();
  const y = await start(w2, "btc");
  let t2 = await taken(w2, y);
  let s2 = await sellerLocks(w2, y);
  w2.ledgers.btc.mine(1);
  w2.advance(s2.refund_time + 3601);
  s2 = await y.seller.sellerStep(s2);
  w2.ledgers.btc.mine(2);
  s2 = await y.seller.sellerStep(s2);
  assert.equal(s2.phase, "refunded");
  w2.advance(t2.refund_time + 3601);
  t2 = await y.taker.takerStep(t2);
  t2 = await y.taker.takerStep(t2);
  w2.ledgers.xbt.mine(2);
  assert.ok(w2.ledgers.xbt.received(y.takerRefund) > y.want - 2000);
  assert.ok(w2.ledgers.btc.received(y.sellerRefund) > y.amount - 2000);
});

// ---- crashes and reloads

test("a page that is closed and reopened at any step goes on from its saved record", async () => {
  const w = world();
  const x = await start(w, "xbt");
  // Every step below is run by a fresh Flow object over the same storage: nothing lives in memory.
  const reopen = (flow) => new Flow({ swap, chains: flow.chains, api: flow.api, store: flow.store, clock: flow.clock, network: "regtest", confirmations: flow.confirmations });
  const load = async (flow, id) => flow.store.get(`swap/${id}`);
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  const id = t.id;
  w.pay("btc", t.lock_a_address, t.amount);
  w.ledgers.btc.mine();
  let taker = reopen(x.taker), seller = reopen(x.seller);
  t = await taker.takerStep(await load(taker, id));
  assert.equal(t.phase, "taken", t.note);
  for (let i = 0; i < 3; i++) { seller = reopen(seller); await seller.sellerStep(await load(seller, id)); }
  assert.equal((await load(seller, id)).phase, "locked");
  w.ledgers.xbt.mine(2);
  for (let i = 0; i < 6; i++) { taker = reopen(taker); t = await taker.takerStep(await load(taker, id)); }
  assert.equal(t.phase, "claiming", t.note);
  await watch(w.server);
  w.ledgers.btc.mine(2); w.ledgers.xbt.mine(2);
  taker = reopen(taker); seller = reopen(seller);
  assert.equal((await taker.takerStep(await load(taker, id))).phase, "done");
  await watch(w.server);
  assert.equal((await seller.sellerStep(await load(seller, id))).phase, "done");
  // A second take of the same listing in the same browser is refused: it would overwrite the keys.
  await assert.rejects(taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund }), /already has a swap/);
});

// ---- fees and the ladder

test("the seller's own page moves a stuck payout up the ladder", async () => {
  const w = world();
  const x = await start(w, "xbt");
  let t = await taken(w, x);
  let s = await sellerLocks(w, x);
  w.ledgers.xbt.mine(x.taker.confirmations.xbt);
  t = await until("the taker collects", async () => { t = await x.taker.takerStep(t); return t.phase === "claiming" ? t : null; });
  w.ledgers.xbt.mine(2);
  s = await x.seller.sellerStep(s);
  const first = s.payout_txid;
  assert.ok(w.ledgers.btc.txs.has(first));
  // Blocks go by without it.
  w.ledgers.btc.mine(1, []);
  s = await x.seller.sellerStep(s);
  assert.equal(s.payout_txid, first);
  w.advance(w.clock() + 2 * 3600 + 60);
  w.ledgers.btc.mine(1, []);
  s = await x.seller.sellerStep(s);
  assert.notEqual(s.payout_txid, first, "two hours on, the next fee");
  assert.ok(!w.ledgers.btc.txs.has(first), "the node replaced the first with it");
  const second = s.payout_txid;
  w.ledgers.btc.mine(2);
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "done");
  assert.equal(w.ledgers.btc.confirmations(second), 2);
  const paid = w.ledgers.btc.received(x.sellerGets);
  assert.ok(paid > x.want - 6000 && paid < x.want, `paid, less the higher fee: ${paid}`);
});

test("listings whose fees do not fit the day are not made and not taken", async () => {
  const w = world();
  const x = await start(w, "xbt");
  // Fees jump tenfold after the listing was made: its payout might never confirm.
  w.ledgers.btc.feeRate = 40;
  await assert.rejects(x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund }), /below today's rate/);
  w.ledgers.btc.feeRate = 1;
  // An amount too small to carry its mining fees.
  const seller = w.party();
  await assert.rejects(seller.list({ sell: "xbt", amount: 40_000_000, want: 2_000, receive: addr(1).address, refund: addr(2).address }), /too small|amount|Terms/);
  // Fees rise between the take and the seller's visit: the seller waits, and locks when they fall.
  const t = await taken(w, x);
  w.ledgers.btc.feeRate = 40;
  let s = await x.seller.sellerStep(x.s);
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "taken");
  assert.match(s.note, /Mining fees are far above/);
  w.ledgers.btc.feeRate = 1;
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "locking");
  assert.ok(t.refund_time);
});

// ---- mistakes and abuse

test("a deposit that was spent elsewhere is not topped up into a second lock", async () => {
  const w = world();
  const x = await start(w, "xbt");
  await taken(w, x);
  // The same listing, opened in a second browser from a backup made before the lock.
  const backup = structuredClone(x.s);
  const other = w.party();
  await other.store.set(`swap/${backup.id}`, backup);
  await sellerLocks(w, x);
  // The server already has the lock: the second browser is told so and signs nothing.
  let s2 = await other.sellerStep(backup);
  s2 = await other.sellerStep(s2);
  assert.notEqual(s2.phase, "locking");
  assert.notEqual(s2.phase, "locked");
  assert.equal(s2.lock_b_tx, undefined);

  // And where the server never heard of the first lock: the deposit is simply gone.
  const w2 = world();
  const y = await start(w2, "xbt");
  await taken(w2, y);
  const copy = structuredClone(y.s);
  const second = w2.party();
  await second.store.set(`swap/${copy.id}`, copy);
  // The first browser locks, but its report never reaches the server.
  let s = await y.seller.sellerStep(y.s);
  const realApi = y.seller.api;
  y.seller.api = async (method, path, ...rest) => { if (path.endsWith("/locked")) throw new Error("network"); return realApi(method, path, ...rest); };
  s = await y.seller.sellerStep(s).catch(() => s);
  w2.ledgers.xbt.mine();
  let late = await second.sellerStep(copy);
  late = await second.sellerStep(late);
  assert.match(late.note, /already been spent/);
  assert.match(late.note, /Do not send more coins/);
  assert.equal(late.lock_b_tx, undefined);
});

test("dust sent to a seller's deposit address is left alone", async () => {
  const w = world();
  const x = await start(w, "xbt");
  for (let i = 0; i < 30; i++) w.pay("xbt", x.s.deposit_address, 600);
  w.ledgers.xbt.mine();
  await taken(w, x);
  const s = await sellerLocks(w, x);
  const lock = swap({ op: "tx_info", tx: s.lock_b_tx.hex });
  assert.equal(lock.inputs.length, 1, "the lock spends the deposit and none of the dust");
});

test("a payment of the wrong size is not taken, and comes back", async () => {
  const w = world();
  const x = await start(w, "xbt");
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  w.pay("btc", t.lock_a_address, t.amount - 1000);
  w.ledgers.btc.mine(2);
  t = await x.taker.takerStep(t);
  assert.notEqual(t.phase, "taken", t.note);
  assert.equal((await w.server.store.get("listing", t.id)).status, "reserved", "the server never saw a take");
  w.advance(t.refund_time + 3601);
  for (let i = 0; i < 3; i++) t = await x.taker.takerStep(t);
  w.ledgers.btc.mine(2);
  assert.ok(w.ledgers.btc.received(x.takerRefund) > t.amount - 3000, "the odd payment came back");
});

test("a buyer who holds a listing and never pays loses the hold, not a coin", async () => {
  const w = world();
  const x = await start(w, "xbt");
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  w.advance(t.reserved_until + 1);
  await watch(w.server);
  t = await x.taker.takerStep(t);
  assert.match(t.note, /hold on this listing has run out/);
  assert.equal((await x.taker.api("GET", "/api/listings")).listings[0].status, "open");
});

test("a device whose clock is wrong signs nothing", async () => {
  const w = world();
  const x = await start(w, "xbt");
  const behind = w.party(), ahead = w.party();
  behind.clock = () => w.clock() - 5 * 3600;
  ahead.clock = () => w.clock() + 3 * 3600;
  await assert.rejects(behind.take(x.listing, { receive: x.takerGets, refund: x.takerRefund }), /clock is behind/);
  await assert.rejects(ahead.take(x.listing, { receive: x.takerGets, refund: x.takerRefund }), /clock is ahead/);
  // Two hours ahead is still tolerated.
  const edge = w.party();
  edge.clock = () => w.clock() + 2 * 3600;
  assert.equal((await edge.take(x.listing, { receive: x.takerGets, refund: x.takerRefund })).phase, "pay");
});
