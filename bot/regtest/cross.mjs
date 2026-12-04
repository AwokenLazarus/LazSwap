// The Rust bot as seller against the page's own buyer (web/flow.mjs), on two regtest chains,
// with the real server code (in memory, over HTTP) and two explorers per chain. The same three
// outcomes as web/test/flow-regtest.mjs, both directions.
//   cd bot && cargo build --example regtest_seller
//   LAZSWAP_BTC_RPC=http://127.0.0.1:19443 LAZSWAP_XBT_RPC=http://127.0.0.1:19543 node bot/regtest/cross.mjs
import assert from "node:assert/strict";
import { readFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
const run_ = promisify(execFile);
import http from "node:http";
import { loadSwap } from "../../web/lazswap.mjs";
import { Chain } from "../../web/chain.mjs";
import { Flow, verifier } from "../../web/flow.mjs";
import { explorer } from "../../web/test/regtest-explorer.mjs";
import { MemoryStore } from "../../server/src/store.mjs";
import { handle, HttpError } from "../../server/src/api.mjs";
import { watch } from "../../server/src/watch.mjs";

const AUTH = "Basic " + Buffer.from("lazswap:regtest").toString("base64");
const BIN = new URL("../target/debug/examples/regtest_seller", import.meta.url).pathname;
const swap = await loadSwap(readFileSync(new URL("../../web/lazswap.wasm", import.meta.url)));
const nodes = {};
for (const [name, port] of [["btc", 18300], ["xbt", 18400]]) {
  const url = process.env[`LAZSWAP_${name.toUpperCase()}_RPC`] + "/wallet/funds";
  nodes[name] = [await explorer(url, AUTH, port), await explorer(url, AUTH, port + 1)];
}
await Promise.all(Object.values(nodes).flat().map((e) => fetch(`${e.base}/api/address/bcrt1qwarmup/utxo`).then((r) => r.text())));
const rpc = (chain, method, params) => nodes[chain][0].rpc(method, params);
const mine = async (chain, n = 1) => rpc(chain, "generatetoaddress", [n, await rpc(chain, "getnewaddress")]);
const verifySpend = verifier(swap);
const chains = () => ({ btc: new Chain(nodes.btc.map((e) => e.base), { verifySpend }), xbt: new Chain(nodes.xbt.map((e) => e.base), { verifySpend }) });

const tipTime = async () => Math.max(...await Promise.all(["btc", "xbt"].map(async (c) => (await rpc(c, "getblockchaininfo")).time)));
let skew = 0;
const clock = () => Math.floor(Date.now() / 1000) + skew;
skew = (await tipTime()) - Math.floor(Date.now() / 1000) + 5;
async function advance(to) {
  for (const c of ["btc", "xbt"]) { await rpc(c, "setmocktime", [to + 1]); await mine(c, 12); }
  skew = to + 10 - Math.floor(Date.now() / 1000);
}

// The server, over HTTP as the bot meets it in production.
function serve(server, port) {
  const s = http.createServer(async (req, res) => {
    let body = "";
    for await (const chunk of req) body += chunk;
    const url = new URL(req.url, "http://x");
    try {
      const out = await handle(server, req.method, url.pathname, body ? JSON.parse(body) : null, "bot", req.headers["x-lazswap-token"] ?? null, req.headers["x-lazswap-operator"] ?? null);
      res.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(out));
    } catch (e) {
      const status = e instanceof HttpError ? e.status : 500;
      res.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify({ error: e.message }));
    }
  });
  return new Promise((resolve) => s.listen(port, "127.0.0.1", () => resolve(s)));
}

// The Rust seller, one command at a time. Asynchronous: this same process serves the explorers
// and the server the bot calls, so it must not block while the bot runs.
function rustSeller(api, store, depositKey, shared) {
  return async (...args) => {
    const env = { ...process.env, LAZSWAP_API: api, LAZSWAP_STORE: store, LAZSWAP_SKEW: String(skew), ...(depositKey ? { LAZSWAP_DEPOSIT_KEY: depositKey } : {}),
      ...(shared ? { LAZSWAP_SPARE_WALLET: "1", LAZSWAP_OPERATOR: OPERATOR } : {}),
      LAZSWAP_BTC_EXPLORERS: nodes.btc.map((e) => e.base).join(","), LAZSWAP_XBT_EXPLORERS: nodes.xbt.map((e) => e.base).join(",") };
    const { stdout } = await run_(BIN, args.map(String), { env, encoding: "utf8", maxBuffer: 1 << 20 });
    return JSON.parse(stdout.trim().split("\n").pop());
  };
}

function buyer(server) {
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
// What an address holds now (any address, not only the node wallet's).
const holds = async (chain, addr) => Math.round((await rpc(chain, "scantxoutset", ["start", [`addr(${addr})`]])).total_amount * 1e8);
const ok = (r) => { assert.equal(r.error ?? null, null, `${r.error} (${r.note})`); return r; };

const OPERATOR = "o".repeat(40);
const sha256hex = async (t) => [...new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(t)))].map((b) => b.toString(16).padStart(2, "0")).join("");

// Two listings of different sizes backed by ONE wallet (as swapbot runs, with the operator's
// code), both taken at once, the wallet holding a single coin. The first lock spends that coin;
// the second must wait for the change to confirm, must never pick a coin the first lock spends,
// and then locks from the change. Both swaps complete and the wallet keeps the rest.
async function runShared(sell) {
  const buy = sell === "xbt" ? "btc" : "xbt";
  const server = { store: new MemoryStore(), swap, chains: chains(), now: clock, network: "regtest", mail: async () => {}, open: true, operatorHash: await sha256hex(OPERATOR) };
  const listening = await serve(server, ++port);
  const dir = mkdtempSync(join(tmpdir(), "lazswap-bot-"));
  try {
    const walletKey = [...crypto.getRandomValues(new Uint8Array(32))].map((b) => b.toString(16).padStart(2, "0")).join("");
    const walletAddr = swap({ op: "key", key: walletKey, network: "regtest" }).address;
    server.operatorDeposits = [swap({ op: "key", key: walletKey, network: "regtest" }).script];
    const bot = rustSeller(`http://127.0.0.1:${port}`, dir, walletKey, true);
    const sizes = [{ amount: 40_000_000, want: 15_000_000 }, { amount: 30_000_000, want: 11_000_000 }];
    const sellerGets = await address(buy);
    const made = [];
    for (const z of sizes) { const m = await bot("list", sell, z.amount, z.want, sellerGets, walletAddr); assert.ok(m.id, m.error); assert.equal(m.deposit_address, walletAddr); made.push(m); }
    // One coin in the wallet, covering both and more.
    const funded = 95_000_000;
    await rpc(sell, "sendtoaddress", [walletAddr, funded / 1e8]);
    await mine(sell);
    for (const m of made) assert.equal(ok(await bot("step", m.id)).funded, true);
    await watch(server);
    const board = (await buyer(server).api("GET", "/api/listings")).listings;
    assert.equal(board.length, 2, "both listings are on the board, backed by the one wallet");

    // Two buyers take one each and pay.
    const takers = [];
    for (const m of made) {
      const taker = buyer(server);
      const gets = await address(sell), refund = await address(buy);
      let t = await taker.take(board.find((l) => l.id === m.id), { receive: gets, refund });
      await rpc(buy, "sendtoaddress", [t.lock_a_address, t.amount / 1e8]);
      takers.push({ taker, t, gets });
    }
    await mine(buy);
    for (const x of takers) { x.t = await x.taker.takerStep(x.t); assert.equal(x.t.phase, "taken", x.t.note); }
    await mine(buy, takers[0].taker.confirmations[buy] - 1);

    // The bot locks for the first from the wallet's one coin.
    let a = ok(await bot("step", made[0].id)); assert.equal(a.phase, "taken", a.note);
    a = ok(await bot("step", made[0].id)); assert.equal(a.phase, "locking", a.note);
    a = ok(await bot("step", made[0].id)); assert.equal(a.phase, "locked", a.note);
    // The second cannot lock yet: the only coin is spent by the first lock, its change unconfirmed.
    let b = ok(await bot("step", made[1].id)); assert.equal(b.phase, "taken", b.note);
    b = ok(await bot("step", made[1].id));
    assert.equal(b.phase, "taken", `the second lock waits for the change: ${b.note}`);
    assert.match(b.note, /waiting/);
    // The change confirms; now it locks, from the change.
    await mine(sell);
    b = ok(await bot("step", made[1].id)); assert.equal(b.phase, "locking", b.note);
    b = ok(await bot("step", made[1].id)); assert.equal(b.phase, "locked", b.note);
    await mine(sell, takers[0].taker.confirmations[sell]);

    // Both buyers collect; the bot is paid for both.
    for (const x of takers) x.t = await until("the buyer collects", async () => { x.t = await x.taker.takerStep(x.t); return x.t.phase === "claiming" && /on their way/.test(x.t.note) ? x.t : null; });
    for (const m of made) assert.match(ok(await bot("step", m.id)).note, /collected/);
    await mine(sell); await mine(buy); await mine(sell); await mine(buy);
    for (const [i, x] of takers.entries()) {
      x.t = await x.taker.takerStep(x.t);
      assert.equal(x.t.phase, "done", x.t.note);
      assert.ok((await received(sell, x.gets)) > sizes[i].amount - 2000, "the buyer has the bot's coin");
    }
    for (const m of made) assert.equal(ok(await bot("step", m.id)).phase, "done");
    const paid = await received(buy, sellerGets);
    assert.ok(paid > 26_000_000 - 6000 && paid <= 26_000_000, `the bot is paid for both: ${paid}`);
    const left = await holds(sell, walletAddr);
    assert.ok(left >= funded - 70_000_000 - 10_000 && left <= funded - 70_000_000, `the wallet kept the rest: ${left}`);
  } finally {
    listening.close();
    rmSync(dir, { recursive: true, force: true });
  }
}

// The bot as BUYER of a listing the page's own seller made.
async function runTake(sell, outcome) {
  const buy = sell === "xbt" ? "btc" : "xbt";
  const server = { store: new MemoryStore(), swap, chains: chains(), now: clock, network: "regtest", mail: async () => {}, open: true };
  const listening = await serve(server, ++port);
  const dir = mkdtempSync(join(tmpdir(), "lazswap-bot-"));
  try {
    const key = [...crypto.getRandomValues(new Uint8Array(32))].map((b) => b.toString(16).padStart(2, "0")).join("");
    const wallet = swap({ op: "key", key, network: "regtest" }).address;
    const bot = rustSeller(`http://127.0.0.1:${port}`, dir, key, true);
    const amount = 40_000_000, want = 15_000_000, purse = 20_000_000;
    await rpc(buy, "sendtoaddress", [wallet, purse / 1e8]);
    await mine(buy);
    const seller = buyer(server); // the page, here as seller
    const sellerGets = await address(buy), sellerRefund = await address(sell);
    let s = await seller.list({ sell, amount, want, receive: sellerGets, refund: sellerRefund });
    assert.match((await bot("take", s.id)).error, /not funded/, "an unfunded listing is not taken");
    await rpc(sell, "sendtoaddress", [s.deposit_address, s.deposit_sats / 1e8]);
    await mine(sell); s = await seller.step(s); await watch(server);

    let t = ok(await bot("take", s.id));
    assert.match((await bot("take", s.id)).error, /already taken/, "never twice");
    t = ok(await bot("tstep", s.id)); assert.equal(t.phase, "pay", t.note);
    await mine(buy);
    t = ok(await bot("tstep", s.id)); assert.equal(t.phase, "taken", t.note);
    await mine(buy, 2);
    if (outcome === "seller absent") {
      const when = (await server.store.get("listing", s.id)).swap.refund_a_time;
      await advance(when + 3600);
      ok(await bot("tstep", s.id)); await mine(buy); await mine(buy);
      t = ok(await bot("tstep", s.id)); assert.equal(t.phase, "refunded", t.note);
      assert.ok((await holds(buy, wallet)) > purse - 3000, "the bot's payment came back");
      return;
    }
    s = await seller.step(s); assert.equal(s.phase, "taken", s.note);
    if (outcome === "seller declines") {
      s = await seller.decline(s);
      t = ok(await bot("tstep", s.id)); assert.equal(t.phase, "cancelling", t.note);
      await mine(buy); await mine(buy);
      t = ok(await bot("tstep", s.id)); assert.equal(t.phase, "refunded", t.note);
      assert.ok((await holds(buy, wallet)) > purse - 3000, "the bot's payment came back at once");
      return;
    }
    s = await until("the seller locks", async () => { s = await seller.step(s); return s.phase === "locked" ? s : null; });
    t = ok(await bot("tstep", s.id)); assert.equal(t.phase, "taken", `not before it is confirmed: ${t.note}`);
    await mine(sell, 2);
    t = ok(await bot("tstep", s.id)); assert.equal(t.phase, "claiming", t.note);
    await mine(sell); await mine(sell);
    t = ok(await bot("tstep", s.id)); assert.equal(t.phase, "done", t.note);
    assert.ok((await holds(sell, wallet)) > amount - 3000, "the bot has the coins");
    assert.ok((await holds(buy, wallet)) > purse - want - 3000, "and kept the rest of its own");
    await until("the seller is paid", async () => { s = await seller.step(s); await mine(buy); return s.phase === "done" ? s : null; });
  } finally {
    listening.close();
    rmSync(dir, { recursive: true, force: true });
  }
}

let port = 18500;
async function run(sell, outcome) {
  // "… (wallet)": the bot's wallet is its own deposit and its refund address, as swapbot runs
  // (Mike: only the two wallets backed up in Proton Pass).
  const asWallet = outcome.endsWith("(wallet)");
  outcome = outcome.replace(" (wallet)", "");
  const buy = sell === "xbt" ? "btc" : "xbt";
  const server = { store: new MemoryStore(), swap, chains: chains(), now: clock, network: "regtest", mail: async () => {}, open: true };
  const listening = await serve(server, ++port);
  const dir = mkdtempSync(join(tmpdir(), "lazswap-bot-"));
  try {
    const walletKey = asWallet ? [...crypto.getRandomValues(new Uint8Array(32))].map((b) => b.toString(16).padStart(2, "0")).join("") : null;
    const bot = rustSeller(`http://127.0.0.1:${port}`, dir, walletKey);
    const taker = buyer(server);
    const amount = 40_000_000, want = 15_000_000;
    const walletAddr = asWallet ? swap({ op: "key", key: walletKey, network: "regtest" }).address : null;
    const sellerGets = await address(buy), sellerRefund = asWallet ? walletAddr : await address(sell), takerGets = await address(sell), takerRefund = await address(buy);

    // The bot lists and its deposit is funded; the board shows it funded. As a wallet, it holds
    // more than the listing needs (other coins too).
    const made = await bot("list", sell, amount, want, sellerGets, sellerRefund);
    assert.ok(made.id, made.error);
    if (asWallet) assert.equal(made.deposit_address, walletAddr, "the deposit is the wallet");
    const funded = asWallet ? made.deposit_sats + 25_000_000 : made.deposit_sats;
    await rpc(sell, "sendtoaddress", [made.deposit_address, funded / 1e8]);
    await mine(sell);
    let s = ok(await bot("step", made.id));
    assert.equal(s.funded, true, s.note);
    await watch(server);
    const [listing] = (await taker.api("GET", "/api/listings")).listings;
    assert.equal(listing.funded, true);

    // The page's buyer holds the listing and pays.
    let t = await taker.take(listing, { receive: takerGets, refund: takerRefund });
    await rpc(buy, "sendtoaddress", [t.lock_a_address, t.amount / 1e8]);
    await mine(buy);
    t = await taker.takerStep(t);
    assert.equal(t.phase, "taken", t.note);
    await mine(buy, taker.confirmations[buy] - 1);

    if (outcome === "seller absent") {
      await watch(server);
      await advance(t.refund_time + 3600);
      await watch(server);
      await mine(buy);
      assert.ok((await received(buy, takerRefund)) > want - 2000, "the buyer's payment came back");
      await watch(server);
      // The bot, back late, finds the listing gone and takes its deposit home.
      s = ok(await bot("step", made.id));
      s = ok(await bot("cancel", made.id));
      await mine(sell);
      assert.ok((await received(sell, sellerRefund)) > amount - 2000, "the bot's deposit came back");
      return;
    }

    if (outcome === "bot declines") {
      // The bot (paused, say) signs the buyer's payment straight back; the buyer's page sends it.
      s = ok(await bot("step", made.id));
      assert.equal(s.phase, "taken", s.note);
      s = ok(await bot("decline", made.id));
      assert.equal(s.phase, "listed", s.note);
      t = await until("the buyer sends the cancel", async () => { t = await taker.takerStep(t); return ["cancelling", "refunded"].includes(t.phase) ? t : null; });
      await mine(buy); await mine(buy);
      t = await taker.takerStep(t);
      assert.equal(t.phase, "refunded", t.note);
      assert.ok((await received(buy, takerRefund)) > want - 2000, "the buyer's payment came back at once");
      // The same payment can never be offered to the bot again, and the bot never locks for it.
      s = ok(await bot("step", made.id));
      assert.notEqual(s.phase, "locking", s.note);
      // The bot takes its deposit home, untouched.
      s = ok(await bot("cancel", made.id));
      await mine(sell);
      assert.ok((await received(sell, sellerRefund)) > amount - 2000, "the bot's deposit came back");
      return;
    }

    // The bot's visit: sees the take, then checks it and locks; the lock counts once explorers
    // show it. One step per stage, as the page does.
    s = ok(await bot("step", made.id));
    assert.equal(s.phase, "taken", s.note);
    s = ok(await bot("step", made.id));
    assert.equal(s.phase, "locking", s.note);
    s = ok(await bot("step", made.id));
    assert.equal(s.phase, "locked", s.note);
    assert.equal((await server.store.get("listing", made.id)).status, "locked", "the server holds the bot's finisher");
    await mine(sell, taker.confirmations[sell]);

    if (outcome === "taker absent") {
      await advance(s.refund_time + 3600);
      // The bot publishes its own refund (the watchtower would too).
      s = ok(await bot("step", made.id));
      await mine(sell);
      await mine(sell);
      s = ok(await bot("step", made.id));
      assert.equal(s.phase, "refunded", s.note);
      if (asWallet) assert.ok((await holds(sell, walletAddr)) > funded - 10_000, "the whole wallet is back, less fees");
      else assert.ok((await received(sell, sellerRefund)) > amount - 2000, "the bot's coins came back");
      await advance(t.refund_time + 3600);
      t.phase = "lost";
      t = await taker.takerStep(t);
      await mine(buy);
      assert.ok((await received(buy, takerRefund)) > want - 2000, "the buyer's payment came back");
      return;
    }

    // The buyer collects; the bot (not the watchtower) pays itself out.
    t = await until("the buyer collects", async () => { t = await taker.takerStep(t); return t.phase === "claiming" && /on their way/.test(t.note) ? t : null; });
    s = ok(await bot("step", made.id));
    assert.match(s.note, /collected/, s.note);
    await mine(sell); await mine(buy);
    await mine(sell); await mine(buy);
    t = await taker.takerStep(t);
    assert.equal(t.phase, "done", t.note);
    s = ok(await bot("step", made.id));
    assert.equal(s.phase, "done", s.note);
    assert.ok((await received(sell, takerGets)) > amount - 2000, "the buyer has the bot's coin");
    const paid = await received(buy, sellerGets);
    assert.ok(paid > want - 3000 && paid <= want, `the bot is paid in full less mining fees: ${paid}`);
    if (asWallet) {
      // The wallet gave exactly the amount sold plus the lock's fee; the rest came back to it.
      const left = await holds(sell, walletAddr);
      assert.ok(left >= funded - amount - 5000 && left <= funded - amount, `the wallet kept the rest: ${left} of ${funded}`);
    }
  } finally {
    listening.close();
    rmSync(dir, { recursive: true, force: true });
  }
}

let failed = false;
// CROSS_ONLY=shared runs only the two-listings-one-wallet cases.
for (const sell of process.env.CROSS_ONLY ? [] : ["xbt", "btc"]) {
  for (const outcome of ["completes", "seller absent", "taker absent", "bot declines", "completes (wallet)", "taker absent (wallet)"]) {
    try { await run(sell, outcome); console.log(`ok   bot selling ${sell}: ${outcome}`); } catch (e) { failed = true; console.log(`FAIL bot selling ${sell}: ${outcome}\n     ${e.stack.split("\n").slice(0, 4).join("\n     ")}`); }
  }
}
for (const sell of ["xbt", "btc"]) for (const outcome of process.env.CROSS_ONLY === "shared" ? [] : ["completes", "seller declines", "seller absent"]) {
  try { await runTake(sell, outcome); console.log(`ok   bot buying ${sell}: ${outcome}`); } catch (e) { failed = true; console.log(`FAIL bot buying ${sell}: ${outcome}\n     ${e.stack.split("\n").slice(0, 5).join("\n     ")}`); }
}
for (const sell of process.env.CROSS_ONLY === "take" ? [] : ["xbt", "btc"]) {
  try { await runShared(sell); console.log(`ok   bot selling ${sell}: two listings on one wallet, both taken`); } catch (e) { failed = true; console.log(`FAIL bot selling ${sell}: two listings on one wallet\n     ${e.stack.split("\n").slice(0, 5).join("\n     ")}`); }
}
for (const list of Object.values(nodes)) for (const e of list) e.close();
process.exit(failed ? 1 : 0);
