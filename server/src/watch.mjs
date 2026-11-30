// The watchtower. It runs on a timer and does three things for swaps whose parties have gone:
//   1. sees the taker collect lock B, and pays lock A to the seller (the finisher);
//   2. publishes the seller's refund of lock B when its time has come and nobody collected;
//   3. publishes a taker's refund of lock A when its time has come and the seller never locked.
// Every transaction it publishes was signed by a party to pay that party. It cannot make any
// other. It also marks which open listings are funded.

async function note(l, env, what) {
  l.swap.log.push({ at: env.now(), what: String(what).slice(0, 200) });
  if (l.swap.log.length > 50) l.swap.log.splice(0, l.swap.log.length - 50);
}

async function scriptAddress(env, script) {
  return env.swap({ op: "script_address", script, network: env.network }).address;
}

async function watchLocked(env, l) {
  const s = l.swap;
  const b = env.chains[l.terms.chain_b], a = env.chains[l.terms.chain_a];
  const lockB = await b.tx(s.lock_b_txid);
  if (!lockB) return note(l, env, "lock B not seen");
  const vout = Number(s.lock_b_vout ?? (s.lock_b_vout = await lockVout(env, lockB.hex, s.lock_b_script)));
  const spent = await b.spender(s.lock_b_txid, vout, await scriptAddress(env, s.lock_b_script));
  if (spent) {
    let paid;
    try { paid = env.swap({ op: "finish", finisher: s.finisher, seen: spent.hex }).claim_a_tx; } catch (e) {
      // A spend that is not a claim is the seller's refund: the swap is over, nothing is owed.
      if (spent.confirmed) { l.outcome = "refunded"; return "done"; }
      return note(l, env, `spend of lock B does not finish: ${e.message}`);
    }
    s.claim_b_txid = spent.txid;
    s.claim_a_txid = paid.txid;
    const seenPaid = await a.tx(paid.txid);
    if (seenPaid?.confirmations >= 1) { l.outcome = "completed"; return "done"; }
    const sent = await a.broadcast(paid.hex);
    return note(l, env, `payout to the seller sent to ${sent.accepted} explorers${sent.errors.length ? `; ${sent.errors[0]}` : ""}`);
  }
  // Nobody has collected. The seller's refund goes out once chain B's clock has passed its time.
  const tip = await b.tip();
  if (tip.mediantime > s.refund_b_time) {
    const sent = await b.broadcast(s.refund_b_tx);
    return note(l, env, `seller's refund sent to ${sent.accepted} explorers${sent.errors.length ? `; ${sent.errors[0]}` : ""}`);
  }
}

// Which output of a transaction pays a script, read from the raw bytes by the wasm module.
async function lockVout(env, txHex, script) {
  return env.swap({ op: "find_output", tx: txHex, script }).vout;
}

async function refundTaker(env, chainName, r) {
  const chain = env.chains[chainName];
  const tip = await chain.tip();
  if (tip.mediantime <= r.at) return false;
  const lock = await chain.tx(r.txid);
  if (!lock) return true; // the payment never made it to the chain: nothing to refund
  const vout = await lockVout(env, lock.hex, r.script);
  const spent = await chain.spender(r.txid, vout, await scriptAddress(env, r.script));
  if (spent?.confirmed) return true;
  if (!spent) await chain.broadcast(r.tx);
  return false;
}

export async function watch(env) {
  const now = env.now();
  const report = { locked: 0, done: 0, refunds: 0, funded: 0, errors: [] };
  const guard = async (what, fn) => { try { return await fn(); } catch (e) { report.errors.push(`${what}: ${String(e.message).slice(0, 120)}`); } };

  for (const l of await env.store.list("listing", ["locked"])) {
    report.locked++;
    const result = await guard(`listing ${l.id}`, () => watchLocked(env, l));
    l.updated = now;
    await env.store.put("listing", l.id, result === "done" ? "done" : "locked", l);
    if (result === "done") report.done++;
  }

  // Takers whose seller never locked: their refund, when due.
  for (const l of await env.store.list("listing", ["taken"])) {
    const s = l.swap;
    const over = await guard(`taken ${l.id}`, () => refundTaker(env, l.terms.chain_a, { at: s.refund_a_time, tx: s.refund_a_tx, txid: s.lock_a_txid, script: s.lock_a_script }));
    if (over) { l.outcome = "taker refunded"; l.updated = now; await env.store.put("listing", l.id, "expired", l); report.refunds++; }
  }
  for (const r of await env.store.list("refund", ["pending"])) {
    const over = await guard(`refund ${r.id}`, () => refundTaker(env, r.chain, r));
    if (over) { r.updated = now; await env.store.put("refund", r.id, "done", r); report.refunds++; }
  }

  // Reservations that ran out: the listing opens again.
  for (const l of await env.store.list("listing", ["reserved"])) {
    if (l.reserved_until <= now) { l.status = "open"; l.updated = now; await env.store.put("listing", l.id, "open", l); }
  }

  // Open listings: funded or not, and expiry.
  for (const l of await env.store.list("listing", ["open"])) {
    if (l.expires <= now) { l.updated = now; await env.store.put("listing", l.id, "expired", l); continue; }
    const funded = await guard(`funds ${l.id}`, async () => {
      const coins = await env.chains[l.terms.chain_b].utxos(await scriptAddress(env, l.deposit_script));
      return coins.reduce((sum, u) => sum + u.value, 0) >= l.deposit_sats;
    });
    if (funded !== undefined && funded !== l.funded) { l.funded = funded; await env.store.put("listing", l.id, "open", l); }
    if (funded) report.funded++;
  }
  return report;
}
