// The watchtower. It runs on a timer and does three things for swaps whose parties have gone:
//   1. sees the taker collect lock B, and pays lock A to the seller (the finisher);
//   2. publishes the seller's refund of lock B when its time has come and nobody collected;
//   3. publishes a taker's refund of lock A when its time has come.
// Every transaction it publishes was signed by a party to pay that party. It cannot make any
// other. It also marks which open listings are funded.
//
// It concludes nothing it cannot prove. What spent a lock is judged by signatures (a claim
// carries both parties', a refund its owner's), never by an explorer's word, and a swap is over
// only when such a transaction is buried. Anything an explorer shows that is neither is
// ignored. When the chain cannot be read it tries again next minute; a refund that is due is
// sent whether or not the explorers agree that the lock is still there, since publishing it
// can do no harm.
import { keepRefund, takerMail, unfundedEnds, notifyShort, TAKE_GRACE, recordTrade, backfillTrades } from "./api.mjs";
import { lockSpends, payOut, depositCoins } from "../../web/chain.mjs";

// How many documents of each kind one run looks at, least recently looked at first.
const PER_RUN = 10;
// Confirmations after which a payout or a refund is taken as final.
const BURIED = 2;
// A swap whose seller's lock never appeared is still looked at until this long after the
// taker's refund time, in case the lock turns up late and the taker collects it.
const KEEP_WATCHING = 2 * 86400;
// A locked swap still unresolved this long after the taker's refund time is closed.
const STALE_AFTER = 7 * 86400;

function note(l, env, what) {
  l.swap.log.push({ at: env.now(), what: String(what).slice(0, 200) });
  if (l.swap.log.length > 50) l.swap.log.splice(0, l.swap.log.length - 50);
}

const address = (env, spk) => env.swap({ op: "script_address", script: spk, network: env.network }).address;

function lockB(env, l) {
  const s = l.swap, f = s.finisher;
  return { chain: l.terms.chain_b, txid: s.lock_b_txid, vout: s.lock_b_vout, address: address(env, s.lock_b_script), hex: s.lock_b_tx, script: f.lock_b_script, kt: f.kt, ks: f.ks, owner: f.ks };
}

// One locked swap. Returns the listing's new status, or nothing to leave it as it is.
async function watchLocked(env, l) {
  const s = l.swap;
  const b = env.chains[l.terms.chain_b], a = env.chains[l.terms.chain_a];
  const spent = await lockSpends(b, env.swap, lockB(env, l));
  if (spent.claim) {
    // The taker has collected: the seller is owed lock A. Sent until it is buried.
    // If it does not confirm, the same payout at a higher fee replaces it (see payOut).
    const ladder = env.swap({ op: "finish", finisher: s.finisher, seen: spent.claim.hex }).claim_a_txs;
    s.claim_b_txid = spent.claim.txid;
    s.payout_first_sent ||= env.now();
    const paid = await payOut(a, ladder, { firstSent: s.payout_first_sent, now: env.now(), refundTime: s.refund_a_time });
    s.claim_a_txid = paid.txid;
    if (paid.confirmations >= BURIED) { l.outcome = "completed"; return "done"; }
    if (!paid.sent) return note(l, env, `payout to the seller: ${paid.confirmations} confirmations`);
    return note(l, env, `payout to the seller: fee step ${paid.step + 1} of ${ladder.length} sent to ${paid.sent.accepted} explorers${paid.sent.errors.length ? `; ${paid.sent.errors[0]}` : ""}`);
  }
  if (spent.refund?.confirmations >= BURIED) { l.outcome = "seller refunded"; return "done"; }
  const lock = await b.tx(s.lock_b_txid).catch(() => null);
  if (!lock && l.status === "locked" && env.now() - s.locked_at > 2 * 3600) { note(l, env, "the seller's lock is not on chain"); return "abandoned"; }
  if (l.status === "abandoned") {
    if (lock) return "locked"; // it turned up after all
    if (env.now() > s.refund_a_time + KEEP_WATCHING) { l.outcome = "seller's lock never appeared"; return "expired"; }
    return;
  }
  // Nobody has collected. The seller's refund goes out once chain B's clock has passed its time.
  if ((await b.tip()).mediantime > s.refund_b_time) {
    const sent = await b.broadcast(s.refund_b_tx);
    return note(l, env, `seller's refund sent to ${sent.accepted} explorers${sent.errors.length ? `; ${sent.errors[0]}` : ""}`);
  }
}

// One taker refund. True once nothing more is to be done: lock A is spent for good, by this
// refund or by the swap's payout to the seller.
async function refundTaker(env, r) {
  const chain = env.chains[r.chain];
  const lock = { ...r.lock, address: address(env, r.spk) };
  const spent = await lockSpends(chain, env.swap, lock);
  if ((spent.claim?.confirmations ?? 0) >= BURIED || (spent.refund?.confirmations ?? 0) >= BURIED) return true;
  if (spent.claim) return false; // the payout to the seller is on its way: no refund against it
  if ((await chain.tip()).mediantime > r.at) await chain.broadcast(r.tx);
  // A lock that left the chain (reorged out, never replaced) is forgotten a week on.
  return env.now() > r.at + 7 * 86400;
}

export async function watch(env) {
  const now = env.now();
  const report = { locked: 0, done: 0, refunds: 0, funded: 0, errors: [] };
  const guard = async (what, fn) => { try { return await fn(); } catch (e) { report.errors.push(`${what}: ${String(e.message).slice(0, 120)}`); } };
  // Written only if the listing is still in the status it was read in.
  // ... and still the copy that was read (its `rev`): a hold, a take or a reject made meanwhile wins.
  const put = (l, status, from) => { const rev = l.rev || 0; l.rev = rev + 1; l.updated = now; l.status = status; return env.store.put("listing", l.id, status, l, [from], null, rev); };

  await guard("trades", () => backfillTrades(env));
  for (const l of await env.store.oldest("listing", ["locked", "abandoned"], PER_RUN)) {
    report.locked++;
    const was = l.status;
    let result = await guard(`listing ${l.id}`, () => watchLocked(env, l));
    // Every locked swap ends (deep review, 2026-12-05): one whose payout can never confirm, or whose
    // lock was spent by something that is no claim the watchtower can finish, would otherwise hold
    // one of the active places for good. By then both refund times are a week past and every
    // signed transaction has been sent many times over.
    if (!result && now > l.swap.refund_a_time + STALE_AFTER) { l.outcome = "ended unresolved"; result = "expired"; }
    // A completed swap leaves its small record for the Market view (see api.mjs recordTrade). It is
    // written before the listing is closed (review 65, Kimi: written after, one failed write left
    // the swap out of the history for good, since a closed listing is not looked at again). The
    // record is named by the listing and made once, so a run that fails here, or loses the write
    // below, repeats it harmlessly: the listing stays as it was and is looked at again.
    if (result === "done" && l.outcome === "completed") {
      l.updated = now;
      if (!(await guard(`trade ${l.id}`, async () => { await recordTrade(env, l); return true; }))) continue;
    }
    if (result === "done") report.done++;
    await put(l, result || was, was);
  }

  // Taken listings end when the seller has let the taker's lock run out. The taker's refund is
  // on watch under its own record from the moment of the take.
  for (const l of await env.store.oldest("listing", ["taken"], PER_RUN)) {
    if (!l.swap.refund_kept) { await keepRefund(env, l); l.swap.refund_kept = true; }
    const expired = now > l.swap.refund_a_time;
    if (expired) { l.outcome = "seller never answered"; await env.store.delete("email", takerMail(l.id)); await env.store.delete("email", l.id); }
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

  // Listings on the board ("open") and listings waiting for their deposit ("unfunded"): which
  // is which (confirmed coins only), and expiry. The two are gone through separately, so that
  // a crowd of listings nobody funds cannot keep the funded ones from being looked at.
  for (const was of ["open", "unfunded"]) {
    for (const l of await env.store.oldest("listing", [was], PER_RUN)) {
      // A listing with a holder stays takeable by that holder for TAKE_GRACE past its end.
      if (l.expires + (l.reserved_by ? TAKE_GRACE : 0) <= now) { await put(l, "expired", was); continue; }
      // Confirmed coins at the deposit, as last read: a failed read keeps the last count rather
      // than reading as none (review 43), and unconfirmed coins, cheap to send and to replace,
      // never earn a listing the longer wait (review 43, Kimi: the unfunded queue).
      const funded = await guard(`funds ${l.id}`, async () => {
        const coins = await env.chains[l.terms.chain_b].utxos(address(env, l.deposit_script));
        l.deposit_seen = coins.filter((u) => u.confirmed).reduce((sum, u) => sum + u.value, 0);
        // By the seller's lock's own rule: each coin beyond the first pays its own input fee.
        return depositCoins(coins, l.deposit_sats, l.terms.fee_rate_b).ok;
      });
      if (funded !== undefined) l.funded = funded;
      if (funded) report.funded++;
      // When the chain could not be read, the listing stays where it is.
      const next = funded === undefined ? was : funded ? "open" : "unfunded";
      if (next === "unfunded" && was === "open") l.unfunded_since = now;
      // Nothing is ended on a read that failed: the next run decides.
      if (next === "unfunded" && funded !== undefined && now > unfundedEnds(l)) {
        l.outcome = "never funded";
        await env.store.delete("email", l.id);
        await put(l, "expired", was);
        continue;
      }
      // Confirmed but short for ten minutes (a seller on the page has had it resized by then): the
      // seller is mailed once, if they gave an address (2026-12-05).
      if (next === "unfunded" && funded === false && (l.deposit_seen ?? 0) > 0) {
        l.short_since ??= now;
        if (now >= l.short_since + 600) await guard(`short mail ${l.id}`, () => notifyShort(env, l));
      } else if (funded !== undefined) {
        delete l.short_since;
      }
      await put(l, next, was);
    }
  }
  if (now % 3600 < 60) await guard("prune", () => env.store.prune(now));
  return report;
}
