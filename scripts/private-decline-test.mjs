#!/usr/bin/env node
// Private mainnet test of the decline (operator only): a buyer takes, the seller declines, the
// buyer is paid back by the cancel, a re-offer of the same payment is refused, and a second buyer
// completes on the reopened listing. Same wallets, keys and state rules as mainnet-test.mjs.
//   LAZSWAP_TEST_STATE=<dir> node scripts/private-decline-test.mjs <listing id>
import { readFileSync, writeFileSync, existsSync, mkdirSync, chmodSync } from "node:fs";
import { createHash } from "node:crypto";
import { homedir } from "node:os";
import { join } from "node:path";
import { loadSwap } from "../web/lazswap.mjs";
import { Chain, EXPLORERS } from "../web/chain.mjs";
import { Flow, verifier, FINAL } from "../web/flow.mjs";

const API = process.env.LAZSWAP_API || "https://swap.lazarus-xbt.xyz";
const DIR = process.env.LAZSWAP_TEST_STATE || join(homedir(), ".local/state/lazswap-mainnet-test");
const WALLET = process.env.LAZSWAP_TEST_WALLET || join(homedir(), ".config/lazswap/test-wallet.env");
mkdirSync(DIR, { recursive: true, mode: 0o700 });

const ua = (url, init = {}) => fetch(url, { ...init, headers: { ...(init.headers || {}), "user-agent": "lazswap-test/1" } });
const swap = await loadSwap(readFileSync(new URL("../web/lazswap.wasm", import.meta.url)));
const verifySpend = verifier(swap);
const chains = { btc: new Chain(EXPLORERS.btc, { fetchFn: ua, verifySpend }), xbt: new Chain(EXPLORERS.xbt, { fetchFn: ua, verifySpend }) };

const keys = Object.fromEntries(readFileSync(WALLET, "utf8").split("\n").filter((l) => l.includes("=")).map((l) => l.trim().split("=")));
const wallet = { xbt: { key: keys.XBT_KEY }, btc: { key: keys.BTC_KEY } };
for (const w of Object.values(wallet)) Object.assign(w, swap({ op: "key", key: w.key }));

// The operator's code, while LazSwap is not open to everyone (LAZSWAP_OPERATOR_CODE in the admin file).
const ADMIN = process.env.LAZSWAP_ADMIN_FILE || join(homedir(), ".config/lazswap/admin.env");
const operatorCode = existsSync(ADMIN) ? (readFileSync(ADMIN, "utf8").match(/^LAZSWAP_OPERATOR_CODE=(\S+)/m) || [])[1] : null;

async function api(method, path, body, token) {
  const headers = { ...(body ? { "content-type": "application/json" } : {}), ...(token ? { "x-lazswap-token": token } : {}), ...(operatorCode ? { "x-lazswap-operator": operatorCode } : {}) };
  const res = await ua(API + path, { method, headers, body: body ? JSON.stringify(body) : undefined });
  const out = await res.json().catch(() => ({ error: `HTTP ${res.status}` }));
  if (!res.ok) throw Object.assign(new Error(out.error || `HTTP ${res.status}`), { status: res.status });
  return out;
}

function fileStore(name) {
  const path = join(DIR, `${name}.json`);
  const load = () => (existsSync(path) ? JSON.parse(readFileSync(path, "utf8")) : {});
  const dump = (d) => { writeFileSync(path, JSON.stringify(d, null, 1), { mode: 0o600 }); chmodSync(path, 0o600); };
  return { get: async (k) => load()[k], set: async (k, v) => { const d = load(); d[k] = v; dump(d); }, keys: async () => Object.keys(load()) };
}
const party = (name) => new Flow({ swap, chains, api, store: fileStore(name) });
const seller = party("seller"), taker = party("taker");
const find = async (flow, id) => (await flow.records()).find((r) => r.id === id) || (() => { throw new Error(`no record ${id}`); })();

// The test wallet pays `sats` to an address on `chain`; the change returns to the wallet.
async function walletPay(chain, address, sats) {
  const w = wallet[chain];
  const utxos = (await chains[chain].utxos(w.address)).filter((u) => u.confirmed).map(({ txid, vout, value }) => ({ txid, vout, value }));
  const dest = swap({ op: "address", address }).script;
  const tx = swap({ op: "pay", chain, key: w.key, utxos, dest, amount: sats, fee_rate: await seller.feeRate(chain), change: w.script });
  const sent = await chains[chain].broadcast(tx.hex);
  if (!sent.accepted) throw new Error(`not accepted: ${sent.errors.join("; ")}`);
  console.log(`paid ${sats} sats on ${chain} to ${address}: ${tx.txid} (${sent.accepted} explorers took it)`);
}

const takerB = party("takerB");
const ID = process.argv[2];
const log = (...a) => console.log(new Date().toISOString().slice(11, 19), ...a);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const stepUntil = async (flow, rec, done, what, mins = 240) => {
  for (let i = 0; i < mins; i++) {
    try { rec = await flow.step(rec); } catch (e) { log(`${what}: error ${e.message}`); }
    log(`${what}: ${rec.phase} | ${rec.note}`);
    if (done(rec)) return rec;
    await wait(60_000);
  }
  throw new Error(`${what}: never got there`);
};
const reoffer = async (t, label) => {
  const auth = createHash("sha256").update("re-offer-" + label).digest("hex");
  try { await api("POST", `/api/listings/${ID}/take`, { take: t.take, refund_a_tx: t.refund_tx, auth_hash: auth }); log(`RE-OFFER ${label}: ACCEPTED (BAD)`); return false; }
  catch (e) { log(`RE-OFFER ${label}: refused ${e.status} ${e.message}`); return e.status === 409; }
};

// 1. The buyer alone, until its take is with the server.
let t = await find(taker, ID);
t = await stepUntil(taker, t, (r) => r.phase === "taken", "buyer A");
// 2. The seller sees it, once (it locks only at 2 confirmations, a later step).
let s = await find(seller, ID);
s = await seller.step(s);
log(`seller: ${s.phase} | ${s.note}`);
if (s.phase !== "taken") throw new Error("the seller does not see the take");
// 3. Decline.
s = await seller.decline(s);
log(`seller DECLINED: ${s.phase} | ${s.note}`);
// 4. The same payment offered again at once: refused as declined.
const r1 = await reoffer(t, "right after the decline");
// 5. The buyer finds the signature, sends the cancel, until it is buried.
t = await stepUntil(taker, t, (r) => ["refunded", "done"].includes(r.phase) || r.phase === "lost", "buyer A");
// 6. And offered again once the cancel is on chain: still refused.
const r2 = await reoffer(t, "after the cancel confirmed");
// 7. A second buyer on the reopened listing, completing normally.
const listing = await api("GET", `/api/listings/${ID}`);
log(`listing now: ${listing.status}`);
let b = await takerB.take(listing, { receive: wallet[listing.terms.chain_b].address, refund: wallet[listing.terms.chain_a].address, lockHours: 24 });
await walletPay(listing.terms.chain_a, b.lock_a_address, b.amount);
for (let i = 0; i < 300; i++) {
  for (const [f, name] of [[seller, "seller"], [takerB, "buyer B"]]) {
    const r = await find(f, ID);
    if (["done", "refunded", "cancelled", "expired"].includes(r.phase) && !(name === "seller" && r.phase === "listed")) continue;
    try { const n = await f.step(r); log(`${name}: ${n.phase} | ${n.note}`); } catch (e) { log(`${name}: error ${e.message}`); }
  }
  const [sx, bx] = [await find(seller, ID), await find(takerB, ID)];
  if (sx.phase === "done" && bx.phase === "done") break;
  await wait(60_000);
}
const [sx, bx] = [await find(seller, ID), await find(takerB, ID)];
log(`RESULT: buyer A ${t.phase}; re-offers refused: ${r1} / ${r2}; seller ${sx.phase}; buyer B ${bx.phase}`);
