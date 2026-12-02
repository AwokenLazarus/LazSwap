// The LazSwap page. All text that comes from the server or the chains is written with
// textContent, never as HTML.
import { loadSwap } from "./lazswap.mjs";
import { Chain, EXPLORERS } from "./chain.mjs";
import { Flow, CONFIRMATIONS, FINAL, verifier } from "./flow.mjs";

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
    el("label", { textContent: "If the seller never answers, return my payment after" },
      el("select", { name: "lock" }, el("option", { value: "48", textContent: "48 hours (gives the seller time to answer)", selected: true }), el("option", { value: "24", textContent: "24 hours (the seller must answer within a few hours)" }))),
    el("label", { textContent: "Email me when the seller has locked the coins (optional)" }, el("input", { name: "email", type: "email", placeholder: "you@example.org", autocomplete: "off", spellcheck: false })),
    el("p", { className: "hint", textContent: "Used for that one message and then deleted. Once the seller has locked, this page must be open within about 5 hours to collect. Without an email, keep this page open or look in every hour or two." }),
    el("p", { className: "hint", textContent: `You will pay ${coins(t.amount_a)} ${NAME[t.chain_a]} plus your wallet's own network fee. The listing is held for you for 45 minutes. If the seller declines, your payment comes back at once; if they never answer, it returns after the time you chose.` }),
    el("button", { type: "submit", className: "primary", textContent: "Hold this listing and show me where to pay" }),
    el("p", { className: "out" }));
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const out = form.querySelector(".out"), btn = form.querySelector("button");
    btn.disabled = true; out.className = "out"; out.textContent = "Working…";
    try {
      await exclusive(l.id, () => flow.take(l, { receive: form.receive.value.trim(), refund: form.refund.value.trim(), email: form.email.value.trim() || undefined, lockHours: Number(form.lock.value) }));
      await backup();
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
    await flow.list({ sell, amount, want, receive: f.receive.value.trim(), refund: f.refund.value.trim(), email: f.email.value.trim() || undefined });
    await backup();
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
    c.append(el("p", { className: "small", textContent: `Held for you until ${new Date(r.reserved_until * 1000).toLocaleTimeString()}, and longer once your payment is seen. Pay now, in one payment of exactly this amount, and do not replace or speed up the payment afterwards. Keep this page open until it says the seller has been told.` }));
  }
  if (r.twin) c.append(el("div", { className: "warnbox", textContent: `Warning: the coins you paid with also exist on the ${NAME[t.chain_a === "xbt" ? "btc" : "xbt"]} chain, where this payment can be repeated by anyone. Keep your backup: it is needed to recover them there.` }));
  const links = el("p", { className: "small" });
  if (r.lock_a_txid) links.append(txLink(t.chain_a, r.lock_a_txid, "buyer's payment"), " · ");
  if (r.lock_b_tx?.txid) links.append(txLink(t.chain_b, r.lock_b_tx.txid, "seller's lock"), " · ");
  if (r.claim_tx?.txid) links.append(txLink(t.chain_b, r.claim_tx.txid, "collected"), " · ");
  if (r.payout_txid) links.append(txLink(t.chain_a, r.payout_txid, "payout to seller"), " · ");
  if (r.cancel_txid) links.append(txLink(t.chain_a, r.cancel_txid, "payment returned"), " · ");
  links.append(`listing ${r.id}`);
  c.append(links);
  if (r.refund_time && !FINAL.includes(r.phase)) c.append(el("p", { className: "small", textContent: `If it stops here, your refund becomes valid about ${new Date((r.refund_time + 3600) * 1000).toLocaleString()}.` }));
  if (r.role === "taker" && r.phase === "taken") c.append(el("p", { className: "small", textContent: "When the seller locks their coins this page collects them for you. Keep it open, or come back within an hour or two of the seller's answer: the collection has to happen within about five hours of it." }));
  const actions = el("p", {});
  if (r.refund_tx) {
    const b = el("button", { textContent: "Save safety file" });
    b.addEventListener("click", () => download(`lazswap-safety-${r.id}.json`, flow.safetyFile(r)));
    actions.append(b, " ");
  }
  if (r.role === "seller" && r.phase === "taken") {
    // Turning a buyer down signs their payment straight back to them; the listing opens again.
    const b = el("button", { textContent: "Decline this buyer (their payment goes back to them now)" });
    b.addEventListener("click", async () => {
      if (!confirm("Decline this buyer? Their payment is signed back to them and you will not be able to swap with them.")) return;
      b.disabled = true;
      try { await exclusive(r.id, async () => flow.decline(await store.get(`swap/${r.id}`))); await backup(); } catch (e) { status(e.message, true); }
      drawMine();
    });
    actions.append(b, " ");
  }
  if (r.role === "seller" && !["taken", "locking", "locked"].includes(r.phase)) {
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
async function backup() {
  download(`lazswap-backup-${new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19)}.json`, { lazswap_backup: 1, records: await flow.records() });
  status("A backup file was just saved to your downloads. Keep it until the swap is finished: it is the only copy of your swap outside this browser.");
}
$("export").addEventListener("click", backup);
$("import").addEventListener("change", async (e) => {
  try {
    const data = JSON.parse(await e.target.files[0].text());
    if (data.lazswap_backup !== 1 || !Array.isArray(data.records)) throw new Error("not a LazSwap backup");
    for (const r of data.records) {
      if (!/^[0-9a-f]{18}$/.test(r.id) || !["seller", "taker"].includes(r.role)) throw new Error("a record in the file is not valid");
      await exclusive(r.id, async () => {
        const have = await store.get(`swap/${r.id}`);
        if (have && have.role !== r.role) throw new Error(`this browser already has the other side of swap ${r.id}`);
        if (!have || (have.updated || 0) < (r.updated || 0)) await store.set(`swap/${r.id}`, r);
      });
    }
    status(`Restored ${data.records.length} swaps.`);
  } catch (err) { status(`Could not restore: ${err.message}`, true); }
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
    for (const listed of await flow.records()) {
      if (FINAL.includes(listed.phase)) continue;
      await exclusive(listed.id, async () => {
        // Read again inside the lock: another tab may have moved it on.
        const r = await store.get(`swap/${listed.id}`);
        if (!r || FINAL.includes(r.phase)) return;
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
  status(operator() ? `Ready. Payments count after ${CONFIRMATIONS.xbt} confirmations on XBT and ${CONFIRMATIONS.btc} on BTC.` : "LazSwap is still being tested and is not open yet. You can look around; listing and taking are switched off.");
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
