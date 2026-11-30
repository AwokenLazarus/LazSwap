// What a LazSwap page does for its user, without the screen: making a listing, taking one,
// and carrying each side of a swap forward one step at a time. The page calls `step` on a
// timer; a test can call it in a loop. Every step saves what it learned before it acts, so a
// reload or a crash never loses a key or a signed refund.
//
//   swap    the wasm function (lazswap.mjs)
//   chains  { btc, xbt } readers (chain.mjs)
//   api     (method, path, body) -> reply of the LazSwap server
//   store   { get(key), set(key, value), keys() } kept on the user's device
//   clock   () -> Unix seconds

export const CONFIRMATIONS = { btc: 2, xbt: 3 };
const OTHER = { btc: "xbt", xbt: "btc" };
const MIN_FEE_RATE = 2000, MAX_FEE_RATE = 300_000;

const randomHex = (bytes) => [...crypto.getRandomValues(new Uint8Array(bytes))].map((b) => b.toString(16).padStart(2, "0")).join("");

async function sha256hex(text) {
  const d = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(d)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

export class Flow {
  constructor({ swap, chains, api, store, clock = () => Math.floor(Date.now() / 1000), network = "main", confirmations = CONFIRMATIONS }) {
    Object.assign(this, { swap, chains, api, store, clock, network, confirmations });
  }

  // ---- shared

  // The present time, checked against both chains: a wrong clock on this device, or chains
  // that have stopped, are reasons not to sign anything that depends on time.
  async now() {
    const clock = this.clock();
    const tips = await Promise.all([this.chains.btc.tip(), this.chains.xbt.tip()]);
    const newest = Math.max(...tips.map((t) => t.time));
    if (clock < Math.min(...tips.map((t) => t.mediantime))) throw new Error("this device's clock is behind the chains: set it right first");
    if (clock > Math.min(...tips.map((t) => t.time)) + 4 * 3600) throw new Error("this device's clock is far ahead of a chain, or that chain has stopped: not safe to continue now");
    return Math.max(clock, newest);
  }

  async feeRate(chain) {
    // Twice the going rate: the swap's transactions are signed now and may be sent hours later.
    const rate = await this.chains[chain].feeRate().catch(() => MIN_FEE_RATE);
    return Math.min(MAX_FEE_RATE, Math.max(MIN_FEE_RATE, rate * 2));
  }

  script(address) {
    return this.swap({ op: "address", address, network: this.network }).script;
  }

  async save(rec) {
    rec.updated = this.clock();
    await this.store.set(`swap/${rec.id}`, rec);
    return rec;
  }

  async records() {
    const out = [];
    for (const k of await this.store.keys()) if (k.startsWith("swap/")) out.push(await this.store.get(k));
    return out.sort((a, b) => b.created - a.created);
  }

  note(rec, phase, text) {
    if (phase) rec.phase = phase;
    rec.note = text;
    return rec;
  }

  // Everything a user needs to finish or undo a swap without this site: kept in a file.
  safetyFile(rec) {
    const { id, role, terms, refund_tx, refund_time, finisher, lock_b_tx, lock_a_txid } = rec;
    return { lazswap: 1, id, role, terms, refund_tx, refund_time, finisher, lock_b_tx, lock_a_txid,
      how: "Publish refund_tx (raw hex) with any block explorer's broadcast page once the chain's time has passed refund_time. A seller who holds a finisher can be paid by giving it, with the taker's claim transaction, to LazSwap's 'finish' function." };
  }

  // ---- the seller

  // `sell` is the coin offered ("xbt" or "btc"), `amount` how much of it, `want` how much of
  // the other coin for it, `receive` the address for that other coin, `refund` an address of the
  // offered coin's chain.
  async list({ sell, amount, want, receive, refund, email }) {
    const chain_b = sell, chain_a = OTHER[sell];
    const terms = { chain_a, chain_b, amount_a: want, amount_b: amount, fee_rate_a: await this.feeRate(chain_a), fee_rate_b: await this.feeRate(chain_b), service_fee: null };
    this.swap({ op: "terms_check", terms });
    const seed = randomHex(32), token = randomHex(32);
    const made = this.swap({ op: "seller_new", terms, seed, recv_a: this.script(receive), refund_b: this.script(refund), network: this.network });
    const { id } = await this.api("POST", "/api/listings", { terms, listing: made.listing, deposit_script: made.deposit_script, deposit_sats: made.deposit_sats, auth_hash: await sha256hex(token), email: email || undefined });
    const rec = { id, role: "seller", created: this.clock(), token, terms, state: made.state, listing: made.listing, deposit_address: made.deposit_address, deposit_script: made.deposit_script,
      deposit_sats: made.deposit_sats, funded: false };
    return this.save(this.note(rec, "listed", "Send your coins to the deposit address to fund the listing."));
  }

  async deposit(rec) {
    return this.chains[rec.terms.chain_b].utxos(rec.deposit_address);
  }

  async sellerStep(rec) {
    const { terms } = rec;
    const a = this.chains[terms.chain_a], b = this.chains[terms.chain_b];
    if (rec.phase === "listed") {
      const coins = await this.deposit(rec);
      rec.funded = coins.filter((u) => u.confirmed).reduce((s, u) => s + u.value, 0) >= rec.deposit_sats;
      const l = await this.api("GET", `/api/listings/${rec.id}`);
      if (l.status === "taken") return this.save(this.note(rec, "taken", "A buyer has paid. Checking their payment."));
      if (l.status === "cancelled" || l.status === "expired") return this.save(this.note(rec, l.status, `The listing is ${l.status}.`));
      return this.save(this.note(rec, null, rec.funded ? "Funded and on the board. Waiting for a buyer." : `Waiting for ${rec.deposit_sats} sats at the deposit address.`));
    }
    if (rec.phase === "taken") {
      const sw = await this.api("GET", `/api/listings/${rec.id}/swap?token=${rec.token}`);
      const lockA = this.swap({ op: "tx_of", tx: sw.take.lock_a_tx });
      const seen = await a.tx(lockA.txid);
      const need = this.confirmations[terms.chain_a];
      if (!seen || seen.confirmations < need) return this.save(this.note(rec, null, `The buyer's payment has ${seen?.confirmations || 0} of ${need} confirmations.`));
      // The payment must still be there: an output already spent is no lock.
      const out = this.swap({ op: "find_output_script", tx: seen.hex, value: terms.amount_a });
      const vout = this.swap({ op: "find_output", tx: seen.hex, script: out.script }).vout;
      if (await a.spender(lockA.txid, vout, this.swap({ op: "script_address", script: out.script, network: this.network }).address)) {
        await this.api("POST", `/api/listings/${rec.id}/reject`, { token: rec.token, reason: "payment already spent" });
        return this.save(this.note(rec, "listed", "That buyer's payment was withdrawn. The listing is open again."));
      }
      const coins = (await this.deposit(rec)).filter((u) => u.confirmed).map(({ txid, vout: n, value }) => ({ txid, vout: n, value }));
      let visit;
      try {
        visit = this.swap({ op: "seller_lock", state: rec.state, take: sw.take, utxos: coins, now: await this.now() });
      } catch (e) {
        if (/Short|NoCoins/.test(e.message)) return this.save(this.note(rec, null, "The deposit does not cover the listing. Top it up to continue."));
        await this.api("POST", `/api/listings/${rec.id}/reject`, { token: rec.token, reason: e.message.slice(0, 100) });
        return this.save(this.note(rec, "listed", `That buyer's request did not check out (${e.message}). The listing is open again.`));
      }
      // Saved before anything is published: the refund and the finisher are this seller's way out.
      Object.assign(rec, { state: visit.state, lock_b_tx: visit.lock_b_tx, refund_tx: visit.refund_b_tx.hex, refund_time: visit.locked.refund_b_time, finisher: visit.finisher, locked: visit.locked,
        lock_a_txid: lockA.txid, lock_b_script: this.swap({ op: "find_output_script", tx: visit.lock_b_tx.hex, value: terms.amount_b }).script });
      await this.save(this.note(rec, "locking", "Locking your coins for the buyer."));
    }
    if (rec.phase === "locking") {
      const sent = await b.broadcast(rec.lock_b_tx.hex);
      if (!sent.accepted) return this.save(this.note(rec, null, `Could not publish the lock yet: ${sent.errors[0] || "no explorer answered"}`));
      await this.api("POST", `/api/listings/${rec.id}/locked`, { token: rec.token, locked: rec.locked, finisher: rec.finisher, refund_b_tx: rec.refund_tx, lock_b_txid: rec.lock_b_tx.txid, lock_b_script: rec.lock_b_script, lock_b_tx: rec.lock_b_tx.hex });
      return this.save(this.note(rec, "locked", "Your part is done. You can close this page: you will be paid when the buyer collects, or refunded if they do not."));
    }
    if (rec.phase === "locked") {
      const address = this.swap({ op: "script_address", script: rec.lock_b_script, network: this.network }).address;
      const vout = this.swap({ op: "find_output", tx: rec.lock_b_tx.hex, script: rec.lock_b_script }).vout;
      const spent = await b.spender(rec.lock_b_tx.txid, vout, address);
      if (spent) {
        let paid;
        try { paid = this.swap({ op: "finish", finisher: rec.finisher, seen: spent.hex }).claim_a_tx; } catch {
          return this.save(this.note(rec, spent.confirmed ? "refunded" : null, "The buyer did not collect. Your coins are on their way back to your refund address."));
        }
        rec.payout_txid = paid.txid;
        const seen = await a.tx(paid.txid);
        if (seen?.confirmations >= 1) return this.save(this.note(rec, "done", "Done. You have been paid."));
        await a.broadcast(paid.hex);
        return this.save(this.note(rec, null, "The buyer has collected. Your payment is on its way."));
      }
      if ((await b.tip()).mediantime > rec.refund_time) {
        await b.broadcast(rec.refund_tx);
        return this.save(this.note(rec, null, "The buyer did not collect in time. Your refund has been sent."));
      }
      return this.save(this.note(rec, null, "Waiting for the buyer to collect."));
    }
    return rec;
  }

  // Takes an untaken listing off the board and sends its deposit back.
  async cancel(rec) {
    await this.api("POST", `/api/listings/${rec.id}/cancel`, { token: rec.token }).catch((e) => { if (!/cancelled|expired/.test(e.message)) throw e; });
    const coins = (await this.deposit(rec)).map(({ txid, vout, value }) => ({ txid, vout, value }));
    if (coins.length) {
      const back = this.swap({ op: "seller_withdraw", state: rec.state, utxos: coins });
      const sent = await this.chains[rec.terms.chain_b].broadcast(back.hex);
      if (!sent.accepted) throw new Error(`could not send the deposit back yet: ${sent.errors[0] || "no explorer answered"}`);
      rec.withdraw_txid = back.txid;
    }
    return this.save(this.note(rec, "cancelled", coins.length ? "Cancelled. Your deposit is on its way back to your refund address." : "Cancelled."));
  }

  // ---- the taker

  // Holds a listing and makes the address to pay. `receive` is an address on the listing's
  // coin's chain, `refund` one on the chain the taker pays from.
  async take(listing, { receive, refund }) {
    const { terms } = listing;
    this.swap({ op: "terms_check", terms });
    if (terms.service_fee) throw new Error("this listing carries a fee: not taken");
    const seed = randomHex(32), token = randomHex(32);
    const made = this.swap({ op: "taker_new", terms, seed, listing: listing.listing, recv_b: this.script(receive), refund_a: this.script(refund), now: await this.now(), network: this.network });
    // Saved before the address is shown: the key to the refund is in `state`.
    const rec = await this.save(this.note({ id: listing.id, role: "taker", created: this.clock(), token, terms, state: made.state, lock_a_address: made.lock_a_address, lock_a_script: made.lock_a_script, amount: made.amount },
      "reserving", "Holding the listing for you."));
    const held = await this.api("POST", `/api/listings/${listing.id}/reserve`, { auth_hash: await sha256hex(token) });
    rec.reserved_until = held.reserved_until;
    return this.save(this.note(rec, "pay", `Send exactly ${made.amount} sats to the address shown.`));
  }

  async takerStep(rec) {
    const { terms } = rec;
    const a = this.chains[terms.chain_a], b = this.chains[terms.chain_b];
    if (rec.phase === "pay") {
      const coins = await a.utxos(rec.lock_a_address);
      if (!coins.length) {
        if (this.clock() > rec.reserved_until) return this.save(this.note(rec, null, "The hold on this listing has run out. If you have not paid, do not pay now."));
        return this.save(this.note(rec, null, `Waiting for your payment of ${rec.amount} sats.`));
      }
      const seen = await a.tx(coins[0].txid);
      if (!seen) return rec;
      rec.lock_a_txid = coins[0].txid;
      rec.lock_a_hex = seen.hex;
      // The refund is made and kept first, whatever the amount.
      rec.refund_tx = this.swap({ op: "taker_refund", state: rec.state, lock_a_tx: seen.hex }).refund_a_tx.hex;
      // Coins from before the chains split exist on both: this payment can then be copied to
      // the other chain by anyone.
      rec.twin = !!(await this.chains[OTHER[terms.chain_a]].tx(coins[0].txid).catch(() => null));
      if (coins.length > 1 || coins[0].value !== rec.amount) {
        return this.save(this.note(rec, "wrong-amount", `The payment was ${coins.reduce((s, u) => s + u.value, 0)} sats, not ${rec.amount}. It cannot be used; it comes back to your refund address after the lock time.`));
      }
      const made = this.swap({ op: "taker_take", state: rec.state, lock_a_tx: seen.hex });
      rec.take = made.take;
      rec.refund_time = made.take.refund_a_time;
      await this.save(this.note(rec, "paid", "Payment seen. Waiting for it to confirm."));
    }
    if (rec.phase === "paid") {
      const seen = await a.tx(rec.lock_a_txid);
      if (!seen?.confirmations) return this.save(this.note(rec, null, "Payment seen. Waiting for its first confirmation."));
      try {
        await this.api("POST", `/api/listings/${rec.id}/take`, { take: rec.take, refund_a_tx: rec.refund_tx, auth_hash: await sha256hex(rec.token), lock_a_txid: rec.lock_a_txid, lock_a_script: rec.lock_a_script });
      } catch (e) {
        if (e.status === 409) return this.save(this.note(rec, "lost", "Someone else took this listing first. Your payment comes back to your refund address after the lock time."));
        throw e;
      }
      return this.save(this.note(rec, "taken", "The seller has been told. Waiting for them to lock their coins."));
    }
    if (rec.phase === "taken") {
      let sw;
      try { sw = await this.api("GET", `/api/listings/${rec.id}/swap?token=${rec.token}`); } catch (e) {
        if (e.status === 403 || e.status === 404) return this.save(this.note(rec, "lost", "The seller turned this request down. Your payment comes back to your refund address after the lock time."));
        throw e;
      }
      if (!sw.locked) return this.save(this.note(rec, null, "Waiting for the seller. If they never answer, your payment comes back after the lock time."));
      const lockB = this.swap({ op: "tx_of", tx: sw.locked.lock_b_tx });
      const seen = await b.tx(lockB.txid);
      const need = this.confirmations[terms.chain_b];
      if (!seen || seen.hex !== lockB.hex && this.swap({ op: "txid", tx: seen.hex }).txid !== lockB.txid) return this.save(this.note(rec, null, "The seller says they have locked. Their transaction is not on chain yet."));
      if (seen.confirmations < need) return this.save(this.note(rec, null, `The seller has locked. ${seen.confirmations} of ${need} confirmations.`));
      // Collecting shows the secret, so it is done only on a lock that is still there, in good time.
      const claim = this.swap({ op: "taker_claim", state: rec.state, locked: sw.locked, now: await this.now() }).claim_b_tx;
      const script = this.swap({ op: "find_output_script", tx: lockB.hex, value: terms.amount_b }).script;
      const vout = this.swap({ op: "find_output", tx: lockB.hex, script }).vout;
      const spent = await b.spender(lockB.txid, vout, this.swap({ op: "script_address", script, network: this.network }).address);
      if (spent && spent.txid !== claim.txid) return this.save(this.note(rec, "lost", "The seller took their coins back before you collected. Your payment comes back after the lock time."));
      rec.claim_tx = claim;
      await this.save(this.note(rec, "claiming", "Collecting your coins."));
    }
    if (rec.phase === "claiming") {
      const seen = await b.tx(rec.claim_tx.txid);
      if (seen?.confirmations >= 1) return this.save(this.note(rec, "done", "Done. Your coins have arrived."));
      const sent = await b.broadcast(rec.claim_tx.hex);
      return this.save(this.note(rec, null, sent.accepted ? "Your coins are on their way." : `Could not publish yet: ${sent.errors[0] || "no explorer answered"}`));
    }
    if (["lost", "wrong-amount"].includes(rec.phase) && rec.refund_tx) {
      if (!rec.refund_time) rec.refund_time = this.swap({ op: "taker_take_time", state: rec.state }).refund_a_time;
      if ((await a.tip()).mediantime > rec.refund_time) {
        const sent = await a.broadcast(rec.refund_tx);
        const txid = this.swap({ op: "txid", tx: rec.refund_tx }).txid;
        if ((await a.tx(txid))?.confirmations >= 1) return this.save(this.note(rec, "refunded", "Your payment has been returned."));
        return this.save(this.note(rec, null, sent.accepted ? "Your refund has been sent." : "Your refund is due; publishing it."));
      }
    }
    return rec;
  }

  async step(rec) {
    return rec.role === "seller" ? this.sellerStep(rec) : this.takerStep(rec);
  }
}
