#!/usr/bin/env node
// Runs LazSwap on mainnet with the test wallet, through the same code the page runs
// (web/flow.mjs), the live server and the real explorers. Two parties, each with its own
// state file; the "wallets" they pay from are the two keys in the test wallet file.
//
//   node scripts/mainnet-test.mjs wallet
//   node scripts/mainnet-test.mjs list <xbt|btc> <amount sats> <want sats>     (seller)
//   node scripts/mainnet-test.mjs fund <listing id>                            (seller's wallet pays the deposit)
//   node scripts/mainnet-test.mjs board
//   node scripts/mainnet-test.mjs take <listing id> [hours]                    (taker; hours 22-48 until an unanswered payment returns)
//   node scripts/mainnet-test.mjs pay <listing id>                             (taker's wallet pays the lock)
//   node scripts/mainnet-test.mjs step                                         (both parties move one step)
//   node scripts/mainnet-test.mjs loop [minutes]                               (step every minute)
//   node scripts/mainnet-test.mjs decline <listing id>                         (seller signs the buyer's payment back)
//   node scripts/mainnet-test.mjs cancel <listing id>
//   node scripts/mainnet-test.mjs show
//
// Keys are read from LAZSWAP_TEST_WALLET (default ~/.config/lazswap/test-wallet.env) and never printed.
import { readFileSync, writeFileSync, existsSync, mkdirSync, chmodSync } from "node:fs";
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

const line = (r) => `${r.role.padEnd(6)} ${r.id} ${String(r.phase).padEnd(12)} ${r.note}`;
const [cmd, ...args] = process.argv.slice(2);
switch (cmd) {
  case "wallet":
    for (const [chain, w] of Object.entries(wallet)) {
      const coins = await chains[chain].utxos(w.address);
      console.log(`${chain}: ${w.address}  ${coins.reduce((s, u) => s + u.value, 0)} sats in ${coins.length} coins (${coins.filter((u) => !u.confirmed).length} unconfirmed)`);
    }
    break;
  case "list": {
    const [sell, amount, want] = [args[0], Number(args[1]), Number(args[2])];
    const other = sell === "xbt" ? "btc" : "xbt";
    const rec = await seller.list({ sell, amount, want, receive: wallet[other].address, refund: wallet[sell].address });
    console.log(`listed ${rec.id}: selling ${amount} sats of ${sell} for ${want} sats of ${other}\ndeposit ${rec.deposit_sats} sats to ${rec.deposit_address}\nfee rates: ${JSON.stringify({ a: rec.terms.fee_rate_a, b: rec.terms.fee_rate_b })}`);
    break;
  }
  case "fund": { const r = await find(seller, args[0]); await walletPay(r.terms.chain_b, r.deposit_address, r.deposit_sats); break; }
  case "board": console.log(JSON.stringify((await api("GET", "/api/listings")).listings.map(({ id, status, funded, terms }) => ({ id, status, funded, sell: terms.chain_b, amount: terms.amount_b, want: terms.amount_a })), null, 1)); break;
  case "take": {
    const listing = await api("GET", `/api/listings/${args[0]}`);
    const rec = await taker.take(listing, { receive: wallet[listing.terms.chain_b].address, refund: wallet[listing.terms.chain_a].address, lockHours: args[1] ? Number(args[1]) : undefined });
    console.log(`holding ${rec.id} until ${new Date(rec.reserved_until * 1000).toISOString()}\npay exactly ${rec.amount} sats on ${rec.terms.chain_a} to ${rec.lock_a_address}`);
    break;
  }
  case "pay": { const r = await find(taker, args[0]); await walletPay(r.terms.chain_a, r.lock_a_address, r.amount); break; }
  case "cancel": console.log(line(await seller.withdraw(await find(seller, args[0])))); break;
  case "decline": console.log(line(await seller.decline(await find(seller, args[0])))); break;
  case "show": for (const f of [seller, taker]) for (const r of await f.records()) console.log(line(r)); break;
  case "step":
  case "loop": {
    const rounds = cmd === "loop" ? Number(args[0] || 120) : 1;
    const final = FINAL;
    for (let i = 0; i < rounds; i++) {
      let open = 0;
      for (const f of [seller, taker]) for (const r of await f.records()) {
        if (final.includes(r.phase)) continue;
        open++;
        try { console.log(new Date().toISOString().slice(11, 19), line(await f.step(r))); } catch (e) { console.log(new Date().toISOString().slice(11, 19), `${r.role} ${r.id} error: ${e.message}`); }
      }
      if (!open || i === rounds - 1) break;
      await new Promise((r) => setTimeout(r, 60_000));
    }
    break;
  }
  default: console.log("see the top of this file for the commands");
}
