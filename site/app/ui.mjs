// The LazSwap page. All text that comes from the server or the chains is written with
// textContent, never as HTML.
import { loadSwap } from "./lazswap.mjs";
import { Chain, EXPLORERS } from "./chain.mjs";
import { Flow, CONFIRMATIONS } from "./flow.mjs";

const $ = (id) => document.getElementById(id);
const el = (tag, props = {}, ...kids) => {
  const n = Object.assign(document.createElement(tag), props);
  for (const k of kids) n.append(k);
  return n;
};
const NAME = { xbt: "XBT", btc: "BTC" };
const EXPLORER = { xbt: "https://mempool.lazarus-xbt.xyz", btc: "https://mempool.space" };
// Beta limits, in sats of each coin: about 250 dollars.
const CAP = { xbt: 120_000_000, btc: 400_000 };
const FINAL = ["done", "refunded", "cancelled", "expired"];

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

async function api(method, path, body) {
  const res = await fetch(path, { method, headers: body ? { "content-type": "application/json" } : {}, body: body ? JSON.stringify(body) : undefined });
  const out = await res.json().catch(() => ({ error: `HTTP ${res.status}` }));
  if (!res.ok) throw Object.assign(new Error(out.error || `HTTP ${res.status}`), { status: res.status });
  return out;
}

let flow;

// ---- tabs

function show(tab) {
  for (const b of $("tabs").querySelectorAll("button")) b.classList.toggle("on", b.dataset.tab === tab);
  for (const t of ["board", "sell", "mine", "how"]) $(`tab-${t}`).hidden = t !== tab;
  if (tab === "board") loadBoard();
  if (tab === "mine") drawMine();
}
$("tabs").addEventListener("click", (e) => { if (e.target.dataset?.tab) show(e.target.dataset.tab); });

// ---- the board

async function loadBoard() {
  const box = $("board");
  let listings;
  try { ({ listings } = await api("GET", "/api/listings")); } catch (e) { box.replaceChildren(el("p", { className: "out bad", textContent: `Could not load the listings: ${e.message}` })); return; }
  if (!listings.length) { box.replaceChildren(el("p", { className: "lead", textContent: "No listings right now. Be the first: open the Sell tab." })); return; }
  const mine = new Set((await flow.records()).map((r) => r.id));
  const rows = listings.sort((a, b) => Number(b.funded) - Number(a.funded) || a.price - b.price).map((l) => {
    const t = l.terms;
    const state = l.status === "reserved" ? el("span", { className: "pill warn", textContent: "being taken" }) : l.funded ? el("span", { className: "pill good", textContent: "funded" }) : el("span", { className: "pill", textContent: "not funded yet" });
    const btn = el("button", { textContent: mine.has(l.id) ? "Yours" : "Take", disabled: mine.has(l.id) || l.status === "reserved" || !l.funded });
    btn.addEventListener("click", () => takeForm(l));
    return el("tr", {}, el("td", { textContent: `${coins(t.amount_b)} ${NAME[t.chain_b]}` }), el("td", { textContent: `${coins(t.amount_a)} ${NAME[t.chain_a]}` }),
      el("td", { textContent: t.chain_b === "xbt" ? `${(t.amount_a / t.amount_b).toFixed(8)} BTC per XBT` : `${(t.amount_b / t.amount_a).toFixed(8)} BTC per XBT` }), el("td", {}, state), el("td", {}, btn));
  });
  box.replaceChildren(el("table", {}, el("thead", {}, el("tr", {}, ...["Selling", "For", "Price", "", ""].map((h) => el("th", { textContent: h })))), el("tbody", {}, ...rows)));
}

function takeForm(l) {
  const t = l.terms;
  const form = el("form", { autocomplete: "off" },
    el("h3", { textContent: `Buy ${coins(t.amount_b)} ${NAME[t.chain_b]} for ${coins(t.amount_a)} ${NAME[t.chain_a]}` }),
    el("label", { textContent: `Send my ${NAME[t.chain_b]} to` }, el("input", { name: "receive", placeholder: "bc1…", required: true, spellcheck: false })),
    el("label", { textContent: `Refund address for my ${NAME[t.chain_a]}` }, el("input", { name: "refund", placeholder: "bc1…", required: true, spellcheck: false })),
    el("p", { className: "hint", textContent: `You will pay ${coins(t.amount_a)} ${NAME[t.chain_a]} plus your wallet's own network fee. The listing is held for you for 45 minutes. If the seller never answers, your payment returns after two days.` }),
    el("button", { type: "submit", className: "primary", textContent: "Hold this listing and show me where to pay" }),
    el("p", { className: "out" }));
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const out = form.querySelector(".out"), btn = form.querySelector("button");
    btn.disabled = true; out.className = "out"; out.textContent = "Working…";
    try {
      await flow.take(l, { receive: form.receive.value.trim(), refund: form.refund.value.trim() });
      $("take").hidden = true;
      show("mine");
    } catch (err) { out.className = "out bad"; out.textContent = err.message; btn.disabled = false; }
  });
  $("take").replaceChildren(form);
  $("take").hidden = false;
  form.scrollIntoView({ behavior: "smooth" });
}

// ---- selling

$("sell-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const f = e.target, out = $("sell-out"), btn = f.querySelector("button");
  btn.disabled = true; out.className = "out"; out.textContent = "Working…";
  try {
    const sell = f.sell.value, other = sell === "xbt" ? "btc" : "xbt";
    const amount = sats(f.amount.value), want = sats(f.want.value);
    if (amount > CAP[sell] || want > CAP[other]) throw new Error(`During the beta a listing is limited to ${coins(CAP.xbt)} XBT or ${coins(CAP.btc)} BTC.`);
    await flow.list({ sell, amount, want, receive: f.receive.value.trim(), refund: f.refund.value.trim() });
    f.reset(); out.textContent = "";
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

function payBox(label, address, amount, chain) {
  return el("div", { className: "pay" }, el("div", { className: "small", textContent: label }), el("div", {}, el("code", { textContent: address })),
    el("div", {}, "Amount: ", el("code", { textContent: coins(amount) }), ` ${NAME[chain]}`));
}

const txLink = (chain, txid, text) => el("a", { href: `${EXPLORER[chain]}/tx/${txid}`, target: "_blank", rel: "noopener noreferrer", textContent: text });

function card(r) {
  const t = r.terms;
  const title = r.role === "seller" ? `Selling ${coins(t.amount_b)} ${NAME[t.chain_b]} for ${coins(t.amount_a)} ${NAME[t.chain_a]}` : `Buying ${coins(t.amount_b)} ${NAME[t.chain_b]} for ${coins(t.amount_a)} ${NAME[t.chain_a]}`;
  const c = el("div", { className: "card" }, el("h3", { textContent: title }), el("span", { className: `pill ${FINAL.includes(r.phase) ? "" : "warn"}`, textContent: r.phase }), el("p", { className: "note", textContent: r.note || "" }));
  if (r.role === "seller" && r.phase === "listed" && !r.funded) c.append(payBox(`Fund the listing: send from your ${NAME[t.chain_b]} wallet to`, r.deposit_address, r.deposit_sats, t.chain_b));
  if (r.role === "taker" && r.phase === "pay") {
    c.append(payBox(`Pay from your ${NAME[t.chain_a]} wallet, exactly this amount, to`, r.lock_a_address, r.amount, t.chain_a));
    c.append(el("p", { className: "small", textContent: `Held for you until ${new Date(r.reserved_until * 1000).toLocaleTimeString()}. Pay before then, or not at all.` }));
  }
  if (r.twin) c.append(el("div", { className: "warnbox", textContent: `Warning: the coins you paid with also exist on the ${NAME[t.chain_a === "xbt" ? "btc" : "xbt"]} chain, where this payment can be repeated by anyone. Keep your backup: it is needed to recover them there.` }));
  const links = el("p", { className: "small" });
  if (r.lock_a_txid) links.append(txLink(t.chain_a, r.lock_a_txid, "buyer's payment"), " · ");
  if (r.lock_b_tx?.txid) links.append(txLink(t.chain_b, r.lock_b_tx.txid, "seller's lock"), " · ");
  if (r.claim_tx?.txid) links.append(txLink(t.chain_b, r.claim_tx.txid, "collected"), " · ");
  if (r.payout_txid) links.append(txLink(t.chain_a, r.payout_txid, "payout to seller"), " · ");
  links.append(`listing ${r.id}`);
  c.append(links);
  if (r.refund_time) c.append(el("p", { className: "small", textContent: `If it stops here, the refund becomes valid about ${new Date((r.refund_time + 3600) * 1000).toLocaleString()}.` }));
  const actions = el("p", {});
  if (r.refund_tx) {
    const b = el("button", { textContent: "Save safety file" });
    b.addEventListener("click", () => download(`lazswap-safety-${r.id}.json`, flow.safetyFile(r)));
    actions.append(b, " ");
  }
  if (r.role === "seller" && r.phase === "listed") {
    const b = el("button", { textContent: "Cancel and take my deposit back" });
    b.addEventListener("click", async () => { b.disabled = true; try { await flow.cancel(r); } catch (e) { status(e.message, true); } drawMine(); });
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

$("export").addEventListener("click", async () => download(`lazswap-backup-${new Date().toISOString().slice(0, 10)}.json`, { lazswap_backup: 1, records: await flow.records() }));
$("import").addEventListener("change", async (e) => {
  try {
    const data = JSON.parse(await e.target.files[0].text());
    if (data.lazswap_backup !== 1 || !Array.isArray(data.records)) throw new Error("not a LazSwap backup");
    for (const r of data.records) {
      if (!/^[0-9a-f]{18}$/.test(r.id) || !["seller", "taker"].includes(r.role)) throw new Error("a record in the file is not valid");
      const have = await store.get(`swap/${r.id}`);
      if (!have || (have.updated || 0) < (r.updated || 0)) await store.set(`swap/${r.id}`, r);
    }
    status(`Restored ${data.records.length} swaps.`);
  } catch (err) { status(`Could not restore: ${err.message}`, true); }
  e.target.value = "";
  drawMine();
});

// ---- the timer: every open swap moves one step

let busy = false;
async function tick() {
  if (busy || document.hidden) return;
  busy = true;
  try {
    for (const r of await flow.records()) {
      if (FINAL.includes(r.phase)) continue;
      try { await flow.step(r); } catch (e) { r.note = `Waiting: ${e.message}`; await flow.save(r); }
    }
    await drawMine();
  } finally { busy = false; }
}

// ---- start

try {
  const swap = await loadSwap("/app/lazswap.wasm");
  flow = new Flow({ swap, chains: { btc: new Chain(EXPLORERS.btc), xbt: new Chain(EXPLORERS.xbt) }, api, store });
  if (navigator.storage?.persist) navigator.storage.persist().catch(() => {});
  status(`Ready. Payments count after ${CONFIRMATIONS.xbt} confirmations on XBT and ${CONFIRMATIONS.btc} on BTC.`);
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
