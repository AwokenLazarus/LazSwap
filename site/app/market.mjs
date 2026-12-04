// The Market section (Mike, 2026-12-05): the exchange's XBT/BTC price with the swaps finished here
// marked on it, the XBT swapped per day, and a few totals; plus, above the board, the best price
// on the board next to the exchange's. Drawn here as SVG from /api/market and /api/listings; no
// third-party code. Everything shown is public: amounts and times only. Nothing here decides a swap.

const SVG = "http://www.w3.org/2000/svg";
const el = (tag, props = {}, ...kids) => {
  const n = Object.assign(document.createElement(tag), props);
  for (const k of kids) n.append(k);
  return n;
};
const svg = (tag, attrs = {}, ...kids) => {
  const n = document.createElementNS(SVG, tag);
  for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, String(v));
  for (const k of kids) n.append(k);
  return n;
};
const zh = () => document.documentElement.lang.startsWith("zh");
const locale = () => (zh() ? "zh-CN" : "en-US");
// The page's translator does not enter SVG (i18n.mjs), so the charts' own labels are chosen here.
const L = (en, cn) => (zh() ? cn : en);
const usdFmt = (v) => new Intl.NumberFormat("en-US", { style: "currency", currency: "USD", maximumFractionDigits: Math.abs(v) < 100 ? 2 : 0 }).format(v);
const xbtFmt = (sats) => {
  const v = sats / 1e8;
  return `${v >= 100 ? Math.round(v).toLocaleString("en-US") : v.toFixed(v >= 10 ? 1 : v >= 1 ? 2 : 3).replace(/0+$/, "").replace(/\.$/, "")} XBT`;
};
const priceFmt = (p) => p.toFixed(p >= 0.01 ? 5 : 6);
const when = (t, withTime = true) => new Intl.DateTimeFormat(locale(), withTime ? { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23", timeZone: "UTC" } : { month: "short", day: "numeric", timeZone: "UTC" }).format(new Date(t * 1000)) + (withTime ? " UTC" : "");

const RANGES = { "24h": 86_400, "7d": 7 * 86_400, "30d": 30 * 86_400 };
// A swap more than this far from the exchange's price at the time (the first small test swaps)
// is counted in the volume but not drawn on the price chart, and the chart says so.
const OFF_MARKET = 0.2;

let data = null;
let price = null; // /api/price
let range = "7d";
let fetched = 0;

// ---- above the board: the best price here, next to the exchange's

/** The board's best price each way, next to NonKYC's: only funded listings that can be taken. */
export function drawSnapshot(box, listings, p) {
  price = p;
  if (!box) return;
  if (!p?.mid) { box.replaceChildren(); box.hidden = true; return; }
  const open = listings.filter((l) => l.funded && l.status === "open");
  const per = (t) => (t.chain_b === "xbt" ? t.amount_a / t.amount_b : t.amount_b / t.amount_a);
  const buys = open.filter((l) => l.terms.chain_b === "xbt").map((l) => per(l.terms)); // you buy XBT
  const sells = open.filter((l) => l.terms.chain_b === "btc").map((l) => per(l.terms)); // you sell XBT
  const vs = (x) => {
    if (!p.btc_usd) return "";
    const d = (x - p.mid) * p.btc_usd;
    if (Math.abs(d) < 0.005) return "the same as NonKYC";
    return `${usdFmt(Math.abs(d))} per XBT ${d > 0 ? "above" : "below"} NonKYC`;
  };
  const tile = (label, value, note, good) => el("div", { className: "tile" },
    el("span", { className: "tile-l", textContent: label }),
    el("span", { className: "tile-v", textContent: value }),
    note ? el("span", { className: `tile-n${good === true ? " good" : good === false ? " meh" : ""}`, textContent: note }) : "");
  const best = (xs, hi) => (xs.length ? (hi ? Math.max(...xs) : Math.min(...xs)) : null);
  const b = best(buys, false), s = best(sells, true);
  box.hidden = false;
  box.replaceChildren(
    // XBT as the unit (Mike, 2026-12-05): 1 SPM = N XBT first, SPM per XBT under it.
    tile("NonKYC price", `1 SPM = ${(1 / p.mid).toFixed(1)} XBT`, `${priceFmt(p.mid)} SPM per XBT${p.xbt_usd ? ` · ≈ ${usdFmt(p.xbt_usd)} per XBT` : ""}`),
    tile("Best price here to buy XBT", b ? `${priceFmt(b)} SPM per XBT` : "no listing", b ? vs(b) : "", b ? b <= p.mid : undefined),
    tile("Best price here to sell XBT", s ? `${priceFmt(s)} SPM per XBT` : "no listing", s ? vs(s) : "", s ? s >= p.mid : undefined),
  );
}

// ---- the Market section

export async function loadMarket(box, api) {
  if (!box) return;
  // The board reloads often; the market data changes slowly (the server caches it five minutes).
  if (data && Date.now() / 1000 - fetched < 300) { if (!box.dataset.wired) draw(box); return; }
  try {
    data = clean(await api("GET", "/api/market"));
    fetched = Date.now() / 1000;
  } catch (e) {
    data = null;
    box.replaceChildren(el("p", { className: "out bad", textContent: "Could not load the market data." }));
    return;
  }
  draw(box);
  if (!box.dataset.wired) {
    box.dataset.wired = "1";
    let t = null;
    window.addEventListener("resize", () => { clearTimeout(t); t = setTimeout(() => draw(box), 150); });
    window.addEventListener("lazswap:lang", () => draw(box));
  }
}

// Only well-formed points and swaps are kept: a malformed response draws less, never throws (review 30).
function clean(m) {
  const num = (v) => typeof v === "number" && Number.isFinite(v);
  const pt = (p) => Array.isArray(p) && num(p[0]) && p[0] > 0 && num(p[1]) && p[1] > 0 && p[1] < 1;
  const list = (v) => (Array.isArray(v) ? v.filter(pt) : []);
  if (!m || typeof m !== "object" || !num(m.at)) throw new Error("bad market data");
  const prices = m.prices && typeof m.prices === "object" ? { hours: list(m.prices.hours), quarters: list(m.prices.quarters) } : null;
  const swaps = (Array.isArray(m.swaps) ? m.swaps : []).filter((s) => s && num(s.at) && num(s.xbt) && s.xbt > 0 && num(s.btc) && s.btc > 0).map((s) => ({ at: s.at, xbt: s.xbt, btc: s.btc, sold: s.sold === true }));
  return { at: m.at, prices, swaps };
}

function draw(box) {
  if (!data) return;
  try {
    drawAll(box);
  } catch {
    box.replaceChildren(el("p", { className: "out bad", textContent: "Could not load the market data." }));
  }
}

function drawAll(box) {
  const now = data.at;
  const span = RANGES[range];
  const swaps = data.swaps.filter((s) => s.at > now - span);
  const pick = el("div", { className: "range", role: "group", "aria-label": "Time range" },
    ...Object.keys(RANGES).map((r) => {
      const b = el("button", { type: "button", textContent: r, className: r === range ? "on" : "" });
      b.setAttribute("aria-pressed", String(r === range));
      b.addEventListener("click", () => { range = r; draw(box); });
      return b;
    }));
  box.replaceChildren(pick, tiles(now), priceChart(now, span, swaps), volumeChart(now, span), table(swaps));
}

// Totals: swaps finished, and the XBT swapped over the last day, week and month.
function tiles(now) {
  const vol = (secs) => data.swaps.filter((s) => s.at > now - secs).reduce((a, s) => a + s.xbt, 0);
  const usd = (sats) => (price?.xbt_usd ? `≈ ${usdFmt((sats / 1e8) * price.xbt_usd)}` : "");
  const tile = (label, value, note) => el("div", { className: "tile" }, el("span", { className: "tile-l", textContent: label }), el("span", { className: "tile-v", textContent: value }), note ? el("span", { className: "tile-n", textContent: note }) : "");
  return el("div", { className: "tiles" },
    tile("Swaps finished", data.swaps.length.toLocaleString("en-US"), "since LazSwap opened"),
    tile("Swapped, last 24 h", xbtFmt(vol(86_400)), usd(vol(86_400))),
    tile("Swapped, last 7 days", xbtFmt(vol(7 * 86_400)), usd(vol(7 * 86_400))),
    tile("Swapped, last 30 days", xbtFmt(vol(30 * 86_400)), usd(vol(30 * 86_400))));
}

// Clean ticks for an axis from lo to hi, about n of them.
function ticks(lo, hi, n) {
  const step0 = (hi - lo) / n;
  const mag = 10 ** Math.floor(Math.log10(step0));
  const step = [1, 2, 2.5, 5, 10].map((m) => m * mag).find((s) => s >= step0) || 10 * mag;
  const out = [];
  for (let v = Math.ceil(lo / step) * step; v <= hi + step * 1e-9; v += step) out.push(Number(v.toPrecision(12)));
  return out;
}

const frame = (width, height, pad) => ({ w: width, h: height, l: pad.l, r: width - pad.r, t: pad.t, b: height - pad.b });

// A tooltip that follows the pointer inside a chart's box.
function tooltip(wrap) {
  const tip = el("div", { className: "chart-tip", role: "status" });
  tip.hidden = true;
  wrap.append(tip);
  return {
    show(x, y, lines) {
      tip.replaceChildren(...lines.map((l, i) => el(i ? "span" : "b", { textContent: l })));
      tip.hidden = false;
      const w = wrap.clientWidth;
      const tw = tip.offsetWidth;
      tip.style.left = `${Math.max(0, Math.min(w - tw, x + 12 > w - tw ? x - tw - 12 : x + 12))}px`;
      tip.style.top = `${Math.max(0, y - tip.offsetHeight - 10)}px`;
    },
    hide() { tip.hidden = true; },
  };
}

function priceChart(now, span, swaps) {
  const wrap = el("figure", { className: "chart" });
  const head = el("figcaption", {},
    el("span", { className: "chart-h", textContent: "XBT price in SPM" }),
    el("span", { className: "legend" },
      el("span", { className: "lg-line", "aria-hidden": "true" }), el("span", { textContent: "NonKYC" }),
      el("span", { className: "lg-dot", "aria-hidden": "true" }), el("span", { textContent: "Swap on LazSwap" })));
  wrap.append(head);
  const pts = (span <= 86_400 ? data.prices?.quarters : data.prices?.hours)?.filter(([t]) => t > now - span) || [];
  if (pts.length < 2) {
    wrap.append(el("p", { className: "small", textContent: "No price history from NonKYC right now." }));
    return wrap;
  }
  // The exchange's price nearest a time.
  const near = (t) => pts.reduce((a, p) => (Math.abs(p[0] - t) < Math.abs(a[0] - t) ? p : a), pts[0])[1];
  const shown = swaps.filter((s) => Math.abs(s.btc / s.xbt / near(s.at) - 1) <= OFF_MARKET);
  const hidden = swaps.length - shown.length;
  const width = Math.max(300, Math.min(900, (document.querySelector("main")?.clientWidth || 700) - 4));
  const f = frame(width, 240, { l: 64, r: 12, t: 10, b: 26 });
  const ys = [...pts.map((p) => p[1]), ...shown.map((s) => s.btc / s.xbt)];
  let lo = Math.min(...ys), hi = Math.max(...ys);
  const padY = (hi - lo || hi * 0.01) * 0.08;
  lo -= padY; hi += padY;
  const t0 = now - span;
  const x = (t) => f.l + ((t - t0) / span) * (f.r - f.l);
  const y = (v) => f.b - ((v - lo) / (hi - lo)) * (f.b - f.t);
  const g = svg("svg", { viewBox: `0 0 ${f.w} ${f.h}`, width: f.w, height: f.h, role: "img", "aria-label": L("NonKYC's XBT price in SPM over time, with the swaps finished on LazSwap marked", "NonKYC 上 XBT 的 SPM 价格走势，并标出 LazSwap 上已完成的兑换") });
  for (const v of ticks(lo, hi, 4)) {
    g.append(svg("line", { x1: f.l, x2: f.r, y1: y(v), y2: y(v), class: "grid" }));
    g.append(svg("text", { x: f.l - 8, y: y(v) + 4, "text-anchor": "end", class: "axis" }, priceFmt(v)));
  }
  // Date labels at least ~64 px apart, whatever the width.
  const unit = span <= 86_400 ? 3600 : 86_400;
  const fit = Math.max(1, Math.floor((f.r - f.l) / 64));
  const xt = unit * [1, 2, 3, 6, 7, 10, 15].find((k) => span / (unit * k) <= fit) || unit * 15;
  for (let t = Math.ceil(t0 / xt) * xt; t <= now; t += xt) {
    g.append(svg("text", { x: x(t), y: f.b + 18, "text-anchor": "middle", class: "axis" }, span <= 86_400 ? `${String(new Date(t * 1000).getUTCHours()).padStart(2, "0")}:00` : when(t, false)));
  }
  g.append(svg("path", { d: pts.map((p, i) => `${i ? "L" : "M"}${x(p[0]).toFixed(1)},${y(p[1]).toFixed(1)}`).join(""), class: "price-line" }));
  const cross = svg("line", { y1: f.t, y2: f.b, class: "cross" });
  const knob = svg("circle", { r: 4, class: "knob" });
  cross.setAttribute("visibility", "hidden");
  knob.setAttribute("visibility", "hidden");
  g.append(cross, knob);
  const tip = tooltip(wrap);
  const usd = (v) => (price?.btc_usd ? ` · ≈ ${usdFmt(v * price.btc_usd)}` : "");
  // The crosshair over the whole plot: the exchange's price at the pointer.
  const hit = svg("rect", { x: f.l, y: f.t, width: f.r - f.l, height: f.b - f.t, class: "hit" });
  const at = (ev) => { const r = g.getBoundingClientRect(); return [((ev.clientX - r.left) / r.width) * f.w, ((ev.clientY - r.top) / r.height) * f.h]; };
  hit.addEventListener("pointermove", (ev) => {
    const [px] = at(ev);
    const t = t0 + ((px - f.l) / (f.r - f.l)) * span;
    const p = pts.reduce((a, q) => (Math.abs(q[0] - t) < Math.abs(a[0] - t) ? q : a), pts[0]);
    cross.setAttribute("x1", x(p[0])); cross.setAttribute("x2", x(p[0]));
    knob.setAttribute("cx", x(p[0])); knob.setAttribute("cy", y(p[1]));
    cross.setAttribute("visibility", "visible"); knob.setAttribute("visibility", "visible");
    tip.show((x(p[0]) / f.w) * wrap.clientWidth, (y(p[1]) / f.h) * g.getBoundingClientRect().height + head.offsetHeight, [when(p[0]), `NonKYC: ${priceFmt(p[1])} SPM per XBT${usd(p[1])}`]);
  });
  hit.addEventListener("pointerleave", () => { cross.setAttribute("visibility", "hidden"); knob.setAttribute("visibility", "hidden"); tip.hide(); });
  g.append(hit);
  // The swaps, each with its own hover (a hit circle larger than the dot).
  for (const s of shown) {
    const p = s.btc / s.xbt;
    const cx = x(s.at), cy = y(p);
    const dot = svg("circle", { cx, cy, r: 5, class: "swap-dot" });
    const target = svg("circle", { cx, cy, r: 12, class: "hit", tabindex: 0 });
    const lines = [when(s.at), `Taker ${s.sold ? "bought" : "sold"} ${xbtFmt(s.xbt)} for ${(s.btc / 1e8).toFixed(8).replace(/0+$/, "")} SPM`, `${priceFmt(p)} SPM per XBT · NonKYC then ${priceFmt(near(s.at))}`];
    const on = () => { dot.classList.add("on"); tip.show((cx / f.w) * wrap.clientWidth, (cy / f.h) * g.getBoundingClientRect().height + head.offsetHeight, lines); };
    const off = () => { dot.classList.remove("on"); tip.hide(); };
    target.addEventListener("pointerenter", on); target.addEventListener("pointerleave", off);
    target.addEventListener("focus", on); target.addEventListener("blur", off);
    g.append(dot, target);
  }
  wrap.append(el("div", { className: "plot" }, g));
  wrap.append(el("p", { className: "small chart-note" },
    el("span", { textContent: span <= 86_400 ? "Price: NonKYC, every 15 minutes. Times in UTC." : "Price: NonKYC, hourly. Times in UTC." }),
    hidden ? " " : "",
    hidden ? el("span", { textContent: `Early test swaps far from the market price (${hidden}) are counted in the volume but not drawn here.` }) : ""));
  return wrap;
}

// XBT swapped per hour (24 h) or per day (7 and 30 days).
function volumeChart(now, span) {
  const wrap = el("figure", { className: "chart" });
  const head = el("figcaption", {}, el("span", { className: "chart-h", textContent: span <= 86_400 ? "XBT swapped per hour" : "XBT swapped per day" }));
  wrap.append(head);
  const step = span <= 86_400 ? 3600 : 86_400;
  const end = Math.ceil(now / step) * step;
  const n = Math.round(span / step);
  const bins = Array.from({ length: n }, (_, i) => ({ t: end - (n - i) * step, xbt: 0, count: 0 }));
  for (const s of data.swaps) {
    const i = Math.floor((s.at - (end - n * step)) / step);
    if (i >= 0 && i < n) { bins[i].xbt += s.xbt; bins[i].count += 1; }
  }
  const width = Math.max(300, Math.min(900, (document.querySelector("main")?.clientWidth || 700) - 4));
  const f = frame(width, 150, { l: 64, r: 12, t: 10, b: 26 });
  const top = Math.max(...bins.map((b) => b.xbt), 1e8);
  const yt = ticks(0, top / 1e8, 3);
  const hi = Math.max(top / 1e8, yt[yt.length - 1]);
  const y = (v) => f.b - (v / hi) * (f.b - f.t);
  const slot = (f.r - f.l) / n;
  const bw = Math.min(24, Math.max(2, slot - 2));
  const g = svg("svg", { viewBox: `0 0 ${f.w} ${f.h}`, width: f.w, height: f.h, role: "img", "aria-label": span <= 86_400 ? L("XBT swapped per hour", "每小时 XBT 成交量") : L("XBT swapped per day", "每日 XBT 成交量") });
  for (const v of yt) {
    g.append(svg("line", { x1: f.l, x2: f.r, y1: y(v), y2: y(v), class: "grid" }));
    g.append(svg("text", { x: f.l - 8, y: y(v) + 4, "text-anchor": "end", class: "axis" }, String(v)));
  }
  const every = [1, 2, 3, 6, 7, 10, 15].find((k) => n / k <= Math.max(1, Math.floor((f.r - f.l) / 64))) || 15;
  bins.forEach((b, i) => {
    if (i % every === 0) g.append(svg("text", { x: f.l + slot * i + slot / 2, y: f.b + 18, "text-anchor": "middle", class: "axis" }, step === 3600 ? `${String(new Date(b.t * 1000).getUTCHours()).padStart(2, "0")}:00` : when(b.t, false)));
  });
  const tip = tooltip(wrap);
  bins.forEach((b, i) => {
    const cx = f.l + slot * i + slot / 2;
    if (b.xbt > 0) {
      const top = y(b.xbt / 1e8), x0 = cx - bw / 2, r = Math.min(4, bw / 2, f.b - top);
      // Rounded at the data end, square at the baseline.
      g.append(svg("path", { class: "vol-bar", d: `M${x0},${f.b}V${top + r}Q${x0},${top} ${x0 + r},${top}H${x0 + bw - r}Q${x0 + bw},${top} ${x0 + bw},${top + r}V${f.b}Z` }));
    }
    const target = svg("rect", { x: f.l + slot * i, y: f.t, width: slot, height: f.b - f.t, class: "hit" });
    const lines = [step === 3600 ? when(b.t) : when(b.t, false), `${xbtFmt(b.xbt)}${price?.xbt_usd && b.xbt ? ` · ≈ ${usdFmt((b.xbt / 1e8) * price.xbt_usd)}` : ""}`, `Swaps: ${b.count}`];
    target.addEventListener("pointerenter", () => tip.show((cx / f.w) * wrap.clientWidth, (y(b.xbt / 1e8) / f.h) * g.getBoundingClientRect().height + head.offsetHeight, lines));
    target.addEventListener("pointerleave", () => tip.hide());
    g.append(target);
  });
  g.append(svg("line", { x1: f.l, x2: f.r, y1: f.b, y2: f.b, class: "base" }));
  wrap.append(el("div", { className: "plot" }, g));
  return wrap;
}

// The same swaps as a table, for anyone who would rather read than hover.
function table(swaps) {
  const rows = swaps.slice().reverse().map((s) => el("tr", {},
    el("td", { textContent: when(s.at) }),
    el("td", { textContent: s.sold ? "Bought XBT" : "Sold XBT" }),
    el("td", { textContent: xbtFmt(s.xbt) }),
    el("td", { textContent: `${(s.btc / 1e8).toFixed(8)} SPM` }),
    el("td", { textContent: `${priceFmt(s.btc / s.xbt)} SPM per XBT` })));
  return el("details", { className: "swaps-table" },
    el("summary", { textContent: `Swaps in this range as a table (${swaps.length})` }),
    swaps.length
      ? el("table", {}, el("thead", {}, el("tr", {}, ...["When", "Taker", "Amount", "SPM", "Price"].map((h) => el("th", { textContent: h })))), el("tbody", {}, ...rows))
      : el("p", { className: "small", textContent: "No swaps in this range." }));
}
