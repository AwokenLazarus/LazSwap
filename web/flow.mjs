// What a LazSwap page does for its user, without the screen: making a listing, taking one,
// and carrying each side of a swap forward one step at a time. The page calls `step` on a
// timer; a test can call it in a loop. Rules it keeps:
//   - it saves what it learned before it acts, so a reload never loses a key or a signed refund;
//   - it concludes only what the chain proves: a failure to read the chain or the server is a
//     reason to try again later, never a verdict;
//   - nothing that reveals a secret or spends a coin is sent without a fresh look at the time
//     and at the coin it depends on.
//
//   swap    the wasm function (lazswap.mjs)
//   chains  { btc, xbt } readers (chain.mjs), made with `verifySpend`
//   api     (method, path, body, token) -> reply of the LazSwap server
//   store   { get(key), set(key, value), keys() } kept on the user's device
//   clock   () -> Unix seconds

export const CONFIRMATIONS = { btc: 2, xbt: 3 };
// A payout or a collection counts as final after this many confirmations.
const SETTLED = 2;
const OTHER = { btc: "xbt", xbt: "btc" };
const MIN_FEE_RATE = 2000, MAX_FEE_RATE = 300_000;
// The swap's own transactions are about this large; their fee may not eat more than a tenth
// of the coin they move.
const SWAP_TX_VBYTES = 200;
const CLAIM_MARGIN = 3 * 3600;
export const FINAL = ["done", "refunded", "cancelled", "expired"];

const randomHex = (bytes) => [...crypto.getRandomValues(new Uint8Array(bytes))].map((b) => b.toString(16).padStart(2, "0")).join("");

async function sha256hex(text) {
  const d = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(d)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

// The swap code said no for a reason that will not change by waiting.
const permanent = (e) => /^(Refused|TooLate|Terms|AlreadyLocked)/.test(e.message);

export function verifier(swap) {
  return (hex, txid, vout) => { try { return swap({ op: "spends", tx: hex, txid, vout }).spends ? swap({ op: "txid", tx: hex }).txid : null; } catch { return null; } };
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
    if (clock < Math.min(...tips.map((t) => t.mediantime))) throw new Error("this device's clock is behind the chains: set it right first");
    if (clock > Math.max(...tips.map((t) => t.time)) + 2 * 3600) throw new Error("this device's clock is ahead of both chains by more than two hours: set it right first");
    return Math.max(clock, ...tips.map((t) => t.time));
  }

  // Twice the going rate: the swap's transactions are signed now and may be sent hours later.
  async feeRate(chain) {
    return Math.min(MAX_FEE_RATE, Math.max(MIN_FEE_RATE, (await this.chains[chain].feeRate()) * 2));
  }

  // Terms whose mining fees are in a sane relation to today's rates and to the amounts.
  async checkFees(terms) {
    for (const [chain, rate, amount] of [[terms.chain_a, terms.fee_rate_a, terms.amount_a], [terms.chain_b, terms.fee_rate_b, terms.amount_b]]) {
      const going = await this.chains[chain].feeRate();
      if (rate < Math.max(going, MIN_FEE_RATE)) throw new Error(`the listing's mining fee for ${chain.toUpperCase()} is below today's rate: its transactions might not confirm in time`);
      if (rate > Math.max(going * 10, 20_000)) throw new Error(`the listing's mining fee for ${chain.toUpperCase()} is far above today's rate`);
      if (rate * SWAP_TX_VBYTES / 1000 > amount / 10) throw new Error(`the amount of ${chain.toUpperCase()} is too small for its mining fees`);
    }
  }

  script(address) {
    return this.swap({ op: "address", address, network: this.network }).script;
  }

  address(script) {
    return this.swap({ op: "script_address", script, network: this.network }).address;
  }

  txid(hex) {
    return this.swap({ op: "txid", tx: hex }).txid;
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
      how: "refund_tx is a signed transaction in hex. Once the chain's clock has passed refund_time, paste it into any block explorer's 'broadcast transaction' page to get your coins back. finisher, held by a seller, is what turns the buyer's collecting transaction into the seller's payment: LazSwap's code (github.com/AwokenLazarus/LazSwap, operation 'finish') does that for anyone who has both." };
  }

  // ---- the seller

  // `sell` is the coin offered ("xbt" or "btc"), `amount` how much of it, `want` how much of
  // the other coin for it, `receive` the address for that other coin, `refund` an address of the
  // offered coin's chain.
  async list({ sell, amount, want, receive, refund, email }) {
    const chain_b = sell, chain_a = OTHER[sell];
    const terms = { chain_a, chain_b, amount_a: want, amount_b: amount, fee_rate_a: await this.feeRate(chain_a), fee_rate_b: await this.feeRate(chain_b), service_fee: null };
    this.swap({ op: "terms_check", terms });
    await this.checkFees(terms);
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

  async reject(rec, why) {
    await this.api("POST", `/api/listings/${rec.id}/reject`, {}, rec.token).catch((e) => { if (e.status !== 409) throw e; });
    return this.save(this.note(rec, "listed", `That buyer's request could not be used (${why}). The listing is open again.`));
  }

  async sellerStep(rec) {
    const { terms } = rec;
    const a = this.chains[terms.chain_a], b = this.chains[terms.chain_b];
    if (rec.phase === "listed") {
      const coins = await this.deposit(rec);
      rec.funded = coins.filter((u) => u.confirmed).reduce((s, u) => s + u.value, 0) >= rec.deposit_sats;
      const l = await this.api("GET", `/api/listings/${rec.id}`);
      if (l.status === "taken") return this.save(this.note(rec, "taken", "A buyer has paid. Checking their payment."));
      if (l.status === "cancelled" || l.status === "expired") return this.save(this.note(rec, l.status, `The listing is ${l.status}. If coins are still at its deposit address you can take them back.`));
      return this.save(this.note(rec, null, rec.funded ? "Funded and on the board. Waiting for a buyer." : `Waiting for ${rec.deposit_sats} sats at the deposit address (confirmed).`));
    }
    if (rec.phase === "taken") {
      let sw;
      try { sw = await this.api("GET", `/api/listings/${rec.id}/swap`, null, rec.token); } catch (e) {
        if (e.status === 404) return this.save(this.note(rec, "listed", "That buyer's request is gone. Checking the listing."));
        throw e;
      }
      if (sw.status !== "taken") return this.save(this.note(rec, sw.status === "expired" ? "expired" : null, sw.status === "expired" ? "The buyer's payment ran out of time before you answered. The listing has ended; you can take your deposit back." : `The listing is ${sw.status}.`));
      const now = await this.now();
      // What the buyer sent is checked in full here, with public data, before any key is used.
      let checked;
      try { checked = this.swap({ op: "take_check", terms, listing: rec.listing, take: sw.take, now }); } catch (e) {
        if (permanent(e) || /^take|missing|invalid/.test(e.message)) return this.reject(rec, e.message);
        throw e;
      }
      const seen = await a.tx(checked.lock_a_txid);
      const need = this.confirmations[terms.chain_a];
      if (!seen || seen.confirmations < need) return this.save(this.note(rec, null, `The buyer's payment has ${seen?.confirmations || 0} of ${need} confirmations.`));
      const vout = this.swap({ op: "find_output", tx: seen.hex, script: checked.lock_a_script }).vout;
      if (await a.spender(checked.lock_a_txid, vout, this.address(checked.lock_a_script))) return this.reject(rec, "their payment was withdrawn");
      // The payout to this seller is signed at the listing's fee rate: it must still be enough.
      if (terms.fee_rate_a < await a.feeRate()) return this.reject(rec, "mining fees have risen since the listing was made; list again");
      const coins = (await this.deposit(rec)).filter((u) => u.confirmed).map(({ txid, vout: n, value }) => ({ txid, vout: n, value }));
      let visit;
      try {
        visit = this.swap({ op: "seller_lock", state: rec.state, take: sw.take, utxos: coins, now });
      } catch (e) {
        if (/Short|NoCoins/.test(e.message)) return this.save(this.note(rec, null, "The deposit does not cover the listing. Top it up to continue."));
        if (permanent(e)) return this.reject(rec, e.message);
        throw e;
      }
      // Saved before anything is published: the refund and the finisher are this seller's way out.
      Object.assign(rec, { state: visit.state, lock_b_tx: visit.lock_b_tx, refund_tx: visit.refund_b_tx.hex, refund_txid: visit.refund_b_tx.txid, refund_time: visit.locked.refund_b_time, finisher: visit.finisher,
        locked: visit.locked, lock_a_txid: checked.lock_a_txid, pay_deadline: checked.refund_a_time, reported: false,
        lock_b_script: this.swap({ op: "find_output_script", tx: visit.lock_b_tx.hex, value: terms.amount_b }).script });
      rec.lock_b_vout = this.swap({ op: "find_output", tx: visit.lock_b_tx.hex, script: rec.lock_b_script }).vout;
      await this.save(this.note(rec, "locking", "Locking your coins for the buyer."));
    }
    if (rec.phase === "locking") {
      const sent = await b.broadcast(rec.lock_b_tx.hex);
      const seen = await b.tx(rec.lock_b_tx.txid).catch(() => null);
      if (!seen && !sent.accepted) return this.save(this.note(rec, null, `Could not publish the lock yet: ${sent.errors[0] || "no explorer answered"}`));
      await this.save(this.note(rec, "locked", "Your coins are locked for the buyer."));
    }
    if (rec.phase === "locked") {
      // The server is told (again, until it has it): its watchtower then works for this seller too.
      if (!rec.reported) {
        try {
          await this.api("POST", `/api/listings/${rec.id}/locked`, { locked: rec.locked, finisher: rec.finisher, refund_b_tx: rec.refund_tx }, rec.token);
          rec.reported = true;
        } catch (e) { if (e.status === 409) rec.reported = true; else rec.report_error = e.message; }
      }
      const lock = await b.tx(rec.lock_b_tx.txid);
      if (!lock?.confirmations) await b.broadcast(rec.lock_b_tx.hex);
      const until = new Date(rec.pay_deadline * 1000 - 6 * 3600_000).toLocaleString();
      const spent = lock ? await b.spender(rec.lock_b_tx.txid, rec.lock_b_vout, this.address(rec.lock_b_script)) : null;
      if (spent?.txid === rec.refund_txid) {
        return this.save(this.note(rec, spent.confirmed ? "refunded" : null, "The buyer did not collect. Your coins are back at your refund address" + (spent.confirmed ? "." : " once the refund confirms.")));
      }
      if (spent) {
        let paid;
        try { paid = this.swap({ op: "finish", finisher: rec.finisher, seen: spent.hex }).claim_a_tx; } catch (e) {
          return this.save(this.note(rec, null, `Your lock was spent in a way this page does not recognise (${e.message}). Keep your safety file and check again shortly.`));
        }
        rec.payout_txid = paid.txid;
        const seen = await a.tx(paid.txid);
        if (seen?.confirmations >= SETTLED) return this.save(this.note(rec, "done", "Done. You have been paid."));
        if (!seen?.confirmations) await a.broadcast(paid.hex);
        return this.save(this.note(rec, null, `The buyer has collected. Your payment is on its way (${seen?.confirmations || 0} of ${SETTLED} confirmations). Keep this page open, or look in again before ${until}.`));
      }
      if ((await b.tip()).mediantime > rec.refund_time) {
        await b.broadcast(rec.refund_tx);
        return this.save(this.note(rec, null, "The buyer did not collect in time. Your refund has been sent."));
      }
      return this.save(this.note(rec, null, `Your coins are locked for the buyer${rec.reported ? "" : " (the server has not confirmed it knows yet)"}. When they collect, LazSwap's server sends your payment, and so does this page whenever it is open. Look in again before ${until} to be sure you were paid.`));
    }
    return rec;
  }

  // Takes the coins at a listing's deposit address back to the seller's refund address. Works
  // whatever became of the listing, except while the coins are promised to a buyer.
  async withdraw(rec) {
    if (["taken", "locking", "locked"].includes(rec.phase)) throw new Error("a buyer has paid for this listing: it cannot be withdrawn now");
    if (rec.phase === "listed") {
      await this.api("POST", `/api/listings/${rec.id}/cancel`, {}, rec.token).catch((e) => { if (e.status !== 409) throw e; });
      const l = await this.api("GET", `/api/listings/${rec.id}`);
      if (!["cancelled", "expired"].includes(l.status)) throw new Error(`the listing is ${l.status}: try again in a few minutes`);
      rec.phase = "cancelled";
      await this.save(rec);
    }
    const coins = (await this.deposit(rec)).map(({ txid, vout, value }) => ({ txid, vout, value }));
    if (!coins.length) return this.save(this.note(rec, null, "Nothing is left at the deposit address."));
    const back = this.swap({ op: "seller_withdraw", state: rec.state, utxos: coins });
    const sent = await this.chains[rec.terms.chain_b].broadcast(back.hex);
    if (!sent.accepted) throw new Error(`could not send the deposit back yet: ${sent.errors[0] || "no explorer answered"}`);
    rec.withdraw_txid = back.txid;
    return this.save(this.note(rec, null, "Your deposit is on its way back to your refund address."));
  }

  async cancel(rec) {
    return this.withdraw(rec);
  }

  // ---- the taker

  // Holds a listing and makes the address to pay. `receive` is an address on the listing's
  // coin's chain, `refund` one on the chain the taker pays from.
  async take(listing, { receive, refund }) {
    const { terms } = listing;
    this.swap({ op: "terms_check", terms });
    if (terms.service_fee) throw new Error("this listing carries a fee: not taken");
    await this.checkFees(terms);
    // The board's "funded" is the server's word; the coins are looked at here.
    const funds = (await this.chains[terms.chain_b].utxos(this.address(listing.deposit_script))).filter((u) => u.confirmed).reduce((s, u) => s + u.value, 0);
    if (funds < terms.amount_b) throw new Error("this listing is not funded");
    const seed = randomHex(32), token = randomHex(32);
    const made = this.swap({ op: "taker_new", terms, seed, listing: listing.listing, recv_b: this.script(receive), refund_a: this.script(refund), now: await this.now(), network: this.network });
    // Saved before the address is shown: the key to the refund is in `state`.
    const rec = await this.save(this.note({ id: listing.id, role: "taker", created: this.clock(), token, terms, state: made.state, lock_a_address: made.lock_a_address, lock_a_script: made.lock_a_script, amount: made.amount,
      refund_time: this.swap({ op: "taker_take_time", state: made.state }).refund_a_time }, "reserving", "Holding the listing for you."));
    const held = await this.api("POST", `/api/listings/${listing.id}/reserve`, { auth_hash: await sha256hex(token) });
    rec.reserved_until = held.reserved_until;
    return this.save(this.note(rec, "pay", `Send exactly ${made.amount} sats to the address shown.`));
  }

  // The taker's way out, whenever it is due: its refund, if its payment is still in the lock.
  async takerRefund(rec) {
    if (!rec.refund_tx || !rec.lock_a_txid) return null;
    const a = this.chains[rec.terms.chain_a];
    if ((await a.tip()).mediantime <= rec.refund_time) return null;
    const refundTxid = this.txid(rec.refund_tx);
    const spent = await a.spender(rec.lock_a_txid, rec.lock_a_vout, rec.lock_a_address);
    if (spent?.txid === refundTxid && spent.confirmed) return this.save(this.note(rec, "refunded", "Your payment has been returned."));
    if (spent && spent.txid !== refundTxid) return this.save(this.note(rec, spent.confirmed ? "done" : null, "Your payment went to the seller: the swap completed."));
    const sent = await a.broadcast(rec.refund_tx);
    return this.save(this.note(rec, null, sent.accepted || spent ? "Your refund has been sent and is confirming." : `Your refund is due; could not publish it yet (${sent.errors[0] || "no explorer answered"}).`));
  }

  async takerStep(rec) {
    const { terms } = rec;
    const a = this.chains[terms.chain_a], b = this.chains[terms.chain_b];
    const lost = (text) => this.save(this.note(rec, "lost", `${text} Your payment comes back to your refund address after ${new Date((rec.refund_time + 3600) * 1000).toLocaleString()}; this page and LazSwap's server both send it.`));

    if (rec.phase === "pay") {
      const coins = await a.utxos(rec.lock_a_address);
      // Only a payment of exactly the agreed amount is the swap's; anything else at the address
      // (someone's dust, a second payment) is left aside.
      const exact = coins.filter((u) => u.value === rec.amount);
      if (!exact.length) {
        const stray = coins.filter((u) => u.confirmed && u.value > 2000).sort((x, y) => y.value - x.value)[0];
        if (stray) {
          const seen = await a.tx(stray.txid);
          if (seen) {
            try {
              rec.refund_tx = this.swap({ op: "taker_refund", state: rec.state, lock_a_tx: seen.hex }).refund_a_tx.hex;
              Object.assign(rec, { lock_a_txid: stray.txid, lock_a_vout: stray.vout });
              return this.save(this.note(rec, "wrong-amount", `A payment of ${stray.value} sats arrived, not ${rec.amount}. It cannot be used for the swap and comes back to your refund address after ${new Date((rec.refund_time + 3600) * 1000).toLocaleString()}.`));
            } catch { /* too small to refund: ignored */ }
          }
        }
        if (this.clock() > rec.reserved_until) return this.save(this.note(rec, null, "The hold on this listing has run out. If you have not paid, do not pay now."));
        return this.save(this.note(rec, null, `Waiting for your payment of ${rec.amount} sats.`));
      }
      // Seen. The hold is kept alive while the payment waits for a block.
      if (rec.reserved_until - this.clock() < 15 * 60) {
        const held = await this.api("POST", `/api/listings/${rec.id}/reserve`, { auth_hash: await sha256hex(rec.token) }).catch(() => null);
        if (held) rec.reserved_until = held.reserved_until;
      }
      const paid = exact.find((u) => u.confirmed);
      // The take is signed for a confirmed payment only: an unconfirmed one can still be replaced.
      if (!paid) return this.save(this.note(rec, null, "Payment seen. Waiting for its first confirmation."));
      const seen = await a.tx(paid.txid);
      if (!seen?.confirmations) return this.save(this.note(rec, null, "Payment seen. Waiting for its first confirmation."));
      Object.assign(rec, { lock_a_txid: paid.txid, lock_a_vout: paid.vout });
      // The refund is made and kept first.
      rec.refund_tx = this.swap({ op: "taker_refund", state: rec.state, lock_a_tx: seen.hex }).refund_a_tx.hex;
      // Coins from before the chains split exist on both: this payment can then be copied to
      // the other chain by anyone.
      rec.twin = !!(await this.chains[OTHER[terms.chain_a]].tx(paid.txid).catch(() => null));
      rec.take = this.swap({ op: "taker_take", state: rec.state, lock_a_tx: seen.hex }).take;
      await this.save(this.note(rec, "paid", "Payment confirmed. Telling the seller."));
    }
    if (rec.phase === "paid") {
      try {
        await this.api("POST", `/api/listings/${rec.id}/take`, { take: rec.take, refund_a_tx: rec.refund_tx, auth_hash: await sha256hex(rec.token) });
      } catch (e) {
        if (e.status === 409) {
          // Taken already: by this page in an earlier try, or by someone else.
          const ours = await this.api("GET", `/api/listings/${rec.id}/swap`, null, rec.token).then(() => true, (x) => (x.status === 403 || x.status === 404 ? false : null));
          if (ours === false) return lost("Someone else took this listing first.");
          if (ours === null) return this.save(this.note(rec, null, "Waiting for the server."));
        } else if (e.status === 400) {
          return lost(`The server could not accept this payment for the listing (${e.message}).`);
        } else {
          return (await this.takerRefund(rec)) || this.save(this.note(rec, null, `Payment confirmed. Waiting to tell the seller (${e.message}).`));
        }
      }
      await this.save(this.note(rec, "taken", "The seller has been told. Waiting for them to lock their coins."));
    }
    if (rec.phase === "taken") {
      let sw;
      try { sw = await this.api("GET", `/api/listings/${rec.id}/swap`, null, rec.token); } catch (e) {
        if (e.status === 403 || e.status === 404) return lost("The seller turned this request down.");
        return (await this.takerRefund(rec)) || this.save(this.note(rec, null, `Waiting for the server (${e.message}).`));
      }
      if (!sw.locked) return (await this.takerRefund(rec)) || this.save(this.note(rec, null, `Waiting for the seller to answer. If they never do, your payment comes back after ${new Date((rec.refund_time + 3600) * 1000).toLocaleString()}.`));
      let lockB;
      try { lockB = this.swap({ op: "tx_of", tx: sw.locked.lock_b_tx }); } catch { return lost("The seller's answer could not be read."); }
      const seen = await b.tx(lockB.txid);
      const need = this.confirmations[terms.chain_b];
      if (!seen) return (await this.takerRefund(rec)) || this.save(this.note(rec, null, "The seller says they have locked. Their transaction is not on chain yet."));
      if (seen.confirmations < need) return this.save(this.note(rec, null, `The seller has locked. ${seen.confirmations} of ${need} confirmations.`));
      // Collecting shows the secret, so it is done only on a lock that is still there, in good time.
      let claim;
      try { claim = this.swap({ op: "taker_claim", state: rec.state, locked: sw.locked, now: await this.now() }).claim_b_tx; } catch (e) {
        if (permanent(e)) return lost(/TooLate/.test(e.message) ? "The seller's lock is too close to running out to collect safely." : `The seller's lock did not check out (${e.message}).`);
        throw e;
      }
      const script = this.swap({ op: "find_output_script", tx: lockB.hex, value: terms.amount_b }).script;
      Object.assign(rec, { lock_b: { txid: lockB.txid, vout: this.swap({ op: "find_output", tx: lockB.hex, script }).vout, script }, refund_b_time: sw.locked.refund_b_time, claim_tx: claim });
      const spent = await b.spender(lockB.txid, rec.lock_b.vout, this.address(script));
      if (spent && spent.txid !== claim.txid) return lost("The seller took their coins back before you collected.");
      await this.save(this.note(rec, "claiming", "Collecting your coins."));
    }
    if (rec.phase === "claiming") {
      const seen = await b.tx(rec.claim_tx.txid);
      if (seen?.confirmations >= SETTLED) return this.save(this.note(rec, "done", "Done. Your coins have arrived."));
      if (seen) return this.save(this.note(rec, null, `Your coins are on their way (${seen.confirmations} of ${SETTLED} confirmations).`));
      // Not on chain: before (re)publishing, the lock must still be there and time must remain.
      const spent = await b.spender(rec.lock_b.txid, rec.lock_b.vout, this.address(rec.lock_b.script));
      if (spent && spent.txid !== rec.claim_tx.txid) return lost("The seller took their coins back before your collection confirmed.");
      if (!spent && (await this.now()) + CLAIM_MARGIN > rec.refund_b_time) return lost("Too little time is left to collect safely.");
      const sent = await b.broadcast(rec.claim_tx.hex);
      return this.save(this.note(rec, null, sent.accepted ? "Your coins are on their way." : `Could not publish yet: ${sent.errors[0] || "no explorer answered"}`));
    }
    if (["lost", "wrong-amount"].includes(rec.phase)) return (await this.takerRefund(rec)) || rec;
    return rec;
  }

  async step(rec) {
    return rec.role === "seller" ? this.sellerStep(rec) : this.takerStep(rec);
  }
}
