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

import { lockSpends, payOut, CLAIM_BUMP_AFTER, CLAIM_BUMP_ALL_BEFORE, inputsOf, paidBy, depositCoins, depositNeed, replayable } from "./chain.mjs";
export { inputsOf, paidBy };

// XBT: 6 (Mike, 2026-12-04; was 3): a reorg on the smaller chain is the risk.
export const CONFIRMATIONS = { btc: 2, xbt: 6 };
// A payout or a collection counts as final after this many confirmations.
const SETTLED = 2;
const OTHER = { btc: "xbt", xbt: "btc" };

const MIN_FEE_RATE = 2000, MAX_FEE_RATE = 300_000;
// The swap's own transactions are about this large; their fee may not eat more than a tenth
// of the coin they move.
const SWAP_TX_VBYTES = 200;
const CLAIM_MARGIN = 3 * 3600;
export const FINAL = ["done", "refunded", "cancelled", "expired", "relisted"];
// A deposit at most this short of its amount, all of it confirmed, is listed again at the size it
// can pay for, at the same price (2026-12-05: a wallet that took its fee out of the deposit).
export const SHRINK_MAX = 0.02;

const randomHex = (bytes) => [...crypto.getRandomValues(new Uint8Array(bytes))].map((b) => b.toString(16).padStart(2, "0")).join("");

async function sha256hex(text) {
  const d = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(d)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

// The swap code said no for a reason that will not change by waiting.
// A transaction of the page's own spends at most this many coins, and none below DUST sats.
const MAX_INPUTS = 20, DUST = 1000;
// The largest coins first, until they add up to `need` or there are `max` of them.
export function pick(coins, need, max) {
  const out = [];
  let sum = 0;
  for (const u of coins.filter((u) => u.value >= DUST).sort((x, y) => y.value - x.value || (x.txid < y.txid ? -1 : x.txid > y.txid ? 1 : x.vout - y.vout))) {
    if (out.length >= max || sum >= need) break;
    out.push({ txid: u.txid, vout: u.vout, value: u.value });
    sum += u.value;
  }
  return out;
}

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
      if (rate < Math.max(going, MIN_FEE_RATE)) throw new Error(`the listing's mining fee for ${chain === "btc" ? "SPM" : "XBT"} is below today's rate: its transactions might not confirm in time`);
      if (rate > Math.max(going * 10, 20_000)) throw new Error(`the listing's mining fee for ${chain === "btc" ? "SPM" : "XBT"} is far above today's rate`);
      if (rate * SWAP_TX_VBYTES / 1000 > amount / 10) throw new Error(`the amount of ${chain === "btc" ? "SPM" : "XBT"} is too small for its mining fees`);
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
  // A listing id from the server: the right shape, and not one this browser already has a record for.
  async newId(id) {
    if (typeof id !== "string" || !/^[0-9a-f]{18}$/.test(id)) throw new Error("the server gave no usable listing id: nothing was saved; try again");
    if (await this.store.get(`swap/${id}`)) throw new Error("the server named a listing this browser already has: nothing was saved; try again");
  }

  // offered coin's chain.
  async list({ sell, amount, want, receive, refund, email }) {
    const chain_b = sell, chain_a = OTHER[sell];
    const terms = { chain_a, chain_b, amount_a: want, amount_b: amount, fee_rate_a: await this.feeRate(chain_a), fee_rate_b: await this.feeRate(chain_b), service_fee: null };
    this.swap({ op: "terms_check", terms });
    await this.checkFees(terms);
    const seed = randomHex(32), token = randomHex(32);
    const made = this.swap({ op: "seller_new", terms, seed, recv_a: this.script(receive), refund_b: this.script(refund), network: this.network });
    const { id } = await this.api("POST", "/api/listings", { terms, listing: made.listing, deposit_pubkey: made.deposit_pubkey, deposit_proof: made.deposit_proof, proof_v: made.proof_v, deposit_sats: made.deposit_sats,
      auth_hash: await sha256hex(token), email: email || undefined });
    // The server names the listing; the name is not trusted to be new (deep review, 2026-12-05):
    // one this browser already holds would have its keys written over.
    await this.newId(id);
    const rec = { id, role: "seller", created: this.clock(), token, terms, state: made.state, listing: made.listing, deposit_address: made.deposit_address, deposit_script: made.deposit_script,
      deposit_sats: made.deposit_sats, funded: false, email: email || undefined };
    return this.save(this.note(rec, "listed", "Send your coins to the deposit address to fund the listing."));
  }

  // The coins at a listing's deposit address. Anyone can send coins to an address, so a
  // stranger can bury a deposit under thousands of tiny ones: explorers then refuse to list
  // the address at all. The page therefore remembers its real coins (the largest confirmed
  // ones) each time it does get a list, and falls back to those when it cannot.
  async deposit(rec) {
    try {
      const coins = await this.chains[rec.terms.chain_b].utxos(rec.deposit_address);
      const kept = pick(coins.filter((u) => u.confirmed), Infinity, MAX_INPUTS);
      if (kept.length) rec.coins = kept;
      rec.deposit_read = true;
      return coins;
    } catch (e) {
      if (!rec.coins?.length) throw e;
      // The remembered coins: enough to lock from, but not the whole picture (a top-up on its way
      // is not among them), so what is missing is not worked out from them (review 43).
      rec.deposit_read = false;
      return rec.coins.map((u) => ({ ...u, confirmed: true }));
    }
  }

  async reject(rec, why) {
    await this.api("POST", `/api/listings/${rec.id}/reject`, {}, rec.token).catch((e) => { if (e.status !== 409) throw e; });
    return this.save(this.note(rec, "listed", `That buyer's request could not be used (${why}). The listing is open again.`));
  }

  sellerLock(rec) {
    const f = rec.finisher;
    return { chain: rec.terms.chain_b, txid: rec.lock_b_tx.txid, vout: rec.lock_b_vout, address: this.address(rec.lock_b_script), hex: rec.lock_b_tx.hex, script: f.lock_b_script, kt: f.kt, ks: f.ks, owner: f.ks };
  }

  // ---- a deposit a little short: the listing made again at the size it pays for (2026-12-05)
  //
  // Only for a listing that is not on the board (unfunded: nobody can be taking it), whose deposit
  // is all confirmed (no top-up on its way) and at most SHRINK_MAX short. The new listing is made
  // from the same deposit key with a fresh swap key and token (swap engine `seller_relist`),
  // its secrets saved in this record before anything is sent, so every step can be resumed: the
  // old listing is cancelled, the new one posted, its record written, and this one closed as
  // "relisted" (final: it offers no withdrawal, the coins back the new listing).
  shrinkPlan(rec, coins) {
    const { terms } = rec;
    if (coins.some((u) => !u.confirmed)) return null;
    const got = depositCoins(coins, rec.deposit_sats, terms.fee_rate_b);
    if (got.ok || !got.coins.length || got.sum < rec.deposit_sats * (1 - SHRINK_MAX)) return null;
    // What the coins there pay for: the deposit for one coin, less each further coin's input fee,
    // less the lock's own fee part (deposit_sats - amount_b, the same at the same fee rate).
    const oneCoin = got.sum - (depositNeed(rec.deposit_sats, terms.fee_rate_b, got.coins.length) - rec.deposit_sats);
    const amount_b = oneCoin - (rec.deposit_sats - terms.amount_b);
    if (!(amount_b > 0 && amount_b < terms.amount_b)) return null;
    const amount_a = Math.floor((terms.amount_a * amount_b) / terms.amount_b);
    const next = { ...terms, amount_a, amount_b };
    try { this.swap({ op: "terms_check", terms: next }); } catch { return null; }
    return next;
  }

  async shrink(rec) {
    const r = rec.relist;
    if (!r.posted) {
      // The old listing off first: the server lets a deposit back one listing at a time.
      await this.api("POST", `/api/listings/${rec.id}/cancel`, {}, rec.token).catch((e) => { if (e.status !== 409) throw e; });
      const l = await this.api("GET", `/api/listings/${rec.id}`);
      // Not off the board (a top-up confirmed meanwhile and someone took it, or the cancel did not
      // take): the new listing was never posted, so the old one still owns the deposit. The plan is
      // dropped and the old listing handled as before, a buyer's swap included (review 44, Kimi).
      if (!["cancelled", "expired"].includes(l.status)) {
        delete rec.relist;
        return this.save(this.note(rec, null, `Your listing is ${l.status}, so it was not made again at a smaller size.`));
      }
      let id;
      try {
        ({ id } = await this.api("POST", "/api/listings", { terms: r.terms, listing: r.made.listing, deposit_pubkey: r.made.deposit_pubkey, deposit_proof: r.made.deposit_proof, proof_v: r.made.proof_v, deposit_sats: r.made.deposit_sats,
          auth_hash: await sha256hex(r.token), email: rec.email }));
      } catch (e) {
        // Posted before, its answer lost: the deposit already backs our new listing (its swap key).
        const other = /already backs listing ([0-9a-f]{18})/.exec(e.message || "")?.[1];
        // Marked as the post's own answer, for `withdraw` to tell a refusal of the new listing
        // from a failure anywhere else on the way.
        if (!other) throw Object.assign(e, { relistPost: true });
        const o = await this.api("GET", `/api/listings/${other}`);
        if (o.listing?.ks !== r.made.listing.ks) throw e;
        id = other;
      }
      // Not trusted to be new: this record's own id, or another record's, would hide the deposit
      // behind a finished state (deep review, 2026-12-05).
      await this.newId(id);
      r.posted = id;
      await this.save(rec);
    }
    const next = { id: r.posted, role: "seller", created: this.clock(), token: r.token, terms: r.terms, state: r.made.state, listing: r.made.listing, deposit_address: rec.deposit_address,
      deposit_script: rec.deposit_script, deposit_sats: r.made.deposit_sats, funded: false, email: rec.email, coins: rec.coins, relisted_from: rec.id,
      // Made to fit the coins already there: nothing is missing, so no pay box asks for the whole
      // amount before the next read (review 46, Kimi).
      deposit_have: rec.deposit_have, deposit_missing: 0, deposit_full: true };
    if (!(await this.store.get(`swap/${next.id}`))) await this.save(this.note(next, "listed", `Made again from your deposit, which was ${rec.deposit_sats - r.made.deposit_sats} sats short: it now sells ${r.terms.amount_b} sats for ${r.terms.amount_a}, at the same price.`));
    rec.relisted_to = next.id;
    await this.save(this.note(rec, "relisted", `Your deposit was ${rec.deposit_sats - r.made.deposit_sats} sats short, so this listing was made again at the size it pays for, at the same price: see the new one.`));
    return this.store.get(`swap/${next.id}`);
  }

  async sellerStep(rec) {
    const { terms } = rec;
    const a = this.chains[terms.chain_a], b = this.chains[terms.chain_b];
    if (rec.phase === "listed" && rec.relist) return this.shrink(rec);
    if (rec.phase === "listed") {
      const coins = await this.deposit(rec);
      // Funded by the lock's own rule (chain.mjs depositCoins): each coin beyond the first pays
      // its own input fee, or the lock would come up short (2026-12-05).
      rec.funded = depositCoins(coins, rec.deposit_sats, terms.fee_rate_b).ok;
      // Everything at the deposit, confirmed or not: a deposit short of the amount (a wallet that
      // took its fee out of it, 2026-12-05) is told how much is missing, not just "waiting".
      if (rec.deposit_read) {
        const asIf = depositCoins(coins.map((u) => ({ ...u, confirmed: true })), rec.deposit_sats, terms.fee_rate_b);
        rec.deposit_have = coins.reduce((s, u) => s + u.value, 0);
        // A payment still confirming that, once confirmed, either funds the listing or leaves it
        // short by no more than the page makes good itself: nothing more is asked for meanwhile.
        rec.deposit_pending = coins.some((u) => !u.confirmed);
        rec.deposit_full = asIf.ok;
        rec.deposit_will_fit = rec.deposit_pending && (asIf.ok || asIf.sum >= rec.deposit_sats * (1 - SHRINK_MAX));
        rec.deposit_missing = rec.deposit_will_fit ? 0 : asIf.missing;
      }
      // Remembered for good: a deposit that was once there and is gone was spent, not missing.
      if (rec.funded) rec.was_funded = true;
      const l = await this.api("GET", `/api/listings/${rec.id}`);
      if (!rec.funded && rec.deposit_read && l.status === "unfunded") {
        const terms2 = this.shrinkPlan(rec, coins);
        if (terms2) {
          const made = this.swap({ op: "seller_relist", state: rec.state, terms: terms2, seed: randomHex(32), recv_a: rec.listing.recv_a, network: this.network });
          if (made.deposit_address !== rec.deposit_address) throw new Error("a listing made again must keep its deposit address");
          rec.relist = { terms: terms2, made, token: randomHex(32), posted: null };
          await this.save(rec);
          return this.shrink(rec);
        }
      }
      // When it ends if not enough arrives (the server's word; only while it waits).
      rec.unfunded_ends = l.status === "unfunded" ? l.unfunded_ends ?? null : null;
      if (l.status === "taken") return this.save(this.note(rec, "taken", "A buyer has paid. Checking their payment."));
      if (l.status === "cancelled" || l.status === "expired") return this.save(this.note(rec, l.status, `The listing is ${l.status}. If coins are still at its deposit address you can take them back.`));
      if (["locked", "done", "abandoned"].includes(l.status)) return this.save(this.note(rec, null, "The server shows this listing as already swapped, but this browser has no record of it. Restore your latest backup or safety file."));
      const amt = (sats) => `${(sats / 1e8).toFixed(8).replace(/0+$/, "").replace(/\.$/, "")} ${terms.chain_b === "btc" ? "SPM" : "XBT"}`;
      return this.save(this.note(rec, null, rec.funded ? "Funded and on the board. Waiting for a buyer."
        : !rec.deposit_have ? `Waiting for ${amt(rec.deposit_sats)} at the deposit address.`
        : rec.deposit_pending && rec.deposit_will_fit && !rec.deposit_full
          ? "Your payment is on its way. Once it confirms, the listing goes on the board, made a little smaller if it is still short, at the same price. There is nothing more to send."
        : rec.deposit_missing === 0 ? "The full amount has arrived. It goes on the board at 1 confirmation."
        : `${amt(rec.deposit_have)} has arrived; ${amt(rec.deposit_missing)} more is needed (a second payment costs a little extra to spend). Send at least ${amt(rec.deposit_missing)} to the same address, with your wallet's fee on top.`));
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
      // The payout to this seller is signed at the listing's fee rate. If fees have run far
      // above it, wait for them to come back down: the buyer's lock has many hours left, and
      // the check above ends the wait when it does not.
      if (terms.fee_rate_a * 2 < await a.feeRate()) return this.save(this.note(rec, null, "Mining fees are far above what this listing was priced for. Waiting for them to fall before locking your coins."));
      // Every confirmed coin worth spending goes into the lock, largest first, with the change
      // to the refund address: nothing is left at the deposit address for a second lock to
      // spend. Dust that others sent is left alone.
      const coins = depositCoins(await this.deposit(rec), rec.deposit_sats, rec.terms.fee_rate_b).coins;
      let visit;
      try {
        visit = this.swap({ op: "seller_lock", state: rec.state, take: sw.take, utxos: coins, now });
      } catch (e) {
        // A deposit that was there and is gone was most likely spent by this same listing's
        // lock, made in another browser or before a backup was restored. Topping it up would
        // let this page lock a second time for one buyer, so the page says so and stops.
        if (/Short|NoCoins/.test(e.message)) {
          return this.save(this.note(rec, null, rec.funded || rec.was_funded
            ? "The deposit for this listing has already been spent. If you opened this listing in another browser, or restored an older backup, the swap is running there: continue in that browser or restore your latest backup. Do not send more coins to this address."
            : "The deposit does not cover the listing. Top it up to continue."));
        }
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
      const seen = await b.tx(rec.lock_b_tx.txid);
      if (!seen) {
        // Not published yet. A lock that would be nearly expired is not published at all.
        if ((await this.now()) + CLAIM_MARGIN > rec.refund_time) return this.save(this.note(rec, "expired", "The lock was never published and its time has run out. Nothing left your deposit address; you can take it back."));
        const sent = await b.broadcast(rec.lock_b_tx.hex);
        return this.save(this.note(rec, null, sent.accepted ? "Your lock has been sent; waiting for the explorers to show it." : `Could not publish the lock yet: ${sent.errors[0] || "no explorer answered"}`));
      }
      await this.save(this.note(rec, "locked", "Your coins are locked for the buyer."));
    }
    if (rec.phase === "locked") {
      // The server is told (again, until it has it): its watchtower then works for this seller too.
      if (!rec.reported) {
        try {
          await this.api("POST", `/api/listings/${rec.id}/locked`, { locked: rec.locked, finisher: rec.finisher, refund_b_tx: rec.refund_tx }, rec.token);
          rec.reported = true;
          delete rec.report_error;
        } catch (e) {
          // Refused as "already": true only if what the server holds is this very lock.
          const sw = e.status === 409 ? await this.api("GET", `/api/listings/${rec.id}/swap`, null, rec.token).catch(() => null) : null;
          rec.reported = sw?.lock_b_txid === rec.lock_b_tx.txid;
          if (rec.reported) delete rec.report_error; else rec.report_error = e.message;
        }
      }
      // The lock is sent again while it is unconfirmed, and also when it is nowhere to be seen
      // (dropped from every mempool), as long as the buyer would still have time to collect.
      const lock = await b.tx(rec.lock_b_tx.txid).catch(() => null);
      if (!lock?.confirmations && (await this.now()) + CLAIM_MARGIN <= rec.refund_time) await b.broadcast(rec.lock_b_tx.hex);
      const until = new Date(rec.pay_deadline * 1000 - 6 * 3600_000).toLocaleString();
      const spent = await lockSpends(b, this.swap, this.sellerLock(rec));
      if (spent.claim) {
        const ladder = this.swap({ op: "finish", finisher: rec.finisher, seen: spent.claim.hex }).claim_a_txs;
        const now = await this.now();
        rec.payout_first_sent ||= now;
        const paid = await payOut(a, ladder, { firstSent: rec.payout_first_sent, now, refundTime: rec.pay_deadline });
        rec.payout_txid = paid.txid;
        if (paid.confirmations >= SETTLED) return this.save(this.note(rec, "done", "Done. You have been paid."));
        return this.save(this.note(rec, null, `The buyer has collected. Your payment is on its way (${paid.confirmations} of ${SETTLED} confirmations). Keep this page open, or look in again before ${until}.`));
      }
      if (spent.refund?.confirmations >= SETTLED) return this.save(this.note(rec, "refunded", "The buyer did not collect. Your coins are back at your refund address."));
      // A lock that never confirmed was voided by sweeping its coins back (below): once that sweep
      // is buried the lock can never confirm, and the record ends.
      if (rec.void_txid) {
        const v = await b.tx(rec.void_txid).catch(() => null);
        // (The sweep spends the lock's own inputs, so both cannot be in the chain; a lock or a
        // claim that is seen still comes first.)
        if (v?.confirmations >= SETTLED && !lock?.confirmations && !spent.claim) return this.save(this.note(rec, "expired", "Your lock never confirmed. Your deposit is back at your refund address."));
      }
      if ((await b.tip()).mediantime > rec.refund_time) {
        // The lock itself is not on chain, by the explorers' agreement (a read that fails is not
        // that): its refund has nothing to spend (deep review, 2026-12-05: the page went on saying
        // "your refund has been sent" for good, with the coins still at the deposit address and no
        // way to them). The coins the lock would have spent are swept to the refund address
        // instead, which also makes sure the lock can never confirm late.
        let absent = false;
        try { absent = !lock && (await b.tx(rec.lock_b_tx.txid)) === null; } catch { absent = false; }
        if (absent && !spent.refund) {
          // Exactly the coins the lock spends, all of them still unspent at the deposit (review
          // 59): a sweep of other coins there would prove nothing about the lock.
          const spends = inputsOf(rec.lock_b_tx.hex).map(([txid, vout]) => `${txid}:${vout}`);
          const here = await this.deposit(rec);
          const coins = here.filter((u) => u.confirmed && spends.includes(`${u.txid}:${u.vout}`));
          if (spends.length && coins.length === spends.length) {
            const back = this.swap({ op: "seller_withdraw", state: rec.state, utxos: coins });
            const out = await b.broadcast(back.hex);
            if (out.accepted) rec.void_txid = back.txid;
            return this.save(this.note(rec, null, out.accepted ? "Your lock never confirmed, so the buyer could not collect. Your deposit is on its way back to your refund address." : `Your lock never confirmed. Could not send your deposit back yet: ${out.errors[0] || "no explorer answered"}.`));
          }
        }
        const sent = await b.broadcast(rec.refund_tx);
        return this.save(this.note(rec, null, sent.accepted || spent.refund ? "The buyer did not collect in time. Your refund has been sent and is confirming." : `The buyer did not collect in time. Your refund is due; could not publish it yet (${sent.errors[0] || "no explorer answered"}).`));
      }
      return this.save(this.note(rec, null, `Your coins are locked for the buyer${rec.reported ? "" : " (the server has not confirmed it knows yet)"}. When they collect, LazSwap's server sends your payment, and so does this page whenever it is open. Look in again before ${until} to be sure you were paid.`));
    }
    return rec;
  }

  // Takes the coins at a listing's deposit address back to the seller's refund address. Works
  // whatever became of the listing, except while the coins are promised to a buyer.
  async withdraw(rec) {
    if (["taken", "locking", "locked"].includes(rec.phase)) throw new Error("a buyer has paid for this listing: it cannot be withdrawn now");
    // A smaller listing was planned and never posted (deep review, 2026-12-05): one more try, and if
    // the server refuses it for good the plan is dropped and the deposit comes back, rather than
    // the coins sitting behind a listing that does not exist. A server that cannot be reached
    // settles nothing: the listing may have been made with its answer lost.
    if (rec.relist && !rec.relist.posted && rec.phase !== "relisted") {
      try {
        await this.shrink(rec);
      } catch (e) {
        // The plan is dropped only on proof (review 56, both reviewers): the new listing's post
        // itself was refused in a way that says nothing was made (bad request, not allowed, too
        // many), and the old listing is off the board. Anything else settles nothing and is tried
        // again: no answer, a server fault (the listing may have been stored before it), and the
        // answers that mean another post of this proof is still being written or its key is held.
        const refused = e.relistPost === true && [400, 403, 429].includes(e.status);
        if (!refused) throw new Error("the smaller listing is not settled yet (the server could not say it was not made): try again in a little while");
        const old = await this.api("GET", `/api/listings/${rec.id}`);
        if (!["cancelled", "expired"].includes(old.status)) throw new Error(`the listing is ${old.status} right now: try again in a little while`);
        const kept = (await this.store.get(`swap/${rec.id}`)) || rec;
        delete kept.relist;
        if (kept.phase === "listed") kept.phase = "cancelled";
        await this.save(this.note(kept, null, "The smaller listing could not be made. Taking the deposit back instead."));
      }
      rec = (await this.store.get(`swap/${rec.id}`)) || rec;
      if (["taken", "locking", "locked"].includes(rec.phase)) throw new Error("a buyer has paid for this listing: it cannot be withdrawn now");
    }
    // Its coins back the listing it was made again as: that one is the one to cancel.
    if (rec.phase === "relisted" || rec.relist) throw new Error("this listing was made again at the size of its deposit: use the new one in My swaps");
    if (rec.phase === "listed") {
      // The server is asked to take the listing off first, so that nobody pays for it meanwhile.
      // If the server cannot be reached at all, nobody can take the listing either.
      let reached = true;
      await this.api("POST", `/api/listings/${rec.id}/cancel`, {}, rec.token).catch((e) => { if (e.status === undefined) reached = false; else if (e.status !== 409) throw e; });
      if (reached) {
        const l = await this.api("GET", `/api/listings/${rec.id}`);
        if (!["cancelled", "expired"].includes(l.status)) throw new Error(`the listing is ${l.status} right now (someone may be paying for it): try again in a little while`);
      }
      rec.phase = "cancelled";
      await this.save(rec);
    }
    // The largest coins, at most MAX_INPUTS in one transaction. Coins too small to be worth
    // their own fee are left where they are.
    const coins = pick(await this.deposit(rec), Infinity, MAX_INPUTS);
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

  // Declines the buyer who has paid for this listing, by signing their payment straight back to
  // them; the listing then opens again. The seller's state, which now remembers that payment and
  // will never lock for it, is saved before the signature leaves this page.
  async decline(rec) {
    if (rec.phase !== "taken") throw new Error("only a buyer who has paid and is waiting can be declined");
    const sw = await this.api("GET", `/api/listings/${rec.id}/swap`, null, rec.token);
    if (sw.status !== "taken") throw new Error(`the listing is ${sw.status}`);
    const made = this.swap({ op: "seller_decline", state: rec.state, take: sw.take });
    rec.state = made.state;
    await this.save(this.note(rec, null, "Declining the buyer: their payment is being signed back to them."));
    await this.api("POST", `/api/listings/${rec.id}/decline`, { cancel_sig: made.cancel_sig }, rec.token);
    return this.save(this.note(rec, "listed", "The buyer was declined and their payment signed back to them. The listing is open again."));
  }

  // ---- the taker

  // Holds a listing and makes the address to pay. `receive` is an address on the listing's
  // coin's chain, `refund` one on the chain the taker pays from.
  // `lockHours` is how long the payment stays locked if the seller never answers (22 to 48).
  async take(listing, { receive, refund, email, lockHours }) {
    // One record per listing: a second take must never write over the keys of a first.
    if (await this.store.get(`swap/${listing.id}`)) throw new Error("this browser already has a swap for this listing: see My swaps");
    const { terms } = listing;
    this.swap({ op: "terms_check", terms });
    if (terms.service_fee) throw new Error("this listing carries a fee: not taken");
    await this.checkFees(terms);
    // The board's word is checked here: the deposit address is the one whose key signed the
    // listing, and the coins are there, confirmed.
    // A proof of the second form signs the terms too: checked against the very terms being taken,
    // so the board cannot show amounts the seller never offered (deep review, 2026-12-05).
    const proven = this.swap({ op: "listing_check", listing: listing.listing, deposit_pubkey: listing.deposit_pubkey, deposit_proof: listing.deposit_proof, terms: listing.proof_v === 2 ? terms : undefined }).deposit_script;
    const funded = depositCoins(await this.chains[terms.chain_b].utxos(this.address(proven)), listing.deposit_sats, terms.fee_rate_b).ok;
    if (!funded || listing.deposit_sats < terms.amount_b) throw new Error("this listing is not funded");
    const [receiveScript, refundScript, now] = [this.script(receive), this.script(refund), await this.now()];
    const seed = randomHex(32), token = randomHex(32);
    const held = await this.api("POST", `/api/listings/${listing.id}/reserve`, { auth_hash: await sha256hex(token) });
    const made = this.swap({ op: "taker_new", terms, seed, listing: listing.listing, recv_b: receiveScript, refund_a: refundScript, now, network: this.network, lock_secs: lockHours ? Math.round(lockHours * 3600) : undefined });
    // Saved before the address is shown: the key to the refund is in `state`.
    const rec = { id: listing.id, role: "taker", created: this.clock(), token, terms, state: made.state, lock_a_address: made.lock_a_address, lock_a_script: made.lock_a_script, amount: made.amount,
      lock_a_witness_script: made.lock_a_witness_script, kt: made.kt, ks: made.ks, refund_time: this.swap({ op: "taker_take_time", state: made.state }).refund_a_time, reserved_until: held.reserved_until, email: email || undefined };
    return this.save(this.note(rec, "pay", `Send exactly ${made.amount} sats to the address shown.`));
  }

  takerLockA(rec) {
    return { chain: rec.terms.chain_a, txid: rec.lock_a_txid, vout: rec.lock_a_vout, address: rec.lock_a_address, hex: rec.lock_a_hex, script: rec.lock_a_witness_script, kt: rec.kt, ks: rec.ks, owner: rec.kt };
  }

  // The taker's way out, whenever it is due: its refund. Returns the record when it had
  // something to say, null when the refund is not due yet.
  async takerRefund(rec) {
    if (!rec.refund_tx || !rec.lock_a_txid) return null;
    const a = this.chains[rec.terms.chain_a];
    const spent = await lockSpends(a, this.swap, this.takerLockA(rec));
    if (spent.refund?.confirmations >= SETTLED) return this.save(this.note(rec, "refunded", "Your payment has been returned."));
    // Both keys spend lock A in two cases: the seller's payout, and the cancel that this page
    // made itself from a seller's decline. Only this page can make the cancel, so it knows its id.
    const cancelled = spent.claim && spent.claim.txid === rec.cancel_txid;
    if (cancelled && spent.claim.confirmations >= SETTLED) return this.save(this.note(rec, "refunded", "The seller declined and your payment has come back."));
    if (cancelled) return this.save(this.note(rec, "cancelling", `The seller declined. Your payment is on its way back (${spent.claim.confirmations} of ${SETTLED} confirmations).`));
    if (spent.claim?.confirmations >= SETTLED) return this.save(this.note(rec, "done", "Your payment was paid out to the seller."));
    if (spent.claim) return this.save(this.note(rec, null, "Your payment is being paid out to the seller."));
    if ((await a.tip()).mediantime <= rec.refund_time) return null;
    const sent = await a.broadcast(rec.refund_tx);
    for (const hex of Object.values(rec.extra_refunds || {})) await a.broadcast(hex).catch(() => {});
    return this.save(this.note(rec, null, sent.accepted || spent.refund ? "Your refund has been sent and is confirming." : `Your refund is due; could not publish it yet (${sent.errors[0] || "no explorer answered"}).`));
  }

  // The same verdict has to come several times in a row before a swap is given up on: one
  // odd reply from the server is not the end of it.
  async lost(rec, text, votes = 1) {
    rec.lost_votes = (rec.lost_votes || 0) + 1;
    if (rec.lost_votes < votes) return this.save(this.note(rec, null, "Checking with the server again."));
    // The refund is left with the server's watchtower too, if it will have it.
    if (rec.refund_tx && !rec.refund_left) {
      rec.refund_left = await this.api("POST", "/api/refunds", { chain: rec.terms.chain_a, lock_txid: rec.lock_a_txid, script: rec.lock_a_witness_script, kt: rec.kt, ks: rec.ks, refund_tx: rec.refund_tx }).then(() => true, () => false);
    }
    const when = new Date((rec.refund_time + 3600) * 1000).toLocaleString();
    const who = rec.refund_left ? "this page and LazSwap's server both send it" : "this page sends it when it is open at that time (keep your backup: the server does not hold this refund)";
    return this.save(this.note(rec, "lost", `${text} Your payment comes back to your refund address after ${when}; ${who}.`));
  }

  async takerStep(rec) {
    const { terms } = rec;
    const a = this.chains[terms.chain_a], b = this.chains[terms.chain_b];

    if (rec.phase === "pay") {
      const coins = await a.utxos(rec.lock_a_address);
      // Only a payment of exactly the agreed amount is the swap's. Anything else at the address
      // (a second payment, a wrong amount) gets a refund of its own, kept for later.
      const exact = coins.filter((u) => u.value === rec.amount);
      const chosen = exact.find((u) => u.confirmed) || exact[0];
      for (const u of coins.filter((c) => c.confirmed && c !== chosen && c.value > 2000)) {
        const key = `${u.txid}:${u.vout}`;
        if (rec.extra_refunds?.[key]) continue;
        const tx = await a.tx(u.txid).catch(() => null);
        try { (rec.extra_refunds ||= {})[key] = this.swap({ op: "taker_refund", state: rec.state, lock_a_tx: tx.hex }).refund_a_tx.hex; } catch { /* cannot be refunded by this page */ }
      }
      if (!chosen) {
        const stray = coins.filter((u) => u.confirmed && rec.extra_refunds?.[`${u.txid}:${u.vout}`])[0];
        if (stray) {
          const tx = await a.tx(stray.txid);
          Object.assign(rec, { lock_a_txid: stray.txid, lock_a_vout: stray.vout, lock_a_hex: tx.hex, refund_tx: rec.extra_refunds[`${stray.txid}:${stray.vout}`] });
          return this.lost(rec, `A payment of ${stray.value} sats arrived, not ${rec.amount}. It cannot be used for the swap.`);
        }
        if (this.clock() > rec.reserved_until) return this.save(this.note(rec, null, "The hold on this listing has run out. If you have not paid, do not pay now."));
        return this.save(this.note(rec, null, `Waiting for your payment of ${rec.amount} sats.`));
      }
      // Seen. The hold is kept alive while the payment waits for a block.
      if (rec.reserved_until - this.clock() < 15 * 60) {
        const held = await this.api("POST", `/api/listings/${rec.id}/reserve`, { auth_hash: await sha256hex(rec.token) }).catch(() => null);
        if (held) rec.reserved_until = held.reserved_until;
      }
      // The take is signed for a confirmed payment only: an unconfirmed one can still be replaced.
      const seen = chosen.confirmed ? await a.tx(chosen.txid) : null;
      // Shown with a link as soon as it is in a mempool (Mike, first live swap).
      rec.pay_seen_txid = chosen.txid;
      if (!seen?.confirmations) return this.save(this.note(rec, null, "Payment seen on chain. Waiting for its first confirmation. Keep this page open."));
      Object.assign(rec, { lock_a_txid: chosen.txid, lock_a_vout: chosen.vout, lock_a_hex: seen.hex });
      // The refund is made and kept first.
      rec.refund_tx = this.swap({ op: "taker_refund", state: rec.state, lock_a_tx: seen.hex }).refund_a_tx.hex;
      // Coins from before the chains split exist on both: this payment can then be copied to
      // the other chain by anyone. Copied already, or paid from coins the other chain also has
      // (Mike, 2026-12-04: replay protection).
      // A failed read is not an answer: the check waits for one (review 18b).
      const there = this.chains[OTHER[terms.chain_a]];
      let twin = false;
      try {
        twin = await replayable(there, chosen.txid, seen.hex);
      } catch (e) {
        return this.save(this.note(rec, null, `Payment confirmed. Checking that it cannot be copied to the ${OTHER[terms.chain_a] === "btc" ? "SPM" : "XBT"} chain (${e.message}); trying again.`));
      }
      rec.twin = twin;
      if (twin) {
        // Its copy's refund is signed now, from the payment itself, and kept: the copy may be put
        // on the other chain at any time, even long after the swap (review 19, R19-3).
        const made = this.swap({ op: "taker_refund_twin", state: rec.state, lock_a_tx: seen.hex }).refund_a_tx;
        (rec.twin_refunds ||= {})[`${chosen.txid}:${chosen.vout}`] = { txid: made.txid, hex: made.hex, value: chosen.value, copy: true, done: false, to: "recv" };
        // A Bitcoin payment's collection by the seller is valid on XBT too: the seller could take
        // the copy as well. Such a swap stops here, and both copies come back at the refund time.
        if (terms.chain_a === "btc") {
          await this.save(rec);
          return this.lost(rec, "Your payment was made from coins that also exist on the XBT chain, so it can be copied there, and so could the seller's collection. To keep both copies yours, this swap stops here and is not passed to the seller.");
        }
      }
      rec.take = this.swap({ op: "taker_take", state: rec.state, lock_a_tx: seen.hex }).take;
      await this.save(this.note(rec, "paid", "Payment confirmed. Telling the seller."));
    }
    // From the moment the payment is confirmed until the secret is shown, the refund comes
    // first: once it is due it is sent, whatever the server or the seller is saying. No answer
    // from anyone, however odd or however often repeated, can keep this page from it.
    if (rec.phase === "paid" || rec.phase === "taken") {
      const due = await this.takerRefund(rec);
      if (due) return due;
    }
    // The seller declined and this page holds the cancel: it is sent until it is buried. The
    // timed refund still stands behind it.
    if (rec.phase === "cancelling") {
      const sent = await a.broadcast(rec.cancel_tx);
      const back = await this.takerRefund(rec);
      if (back) return back;
      return this.save(this.note(rec, null, sent.accepted ? "The seller declined. Your payment is on its way back." : `The seller declined; could not send your payment back yet (${sent.errors[0] || "no explorer answered"}).`));
    }
    if (rec.phase === "paid") {
      try {
        await this.api("POST", `/api/listings/${rec.id}/take`, { take: rec.take, refund_a_tx: rec.refund_tx, auth_hash: await sha256hex(rec.token), email: rec.email });
      } catch (e) {
        if (e.status === 409) {
          // Taken already: by this page in an earlier try, or by someone else.
          const ours = await this.api("GET", `/api/listings/${rec.id}/swap`, null, rec.token).then(() => true, (x) => (x.status === 403 || x.status === 404 ? false : null));
          if (ours === false) return this.lost(rec, "Someone else took this listing first, or it was withdrawn.", 3);
          if (ours === null) return this.save(this.note(rec, null, "Waiting for the server."));
        } else if (e.status === 400) {
          return this.lost(rec, `The server could not accept this payment for the listing (${e.message}).`, 3);
        } else {
          return this.save(this.note(rec, null, `Payment confirmed. Waiting to tell the seller (${e.message}).`));
        }
      }
      rec.lost_votes = 0;
      rec.refund_left = true; // an accepted take leaves the refund with the server
      await this.save(this.note(rec, "taken", "The seller has been told. Waiting for them to lock their coins."));
    }
    if (rec.phase === "taken") {
      let sw;
      try { sw = await this.api("GET", `/api/listings/${rec.id}/swap`, null, rec.token); } catch (e) {
        if (e.status === 403 || e.status === 404) return this.lost(rec, "The seller turned this request down.", 3);
        return this.save(this.note(rec, null, `Waiting for the server (${e.message}).`));
      }
      if (sw.status === "declined" && sw.cancel_sig) {
        // The seller signed the payment straight back. The cancel is made and kept before it is
        // sent; the timed refund stays as it was, in case the cancel never confirms.
        let cancel;
        try { cancel = this.swap({ op: "taker_cancel", state: rec.state, lock_a_tx: rec.lock_a_hex, cancel_sig: sw.cancel_sig }); } catch (e) { return this.lost(rec, `The seller declined, but their signature did not check out (${e.message}).`, 3); }
        Object.assign(rec, { cancel_tx: cancel.hex, cancel_txid: cancel.txid, lost_votes: 0 });
        await this.save(this.note(rec, "cancelling", "The seller declined. Sending your payment back now."));
        return this.takerStep(rec);
      }
      if (!sw.locked) { rec.lost_votes = 0; return this.save(this.note(rec, null, `Waiting for the seller to answer. If they never do, your payment comes back after ${new Date((rec.refund_time + 3600) * 1000).toLocaleString()}.`)); }
      let lockB;
      try { lockB = this.swap({ op: "tx_of", tx: sw.locked.lock_b_tx }); } catch { return this.lost(rec, "The seller's answer could not be read.", 3); }
      rec.lost_votes = 0;
      const seen = await b.tx(lockB.txid);
      const need = this.confirmations[terms.chain_b];
      rec.lock_b_txid = lockB.txid;
      if (!seen) return this.save(this.note(rec, null, "The seller has sent their lock. It is not on chain yet."));
      if (seen.confirmations < need) return this.save(this.note(rec, null, `The seller's lock is confirming: ${seen.confirmations} of ${need}. This page collects your coins by itself once it is confirmed; there is nothing to press. Keep it open.`));
      // Collecting shows the secret, so it is done only on a lock that checks out, in good time.
      let made;
      try { made = this.swap({ op: "taker_claim", state: rec.state, locked: sw.locked, now: await this.now() }); } catch (e) {
        if (permanent(e)) return this.lost(rec, /TooLate/.test(e.message) ? "The seller's lock is too close to running out to collect safely." : `The seller's lock did not check out (${e.message}).`);
        throw e;
      }
      const spk = this.swap({ op: "p2wsh", script: made.lock_b_witness_script }).script;
      Object.assign(rec, { claim_tx: made.claim_b_tx, claim_txs: made.claim_b_txs, refund_b_time: sw.locked.refund_b_time, claim_sent: false,
        lock_b: { chain: terms.chain_b, txid: lockB.txid, vout: this.swap({ op: "find_output", tx: lockB.hex, script: spk }).vout, address: this.address(spk), hex: lockB.hex, script: made.lock_b_witness_script, kt: rec.kt, ks: rec.ks, owner: rec.ks } });
      await this.save(this.note(rec, "claiming", "The seller's lock is confirmed. Collecting your coins now."));
    }
    if (rec.phase === "claiming") {
      // The claim exists at several fees (the agreed one first). Any of them confirmed is the claim.
      const ladder = rec.claim_txs?.length ? rec.claim_txs : [rec.claim_tx];
      const known = (await Promise.all(ladder.map((c) => b.tx(c.txid).catch(() => null)))).filter(Boolean);
      const seen = known.sort((x, y) => y.confirmations - x.confirmations)[0] || null;
      // The version that is on chain, and what it pays: shown on the card, so that a wallet
      // that briefly lists two versions of a sped-up collection is not taken for two payments
      // (Mike, first live swap: River showed both).
      if (seen) {
        const live = ladder.find((c) => c.txid === seen.txid);
        Object.assign(rec, { claim_live_txid: seen.txid, claim_live_sats: live ? paidBy(live.hex) : rec.claim_live_sats, claim_live_step: ladder.indexOf(live) });
      }
      if (seen?.confirmations >= SETTLED) return this.save(this.note(rec, "done", "Done. Your coins have arrived."));
      const spent = await lockSpends(b, this.swap, rec.lock_b);
      // The seller's own refund, buried: the coins are gone back. Nothing else ends this phase.
      if (spent.refund?.confirmations >= SETTLED && !spent.claim) return this.lost(rec, "The seller took their coins back before you collected.");
      // `claim_out`: a claim has reached someone, so the secret is out. Known from an explorer
      // that took one, or from any explorer showing one. What a failed send's answer was proves
      // nothing either way (review 58: an error can follow a delivery, and no answer can mean the
      // bytes never left this browser), so the chain is asked instead: a version that reached an
      // explorer's node is shown by that explorer, and one sighting is enough. Records from before
      // this flag that had already sent count as out.
      if ((rec.claim_sent && rec.claim_out === undefined) || seen) rec.claim_out = true;
      if (!rec.claim_out && rec.claim_sent) {
        const glimpsed = await Promise.all(ladder.map((c) => b.anySees(c.txid).catch(() => false)));
        if (glimpsed.some(Boolean)) rec.claim_out = true;
      }
      if (!rec.claim_out) {
        // Before the secret is shown for the first time: the lock must not be on its way back,
        // and time must remain. The same holds for as long as no claim can have reached anyone
        // (deep review, 2026-12-05: the mark was set before the first send, so a page whose
        // every send had failed, opened again after the seller's refund time, still published
        // the claim, showing the secret for a lock already going back).
        if (spent.refund) return this.lost(rec, "The seller is taking their coins back.");
        const first = await this.now();
        if (first + CLAIM_MARGIN > rec.refund_b_time) return this.lost(rec, "Too little time is left to collect safely.");
        if (!rec.claim_sent) {
          rec.claim_sent = true;
          rec.claim_out = false;
          rec.claim_first_sent = first;
          await this.save(rec);
        }
      }
      // Once sent, the claim is pushed until it is buried: the secret is out, and stopping
      // could only help the other side. Unconfirmed after half an hour it is replaced by the
      // next fee up, and with under two hours left the highest goes out at once. (A clock this
      // page cannot check does not stop it: the device's own time will do for that.)
      if (seen?.confirmations) return this.save(this.note(rec, null, `Your coins are on their way (${seen.confirmations} of ${SETTLED} confirmations).`));
      const now = await this.now().catch(() => this.clock());
      const out = await payOut(b, ladder, { firstSent: rec.claim_first_sent ?? now, now, refundTime: rec.refund_b_time, after: CLAIM_BUMP_AFTER, allBefore: CLAIM_BUMP_ALL_BEFORE });
      rec.claim_first_sent ??= now;
      rec.claim_step = out.step;
      // Out for certain once an explorer has taken a version; otherwise asked of the chain next time.
      if (seen || out.sent?.accepted > 0) rec.claim_out = true;
      const sent = out.sent || { accepted: 1, errors: [] };
      return this.save(this.note(rec, null, seen ? `Your coins are on their way (${seen.confirmations} of ${SETTLED} confirmations).` : sent.accepted ? "Your coins are on their way." : `Could not publish yet: ${sent.errors[0] || "no explorer answered"}. Keep this page open.`));
    }
    if (rec.phase === "lost") return (await this.takerRefund(rec)) || rec;
    return rec;
  }

  async step(rec) {
    const out = rec.role === "seller" ? this.sellerStep(rec) : this.takerStep(rec);
    const now = await out;
    return (now && (await this.twinStep(now))) || now;
  }

  // Payments to the buyer's lock address, on its own chain, that are not the swap's payment: a
  // second payment, one sent after a wrong amount, a replaced version that confirmed as well. Each
  // gets its own signed refund and is sent back from the refund time on, whatever became of the
  // swap itself, finished ones included (deep review, 2026-12-05: such coins were signed for only
  // while waiting for the payment, and sent back only if the swap's own payment was refunded).
  // Looks for new ones until a week after the refund time, or when asked (`force`).
  async strayStep(rec, { force = false } = {}) {
    if (rec.role !== "taker" || !rec.lock_a_address || !rec.refund_time || !rec.state || rec.phase === "pay") return null;
    const pending = Object.keys(rec.extra_refunds || {}).filter((k) => !rec.extra_done?.[k]);
    const scan = force || this.clock() <= rec.refund_time + 7 * 86400;
    if (!scan && !pending.length) return null;
    const a = this.chains[rec.terms.chain_a];
    const coins = await a.utxos(rec.lock_a_address);
    const own = `${rec.lock_a_txid}:${rec.lock_a_vout}`;
    let changed = false;
    if (scan) {
      for (const u of coins.filter((c) => c.confirmed && c.value > 2000)) {
        const key = `${u.txid}:${u.vout}`;
        if (key === own || rec.extra_refunds?.[key]) continue;
        const tx = await a.tx(u.txid).catch(() => null);
        if (!tx) continue;
        try { (rec.extra_refunds ||= {})[key] = this.swap({ op: "taker_refund", state: rec.state, lock_a_tx: tx.hex }).refund_a_tx.hex; changed = true; } catch { /* cannot be refunded by this page */ }
      }
    }
    const still = new Set(coins.map((u) => `${u.txid}:${u.vout}`));
    const due = (await a.tip()).mediantime > rec.refund_time;
    for (const [key, hex] of Object.entries(rec.extra_refunds || {})) {
      if (key === own || rec.extra_done?.[key]) continue;
      // Gone from the address: spent, by this refund. Nothing more to send.
      if (!still.has(key)) { (rec.extra_done ||= {})[key] = true; changed = true; continue; }
      if (due) await a.broadcast(hex).catch(() => {});
    }
    const waiting = Object.keys(rec.extra_refunds || {}).filter((k) => k !== own && !rec.extra_done?.[k]).length;
    if ((rec.extra_waiting || 0) !== waiting) { rec.extra_waiting = waiting; changed = true; }
    return changed ? this.save(rec) : null;
  }

  // Any coin at the swap's payment address on the OTHER chain comes back to the refund script:
  // a copy of the payment (replay), or a payment made with the wrong wallet (the addresses look
  // the same, and a QR code can be scanned by either). Each gets a refund signed that chain's
  // way, sent there from the refund time until buried. Runs in every phase, done included, and
  // keeps looking for a week after the refund time (Mike, 2026-12-04; review 18b).
  // `force`: look now whatever the window (the "Look for coins sent here by mistake" button).
  async twinStep(rec, { force = false } = {}) {
    if (rec.role === "seller") return this.depositTwinStep(rec, { force });
    if (rec.role !== "taker" || !rec.lock_a_address || !rec.refund_time || !rec.state) return null;
    // Its own chain first: payments to the lock address that are not the swap's.
    try { await this.strayStep(rec, { force }); } catch { /* looked at again next time */ }
    const open = Object.values(rec.twin_refunds || {}).some((r) => !r.done);
    // After the window only the refunds already made are sent (a copy can appear at any time:
    // its refund was signed when the payment was seen); scanning for new coins needs `force`.
    const scan = force || this.clock() <= rec.refund_time + 7 * 86400;
    if (!scan && !open) return null;
    const there = this.chains[OTHER[rec.terms.chain_a]];
    let changed = false;
    let listed = null;
    if (scan) listed = force ? await there.utxos(rec.lock_a_address) : await there.utxos(rec.lock_a_address).catch(() => null);
    for (const u of listed || []) {
      const key = `${u.txid}:${u.vout}`;
      if (rec.twin_refunds?.[key]) continue;
      const tx = await there.tx(u.txid).catch(() => null);
      if (!tx) continue;
      let made;
      try { made = this.swap({ op: "taker_refund_twin", state: rec.state, lock_a_tx: tx.hex }).refund_a_tx; } catch { continue; }
      (rec.twin_refunds ||= {})[key] = { txid: made.txid, hex: made.hex, value: u.value, copy: u.txid === rec.lock_a_txid, done: false, to: "recv" };
      changed = true;
    }
    const due = ((await there.tip().catch(() => null))?.mediantime || 0) > rec.refund_time;
    for (const r of Object.values(rec.twin_refunds || {})) {
      if (r.done) continue;
      const seen = await there.tx(r.txid).catch(() => null);
      if (seen?.confirmations >= SETTLED) { r.done = true; changed = true; continue; }
      if (due) await there.broadcast(r.hex).catch(() => null);
    }
    return changed ? this.save(rec) : null;
  }

  // A seller's deposit address on the OTHER chain: coins sent there with the wrong wallet (the
  // addresses look the same) are swept back to the seller's refund script, signed that chain's
  // way, at once — a deposit has no time lock (review 19, R19-2). While the listing lives and a
  // week after, or on demand.
  async depositTwinStep(rec, { force = false } = {}) {
    if (!rec.deposit_address || !rec.state) return null;
    const open = Object.values(rec.deposit_twins || {}).some((r) => !r.done);
    const scan = force || !FINAL.includes(rec.phase) || this.clock() <= (rec.updated || 0) + 7 * 86400;
    if (!scan && !open) return null;
    const oc = OTHER[rec.terms.chain_b], there = this.chains[oc];
    let changed = false;
    let fresh = [];
    // An explorer failure is retried by the timer; the button (`force`) reports it.
    const read = (chain) => (force ? chain.utxos(rec.deposit_address) : chain.utxos(rec.deposit_address).catch(() => null));
    if (scan) {
      const found = (await read(there)) || [];
      fresh = found.filter((u) => u.confirmed && !rec.deposit_twins?.[`${u.txid}:${u.vout}`]);
      if (fresh.length) {
        // A coin still unspent at the deposit on the listing's OWN chain is a shared outpoint
        // (from before the split): a sweep signed the other chain's way is valid on XBT too, and
        // would spend the real deposit. It is left alone until it has moved here (review 20b).
        const own = await read(this.chains[rec.terms.chain_b]);
        if (!own) return changed ? this.save(rec) : null; // cannot tell yet: nothing swept
        const here = new Set(own.map((u) => `${u.txid}:${u.vout}`));
        // At most 20 coins a sweep (review 20): the rest the next time.
        fresh = fresh.filter((u) => !here.has(`${u.txid}:${u.vout}`)).slice(0, 20);
      }
    }
    if (fresh.length) {
      try {
        const made = this.swap({ op: "seller_withdraw_twin", state: rec.state, utxos: fresh.map((u) => ({ txid: u.txid, vout: u.vout, value: u.value })), fee_rate: await this.feeRate(oc) });
        for (const u of fresh) (rec.deposit_twins ||= {})[`${u.txid}:${u.vout}`] = { txid: made.txid, hex: made.hex, value: u.value, done: false, to: "recv" };
        changed = true;
      } catch { /* too small to sweep, or unreadable: tried again next time */ }
    }
    for (const r of Object.values(rec.deposit_twins || {})) {
      if (r.done) continue;
      const seen = await there.tx(r.txid).catch(() => null);
      if (seen?.confirmations >= SETTLED) { r.done = true; changed = true; continue; }
      await there.broadcast(r.hex).catch(() => null);
    }
    return changed ? this.save(rec) : null;
  }
}
