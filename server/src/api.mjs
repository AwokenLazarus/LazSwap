// The LazSwap server: a listings board, a mailbox between the two parties of a swap, and a
// watchtower (watch.mjs). It never holds a key or a coin. What it stores can at worst be
// withheld: every transaction it keeps pays an address fixed by the party that signed it.
//
// `env` is { store, swap, chains: {btc, xbt}, now(), mail(to, subject, text), network }.
//   swap   the wasm function (web/lazswap.mjs)
//   chains web/chain.mjs readers

const MAX_BODY = 64 * 1024;
const LISTING_TTL = 30 * 24 * 3600;
// How long a taker has, after reserving a listing, to pay and hand in its take.
export const RESERVE_SECS = 45 * 60;
const HEX = /^[0-9a-f]*$/;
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
function publicListing(l) {
  const { id, status, created, updated, expires, terms, listing, deposit_script, deposit_sats, funded, price } = l;
  return { id, status, created, updated, expires, terms, listing, deposit_script, deposit_sats, funded, price };
}

function checkTerms(env, terms) {
  if (!terms || typeof terms !== "object") throw bad("terms");
  const { chain_a, chain_b, amount_a, amount_b, fee_rate_a, fee_rate_b } = terms;
  if (!PAIRS.some(([a, b]) => a === chain_a && b === chain_b)) throw bad("terms: pair");
  for (const n of [amount_a, amount_b, fee_rate_a, fee_rate_b]) if (!Number.isSafeInteger(n) || n <= 0) throw bad("terms: numbers");
  const clean = { chain_a, chain_b, amount_a, amount_b, fee_rate_a, fee_rate_b, service_fee: null };
  try { env.swap({ op: "terms_check", terms: clean }); } catch (e) { throw bad(`terms: ${e.message}`); }
  return clean;
}

async function limit(env, key, max, windowSecs) {
  if ((await env.store.bump(key, windowSecs, env.now())) > max) throw new HttpError(429, "too many requests, try later");
}

async function createListing(env, body, ip) {
  await limit(env, `list/${ip}`, 10, 3600);
  const terms = checkTerms(env, body.terms);
  const listing = { ks: hex(body.listing?.ks, 33, "listing.ks"), recv_a: hexUpTo(body.listing?.recv_a, 34, "listing.recv_a") };
  const deposit_script = hexUpTo(body.deposit_script, 34, "deposit_script");
  const auth = hex(body.auth_hash, 32, "auth_hash");
  if (!Number.isSafeInteger(body.deposit_sats) || body.deposit_sats < terms.amount_b) throw bad("deposit_sats");
  let email = null;
  if (body.email != null) {
    if (typeof body.email !== "string" || body.email.length > 254 || !/^[^\s@<>"',;]+@[^\s@<>"',;]+\.[^\s@<>"',;]+$/.test(body.email)) throw bad("email");
    email = body.email;
  }
  const now = env.now();
  const id = newId();
  const doc = { created: now, updated: now, expires: now + LISTING_TTL, terms, listing, deposit_script, deposit_sats: body.deposit_sats, funded: false,
    price: terms.amount_a / terms.amount_b, auth, swap: null };
  await env.store.put("listing", id, "open", doc);
  if (email) await env.store.put("email", id, "kept", { updated: now, email });
  return { id };
}

async function getListing(env, id) {
  if (typeof id !== "string" || !/^[0-9a-f]{18}$/.test(id)) throw new HttpError(404, "no such listing");
  const l = await env.store.get("listing", id);
  if (!l) throw new HttpError(404, "no such listing");
  return l;
}

async function save(env, l, status) {
  l.status = status;
  l.updated = env.now();
  await env.store.put("listing", l.id, status, l);
}

async function cancel(env, id, body) {
  const l = await getListing(env, id);
  if (!(await authed(body.token, l.auth))) throw new HttpError(403, "not your listing");
  if (l.status !== "open") throw new HttpError(409, `the listing is ${l.status}`);
  await save(env, l, "cancelled");
  await env.store.delete("email", id);
  return {};
}

// A taker says it is about to pay. The listing is held for it for a while, so that two takers
// do not both pay for one listing (the second would wait two days for a refund).
async function reserve(env, id, body, ip) {
  await limit(env, `reserve/${ip}`, 6, 3600);
  const l = await getListing(env, id);
  const now = env.now();
  if (l.status === "reserved" && l.reserved_until <= now) l.status = "open";
  if (l.status !== "open") throw new HttpError(409, `the listing is ${l.status}`);
  l.reserved_by = hex(body.auth_hash, 32, "auth_hash");
  l.reserved_until = now + RESERVE_SECS;
  await save(env, l, "reserved");
  return { reserved_until: l.reserved_until };
}

// A taker has paid its lock and hands in its message for the seller. The server checks only
// what keeps the board honest: that the payment exists on chain. The seller's page checks
// everything before it signs.
async function take(env, id, body, ip) {
  await limit(env, `take/${ip}`, 20, 3600);
  const l = await getListing(env, id);
  const taker = hex(body.auth_hash, 32, "auth_hash");
  // The one who reserved may take, also a little after the hold ran out if nobody else came.
  const mine = l.status === "reserved" && l.reserved_by === taker;
  const lapsed = l.status === "reserved" && l.reserved_until <= env.now();
  if (!(l.status === "open" || mine || lapsed)) throw new HttpError(409, `the listing is ${l.status}`);
  const t = body.take;
  if (!t || typeof t !== "object") throw bad("take");
  hex(t.kt, 33, "take.kt"); hex(t.y, 33, "take.y"); hex(t.claim_a_esig, 196, "take.claim_a_esig"); hexUpTo(t.recv_b, 34, "take.recv_b");
  if (!Number.isSafeInteger(t.refund_a_time)) throw bad("take.refund_a_time");
  const lockTxid = hex(body.lock_a_txid, 32, "lock_a_txid");
  const refund = hexUpTo(body.refund_a_tx, 1000, "refund_a_tx");
  const seen = await env.chains[l.terms.chain_a].tx(lockTxid);
  if (!seen) throw new HttpError(409, "the payment is not on chain yet");
  l.swap = { taken: env.now(), taker_auth: taker, take: t, lock_a_txid: lockTxid, lock_a_script: hexUpTo(body.lock_a_script, 34, "lock_a_script"),
    refund_a_tx: refund, refund_a_time: t.refund_a_time, locked: null, finisher: null, refund_b_tx: null, log: [] };
  await save(env, l, "taken");
  await notifySeller(env, l);
  return {};
}

async function notifySeller(env, l) {
  const e = await env.store.get("email", l.id);
  if (!e) return;
  const text = `Someone has taken your LazSwap listing and paid for it.\n\nOpen LazSwap in the browser you made the listing with (or with your swap link) to complete it:\nhttps://swap.lazarus-xbt.xyz/\n\nListing ${l.id}. If you do nothing, the taker is refunded after two days and your deposit stays yours.\n\nLazSwap never asks for keys, seed words or payments by email.`;
  try { await env.mail(e.email, "Your LazSwap listing was taken", text); l.swap.log.push({ at: env.now(), what: "seller mailed" }); } catch (err) { l.swap.log.push({ at: env.now(), what: `mail failed: ${String(err.message).slice(0, 80)}` }); }
  await save(env, l, l.status);
}

// Either party reads the swap's messages with its token.
async function swapView(env, id, token) {
  const l = await getListing(env, id);
  if (!l.swap) throw new HttpError(404, "not taken");
  const who = (await authed(token, l.auth)) ? "seller" : (await authed(token, l.swap.taker_auth)) ? "taker" : null;
  if (!who) throw new HttpError(403, "not your swap");
  const { take: t, lock_a_txid, locked, lock_b_txid, claim_a_txid, claim_b_txid, refund_a_time, refund_b_time } = l.swap;
  return { you: who, status: l.status, terms: l.terms, take: t, lock_a_txid, locked, lock_b_txid, claim_a_txid, claim_b_txid, refund_a_time, refund_b_time };
}

// The seller's visit: its lock is published, and it leaves the server what finishes the swap.
async function locked(env, id, body) {
  const l = await getListing(env, id);
  if (!(await authed(body.token, l.auth))) throw new HttpError(403, "not your listing");
  if (l.status !== "taken") throw new HttpError(409, `the listing is ${l.status}`);
  const lk = body.locked, f = body.finisher;
  if (!lk || typeof lk !== "object" || !f || typeof f !== "object") throw bad("locked, finisher");
  hex(lk.claim_b_esig, 196, "locked.claim_b_esig");
  if (!Number.isSafeInteger(lk.refund_b_time)) throw bad("locked.refund_b_time");
  if (JSON.stringify(body).length > MAX_BODY) throw bad("too large");
  Object.assign(l.swap, { locked: lk, finisher: f, refund_b_tx: hexUpTo(body.refund_b_tx, 1000, "refund_b_tx"), refund_b_time: lk.refund_b_time,
    lock_b_txid: hex(body.lock_b_txid, 32, "lock_b_txid"), lock_b_script: hexUpTo(body.lock_b_script, 34, "lock_b_script"), lock_b_tx: hexUpTo(body.lock_b_tx, 4000, "lock_b_tx") });
  await save(env, l, "locked");
  await env.store.delete("email", id);
  return {};
}

// The seller's page found the take wanting. The listing opens again.
async function reject(env, id, body) {
  const l = await getListing(env, id);
  if (!(await authed(body.token, l.auth))) throw new HttpError(403, "not your listing");
  if (l.status !== "taken") throw new HttpError(409, `the listing is ${l.status}`);
  // The taker's refund stays with the watchtower under a record of its own.
  await env.store.put("refund", `${l.id}-${l.swap.taken}`, "pending", { updated: env.now(), chain: l.terms.chain_a, tx: l.swap.refund_a_tx, at: l.swap.refund_a_time, txid: l.swap.lock_a_txid, script: l.swap.lock_a_script });
  l.swap = null;
  await save(env, l, "open");
  return {};
}

export async function handle(env, method, path, body, ip = "local", query = {}) {
  const parts = path.replace(/^\/api\//, "").split("/").filter(Boolean);
  if (parts.length === 1 && parts[0] === "health" && method === "GET") {
    const last = await env.store.get("meta", "watch");
    const now = env.now();
    return { now, watch_age: last ? now - last.updated : null, watch: last?.report || null };
  }
  if (parts[0] !== "listings") throw new HttpError(404, "not found");
  if (parts.length === 1 && method === "GET") {
    await limit(env, `read/${ip}`, 600, 3600);
    const now = env.now();
    const shown = (await env.store.list("listing", ["open", "reserved"])).filter((l) => l.expires > now);
    return { listings: shown.map((l) => ({ ...publicListing(l), status: l.status === "reserved" && l.reserved_until > now ? "reserved" : "open" })) };
  }
  if (parts.length === 1 && method === "POST") return createListing(env, body, ip);
  const id = parts[1];
  if (parts.length === 2 && method === "GET") return publicListing(await getListing(env, id));
  if (parts.length === 3 && method === "GET" && parts[2] === "swap") return swapView(env, id, query.token);
  if (parts.length === 3 && method === "POST") {
    if (parts[2] === "cancel") return cancel(env, id, body);
    if (parts[2] === "reserve") return reserve(env, id, body, ip);
    if (parts[2] === "take") return take(env, id, body, ip);
    if (parts[2] === "locked") return locked(env, id, body);
    if (parts[2] === "reject") return reject(env, id, body);
  }
  throw new HttpError(404, "not found");
}

export { MAX_BODY };
