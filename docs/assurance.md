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

`docs/protocol.md`: the messages, the five transactions, the time locks (buyer's lock its own
choice of 22 to 48 h, seller's lock 8 h, at least 12 h between their ends, buyer claims at least
3 h before the seller's refund; until 2026-12-02 the buyer's lock was 48 h, the seller's 12 h and
the gap 18 h), what each party checks and by when, and the assumptions, marked U1 to U9,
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

**Since extended** to fifteen configurations (an explicit reorg past the confirmations waited
for, against each party: loss; the server withholding while the buyer's page never returns:
the buyer's coin stuck, which the property now counts as a loss) and a second model,
`model/timing.qnt`, of the two races hour by hour with a chain's clock up to two hours ahead.
All 26 configurations of the two models agree between the exhaustive walk and Quint's own
checker (`model/README.md`). The timing model was then run at every resolution from one hour down to
one minute (7.6 million states in the largest run), and at each the safe bounds are exactly
what two inequalities give: the buyer's claim must confirm within 3 hours with honest clocks
and within 1 hour if the clock has been pushed the full 2 hours; the seller's payout within
18 hours of the claim, or 16 in the worst case (one tick less in the model, whose seller takes
a tick to notice its refund is due).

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

**Eviction** (a pair of nodes with a 5 MB mempool): after 42 transactions of about 78,000
vbytes each at 8 sat/vB, both nodes threw the 2 sat/vB payout out and took nothing under about
8 sat/vB. Offered the ladder, each refused step one (2 sat/vB) and step two (6 sat/vB) with
`mempool min fee not met`, accepted step three (20 sat/vB), and mined it in the next block.
Since then whoever finishes a swap tries the next step at once when no explorer takes the one
that is due.

**Pinning.** A child of the payout signed by the buyer's key: refused by both nodes (the
payout's one output pays the seller, so only the seller's key spends it). The seller's own
child at a high fee: accepted, and it does hold off the ladder's higher steps (`insufficient
fee`), but parent and child confirm together, which is what the seller wanted.

**The live networks on the day** (read from the explorers on 2026-12-01 at 09:10 UTC; an
observation, not a test). XBT: the last 15 blocks were a median 29% full, 7.8 minutes apart
(26 at most); 12,166 transactions were waiting, nearly all paying under 1 sat/vB; 2 sat/vB was
the explorers' fee for the next block. The SHA-256 fork: blocks full, 6.2 minutes apart (35 at
most), 75,190 waiting, 1 sat/vB for the next block. A listing made that day signs its
transactions at twice those rates. Both chains were far inside every window the swap needs.

Not exercised, because it cannot be from here: a mempool of the default 300 MB under real
load, and how the real XBT network's miners order blocks and stamp them. A small swap left
standing on mainnet is the test of those.

## 5. How good the tests are

**Mutation testing** (`cargo-mutants` 27.1.0) on every file of the swap core but the JSON
wrapper (`swap2.rs`, `protocol2.rs`, `ecdsa_adaptor.rs`, `sign.rs`, `sighash.rs`, `wallet.rs`,
`curve.rs`), fee ladder included: 473 mutations, 66 do not compile, **404 of 407 caught
(99.3%)**.

How it got there, the same code each time, more tests: 192 of 333 (57.7%) before this work,
when the public checks the server runs, the judging of spends and all fee arithmetic were
exercised only from JavaScript or by a node accepting the result; 387 of 407 (95.1%) after
`protocol2_checks.rs`, `fees.rs` and `signatures.rs`; 404 after going back to the twenty
survivors that had first been written off as "redundant by reading". Seventeen of those twenty
could be told apart by a test after all. Two guarded against a malformed signature stopping
the program. Three (the "is this the lock's outpoint" guards) matter exactly when two outputs
share a script and a value, as when a buyer pays twice: a refund of one is then not a spend
of the other.

The three that remain, each with the reason no test can tell it apart. For the first and the
third the reason is itself checked by a test that tries every case in which the mutated code
could differ (`two_surviving_mutations_are_equivalent_by_exhaustion`: all 65,536 two-byte
endings; one byte compared with itself). The second rests on arithmetic alone:

| Where | Mutation | Why it cannot be caught |
|---|---|---|
| `curve.rs` `parse_der_int` | "fewer than 2 bytes left" to "2 or fewer" | with exactly two bytes left the next line refuses anyway: a value needs at least one byte after its tag and length |
| `ecdsa_adaptor.rs` `encrypt` | "r is zero or s is zero" to "and" | differs only when exactly one of two 256-bit values comes out zero: about 1 in 2²⁵⁵ |
| `sighash.rs` | `0x01 \| 0x20` to `0x01 ^ 0x20` | the same number, 0x21 |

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
| `web/flow.mjs` | the page's steps for both users | 833 | 800 | 96.0% |
| `web/chain.mjs` | reading the chains through explorers, the two-of-three rule | 378 | 355 | 93.9% |
| `server/src/watch.mjs` | the watchtower | 254 | 240 | 94.5% |
| `server/src/api.mjs` | the server's requests | 716 | 646 | 90.2% |
| All four | | 2,181 | 2,041 | **93.6%** |

The first run of the same tool, before these tests, scored 61% (page flow 44%). There are now
115 tests in the three files.

Of the 140 survivors, 41 blank the wording of a note, an error or a mail (the tests check the
wording that tells a user what to do and by when, including every time the page shows, not
every sentence). The other 99 are in `docs/measurements/js-logic-survivors.txt`, and each has
its line in `docs/measurements/js-survivors-reviewed.md` with the reason it survives: most are
equivalent (a fallback of `null` against `undefined`; a loose check followed at once by a
strict one that refuses the same input; a write that repeats a write), the rest are labels and
bookkeeping nothing reads. Those reasons are arguments, not measurements. They were arrived
at by trying to kill each one first: three passes over the list took it from 152 to 99 and on
the way found two more faults and three untested guards.

Those tests cover, by name: three outcomes in each direction; one explorer per chain lying in
seven ways (silent, down, inventing spends, denying them, racing ahead, refusing or swallowing
transactions) with the swap still completing; two liars stopping a swap without loss; a
server silent after the take; a reload at every step; a crash just before the buyer's claim;
the claim margin at its edge; refunds at and after their times; the fee ladder; no refund
against a waiting payout; no refund at all once the claim is out; requests of every wrong
shape; holds, expiries and refunds at their exact seconds.

**What the tests found.** Seven faults, all in the JavaScript, all fixed:

1. *Bears on the property.* A server that kept answering the buyer's page with an unreadable
   lock, a lock that never confirms, or "taken" followed by errors, held the page in a waiting
   state that never reached the buyer's refund. With the watchtower also withheld (the same
   server), the buyer's coin would have stayed locked until the buyer acted by hand from the
   backup file. From a confirmed payment until its claim is out, the page now looks to its
   refund before anything else (`docs/protocol.md`, step 6).
2. Two takes of one listing in the same second shared one refund record on the watchtower, so
   the first buyer's refund would have dropped off it.
3. A seller's cancel that crossed with a buyer's fresh hold won, leaving the buyer with a pay
   address for a cancelled listing. Every write of a listing is now conditional on the state
   it was read in, and each has a race test.
4. A seller's lock that fell out of every mempool was not sent again.
5. The guard against locking twice forgot that a deposit had once been there.
6. Coins of equal value were not put in a fixed order.
7. A failed report's error note outlived a later success.

The first is the kind of thing the property's words "whatever the server does" are about, and
it was in the code through every earlier check in this document. The Rust core, the model and
the real-node tests could not have found it: it lives in the page's handling of answers.

## 6. What remains unproven

1. **That the code implements the model.** The model is of the protocol; the link to the code
   is tests, not proof.
2. **U2, fees.** Fees are fixed when the listing is made, up to 48 hours before use. The
   seller's payout is now signed at the agreed rate and at 3 and 10 times it, and whoever
   finishes the swap moves up when it does not confirm. If fees stay above 10 times the agreed
   rate for 12 hours (10 if a chain's clock has been pushed: the window between the two refunds
   since 2026-12-02), the seller's remedy is manual. The buyer's claim has the same ladder on a
   shorter clock (a step every half hour, the top with under two hours left), but its window
   is 3 hours, or 1 if the chain's clock has been pushed: a fee jump of more than tenfold
   inside that window still costs the buyer the secret for nothing. This remains the weakest
   assumption.
3. **U1 on XBT.** The property needs XBT to produce blocks at something like its normal rate
   for the whole swap. With a small hashrate that is an assumption about the network, and a
   majority miner is outside the property by definition.
4. **U3, explorers.** Two of three explorers per chain must be honest and reachable. They are
   run by few parties. A user cannot check this.
5. **The models are small.** The protocol model moves in 3-hour ticks; only the two races are
   checked to the minute. Fees and the ladder are one "confirms within its bound" switch.
   Confirmations are not counted: a lock is buried or, with the reorg switch on, rewound. Both
   models were checked three ways; what they leave out was not.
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

- **The same ladder for the buyer's claim** (approved by the owner on 2026-12-01). The seller
  signs the claim at each fee when locking; the buyer's page checks every one before it shows
  the secret, and steps up every half hour. The finisher takes the secret from whichever
  version of the claim it sees. Both nodes accepted each claim replacing the one below, with
  the seller paid from the first version seen (`docs/attacks-on-nodes.txt`).

- **The buyer chooses its lock time, and a seller may decline** (approved by the owner on
  2026-12-01 and 2026-12-02; deployed 2026-12-02). The buyer's payment stays locked 22 to 48
  hours if the seller never answers; lock B runs 8 hours; the seller needs 20 hours of the
  buyer's lock left. That leaves the seller's payout 12 hours, 10 in the worst case
  (`model/timing-fine.mjs`), where it had 18 and 16. A seller that does not lock may decline:
  it signs lock A's two-key spend back to the buyer's refund address, after recording the
  payment so it never locks for it; the server checks the signature and hands it to that buyer.
  Because a seller page on another device or restored from an older backup would not remember
  the decline, the server also keeps every declined payment for good and refuses a take that
  reuses one; without that, a buyer could have taken both coins. Real nodes accept the cancel on
  both chains (`taker/tests/regtest_swap2.rs`). The 3-hour protocol model was not rerun at the
  new windows (20 h and 8 h are not whole ticks); the two timing models were.
