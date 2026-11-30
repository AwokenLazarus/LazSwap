// The page's logic end to end on two regtest chains: flow.mjs for both users, the real server
// code (in memory), the real wasm, chain.mjs reading two "explorers" per chain.
//   LAZSWAP_BTC_RPC=http://127.0.0.1:19443 LAZSWAP_XBT_RPC=http://127.0.0.1:19543 node web/test/flow-regtest.mjs
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { loadSwap } from "../lazswap.mjs";
import { Chain } from "../chain.mjs";
import { Flow, verifier } from "../flow.mjs";
import { explorer } from "./regtest-explorer.mjs";
import { MemoryStore } from "../../server/src/store.mjs";
import { handle, HttpError } from "../../server/src/api.mjs";
import { watch } from "../../server/src/watch.mjs";

const AUTH = "Basic " + Buffer.from("lazswap:regtest").toString("base64");
const swap = await loadSwap(readFileSync(new URL("../lazswap.wasm", import.meta.url)));
const nodes = {};
for (const [name, port] of [["btc", 18100], ["xbt", 18200]]) {
  const url = process.env[`LAZSWAP_${name.toUpperCase()}_RPC`] + "/wallet/funds";
  // Two explorers over the same node: enough to exercise the agreement logic.
  nodes[name] = [await explorer(url, AUTH, port), await explorer(url, AUTH, port + 1)];
}
// Each explorer reads the whole chain the first time it is asked about an address. Other tests
// leave thousands of blocks behind, so that is done here, before anything with a timeout asks.
await Promise.all(Object.values(nodes).flat().map((e) => fetch(`${e.base}/api/address/bcrt1qwarmup/utxo`).then((r) => r.text())));
const rpc = (chain, method, params) => nodes[chain][0].rpc(method, params);
const mine = async (chain, n = 1) => rpc(chain, "generatetoaddress", [n, await rpc(chain, "getnewaddress")]);
const verifySpend = verifier(swap);
const chains = () => ({ btc: new Chain(nodes.btc.map((e) => e.base), { verifySpend }), xbt: new Chain(nodes.xbt.map((e) => e.base), { verifySpend }) });

// Node clocks may have been moved ahead by earlier tests: everyone here reads the chains' time.
const tipTime = async () => Math.max(...await Promise.all(["btc", "xbt"].map(async (c) => (await rpc(c, "getblockchaininfo")).time)));
let skew = 0;
const clock = () => Math.floor(Date.now() / 1000) + skew;
skew = (await tipTime()) - Math.floor(Date.now() / 1000) + 5;
async function advance(to) {
  for (const c of ["btc", "xbt"]) { await rpc(c, "setmocktime", [to + 1]); await mine(c, 12); }
  skew = to + 10 - Math.floor(Date.now() / 1000);
}

function party(server) {
  const mem = new Map();
  const store = { get: async (k) => structuredClone(mem.get(k)), set: async (k, v) => { mem.set(k, structuredClone(v)); }, keys: async () => [...mem.keys()] };
  const api = async (method, path, body, token) => {
    try { return await handle(server, method, path, body ?? null, "test", token ?? null); } catch (e) {
      if (e instanceof HttpError) throw Object.assign(new Error(e.message), { status: e.status });
      throw e;
    }
  };
  return new Flow({ swap, chains: chains(), api, store, clock, network: "regtest", confirmations: { btc: 1, xbt: 2 } });
}

const address = async (chain) => rpc(chain, "getnewaddress", ["", "bech32"]);
const received = async (chain, addr) => Math.round((await rpc(chain, "getreceivedbyaddress", [addr, 1])) * 1e8);
const until = async (what, fn, tries = 30) => {
  for (let i = 0; i < tries; i++) { const r = await fn(); if (r) return r; }
  throw new Error(`never happened: ${what}`);
};

async function run(sell, outcome) {
  const buy = sell === "xbt" ? "btc" : "xbt";
  const server = { store: new MemoryStore(), swap, chains: chains(), now: clock, network: "regtest", mail: async () => {}, open: true };
  const seller = party(server), taker = party(server);
  const amount = 40_000_000, want = 15_000_000;
  const sellerGets = await address(buy), sellerRefund = await address(sell), takerGets = await address(sell), takerRefund = await address(buy);

  // The seller lists and funds from any wallet; the board shows it funded.
  let s = await seller.list({ sell, amount, want, receive: sellerGets, refund: sellerRefund });
  await rpc(sell, "sendtoaddress", [s.deposit_address, s.deposit_sats / 1e8]);
  await mine(sell);
  s = await seller.sellerStep(s);
  assert.equal(s.funded, true);
  await watch(server);
  const [listing] = (await taker.api("GET", "/api/listings")).listings;
  assert.equal(listing.funded, true);

  // The taker holds the listing and pays the address shown, from any wallet.
  let t = await taker.take(listing, { receive: takerGets, refund: takerRefund });
  assert.equal((await taker.api("GET", "/api/listings")).listings[0].status, "reserved");
  await rpc(buy, "sendtoaddress", [t.lock_a_address, t.amount / 1e8]);
  // Nothing is signed for a payment that is not in a block yet.
  t = await taker.takerStep(t);
  assert.equal(t.phase, "pay", t.note);
  assert.match(t.note, /first confirmation/);
  await mine(buy);
  t = await taker.takerStep(t);
  assert.equal(t.phase, "taken", t.note);
  assert.equal(t.twin, false);
  // The seller's page wants more than one confirmation on the smaller chain.
  await mine(buy, taker.confirmations[buy] - 1);

  if (outcome === "seller absent") {
    await watch(server);
    await advance(t.refund_time + 3600);
    await watch(server); // the watchtower publishes the taker's refund
    await mine(buy);
    assert.ok((await received(buy, takerRefund)) > want - 2000, "the taker's payment came back");
    await watch(server);
    // The seller, back late, finds the listing gone and takes the deposit home.
    s = await seller.sellerStep(s);
    s = await seller.cancel(s);
    await mine(sell);
    assert.ok((await received(sell, sellerRefund)) > amount - 2000);
    return;
  }

  // The seller's one visit.
  s = await seller.sellerStep(s);
  assert.equal(s.phase, "taken");
  // The lock is sent, and counts as made once the explorers show it.
  s = await seller.sellerStep(s);
  assert.equal(s.phase, "locking", s.note);
  s = await seller.sellerStep(s);
  assert.equal(s.phase, "locked", s.note);
  assert.ok(seller.safetyFile(s).refund_tx && seller.safetyFile(s).finisher);
  t = await taker.takerStep(t);
  assert.match(t.note, /0 of \d confirmations|not on chain yet/);
  await mine(sell, taker.confirmations[sell]);

  if (outcome === "taker absent") {
    await advance(s.refund_time + 3600);
    await watch(server); // the seller's refund
    await mine(sell);
    assert.ok((await received(sell, sellerRefund)) > amount - 2000, "the seller's coins came back");
    await watch(server);
    await advance(t.refund_time + 3600);
    // The taker's own page publishes its refund here (the server considers the swap over).
    t.phase = "lost";
    t = await taker.takerStep(t);
    await mine(buy);
    assert.ok((await received(buy, takerRefund)) > want - 2000, "the taker's payment came back");
    return;
  }

  // The taker's page collects on its own; the watchtower pays the seller with nobody present.
  t = await until("the taker collects", async () => { t = await taker.takerStep(t); return t.phase === "claiming" && /on their way/.test(t.note) ? t : null; });
  const report = await watch(server);
  assert.deepEqual(report.errors, []);
  // One confirmation is not the end for either page; two are.
  await mine(sell); await mine(buy);
  t = await taker.takerStep(t);
  assert.equal(t.phase, "claiming", t.note);
  await mine(sell); await mine(buy);
  t = await taker.takerStep(t);
  assert.equal(t.phase, "done");
  assert.ok((await received(sell, takerGets)) > amount - 2000, "the taker has the seller's coin");
  const paid = await received(buy, sellerGets);
  assert.ok(paid > want - 3000 && paid <= want, `the seller is paid in full less mining fees, no service fee: ${paid}`);
  await watch(server);
  assert.equal((await server.store.get("listing", s.id)).status, "done");
  s = await seller.sellerStep(s);
  assert.equal(s.phase, "done");
}

let failed = false;
for (const sell of ["xbt", "btc"]) {
  for (const outcome of ["completes", "seller absent", "taker absent"]) {
    try { await run(sell, outcome); console.log(`ok   selling ${sell}: ${outcome}`); } catch (e) { failed = true; console.log(`FAIL selling ${sell}: ${outcome}\n     ${e.stack.split("\n").slice(0, 4).join("\n     ")}`); }
  }
}
for (const list of Object.values(nodes)) for (const e of list) e.close();
process.exit(failed ? 1 : 0);
