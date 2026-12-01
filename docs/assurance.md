# LazSwap swap mechanism: what has been shown, and what has not

One property was examined, and nothing else (not the board, the page, email or the bot):

> An honest seller or buyer who does what the page tells them never ends with neither coin,
> whatever the other party, the server, one explorer per chain, or a miner with a minority of
> hashrate does.

**Short answer.** The property holds in the model under nine stated assumptions, and fails,
in the model and on real nodes, when the assumptions about chains and fees are dropped. The
cryptography is now the published construction and matches the reference implementation byte
for byte. The page and server code that carries most of those assumptions was measured last,
and testing it found six faults, one of which let a hostile server stall a buyer's refund; all
are fixed. No outside party has reviewed any of this. It is evidence for a small-value public
test, not for holding large sums.

Everything below can be re-run from this repository. Dates: 2026-11-30.

## 1. Specification

`docs/protocol.md`: the messages, the five transactions, the time locks (buyer's lock 48 h,
seller's lock 12 h, at least 18 h between their ends, buyer claims at least 3 h before the
seller's refund), what each party checks and by when, and the assumptions, marked U1 to U9,
where the code relied on something that had not been written down.

## 2. Model

`model/lazswap.qnt` (Quint). In it: each chain's own clock, which may stop; pages that close
and reopen at any moment with their saved record (crashes and reloads); a server that goes
down and withholds everything it holds; three explorers per chain, of which a chosen number
answer as the adversary likes while the party acts only on what two agree on; a malicious
counterparty; and transactions that may never confirm. Details and raw output in `model/`.

| Configuration | `explore.mjs` (every state) | `quint verify` (Apalache) | Simulator, 200k traces |
|---|---|---|---|
| Everything assumed, honest seller against a hostile buyer | no loss, 79,424 states | no violation | no violation |
| Everything assumed, honest buyer against a hostile seller | no loss, 251,984 states | no violation | no violation |
| Everything assumed, both honest | no loss, 67,344 states | no violation | no violation |
| One explorer of three lies to the seller | no loss, 79,424 states | no violation | no violation |
| One explorer of three lies to the buyer | no loss, 251,984 states | no violation | no violation |
| Chain clocks may stall (U1) | loss, 22 steps | counterexample | *not found* |
| A transaction may never confirm (U2), seller's side | loss, 23 steps | counterexample | violation |
| The same, buyer's side | loss, 11 steps | counterexample | violation |
| Two explorers of three lie to the seller (U3) | loss, 3 steps | counterexample | violation |
| Two explorers of three lie to the buyer (U3) | loss, 5 steps | counterexample | violation |
| Nobody holding the finisher is awake (U4) | loss, 23 steps | counterexample | violation |
| The buyer claims with no margin | loss, 13 steps | counterexample | violation |

All twelve configurations were checked three ways. The two exhaustive methods agree on every
one. In the five with no loss both normal endings are reachable, and their farthest state is
33 or 34 steps from the start, so Apalache's depth of 36 covers the whole model. Every
counterexample is excluded by an assumption the specification states; none required a design
change. The simulator misses the stalled-clock loss, which is why sampling was not relied on.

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

**A fee spike under real pressure** (second pair of nodes, blocks limited to about 1,000
vbytes of transactions; 160 ordinary payments at 5 sat/vB, 40 more before each block; the
nodes' own block building decides what is left out):

| Node | What it did |
|---|---|
| Bitcoin Core | left the 2 sat/vB payout out of three blocks in a row; mined the 6 sat/vB step of the ladder in the next block |
| XBT node, ordering by fee alone (`-blockprioritysize=0`) | the same |
| XBT node, default policy | mined the 2 sat/vB payout in the first block, ahead of the crowd |

The last line is a property of the XBT node, read from its own help text and source
(`src/node/miner.cpp`, `addPriorityTxs`): by default the first 100,000 bytes of every block are
filled by coin age and value, not by fee. A payout spends one large coin, so it ranks high.
That helps a swap on XBT, but it is a miner's policy, not a rule: a miner may turn it off, and
the fee ladder is what the swap relies on.

**Replay.** `taker/tests/regtest_replay.rs`: the SHA-256 fork's node refuses a signature made
the XBT way (hash type 0x21). The XBT node accepts a plain one (0x01): the XBT-only signature
is opt-in. A transaction of the SHA-256 fork can therefore be replayed on XBT whenever the
coins it spends also exist there. This does not touch the property (each party still gets the
coin it swapped for); it can cost a party who pays from coins older than the fork their twin
coins, and the page warns of it.

Not exercised: eviction from a full mempool (300 MB by default) and transaction pinning.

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

**Fuzzing** (libFuzzer through `cargo-fuzz`, overflow checks on). Three rounds; the last, on
the final code, 20 minutes per target with the fee ladder's checks in the fuzzer.

| Target | Runs in the last round | Result |
|---|---|---|
| `api_call`: arbitrary text into the one function the page and server call | 17,303,323 | no crash |
| `swap_messages`: a real swap's messages with bytes changed, into every step | 321,041 | no crash; every payout at every fee pays the seller's address and at most a tenth to the miner; no claim pays anyone but the buyer; a tampered finisher produces nothing the parties did not sign |
| `adaptor_bytes`: arbitrary bytes as signature, keys and message | 953,343 | no crash; nothing random verified |

Earlier rounds: 30.5 M / 0.62 M / 1.5 M runs before the ladder, and 15.3 M / 0.26 M / 0.62 M
after it. Twenty minutes is short, and the second target, at about 270 executions a second,
has not saturated.

**The JavaScript** that drives the swap in the browser and on the server was measured too
(Stryker 8.7.1), after it was given tests that need no node: `web/test/memchain.mjs` is a
chain in memory behind the explorer API, and `web/test/flow.test.mjs` runs both users through
the real server and swap code on it.

| File | What it is | Mutations | Caught | Score |
|---|---|---|---|---|
| `web/flow.mjs` | the page's steps for both users | 833 | 727 | 87.3% |
| `web/chain.mjs` | reading the chains through explorers, the two-of-three rule | 369 | 328 | 88.9% |
| `server/src/watch.mjs` | the watchtower | 254 | 236 | 92.9% |
| `server/src/api.mjs` | the server's requests | 717 | 607 | 84.7% |
| All four | | 2,173 | 1,898 | **87.3%** |

The first run of the same tool, before these tests, scored 61% (page flow 44%).

Of the 275 survivors, 123 change only the wording of a message, a log note or a pattern for
one. The other 152 are listed in `docs/measurements/js-logic-survivors.txt`. Read one by one
they fall into: checks of a request's shape whose failure is caught a line later by a
stricter check or by the swap code; limits at their exact edge (`>` against `>=`) where either
side is safe, or where the node refuses the difference; fallbacks for an explorer's missing
error text; routing that is looser than it need be but leads to a handler that still asks for
the caller's token; and constants a test reads from the code instead of stating. None that I
could find removes a check the property rests on. That is one person's reading of 152 lines,
not a proof, and one survivor found late (the buyer's page must not refund once its claim is
out) was real enough to get its own test after the last run.

Those tests cover, by name: three outcomes in each direction; one explorer per chain lying in
seven ways (silent, down, inventing spends, denying them, racing ahead, refusing or swallowing
transactions) with the swap still completing; two liars stopping a swap without loss; a
server silent after the take; a reload at every step; a crash just before the buyer's claim;
the claim margin at its edge; refunds at and after their times; the fee ladder; no refund
against a waiting payout; no refund at all once the claim is out.

**What the tests found.** Six faults, all in the JavaScript, all fixed:

1. *Bears on the property.* A server that kept answering the buyer's page with an unreadable
   lock, a lock that never confirms, or "taken" followed by errors, held the page in a waiting
   state that never reached the buyer's refund. With the watchtower also withheld (the same
   server), the buyer's coin would have stayed locked until the buyer acted by hand from the
   backup file. From a confirmed payment until its claim is out, the page now looks to its
   refund before anything else (`docs/protocol.md`, step 6).
2. Two takes of one listing in the same second shared one refund record on the watchtower, so
   the first buyer's refund would have dropped off it.
3. A seller's lock that fell out of every mempool was not sent again.
4. The guard against locking twice forgot that a deposit had once been there.
5. Coins of equal value were not put in a fixed order.
6. A failed report's error note outlived a later success.

The first is the kind of thing the property's words "whatever the server does" are about, and
it was in the code through every earlier check in this document. The Rust core, the model and
the real-node tests could not have found it: it lives in the page's handling of answers.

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
   "confirms within its bound" switch, a reorg is not modelled as such (it is shown on real
   nodes instead), and a reload that loses the saved record is outside it. It was checked
   three ways; what it leaves out was not.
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
