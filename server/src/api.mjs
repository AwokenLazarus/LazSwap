// The LazSwap server: a listings board, a mailbox between the two parties of a swap, and a
// watchtower (watch.mjs). It never holds a key or a coin. What it stores can at worst be
// withheld: every transaction it keeps pays an address fixed by the party that signed it.
import { depositCoins, replayable } from "../../web/chain.mjs";
//
// `env` is { store, swap, chains: {btc, xbt}, now(), mail(to, subject, text), network }.
//   swap   the wasm function (web/lazswap.mjs)
//   chains web/chain.mjs readers

const MAX_BODY = 64 * 1024;
const LISTING_TTL = 30 * 24 * 3600;
// A listing is "unfunded" until its deposit is confirmed on chain, and only then "open" and on
// the board. Posting a listing costs nothing, so unfunded ones are few and short-lived: no
// more than this many at once, each gone after UNFUNDED_TTL without a deposit.
export const MAX_UNFUNDED = 200;
export const UNFUNDED_TTL = 2 * 3600;
// A deposit holding at least half its amount in confirmed coins (a wallet that took its fee out,
// 2026-12-05) waits a day for the rest instead of two hours.
export const PART_FUNDED_TTL = 24 * 3600;
// How long a taker has, after reserving a listing, to pay and hand in its take.
export const RESERVE_SECS = 20 * 60;
// A seller may give its listing a shorter life than LISTING_TTL: a price good for so long and no
// longer (the Lazarus bot re-lists every half hour). No hold may start or be extended within
// RESERVE_SECS of the end, so an unpaid hold can never keep an old price alive. Only the last
// holder may still hand in a take after the end, within TAKE_GRACE: its payment was made in time
// and is waiting for a block (audit of the bot 2026-12-02, H1).
export const MIN_TTL = 30 * 60;
// The most live listings the operator's bot may back with one wallet (see createListing).
export const MAX_OPERATOR_LISTINGS = 8;
export const TAKE_GRACE = 45 * 60;
// After a hold that could have been extended and was not, the grace before the seller may cancel
// (and before the holder's address may hold another listing) is short (Mike, 2026-12-06): a
// buyer's page extends its hold once it has seen the payment, so such a hold left to run out is
// most likely one nobody paid for. A hold that was extended keeps the long grace (its payment may
// need an hour or more to confirm), and so does one that could not be extended because the
// listing's own end was too near: its buyer may well have paid. What the last holder may still do
// after the listing's END is unchanged: that is always TAKE_GRACE.
export const SHORT_GRACE = 15 * 60;
// A listing's grace after its hold: set with each hold; older listings keep the long one.
export const graceOf = (l) => (Number.isSafeInteger(l.grace) ? l.grace : TAKE_GRACE);
const HEX = /^[0-9a-f]*$/;
// Listings that are over: their deposit may back a new listing.
const ENDED = ["cancelled", "expired", "done"];
// The most of each coin one listing may carry while LazSwap is a beta (Mike, 2026-12-02; raised
// 2026-12-05 after the first mainnet swaps, from 0.01 and 3): 0.03 SPM (`btc`) and 10 XBT, about
// $1,300. A bug found in the beta then costs at most this much a swap.
export const BETA_CAP = { btc: 3_000_000, xbt: 1_000_000_000 };
// The most swaps in flight (taken or locked) the watchtower is asked to look after: it looks at
// ten of each kind a minute, so every swap is seen every few minutes, well inside its windows
// (audit 2026-12-02, H6). New holds and takes wait when it is full.
export const MAX_ACTIVE = 25;
// Every status the watchtower works on for a swap. A take leases one of the MAX_ACTIVE places in
// the same statement that marks the listing taken (re-check: a count read first let 26 of 26
// takes arriving together through).
const ACTIVE = { kind: "listing", statuses: ["taken", "locked", "abandoned"], max: MAX_ACTIVE };
const BUSY = "LazSwap is busy with other swaps right now; try again in a little while";
async function capacity(env) {
  // Counted, not read: these checks run on every hold and take (deep review, 2026-12-05).
  if ((await env.store.count("listing", ACTIVE.statuses)) >= MAX_ACTIVE) throw new HttpError(503, BUSY);
}
// Refunds people leave with the watchtower on their own (/api/refunds) are bounded too.
export const MAX_PENDING_REFUNDS = 100;
const PAIRS = [["btc", "xbt"], ["xbt", "btc"]];

export class HttpError extends Error {
  constructor(status, message) { super(message); this.status = status; }
}
const bad = (m) => new HttpError(400, m);

const hex = (v, bytes, what) => {
  if (typeof v !== "string" || !HEX.test(v) || v.length !== bytes * 2) throw bad(`${what}: ${bytes} bytes of hex expected`);
  return v;
};
const hexUpTo = (v, max, what) => {
  if (typeof v !== "string" || !HEX.test(v) || v.length % 2 || v.length < 2 || v.length > max * 2) throw bad(`${what}: hex expected`);
  return v;
};

async function sha256hex(text) {
  const d = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(d)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

function newId() {
  const b = crypto.getRandomValues(new Uint8Array(9));
  return [...b].map((x) => x.toString(16).padStart(2, "0")).join("");
}

// A party proves it is the one that made a listing or a take with the token whose hash it
// gave then. Compared in constant time.
async function authed(token, hash) {
  if (typeof token !== "string" || token.length < 32 || token.length > 128) return false;
  const got = await sha256hex(token);
  let diff = got.length ^ hash.length;
  for (let i = 0; i < got.length; i++) diff |= got.charCodeAt(i) ^ hash.charCodeAt(i % hash.length);
  return diff === 0;
}

// What anyone may see of a listing.
// The Lazarus bot's own listing: its deposit is one of the two pinned bot wallets.
const isBot = (env, l) => (env.operatorDeposits || []).includes(l.deposit_script);

/** When an unfunded listing ends if no more arrives: two hours from its making (or from its deposit
 *  leaving), a day when at least half is there in confirmed coins, and never after the listing's
 *  own end (with the take grace while held), whichever comes first (review 46, Kimi). */
export const unfundedEnds = (l) => Math.min(
  (l.unfunded_since ?? l.created) + ((l.deposit_seen ?? 0) * 2 >= l.deposit_sats ? PART_FUNDED_TTL : UNFUNDED_TTL),
  l.expires + (l.reserved_by ? TAKE_GRACE : 0));

function publicListing(l) {
  const { id, status, created, updated, expires, terms, listing, deposit_script, deposit_pubkey, deposit_proof, deposit_sats, funded, price } = l;
  return { id, status, created, updated, expires, terms, listing, deposit_script, deposit_pubkey, deposit_proof, proof_v: l.proof_v === 2 ? 2 : 1, deposit_sats, funded, price };
}

function checkTerms(env, terms) {
  if (!terms || typeof terms !== "object") throw bad("terms");
  const { chain_a, chain_b, amount_a, amount_b, fee_rate_a, fee_rate_b } = terms;
  if (!PAIRS.some(([a, b]) => a === chain_a && b === chain_b)) throw bad("terms: pair");
  for (const n of [amount_a, amount_b, fee_rate_a, fee_rate_b]) if (!Number.isSafeInteger(n) || n <= 0) throw bad("terms: numbers");
  // `env.cap` is BETA_CAP in the Worker (worker.mjs); tests not about the cap leave it out.
  for (const [chain, amount] of [[chain_a, amount_a], [chain_b, amount_b]]) {
    if (env.cap && amount > env.cap[chain]) throw bad(`terms: while LazSwap is in beta a listing carries at most ${env.cap[chain] / 1e8} ${chain === "btc" ? "SPM" : "XBT"}`);
  }
  const clean = { chain_a, chain_b, amount_a, amount_b, fee_rate_a, fee_rate_b, service_fee: null };
  try { env.swap({ op: "terms_check", terms: clean }); } catch (e) { throw bad(`terms: ${e.message}`); }
  return clean;
}

// While LazSwap is not open, only the operator may start anything new. Parties to swaps that
// already exist are never shut out.
async function gate(env, operator) {
  if (env.open) return;
  if (!env.operatorHash || !(await authed(operator, env.operatorHash))) throw new HttpError(403, "LazSwap is not open yet");
}

// The key limits count an address by: an IPv4 address as it is; an IPv6 address by its first 56
// bits, written out in full first (deep review, 2026-12-05: cut from the compressed text, "::"
// let host bits into the key, and one /64 had thousands of separate allowances).
export function ipKey(raw) {
  if (!raw.includes(":")) return raw;
  const [head, tail = ""] = raw.split("%")[0].split("::");
  const h = head ? head.split(":") : [], t = tail ? tail.split(":") : [];
  const groups = raw.includes("::") ? [...h, ...Array(Math.max(0, 8 - h.length - t.length)).fill("0"), ...t] : h;
  if (groups.length !== 8 || groups.some((g) => !/^[0-9a-f]{1,4}$/i.test(g))) return raw;
  const full = groups.map((g) => g.toLowerCase().padStart(4, "0"));
  return `${full[0]}:${full[1]}:${full[2]}:${full[3].slice(0, 2)}`;
}

// One completed swap, as the Market view shows it: amounts and a time, no ids of anyone's coins.
export async function recordTrade(env, l) {
  const t = l.terms;
  const xbt = t.chain_b === "xbt" ? t.amount_b : t.amount_a, btc = t.chain_b === "xbt" ? t.amount_a : t.amount_b;
  await env.store.claim("trade", l.id, "done", { updated: l.updated, xbt, btc, sold: t.chain_b === "xbt" });
}
// Once: the swaps completed before trade records were written.
export async function backfillTrades(env) {
  if (await env.store.get("meta", "trades-backfilled")) return;
  for (const l of await env.store.list("listing", ["done"], 2000)) if (l.outcome === "completed") await recordTrade(env, l);
  await env.store.put("meta", "trades-backfilled", "done", { updated: env.now() });
}

// Every mail to a visitor's address goes through here (deep review, 2026-12-05): a listing or a
// take names any address its maker likes, so each address gets a few mails a day whatever asks,
// and all of them together stay within what the sending account can carry. The address is counted
// without its "+tag" and in lower case; the bot's alerts to LazSwap's own address are separate.
export const MAIL_PER_ADDRESS = 8, MAIL_PER_DAY = 400;
async function mailTo(env, to, subject, text) {
  const [name, domain] = String(to).toLowerCase().split("@");
  await limit(env, `mail-to/${name.split("+")[0]}@${domain}`, MAIL_PER_ADDRESS, 86400);
  await limit(env, "mail-all", MAIL_PER_DAY, 86400);
  return env.mail(to, subject, text);
}

async function limit(env, key, max, windowSecs) {
  if ((await env.store.bump(key, windowSecs, env.now())) > max) throw new HttpError(429, "too many requests, try later");
}

// The operator's code marks the Lazarus bot, which re-lists its standing offers at fresh prices
// many times a day: it is not held to the per-address listing limit. Everything else applies.
async function isOperator(env, operator) {
  return !!env.operatorHash && !!operator && (await authed(operator, env.operatorHash));
}

// Takes one of the places a deposit has for live listings. A place names its listing as its status,
// so that taking it over from an ended listing is one compare-and-swap. A place whose listing does
// not exist (yet) is another request between its two writes, or one that failed: free after a minute.
const PLACE_GRACE = 60;
async function takePlace(env, key, id, mark) {
  if (await env.store.claim("deposit", key, id, mark)) return { ok: true };
  const held = await env.store.get("deposit", key);
  const other = held && (await env.store.get("listing", held.status));
  if (other && !ENDED.includes(other.status)) return { ok: false, other: other.id };
  if (held && !other && held.updated > mark.updated - PLACE_GRACE) return { ok: false };
  return { ok: !!held && (await env.store.put("deposit", key, id, mark, [held.status])) };
}

async function createListing(env, body, ip, operator = null) {
  const op = await isOperator(env, operator);
  if (!op) await limit(env, `list/${ip}`, 10, 3600);
  const terms = checkTerms(env, body.terms);
  const listing = { ks: hex(body.listing?.ks, 33, "listing.ks"), recv_a: hexUpTo(body.listing?.recv_a, 34, "listing.recv_a") };
  // The deposit address is the one whose key signed this listing: nobody can list another's coins.
  const deposit_pubkey = hex(body.deposit_pubkey, 33, "deposit_pubkey"), deposit_proof = hexUpTo(body.deposit_proof, 80, "deposit_proof");
  let deposit_script;
  // The proof's second form signs the terms as well (deep review, 2026-12-05): checked against
  // the terms posted, kept with the listing, and shown, so a buyer's page checks the same.
  const proof_v = body.proof_v === 2 ? 2 : 1;
  try { deposit_script = env.swap({ op: "listing_check", listing, deposit_pubkey, deposit_proof, terms: proof_v === 2 ? terms : undefined }).deposit_script; } catch (e) { throw bad(`listing: ${e.message}`); }
  // The bot's rights hold only for the two wallets pinned in the Worker's settings, and the proof
  // above needs the wallet's key: the operator's code alone, leaked, gives nothing (review 7, R7-1).
  const botWallet = op && (env.operatorDeposits || []).includes(deposit_script);
  if (op && !botWallet) await limit(env, `list/${ip}`, 10, 3600);
  const auth = hex(body.auth_hash, 32, "auth_hash");
  if (!Number.isSafeInteger(body.deposit_sats) || body.deposit_sats < terms.amount_b) throw bad("deposit_sats");
  const email = emailOf(body);
  const now = env.now();
  // The bot's pinned wallets are not held to this count: their listings open at once, and a crowd
  // of empty listings must not keep the bot's off the board (deep review, 2026-12-05).
  if (!botWallet && (await env.store.count("listing", ["unfunded"])) >= MAX_UNFUNDED) throw new HttpError(429, "too many listings are waiting for their deposit right now: try again later");
  const ttl = body.ttl == null ? LISTING_TTL : body.ttl;
  if (!Number.isSafeInteger(ttl) || ttl < MIN_TTL || ttl > LISTING_TTL) throw bad("ttl");
  // The bot names its listing itself and saves that before asking, so that a lost answer or a
  // crash never leaves a listing it cannot find again (review 7, R7-3).
  let id = newId();
  if (botWallet && body.id != null) {
    id = hex(body.id, 9, "id");
    if (await env.store.get("listing", id)) throw new HttpError(409, "this listing already exists");
  }
  // A listing's proof signs its swap key and addresses, not its terms: copied from the board, it
  // would pass above under anyone's terms and token (deep review, 2026-12-05). So: the bot's two
  // wallets list only with the operator's code, and a swap key lists once, ever (below).
  if (!botWallet && (env.operatorDeposits || []).includes(deposit_script)) throw new HttpError(403, "this wallet lists only through its own bot");
  const usedKey = await env.store.get("ks", listing.ks);
  if (usedKey && !(botWallet && body.id != null && usedKey.status === body.id)) {
    const first = await env.store.get("listing", usedKey.status);
    // Posted before with its answer lost: named as the pages and the bot expect, so they find it
    // again, whether it is still live or has ended since (review 54: a retry that came after the
    // listing ended got no id, and the page's resize could not finish).
    if (first) throw new HttpError(409, `this deposit already backs listing ${first.id}`);
    // A key with no listing: a creation that stopped between the two writes (a crash, a lost
    // write). It is taken over below once it is older than any request still running could be
    // (review 54c); until then another request may be about to write its listing.
    if (usedKey.updated > now - PLACE_GRACE) throw new HttpError(409, "this listing is being made by another request, try again");
  }
  // One live listing per deposit: otherwise one deposit could fund hundreds of listings and fill
  // the board (audit 2026-12-02, H2). The deposit's record names the listing it backs, as its
  // status, so that taking it over from an ended listing is one atomic compare-and-swap.
  //
  // The operator's bot is the exception (Mike, 2026-12-02): it keeps all its coins in one wallet
  // per coin, whose keys are backed up, and backs several listings of different sizes with that
  // one wallet. It may hold up to MAX_OPERATOR_LISTINGS live listings on one deposit; it lists
  // no more than the wallet covers, and each lock spends only the coins that swap needs.
  const mark = { updated: now, listing: id };
  let placeKey = deposit_script;
  if (botWallet) {
    let placed = false;
    for (let n = 0; n < MAX_OPERATOR_LISTINGS && !placed; n++) { placeKey = `${deposit_script}/${n}`; placed = (await takePlace(env, placeKey, id, mark)).ok; }
    if (!placed) throw new HttpError(409, `this wallet already backs ${MAX_OPERATOR_LISTINGS} listings`);
  } else {
    const place = await takePlace(env, deposit_script, id, mark);
    if (place.other) throw new HttpError(409, `this deposit already backs listing ${place.other}`);
    if (!place.ok) throw new HttpError(409, "this deposit is being listed by another request, try again");
  }
  const doc = { created: now, updated: now, expires: now + ttl, terms, listing, deposit_script, deposit_pubkey, deposit_proof, proof_v, deposit_sats: body.deposit_sats, funded: false,
    price: terms.amount_a / terms.amount_b, auth, swap: null };
  // The swap key is this listing's for good: one atomic claim, so two posts of one proof cannot both pass.
  const keyed = usedKey
    // Taking over a key left without its listing: only if it still names the same lost attempt.
    ? usedKey.status === id || (await env.store.put("ks", listing.ks, id, { updated: now }, [usedKey.status]))
    : await env.store.claim("ks", listing.ks, id, { updated: now });
  if (!keyed) throw new HttpError(409, "this listing's key was used before: make a new listing");
  // The count of unfunded listings and this one's creation are one statement (re-check, M1).
  // If this write does not happen (the cap, a fault, a crash), nothing is undone here: the key
  // and the deposit's place are left naming an id with no listing, and a retry of the same proof
  // takes both over once the grace has passed (above, and `takePlace`). Undoing them here took
  // separate reads and deletes, which could race a listing of the same id being made by another
  // request and remove what it had just written (reviews 54e and 54g).
  const made = await env.store.claim("listing", id, "unfunded", doc, botWallet ? null : { kind: "listing", statuses: ["unfunded"], max: MAX_UNFUNDED });
  if (!made) throw new HttpError(429, "too many listings are waiting for their deposit right now: try again later");
  if (email) await env.store.put("email", id, "kept", { updated: now, email });
  // A deposit already confirmed (the bot's wallet, a seller's coins already there) puts the listing
  // on the board now, not at the watchtower's next minute: a repriced listing's replacement shows
  // at once (note 11). The same test as the watchtower's; if the chain cannot be read, it waits.
  try {
    const spk = env.swap({ op: "script_address", script: deposit_script, network: env.network }).address;
    const coins = await env.chains[terms.chain_b].utxos(spk);
    if (depositCoins(coins, body.deposit_sats, terms.fee_rate_b).ok) {
      await env.store.put("listing", id, "open", { ...doc, funded: true, updated: env.now() }, ["unfunded"]);
    }
  } catch { /* the watchtower decides at its next run */ }
  return { id };
}

async function getListing(env, id) {
  if (typeof id !== "string" || !/^[0-9a-f]{18}$/.test(id)) throw new HttpError(404, "no such listing");
  const l = await env.store.get("listing", id);
  if (!l) throw new HttpError(404, "no such listing");
  return l;
}

// Writes a listing. `from` names the statuses it may be in at this moment: when another
// request changed it in between, nothing is written and the caller's request fails.
async function save(env, l, status, from = null, cap = null) {
  l.status = status;
  l.updated = env.now();
  // A conditional write also needs the listing to be the very copy that was read (its `rev`): two
  // holds at once, or a take that spent seconds reading the chain, must not both succeed on one
  // status and the later write bury the earlier (deep review, 2026-12-05).
  const rev = from ? l.rev || 0 : null;
  if (from) l.rev = rev + 1;
  const ok = await env.store.put("listing", l.id, status, l, from ? from.split(",") : null, cap, rev);
  if (ok === false) {
    // Refused either because the listing changed or because the cap was full: say which.
    if (cap && (await env.store.list(cap.kind, cap.statuses, cap.max)).length >= cap.max) throw new HttpError(503, BUSY);
    throw new HttpError(409, "the listing changed meanwhile, try again");
  }
}

async function cancel(env, id, token) {
  const l = await getListing(env, id);
  if (!(await authed(token, l.auth))) throw new HttpError(403, "not your listing");
  // A hold that has run out does not stop a seller from cancelling.
  const lapsed = l.status === "reserved" && l.reserved_until <= env.now();
  if (l.status !== "open" && l.status !== "unfunded" && !lapsed) throw new HttpError(409, `the listing is ${l.status}`);
  // Nor is a listing cancelled while its last holder may still take it: a buyer who paid and
  // whose hold ran out before the payment confirmed must not find the listing gone (first live
  // swap, 2026-12-04: the bot tried to reprice a held listing).
  if ((l.reserved_until && env.now() < l.reserved_until + graceOf(l)) || env.now() < (l.keep_until || 0)) throw new HttpError(409, "a buyer holds this listing, or held it moments ago");
  // Written only if the listing is still in the state it was read in: a hold that arrives
  // between the read and the write keeps the listing, and the seller is told to try again.
  await save(env, l, "cancelled", l.status);
  await env.store.delete("email", id);
  return {};
}

// A taker says it is about to pay. The listing is held for it for a while, so that two takers
// do not both pay for one listing (the second would wait two days for a refund).
const MAX_HOLDS_PER_TAKER = 3;      // the first hold and two extensions: an hour in all
const HOLD_COOLDOWN = 2 * 3600;     // after an unpaid hold, before the same taker may hold again
// There is no daily limit per listing: that let a dozen unpaid holds shut a listing for the rest
// of the day (audit 2026-12-02, H1). Holds are short instead, so that keeping a listing held
// takes a fresh hold, from a fresh address, every twenty minutes.

async function reserve(env, id, body, ip) {
  await limit(env, `reserve/${ip}`, 6, 3600);
  await capacity(env);
  const l = await getListing(env, id);
  const now = env.now();
  const who = hex(body.auth_hash, 32, "auth_hash");
  // The holder may extend its own hold (its payment is waiting for a block), a few times.
  const mine = l.status === "reserved" && l.reserved_by === who;
  const free = l.status === "open" || (l.status === "reserved" && l.reserved_until <= now) || mine;
  if (!free) throw new HttpError(409, `the listing is ${l.status}`);
  if (l.expires - now < RESERVE_SECS) throw new HttpError(409, "this listing's price ends soon: wait for the seller's next listing");
  // One address (one /56) holds one listing at a time (deep review, 2026-12-05): a hold costs
  // nothing and a fresh token passed every per-taker rule, so one address could keep several
  // listings "being taken" for hours, and their sellers could not reprice them. A buyer takes one
  // listing at a time; the same listing may be held again (its extensions).
  const h = (l.holds ||= { day: 0, n: 0, takers: {} });
  if (now - h.day > 86400) Object.assign(h, { day: now, n: 0, takers: {} });
  const t = (h.takers[who] ||= { n: 0, last: 0 });
  if (!mine && t.n > 0 && now - t.last < HOLD_COOLDOWN) throw new HttpError(429, "you held this listing recently without paying; try later");
  if (t.n >= MAX_HOLDS_PER_TAKER) throw new HttpError(429, "you have held this listing as long as one buyer may");
  t.n++; t.last = now; h.n++;
  if (Object.keys(h.takers).length > 40) delete h.takers[Object.keys(h.takers)[0]];
  // An earlier holder's grace outlives a hold by someone else (review 62, Kimi: a new hold made
  // inside an earlier holder's long grace replaced it with its own short one, and the earlier
  // buyer, who may take again once this hold runs out, could find the listing cancelled). The
  // seller may not cancel before `keep_until`, which only ever moves later.
  if (l.reserved_by && l.reserved_by !== who && l.reserved_until) l.keep_until = Math.max(l.keep_until || 0, l.reserved_until + graceOf(l));
  l.reserved_by = who;
  l.reserved_until = now + RESERVE_SECS;
  // The address's one place is taken before the listing is written, in one conditional write
  // (review 57): two holds of different listings sent at once both passed a read made beforehand.
  // The place is kept for as long as the hold keeps the seller from cancelling: the hold itself
  // and the grace after it (review 57c: with the place freed at the hold's end, one address still
  // had a second listing its seller could not reprice). A take frees it at once (see `take`), so
  // only a hold left unpaid makes its address wait.
  const extendable = l.expires - (now + RESERVE_SECS) >= RESERVE_SECS;
  l.grace = t.n < 2 && extendable ? SHORT_GRACE : TAKE_GRACE;
  const until = now + RESERVE_SECS + l.grace;
  const other = await env.store.get("holder", ip);
  const busy = () => new HttpError(429, "you are holding another listing, or held one without paying in the last hour: pay for that one, or try later");
  if (other && other.status !== id && other.until > now) throw busy();
  const rev = other ? other.rev || 0 : 0;
  const mine2 = other
    ? await env.store.put("holder", ip, id, { updated: now, until, rev: rev + 1 }, [other.status], null, rev)
    : await env.store.claim("holder", ip, id, { updated: now, until, rev: 1 });
  if (!mine2) throw busy();
  try {
    await save(env, l, "reserved", "open,reserved");
  } catch (e) {
    // The listing was not held this time: the address's place goes back to what it was, if it is
    // still this request's. An earlier hold of this same listing by this address keeps its own
    // end (review 57e: cleared, the address could hold a second listing inside the first's grace).
    const was = other && other.status === id ? other.until : 0;
    await env.store.put("holder", ip, id, { updated: now, until: was, rev: rev + 2 }, [id], null, rev + 1).catch(() => {});
    throw e;
  }
  return { reserved_until: l.reserved_until };
}

// A taker has paid its lock and hands in its message for the seller. The server checks all
// that can be checked from public data, with the same code the seller's page will run: the
// payment is on chain, pays the lock this taker and this seller share, in the agreed amount,
// with a refund time in the agreed range, and the taker's encrypted signature is real. A take
// that fails any of it never touches the listing.
async function take(env, id, body, ip) {
  await limit(env, `take/${ip}`, 20, 3600);
  await capacity(env);
  const email = emailOf(body);
  const l = await getListing(env, id);
  const taker = hex(body.auth_hash, 32, "auth_hash");
  const now = env.now();
  // Whoever holds the listing may take; so may anyone once a hold has run out.
  const mine = l.status === "reserved" && l.reserved_by === taker;
  const lapsed = l.status === "reserved" && l.reserved_until <= now;
  if (!(l.status === "open" || mine || lapsed)) throw new HttpError(409, `the listing is ${l.status}`);
  // Past the listing's end only its last holder may take, and only for a while (see TAKE_GRACE).
  if (now >= l.expires && !(l.reserved_by === taker && now < l.expires + TAKE_GRACE)) throw new HttpError(409, "the listing has expired");
  const t = body.take;
  if (!t || typeof t !== "object") throw bad("take");
  const refund = hexUpTo(body.refund_a_tx, 1000, "refund_a_tx");
  let checked;
  try { checked = env.swap({ op: "take_check", terms: l.terms, listing: l.listing, take: t, now }); } catch (e) { throw bad(`take: ${e.message}`); }
  // A payment its seller signed back stays declined for good: its buyer holds the cancel, and
  // a seller page that has forgotten the decline (another device, an older backup) must never
  // be offered it again, or the buyer could take both coins.
  if (await env.store.get("declined", `${id}-${checked.lock_a_txid}`)) throw new HttpError(409, "this payment was declined by the seller");
  let seen;
  try { seen = await env.chains[l.terms.chain_a].tx(checked.lock_a_txid); } catch { throw new HttpError(503, "the chain cannot be read right now, try again"); }
  // In a block, not just in a mempool: an unconfirmed payment can be replaced after the take.
  if (!seen || seen.confirmations < 1) throw new HttpError(425, "the payment is not confirmed yet");
  // A Bitcoin payment copied onto XBT: the seller's collection would be valid on XBT too and
  // could take the buyer's copy there as well. Not passed to a seller (replay, 2026-12-04).
  // The payment itself, or any coin it spends, on XBT: either can be copied there (review 18b).
  // An unreadable XBT chain refuses the take for now: never "not a copy" by default.
  if (l.terms.chain_a === "btc") {
    // Copyable only if it is there already, or every coin it spends is still unspent there: a
    // coin already moved on XBT in a buried block cannot be spent there again (2026-12-06).
    let copy;
    try { copy = await replayable(env.chains.xbt, checked.lock_a_txid, seen.hex); } catch { throw new HttpError(503, "the XBT chain cannot be read right now, try again"); }
    if (copy) throw bad("this payment can be copied to the XBT chain (it spends coins from before the split that are still unspent there): it is refunded, not taken");
  }
  // The refund the watchtower will hold: it must be a spend of that same payment.
  const vout = env.swap({ op: "find_output", tx: seen.hex, script: checked.lock_a_script }).vout;
  // A payment that is already spent (cancelled, refunded, paid out) is never offered to a seller.
  let out;
  try { out = await env.chains[l.terms.chain_a].spends(checked.lock_a_txid, vout); } catch { throw new HttpError(503, "the chain cannot be read right now, try again"); }
  if (out.unspent === false) throw new HttpError(409, "this payment has already been spent");
  if (!env.swap({ op: "spends", tx: refund, txid: checked.lock_a_txid, vout }).spends) throw bad("refund_a_tx does not spend the payment");
  l.swap = { taken: now, taker_auth: taker, take: t, lock_a_txid: checked.lock_a_txid, lock_a_script: checked.lock_a_script, lock_a_vout: vout,
    lock_a: { chain: l.terms.chain_a, txid: checked.lock_a_txid, vout, hex: seen.hex, script: checked.lock_a_witness_script, kt: checked.kt, ks: checked.ks, owner: checked.kt },
    refund_a_tx: refund, refund_a_time: checked.refund_a_time, locked: null, finisher: null, refund_b_tx: null, log: [] };
  await save(env, l, "taken", "open,reserved", ACTIVE);
  // The hold became a take: its address is free to hold another listing (best effort).
  const held = await env.store.get("holder", ip).catch(() => null);
  if (held?.status === id) await env.store.put("holder", ip, id, { ...held, updated: now, until: 0, rev: (held.rev || 0) + 1 }, [id], null, held.rev || 0).catch(() => {});
  // The taker's refund goes on the watchtower's list at once, whatever happens to the listing.
  await keepRefund(env, l);
  l.swap.refund_kept = true;
  // The taker's address, if it left one, is kept only until the seller has locked. It is
  // accepted here and nowhere earlier: by now the taker has paid on chain.
  if (email) await env.store.put("email", takerMail(id), "kept", { updated: now, email });
  await notifySeller(env, l);
  return {};
}

// An address to send one alert to, or null. Never shown to anyone.
function emailOf(body) {
  if (body.email == null) return null;
  if (typeof body.email !== "string" || body.email.length > 254 || !/^[^\s@<>"',;]+@[^\s@<>"',;]+\.[^\s@<>"',;]+$/.test(body.email)) throw bad("email");
  return body.email;
}

export const takerMail = (id) => `${id}/taker`;

// What the swap pages wait for, and a typical block time, for the emails' wording.
const CONFIRMATIONS = { btc: 2, xbt: 6 };
const BLOCK_MIN = { btc: 10, xbt: 13 };
// A transaction on the block explorer people use for that chain.
const EXPLORER = { btc: "https://mempool.space", xbt: "https://mempool.lazarus-xbt.xyz" };
const txUrl = (chain, txid) => (/^[0-9a-f]{64}$/.test(txid || "") ? `${EXPLORER[chain]}/tx/${txid}` : "(not known yet)");

// The swap backup, encrypted in the user's browser with a passphrase that never leaves it, sent
// to the user's own address (Mike, first live swap). The server only relays the ciphertext: it
// cannot read it, and keeps nothing.
const MAX_BACKUP = 48 * 1024;
async function mailBackup(env, body, ip) {
  await limit(env, `backup/${ip}`, 6, 3600);
  const email = emailOf(body);
  if (!email) throw bad("email");
  const blob = body?.backup;
  if (typeof blob !== "string" || blob.length > MAX_BACKUP || !/^LAZSWAP-BACKUP-1:[A-Za-z0-9+/=]+:[A-Za-z0-9+/=]+:[A-Za-z0-9+/=]+$/.test(blob)) throw bad("backup");
  await limit(env, `backup-to/${email.toLowerCase()}`, 6, 86400);
  const lines = blob.match(/.{1,76}/g).join("\n");
  const text = `Your LazSwap backup, encrypted in your browser with the passphrase you chose. LazSwap cannot read it and does not keep a copy.\n\nTo restore: open https://swap.lazarus-xbt.xyz/ , go to My swaps, choose "Restore from emailed backup", paste everything between the two lines below, and enter your passphrase.\n\n-----BEGIN LAZSWAP BACKUP-----\n${lines}\n-----END LAZSWAP BACKUP-----\n\nKeep this email until your swaps are finished. LazSwap never asks for keys, seed words or payments by email.`;
  await mailTo(env, email, "Your encrypted LazSwap backup", text);
  return {};
}

// One mail per listing, ever: the address was typed by whoever made the listing, and is not
// to be mailed again and again by someone taking and re-taking it.
async function notifySeller(env, l) {
  const e = await env.store.get("email", l.id);
  if (!e || e.sent) return;
  await env.store.put("email", l.id, "kept", { ...e, sent: env.now(), updated: env.now() });
  // The seller must lock while SELLER_MIN_LEFT (20 h) is left on the buyer's lock.
  const hours = Math.max(0, Math.floor((l.swap.refund_a_time - 20 * 3600 - env.now()) / 3600));
  const refundIn = Math.max(0, Math.round((l.swap.refund_a_time - env.now()) / 3600));
  const text = `Someone has taken your LazSwap listing and paid for it.\n\nOpen LazSwap in the browser you made the listing with, within the next ${hours} hours, to complete it:\nhttps://swap.lazarus-xbt.xyz/\n\nThe buyer's payment: ${txUrl(l.terms.chain_a, l.swap.lock_a_txid)}\n\nListing ${l.id}. If you do nothing, the buyer is refunded after ${refundIn} hours and your deposit stays yours.\n\nLazSwap never asks for keys, seed words or payments by email.`;
  try { await mailTo(env, e.email, "Your LazSwap listing was taken", text); } catch (err) { console.log("mail failed", String(err?.message).slice(0, 80)); }
}

// The deposit arrived and confirmed but is short, and the seller is not on the page to finish it:
// one mail, ever, for this listing (2026-12-05). Kept apart from the "taken" mail's mark.
export async function notifyShort(env, l) {
  const e = await env.store.get("email", l.id);
  if (!e || e.short_sent) return;
  await env.store.put("email", l.id, "kept", { ...e, short_sent: env.now(), updated: env.now() });
  const ends = new Date(unfundedEnds(l) * 1000).toISOString().slice(0, 16).replace("T", " ");
  const text = `Your LazSwap deposit has arrived and confirmed, but it is a little short of what the listing needs. This usually means your wallet took its network fee out of the amount you sent.\n\nOpen LazSwap in the browser you made the listing with, and go to "My swaps":\nhttps://swap.lazarus-xbt.xyz/\n\nIf the deposit is only slightly short, the page makes the listing again at the size the deposit covers, at the same price, by itself. Otherwise it shows exactly how much more to send to the same address.\n\nIf nothing more happens, the listing ends at ${ends} UTC. Your coins stay at the deposit address, and only you can take them back.\n\nListing ${l.id}.`;
  try { await mailTo(env, e.email, "Your LazSwap listing needs one more step", text); } catch (err) { console.log("mail failed", String(err?.message).slice(0, 80)); }
}

// The buyer's turn: the seller has locked, and the buyer's page has a few hours to collect.
async function notifyTaker(env, l) {
  const e = await env.store.get("email", takerMail(l.id));
  if (!e) return;
  await env.store.delete("email", takerMail(l.id));
  const c = l.terms.chain_b, need = CONFIRMATIONS[c];
  const text = `The seller has sent their lock for your LazSwap swap. It is confirming now: your page collects your coins by itself once it has ${need} confirmations (about ${need * BLOCK_MIN[c]} minutes). There is no button to press.\n\nOpen LazSwap in the browser you took the listing with, and keep it open, within the next 5 hours:\nhttps://swap.lazarus-xbt.xyz/\n\nThe seller's lock: ${txUrl(c, l.swap.lock_b_txid)}\n\nListing ${l.id}. If your page does not collect in time, the seller's coins return to the seller and your payment returns to you after its waiting time.\n\nLazSwap never asks for keys, seed words or payments by email.`;
  try { await mailTo(env, e.email, "The seller has locked: your LazSwap swap", text); } catch (err) { console.log("mail failed", String(err?.message).slice(0, 80)); }
}

// Either party reads the swap's messages with its token.
async function swapView(env, id, token) {
  const l = await getListing(env, id);
  // A taker the seller declined finds its signed way back here, whatever became of the listing.
  for (const d of l.declines || []) {
    if (await authed(token, d.taker_auth)) return { you: "taker", status: "declined", terms: l.terms, cancel_sig: d.cancel_sig, cancel_txid: d.cancel_txid, lock_a_txid: d.lock_a_txid };
  }
  if (!l.swap) throw new HttpError(404, "not taken");
  const who = (await authed(token, l.auth)) ? "seller" : (await authed(token, l.swap.taker_auth)) ? "taker" : null;
  if (!who) throw new HttpError(403, "not your swap");
  const { take: t, lock_a_txid, locked, lock_b_txid, claim_a_txid, claim_b_txid, refund_a_time, refund_b_time } = l.swap;
  return { you: who, status: l.status, terms: l.terms, take: t, lock_a_txid, locked, lock_b_txid, claim_a_txid, claim_b_txid, refund_a_time, refund_b_time };
}

// The seller's visit: its lock is published, and it leaves the server what finishes the swap.
// Checked from public data before it is kept: the lock, the signature for the taker, the
// refund, and that the finisher will produce the seller's payout.
async function locked(env, id, body, token) {
  const l = await getListing(env, id);
  if (!(await authed(token, l.auth))) throw new HttpError(403, "not your listing");
  if (l.status !== "taken") throw new HttpError(409, `the listing is ${l.status}`);
  const lk = body.locked, f = body.finisher;
  if (!lk || typeof lk !== "object" || !f || typeof f !== "object") throw bad("locked, finisher");
  const refund = hexUpTo(body.refund_b_tx, 1000, "refund_b_tx");
  let checked;
  try { checked = env.swap({ op: "locked_check", terms: l.terms, listing: l.listing, take: l.swap.take, locked: lk, finisher: f, refund_b_tx: refund }); } catch (e) { throw bad(`locked: ${e.message}`); }
  const lockB = env.swap({ op: "tx_of", tx: lk.lock_b_tx });
  Object.assign(l.swap, { locked: lk, finisher: f, refund_b_tx: refund, refund_b_txid: checked.refund_b_txid, refund_b_time: checked.refund_b_time, lock_b_txid: checked.lock_b_txid,
    lock_b_script: checked.lock_b_script, lock_b_vout: env.swap({ op: "find_output", tx: lockB.hex, script: checked.lock_b_script }).vout, lock_b_tx: lockB.hex, locked_at: env.now() });
  await save(env, l, "locked", "taken");
  await env.store.delete("email", id);
  await notifyTaker(env, l);
  return {};
}

// A taker whose take the server never accepted (someone else got there first, or the listing
// went away) may still leave its refund with the watchtower. Checked in full: the lock is on
// chain, and the transaction is a real refund of it, signed by its owner.
async function leaveRefund(env, body, ip) {
  await limit(env, `refund/${ip}`, 10, 3600);
  const chain = body.chain;
  if (!["btc", "xbt"].includes(chain)) throw bad("chain");
  const lock = { chain, txid: hex(body.lock_txid, 32, "lock_txid"), script: hexUpTo(body.script, 120, "script"), kt: hex(body.kt, 33, "kt"), ks: hex(body.ks, 33, "ks") };
  lock.owner = lock.kt;
  const tx = hexUpTo(body.refund_tx, 1000, "refund_tx");
  let seen;
  try { seen = await env.chains[chain].tx(lock.txid); } catch { throw new HttpError(503, "the chain cannot be read right now, try again"); }
  if (!seen || seen.confirmations < 1) throw new HttpError(425, "the payment is not confirmed yet");
  lock.hex = seen.hex;
  let info;
  try {
    if (env.swap({ op: "spend_kind", chain, lock_tx: seen.hex, script: lock.script, kt: lock.kt, ks: lock.ks, owner: lock.owner, seen: tx }).kind !== "refund") throw new Error("not a refund");
    info = env.swap({ op: "tx_info", tx });
  } catch (e) { throw bad(`refund: ${e.message}`); }
  // A refund's time is a clock time no further off than any swap's could be (deep review,
  // 2026-12-05): one dated years ahead would hold one of the places for good.
  if (!(info.lock_time > 500_000_000 && info.lock_time <= env.now() + 52 * 3600)) throw bad("refund: its time is not one a swap could have");
  if (info.inputs.length !== 1) throw bad("refund: one input");
  lock.vout = info.inputs[0].vout;
  const spk = env.swap({ op: "p2wsh", script: lock.script }).script;
  const key = `x-${info.txid.slice(0, 24)}`;
  if (await env.store.get("refund", key)) return {};
  if (!(await env.store.claim("refund", key, "pending", { updated: env.now(), chain, tx, at: info.lock_time, spk, lock }, { kind: "refund", statuses: ["pending"], max: MAX_PENDING_REFUNDS }))) throw new HttpError(503, "the watchtower is holding as many refunds as it may right now; keep yours and try later");
  return {};
}

// A taker's refund outlives whatever becomes of the listing: it is kept under a record of its
// own until it is on chain.
export async function keepRefund(env, l) {
  const w = l.swap;
  // Keyed by the payment itself: two takes of one listing, even in the same second, are two records.
  await env.store.put("refund", `${l.id}-${w.lock_a_txid.slice(0, 24)}`, "pending", { updated: env.now(), chain: l.terms.chain_a, tx: w.refund_a_tx, at: w.refund_a_time, spk: w.lock_a_script, lock: w.lock_a });
}

// The seller declines a taker that has paid, by signing the taker's payment straight back. The
// signature is checked from public data, kept for that taker (its page completes the cancel
// with its own signature), and the listing opens again. Only a seller that has not locked can
// sign this: its page will never lock for a payment it signed back.
const MAX_DECLINES = 20;
async function decline(env, id, body, token) {
  const l = await getListing(env, id);
  if (!(await authed(token, l.auth))) throw new HttpError(403, "not your listing");
  if (l.status !== "taken") throw new HttpError(409, `the listing is ${l.status}`);
  const sig = hexUpTo(body?.cancel_sig, 73, "cancel_sig");
  let checked;
  try { checked = env.swap({ op: "cancel_check", terms: l.terms, listing: l.listing, take: l.swap.take, cancel_sig: sig }); } catch (e) { throw bad(`cancel: ${e.message}`); }
  // The taker's timed refund stays with the watchtower all the same, in case the cancel is never sent.
  if (!l.swap.refund_kept) await keepRefund(env, l);
  // Kept for good, under a record of its own: see take().
  await env.store.put("declined", `${id}-${l.swap.lock_a_txid}`, "kept", { updated: env.now(), cancel_txid: checked.cancel_txid });
  l.declines = [...(l.declines || []), { taker_auth: l.swap.taker_auth, cancel_sig: sig, cancel_txid: checked.cancel_txid, lock_a_txid: l.swap.lock_a_txid, at: env.now() }].slice(-MAX_DECLINES);
  l.swap = null;
  // The hold was used by a take that is now over: it no longer keeps the seller from cancelling.
  l.reserved_until = 0;
  await save(env, l, "open", "taken");
  await notifyDeclined(env, l);
  return {};
}

async function notifyDeclined(env, l) {
  const e = await env.store.get("email", takerMail(l.id));
  if (!e) return;
  await env.store.delete("email", takerMail(l.id));
  const text = `The seller of LazSwap listing ${l.id} could not take your payment and has signed it straight back to you.\n\nYour payment: ${txUrl(l.terms.chain_a, l.declines?.at(-1)?.lock_a_txid)}\n\nOpen LazSwap in the browser you took the listing with, and your page sends your coins back to your refund address at once:\nhttps://swap.lazarus-xbt.xyz/\n\nIf you do nothing, your payment still comes back by itself at its refund time.\n\nLazSwap never asks for keys, seed words or payments by email.`;
  try { await mailTo(env, e.email, "Your LazSwap payment is coming back", text); } catch (err) { console.log("mail failed", String(err?.message).slice(0, 80)); }
}

// The seller's page found the take wanting. The listing opens again.
async function reject(env, id, token) {
  const l = await getListing(env, id);
  if (!(await authed(token, l.auth))) throw new HttpError(403, "not your listing");
  if (l.status !== "taken") throw new HttpError(409, `the listing is ${l.status}`);
  // The taker's refund stays with the watchtower under a record of its own.
  if (!l.swap.refund_kept) await keepRefund(env, l);
  l.swap = null;
  // The hold was used by a take that is now over: it no longer keeps the seller from cancelling.
  l.reserved_until = 0;
  await save(env, l, "open", "taken");
  // The rejected buyer's address goes with their take: the next buyer's lock is not mailed to them (deep review).
  await env.store.delete("email", takerMail(l.id));
  return {};
}

// `token` is the caller's secret, from the x-lazswap-token header (never the URL, which is logged).
export async function handle(env, method, path, body, ip = "local", token = null, operator = null) {
  const parts = path.replace(/^\/api\//, "").split("/").filter(Boolean);
  if (parts.length === 1 && parts[0] === "health" && method === "GET") {
    const last = await env.store.get("meta", "watch");
    const now = env.now();
    return { now, open: !!env.open, watch_age: last ? now - last.updated : null, watch: last?.report || null };
  }
  // A market price for the Sell form's suggestion: XBT in BTC from the exchange (env.price). Only
  // a hint shown to sellers; no swap depends on it.
  if (parts.length === 1 && parts[0] === "price" && method === "GET") {
    let p;
    try { p = env.price ? await env.price() : null; } catch { p = null; }
    const ok = (v) => Number.isFinite(v) && v > 0 && v < 1;
    if (!p || !ok(p.bid) || !ok(p.ask) || p.ask < p.bid) throw new HttpError(503, "no market price right now");
    const mid = (p.bid + p.ask) / 2;
    // Dollar values for the board (Mike, 2026-12-04): Bitcoin in USD from mempool.space, XBT
    // through NonKYC's mid. Shown only; no swap depends on it. Left out if it cannot be had.
    let usd = null;
    try { usd = env.usd ? await env.usd() : null; } catch { usd = null; }
    const usdOk = Number.isFinite(usd) && usd > 1000 && usd < 10_000_000;
    return { pair: "XBT/BTC", bid: p.bid, ask: p.ask, mid, last: ok(p.last) ? p.last : null, source: p.source, at: env.now(),
      btc_usd: usdOk ? usd : null, xbt_usd: usdOk ? usd * mid : null, usd_source: usdOk ? "mempool.space" : null };
  }
  // The Market charts (Mike, 2026-12-05): the exchange's price history and the swaps finished here,
  // as amounts and times only (no ids, no addresses). Shown only; no swap depends on it. Cached.
  if (parts.length === 1 && parts[0] === "market" && method === "GET") {
    await limit(env, `read/${ip}`, 600, 3600);
    const ok = (p) => Array.isArray(p) && Number.isFinite(p[0]) && p[0] > 0 && Number.isFinite(p[1]) && p[1] > 0 && p[1] < 1;
    let prices = null;
    try {
      const c = env.candles ? await env.candles() : null;
      if (c) prices = { hours: c.hours.filter(ok), quarters: c.quarters.filter(ok), source: c.source };
    } catch { prices = null; }
    // Completed swaps only: one whose seller was refunded is "done" too, and was no trade (deep review).
    // From small `trade` records the watchtower writes when a swap completes (amounts and a time,
    // nothing else): the whole swap documents, megabytes of them, are no longer read for three
    // numbers each (deep review, 2026-12-05). Swaps completed before those records existed are
    // read the old way, once, by `backfillTrades` at the watchtower's next run.
    const swaps = (await env.store.list("trade", ["done"], 2000))
      .map((r) => ({ at: r.updated, xbt: r.xbt, btc: r.btc, sold: r.sold === true }))
      .filter((s) => s.xbt > 0 && s.btc > 0).reverse();
    return { at: env.now(), prices, swaps };
  }
  // The bot asks for a person: mailed to LazSwap's own address, a few a day.
  if (parts.length === 2 && parts[0] === "operator" && parts[1] === "alert" && method === "POST") {
    if (!(await isOperator(env, operator))) throw new HttpError(404, "not found");
    if (typeof body?.text !== "string" || !body.text || body.text.length > 1000) throw bad("text");
    await limit(env, "alert", 8, 86400);
    await env.mail(env.alertTo, "The Lazarus bot needs attention", body.text);
    return {};
  }
  // The bot's daily report: the same door, its own subject, a couple a day.
  if (parts.length === 2 && parts[0] === "operator" && parts[1] === "report" && method === "POST") {
    if (!(await isOperator(env, operator))) throw new HttpError(404, "not found");
    if (typeof body?.text !== "string" || !body.text || body.text.length > 4000) throw bad("text");
    // One mail for a UTC day: the bot sends the day, and asks again when it heard no answer.
    // The day is claimed before the mail and given back if the mail fails (review 69, Kimi).
    const day = body.day;
    if (day != null && !(Number.isInteger(day) && Math.abs(day - Math.floor(env.now() / 86400)) <= 1)) throw bad("day");
    if (day != null && !(await env.store.claim("report", String(day), "sent", { updated: env.now() }))) return { already: true };
    try {
      await limit(env, "report", 3, 86400);
      await env.mail(env.alertTo, "The Lazarus bot: daily report", body.text);
    } catch (e) {
      if (day != null) await env.store.delete("report", String(day));
      throw e;
    }
    return {};
  }
  if (parts.length === 1 && parts[0] === "refunds" && method === "POST") return leaveRefund(env, body, ip);
  if (parts.length === 1 && parts[0] === "backup" && method === "POST") { await gate(env, operator); return mailBackup(env, body, ip); }
  if (parts[0] !== "listings") throw new HttpError(404, "not found");
  if (parts.length === 1 && method === "GET") {
    await limit(env, `read/${ip}`, 600, 3600);
    const now = env.now();
    // An open listing too near its end to be held is left off: a buyer could not take it.
    const shown = (await env.store.list("listing", ["open", "reserved"])).filter((l) => l.expires > now && (l.status === "reserved" || l.expires - now >= RESERVE_SECS));
    // `bot`: the deposit is one of the Lazarus bot's own wallets (OPERATOR_WALLETS), whose key the
    // listing proof already checked. Only a label for the board; nothing stored changes (Mike).
    return { listings: shown.map((l) => ({ ...publicListing(l), status: l.status === "reserved" && l.reserved_until > now ? "reserved" : "open", bot: isBot(env, l) })) };
  }
  if (parts.length === 1 && method === "POST") { await gate(env, operator); return createListing(env, body, ip, operator); }
  const id = parts[1];
  if (parts.length === 2 && method === "GET") {
    const l = await getListing(env, id);
    // While it waits for its deposit, when it ends: the seller's page says so (2026-12-05).
    return { ...publicListing(l), bot: isBot(env, l), ...(l.status === "unfunded" ? { unfunded_ends: unfundedEnds(l) } : {}) };
  }
  if (parts.length === 3 && method === "GET" && parts[2] === "swap") return swapView(env, id, token);
  if (parts.length === 3 && method === "POST") {
    if (parts[2] === "cancel") return cancel(env, id, token);
    if (parts[2] === "reserve") { await gate(env, operator); return reserve(env, id, body, ip); }
    if (parts[2] === "take") { await gate(env, operator); return take(env, id, body, ip); }
    if (parts[2] === "locked") return locked(env, id, body, token);
    if (parts[2] === "reject") return reject(env, id, token);
    if (parts[2] === "decline") return decline(env, id, body, token);
  }
  throw new HttpError(404, "not found");
}

export { MAX_BODY };
