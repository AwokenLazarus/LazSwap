// Read-only check of chain.mjs against the real explorers.   node web/test/explorers-live.mjs
import { Chain, EXPLORERS } from "../chain.mjs";
const ua = (url, init = {}) => fetch(url, { ...init, headers: { ...(init.headers || {}), "user-agent": "curl/8.5.0" } });
const xbt = new Chain(EXPLORERS.xbt, { fetchFn: ua }), btc = new Chain(EXPLORERS.btc, { fetchFn: ua });
const now = Math.floor(Date.now() / 1000);
for (const [name, c] of [["xbt", xbt], ["btc", btc]]) {
  const t0 = Date.now();
  const tip = await c.tip();
  console.log(`${name}: tip ${tip.height} time -${now - tip.time}s mediantime -${now - tip.mediantime}s | fee rate ${await c.feeRate()} sat/kvB | ${Date.now() - t0} ms`);
}
const addr = "bc1q43m9c3lckw6t42xdd0drfmva3jyfwe8vxhk9fd";
const coins = await xbt.utxos(addr);
console.log("xbt test wallet coins:", coins.map((u) => `${u.txid.slice(0, 10)}:${u.vout} ${u.value} confirmed=${u.confirmed}`));
const tx = await xbt.tx(coins[0].txid);
console.log("deposit tx:", tx.txid.slice(0, 10), "hex bytes", tx.hex.length / 2, "confirmations", tx.confirmations);
console.log("same txid on btc (twin check):", await btc.tx(coins[0].txid));
// Who spent the first input's coin: must be this transaction itself.
const jf = "bc1qt5praystcdle0nq04e3h02yjszha82uzhww85x6972lcy40k4eyqz9jfaq";
const raw = await (await ua(`${EXPLORERS.xbt[0]}/api/tx/${coins[0].txid}`)).json();
const sp = await xbt.spender(raw.vin[0].txid, raw.vin[0].vout, raw.vin[0].prevout.scriptpubkey_address || jf);
console.log("spender lookup finds the deposit tx:", sp?.txid === coins[0].txid, "confirmed", sp?.confirmed);
console.log("btc test wallet coins:", await btc.utxos("bc1qrfjxk334rylt8e0g6tu5aljmljesh388qlzkgz"));
console.log("unknown tx:", await xbt.tx("00".repeat(32)));
const one = new Chain([EXPLORERS.xbt[0], "https://example.invalid"], { fetchFn: ua, timeoutMs: 4000 });
console.log("one explorer of two answering is not a quorum:", await one.tip().then(() => "ACCEPTED (bad)", (e) => `refused (${e.message})`));
