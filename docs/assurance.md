# LazSwap swap mechanism: what has been shown, and what has not

One property was examined, and nothing else (not the board, the page, email or the bot):

> An honest seller or buyer who does what the page tells them never ends with neither coin,
> whatever the other party, the server, one explorer per chain, or a miner with a minority of
> hashrate does.

**Short answer.** The property holds in the model under nine stated assumptions, and fails,
in the model and on real nodes, when the assumptions about chains and fees are dropped. The
cryptography is now the published construction and matches the reference implementation byte
for byte. No outside party has reviewed any of this. It is evidence for a small-value public
test, not for holding large sums.

Everything below can be re-run from this repository. Dates: 2026-11-30.

## 1. Specification

`docs/protocol.md`: the messages, the five transactions, the time locks (buyer's lock 48 h,
seller's lock 12 h, at least 18 h between their ends, buyer claims at least 3 h before the
seller's refund), what each party checks and by when, and the assumptions, marked U1 to U9,
where the code relied on something that had not been written down.

## 2. Model

`model/lazswap.qnt` (Quint), with both chains' clocks, pages that close and reopen, a server
that goes down, a chain that stalls, transactions that never confirm, and a party whose view
of a chain is false. Results in `model/README.md`, raw output in `model/results.txt`.

| Configuration | Result |
|---|---|
| All assumptions, honest seller against a hostile buyer | no loss in 79,424 states |
| All assumptions, honest buyer against a hostile seller | no loss in 251,984 states |
| All assumptions, both honest | no loss in 67,344 states; completes and unwinds are both reachable |
| Chain clocks may stall (U1) | loss, 22 steps |
| A transaction may never confirm (U2), seller's side / buyer's side | loss, 23 / 11 steps |
| The seller's / buyer's view of the other chain may be false (U3) | loss, 3 / 5 steps |
| Nobody holding the finisher is awake (U4) | loss, 23 steps |
| The buyer claims with no margin | loss, 13 steps |

Every counterexample is excluded by an assumption the specification already states; none
required a design change.

**Three checks, in agreement.** `model/explore.mjs` walks every reachable state (the numbers
above). Quint's own checker, `quint verify` with Apalache, run on the Quint text itself, finds
no violation in the three configurations with all assumptions, to a depth that covers every
reachable state, and finds a counterexample in each of the three dropped-assumption
configurations it was run on (`model/quint-verify.txt`). Quint's random simulator (200,000
traces each) agrees on nine configurations of ten and misses the stalled-clock loss, which both
exhaustive methods find.

## 3. Cryptography

`docs/adaptor.md`. **Replaced, not defended.** The earlier adaptor signature was BasicSwap's
format with a binding added by hand. It is now the construction of the DLC specification as
implemented in `secp256k1-zkp` (162 bytes).

- All 11 published vectors pass (`taker/tests/data/ecdsa_adaptor_zkp_vectors.json`, taken from
  the `secp256k1-zkp` test source, and the same set in the DLC specification).
- 48 signatures made by `secp256k1-zkp` itself (commit a2c9ab3, compiled for the purpose by
  `scripts/zkp_encrypt_vectors.c`) are reproduced byte for byte by this code.
- A forged signature, built the way that worked against the first format's proof, is refused
  (`taker/tests/protocol2_attacks.rs`). The first format has since been deleted from the code.

Confidence that the code computes the published scheme: high. That the scheme is secure rests
on its papers and prior review, not on this work. Not shown: side-channel resistance.

## 4. Hostile schedules on real nodes

`taker/tests/regtest_attacks.rs`, run against bitcoind 31.1 and the XBT node (Knots 29.5.1,
BLAKE2b active), each schedule in both directions. Transaction ids are in
`docs/attacks-on-nodes.txt`. The verdicts are the nodes'.

| Schedule | What the nodes did | Meaning |
|---|---|---|
| Chain B stalls, chain A runs past the buyer's refund time | seller's refund refused (`non-final`); buyer's refund of A and claim of B both confirmed | U1 is real: a stalled chain loses the seller's coin |
| Block stamped 7,300 s ahead | refused (`time-too-new`) | timestamps cannot run more than 2 h ahead |
| Six blocks stamped 7,191 s ahead | accepted; seller's refund then valid about 2 h early | the buyer's 3 h margin is needed and is enough |
| Payout unconfirmed until the buyer's refund time, then a higher-fee refund | both nodes replaced the payout with the refund | U2 is real: a payout that does not confirm in 18 h can be taken back |
| Payout stuck; the same payout at 3 times, then 10 times the fee is published | each replaced the one below; the last confirmed; the buyer's refund then had `missing-inputs` | the fee ladder works on both nodes |
| Seller's wallet spends the unconfirmed payout at a higher fee | parent and child confirmed together | the seller has a second remedy |
| Unconfirmed payment to the buyer's lock, double-spent | replaced; the lock no longer exists | the seller must wait for confirmations, as the page does |
| Reorg three blocks deep after a swap that waited one confirmation | buyer keeps coin B and gets coin A back; payout has `missing-inputs` | U3 is real: the confirmation counts are the defence |
| Nobody attacks | claim and payout confirm; both refunds refused | the harness starts from a working swap |

A fee spike was produced as "blocks are mined without the payout", not as real mempool
pressure. Eviction from a full mempool and transaction pinning were not exercised.

## 5. How good the tests are

**Mutation testing** (`cargo-mutants` 27.1.0) on every file of the swap core but the JSON
wrapper (`swap2.rs`, `protocol2.rs`, `ecdsa_adaptor.rs`, `sign.rs`, `sighash.rs`, `wallet.rs`,
`curve.rs`): 473 mutations, 66 do not compile, **387 of 407 caught (95.1%)**.

The first run, before this work, caught 192 of 333 (57.7%): the public checks the server runs,
the judging of spends, and all fee arithmetic were exercised only from JavaScript or only by a
node accepting the result. `taker/tests/protocol2_checks.rs`, `taker/tests/fees.rs` and
`taker/tests/signatures.rs` were written to close that. Deleting the first protocol also
deleted the only tests of signature encoding, which mutation testing showed at once (91.2%);
`signatures.rs` replaced them.

The 20 survivors (`docs/measurements/mutation-survivors.txt`):

| Where | Mutation | Why it survives |
|---|---|---|
| `ecdsa_adaptor.rs` `encrypt` | zero check weakened | fires with probability about 2⁻²⁵⁶; unreachable by any test |
| `protocol2.rs` `Finisher::secret`, `check_locked`, `classify_spend` | "is this the lock's outpoint" guard removed | the signature check that follows covers the outpoint; the guard is redundant |
| `protocol2.rs` `Seller::lock`, `check_take` | "is this a time, not a height" weakened | the next line (lock no longer than agreed) refuses the same inputs |
| `protocol2.rs` `check_locked` | "refund sequence is not final" weakened | a seller who signs such a refund can only harm its own refund |
| `protocol2.rs` `bumps_a` | "more than a tenth" to "a tenth or more" | differs only when a fee is exactly a tenth of the coin |
| `sign.rs` `sighash_input` | input-count guard weakened | callers always pass matching lists |
| `sign.rs` `check_pubkey` | point check removed | every caller's next step parses the point again |
| `curve.rs` `point` | prefix check weakened | the curve library refuses the same bytes |
| `curve.rs` `parse_der_int` (3) | length guards weakened | the outer length check has already refused such input |
| `sighash.rs` (2) | an error's text; `\|` to `^` on disjoint bits | cosmetic; equivalent |
| `swap2.rs` `vsize` (4) | size of witness items over 252 bytes | no witness item in the swap is that long |

None of the survivors is a check whose absence loses a coin. Eight are guards made redundant
by another check, which is a judgement, not a proof.

**Fuzzing** (libFuzzer through `cargo-fuzz`, overflow checks on). Two rounds: 20 minutes per
target before the fee ladder and the deletion, 10 minutes per target on the final code.

| Target | Runs (first + final round) | Result |
|---|---|---|
| `api_call`: arbitrary text into the one function the page and server call | 30,486,808 + 15,310,757 | no crash |
| `swap_messages`: a real swap's messages with bytes changed, into every step | 623,841 + 264,207 | no crash; no agreed-fee payout to any address but the seller's; no claim to any but the buyer's |
| `adaptor_bytes`: arbitrary bytes as signature, keys and message | 1,509,795 + 622,437 | no crash; nothing random verified |

This is short. The second target runs at about 450 executions a second and has certainly not
saturated. Its checks on where money goes cover the payout at the agreed fee; the higher steps
of the ladder are covered by the unit tests in `protocol2_checks.rs`, not by the fuzzer.

**Not measured:** the JavaScript that drives the swap in the browser and on the server
(`web/flow.mjs`, `web/chain.mjs`, `server/src/watch.mjs`). It has tests, but no mutation score
and no fuzzing. Assumptions U3, U4, U5, U6 and U8 are enforced there.

## 6. What remains unproven

1. **That the code implements the model.** The model is of the protocol; the link to the code
   is tests, not proof.
2. **U2, fees.** Fees are fixed when the listing is made, up to 48 hours before use. The
   seller's payout is now signed at the agreed rate and at 3 and 10 times it, and whoever
   finishes the swap moves up when it does not confirm. If fees stay above 10 times the agreed
   rate for 18 hours, the seller's remedy is manual. The buyer's claim still has a single fee
   and a 3-hour window; if it does not confirm the buyer has shown the secret for nothing.
   This remains the weakest assumption.
3. **U1 on XBT.** The property needs XBT to produce blocks at something like its normal rate
   for the whole swap. With a small hashrate that is an assumption about the network, and a
   majority miner is outside the property by definition.
4. **U3, explorers.** Two of three explorers per chain must be honest and reachable. They are
   run by few parties. A user cannot check this.
5. **The model is small.** Time moves in 3-hour ticks, fees and the ladder are folded into one
   "confirms within its bound" switch, and reorgs into "the view may be false". It was
   checked three ways; what it leaves out was not.
6. **The browser.** Key storage, a second device signing twice (U8), a restored old backup,
   and the served page itself: whoever controls the site can serve a page that steals keys.
   Nothing here addresses that.
7. **Side channels** in the signing code.

## 7. What only an outsider can settle

- **A cryptographer's review** of `ecdsa_adaptor.rs` and of how the protocol uses it. One
  author wrote and checked it.
- **An audit of the JavaScript flow and the watchtower**, which carry five of the nine
  assumptions.
- **A bounty on mainnet with small real sums**: a standing listing anyone may try to rob.
  Fee pinning, mempool eviction, explorer manipulation and reorgs on the real XBT network
  cannot be reproduced on a test chain.
- **Time.** Swaps completing and unwinding on mainnet over weeks, across a fee spike.

## 8. Design changes made after this review

Both were raised before patching and approved by the owner.

- **The first protocol was deleted** (`protocol.rs`, `swap_tx.rs`, `messages.rs`, and the old
  signature format in `adaptor.rs`; the curve helpers that remain are `curve.rs`). The crate
  went from about 3,000 lines to about 1,800.
- **Fee ladder for the seller's payout**, described in `docs/protocol.md`. The buyer signs
  the payout at each fee when taking; the seller and the server check every one; a missing,
  extra or wrong one refuses the take. A fault in a higher step never holds back the payout at
  the agreed fee. Cost to the seller: the higher fee comes out of the payout, at most a tenth
  of the coin, and whoever holds the finisher (the server, or anyone it is leaked to) can
  choose the highest step at once. That is a bounded loss to miners, not a theft.

Not done: the same ladder for the buyer's claim. The seller would sign it, so it is possible;
the window is only 3 hours, so a ladder there would have to step in minutes.
