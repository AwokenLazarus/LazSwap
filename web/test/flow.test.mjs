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
  assert.match(s.note, new RegExp(`^Waiting for ${(s.deposit_sats / 1e8).toFixed(8).replace(/0+$/, "")} (XBT|SPM) at the deposit address\\.$`));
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
    assert.match(t.note, /confirming: 0 of \d|not on chain yet/);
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
  "swallows every transaction": (path, honest, method) => (method === "POST" ? "0".repeat(64) : honest),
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

// ---- the buyer's secret is shown only in good time

// Runs both sides up to a confirmed seller's lock. Returns the records.
async function locked(w, sell = "xbt") {
  const x = await start(w, sell);
  const t = await taken(w, x);
  const s = await sellerLocks(w, x);
  w.ledgers[sell].mine(x.taker.confirmations[sell]);
  return { x, t, s };
}
const claims = (w, x, s) => [...w.ledgers[x.sell].txs.values()].filter((tx) => tx.info.inputs.some((i) => i.txid === s.lock_b_tx.txid) && tx.info.lock_time === 0).length;

test("the buyer's page does not collect with less than three hours left, and does with exactly three", async () => {
  const w = world();
  const { x, t, s } = await locked(w);
  w.advance(s.refund_time - 3 * 3600 + 1);
  let late = t;
  for (let i = 0; i < 4; i++) late = await x.taker.takerStep(late);
  assert.equal(late.phase, "lost", late.note);
  assert.match(late.note, /too close to running out|Too little time/);
  assert.equal(claims(w, x, s), 0, "the secret was never shown");
  assert.match(late.note, /Your payment comes back/);

  const w2 = world();
  const b = await locked(w2);
  w2.advance(b.s.refund_time - 3 * 3600);
  let onTime = b.t;
  for (let i = 0; i < 3; i++) onTime = await b.x.taker.takerStep(onTime);
  assert.equal(onTime.phase, "claiming", onTime.note);
  assert.equal(claims(w2, b.x, b.s), 1);
});

test("a page that crashed just before sending its claim does not send it late", async () => {
  // The record as it was saved the moment before the claim went out.
  const crashed = async (w) => {
    const { x, t, s } = await locked(w);
    let snapshot = null;
    const set = x.taker.store.set;
    x.taker.store.set = async (k, v) => { if (v.phase === "claiming" && v.claim_sent === false && !snapshot) { snapshot = structuredClone(v); throw new Error("the device lost power"); } return set(k, v); };
    await x.taker.takerStep(t).catch(() => {});
    x.taker.store.set = set;
    assert.ok(snapshot, "the page reached the point of collecting");
    assert.equal(claims(w, x, s), 0);
    return { x, s, snapshot };
  };
  // Reopened with too little time left.
  let w = world();
  let c = await crashed(w);
  w.advance(c.s.refund_time - 3 * 3600 + 1);
  let r = await c.x.taker.takerStep(c.snapshot);
  assert.equal(r.phase, "lost");
  assert.match(r.note, /Too little time is left/);
  assert.equal(claims(w, c.x, c.s), 0);

  // Reopened in time: it collects.
  w = world();
  c = await crashed(w);
  r = await c.x.taker.takerStep(c.snapshot);
  assert.equal(r.phase, "claiming");
  assert.equal(r.claim_sent, true);
  assert.equal(claims(w, c.x, c.s), 1);

  // Reopened while the seller's refund is already on its way, or already buried.
  for (const blocks of [0, 2]) {
    w = world();
    c = await crashed(w);
    w.advance(c.s.refund_time + 3601);
    await c.x.seller.sellerStep(c.s);
    w.ledgers.xbt.mine(blocks, blocks ? null : []);
    r = await c.x.taker.takerStep(c.snapshot);
    assert.equal(r.phase, "lost");
    assert.match(r.note, blocks ? /took their coins back before you collected/ : /is taking their coins back/);
    assert.equal(claims(w, c.x, c.s), 0);
  }
});

test("once the claim is out the page keeps sending it, whatever the hour", async () => {
  const w = world();
  const { x, t, s } = await locked(w);
  let r = t;
  for (let i = 0; i < 3; i++) r = await x.taker.takerStep(r);
  assert.equal(r.claim_sent, true);
  assert.equal(r.claim_txs.length, 3);
  // The claim falls out of every mempool; the hour is late. The secret is out: it is sent
  // again, and this close to the seller's refund time at its highest fee.
  const drop = () => { for (const c of r.claim_txs) { w.ledgers.xbt.txs.delete(c.txid); for (const [k, v] of w.ledgers.xbt.spent) if (v === c.txid) w.ledgers.xbt.spent.delete(k); } };
  drop();
  w.advance(s.refund_time - 600);
  r = await x.taker.takerStep(r);
  assert.equal(r.phase, "claiming");
  assert.ok(w.ledgers.xbt.txs.has(r.claim_txs[2].txid), "sent again, top step");
  w.ledgers.xbt.mine(1);
  assert.match((await x.taker.takerStep(r)).note, /1 of 2 confirmations/);
  w.ledgers.xbt.mine(1);
  assert.equal((await x.taker.takerStep(r)).phase, "done");
  // A page whose clock cannot be checked any more (a chain's explorers are gone) still pushes its claim.
  const w2 = world();
  const b = await locked(w2);
  let r2 = b.t;
  for (let i = 0; i < 3; i++) r2 = await b.x.taker.takerStep(r2);
  const id = r2.claim_txs[0].txid;
  w2.ledgers.xbt.txs.delete(id);
  for (const [k, v] of w2.ledgers.xbt.spent) if (v === id) w2.ledgers.xbt.spent.delete(k);
  for (const e of w2.ledgers.btc.explorers(3)) w2.ledgers.btc.lie(e, () => "down");
  r2 = await b.x.taker.takerStep(r2);
  assert.ok(w2.ledgers.xbt.txs.has(id), "the other chain being unreadable does not stop the claim");
});

test("a claim that does not confirm is sent again at a higher fee: every half hour, and at the top with under two hours left", async () => {
  const w = world();
  const { x, t, s } = await locked(w);
  let r = t;
  for (let i = 0; i < 3; i++) r = await x.taker.takerStep(r);
  const [c0, c1, c2] = r.claim_txs.map((c) => c.txid);
  const inPool = () => [c0, c1, c2].filter((id) => w.ledgers.xbt.txs.has(id));
  assert.deepEqual(inPool(), [c0]);
  assert.equal(r.claim_step, 0);
  // Blocks go by without it.
  w.ledgers.xbt.mine(1, []);
  w.advance(r.claim_first_sent + 30 * 60 - 1);
  r = await x.taker.takerStep(r);
  assert.deepEqual(inPool(), [c0], "not yet half an hour");
  w.advance(r.claim_first_sent + 30 * 60);
  r = await x.taker.takerStep(r);
  assert.deepEqual(inPool(), [c1], "half an hour: the next fee, and the node replaced the first with it");
  assert.equal(r.claim_step, 1);
  w.advance(r.claim_first_sent + 60 * 60);
  r = await x.taker.takerStep(r);
  assert.deepEqual(inPool(), [c2]);
  // The seller's page and the watchtower take the secret from whichever version they see.
  await watch(w.server);
  const payout = (await w.server.store.get("listing", s.id)).swap.claim_a_txid;
  assert.ok(w.ledgers.btc.txs.has(payout));
  w.ledgers.xbt.mine(2); w.ledgers.btc.mine(2);
  r = await x.taker.takerStep(r);
  assert.equal(r.phase, "done");
  const got = w.ledgers.xbt.received(x.takerGets);
  assert.ok(got > x.amount - 4000 && got < x.amount - 2000, `collected, less the highest fee: ${got}`);
  await watch(w.server);
  assert.equal((await w.server.store.get("listing", s.id)).status, "done");
  assert.ok(w.ledgers.btc.received(x.sellerGets) > x.want - 3000);

  // Collected with barely three hours left: an hour on, under two remain, and the top step goes out at once.
  const w2 = world();
  const b = await locked(w2);
  w2.advance(b.s.refund_time - 3 * 3600);
  let r2 = b.t;
  for (let i = 0; i < 3; i++) r2 = await b.x.taker.takerStep(r2);
  assert.equal(r2.claim_step, 0);
  w2.ledgers.xbt.mine(1, []);
  w2.advance(b.s.refund_time - 2 * 3600 + 1);
  r2 = await b.x.taker.takerStep(r2);
  assert.equal(r2.claim_step, 2);
  assert.ok(w2.ledgers.xbt.txs.has(r2.claim_txs[2].txid));
  // A record made before claims had a ladder still collects, with its one claim.
  const w3 = world();
  const c = await locked(w3);
  let r3 = c.t;
  r3 = await c.x.taker.takerStep(r3);
  if (r3.phase === "taken") r3 = await c.x.taker.takerStep(r3);
  const old = { ...structuredClone(r3), claim_txs: undefined, claim_first_sent: undefined, claim_sent: true };
  delete old.claim_txs; delete old.claim_first_sent;
  const out = await c.x.taker.takerStep(old);
  assert.equal(out.phase, "claiming");
  assert.ok(w3.ledgers.xbt.txs.has(old.claim_tx.txid));
  assert.equal(typeof out.claim_first_sent, "number");
});

// ---- refunds go out after their time, never at it

test("each page sends its own refund only once the chain's clock has passed its time", async () => {
  const w = world();
  const { x, t, s } = await locked(w, "btc");
  // The seller's page, the watchtower silent. Median time is an hour behind the tip in this world.
  w.advance(s.refund_time + 3600);
  let sr = await x.seller.sellerStep(s);
  assert.match(sr.note, /locked for the buyer/);
  w.advance(s.refund_time + 3601);
  sr = await x.seller.sellerStep(sr);
  assert.match(sr.note, /refund has been sent/);
  // The buyer's page.
  let tr = t;
  tr.phase = "lost";
  w.advance(t.refund_time + 3600);
  tr = await x.taker.takerStep(tr);
  assert.equal(w.ledgers.xbt.received(x.takerRefund), 0);
  assert.equal([...w.ledgers.xbt.txs.values()].filter((tx) => tx.info.lock_time > 500_000_000).length, 0, "nothing was sent");
  w.advance(t.refund_time + 3601);
  tr = await x.taker.takerStep(tr);
  assert.match(tr.note, /refund has been sent/);
  w.ledgers.xbt.mine(1);
  tr = await x.taker.takerStep(tr);
  assert.notEqual(tr.phase, "refunded", "one confirmation is not the end");
  w.ledgers.xbt.mine(1);
  assert.equal((await x.taker.takerStep(tr)).phase, "refunded");
});

// ---- what the board says is checked

test("a buyer's page takes only a listing that is proven and funded, with no fee attached", async () => {
  const w = world();
  const x = await start(w, "xbt");
  const who = { receive: x.takerGets, refund: x.takerRefund };
  const fresh = () => w.party();
  const l = structuredClone(x.listing);
  await assert.rejects(fresh().take({ ...l, deposit_sats: l.terms.amount_b - 1 }, who), /not funded/);
  await assert.rejects(fresh().take({ ...l, deposit_sats: l.deposit_sats + 1 }, who), /not funded/, "the coins must cover what the listing says it holds");
  await assert.rejects(fresh().take({ ...l, terms: { ...l.terms, service_fee: { ppm: 10000, min_sats: 546, script: addr(9).script } } }, who), /carries a fee/);
  const other = swap({ op: "seller_new", terms: l.terms, seed: key(77), recv_a: addr(1).script, refund_b: addr(2).script, network: "regtest" });
  await assert.rejects(fresh().take({ ...l, deposit_pubkey: other.deposit_pubkey }, who), /./, "a deposit key that did not sign the listing");
  await assert.rejects(fresh().take({ ...l, listing: { ...l.listing, recv_a: addr(9).script } }, who), /./, "a payout address the proof does not cover");
  // The deposit is there but not confirmed.
  const w2 = world();
  const seller = w2.party();
  const s = await seller.list({ sell: "xbt", amount: 40_000_000, want: 15_000_000, receive: addr(1).address, refund: addr(2).address });
  w2.pay("xbt", s.deposit_address, s.deposit_sats);
  const shown = await seller.api("GET", `/api/listings/${s.id}`);
  await assert.rejects(w2.party().take(shown, who), /not funded/);
  // Exactly funded is funded.
  assert.equal((await fresh().take(l, who)).phase, "pay");
});

test("a buyer beaten to a listing gets its payment back", async () => {
  const w = world();
  const x = await start(w, "xbt");
  const first = x.taker, second = w.party();
  let a = await first.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  // The first buyer's hold runs out before it pays; a second buyer holds, pays and takes.
  w.advance(a.reserved_until + 1);
  await watch(w.server);
  const [again] = (await second.api("GET", "/api/listings")).listings;
  let b = await second.take(again, { receive: addr(5).address, refund: addr(6).address });
  w.pay("btc", b.lock_a_address, b.amount);
  w.pay("btc", a.lock_a_address, a.amount); // the first buyer pays late, against the page's advice
  w.ledgers.btc.mine();
  b = await second.takerStep(b);
  assert.equal(b.phase, "taken", b.note);
  for (let i = 0; i < 2; i++) { a = await first.takerStep(a); assert.notEqual(a.phase, "lost", "one refusal is not yet the end"); }
  a = await first.takerStep(a);
  assert.equal(a.phase, "lost");
  assert.match(a.note, /Someone else took this listing first/);
  assert.equal(a.refund_left, true, "its refund is with the watchtower");
  assert.match(a.note, /LazSwap's server both send it/);
  w.advance(a.refund_time + 3601);
  await watch(w.server);
  w.ledgers.btc.mine(2);
  assert.ok(w.ledgers.btc.received(x.takerRefund) > a.amount - 2000);
});

test("payments beyond the agreed one each get their own refund", async () => {
  const w = world();
  const x = await start(w, "xbt");
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  w.pay("btc", t.lock_a_address, t.amount);
  w.pay("btc", t.lock_a_address, 700_000); // a second payment by mistake
  w.pay("btc", t.lock_a_address, 1_500);   // and one too small to be worth refunding
  w.ledgers.btc.mine();
  t = await x.taker.takerStep(t);
  assert.equal(t.phase, "taken");
  assert.equal(Object.keys(t.extra_refunds).length, 1);
  w.advance(t.refund_time + 3601);
  t.phase = "lost";
  t = await x.taker.takerStep(t);
  w.ledgers.btc.mine(2);
  const back = w.ledgers.btc.received(x.takerRefund);
  assert.ok(back > t.amount + 700_000 - 4000, `both came back: ${back}`);
});

test("a payment beyond the swap's own comes back even when the swap completes, or was already given up", async () => {
  // Deep review, 2026-12-05. A: the swap runs to done; the extra payment's refund was only ever
  // sent along with a refund of the swap's own payment.
  const w = world();
  const x = await start(w, "xbt");
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  w.pay("btc", t.lock_a_address, t.amount);
  w.ledgers.btc.mine();
  t = await x.taker.takerStep(t);
  assert.equal(t.phase, "taken");
  // A second payment arrives only now, after the page stopped looking at the address.
  w.pay("btc", t.lock_a_address, 700_000);
  w.ledgers.btc.mine();
  t = (await x.taker.twinStep(t)) || t;
  assert.equal(Object.keys(t.extra_refunds || {}).length, 1, "signed for in any phase");
  assert.equal(t.extra_waiting, 1);
  t.phase = "done"; // the swap itself went through
  w.advance(t.refund_time + 3601);
  t = (await x.taker.twinStep(t)) || t;
  w.ledgers.btc.mine(2);
  assert.ok(w.ledgers.btc.received(x.takerRefund) > 700_000 - 2000, "the extra payment came back");
  t = (await x.taker.twinStep(t)) || t;
  assert.equal(t.extra_waiting, 0);

  // B: a wrong amount first (the swap is given up), then the right amount sent to "fix" it.
  const w2 = world();
  const y = await start(w2, "xbt");
  let u = await y.taker.take(y.listing, { receive: y.takerGets, refund: y.takerRefund });
  w2.pay("btc", u.lock_a_address, u.amount + 1000);
  w2.ledgers.btc.mine();
  u = await y.taker.takerStep(u);
  assert.equal(u.phase, "lost");
  w2.pay("btc", u.lock_a_address, u.amount);
  w2.ledgers.btc.mine();
  u = (await y.taker.step(u)) || u;
  w2.advance(u.refund_time + 3601);
  u = (await y.taker.step(u)) || u;
  w2.ledgers.btc.mine(2);
  u = (await y.taker.step(u)) || u;
  const back = w2.ledgers.btc.received(y.takerRefund);
  assert.ok(back > 2 * u.amount - 3000, `both payments came back: ${back}`);
});

test("a hold is kept alive while a payment waits for its block", async () => {
  const w = world();
  const x = await start(w, "xbt");
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  const first = t.reserved_until;
  w.pay("btc", t.lock_a_address, t.amount);
  w.advance(first - 15 * 60);
  t = await x.taker.takerStep(t);
  assert.equal(t.reserved_until, first, "fifteen minutes left: not yet");
  w.advance(first - 15 * 60 + 1);
  t = await x.taker.takerStep(t);
  assert.ok(t.reserved_until > first, "under fifteen minutes: extended");
  assert.match(t.note, /first confirmation/);
});

// ---- the seller's side

test("a seller cannot withdraw coins a buyer has paid for, and can at every other time", async () => {
  const w = world();
  const x = await start(w, "xbt");
  // While a buyer holds the listing: not now.
  const t0 = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  await assert.rejects(x.seller.cancel(x.s), /someone may be paying for it/);
  assert.equal((await x.seller.store.get(`swap/${x.s.id}`)).phase, "listed");
  w.pay("btc", t0.lock_a_address, t0.amount);
  w.ledgers.btc.mine();
  await x.taker.takerStep(t0);
  let s = await x.seller.sellerStep(x.s);
  assert.equal(s.phase, "taken");
  await assert.rejects(x.seller.cancel(s), /a buyer has paid for this listing/);
  for (const phase of ["locking", "locked"]) await assert.rejects(x.seller.cancel({ ...s, phase }), /a buyer has paid/);
  assert.equal(w.ledgers.xbt.received(x.sellerRefund), 0);

  // An open listing: taken off the board first, then the coins come home.
  const w2 = world();
  const y = await start(w2, "xbt");
  let s2 = await y.seller.cancel(y.s);
  assert.equal(s2.phase, "cancelled");
  assert.equal((await y.seller.api("GET", `/api/listings/${s2.id}`)).status, "cancelled");
  w2.ledgers.xbt.mine();
  assert.ok(w2.ledgers.xbt.received(y.sellerRefund) > y.amount - 2000);

  // The server cannot be reached at all: nobody can take the listing either, so the coins may go.
  const w3 = world();
  const z = await start(w3, "xbt");
  z.seller.api = async () => { throw new Error("offline"); };
  const s3 = await z.seller.cancel(z.s);
  assert.equal(s3.phase, "cancelled");
  assert.ok(s3.withdraw_txid);
  // The server answers with an error of its own: that is not "unreachable", and nothing moves.
  const w4 = world();
  const q = await start(w4, "xbt");
  q.seller.api = async () => { throw Object.assign(new Error("server error"), { status: 500 }); };
  await assert.rejects(q.seller.cancel(q.s), /server error/);
  assert.equal(w4.ledgers.xbt.received(q.sellerRefund), 0);
  // No explorer takes the transaction: the seller is told, and the record does not claim it went.
  const w5 = world();
  const v = await start(w5, "xbt");
  for (const e of w5.ledgers.xbt.explorers(3)) w5.ledgers.xbt.lie(e, (path, honest, method) => (method === "POST" ? "down" : honest));
  await assert.rejects(v.seller.cancel(v.s), /could not send the deposit back yet/);
  assert.equal((await v.seller.store.get(`swap/${v.s.id}`)).withdraw_txid, undefined);
});

test("a seller's lock is reported to the server until the server has it", async () => {
  const w = world();
  const x = await start(w, "xbt");
  await taken(w, x);
  let s = await x.seller.sellerStep(x.s);
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "locking");
  // The report fails twice; the lock is on chain meanwhile.
  const api = x.seller.api;
  let fails = 2;
  x.seller.api = async (method, path, ...rest) => { if (path.endsWith("/locked") && fails-- > 0) throw new Error("network"); return api(method, path, ...rest); };
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "locked");
  assert.equal(s.reported, false);
  assert.match(s.note, /server has not confirmed it knows yet/);
  assert.equal((await w.server.store.get("listing", s.id)).status, "taken");
  s = await x.seller.sellerStep(s);
  assert.equal(s.reported, false);
  s = await x.seller.sellerStep(s);
  assert.equal(s.reported, true);
  assert.equal((await w.server.store.get("listing", s.id)).status, "locked");
  assert.doesNotMatch(s.note, /has not confirmed/);
  // A lock that fell out of the mempool before confirming is sent again by the page.
  const w2 = world();
  const y = await start(w2, "xbt");
  await taken(w2, y);
  let s2 = await sellerLocks(w2, y);
  const id = s2.lock_b_tx.txid;
  assert.equal(w2.ledgers.xbt.confirmations(id), 0);
  w2.ledgers.xbt.mine(1);
  const before = w2.ledgers.xbt.txs.size;
  s2 = await y.seller.sellerStep(s2);
  assert.equal(w2.ledgers.xbt.txs.size, before, "a confirmed lock is not sent again");
});

// ---- limits at their edges

test("fee and clock limits hold at their edges", async () => {
  const w = world();
  const x = await start(w, "xbt");
  const f = w.party();
  const terms = (over) => ({ ...x.listing.terms, ...over });
  // The going rate here is 1 sat/vB; the floor is 2.
  await f.checkFees(terms({ fee_rate_a: 2000, fee_rate_b: 2000 }));
  await assert.rejects(f.checkFees(terms({ fee_rate_a: 1999 })), /below today's rate/);
  await f.checkFees(terms({ fee_rate_b: 20_000 }));
  await assert.rejects(f.checkFees(terms({ fee_rate_b: 20_001 })), /far above today's rate/);
  w.ledgers.btc.feeRate = 5;
  await f.checkFees(terms({ fee_rate_a: 5000 }));
  await assert.rejects(f.checkFees(terms({ fee_rate_a: 4999 })), /SPM is below today's rate/);
  await f.checkFees(terms({ fee_rate_a: 50_000, amount_a: 100_000_000 }));
  await assert.rejects(f.checkFees(terms({ fee_rate_a: 50_001, amount_a: 100_000_000 })), /far above/);
  w.ledgers.btc.feeRate = 1;
  // A fee that would be more than a tenth of the coin.
  await assert.rejects(f.checkFees(terms({ fee_rate_a: 20_000, amount_a: 20_000 })), /amount of SPM is too small/);
  assert.equal(await f.feeRate("btc"), 2000, "twice the going rate, never under the floor");
  w.ledgers.btc.feeRate = 7;
  assert.equal(await f.feeRate("btc"), 14_000);
  w.ledgers.btc.feeRate = 900;
  assert.equal(await f.feeRate("btc"), 300_000, "and never over the ceiling");

  // The clock: not behind the slower chain's median time, not more than two hours past both tips.
  const lo = Math.min(w.ledgers.btc.mediantime, w.ledgers.xbt.mediantime), hi = w.clock();
  const at = (time) => { const p = w.party(); p.clock = () => time; return p.now(); };
  await assert.rejects(at(lo - 1), /clock is behind/);
  assert.equal(await at(lo), hi, "a clock that is behind the tip reads as the tip");
  assert.equal(await at(hi + 7200), hi + 7200);
  await assert.rejects(at(hi + 7201), /clock is ahead/);
  // One chain ahead of the other: the limits follow the slower median and the faster tip.
  w.ledgers.xbt.advance(w.ledgers.xbt.time + 1800);
  const slow = w.ledgers.btc.time, fast = w.ledgers.xbt.time;
  const p = w.party();
  p.clock = () => slow - 3600;
  assert.equal(await p.now(), fast);
  p.clock = () => slow - 3601;
  await assert.rejects(p.now(), /behind/);
  p.clock = () => fast + 7200;
  assert.equal(await p.now(), fast + 7200);
});

test("My swaps lists every record, newest first, and each steps by its role", async () => {
  const w = world();
  const x = await start(w, "xbt");
  const both = w.party();
  const a = await both.list({ sell: "btc", amount: 30_000_000, want: 60_000_000, receive: addr(1).address, refund: addr(2).address });
  w.advance(w.clock() + 60);
  const b = await both.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  await both.store.set("settings", { theme: "dark" });
  const all = await both.records();
  assert.deepEqual(all.map((r) => r.id), [b.id, a.id]);
  assert.equal((await both.step(a)).role, "seller");
  assert.match((await both.step(b)).note, /Waiting for your payment/);
});

// ---- third batch: the checks mutation testing still found untested

test("the seller's page waits for the buyer's payment to have its confirmations, and for fees to be sane", async () => {
  const w = world();
  const x = await start(w, "btc"); // the buyer pays XBT, which needs two confirmations here
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  w.pay("xbt", t.lock_a_address, t.amount);
  w.ledgers.xbt.mine();
  t = await x.taker.takerStep(t);
  assert.equal(t.phase, "taken");
  let s = await x.seller.sellerStep(x.s);
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "taken");
  assert.match(s.note, /1 of 2 confirmations/);
  assert.equal(s.lock_b_tx, undefined, "nothing is signed for a payment that is not buried enough");
  // Fees exactly twice the listing's rate are still accepted; a little more is not.
  w.ledgers.xbt.mine();
  w.ledgers.xbt.feeRate = (x.listing.terms.fee_rate_a * 2) / 1000 + 1;
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "taken");
  assert.match(s.note, /Mining fees are far above/);
  w.ledgers.xbt.feeRate = (x.listing.terms.fee_rate_a * 2) / 1000;
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "locking");
  // A payment that vanishes from the chain after the take (a reorg) stops the seller too.
  const w2 = world();
  const y = await start(w2, "xbt");
  const t2 = await taken(w2, y);
  w2.ledgers.btc.txs.delete(t2.lock_a_txid);
  let s2 = await y.seller.sellerStep(y.s);
  s2 = await y.seller.sellerStep(s2);
  assert.equal(s2.phase, "taken");
  assert.match(s2.note, /0 of 1 confirmations/);
});

test("a lock that could not be published in time is not published late", async () => {
  const w = world();
  const x = await start(w, "xbt");
  await taken(w, x);
  let s = await x.seller.sellerStep(x.s);
  // Every explorer refuses the lock for hours.
  for (const e of w.ledgers.xbt.explorers(3)) w.ledgers.xbt.lie(e, (path, honest, method) => (method === "POST" ? "down" : honest));
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "locking");
  assert.match(s.note, /Could not publish the lock yet: /);
  assert.doesNotMatch(s.note, /undefined|false|true$/);
  w.advance(s.refund_time - 3 * 3600);
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "locking", "with exactly three hours left it still tries");
  w.advance(s.refund_time - 3 * 3600 + 1);
  for (const e of w.ledgers.xbt.explorers(3)) w.ledgers.xbt.lie(e, null);
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "expired");
  assert.match(s.note, /never published/);
  assert.equal(w.ledgers.xbt.txs.has(s.lock_b_tx.txid), false);
  // The deposit is still the seller's.
  s = await x.seller.cancel(s);
  w.ledgers.xbt.mine();
  assert.ok(w.ledgers.xbt.received(x.sellerRefund) > x.amount - 2000);
});

test("a seller whose deposit address is buried in dust still locks, from the coins its page remembered", async () => {
  const w = world();
  const x = await start(w, "xbt");
  assert.equal(x.s.coins.length, 1, "the page noted its real coin when it saw the deposit");
  await taken(w, x);
  // From now on every explorer refuses to list the address (too many outputs).
  const address = x.s.deposit_address;
  for (const e of w.ledgers.xbt.explorers(3)) w.ledgers.xbt.lie(e, (path, honest) => (path === `/api/address/${address}/utxo` ? "down" : honest));
  let s = await x.seller.sellerStep(x.s);
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "locking", s.note);
  assert.equal(swap({ op: "tx_info", tx: s.lock_b_tx.hex }).inputs[0].txid, x.s.coins[0].txid);
  // A page that never saw its deposit has nothing to fall back on, and says so by failing.
  const w2 = world();
  const seller = w2.party();
  const fresh = await seller.list({ sell: "xbt", amount: 40_000_000, want: 15_000_000, receive: addr(1).address, refund: addr(2).address });
  for (const e of w2.ledgers.xbt.explorers(3)) w2.ledgers.xbt.lie(e, (path, honest) => (path.endsWith("/utxo") ? "down" : honest));
  await assert.rejects(seller.sellerStep(fresh), /do not agree/);
  // Unconfirmed coins are never remembered as the deposit.
  const w3 = world();
  const s3 = w3.party();
  let r3 = await s3.list({ sell: "xbt", amount: 40_000_000, want: 15_000_000, receive: addr(1).address, refund: addr(2).address });
  w3.pay("xbt", r3.deposit_address, r3.deposit_sats);
  r3 = await s3.sellerStep(r3);
  assert.equal(r3.coins, undefined);
});

test("the buyer's page never refunds against a payout that is on its way", async () => {
  const w = world();
  const { x, t, s } = await locked(w);
  let r = t;
  for (let i = 0; i < 3; i++) r = await x.taker.takerStep(r);
  assert.equal(r.phase, "claiming");
  await watch(w.server);
  const payout = (await w.server.store.get("listing", s.id)).swap.claim_a_txid;
  assert.ok(w.ledgers.btc.txs.has(payout));
  // The payout sits unconfirmed past the buyer's refund time. A buyer's page in any state
  // that looks to its refund finds the payout and leaves it alone.
  w.ledgers.btc.mine(1, []);
  w.advance(t.refund_time + 3601);
  for (const phase of ["lost", "taken"]) {
    const page = { ...structuredClone(r), phase };
    const out = await x.taker.takerRefund(page);
    assert.match(out.note, /being paid out to the seller/);
    assert.equal(w.ledgers.btc.received(x.takerRefund), 0);
    assert.ok(w.ledgers.btc.txs.has(payout), "the payout was not replaced");
  }
  w.ledgers.btc.mine(1);
  assert.match((await x.taker.takerRefund({ ...structuredClone(r), phase: "lost" })).note, /being paid out/, "one confirmation is not yet final");
  w.ledgers.btc.mine(1);
  const end = await x.taker.takerRefund({ ...structuredClone(r), phase: "lost" });
  assert.equal(end.phase, "done");
  assert.match(end.note, /paid out to the seller/);
  // A record with no payment on file has no refund to send.
  assert.equal(await x.taker.takerRefund({ ...structuredClone(r), refund_tx: undefined }), null);
  assert.equal(await x.taker.takerRefund({ ...structuredClone(r), lock_a_txid: undefined }), null);
});

test("a take the seller's own check refuses is turned down, and the listing opens again", async () => {
  const w = world();
  const x = await start(w, "xbt");
  const t = await taken(w, x);
  // The server is made to hold a take whose signature is damaged (as if its own check had been skipped).
  const l = await w.server.store.get("listing", t.id);
  l.swap.take.claim_a_esig = l.swap.take.claim_a_esig.slice(0, 100) + (l.swap.take.claim_a_esig[100] === "0" ? "1" : "0") + l.swap.take.claim_a_esig.slice(101);
  await w.server.store.put("listing", t.id, "taken", l);
  let s = await x.seller.sellerStep(x.s);
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "listed");
  assert.match(s.note, /could not be used \(.*signature.*\)\. The listing is open again/);
  assert.equal(s.lock_b_tx, undefined);
  assert.equal((await w.server.store.get("listing", t.id)).status, "open");
  // The buyer is told, after the answer has come three times, and its refund is on watch.
  let lost = t;
  for (let i = 0; i < 2; i++) { lost = await x.taker.takerStep(lost); assert.equal(lost.phase, "taken"); assert.match(lost.note, /Checking with the server again/); }
  lost = await x.taker.takerStep(lost);
  assert.equal(lost.phase, "lost");
  assert.match(lost.note, /turned this request down/);
  assert.equal((await w.server.store.list("refund", ["pending"])).length, 1);
  // A good answer in between resets the count.
  const w2 = world();
  const y = await start(w2, "xbt");
  let t2 = await taken(w2, y);
  const api = y.taker.api;
  let refuse = 2;
  y.taker.api = async (method, path, ...rest) => { if (path.endsWith("/swap") && refuse-- > 0) throw Object.assign(new Error("gone"), { status: 404 }); return api(method, path, ...rest); };
  for (let i = 0; i < 2; i++) t2 = await y.taker.takerStep(t2);
  assert.equal(t2.lost_votes, 2);
  t2 = await y.taker.takerStep(t2);
  assert.equal(t2.lost_votes, 0);
  assert.equal(t2.phase, "taken");
});

test("what the server answers to a take decides what the buyer's page does next", async () => {
  const run = async (status, message) => {
    const w = world();
    const x = await start(w, "xbt");
    let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
    w.pay("btc", t.lock_a_address, t.amount);
    w.ledgers.btc.mine();
    const api = x.taker.api;
    x.taker.api = async (method, path, ...rest) => {
      if (path.endsWith("/take")) throw Object.assign(new Error(message), status ? { status } : {});
      if (path.endsWith("/swap") && status === 409) throw Object.assign(new Error("busy"), { status: 500 });
      return api(method, path, ...rest);
    };
    const notes = [];
    for (let i = 0; i < 3; i++) { t = await x.taker.takerStep(t); notes.push(`${t.phase}: ${t.note}`); }
    return { w, x, t, notes };
  };
  // Refused as malformed: given up on after three answers, the refund left with the server.
  let r = await run(400, "take: Refused");
  assert.equal(r.t.phase, "lost");
  assert.match(r.t.note, /could not accept this payment for the listing \(take: Refused\)/);
  assert.match(r.notes[0], /^paid: Checking with the server again/);
  assert.equal(r.t.refund_left, true);
  // A server in trouble: wait, sign nothing new, lose nothing.
  r = await run(500, "upstream");
  assert.equal(r.t.phase, "paid");
  assert.match(r.t.note, /Waiting to tell the seller \(upstream\)/);
  // No answer at all: the same.
  r = await run(undefined, "offline");
  assert.equal(r.t.phase, "paid");
  // "Already taken", and the server cannot say by whom: wait.
  r = await run(409, "the listing is taken");
  assert.equal(r.t.phase, "paid");
  assert.match(r.t.note, /Waiting for the server/);
  // A server that will not keep the refund: the page says it is on its own.
  const w = world();
  const x = await start(w, "xbt");
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  w.pay("btc", t.lock_a_address, t.amount - 5000);
  w.ledgers.btc.mine();
  const api = x.taker.api;
  x.taker.api = async (method, path, ...rest) => { if (path === "/api/refunds") throw new Error("no"); return api(method, path, ...rest); };
  t = await x.taker.takerStep(t);
  assert.equal(t.phase, "lost");
  assert.equal(t.refund_left, false);
  assert.match(t.note, /this page sends it when it is open at that time/);
});

test("a second report of the same lock is fine; a report the server refuses is kept as an error", async () => {
  const w = world();
  const x = await start(w, "xbt");
  await taken(w, x);
  let s = await x.seller.sellerStep(x.s);
  s = await x.seller.sellerStep(s);
  // The report reaches the server, but the answer is lost: the page thinks it failed.
  const api = x.seller.api;
  let once = true;
  x.seller.api = async (method, path, ...rest) => { const out = await api(method, path, ...rest); if (path.endsWith("/locked") && once) { once = false; throw new Error("timeout"); } return out; };
  s = await x.seller.sellerStep(s);
  assert.equal(s.reported, false);
  s = await x.seller.sellerStep(s);
  assert.equal(s.reported, true, "the server says 'already locked', and its lock is this one");
  assert.equal(s.report_error, undefined);
  // The server holds a different lock for this listing: that is not this page's, and it says so.
  const w2 = world();
  const y = await start(w2, "xbt");
  await taken(w2, y);
  let s2 = await y.seller.sellerStep(y.s);
  s2 = await y.seller.sellerStep(s2);
  const api2 = y.seller.api;
  y.seller.api = async (method, path, ...rest) => {
    if (path.endsWith("/locked")) throw Object.assign(new Error("the listing is locked"), { status: 409 });
    if (path.endsWith("/swap")) return { ...(await api2(method, path, ...rest)), lock_b_txid: "ee".repeat(32) };
    return api2(method, path, ...rest);
  };
  s2 = await y.seller.sellerStep(s2);
  assert.equal(s2.reported, false);
  assert.equal(s2.report_error, "the listing is locked");
});

// ---- fourth batch

test("a seller's lock that drops out of the mempool is sent again, but not once it is too late to be of use", async () => {
  const w = world();
  const x = await start(w, "xbt");
  await taken(w, x);
  let s = await sellerLocks(w, x);
  const id = s.lock_b_tx.txid;
  const drop = () => { w.ledgers.xbt.txs.delete(id); for (const [k, v] of w.ledgers.xbt.spent) if (v === id) w.ledgers.xbt.spent.delete(k); };
  drop();
  s = await x.seller.sellerStep(s);
  assert.ok(w.ledgers.xbt.txs.has(id), "sent again");
  // Unconfirmed and still there: sent again does no harm, and nothing is doubled.
  const n = w.ledgers.xbt.txs.size;
  s = await x.seller.sellerStep(s);
  assert.equal(w.ledgers.xbt.txs.size, n);
  // Exactly three hours before its refund time it is still sent; a second later it is not.
  drop();
  w.advance(s.refund_time - 3 * 3600);
  s = await x.seller.sellerStep(s);
  assert.ok(w.ledgers.xbt.txs.has(id));
  drop();
  w.advance(s.refund_time - 3 * 3600 + 1);
  s = await x.seller.sellerStep(s);
  assert.ok(!w.ledgers.xbt.txs.has(id), "too late to help the buyer: left alone");
  // A confirmed lock is never sent again.
  const w2 = world();
  const y = await start(w2, "xbt");
  await taken(w2, y);
  let s2 = await sellerLocks(w2, y);
  w2.ledgers.xbt.mine(1);
  let posts = 0;
  for (const e of w2.ledgers.xbt.explorers(3)) w2.ledgers.xbt.lie(e, (path, honest, method) => { if (method === "POST") posts++; return method === "POST" ? undefined : honest; });
  s2 = await y.seller.sellerStep(s2);
  assert.equal(posts, 0);
});

test("the lock is built from confirmed coins only, and a buyer who answers too late is turned down", async () => {
  const w = world();
  const x = await start(w, "xbt");
  const t = await taken(w, x);
  // More coins arrive at the deposit address, unconfirmed.
  w.pay("xbt", x.s.deposit_address, 5_000_000);
  let s = await x.seller.sellerStep(x.s);
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "locking");
  assert.equal(swap({ op: "tx_info", tx: s.lock_b_tx.hex }).inputs.length, 1, "the unconfirmed coin is not spent");

  // The seller comes back with less than twenty hours left on the buyer's lock.
  const w2 = world();
  const y = await start(w2, "xbt");
  const t2 = await taken(w2, y);
  w2.advance(t2.refund_time - 20 * 3600 + 1);
  let s2 = await y.seller.sellerStep(y.s);
  s2 = await y.seller.sellerStep(s2);
  assert.equal(s2.phase, "listed");
  assert.match(s2.note, /could not be used \(.*TooLate.*\)\. The listing is open again/);
  assert.equal(s2.lock_b_tx, undefined);
  assert.equal((await w2.server.store.get("listing", t2.id)).status, "open");
  // With exactly twenty hours left it still locks.
  const w3 = world();
  const z = await start(w3, "xbt");
  const t3 = await taken(w3, z);
  w3.advance(t3.refund_time - 20 * 3600);
  let s3 = await z.seller.sellerStep(z.s);
  s3 = await z.seller.sellerStep(s3);
  assert.equal(s3.phase, "locking", s3.note);
  assert.ok(t);
});

test("the seller's page follows what became of its listing on the server", async () => {
  const w = world();
  const x = await start(w, "xbt");
  const id = x.s.id;
  const setStatus = async (status, swapOf) => { const l = await w.server.store.get("listing", id); if (swapOf !== undefined) l.swap = swapOf; await w.server.store.put("listing", id, status, l); };
  // Still listed locally; the server has ended it.
  for (const status of ["cancelled", "expired"]) {
    await setStatus(status);
    const s = await x.seller.sellerStep(structuredClone(x.s));
    assert.equal(s.phase, status);
    assert.match(s.note, new RegExp(`The listing is ${status}\\. If coins are still at its deposit address`));
  }
  // The server shows a swap this browser knows nothing of: say so, sign nothing.
  for (const status of ["locked", "done", "abandoned"]) {
    await setStatus(status);
    const s = await x.seller.sellerStep(structuredClone(x.s));
    assert.equal(s.phase, "listed");
    assert.match(s.note, /already swapped, but this browser has no record of it/);
  }
  await setStatus("open");
  assert.match((await x.seller.sellerStep(structuredClone(x.s))).note, /Funded and on the board/);

  // Taken locally; then the take is gone, or the listing has moved on.
  const t = await taken(w, x);
  let s = await x.seller.sellerStep(x.s);
  assert.equal(s.phase, "taken");
  const real = x.seller.api;
  x.seller.api = async (method, path, ...rest) => { if (path.endsWith("/swap")) throw Object.assign(new Error("not taken"), { status: 404 }); return real(method, path, ...rest); };
  assert.equal((await x.seller.sellerStep(structuredClone(s))).phase, "listed");
  x.seller.api = async (method, path, ...rest) => { if (path.endsWith("/swap")) throw Object.assign(new Error("busy"), { status: 500 }); return real(method, path, ...rest); };
  await assert.rejects(x.seller.sellerStep(structuredClone(s)), /busy/);
  x.seller.api = real;
  await setStatus("expired");
  let gone = await x.seller.sellerStep(structuredClone(s));
  assert.equal(gone.phase, "expired");
  assert.match(gone.note, /ran out of time before you answered/);
  await setStatus("reserved");
  gone = await x.seller.sellerStep(structuredClone(s));
  assert.equal(gone.phase, "taken", "any other state: wait, do nothing");
  assert.equal(gone.lock_b_tx, undefined);
  assert.ok(t);
});

test("what the buyer's page makes of the seller's answer", async () => {
  // An answer that cannot be read: given up on after three tries.
  let w = world();
  let { x, t } = await locked(w);
  const real = x.taker.api;
  x.taker.api = async (method, path, ...rest) => { const out = await real(method, path, ...rest); return path.endsWith("/swap") ? { ...out, locked: { ...out.locked, lock_b_tx: "zz" } } : out; };
  let r = t;
  for (let i = 0; i < 2; i++) { r = await x.taker.takerStep(r); assert.equal(r.phase, "taken"); }
  r = await x.taker.takerStep(r);
  assert.equal(r.phase, "lost");
  assert.match(r.note, /answer could not be read/);
  // A lock that does not pay what was agreed: given up on at once, the secret unshown.
  w = world();
  ({ x, t } = await locked(w));
  const real2 = x.taker.api;
  x.taker.api = async (method, path, ...rest) => { const out = await real2(method, path, ...rest); return path.endsWith("/swap") ? { ...out, locked: { ...out.locked, refund_b_time: out.locked.refund_b_time + 1 } } : out; };
  r = await x.taker.takerStep(t);
  assert.equal(r.phase, "lost");
  assert.match(r.note, /did not check out \(Refused/);
  // "Forbidden" and "gone" both mean the seller turned it down; a server in trouble means wait.
  for (const [status, phase] of [[403, "lost"], [404, "lost"], [500, "taken"], [undefined, "taken"]]) {
    w = world();
    const y = await start(w, "xbt");
    let t2 = await taken(w, y);
    y.taker.api = async (method, path) => { if (path.endsWith("/swap")) throw Object.assign(new Error("x"), status ? { status } : {}); return {}; };
    for (let i = 0; i < 3; i++) t2 = await y.taker.takerStep(t2);
    assert.equal(t2.phase, phase, String(status));
    if (phase === "taken") assert.match(t2.note, /Waiting for the server \(x\)/);
  }
  // A payment of the wrong size, confirmed, with nothing else there: the page takes it for what it is.
  w = world();
  const z = await start(w, "xbt");
  let t3 = await z.taker.take(z.listing, { receive: z.takerGets, refund: z.takerRefund });
  w.pay("btc", t3.lock_a_address, 123_456);
  t3 = await z.taker.takerStep(t3);
  assert.match(t3.note, /Waiting for your payment/, "unconfirmed, it is not yet judged");
  w.ledgers.btc.mine();
  t3 = await z.taker.takerStep(t3);
  assert.equal(t3.phase, "lost");
  assert.match(t3.note, /A payment of 123456 sats arrived, not 15000000/);
  assert.equal(t3.lock_a_txid.length, 64);
});

// ---- no answer keeps the buyer from its refund

test("whatever the server keeps saying, the buyer's page sends its refund when it is due", async () => {
  // Each of these servers would otherwise hold the page in a waiting state for ever.
  const SERVERS = {
    "an answer that cannot be read": (out) => ({ ...out, locked: { refund_b_time: 1_900_000_000, lock_b_tx: "zz", claim_b_esig: "00" } }),
    "a lock that is never on chain": (out) => ({ ...out, locked: { refund_b_time: 1_900_000_000, lock_b_tx: null, claim_b_esig: "00" }, fake: true }),
    "no answer at all": () => { throw new Error("offline"); },
    "an error every time": () => { throw Object.assign(new Error("busy"), { status: 500 }); },
    "the seller has not answered": (out) => ({ ...out, locked: null }),
  };
  for (const [what, answer] of Object.entries(SERVERS)) {
    const w = world();
    const x = await start(w, "xbt");
    let t = await taken(w, x);
    const real = x.taker.api;
    // A real lock transaction that was never published, for the "never on chain" case.
    const ghost = swap({ op: "pay", chain: "xbt", key: key(92), utxos: [{ txid: "77".repeat(32), vout: 0, value: 50_000_000 }], dest: addr(93).script, amount: 40_000_000, fee_rate: 2000, change: addr(94).script }).hex;
    x.taker.api = async (method, path, ...rest) => {
      if (!path.endsWith("/swap")) { if (path === "/api/refunds") throw new Error("no"); return real(method, path, ...rest); }
      const out = answer(await real(method, path, ...rest));
      if (out.fake) out.locked.lock_b_tx = ghost;
      return out;
    };
    for (let i = 0; i < 5; i++) t = await x.taker.takerStep(t);
    assert.equal(w.ledgers.btc.received(x.takerRefund), 0, what);
    // The watchtower is silent too. The refund time passes.
    w.advance(t.refund_time + 3601);
    for (let i = 0; i < 2; i++) t = await x.taker.takerStep(t);
    w.ledgers.btc.mine(2);
    assert.ok(w.ledgers.btc.received(x.takerRefund) > x.want - 2000, `${what}: the payment came back`);
    t = await x.taker.takerStep(t);
    assert.equal(t.phase, "refunded", what);
  }
  // A seller's lock that is on chain but never gets its confirmations: the same.
  const w = world();
  const x = await start(w, "btc"); // the seller locks BTC here; one confirmation is asked
  let t = await taken(w, x);
  await sellerLocks(w, x);
  for (let i = 0; i < 3; i++) t = await x.taker.takerStep(t);
  assert.match(t.note, /confirming: 0 of 1/);
  w.advance(t.refund_time + 3601);
  w.ledgers.xbt.mine(1, []);
  t = await x.taker.takerStep(t);
  assert.match(t.note, /refund has been sent/);
  // And a server that will not take the take: after the refund time the page stops asking.
  const w2 = world();
  const y = await start(w2, "xbt");
  let t2 = await y.taker.take(y.listing, { receive: y.takerGets, refund: y.takerRefund });
  w2.pay("btc", t2.lock_a_address, t2.amount);
  w2.ledgers.btc.mine();
  const real2 = y.taker.api;
  y.taker.api = async (method, path, ...rest) => { if (path.endsWith("/take")) throw Object.assign(new Error("taken"), { status: 409 }); if (path.endsWith("/swap")) throw Object.assign(new Error("busy"), { status: 500 }); return real2(method, path, ...rest); };
  for (let i = 0; i < 4; i++) t2 = await y.taker.takerStep(t2);
  assert.equal(t2.phase, "paid");
  w2.advance(t2.refund_time + 3601);
  t2 = await y.taker.takerStep(t2);
  assert.match(t2.note, /refund has been sent/);
  w2.ledgers.btc.mine(2);
  assert.equal((await y.taker.takerStep(t2)).phase, "refunded");
});

test("once its claim is out, the buyer's page never sends its refund, however long the payout takes", async () => {
  const w = world();
  const { x, t } = await locked(w);
  let r = t;
  for (let i = 0; i < 3; i++) r = await x.taker.takerStep(r);
  assert.equal(r.claim_sent, true);
  w.ledgers.xbt.mine(2);
  r = await x.taker.takerStep(r);
  assert.equal(r.phase, "done");
  // Nobody pays the seller (server down, seller away). The buyer's refund time passes.
  w.advance(t.refund_time + 3601);
  const refunds = () => [...w.ledgers.btc.txs.values()].filter((tx) => tx.info.lock_time > 500_000_000).length;
  for (const phase of ["done", "claiming"]) {
    const page = { ...structuredClone(r), phase };
    for (let i = 0; i < 3; i++) await x.taker.takerStep(structuredClone(page));
    assert.equal(refunds(), 0, `in phase ${phase} the refund stays unsent: the coin is the seller's now`);
  }
  assert.equal(w.ledgers.btc.received(x.takerRefund), 0);
  // The seller, back at last, is still paid.
  let s = await x.seller.sellerStep(await x.seller.store.get(`swap/${t.id}`));
  w.ledgers.btc.mine(2);
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "done");
  assert.ok(w.ledgers.btc.received(x.sellerGets) > x.want - 12_000);
});

// ---- fifth batch: defaults, finished records, messages that must say why

import { CONFIRMATIONS, FINAL, pick as pickCoins } from "../flow.mjs";

test("defaults and constants are the ones the specification states", async () => {
  assert.deepEqual(CONFIRMATIONS, { btc: 2, xbt: 6 });
  assert.deepEqual(FINAL, ["done", "refunded", "cancelled", "expired", "relisted"]);
  const w = world();
  // A page made with no clock and no confirmation counts uses the device's time and the defaults.
  const p = w.party();
  const bare = new Flow({ swap, chains: p.chains, api: p.api, store: p.store });
  assert.deepEqual(bare.confirmations, { btc: 2, xbt: 6 });
  assert.equal(bare.network, "main");
  const now = bare.clock();
  assert.ok(Number.isInteger(now) && Math.abs(now - Date.now() / 1000) < 5, "seconds, not milliseconds");
  // The spend check answers with the spender's id, or null for anything that is not a spend.
  const v = verifier(swap);
  assert.equal(v("zz", "00".repeat(32), 0), null);
  assert.equal(v("", "00".repeat(32), 0), null);
  const pay = swap({ op: "pay", chain: "btc", key: key(90), utxos: [{ txid: "ab".repeat(32), vout: 3, value: 90_000 }], dest: addr(1).script, amount: 50_000, fee_rate: 2000, change: addr(2).script });
  assert.equal(v(pay.hex, "ab".repeat(32), 3), pay.txid);
  assert.equal(v(pay.hex, "ab".repeat(32), 2), null);
  assert.equal(p.txid(pay.hex), pay.txid);
  // Coins of one transaction keep their output order when their values are equal.
  const same = [{ txid: "c".repeat(64), vout: 2, value: 5000 }, { txid: "c".repeat(64), vout: 0, value: 5000 }, { txid: "b".repeat(64), vout: 9, value: 5000 }];
  assert.deepEqual(pickCoins(same, Infinity, 9).map((u) => `${u.txid[0]}${u.vout}`), ["b9", "c0", "c2"]);
});

test("a finished record is left as it is, whatever is asked of it", async () => {
  const w = world();
  const { x, t, s } = await locked(w);
  for (const phase of ["done", "refunded", "cancelled", "expired", "relisted"]) {
    const rec = { ...structuredClone(s), phase, note: "kept" };
    const sent = w.ledgers.xbt.txs.size + w.ledgers.btc.txs.size;
    const out = await x.seller.sellerStep(structuredClone(rec));
    assert.equal(out.phase, phase);
    assert.equal(out.note, "kept", `a seller's ${phase} record is not stepped`);
    assert.equal(w.ledgers.xbt.txs.size + w.ledgers.btc.txs.size, sent, "and nothing is sent for it");
  }
  for (const phase of ["done", "refunded"]) {
    const rec = { ...structuredClone(t), phase, note: "kept" };
    const out = await x.taker.takerStep(structuredClone(rec));
    assert.equal(out.phase, phase);
    assert.equal(out.note, "kept");
  }
  // step() goes by the record's role.
  assert.equal((await x.seller.step({ ...structuredClone(s), phase: "done", note: "kept" })).role, "seller");
  assert.equal((await x.taker.step({ ...structuredClone(t), phase: "done", note: "kept" })).role, "taker");
  // A new listing starts unfunded.
  const fresh = await w.party().list({ sell: "xbt", amount: 40_000_000, want: 15_000_000, receive: addr(1).address, refund: addr(2).address });
  assert.equal(fresh.funded, false);
  assert.equal(fresh.was_funded, undefined);
});

test("when a transaction cannot be published the page says why, in the explorer's words or its own", async () => {
  const refusing = (w, chain, text) => { for (const e of w.ledgers[chain].explorers(3)) w.ledgers[chain].lie(e, (path, honest, method) => (method === "POST" ? text : honest)); };
  // The buyer's claim.
  for (const [explorers, expected] of [["down", /Could not publish yet: connection refused\. Keep this page open/]]) {
    const w = world();
    const { x, t } = await locked(w);
    refusing(w, "xbt", explorers);
    let r = t;
    for (let i = 0; i < 3; i++) r = await x.taker.takerStep(r);
    assert.equal(r.phase, "claiming");
    assert.match(r.note, expected);
    // Published at last, it reports its confirmations.
    refusing(w, "xbt", undefined);
    for (const e of w.ledgers.xbt.explorers(3)) w.ledgers.xbt.lie(e, null);
    r = await x.taker.takerStep(r);
    assert.match(r.note, /^Your coins are on their way\.$/);
    r = await x.taker.takerStep(r);
    assert.match(r.note, /on their way \(0 of 2 confirmations\)/);
    w.ledgers.xbt.mine(1);
    r = await x.taker.takerStep(r);
    assert.match(r.note, /1 of 2 confirmations/);
  }
  // The buyer's refund.
  const w = world();
  const x = await start(w, "xbt");
  let t = await taken(w, x);
  w.advance(t.refund_time + 3601);
  for (const e of w.ledgers.btc.explorers(3)) w.ledgers.btc.lie(e, (path, honest, method) => (method === "POST" ? "down" : honest));
  t = await x.taker.takerStep(t);
  assert.match(t.note, /Your refund is due; could not publish it yet \(connection refused\)/);
  for (const e of w.ledgers.btc.explorers(3)) w.ledgers.btc.lie(e, null);
  t = await x.taker.takerStep(t);
  assert.match(t.note, /^Your refund has been sent and is confirming\.$/);
  // Sent before and still unconfirmed, with the explorers refusing to take it again: it is on its way, not "could not".
  for (const e of w.ledgers.btc.explorers(3)) w.ledgers.btc.lie(e, (path, honest, method) => (method === "POST" ? "down" : honest));
  t = await x.taker.takerStep(t);
  assert.match(t.note, /^Your refund has been sent and is confirming\.$/);
  // The seller's lock, and the seller's deposit going home: the page's own words when the explorer gives none.
  const w2 = world();
  const y = await start(w2, "xbt");
  await taken(w2, y);
  let s = await y.seller.sellerStep(y.s);
  const quiet = { tip: y.seller.chains.xbt.tip.bind(y.seller.chains.xbt), tx: y.seller.chains.xbt.tx.bind(y.seller.chains.xbt), utxos: y.seller.chains.xbt.utxos.bind(y.seller.chains.xbt), spends: y.seller.chains.xbt.spends.bind(y.seller.chains.xbt), feeRate: y.seller.chains.xbt.feeRate.bind(y.seller.chains.xbt), broadcast: async () => ({ accepted: 0, errors: [] }) };
  y.seller.chains.xbt = quiet;
  s = await y.seller.sellerStep(s);
  assert.match(s.note, /Could not publish the lock yet: no explorer answered$/);
  const w3 = world();
  const z = await start(w3, "xbt");
  z.seller.chains.xbt.broadcast = async () => ({ accepted: 0, errors: [] });
  await assert.rejects(z.seller.cancel(z.s), /could not send the deposit back yet: no explorer answered$/);
  z.seller.chains.xbt.broadcast = async () => ({ accepted: 0, errors: ["mempool full"] });
  await assert.rejects(z.seller.cancel(await z.seller.store.get(`swap/${z.s.id}`)), /could not send the deposit back yet: mempool full$/);
});

test("fee and amount messages name the chain; a fee of exactly a tenth is allowed", async () => {
  const w = world();
  const x = await start(w, "xbt");
  const f = w.party();
  const terms = (over) => ({ ...x.listing.terms, ...over });
  await assert.rejects(f.checkFees(terms({ fee_rate_b: 20_001 })), /mining fee for XBT is far above/);
  await assert.rejects(f.checkFees(terms({ fee_rate_a: 20_001 })), /mining fee for SPM is far above/);
  // 200 vbytes at 10 sat/vB is 2,000 sats: a tenth of 20,000 exactly.
  await f.checkFees(terms({ fee_rate_a: 10_000, amount_a: 20_000 }));
  await assert.rejects(f.checkFees(terms({ fee_rate_a: 10_001, amount_a: 20_000 })), /amount of SPM is too small/);
  await assert.rejects(f.checkFees(terms({ fee_rate_b: 10_001, amount_b: 20_000 })), /amount of XBT is too small/);
  // A listing whose deposit covers exactly what it sells is funded.
  const l = structuredClone(x.listing);
  const funded = w.ledgers.xbt.received(x.s.deposit_address);
  assert.ok(funded >= l.deposit_sats);
  assert.equal((await w.party().take({ ...l, deposit_sats: l.terms.amount_b }, { receive: x.takerGets, refund: x.takerRefund })).phase, "pay");
});

test("stray payments: what is refunded, what is ignored, and when the hold has run out", async () => {
  const w = world();
  const x = await start(w, "xbt");
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  // Exactly 2,000 sats is not worth a refund of its own; 2,001 is.
  w.pay("btc", t.lock_a_address, 2_000);
  w.pay("btc", t.lock_a_address, 2_001);
  w.ledgers.btc.mine();
  w.pay("btc", t.lock_a_address, 9_999); // unconfirmed: not judged yet
  t = await x.taker.takerStep(t);
  assert.equal(t.phase, "lost");
  assert.match(t.note, /A payment of 2001 sats arrived/);
  assert.equal(Object.keys(t.extra_refunds).length, 1);
  // The same refund is not made twice over.
  const made = t.extra_refunds[Object.keys(t.extra_refunds)[0]];
  t.phase = "pay";
  t = await x.taker.takerStep(t);
  assert.equal(t.extra_refunds[Object.keys(t.extra_refunds)[0]], made);
  // The hold: at its last second the page still waits; past it, it says not to pay.
  const w2 = world();
  const y = await start(w2, "xbt");
  let t2 = await y.taker.take(y.listing, { receive: y.takerGets, refund: y.takerRefund });
  w2.advance(t2.reserved_until);
  t2 = await y.taker.takerStep(t2);
  assert.match(t2.note, /Waiting for your payment of 15000000 sats/);
  w2.advance(t2.reserved_until + 1);
  t2 = await y.taker.takerStep(t2);
  assert.match(t2.note, /do not pay now/);
  // A payment seen while the server cannot extend the hold: the page carries on with the hold it has.
  const w3 = world();
  const z = await start(w3, "xbt");
  let t3 = await z.taker.take(z.listing, { receive: z.takerGets, refund: z.takerRefund });
  const until = t3.reserved_until;
  w3.pay("btc", t3.lock_a_address, t3.amount);
  w3.advance(until - 60);
  const real = z.taker.api;
  z.taker.api = async (method, path, ...rest) => { if (path.endsWith("/reserve")) throw new Error("offline"); return real(method, path, ...rest); };
  t3 = await z.taker.takerStep(t3);
  assert.equal(t3.reserved_until, until);
  assert.match(t3.note, /first confirmation/);
});

// ---- sixth batch: survivors a sharper assertion can reach

test("the seller's page: a failed rejection is an error, a locked listing elsewhere is left alone, and the reasons are told apart", async () => {
  // The server will not take the rejection of a bad take: the page says so and stays where it is.
  const w = world();
  const x = await start(w, "xbt");
  const t = await taken(w, x);
  const l = await w.server.store.get("listing", t.id);
  l.swap.take.claim_a_esig = l.swap.take.claim_a_esig.slice(0, 100) + (l.swap.take.claim_a_esig[100] === "0" ? "1" : "0") + l.swap.take.claim_a_esig.slice(101);
  await w.server.store.put("listing", t.id, "taken", l);
  let s = await x.seller.sellerStep(x.s);
  const real = x.seller.api;
  x.seller.api = async (method, path, ...rest) => { if (path.endsWith("/reject")) throw Object.assign(new Error("server error"), { status: 500 }); return real(method, path, ...rest); };
  await assert.rejects(x.seller.sellerStep(structuredClone(s)), /server error/);
  assert.equal((await x.seller.store.get(`swap/${t.id}`)).phase, "taken", "the record did not move");
  // "Already not taken" from the server is as good as done.
  x.seller.api = async (method, path, ...rest) => { if (path.endsWith("/reject")) throw Object.assign(new Error("the listing is open"), { status: 409 }); return real(method, path, ...rest); };
  assert.equal((await x.seller.sellerStep(structuredClone(s))).phase, "listed");

  // Another browser has locked for this listing: this one waits in "taken", with the server's word for it.
  const w2 = world();
  const y = await start(w2, "xbt");
  await taken(w2, y);
  const other = w2.party();
  let copy = await y.seller.sellerStep(structuredClone(y.s)); // this browser's record, at "a buyer has paid"
  copy = structuredClone(copy);
  await other.store.set(`swap/${y.s.id}`, structuredClone(copy));
  await sellerLocks(w2, y);
  const s2 = await other.sellerStep(copy);
  assert.equal(s2.phase, "taken");
  assert.equal(s2.lock_b_tx, undefined);
  assert.match(s2.note, /The listing is locked/);

  // A page that never saw its deposit, finding it short: "top it up", not "already spent".
  const w3 = world();
  const z = await start(w3, "xbt");
  await taken(w3, z);
  const blind = w3.party();
  const rec = { ...structuredClone(z.s), funded: false, was_funded: undefined, coins: undefined, phase: "taken" };
  delete rec.was_funded; delete rec.coins;
  w3.ledgers.xbt.txs.clear(); w3.ledgers.xbt.spent.clear();
  const out = await blind.sellerStep(rec);
  assert.match(out.note, /does not cover the listing\. Top it up/);
  // A never-funded listing stays never-funded on the record.
  const w4 = world();
  const fresh = w4.party();
  let r4 = await fresh.list({ sell: "xbt", amount: 40_000_000, want: 15_000_000, receive: addr(1).address, refund: addr(2).address });
  r4 = await fresh.sellerStep(r4);
  assert.equal(r4.funded, false);
  assert.equal(r4.was_funded, undefined);

  // A record whose key has already locked once is turned down, not mistaken for a short deposit.
  const w5 = world();
  const v = await start(w5, "xbt");
  await taken(w5, v);
  let s5 = await v.seller.sellerStep(v.s);
  const before = structuredClone(s5);
  s5 = await v.seller.sellerStep(s5);
  assert.equal(s5.phase, "locking");
  // The same step again from the newer key state but the older phase (a half-written record).
  const half = { ...before, state: s5.state };
  const again = await w5.party().sellerStep.call(Object.assign(w5.party(), { store: v.seller.store, api: v.seller.api }), half);
  assert.equal(again.phase, "listed");
  assert.match(again.note, /could not be used \(AlreadyLocked/);
});

test("the seller's cancel tells a server error from a listing that is merely busy", async () => {
  const w = world();
  const x = await start(w, "xbt");
  const real = x.seller.api;
  // Only the cancel request fails; the listing itself can still be read, and is open.
  x.seller.api = async (method, path, ...rest) => { if (path.endsWith("/cancel")) throw Object.assign(new Error("server error"), { status: 500 }); return real(method, path, ...rest); };
  await assert.rejects(x.seller.cancel(x.s), (e) => e.message === "server error");
  assert.equal(w.ledgers.xbt.received(x.sellerRefund), 0);
  // The server says "not now" (409) and shows the listing reserved: the page reports that.
  await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  x.seller.api = real;
  await assert.rejects(x.seller.cancel(x.s), /the listing is reserved right now/);
});

test("the buyer's page: the confirmed payment is the one used; a take that already went through is not lost; a wrong clock at collecting is an error, not the end", async () => {
  // Two payments of the exact amount, the first still unconfirmed: the confirmed one is the swap's.
  const w = world();
  const x = await start(w, "xbt");
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  const first = w.pay("btc", t.lock_a_address, t.amount);
  w.ledgers.btc.mine();
  // Put an unconfirmed twin ahead of it in every list the explorers give.
  const second = w.pay("btc", t.lock_a_address, t.amount);
  const txs = w.ledgers.btc.txs, a = txs.get(first), b = txs.get(second);
  txs.delete(first); txs.delete(second); txs.set(second, b); txs.set(first, a);
  t = await x.taker.takerStep(t);
  assert.equal(t.phase, "taken", t.note);
  assert.equal(t.lock_a_txid, first);

  // The take reached the server but the answer was lost: on the next try the server says
  // "taken", the page asks whose, finds it is its own, and goes on.
  const w2 = world();
  const y = await start(w2, "xbt");
  let t2 = await y.taker.take(y.listing, { receive: y.takerGets, refund: y.takerRefund });
  w2.pay("btc", t2.lock_a_address, t2.amount);
  w2.ledgers.btc.mine();
  const real = y.taker.api;
  let lose = true;
  y.taker.api = async (method, path, ...rest) => { const out = await real(method, path, ...rest); if (path.endsWith("/take") && lose) { lose = false; throw new Error("timeout"); } return out; };
  t2 = await y.taker.takerStep(t2);
  assert.equal(t2.phase, "paid");
  t2 = await y.taker.takerStep(t2);
  assert.equal(t2.phase, "taken", t2.note);
  assert.equal(t2.lost_votes, 0);
  assert.equal(t2.refund_left, true);

  // "Taken", and then "no such swap" three times: the listing went to someone else or was withdrawn.
  const w3 = world();
  const z = await start(w3, "xbt");
  let t3 = await z.taker.take(z.listing, { receive: z.takerGets, refund: z.takerRefund });
  w3.pay("btc", t3.lock_a_address, t3.amount);
  w3.ledgers.btc.mine();
  const real3 = z.taker.api;
  z.taker.api = async (method, path, ...rest) => {
    if (path.endsWith("/take")) throw Object.assign(new Error("the listing is cancelled"), { status: 409 });
    if (path.endsWith("/swap")) throw Object.assign(new Error("not taken"), { status: 404 });
    return real3(method, path, ...rest);
  };
  for (let i = 0; i < 2; i++) { t3 = await z.taker.takerStep(t3); assert.equal(t3.phase, "paid"); }
  t3 = await z.taker.takerStep(t3);
  assert.equal(t3.phase, "lost");
  assert.match(t3.note, /Someone else took this listing first, or it was withdrawn/);

  // The device's clock is wrong when the time comes to collect: nothing is given up, the page reports it.
  const w4 = world();
  const { x: q, t: t4 } = await locked(w4);
  q.taker.clock = () => w4.clock() + 9 * 3600;
  await assert.rejects(q.taker.takerStep(structuredClone(t4)), /clock is ahead/);
  assert.equal((await q.taker.store.get(`swap/${t4.id}`)).phase, "taken");
  q.taker.clock = () => w4.clock();
  let r = t4;
  for (let i = 0; i < 3; i++) r = await q.taker.takerStep(r);
  assert.equal(r.phase, "claiming");
});

test("step() goes to the seller's steps for a seller's record and the buyer's for a buyer's", async () => {
  const w = world();
  const x = await start(w, "xbt");
  const s = await x.seller.step(structuredClone(x.s));
  assert.match(s.note, /Funded and on the board/, "a seller's record got the seller's step");
  const t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  assert.match((await x.taker.step(structuredClone(t))).note, /Waiting for your payment/);
});

test("small things the page must not trip over", async () => {
  // Only a payment too small to refund sits at the address, confirmed: the page keeps waiting.
  const w = world();
  const x = await start(w, "xbt");
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  w.pay("btc", t.lock_a_address, 1_500);
  w.ledgers.btc.mine();
  t = await x.taker.takerStep(t);
  assert.equal(t.phase, "pay");
  assert.match(t.note, /Waiting for your payment of 15000000 sats/);
  assert.equal(t.extra_refunds, undefined);

  // The seller reported a lock that is not on the chain at all: the buyer's page says so and waits.
  const w2 = world();
  const y = await start(w2, "xbt");
  let t2 = await taken(w2, y);
  const s2 = await sellerLocks(w2, y);
  const id = s2.lock_b_tx.txid;
  w2.ledgers.xbt.txs.delete(id);
  for (const [k, v] of w2.ledgers.xbt.spent) if (v === id) w2.ledgers.xbt.spent.delete(k);
  t2 = await y.taker.takerStep(t2);
  assert.equal(t2.phase, "taken");
  assert.match(t2.note, /It is not on chain yet/);

  // step() on a seller's record does the seller's work: the note is written anew.
  const blank = { ...structuredClone(y.s), phase: "listed", note: "" };
  const w3 = world();
  const z = await start(w3, "xbt");
  const out = await z.seller.step({ ...structuredClone(z.s), note: "" });
  assert.match(out.note, /Funded and on the board/);
  assert.ok(blank);
});

test("the times the page tells its user are the right times", async () => {
  const shown = (seconds) => new Date(seconds * 1000).toLocaleString();
  const w = world();
  const x = await start(w, "xbt");
  let t = await taken(w, x);
  // The buyer, waiting: the payment comes back an hour after the refund time (the chain's
  // median time runs about an hour behind).
  t = await x.taker.takerStep(t);
  assert.ok(t.note.includes(`your payment comes back after ${shown(t.refund_time + 3600)}.`), t.note);
  // The seller, locked: to look in again six hours before the buyer's refund time.
  let s = await sellerLocks(w, x);
  s = await x.seller.sellerStep(s);
  assert.equal(s.pay_deadline, t.refund_time);
  assert.ok(s.note.includes(`Look in again before ${shown(t.refund_time - 6 * 3600)} to be sure you were paid.`), s.note);
  // The same hour is named once the buyer has collected.
  w.ledgers.xbt.mine(2);
  for (let i = 0; i < 3; i++) t = await x.taker.takerStep(t);
  s = await x.seller.sellerStep(s);
  assert.ok(s.note.includes(`look in again before ${shown(t.refund_time - 6 * 3600)}.`), s.note);
  // The buyer whose swap fell through is told the same return time.
  const w2 = world();
  const y = await start(w2, "xbt");
  let t2 = await y.taker.take(y.listing, { receive: y.takerGets, refund: y.takerRefund });
  w2.pay("btc", t2.lock_a_address, 123_456);
  w2.ledgers.btc.mine();
  t2 = await y.taker.takerStep(t2);
  assert.ok(t2.note.includes(`comes back to your refund address after ${shown(t2.refund_time + 3600)};`), t2.note);
});

test("a buyer chooses how long its payment stays locked, within 22 to 48 hours", async () => {
  for (const hours of [22, 30, 48]) {
    const w = world();
    const x = await start(w, "xbt");
    const t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund, lockHours: hours });
    assert.equal(t.refund_time - w.clock(), hours * 3600, `${hours} h`);
  }
  for (const hours of [1, 21, 49]) {
    const w = world();
    const x = await start(w, "xbt");
    await assert.rejects(x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund, lockHours: hours }), /lock period/, `${hours} h is refused`);
  }
});

test("a seller that declines: the buyer's page sends its payment straight back, and never calls it paid out", async () => {
  for (const sell of ["xbt", "btc"]) {
    const w = world();
    const x = await start(w, sell, { email: "seller@example.org" });
    let t = await taken(w, x, { email: "buyer@example.org" });
    // The seller's page sees the buyer, then declines.
    let s = await x.seller.sellerStep(x.s);
    assert.equal(s.phase, "taken", s.note);
    s = await x.seller.decline(s);
    assert.equal(s.phase, "listed");
    assert.match(s.note, /declined/);
    assert.equal((await w.server.store.get("listing", s.id)).status, "open", "the listing opens again");
    assert.ok(w.mails.some((m) => m.to === "buyer@example.org" && /coming back/.test(m.subject)));
    // The buyer's page finds the signature, makes the cancel, keeps it, and sends it.
    t = await x.taker.takerStep(t);
    assert.equal(t.phase, "cancelling", t.note);
    assert.ok(t.cancel_tx && t.cancel_txid);
    w.ledgers[x.buy].mine();
    t = await x.taker.takerStep(t);
    assert.equal(t.phase, "cancelling", t.note);
    assert.match(t.note, /on its way back/);
    assert.doesNotMatch(t.note, /paid out/);
    w.ledgers[x.buy].mine();
    t = await x.taker.takerStep(t);
    assert.equal(t.phase, "refunded", t.note);
    assert.match(t.note, /declined and your payment has come back/);
    assert.ok(w.ledgers[x.buy].received(x.takerRefund) > x.want - 2000, "the payment came back, long before its refund time");
    assert.ok(w.clock() < t.refund_time - 20 * 3600);
    // The seller's page never locks for that payment, and its deposit is untouched.
    s = await x.seller.sellerStep(s);
    assert.equal(s.phase, "listed", s.note);
    assert.equal(s.lock_b_tx, undefined);
    await assert.rejects(x.seller.decline(s), /only a buyer who has paid/);
  }
});

// ---- Replay (Mike, 2026-12-04)

// A payment from coins both chains have: the same transaction on both.
function payBoth(w, chain, address, sats) {
  const dest = swap({ op: "address", address, network: "regtest" }).script;
  const prev = (++coin).toString(16).padStart(64, "0");
  // The coin it spends exists on both chains (from before they split).
  for (const c of ["btc", "xbt"]) w.ledgers[c].fund(swap({ op: "pay", chain, key: key(90), utxos: [{ txid: prev, vout: 0, value: sats + 60_000 }], dest: addr(90).script, amount: sats + 55_000, fee_rate: 2000, change: addr(91).script }).hex);
  const funding = swap({ op: "pay", chain, key: key(90), utxos: [{ txid: prev, vout: 0, value: sats + 60_000 }], dest: addr(90).script, amount: sats + 55_000, fee_rate: 2000, change: addr(91).script });
  for (const c of ["btc", "xbt"]) w.ledgers[c].mine();
  const tx = swap({ op: "pay", chain, key: key(90), utxos: [{ txid: funding.txid, vout: 0, value: sats + 55_000 }], dest, amount: sats, fee_rate: 2000, change: addr(91).script });
  w.ledgers[chain].fund(tx.hex);
  return tx;
}

test("a Bitcoin payment from coins XBT also has: the swap stops before the seller, and both copies come back", async () => {
  const w = world();
  const x = await start(w, "xbt"); // the buyer pays BTC
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  payBoth(w, "btc", t.lock_a_address, t.amount);
  t = await x.taker.takerStep(t);
  assert.equal(t.pay_seen_txid.length, 64, "the payment is shown as seen, with its id");
  w.ledgers.btc.mine();
  t = await x.taker.takerStep(t);
  assert.equal(t.twin, true);
  assert.equal(t.phase, "lost", t.note);
  assert.match(t.note, /also exist on the XBT chain/);
  assert.notEqual((await x.taker.api("GET", "/api/listings")).listings[0]?.status, "taken", "never passed to the seller");
  // The copy appears on XBT (anyone can replay it there).
  w.ledgers.xbt.fund(w.ledgers.btc.txs.get(t.lock_a_txid).hex);
  w.ledgers.xbt.mine();
  w.advance(t.refund_time + 3601);
  const back = (r) => Object.values(r.twin_refunds || {}).some((w) => w.copy && w.done);
  for (let i = 0; i < 8 && !(t.phase === "refunded" && back(t)); i++) {
    t = await x.taker.step(t);
    w.ledgers.btc.mine(); w.ledgers.xbt.mine();
  }
  assert.equal(t.phase, "refunded", t.note);
  assert.ok(back(t), "the XBT copy came back too");
});

test("an XBT payment from coins Bitcoin also has goes ahead, and its Bitcoin copy is refunded later", async () => {
  const w = world();
  const x = await start(w, "btc"); // the buyer pays XBT
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  payBoth(w, "xbt", t.lock_a_address, t.amount);
  w.ledgers.xbt.mine();
  t = await x.taker.takerStep(t);
  assert.equal(t.twin, true);
  assert.equal(t.phase, "taken", "XBT's signatures do not carry over to Bitcoin: the swap goes on");
});

test("a payment sent with the wrong wallet (to this swap's address on the other chain) comes back at the refund time", async () => {
  const w = world();
  const x = await start(w, "btc"); // the buyer should pay XBT
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  w.pay("btc", t.lock_a_address, 123_456); // a BTC wallet scanned the code
  w.ledgers.btc.mine();
  t = await x.taker.step(t);
  const [key, r] = Object.entries(t.twin_refunds || {})[0] || [];
  assert.ok(r, "the wrong-chain coin is seen and a refund made for it");
  assert.equal(r.copy, false);
  assert.equal(r.value, 123_456);
  w.advance(t.refund_time + 3601);
  for (let i = 0; i < 6 && !t.twin_refunds[key].done; i++) { t = (await x.taker.twinStep(t)) || t; w.ledgers.btc.mine(); }
  assert.equal(t.twin_refunds[key].done, true, "the BTC came back to the refund address on the BTC chain");
});

test("an unreadable other chain is not taken as 'no copy': the take waits", async () => {
  const w = world();
  const x = await start(w, "xbt"); // the buyer pays BTC
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  w.pay("btc", t.lock_a_address, t.amount);
  w.ledgers.btc.mine();
  for (const base of w.ledgers.xbt.explorers(3)) w.ledgers.xbt.lie(base, () => { throw new Error("down"); });
  t = await x.taker.takerStep(t);
  assert.equal(t.phase, "pay", t.note);
  assert.match(t.note, /cannot be copied/);
  for (const base of w.ledgers.xbt.explorers(3)) w.ledgers.xbt.lie(base);
  t = await x.taker.takerStep(t);
  assert.equal(t.phase, "taken", t.note);
});

test("a copy first put on the other chain weeks after the swap still comes back (its refund was signed when the payment was seen)", async () => {
  const w = world();
  const x = await start(w, "xbt"); // the buyer pays BTC, from coins XBT also has
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  payBoth(w, "btc", t.lock_a_address, t.amount);
  w.ledgers.btc.mine();
  t = await x.taker.takerStep(t);
  const copyKey = Object.keys(t.twin_refunds || {}).find((k) => t.twin_refunds[k].copy);
  assert.ok(copyKey, "signed at once");
  // Weeks later someone puts the copy on XBT.
  w.advance(t.refund_time + 30 * 86400);
  w.ledgers.xbt.fund(w.ledgers.btc.txs.get(t.lock_a_txid).hex);
  w.ledgers.xbt.mine();
  for (let i = 0; i < 6 && !t.twin_refunds[copyKey].done; i++) { t = (await x.taker.twinStep(t)) || t; w.ledgers.xbt.mine(); }
  assert.equal(t.twin_refunds[copyKey].done, true);
});

test("BTC sent to an XBT listing's deposit address is swept to the seller's BTC address", async () => {
  const w = world();
  const seller = w.party();
  let s = await seller.list({ sell: "xbt", amount: 40_000_000, want: 15_000_000, receive: addr(1).address, refund: addr(2).address });
  w.pay("btc", s.deposit_address, 222_222); // a BTC wallet scanned the deposit's code
  w.ledgers.btc.mine();
  s = (await seller.twinStep(s)) || s;
  const [key, r] = Object.entries(s.deposit_twins || {})[0] || [];
  assert.ok(r, "seen and swept");
  w.ledgers.btc.mine(); w.ledgers.btc.mine();
  s = (await seller.twinStep(s)) || s;
  assert.equal(s.deposit_twins[key].done, true);
  // To the seller's receive address, the one given for BTC (deep review, 2026-12-05); the refund
  // address was given for XBT, and may be one nobody holds a key for on the BTC chain.
  assert.ok(w.ledgers.btc.received(addr(1).address) > 200_000, "on the seller's BTC address");
  assert.equal(w.ledgers.btc.received(addr(2).address), 0);
});

test("a deposit coin from before the split (unspent on both chains) is not swept from the other chain: that would spend the real deposit", async () => {
  const w = world();
  const seller = w.party();
  let s = await seller.list({ sell: "xbt", amount: 40_000_000, want: 15_000_000, receive: addr(1).address, refund: addr(2).address });
  // The seller funds the XBT deposit from coins that exist on both chains: the same funding
  // transaction is on both.
  payBoth(w, "xbt", s.deposit_address, s.deposit_sats);
  w.ledgers.btc.fund(w.ledgers.xbt.txs.get([...w.ledgers.xbt.txs.keys()].at(-1)).hex);
  w.ledgers.xbt.mine(); w.ledgers.btc.mine();
  s = (await seller.twinStep(s)) || s;
  assert.equal(Object.keys(s.deposit_twins || {}).length, 0, "the shared outpoint is left alone");
  // An unreadable chain is reported when asked, and quietly retried otherwise.
  for (const base of w.ledgers.btc.explorers(3)) w.ledgers.btc.lie(base, () => { throw new Error("down"); });
  assert.equal(await seller.twinStep(s), null);
  await assert.rejects(seller.twinStep(s, { force: true }));
});

test("a deposit well short of the amount says how much is missing, and the rest completes it (2026-12-05)", async () => {
  const w = world();
  const seller = w.party();
  let s = await seller.list({ sell: "btc", amount: 900_000, want: 330_000_000, receive: addr(1).address, refund: addr(2).address });
  // 5% short: more than a wallet's fee, so the listing is not made again; the rest is asked for.
  const first = Math.floor(s.deposit_sats * 0.95);
  w.pay("btc", s.deposit_address, first);
  w.ledgers.btc.mine();
  s = await seller.sellerStep(s);
  assert.equal(s.funded, false);
  assert.equal(s.phase, "listed");
  assert.equal(s.deposit_have, first);
  // Missing: the rest, and the second coin's own input fee (68 vB at the listing's rate).
  const missing = s.deposit_sats - first + Math.ceil((68 * s.terms.fee_rate_b) / 1000);
  assert.equal(s.deposit_missing, missing);
  const amt = (sats) => `${(sats / 1e8).toFixed(8).replace(/0+$/, "").replace(/\.$/, "")} SPM`;
  assert.equal(s.note, `${amt(first)} has arrived; ${amt(missing)} more is needed (a second payment costs a little extra to spend). Send at least ${amt(missing)} to the same address, with your wallet's fee on top.`);
  assert.ok(s.unfunded_ends > 0, "the page knows when the listing ends");
  // The rest, unconfirmed: all there, waiting for the confirmation.
  w.pay("btc", s.deposit_address, missing);
  s = await seller.sellerStep(s);
  assert.match(s.note, /The full amount has arrived\. It goes on the board at 1 confirmation\./);
  assert.equal(s.deposit_missing, 0);
  w.ledgers.btc.mine();
  s = await seller.sellerStep(s);
  assert.equal(s.funded, true);
  assert.match(s.note, /Funded and on the board/);
});

test("when the deposit cannot be read, the page does not ask again for a top-up already on its way (review 43)", async () => {
  const w = world();
  const seller = w.party();
  let s = await seller.list({ sell: "btc", amount: 900_000, want: 330_000_000, receive: addr(1).address, refund: addr(2).address });
  w.pay("btc", s.deposit_address, Math.floor(s.deposit_sats * 0.95));
  w.ledgers.btc.mine();
  s = await seller.sellerStep(s);
  const asked = s.deposit_missing;
  // The top-up is sent (unconfirmed); then the explorer stops answering.
  w.pay("btc", s.deposit_address, asked);
  s = await seller.sellerStep(s);
  assert.match(s.note, /The full amount has arrived/);
  const utxos = seller.chains.btc.utxos;
  seller.chains.btc.utxos = async () => { throw new Error("explorer down"); };
  s = await seller.sellerStep(s);
  seller.chains.btc.utxos = utxos;
  assert.equal(s.deposit_missing, 0, "what was last read stands: nothing more is asked for");
  assert.doesNotMatch(s.note, /short of/);
});

test("a deposit a little short (a wallet that took its fee out) is listed again at the size it pays for, at the same price (2026-12-05)", async () => {
  const w = world();
  const seller = w.party();
  let s = await seller.list({ sell: "btc", amount: 900_000, want: 330_000_000, receive: addr(1).address, refund: addr(2).address });
  const old = structuredClone(s);
  w.pay("btc", s.deposit_address, s.deposit_sats - 575);
  w.ledgers.btc.mine();
  const next = await seller.sellerStep(s);
  // The new listing: same deposit address, smaller by exactly what was missing, same price.
  assert.notEqual(next.id, old.id);
  assert.equal(next.phase, "listed");
  assert.equal(next.deposit_address, old.deposit_address);
  assert.equal(next.deposit_sats, old.deposit_sats - 575);
  assert.equal(next.terms.amount_b, old.terms.amount_b - 575);
  assert.equal(next.terms.amount_a, Math.floor((old.terms.amount_a * next.terms.amount_b) / old.terms.amount_b));
  assert.match(next.note, /^Made again from your deposit, which was 575 sats short/);
  // Made to fit the coins there: no pay box asks for the whole amount before the next read.
  assert.equal(next.deposit_missing, 0);
  assert.equal(next.deposit_have, old.deposit_sats - 575);
  // The old record is closed and offers no withdrawal; the server has the old listing cancelled
  // and the new one on the board once watched.
  const closed = await seller.store.get(`swap/${old.id}`);
  assert.equal(closed.phase, "relisted");
  assert.equal(closed.relisted_to, next.id);
  await assert.rejects(seller.withdraw(closed), /made again/);
  assert.equal((await seller.api("GET", `/api/listings/${old.id}`)).status, "cancelled");
  await watch(w.server);
  assert.equal((await seller.api("GET", `/api/listings/${next.id}`)).status, "open");
  // Funded by the coin that arrived.
  const stepped = await seller.sellerStep(next);
  assert.equal(stepped.funded, true);
  assert.match(stepped.note, /Funded and on the board/);
  // Not when the deposit is more than 2% short, nor while a top-up is on its way.
  const w2 = world();
  const p2 = w2.party();
  let s2 = await p2.list({ sell: "btc", amount: 900_000, want: 330_000_000, receive: addr(1).address, refund: addr(2).address });
  w2.pay("btc", s2.deposit_address, s2.deposit_sats - 575);
  w2.ledgers.btc.mine();
  w2.pay("btc", s2.deposit_address, 5_000);
  s2 = await p2.sellerStep(s2);
  assert.equal(s2.phase, "listed");
  assert.equal(s2.id, (await p2.records())[0].id, "a top-up on its way: left alone");
});

test("a relisting whose old listing was taken meanwhile is dropped, and the buyer's swap goes on (review 44, Kimi)", async () => {
  const w = world();
  const seller = w.party();
  let s = await seller.list({ sell: "btc", amount: 900_000, want: 330_000_000, receive: addr(1).address, refund: addr(2).address });
  w.pay("btc", s.deposit_address, s.deposit_sats - 575);
  w.ledgers.btc.mine();
  // The plan is saved, then the page stops before cancelling; meanwhile the old listing is taken.
  const cancel = seller.api.bind(seller);
  seller.api = async (method, path, body, token) => {
    if (method === "POST" && path.endsWith("/cancel")) throw new Error("connection lost");
    return cancel(method, path, body, token);
  };
  await assert.rejects(seller.sellerStep(s), /connection lost/);
  seller.api = cancel;
  s = await seller.store.get(`swap/${s.id}`);
  assert.ok(s.relist, "the plan was saved first");
  const l = await w.server.store.get("listing", s.id);
  await w.server.store.put("listing", s.id, "taken", { ...l, status: "taken" }, [l.status]);
  // The next step: the cancel is refused (409), the listing is not off the board, so the plan is
  // dropped and the record carries on as the old listing.
  s = await seller.sellerStep(s);
  assert.equal(s.relist, undefined);
  assert.equal(s.phase, "listed");
  assert.match(s.note, /Your listing is taken, so it was not made again/);
  s = await seller.sellerStep(s);
  assert.equal(s.phase, "taken", "the buyer's swap is handled as before");
});

test("a top-up still confirming that will leave the deposit only a little short is not asked for again (2026-12-05)", async () => {
  const w = world();
  const seller = w.party();
  let s = await seller.list({ sell: "btc", amount: 900_000, want: 330_000_000, receive: addr(1).address, refund: addr(2).address });
  // Tonight's case: well short, then a top-up of just the missing amount, not yet confirmed. Once
  // confirmed it is a little short (the second coin's own fee): the page will resize it then.
  w.pay("btc", s.deposit_address, Math.floor(s.deposit_sats * 0.95));
  w.ledgers.btc.mine();
  s = await seller.sellerStep(s);
  w.pay("btc", s.deposit_address, s.deposit_sats - Math.floor(s.deposit_sats * 0.95));
  s = await seller.sellerStep(s);
  assert.equal(s.deposit_missing, 0, "no pay box");
  assert.equal(s.note, "Your payment is on its way. Once it confirms, the listing goes on the board, made a little smaller if it is still short, at the same price. There is nothing more to send.");
  // It confirms: made again at the size the two coins pay for.
  w.ledgers.btc.mine();
  const next = await seller.sellerStep(s);
  assert.notEqual(next.id, s.id);
  assert.match(next.note, /^Made again from your deposit/);
});

test("a smaller listing the server refuses for good does not trap the deposit: withdraw drops the plan and sweeps", async () => {
  // Deep review, 2026-12-05.
  const w = world();
  const seller = w.party();
  let s = await seller.list({ sell: "btc", amount: 900_000, want: 330_000_000, receive: addr(1).address, refund: addr(2).address });
  w.pay("btc", s.deposit_address, s.deposit_sats - 575);
  w.ledgers.btc.mine();
  // The server refuses every new listing (not open, a full queue, ...).
  const real = seller.api.bind(seller);
  seller.api = async (method, path, body, token) => {
    if (method === "POST" && path === "/api/listings") throw Object.assign(new Error("not open yet"), { status: 403 });
    return real(method, path, body, token);
  };
  await assert.rejects(seller.sellerStep(s), /not open yet/);
  s = await seller.store.get(`swap/${s.id}`);
  assert.ok(s.relist && !s.relist.posted, "the plan is saved, the new listing was never made");
  // The server unreachable settles nothing: the plan stays.
  seller.api = async (method, path, body, token) => {
    if (method === "POST" && path === "/api/listings") throw new Error("connection lost");
    return real(method, path, body, token);
  };
  await assert.rejects(seller.withdraw(s), /not settled yet/);
  assert.ok((await seller.store.get(`swap/${s.id}`)).relist);
  // Nor does a server fault (the listing may have been stored before it), nor the answers that
  // mean another post of this proof is still being written (review 56).
  for (const [status, text] of [[500, "internal error"], [409, "this listing is being made by another request, try again"], [409, "this listing's key was used before: make a new listing"]]) {
    seller.api = async (method, path, body, token) => {
      if (method === "POST" && path === "/api/listings") throw Object.assign(new Error(text), { status });
      return real(method, path, body, token);
    };
    await assert.rejects(seller.withdraw(await seller.store.get(`swap/${s.id}`)), /not settled yet/, text);
    const kept = await seller.store.get(`swap/${s.id}`);
    assert.ok(kept.relist && kept.phase === "listed" && !kept.withdraw_txid, text);
  }
  // A failure of the old listing's cancel is not a refusal of the new one either.
  seller.api = async (method, path, body, token) => {
    if (method === "POST" && path.endsWith("/cancel")) throw Object.assign(new Error("forbidden"), { status: 403 });
    return real(method, path, body, token);
  };
  await assert.rejects(seller.withdraw(await seller.store.get(`swap/${s.id}`)), /not settled yet/);
  assert.ok((await seller.store.get(`swap/${s.id}`)).relist);
  // Refused for good: the plan goes and the deposit comes back.
  seller.api = async (method, path, body, token) => {
    if (method === "POST" && path === "/api/listings") throw Object.assign(new Error("not open yet"), { status: 403 });
    return real(method, path, body, token);
  };
  s = await seller.withdraw(await seller.store.get(`swap/${s.id}`));
  assert.equal(s.relist, undefined);
  assert.ok(s.withdraw_txid, "swept");
  w.ledgers.btc.mine(2);
  assert.ok(w.ledgers.btc.received(addr(2).address) > 800_000);
});

test("a claim that reached nobody is not published after the seller's refund has started", async () => {
  // Deep review, 2026-12-05: the mark that the secret was shown was set before the first send.
  const w = world();
  const x = await start(w, "xbt");
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  w.pay("btc", t.lock_a_address, t.amount);
  w.ledgers.btc.mine();
  t = await x.taker.takerStep(t);
  let s = await x.seller.store.get(`swap/${t.id}`);
  for (let i = 0; i < 6 && s.phase !== "locked"; i++) { s = await x.seller.sellerStep(s); w.ledgers.xbt.mine(); w.ledgers.btc.mine(); }
  assert.equal(s.phase, "locked");
  for (let i = 0; i < 8; i++) w.ledgers.xbt.mine();
  // Every explorer refuses the claim (as when a tab dies, or a mempool is full, at every try).
  const b = x.taker.chains.xbt, real = b.broadcast.bind(b);
  b.broadcast = async () => ({ accepted: 0, errors: ["min relay fee not met"] });
  for (let i = 0; i < 3 && t.phase !== "claiming"; i++) t = await x.taker.takerStep(t);
  assert.equal(t.phase, "claiming");
  t = await x.taker.takerStep(t);
  assert.equal(t.claim_sent, true);
  assert.notEqual(t.claim_out, true, "nothing reached anyone");
  // The buyer comes back after the seller's refund time; the seller's refund is in the mempool.
  w.advance(t.refund_b_time + 3601);
  s = await x.seller.sellerStep(await x.seller.store.get(`swap/${t.id}`));
  b.broadcast = real;
  const sentBefore = w.ledgers.xbt.sent?.length;
  t = await x.taker.takerStep(t);
  assert.equal(t.phase, "lost", t.note);
  assert.equal(w.ledgers.xbt.sent?.length, sentBefore, "the claim, and the secret in it, was not published");
});

test("a seller's lock that reached the mempools and never confirmed is voided: the deposit comes back", async () => {
  // Deep review, 2026-12-05: the record stayed "locked" for good, saying the refund had been sent.
  const w = world();
  const x = await start(w, "xbt");
  await taken(w, x);
  let s = await x.seller.sellerStep(x.s);
  for (let i = 0; i < 3 && s.phase !== "locked"; i++) s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "locked");
  // The lock is dropped from every mempool before a block takes it (fees rose past it).
  const id = s.lock_b_tx.txid;
  w.ledgers.xbt.txs.delete(id);
  for (const [k, v] of w.ledgers.xbt.spent) if (v === id) w.ledgers.xbt.spent.delete(k);
  w.advance(s.refund_time + 3601);
  w.ledgers.xbt.mine();
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "locked");
  assert.match(s.note, /never confirmed.*on its way back/);
  assert.ok(s.void_txid);
  w.ledgers.xbt.mine(2);
  s = await x.seller.sellerStep(s);
  assert.equal(s.phase, "expired");
  assert.ok(w.ledgers.xbt.received(x.sellerRefund) > x.amount - 3000);
});

test("a claim whose send failed but which one explorer shows is out: the page keeps pushing it", async () => {
  // Review 58: an error answer can follow a delivery; one sighting on the chain settles it.
  const w = world();
  const x = await start(w, "xbt");
  let t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  w.pay("btc", t.lock_a_address, t.amount);
  w.ledgers.btc.mine();
  t = await x.taker.takerStep(t);
  let s = await x.seller.store.get(`swap/${t.id}`);
  for (let i = 0; i < 6 && s.phase !== "locked"; i++) { s = await x.seller.sellerStep(s); w.ledgers.xbt.mine(); w.ledgers.btc.mine(); }
  for (let i = 0; i < 8; i++) w.ledgers.xbt.mine();
  const b = x.taker.chains.xbt, real = b.broadcast.bind(b);
  b.broadcast = async () => ({ accepted: 0, errors: ["500 internal error"] });
  for (let i = 0; i < 3 && t.phase !== "claiming"; i++) t = await x.taker.takerStep(t);
  t = await x.taker.takerStep(t);
  assert.notEqual(t.claim_out, true);
  // One explorer does show the first version (it took it before its answer failed).
  const first = (t.claim_txs?.[0] || t.claim_tx).txid, sees = b.anySees.bind(b);
  b.anySees = async (txid) => txid === first || sees(txid);
  w.advance(t.refund_b_time + 3601);
  b.broadcast = real;
  t = await x.taker.takerStep(t);
  assert.equal(t.claim_out, true);
  assert.equal(t.phase, "claiming", "not given up: the secret is out");
});

test("the void spends only the lock's own coins: with the lock confirmed and wrongly reported absent, another coin at the deposit is not swept", async () => {
  // Review 59.
  const w = world();
  const x = await start(w, "xbt");
  await taken(w, x);
  let s = await x.seller.sellerStep(x.s);
  for (let i = 0; i < 3 && s.phase !== "locked"; i++) s = await x.seller.sellerStep(s);
  w.ledgers.xbt.mine(); // the lock confirms
  w.pay("xbt", s.deposit_address, 123_456); // an unrelated payment lands at the deposit
  w.ledgers.xbt.mine();
  w.advance(s.refund_time + 3601);
  w.ledgers.xbt.mine();
  // The explorers wrongly agree the lock is not there.
  const b = x.seller.chains.xbt, tx = b.tx.bind(b), id = s.lock_b_tx.txid;
  b.tx = async (t) => (t === id ? null : tx(t));
  s = await x.seller.sellerStep(s);
  assert.equal(s.void_txid, undefined, "the lock's own coins are spent: nothing to void with");
  assert.equal(s.phase, "locked");
  assert.match(s.note, /refund/i);
});

test("a board that shows other terms than the seller signed is refused before anything is paid", async () => {
  // Deep review, 2026-12-05 (the owner's pick, 2026-12-06): the listing's proof signs its terms.
  const w = world();
  const x = await start(w, "xbt");
  assert.equal(x.listing.proof_v, 2);
  const cheaper = { ...x.listing, terms: { ...x.listing.terms, amount_a: x.listing.terms.amount_a - 5_000 } };
  await assert.rejects(x.taker.take(cheaper, { receive: x.takerGets, refund: x.takerRefund }), /signature on these terms|listing/);
  // Nor does calling it a first-form proof help: it is not one.
  await assert.rejects(x.taker.take({ ...cheaper, proof_v: 1 }, { receive: x.takerGets, refund: x.takerRefund }), /signature|listing/);
  // As signed, it is taken.
  const t = await x.taker.take(x.listing, { receive: x.takerGets, refund: x.takerRefund });
  assert.equal(t.phase, "pay");
});
