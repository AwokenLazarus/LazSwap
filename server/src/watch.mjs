// The watchtower. It runs on a timer and does three things for swaps whose parties have gone:
//   1. sees the taker collect lock B, and pays lock A to the seller (the finisher);
//   2. publishes the seller's refund of lock B when its time has come and nobody collected;
//   3. publishes a taker's refund of lock A when its time has come and lock A is still there.
// Every transaction it publishes was signed by a party to pay that party. It cannot make any
// other. It also marks which open listings are funded.
//
// It concludes nothing it cannot prove. A swap is over only when a transaction that ends it is
// confirmed, by a quorum of explorers, and that transaction is one it recognises by its bytes.
// When the chain cannot be read, it leaves things as they are and tries again next minute.
import { keepRefund } from "./api.mjs";

// How many documents of each kind one run looks at, least recently looked at first.
const PER_RUN = 12;
// A seller's lock that is still not on chain this long after it was announced is given up on.
const LOCK_B_GRACE = 2 * 3600;

function note(l, env, what) {
  l.swap.log.push({ at: env.now(), what: String(what).slice(0, 200) });
  if (l.swap.log.length > 50) l.swap.log.splice(0, l.swap.log.length - 50);
}

const address = (env, script) => env.swap({ op: "script_address", script, network: env.network }).address;

// One locked swap. Returns the listing's new status, or nothing to leave it locked.
async function watchLocked(env, l) {
  const s = l.swap;
  const b = env.chains[l.terms.chain_b], a = env.chains[l.terms.chain_a];
  const lockB = await b.tx(s.lock_b_txid);
  if (!lockB) {
    note(l, env, "the seller's lock is not on chain");
    if (env.now() - s.locked_at > LOCK_B_GRACE) { l.outcome = "seller's lock never appeared"; return "abandoned"; }
    return;
  }
  const spent = await b.spender(s.lock_b_txid, s.lock_b_vout, address(env, s.lock_b_script));
  if (spent) {
    if (spent.txid === s.refund_b_txid) {
      // The seller's own refund. Over once it is confirmed; the taker's refund stays on watch.
      if (spent.confirmed) { l.outcome = "seller refunded"; return "done"; }
      return note(l, env, "the seller's refund is in the mempool");
    }
    let paid;
    try { paid = env.swap({ op: "finish", finisher: s.finisher, seen: spent.hex }).claim_a_tx; } catch (e) {
      return note(l, env, `a spend of the seller's lock that is neither its refund nor a claim: ${e.message}`);
    }
    s.claim_b_txid = spent.txid;
    s.claim_a_txid = paid.txid;
    const seenPaid = await a.tx(paid.txid);
    if (seenPaid?.confirmations >= 2) { l.outcome = "completed"; return "done"; }
    const sent = await a.broadcast(paid.hex);
    return note(l, env, `payout to the seller: ${seenPaid?.confirmations || 0} confirmations; sent to ${sent.accepted} explorers${sent.errors.length ? `; ${sent.errors[0]}` : ""}`);
  }
  // Nobody has collected. The seller's refund goes out once chain B's clock has passed its time.
  if ((await b.tip()).mediantime > s.refund_b_time) {
    const sent = await b.broadcast(s.refund_b_tx);
    return note(l, env, `seller's refund sent to ${sent.accepted} explorers${sent.errors.length ? `; ${sent.errors[0]}` : ""}`);
  }
}

// One taker refund. True once nothing more is to be done: the lock is spent and confirmed so,
// whether by this refund or by the swap's payout.
async function refundTaker(env, r) {
  const chain = env.chains[r.chain];
  const lock = await chain.tx(r.txid);
  if (!lock) return env.now() > r.at + 7 * 86400; // never confirmed and long past: forget it
  const vout = r.vout ?? env.swap({ op: "find_output", tx: lock.hex, script: r.script }).vout;
  const spent = await chain.spender(r.txid, vout, address(env, r.script));
  if (spent) return spent.confirmed;
  if ((await chain.tip()).mediantime > r.at) await chain.broadcast(r.tx);
  return false;
}

export async function watch(env) {
  const now = env.now();
  const report = { locked: 0, done: 0, refunds: 0, funded: 0, errors: [] };
  const guard = async (what, fn) => { try { return await fn(); } catch (e) { report.errors.push(`${what}: ${String(e.message).slice(0, 120)}`); } };
  // Written only if the listing is still in the status it was read in.
  const put = (l, status, from) => { l.updated = now; l.status = status; return env.store.put("listing", l.id, status, l, [from]); };

  for (const l of await env.store.oldest("listing", ["locked"], PER_RUN)) {
    report.locked++;
    const result = await guard(`listing ${l.id}`, () => watchLocked(env, l));
    if (result === "done") report.done++;
    await put(l, result || "locked", "locked");
  }

  // Taken listings: the taker's refund goes on watch under its own record at once, and the
  // listing itself ends when the seller has let the taker's lock run out.
  for (const l of await env.store.oldest("listing", ["taken"], PER_RUN)) {
    if (!l.swap.refund_kept) { await keepRefund(env, l); l.swap.refund_kept = true; }
    const expired = now > l.swap.refund_a_time;
    if (expired) l.outcome = "seller never answered";
    await put(l, expired ? "expired" : "taken", "taken");
  }

  for (const r of await env.store.oldest("refund", ["pending"], PER_RUN)) {
    const over = await guard(`refund ${r.id}`, () => refundTaker(env, r));
    r.updated = now;
    await env.store.put("refund", r.id, over ? "done" : "pending", r, ["pending"]);
    if (over) report.refunds++;
  }

  // Reservations that ran out: the listing opens again.
  for (const l of await env.store.oldest("listing", ["reserved"], PER_RUN)) {
    if (l.reserved_until <= now) await put(l, "open", "reserved");
  }

  // Open listings: funded or not (confirmed coins only), and expiry.
  for (const l of await env.store.oldest("listing", ["open"], PER_RUN)) {
    if (l.expires <= now) { await put(l, "expired", "open"); continue; }
    const funded = await guard(`funds ${l.id}`, async () => {
      const coins = await env.chains[l.terms.chain_b].utxos(address(env, l.deposit_script));
      return coins.filter((u) => u.confirmed).reduce((sum, u) => sum + u.value, 0) >= l.deposit_sats;
    });
    if (funded !== undefined) l.funded = funded;
    if (funded) report.funded++;
    await put(l, "open", "open");
  }
  if (now % 3600 < 60) await guard("prune", () => env.store.prune(now));
  return report;
}
