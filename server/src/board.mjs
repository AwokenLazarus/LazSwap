// The listings as a plain HTML page, for visitors with JavaScript off (Mike, 2026-12-05: "ensure the
// page loads without javascript for security"). Read only: taking or posting a listing needs the
// page's code, because the keys are made and used in the visitor's browser. No script, no form, no
// inline style; every value is escaped. Served by the Worker at /api/board.html with a strict CSP.

const esc = (v) => String(v).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const coins = (sats) => (Number(sats) / 1e8).toFixed(8).replace(/0+$/, "").replace(/\.$/, "");
const usd = (v) => new Intl.NumberFormat("en-US", { style: "currency", currency: "USD", maximumFractionDigits: v < 100 ? 2 : 0 }).format(v);

const T = {
  en: {
    lang: "en", title: "LazSwap listings (no JavaScript)", h1: "Listings",
    intro: "This page works without JavaScript and refreshes every minute. It only shows the listings. To take or post one, open LazSwap with JavaScript on: your keys are made and used in your own browser, and are never sent to us or anyone else.",
    names: "Bitcoin XBT is the blake2b chain. SHA-256 SPM is the SHA-256 chain, which most wallets and exchanges call \"BTC\" or \"Bitcoin\". Both use addresses that start with bc1: check which coin you are sending before every payment.",
    price: (p) => `NonKYC price: 1 SPM = ${(1 / p.mid).toFixed(1)} XBT (${p.mid.toFixed(6)} SPM per XBT)${p.xbt_usd ? `, about ${usd(p.xbt_usd)} per XBT` : ""}.`,
    noPrice: "No market price right now.",
    head: ["You get", "You pay", "Price", "Listed by", ""],
    per: "SPM per XBT", bot: "Lazarus bot", trader: "Trader", funded: "funded", notFunded: "not funded yet", taken: "being taken",
    none: "No listings right now.",
    open: "Open LazSwap (needs JavaScript)", other: "中文", otherHref: "/api/board.html?lang=zh",
    verify: "Check the page's code: each release and its file hashes are published on GitHub.",
    names2: { xbt: "Bitcoin XBT", btc: "SHA-256 SPM" },
  },
  zh: {
    lang: "zh-CN", title: "LazSwap 挂单（无需 JavaScript）", h1: "挂单",
    intro: "本页面无需 JavaScript，每分钟自动刷新，只显示挂单。要接单或挂单，请在开启 JavaScript 的情况下打开 LazSwap：你的密钥在你自己的浏览器中生成和使用，绝不会发送给我们或任何人。",
    names: "比特币 XBT 是 blake2b 链。SHA-256 SPM 是 SHA-256 链，大多数钱包和交易所把它叫做“BTC”或“比特币”。两条链的地址都以 bc1 开头：每次付款前请确认你发送的是哪种币。",
    price: (p) => `NonKYC 价格：1 SPM = ${(1 / p.mid).toFixed(1)} XBT（每个 XBT ${p.mid.toFixed(6)} SPM）${p.xbt_usd ? `，每个 XBT 约 ${usd(p.xbt_usd)}` : ""}。`,
    noPrice: "暂时没有市场价格。",
    head: ["你得到", "你支付", "价格", "挂单方", ""],
    per: "SPM / XBT", bot: "Lazarus 机器人", trader: "个人卖家", funded: "已注资", notFunded: "尚未注资", taken: "交易中",
    none: "暂时没有挂单。",
    open: "打开 LazSwap（需要 JavaScript）", other: "English", otherHref: "/api/board.html",
    verify: "检查页面代码：每个版本及其文件哈希都发布在 GitHub 上。",
    names2: { xbt: "比特币 XBT", btc: "SHA-256 SPM" },
  },
};

/** The page, from what /api/listings and /api/price return. `zh`: Chinese. */
export function boardHtml({ listings, price, zh = false }) {
  const t = zh ? T.zh : T.en;
  const coin = (c) => `<span class="coin ${c === "xbt" ? "xbt" : "btc"}">${esc(t.names2[c === "xbt" ? "xbt" : "btc"])}</span>`;
  const okPrice = price && Number.isFinite(price.mid) && price.mid > 0 && price.mid < 1;
  const usdOf = (c, sats) => {
    if (!okPrice || !price.btc_usd) return "";
    const rate = c === "xbt" ? price.xbt_usd : price.btc_usd;
    return Number.isFinite(rate) ? `<span class="usd">≈ ${esc(usd((Number(sats) / 1e8) * rate))}</span>` : "";
  };
  const rows = (Array.isArray(listings) ? listings : []).map((l) => {
    const x = l.terms || {};
    const per = x.chain_b === "xbt" ? x.amount_a / x.amount_b : x.amount_b / x.amount_a;
    const state = l.status === "reserved" ? t.taken : l.funded ? t.funded : t.notFunded;
    return `<tr><td>${coin(x.chain_b)} ${esc(coins(x.amount_b))}${usdOf(x.chain_b, x.amount_b)}</td>`
      + `<td>${coin(x.chain_a)} ${esc(coins(x.amount_a))}${usdOf(x.chain_a, x.amount_a)}</td>`
      + `<td>${Number.isFinite(per) ? esc(per.toFixed(8)) : "?"} ${esc(t.per)}</td>`
      + `<td><span class="pill ${l.bot ? "bot" : "trader"}">${esc(l.bot ? t.bot : t.trader)}</span></td>`
      + `<td><span class="pill${l.funded && l.status !== "reserved" ? " good" : ""}">${esc(state)}</span></td></tr>`;
  });
  return `<!doctype html>
<html lang="${t.lang}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="refresh" content="60">
<meta name="robots" content="noindex">
<title>${esc(t.title)}</title>
<link rel="stylesheet" href="/app/style.css">
</head>
<body>
<main class="wrap">
  <p><a class="wordmark" href="/">Laz<em>Swap</em></a></p>
  <h1>${esc(t.h1)}</h1>
  <p class="lead">${esc(t.intro)}</p>
  <p class="names-note">${esc(t.names)}</p>
  <p>${okPrice ? esc(t.price(price)) : esc(t.noPrice)}</p>
  ${rows.length ? `<div id="board"><table><thead><tr>${t.head.map((h) => `<th>${esc(h)}</th>`).join("")}</tr></thead><tbody>${rows.join("")}</tbody></table></div>` : `<p class="lead">${esc(t.none)}</p>`}
  <p><a href="/">${esc(t.open)}</a> · <a href="${t.otherHref}">${esc(t.other)}</a></p>
  <p class="small"><a href="https://github.com/AwokenLazarus/LazSwap/releases" rel="noopener noreferrer">${esc(t.verify)}</a></p>
</main>
</body>
</html>
`;
}
