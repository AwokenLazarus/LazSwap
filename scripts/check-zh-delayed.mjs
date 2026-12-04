#!/usr/bin/env node
// Regression check for review 24: a visitor in China with an English browser, whose country
// check (Cloudflare's /cdn-cgi/trace) answers only after the page has drawn its swap cards. The
// wrong-chain cards must end up in Chinese, not English.
//   node scripts/run-local.mjs site https://swap.lazarus-xbt.xyz 8731 &
//   node scripts/check-zh-delayed.mjs [http://127.0.0.1:8731] [/usr/bin/google-chrome]
// Needs `playwright-core` (npm i playwright-core) and a Chrome; not part of `node --test`.
import { chromium } from "playwright-core";

const [base = "http://127.0.0.1:8731", chrome = "/usr/bin/google-chrome"] = process.argv.slice(2);
const b = await chromium.launch({ executablePath: chrome });
const ctx = await b.newContext({ locale: "en-US" });
const page = await ctx.newPage();
const tx = (c) => c.repeat(64), now = Math.floor(Date.now() / 1000);
// The country answers 3 s late.
await page.route("**/cdn-cgi/trace", async (r) => { await new Promise((ok) => setTimeout(ok, 3000)); await r.fulfill({ status: 200, contentType: "text/plain", body: "loc=CN\n" }); });
// Records saved before the page starts, so the first draw happens in English.
await page.addInitScript(([taker, seller]) => {
  localStorage.setItem(`lazswap/swap/${taker.id}`, JSON.stringify(taker));
  localStorage.setItem(`lazswap/swap/${seller.id}`, JSON.stringify(seller));
}, [
  { id: "e1e1e1e1e1e1e1e1e1", role: "taker", phase: "done", created: 1, updated: 1, token: "t", terms: { chain_a: "xbt", chain_b: "btc", amount_a: 50000000, amount_b: 130000 }, lock_a_address: "bc1qx", amount: 50000000, refund_time: now + 86400, lock_a_txid: tx("a"),
    twin_refunds: { [`${tx("b")}:0`]: { txid: tx("c"), value: 123456, copy: false, done: false } } },
  { id: "f2f2f2f2f2f2f2f2f2", role: "seller", phase: "done", created: 1, updated: now, token: "t", terms: { chain_a: "btc", chain_b: "xbt", amount_a: 146000, amount_b: 50000000 }, deposit_address: "bc1qy", deposit_sats: 1,
    deposit_twins: { [`${tx("e")}:1`]: { txid: tx("f"), value: 222222, done: false } } },
]);
await page.goto(`${base}/`);
await page.click('button[data-tab="mine"]');
const cards = () => page.$$eval("#mine .warnbox", (xs) => xs.map((x) => x.innerText));
await page.locator("#mine .warnbox").nth(1).waitFor({ timeout: 15000 }).catch(() => {});
const before = await cards();
await page.waitForTimeout(5000);
const after = await cards();
const english = after.filter((t) => /refund address|deposit address|wallet/i.test(t));
console.log(`before the country answered: ${before.length} card(s), ${before.filter((t) => /[一-鿿]/.test(t)).length} in Chinese`);
console.log(`after: ${after.length} card(s), ${after.filter((t) => /[一-鿿]/.test(t)).length} in Chinese, ${english.length} with English sentences`);
await b.close();
if (after.length < 2 || english.length) { console.error("FAIL: wrong-chain cards are not in Chinese after a late China-IP answer"); process.exit(1); }
console.log("ok");
