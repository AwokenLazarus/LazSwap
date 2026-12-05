// The LazSwap page. All text that comes from the server or the chains is written with
// textContent, never as HTML.
import { loadSwap } from "./lazswap.mjs";
import { Chain, EXPLORERS } from "./chain.mjs";
import { Flow, CONFIRMATIONS, FINAL, verifier } from "./flow.mjs";
import qrcode from "./qrcode.mjs";
import { startI18n, i18n } from "./i18n.mjs";
import { drawSnapshot, loadMarket } from "./market.mjs";

// Chinese for visitors who want it (browser, cookie, or a China IP), before anything is drawn.
startI18n();

const $ = (id) => document.getElementById(id);
const el = (tag, props = {}, ...kids) => {
  const n = Object.assign(document.createElement(tag), props);
  for (const k of kids) n.append(k);
  return n;
};
// The coins' names on LazSwap (Mike, 2026-12-05): the blake2b chain is Bitcoin XBT; the SHA-256 chain
// is SHA-256 SPM, which most wallets and exchanges show as "BTC". Internally they stay `xbt`/`btc`.
const NAME = { xbt: "XBT", btc: "SPM" };
const FULL = { xbt: "Bitcoin XBT", btc: "SHA-256 SPM" };
// "a … wallet", saying what an SPM wallet calls the coin (review 32): English and Chinese.
const aWallet = (c) => (c === "btc" ? "an SPM wallet (most wallets show the coin as \"BTC\")" : "an XBT wallet");
const zhWallet = (c) => (c === "btc" ? "SPM 钱包（大多数钱包显示为“BTC”）" : "XBT 钱包");
const EXPLORER = { xbt: "https://mempool.lazarus-xbt.xyz", btc: "https://mempool.space" };
// Beta limits, in sats of each coin: about 1,300 dollars (raised 2026-12-05).
// The server's beta caps (server/src/api.mjs BETA_CAP): checked here first, for a clear message.
const CAP = { xbt: 1_000_000_000, btc: 3_000_000 };

const chip = (c) => el("span", { className: `coin ${c}`, textContent: FULL[c] });
const other = (c) => (c === "xbt" ? "btc" : "xbt");
const coins = (sats) => (sats / 1e8).toFixed(8).replace(/0+$/, "").replace(/\.$/, "");
function sats(text) {
  const t = String(text).trim();
  if (!/^\d+(\.\d{1,8})?$/.test(t)) throw new Error(`"${t}" is not an amount (use a number such as 0.05)`);
  const [whole, frac = ""] = t.split(".");
  return Number(whole) * 1e8 + Number(frac.padEnd(8, "0"));
}

function status(text, bad = false) {
  $("status").textContent = text;
  $("status").classList.toggle("bad", bad);
}

// ---- storage: this browser only

const store = {
  get: async (k) => { const v = localStorage.getItem(`lazswap/${k}`); return v ? JSON.parse(v) : undefined; },
  set: async (k, v) => { localStorage.setItem(`lazswap/${k}`, JSON.stringify(v)); },
  keys: async () => Object.keys(localStorage).filter((k) => k.startsWith("lazswap/")).map((k) => k.slice(8)),
};

// A party's token goes in a header, never in the URL. While LazSwap is not open, the
// operator's code goes along too: the server, not this page, decides who may start a swap.
async function api(method, path, body, token) {
  const code = localStorage.getItem("lazswap/operator");
  const headers = { ...(body ? { "content-type": "application/json" } : {}), ...(token ? { "x-lazswap-token": token } : {}), ...(code ? { "x-lazswap-operator": code } : {}) };
  const res = await fetch(path, { method, headers, body: body ? JSON.stringify(body) : undefined, cache: "no-store", signal: AbortSignal.timeout(30000) });
  const out = await res.json().catch(() => ({ error: `HTTP ${res.status}` }));
  if (!res.ok) throw Object.assign(new Error(out.error || `HTTP ${res.status}`), { status: res.status });
  return out;
}

// One step of one swap at a time, across every tab of this browser: two tabs must never both
// sign for the same swap. (A browser without this lock is refused at start.)
function exclusive(id, fn) {
  return navigator.locks.request(`lazswap/${id}`, fn);
}

let flow;

// ---- tabs

function show(tab) {
  for (const b of $("tabs").querySelectorAll("button")) b.classList.toggle("on", b.dataset.tab === tab);
  for (const t of ["board", "sell", "mine", "how"]) $(`tab-${t}`).hidden = t !== tab;
  if (tab === "board") loadBoard();
  if (tab === "mine") drawMine();
  if (tab === "sell") loadPrice();
}
$("tabs").addEventListener("click", (e) => { if (e.target.dataset?.tab) show(e.target.dataset.tab); });

// ---- the board

async function loadBoard() {
  const box = $("board");
  let listings;
  try { ({ listings } = await api("GET", "/api/listings")); } catch (e) { box.replaceChildren(el("p", { className: "out bad", textContent: `Could not load the listings: ${e.message}` })); return; }
  // What each side is worth in US dollars now (Mike, 2026-12-04): Bitcoin from mempool.space,
  // XBT through NonKYC's mid. Left out if the server has no price.
  const price = await api("GET", "/api/price").catch(() => null);
  usdRate = price?.btc_usd ? { btc: price.btc_usd, xbt: price.xbt_usd } : null;
  // The board's best price each way next to the exchange's, and the Market charts (Mike, 2026-12-05):
  // drawn whether or not there are listings now (review 30).
  drawSnapshot($("snapshot"), listings, price);
  loadMarket($("activity"), api);
  if (!listings.length) { box.replaceChildren(el("p", { className: "lead", textContent: "No listings right now. Be the first: open the Sell tab." })); return; }
  const mine = new Set((await flow.records()).map((r) => r.id));
  const rows = listings.sort((a, b) => Number(b.funded) - Number(a.funded) || a.price - b.price).map((l) => {
    const t = l.terms;
    const state = l.status === "reserved" ? el("span", { className: "pill warn", textContent: "being taken" }) : l.funded ? el("span", { className: "pill good", textContent: "funded" }) : el("span", { className: "pill", textContent: "not funded yet" });
    // Who is behind it: the Lazarus bot (answers within minutes, any hour), or another trader.
    const who = l.bot ? el("span", { className: "pill bot", title: "Listed by the Lazarus bot from its own wallets. It answers within minutes, any hour.", textContent: "🤖 Lazarus bot" })
      : el("span", { className: "pill trader", title: "Listed by another trader. They answer when they come back to their page; if they never do, your payment comes back at your refund time.", textContent: "Trader" });
    const btn = el("button", { textContent: mine.has(l.id) ? "Yours" : "Take", disabled: mine.has(l.id) || l.status === "reserved" || !l.funded });
    btn.addEventListener("click", () => takeForm(l));
    return el("tr", {}, el("td", {}, chip(t.chain_b), ` ${coins(t.amount_b)}`, usdOf(t.chain_b, t.amount_b)), el("td", {}, chip(t.chain_a), ` ${coins(t.amount_a)}`, usdOf(t.chain_a, t.amount_a)),
      el("td", { textContent: `${perXbt(t).toFixed(8)} SPM per XBT` }), el("td", {}, who, " ", state), el("td", {}, btn));
  });
  box.replaceChildren(el("table", {}, el("thead", {}, el("tr", {}, ...["You get", "You pay", "Price", "", ""].map((h) => el("th", { textContent: h })))), el("tbody", {}, ...rows)));
}

// Dollar value of an amount, as a small line under it ("≈ $1,234"), when a price is known.
let usdRate = null;
const usdFmt = (v) => new Intl.NumberFormat("en-US", { style: "currency", currency: "USD", maximumFractionDigits: v < 100 ? 2 : 0 }).format(v);
function usdOf(chain, sats) {
  if (!usdRate?.[chain]) return "";
  return el("span", { className: "usd", title: `At ${usdFmt(usdRate.btc)} per SPM (mempool.space)${chain === "xbt" ? " and NonKYC's XBT/SPM midpoint" : ""}`, textContent: `≈ ${usdFmt((sats / 1e8) * usdRate[chain])}` });
}

// A listing's price in BTC per XBT, whichever way it goes.
const perXbt = (t) => (t.chain_b === "xbt" ? t.amount_a / t.amount_b : t.amount_b / t.amount_a);

// An address field marked with its coin, so it is clear which wallet it comes from.
function addrField(name, coin, title, why) {
  return el("label", { className: "addr" }, el("span", { className: "addr-h" }, chip(coin), ` ${title}`),
    el("input", { name, placeholder: "bc1…", required: true, spellcheck: false }), el("span", { className: "addr-why", textContent: why }));
}

function choice(name, value, head, text, checked) {
  return el("label", { className: "choice" }, el("input", { type: "radio", name, value, checked }), el("span", {}, el("b", { textContent: head }), el("span", { className: "small", textContent: text })));
}

function takeForm(l) {
  const t = l.terms, pay = t.chain_a, get = t.chain_b;
  const form = el("form", { autocomplete: "off" },
    el("h3", { textContent: "Take this listing" }),
    el("div", { className: "trade" },
      el("div", { className: "side" }, el("p", { className: "side-h", textContent: "You pay" }), el("p", { className: "big" }, chip(pay), ` ${coins(t.amount_a)}`), usdOf(pay, t.amount_a)),
      el("div", { className: "arrow", "aria-hidden": "true", textContent: "→" }),
      el("div", { className: "side" }, el("p", { className: "side-h", textContent: "You get" }), el("p", { className: "big" }, chip(get), ` ${coins(t.amount_b)}`), usdOf(get, t.amount_b))),
    el("div", { className: "addr-grid" },
      addrField("refund", pay, `Your ${NAME[pay]} address`, `Your ${NAME[pay]} comes back here if the swap stops.`),
      addrField("receive", get, `Your ${NAME[get]} address`, `Your ${NAME[get]} arrives here.`)),
    el("p", { className: "hint warn-hint", textContent: "XBT and SPM addresses both start with bc1 and look alike. Copy each one from the matching wallet. Your SPM wallet probably calls it \"BTC\"." }),
    el("fieldset", { className: "choices" }, el("legend", { textContent: "If the seller never answers, refund me after" }),
      choice("lock", "48", "48 hours", "Recommended. Gives the seller time to answer.", true),
      choice("lock", "24", "24 hours", "Faster refund. The seller must answer within a few hours.", false)),
    el("label", {}, "Email me when it's time to collect ", el("span", { className: "opt", textContent: "optional" }), el("input", { name: "email", type: "email", placeholder: "you@example.org", autocomplete: "off", spellcheck: false })),
    el("p", { className: "hint", textContent: "Used for that one message, then deleted. Without email, keep this tab open or check back every hour or two: once the seller locks, you have about 5 hours to collect." }),
    el("button", { type: "submit", className: "primary", textContent: "Hold this listing and show me where to pay" }),
    el("p", { className: "small", textContent: `Held for you for 20 minutes. You'll pay ${coins(t.amount_a)} ${NAME[pay]} plus your wallet's network fee.` }),
    el("p", { className: "out" }));
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const out = form.querySelector(".out"), btn = form.querySelector("button");
    btn.disabled = true; out.className = "out"; out.textContent = "Working…";
    try {
      await exclusive(l.id, () => flow.take(l, { receive: form.receive.value.trim(), refund: form.refund.value.trim(), email: form.email.value.trim() || undefined, lockHours: Number(form.lock.value) }));
      await backup(form.email.value.trim() || undefined);
      $("take").hidden = true;
      show("mine");
    } catch (err) { out.className = "out bad"; out.textContent = err.message; btn.disabled = false; }
  });
  $("take").replaceChildren(form);
  $("take").hidden = false;
  form.scrollIntoView({ behavior: "smooth" });
}

// ---- selling

const sellForm = $("sell-form");
let market = null; // BTC per XBT (mid), from /api/price
let pricePct = null;
let marketSource = "";

// What the seller asks, in the other coin, per coin sold; and the market's rate for that.
const rateOf = (sell) => (market ? (sell === "xbt" ? market : 1 / market) : null);
const fmt = (n, d = 8) => n.toFixed(d).replace(/0+$/, "").replace(/\.$/, "");

function sellCoins() {
  const sell = sellForm.sell.value, get = other(sell);
  for (const n of sellForm.querySelectorAll("[data-coin]")) {
    const c = n.dataset.coin === "sell" ? sell : get;
    if (n.classList.contains("coin")) { n.className = `coin ${c}`; n.textContent = n.closest(".amt") ? NAME[c] : FULL[c]; }
  }
  const recv = sellForm.querySelector('label.addr[data-coin="get"]'), ref = sellForm.querySelector('label.addr[data-coin="sell"]');
  recv.querySelector(".addr-h").lastChild.textContent = ` Your ${NAME[get]} address`;
  ref.querySelector(".addr-h").lastChild.textContent = ` Your ${NAME[sell]} address`;
  sellForm.amount.placeholder = sell === "xbt" ? "1" : "0.003";
  sellForm.want.placeholder = sell === "xbt" ? "0.0028" : "1";
}

function applyPct() {
  const sell = sellForm.sell.value, rate = rateOf(sell);
  let amount;
  try { amount = sats(sellForm.amount.value) / 1e8; } catch { amount = 0; }
  if (pricePct === null || !rate || !amount) return;
  // XBT to 4 decimals, BTC to the satoshi.
  sellForm.want.value = fmt(amount * rate * (1 + pricePct / 100), sell === "xbt" ? 8 : 4);
}

function showPrice() {
  const sell = sellForm.sell.value, get = other(sell), rate = rateOf(sell), out = $("your-price");
  if (rate) $("market").replaceChildren("Market now: 1 ", chip(sell), ` = ${fmt(rate, sell === "xbt" ? 8 : 2)} `, chip(get), el("span", { className: "small", textContent: ` · ${marketSource}, midpoint` }));
  for (const b of $("price-chips").querySelectorAll("button")) b.classList.toggle("on", pricePct !== null && Number(b.dataset.pct) === pricePct);
  let amount, want;
  try { amount = sats(sellForm.amount.value); want = sats(sellForm.want.value); } catch { amount = want = 0; }
  out.className = "your-price";
  if (!amount || !want) { out.textContent = rate ? "Enter an amount, then pick a price." : ""; return; }
  const mine = want / amount;
  const parts = [`Your price: 1 ${NAME[sell]} = ${fmt(mine, sell === "xbt" ? 8 : 2)} ${NAME[get]}`];
  if (rate) {
    const diff = (mine / rate - 1) * 100;
    const tag = Math.abs(diff) < 0.05 ? "at market" : `${diff > 0 ? "+" : "−"}${Math.abs(diff).toFixed(1)}% vs market`;
    parts.push(tag);
    out.classList.add(Math.abs(diff) > 15 ? "far" : diff > 0 ? "above" : "below");
    if (Math.abs(diff) > 15) parts.push("far from market: check the amounts");
  }
  if (amount > CAP[sell] || want > CAP[get]) { parts.push(`over the beta limit (${coins(CAP.xbt)} XBT or ${coins(CAP.btc)} SPM)`); out.classList.add("far"); }
  out.textContent = parts.join(" · ");
}

async function loadPrice() {
  try {
    const p = await api("GET", "/api/price");
    market = p.mid;
    marketSource = p.source;
  } catch {
    market = null;
    $("market").textContent = "No market price available right now. Set your own price.";
  }
  $("price-chips").hidden = !market;
  showPrice();
}

sellForm.addEventListener("change", (e) => {
  if (e.target.name === "sell") {
    // Flipping the coin: start again from a typical amount of the new one, at market.
    sellCoins();
    sellForm.amount.value = sellForm.sell.value === "xbt" ? "1" : "0.002";
    sellForm.want.value = "";
    // The two address boxes change coins with it: what was typed is for the other chain now, and
    // both kinds start with bc1, so nothing else would catch it.
    sellForm.refund.value = "";
    sellForm.receive.value = "";
    if (market) { pricePct ??= 0; applyPct(); }
  }
  showPrice();
});
sellForm.addEventListener("input", (e) => {
  if (e.target.name === "want") pricePct = null;
  if (e.target.name === "amount") applyPct();
  showPrice();
});
$("price-chips").addEventListener("click", (e) => {
  if (!e.target.dataset?.pct) return;
  pricePct = Number(e.target.dataset.pct);
  if (!sellForm.amount.value) sellForm.amount.value = sellForm.sell.value === "xbt" ? "1" : "0.001";
  applyPct(); showPrice();
});

$("sell-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const f = e.target, out = $("sell-out"), btn = f.querySelector("button");
  btn.disabled = true; out.className = "out"; out.textContent = "Working…";
  try {
    const sell = f.sell.value;
    const amount = sats(f.amount.value), want = sats(f.want.value);
    if (amount > CAP[sell] || want > CAP[other(sell)]) throw new Error(`During the beta a listing is limited to ${coins(CAP.xbt)} XBT or ${coins(CAP.btc)} SPM.`);
    const email = f.email.value.trim() || undefined;
    await flow.list({ sell, amount, want, receive: f.receive.value.trim(), refund: f.refund.value.trim(), email });
    await backup(email);
    f.reset(); pricePct = null; sellCoins(); showPrice(); out.textContent = "";
    show("mine");
  } catch (err) { out.className = "out bad"; out.textContent = err.message; }
  btn.disabled = false;
});

// ---- my swaps

function download(name, data) {
  const a = el("a", { href: URL.createObjectURL(new Blob([JSON.stringify(data, null, 1)], { type: "application/json" })), download: name });
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 5000);
}

// A QR code of a payment request, drawn as SVG from the code's module matrix (no HTML strings).
function qr(text) {
  const q = qrcode(0, "M");
  q.addData(text);
  q.make();
  const n = q.getModuleCount(), NS = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(NS, "svg");
  svg.setAttribute("viewBox", `-4 -4 ${n + 8} ${n + 8}`);
  svg.setAttribute("class", "qr");
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", "QR code of the payment request");
  const bg = document.createElementNS(NS, "rect");
  Object.entries({ x: -4, y: -4, width: n + 8, height: n + 8, fill: "#fff" }).forEach(([k, v]) => bg.setAttribute(k, v));
  let d = "";
  for (let r = 0; r < n; r++) for (let c = 0; c < n; c++) if (q.isDark(r, c)) d += `M${c} ${r}h1v1h-1z`;
  const path = document.createElementNS(NS, "path");
  path.setAttribute("d", d);
  path.setAttribute("fill", "#000");
  svg.append(bg, path);
  return svg;
}

function copyButton(text) {
  const b = el("button", { type: "button", className: "copy", textContent: "Copy" });
  b.addEventListener("click", async () => { try { await navigator.clipboard.writeText(text); b.textContent = "Copied"; } catch { b.textContent = "Select and copy"; } setTimeout(() => { b.textContent = "Copy"; }, 2000); });
  return b;
}

// Where to pay (Mike, 2026-12-05): first which coin this is, with a warning that both chains' addresses
// look alike and that most wallets call SPM "BTC"; the address, amount and QR code only after the
// payer says their wallet sends that coin. The QR code holds the address alone, not a "bitcoin:" link,
// which a phone would open in its default wallet, whichever chain that is.
const coinChecked = new Set(); // addresses whose coin was confirmed, while this page is open
const CHECK = {
  btc: {
    warn: "Check which coin you are sending. This address is for SHA-256 SPM, which most wallets and exchanges call \"BTC\" or \"Bitcoin\". Both chains use addresses that look the same.",
    button: "I've checked: my wallet is sending SHA-256 SPM (shown there as BTC)",
  },
  xbt: {
    warn: "Check which coin you are sending. This address is for Bitcoin XBT, the blake2b chain. Do not send from a wallet or exchange account that holds the SHA-256 coin, which most call \"BTC\" or \"Bitcoin\". Both chains use addresses that look the same.",
    button: "I've checked: my wallet is sending Bitcoin XBT",
  },
};
// What happens to the other chain's coins sent here by mistake.
const MISTAKE = {
  seller: "Sent the other coin by mistake? This page sends it back to the address you gave for that coin, while it is open.",
  taker: "Sent the other coin by mistake? It comes back to the address you gave for that coin at your refund time.",
};
function payBox(label, address, amount, chain, role = "taker") {
  const box = el("div", { className: `pay-wrap pay-${chain}` });
  const details = () => el("div", { className: "pay" }, el("div", { className: "pay-qr" }, qr(address)),
    el("div", { className: "pay-text" }, el("div", { className: "small", textContent: label }),
      el("div", {}, chip(chain), " ", el("code", { textContent: address }), " ", copyButton(address)),
      el("div", {}, "Amount: ", el("code", { textContent: coins(amount) }), ` ${NAME[chain]} `, copyButton(coins(amount))),
      el("div", { className: "small", textContent: "The QR code holds the address only: enter the amount in your wallet." }),
      el("div", { className: "small warn-hint", textContent: role === "seller"
        ? "Send at least this amount, with the network fee on top. If your wallet offers to take the fee out of the amount (\"subtract fee from amount\"), turn that off."
        : "Send exactly this amount, in one payment, with the network fee on top. If your wallet offers to take the fee out of the amount (\"subtract fee from amount\"), turn that off. Do not send to this address twice." }),
      el("div", { className: "small warn-hint", textContent: MISTAKE[role === "seller" ? "seller" : "taker"] })));
  if (coinChecked.has(address)) { box.append(details()); return box; }
  const ok = el("button", { type: "button", className: "chain-ok", textContent: CHECK[chain].button });
  ok.addEventListener("click", () => { coinChecked.add(address); box.replaceChildren(details()); });
  box.append(el("div", { className: `warnbox chain-check ${chain}` }, el("p", {}, chip(chain)), el("p", { textContent: CHECK[chain].warn }), ok));
  return box;
}

const txLink = (chain, txid, text) => el("a", { href: `${EXPLORER[chain]}/tx/${txid}`, target: "_blank", rel: "noopener noreferrer", textContent: text });

// Where a swap is, as steps, with what to expect next.
const MIN = { btc: "~20 min", xbt: "~75 min" };
function stages(r) {
  const t = r.terms, at = (s) => new Date(s * 1000).toLocaleString([], { weekday: "short", hour: "numeric", minute: "2-digit" });
  const refundAt = r.refund_time ? at(r.refund_time + 3600) : null;
  if (r.role === "taker") {
    const steps = ["Pay", "Confirm", "Seller locks", "Collect", "Done"];
    const i = { pay: r.lock_a_txid ? 1 : 0, paid: 2, taken: 2, claiming: 3, done: 5 }[r.phase];
    const next = [
      `Pay now: the listing is held until ${new Date(r.reserved_until * 1000).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}.`,
      `Your payment is confirming: ${MIN[t.chain_a]}.`,
      r.lock_b_txid ? `The seller's lock is confirming (${CONFIRMATIONS[t.chain_b]} confirmations, ${MIN[t.chain_b]}). This page then collects for you by itself: there is nothing to press. Keep it open.`
        : `Waiting for the seller to lock: usually minutes to a few hours.${refundAt ? ` No answer by ${refundAt}? Your payment comes back.` : ""}`,
      `Collecting your ${NAME[t.chain_b]} now: it arrives in ${MIN[t.chain_b]}. Keep this tab open.`,
    ][i];
    return { steps, i, next };
  }
  const steps = ["Fund", "On the board", "Lock", "Buyer collects", "Paid"];
  const i = { listed: r.funded ? 1 : 0, taken: 2, locking: 2, locked: 3, done: 5 }[r.phase];
  const next = [
    `Send the coins below. The listing goes on the board after ${MIN[t.chain_b]}.`,
    "Waiting for a buyer. You'll need to come back once when someone pays.",
    "A buyer paid. Keep this tab open: your page locks your coins (about a minute, then it confirms).",
    `Waiting for the buyer to collect, then you get paid: usually within an hour.`,
  ][i];
  return { steps, i, next };
}

function stepper(r) {
  const s = stages(r);
  if (s.i === undefined) {
    const back = { refunded: "Refunded", cancelling: "Refund on its way", lost: "Refund pending", cancelled: "Cancelled", expired: "Ended", relisted: "Made again" }[r.phase] || r.phase;
    return el("div", { className: "track off" }, el("span", { className: "track-end", textContent: back }));
  }
  const ol = el("ol", { className: "track" }, ...s.steps.map((name, k) => el("li", { className: k < s.i ? "done" : k === s.i ? "now" : "" }, el("span", { textContent: name }))));
  return el("div", {}, ol, s.next ? el("p", { className: "next", textContent: s.next }) : "");
}

function card(r) {
  const t = r.terms;
  const title = r.role === "seller" ? `Selling ${coins(t.amount_b)} ${NAME[t.chain_b]} for ${coins(t.amount_a)} ${NAME[t.chain_a]}` : `Buying ${coins(t.amount_b)} ${NAME[t.chain_b]} for ${coins(t.amount_a)} ${NAME[t.chain_a]}`;
  const c = el("div", { className: "card" }, el("h3", { textContent: title }), stepper(r), el("p", { className: "note", textContent: r.note || "" }));
  // Waiting for its deposit: when the listing ends if not enough arrives (2026-12-05).
  if (r.role === "seller" && r.phase === "listed" && !r.funded && r.unfunded_ends) {
    const at = new Date(r.unfunded_ends * 1000).toISOString().slice(0, 16).replace("T", " ");
    c.append(el("p", { className: "small", textContent: `If not enough has arrived by ${at} UTC, the listing ends. Your coins stay at the deposit address for you to take back.` }));
  }
  // Funding: the whole amount, or only what is still missing when part has arrived (2026-12-05).
  const missing = r.deposit_have > 0 ? r.deposit_missing ?? r.deposit_sats - r.deposit_have : r.deposit_sats;
  if (r.role === "seller" && r.phase === "listed" && !r.funded && missing > 0) {
    c.append(r.deposit_have > 0
      ? payBox(`Send the rest from your ${NAME[t.chain_b]} wallet${t.chain_b === "btc" ? " (it shows the coin as BTC)" : ""} to the same address`, r.deposit_address, missing, t.chain_b, "seller")
      : payBox(`Fund the listing: send from your ${NAME[t.chain_b]} wallet${t.chain_b === "btc" ? " (it shows the coin as BTC)" : ""} to`, r.deposit_address, r.deposit_sats, t.chain_b, "seller"));
  }
  if (r.role === "taker" && r.phase === "pay") {
    if (r.pay_seen_txid) {
      c.append(el("p", { className: "seen" }, "✓ Payment seen on chain: ", txLink(t.chain_a, r.pay_seen_txid, "view it"), " · waiting for its first confirmation."));
    } else if (Date.now() / 1000 > r.reserved_until) {
      // The hold is over and nothing was seen: no address, amount or QR code is shown any more, so
      // that nobody coming back to this page pays for a listing that may be gone (deep review).
      c.append(el("div", { className: "notebox warn", textContent: "The hold on this listing has run out. Do not pay now: the listing may have been taken or changed. If you already paid, keep this page open; the payment is found by itself. Otherwise take the listing again from the board." }));
    } else {
      c.append(payBox(`Pay from your ${NAME[t.chain_a]} wallet${t.chain_a === "btc" ? " (it shows the coin as BTC)" : ""}, exactly this amount, to`, r.lock_a_address, r.amount, t.chain_a));
    }
    if (r.pay_seen_txid || Date.now() / 1000 <= r.reserved_until) c.append(el("p", { className: "small", textContent: `Held for you until ${new Date(r.reserved_until * 1000).toLocaleTimeString()}, and longer once your payment is seen. Pay in one payment of exactly this amount. If it is slow to confirm you may speed it up (replace-by-fee, or child-pays-for-parent from its change), as long as the faster version still pays exactly this amount to this address: the swap starts from whichever version confirms. Keep this page open until it says the seller has been told.` }));
  }
  // A payment to the swap's address that is not the swap's own (deep review, 2026-12-05).
  if (r.role === "taker" && r.extra_waiting > 0) {
    c.append(el("div", { className: "notebox warn", textContent: "Another payment to this swap's address was found. It is not part of the swap. This page sends it back to your refund address once the refund time has passed: open this page again then." }));
  }
  // A collection sped up by a higher fee: one payment, though a wallet may list both versions.
  // Only when the version on chain is a later one, or none is seen yet and a later one was sent.
  if (r.role === "taker" && (r.claim_live_txid ? (r.claim_live_step ?? 0) > 0 : (r.claim_step ?? 0) > 0)) {
    const first = (r.claim_txs?.[0] || r.claim_tx)?.txid;
    c.append(el("div", { className: "notebox" }, `Your collection was sped up with a higher network fee. `,
      first ? txLink(t.chain_b, first, "The earlier version") : "The earlier version", " is replaced and will never arrive; some wallets and exchanges briefly list both. ",
      r.claim_live_sats ? `You receive ${coins(r.claim_live_sats)} ${NAME[t.chain_b]}, once` : "You receive it once", r.claim_live_txid ? el("span", {}, ": ", txLink(t.chain_b, r.claim_live_txid, "this one")) : "", "."));
  }
  if (r.twin) c.append(el("div", { className: "warnbox", textContent: `The coins you paid with also exist on the ${NAME[other(t.chain_a)]} chain, where this payment can be copied by anyone. If it is, this page sends that copy back to your refund address at your refund time. Keep this page or your backup until then.` }));
  // Coins seen at this swap's payment address on the other chain: a copy, or a wrong-wallet
  // payment. Each comes back at the refund time (Mike, 2026-12-04; review 18b).
  // In Chinese these cards are written whole (review 23: they are made of several pieces, which
  // the translator does not match), with the same links in the same places.
  const zh = i18n.lang === "zh-CN";
  for (const [key, w] of Object.entries(r.twin_refunds || {})) {
    const oc = other(t.chain_a), what = w.copy ? `A copy of your payment` : `${coins(w.value)} ${NAME[oc]} sent to this swap's address with ${aWallet(oc)}`;
    if (zh) {
      const who = w.copy ? "你付款的一份副本" : `有 ${coins(w.value)} ${NAME[oc]} 被人用 ${zhWallet(oc)}转到了这个兑换地址，它`;
      c.append(el("div", { className: "warnbox" }, `${who}出现在 ${NAME[oc]} 链上（`, txLink(oc, key.split(":")[0], "查看"), `）。${w.done ? "它已退回" : "本页面会把它退回"}到${w.to === "recv" ? `你填写的 ${NAME[oc]} 收款地址` : `你在 ${NAME[oc]} 链上的退款地址`}${w.done ? "" : `，时间为你的退款时间 ${new Date((r.refund_time + 3600) * 1000).toLocaleString()}`}：`, txLink(oc, w.txid, "退款交易"), `。${w.to === "recv" ? "" : `该地址属于你填写的退款钱包${w.copy ? "" : `；要使用那里的 ${NAME[oc]}，请把该钱包的私钥导入一个 ${zhWallet(oc)}`}。`}${w.done ? "" : "在此之前请保留本页面或你的备份。"}`));
      continue;
    }
    c.append(el("div", { className: "warnbox" }, `${what} is on the ${NAME[oc]} chain (`, txLink(oc, key.split(":")[0], "view"), `). ${w.done ? "It has come back" : "This page sends it back"} to ${w.to === "recv" ? `the ${NAME[oc]} address you gave to receive at` : `your refund address on the ${NAME[oc]} chain`}${w.done ? "" : ` at your refund time, ${new Date((r.refund_time + 3600) * 1000).toLocaleString()}`}: `, txLink(oc, w.txid, "the refund"), `. ${w.to === "recv" ? "" : `That address belongs to the wallet you gave for refunds; ${w.copy ? "" : `to spend ${NAME[oc]} there, open that wallet's key in ${aWallet(oc)}. `}`}Keep this page or your backup until then.`));
  }
  for (const [key, w] of Object.entries(r.deposit_twins || {})) {
    const oc = other(t.chain_b);
    if (zh) {
      c.append(el("div", { className: "warnbox" }, `有 ${coins(w.value)} ${NAME[oc]} 被人用 ${zhWallet(oc)}转到了这个挂单的存款地址（`, txLink(oc, key.split(":")[0], "查看"), `）。${w.done ? "它已被归集" : "本页面正在把它归集"}到${w.to === "recv" ? `你填写的 ${NAME[oc]} 收款地址` : `你在 ${NAME[oc]} 链上的退款地址`}：`, txLink(oc, w.txid, "归集交易"), w.to === "recv" ? "。" : `。该地址属于你填写的退款钱包；要使用那里的 ${NAME[oc]}，请把它的私钥导入一个 ${zhWallet(oc)}。`));
      continue;
    }
    c.append(el("div", { className: "warnbox" }, `${coins(w.value)} ${NAME[oc]} was sent to this listing's deposit address with ${aWallet(oc)} (`, txLink(oc, key.split(":")[0], "view"), `). ${w.done ? "It has been swept back" : "This page is sweeping it back"} to ${w.to === "recv" ? `the ${NAME[oc]} address you gave to receive at` : `your refund address on the ${NAME[oc]} chain`}: `, txLink(oc, w.txid, "the sweep"), w.to === "recv" ? "." : `. That address belongs to the wallet you gave for refunds; to spend ${NAME[oc]} there, open its key in ${aWallet(oc)}.`));
  }
  const links = el("p", { className: "small" });
  if (r.lock_a_txid) links.append(txLink(t.chain_a, r.lock_a_txid, "buyer's payment"), " · ");
  else if (r.pay_seen_txid) links.append(txLink(t.chain_a, r.pay_seen_txid, "your payment (confirming)"), " · ");
  const lockB = r.lock_b_tx?.txid || r.lock_b_txid;
  if (lockB) links.append(txLink(t.chain_b, lockB, "seller's lock"), " · ");
  if (r.claim_live_txid || r.claim_tx?.txid) links.append(txLink(t.chain_b, r.claim_live_txid || r.claim_tx.txid, "collected"), " · ");
  if (r.payout_txid) links.append(txLink(t.chain_a, r.payout_txid, "payout to seller"), " · ");
  if (r.cancel_txid) links.append(txLink(t.chain_a, r.cancel_txid, "payment returned"), " · ");
  links.append(`listing ${r.id}`);
  c.append(links);
  if (r.refund_time && !FINAL.includes(r.phase) && !(r.role === "taker" && ["paid", "taken"].includes(r.phase))) c.append(el("p", { className: "small", textContent: `If it stops here, your refund becomes valid about ${new Date((r.refund_time + 3600) * 1000).toLocaleString()}.` }));
  if (r.role === "taker" && r.phase === "taken") c.append(el("p", { className: "small", textContent: "Once the seller's lock is confirmed, this page collects for you by itself: there is no button. Keep it open, or come back within an hour or two: collecting must happen within about 5 hours of the seller's lock." }));
  const actions = el("p", {});
  // Coins sent to this swap's address with the wrong wallet, or a copy, at any time (review 19).
  if ((r.role === "taker" && r.lock_a_address) || (r.role === "seller" && r.deposit_address)) {
    const look = el("button", { textContent: "Look for coins sent here by mistake" });
    look.addEventListener("click", async () => {
      look.disabled = true;
      try { await exclusive(r.id, async () => flow.twinStep(await store.get(`swap/${r.id}`), { force: true })); status("Looked on the other chain. Anything found is shown on the swap, with its refund."); } catch (e) { status(e.message, true); }
      drawMine();
    });
    actions.append(look, " ");
  }
  if (r.refund_tx) {
    const b = el("button", { textContent: "Save safety file" });
    b.addEventListener("click", () => download(`lazswap-safety-${r.id}.json`, flow.safetyFile(r)));
    actions.append(b, " ");
  }
  // Declining (signing a buyer's payment back) is left to the Lazarus bot during the beta: a
  // seller on two devices, or restoring an older backup, could otherwise lock for a payment it
  // had signed back (audit 2026-12-02, C3). flow.decline stays for when that is guarded.
  // A listing made again at its deposit's size offers nothing: its coins back the new one.
  if (r.role === "seller" && !["taken", "locking", "locked", "relisted"].includes(r.phase) && (!r.relist || !r.relist.posted)) {
    const b = el("button", { textContent: r.phase === "listed" ? "Cancel and take my deposit back" : "Take back what is at the deposit address" });
    b.addEventListener("click", async () => {
      b.disabled = true;
      try { await exclusive(r.id, async () => flow.withdraw(await store.get(`swap/${r.id}`))); } catch (e) { status(e.message, true); }
      drawMine();
    });
    actions.append(b);
  }
  if (actions.childNodes.length) c.append(actions);
  return c;
}

async function drawMine() {
  const recs = await flow.records();
  const open = recs.filter((r) => !FINAL.includes(r.phase)).length;
  $("mine-count").textContent = open ? `(${open})` : "";
  if ($("tab-mine").hidden) return;
  $("mine").replaceChildren(...(recs.length ? recs.map(card) : [el("p", { className: "lead", textContent: "Nothing yet." })]));
}

// The backup holds the keys of every swap in this browser. It is offered after each new
// listing or take, before any coin is sent.
async function backup(email) {
  download(`lazswap-backup-${new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19)}.json`, { lazswap_backup: 1, records: await flow.records() });
  status("A backup file was just saved to your downloads. Keep it until the swap is finished: it is the only copy of your swap outside this browser.");
  if (email) offerMail(email);
}
$("export").addEventListener("click", () => backup());
// The language changed after the page drew (the China-IP check): draw the swap cards again.
window.addEventListener("lazswap:lang", () => { if (flow) drawMine(); });

// ---- the encrypted backup by email (Mike, first live swap)
// Encrypted here with a passphrase the user chooses (PBKDF2-SHA-256, 600,000 rounds; AES-256-GCM).
// The passphrase never leaves this page; the server only relays the ciphertext to the address.
// In pieces: one call with every byte as an argument fails on a large backup (deep review).
const b64 = (u8) => { let s = ""; for (let i = 0; i < u8.length; i += 8192) s += String.fromCharCode(...u8.subarray(i, i + 8192)); return btoa(s); };
const unb64 = (s) => Uint8Array.from(atob(s), (c) => c.charCodeAt(0));
async function backupKey(pass, salt) {
  const base = await crypto.subtle.importKey("raw", new TextEncoder().encode(pass), "PBKDF2", false, ["deriveKey"]);
  return crypto.subtle.deriveKey({ name: "PBKDF2", hash: "SHA-256", salt, iterations: 600_000 }, base, { name: "AES-GCM", length: 256 }, false, ["encrypt", "decrypt"]);
}
async function seal(data, pass) {
  const salt = crypto.getRandomValues(new Uint8Array(16)), iv = crypto.getRandomValues(new Uint8Array(12));
  const ct = new Uint8Array(await crypto.subtle.encrypt({ name: "AES-GCM", iv }, await backupKey(pass, salt), new TextEncoder().encode(JSON.stringify(data))));
  return `LAZSWAP-BACKUP-1:${b64(salt)}:${b64(iv)}:${b64(ct)}`;
}
async function unseal(text, pass) {
  const m = /LAZSWAP-BACKUP-1:([A-Za-z0-9+/=]+):([A-Za-z0-9+/=]+):([A-Za-z0-9+/=]+)/.exec(text.replace(/\s+/g, ""));
  if (!m) throw new Error("that is not an emailed LazSwap backup");
  try {
    const pt = await crypto.subtle.decrypt({ name: "AES-GCM", iv: unb64(m[2]) }, await backupKey(pass, unb64(m[1])), unb64(m[3]));
    return JSON.parse(new TextDecoder().decode(pt));
  } catch { throw new Error("wrong passphrase, or the text is incomplete"); }
}

function offerMail(email) {
  const form = el("form", { className: "card mailbox", autocomplete: "off" },
    el("h3", { textContent: "Email yourself an encrypted backup" }),
    el("p", { className: "small", textContent: "Choose a passphrase. The backup is locked with it here in your browser before it is sent; LazSwap cannot read it and keeps no copy. Without the passphrase the email is useless, so write it down." }),
    el("label", {}, "Email ", el("input", { name: "email", type: "email", value: email || "", required: true, spellcheck: false })),
    el("label", {}, "Passphrase ", el("input", { name: "pass", type: "password", minLength: 10, required: true, autocomplete: "new-password" })),
    el("label", {}, "Passphrase again ", el("input", { name: "again", type: "password", minLength: 10, required: true, autocomplete: "new-password" })),
    el("button", { type: "submit", className: "primary", textContent: "Send encrypted backup" }), " ",
    el("button", { type: "button", className: "skip", textContent: "Not now" }),
    el("p", { className: "out" }));
  form.querySelector(".skip").addEventListener("click", () => form.remove());
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const out = form.querySelector(".out");
    if (form.pass.value !== form.again.value) { out.className = "out bad"; out.textContent = "The two passphrases differ."; return; }
    out.className = "out"; out.textContent = "Encrypting…";
    try {
      // The emailed copy holds the swaps that still need their keys: open ones, and finished ones
      // still watched for stray coins (deep review, 2026-12-05: with every swap ever made in it,
      // it outgrew what an email may carry after about four). The backup file holds them all.
      const now = Date.now() / 1000;
      // A finished swap still needs its keys, whatever its age, while a seller's deposit may still
      // be at its address (ended without being paid, and never taken back) or a refund of stray
      // coins is not done (review 58).
      const open = (m) => Object.values(m || {}).some((x) => !x.done);
      const needs = (r) => !FINAL.includes(r.phase) || now < Math.max(r.refund_time || 0, r.updated || 0) + 7 * 86400
        // (a withdrawal sent is not one confirmed, and coins can arrive after it: these are kept)
        || (r.role === "seller" && ["cancelled", "expired"].includes(r.phase))
        || open(r.twin_refunds) || open(r.deposit_twins) || r.extra_waiting > 0;
      const live = (await flow.records()).filter(needs);
      const sealed = await seal({ lazswap_backup: 1, records: live }, form.pass.value);
      if (sealed.length > 48 * 1024) throw new Error("Too many open swaps for an emailed backup. Use \"Save backup of all swaps\" instead: it holds everything.");
      await api("POST", "/api/backup", { email: form.email.value.trim(), backup: sealed });
      form.replaceChildren(el("p", { className: "out", textContent: `Sent to ${form.email.value.trim()}. Keep that email and your passphrase until your swaps are finished.` }));
    } catch (err) { out.className = "out bad"; out.textContent = err.message; }
  });
  $("mine").before(form);
}
$("mail-backup").addEventListener("click", () => offerMail(""));

$("restore-mail").addEventListener("click", () => {
  const form = el("form", { className: "card mailbox", autocomplete: "off" },
    el("h3", { textContent: "Restore from an emailed backup" }),
    el("label", {}, "Paste the backup from the email ", el("textarea", { name: "text", rows: 6, required: true, spellcheck: false })),
    el("label", {}, "Passphrase ", el("input", { name: "pass", type: "password", required: true, autocomplete: "current-password" })),
    el("button", { type: "submit", className: "primary", textContent: "Restore" }), el("p", { className: "out" }));
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const out = form.querySelector(".out");
    try { await restore(await unseal(form.text.value, form.pass.value)); form.remove(); } catch (err) { out.className = "out bad"; out.textContent = err.message; }
  });
  $("mine").before(form);
});
async function restore(data) {
    if (data.lazswap_backup !== 1 || !Array.isArray(data.records)) throw new Error("not a LazSwap backup");
    for (const r of data.records) {
      if (!/^[0-9a-f]{18}$/.test(r.id) || !["seller", "taker"].includes(r.role)) throw new Error("a record in the file is not valid");
      await exclusive(r.id, async () => {
        const have = await store.get(`swap/${r.id}`);
        if (have && have.role !== r.role) throw new Error(`this browser already has the other side of swap ${r.id}`);
        // A record this browser has taken further than the backup's is never written over (deep
        // review, 2026-12-05): "updated" moves with every look, so a copy still waiting could be
        // newer than the one that has already locked or claimed, and restoring it would lose the
        // lock, the refund and the keys' state.
        const further = have && ["lock_b_tx", "refund_tx", "finisher", "claim_txs", "claim_sent", "lock_a_txid", "relist"].some((k) => have[k] && !r[k]);
        if (!have || (!further && (have.updated || 0) < (r.updated || 0))) await store.set(`swap/${r.id}`, r);
      });
    }
    status(`Restored ${data.records.length} swaps.`);
    drawMine();
}
$("import").addEventListener("change", async (e) => {
  try { await restore(JSON.parse(await e.target.files[0].text())); } catch (err) { status(`Could not restore: ${err.message}`, true); }
  e.target.value = "";
  drawMine();
});

// ---- the timer: every open swap moves one step

// Runs in hidden tabs too (browsers slow it down there, they do not stop it).
let busy = false;
async function tick() {
  if (busy) return;
  busy = true;
  try {
    const now = Date.now() / 1000;
    // A finished buyer's swap is still looked at for coins on the other chain until a week after
    // its refund time, or while one of their refunds is out (flow.twinStep).
    const watching = (r) => r.role === "taker"
      ? r.refund_time && (now < r.refund_time + 7 * 86400 || Object.values(r.twin_refunds || {}).some((w) => !w.done))
      : r.deposit_address && (now < (r.updated || 0) + 7 * 86400 || Object.values(r.deposit_twins || {}).some((w) => !w.done));
    for (const listed of await flow.records()) {
      if (FINAL.includes(listed.phase) && !watching(listed)) continue;
      await exclusive(listed.id, async () => {
        // Read again inside the lock: another tab may have moved it on.
        const r = await store.get(`swap/${listed.id}`);
        if (!r) return;
        if (FINAL.includes(r.phase)) { if (watching(r)) await flow.twinStep(r).catch(() => {}); return; }
        try { await flow.step(r); } catch (e) {
          // The step is not half-kept: the stored record gets the message and nothing else.
          const kept = await store.get(`swap/${listed.id}`);
          kept.note = `Waiting: ${e.message}`;
          await flow.save(kept);
        }
        // Once a swap has a signed refund, its safety file is saved without being asked for.
        const now = await store.get(`swap/${listed.id}`);
        if (now?.refund_tx && !now.safety_saved) {
          download(`lazswap-safety-${now.id}.json`, flow.safetyFile(now));
          now.safety_saved = true;
          await flow.save(now);
        }
      });
    }
    await drawMine();
  } finally { busy = false; }
}

// ---- not open yet: visitors can look, only the operator's test browser can act

// Whether the server is open comes from the server (/api/health). The operator's code is
// given once as swap.lazarus-xbt.xyz/#operator=<code> and kept in this browser.
let serverOpen = false;
const given = /^#operator=([0-9a-f]{32,128})$/.exec(location.hash);
if (given) { try { localStorage.setItem("lazswap/operator", given[1]); } catch {} history.replaceState(null, "", location.pathname); }
const operator = () => serverOpen || !!localStorage.getItem("lazswap/operator");
function gate() {
  if (operator()) return;
  document.querySelector(".tag").textContent = "Preview · not open yet";
  for (const b of document.querySelectorAll("#sell-form button, #board button")) { b.disabled = true; b.title = "LazSwap is still being tested and is not open yet."; }
}
new MutationObserver(gate).observe(document.getElementById("board"), { childList: true, subtree: true });

// ---- start

try {
  if (!navigator.locks || !crypto?.subtle) throw new Error("it needs a current browser (Web Locks and Web Crypto)");
  serverOpen = await api("GET", "/api/health").then((h) => !!h.open, () => false);
  // Which release this page is: its id is the SHA-256 of the release's file list, published
  // with it (scripts/release.sh); scripts/verify-live.mjs checks the site serves those files.
  fetch("/app/release.json", { cache: "no-store" }).then((r) => r.json()).then(({ commit, release }) => {
    if (!/^[0-9a-f]{12}$/.test(commit) || !/^[0-9a-f]{64}$/.test(release)) return;
    Object.assign($("release"), { textContent: `Release ${release.slice(0, 12)}`, title: `release ${release}, commit ${commit}`, href: `https://github.com/AwokenLazarus/LazSwap/releases?q=${release.slice(0, 12)}` });
  }).catch(() => {});
  const swap = await loadSwap("/app/lazswap.wasm");
  const verifySpend = verifier(swap);
  flow = new Flow({ swap, chains: { btc: new Chain(EXPLORERS.btc, { verifySpend }), xbt: new Chain(EXPLORERS.xbt, { verifySpend }) }, api, store });
  if (navigator.storage?.persist) navigator.storage.persist().catch(() => {});
  status(operator() ? `Ready. A seller's lock is collected after ${CONFIRMATIONS.xbt} confirmations on XBT or ${CONFIRMATIONS.btc} on SPM; a seller locks after the buyer's payment has as many.` : "LazSwap is still being tested and is not open yet. You can look around; listing and taking are switched off.");
  gate();
  // swap.lazarus-xbt.xyz/#check shows whether this browser reaches the explorers and agrees
  // with them on the time.
  if (location.hash === "#check") {
    const parts = [];
    for (const c of ["xbt", "btc"]) {
      try { const t = await flow.chains[c].tip(); parts.push(`${NAME[c]} block ${t.height}, fee ${await flow.feeRate(c)}`); } catch (e) { parts.push(`${NAME[c]} FAILED: ${e.message}`); }
    }
    try { parts.push(`clock ok (${await flow.now()})`); } catch (e) { parts.push(`clock: ${e.message}`); }
    status(`Check: ${parts.join(" · ")}`, parts.some((p) => /FAILED|clock:/.test(p)));
  }
  await loadBoard();
  await drawMine();
  setInterval(tick, 30_000);
  setInterval(() => { if (!$("tab-board").hidden && $("take").hidden) loadBoard(); }, 60_000);
  document.addEventListener("visibilitychange", tick);
  tick();
} catch (e) {
  status(`LazSwap could not start in this browser: ${e.message}`, true);
}
