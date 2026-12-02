# The model

`lazswap.qnt` is the swap of `docs/protocol.md` as a state machine in
[Quint](https://quint-lang.org): two locks with timed refunds, the taker's claim that makes the
secret public, the payout it unlocks, and the adversaries the property names. Time is in
3-hour ticks, so the windows it was written for, 48 h / 30 h / 12 h / 3 h, are 16 / 10 / 4 / 1.

**Windows since 2026-12-02** (branch `refund-time`): the taker's lock is its choice of 22 h to
48 h, the seller needs 20 h of it left, lock B runs 8 h, the claim margin stays 3 h. 20 h and
8 h are not whole 3-hour ticks, so `lazswap.qnt` still checks the protocol's logic at the old
windows; the timing at the new ones is checked hour by hour by `timing.qnt`/`timing.mjs` and to
the minute by `timing-fine.mjs` (results below and in `timing-fine-results.txt`).

What is in it:

- **Both chains' clocks.** Each chain has its own clock, and a refund is valid by its own
  chain's clock. With the clock assumption off, either clock may stop while time goes on.
- **Crashes and reloads.** Each page is open or closed, and flips at any moment, any number of
  times: a page that closes (or whose device crashes) and reopens has its saved record and
  goes on from where the chains are. A reload that loses the record is outside the property
  (assumption U6) and is not modelled.
- **A withholding server.** The server is up or down, and flips the same way. While down it
  publishes nothing it holds: not the payout, not either refund.
- **Lying explorers.** A party asks three explorers whether a lock is there and acts only on
  what two agree on. Honest ones answer with the truth; each liar answers as the adversary
  chooses, or not at all. `LIARS` says how many of the three lie.
- **A malicious counterparty,** who does anything the chains allow, in any order.
- **Transactions that wait:** with the confirmation assumption off, a published transaction
  may sit unconfirmed for ever.
- **A deep reorg:** with that switch on, a lock is rewound after the other party has acted on
  it (lock A after the seller locked; lock B after the taker showed the secret).

**The property checked** (`safe`): an honest seller never ends with lock B claimed and lock A
refunded or absent; an honest taker never ends with lock A claimed and lock B refunded or
absent; and neither is left, at the end of time with nothing still on its way, with its coin
sitting in a lock past its refund time and no coin from the other side ("neither coin" also
means a coin locked for good).

Each assumption of the specification is a switch. With all of them on, the other party is
malicious and the order of events is the adversary's. Then each is switched off in turn.

## How it was checked

Three ways, which agree wherever they overlap.

- **Exhaustively**, by `explore.mjs`: every reachable state of each configuration, breadth
  first, so a counterexample is a shortest one and "no loss reachable" means none exists in the
  model. `explore.mjs` is a line-by-line transcription of the Quint actions. It also reports
  how far the farthest state is from the start.
- **By Quint's own checker**, `quint verify` (Apalache 0.62.4), on the Quint text itself, to a
  depth of 36 steps. The farthest state of the no-loss configurations is 33 or 34 steps from
  the start, so that depth covers the whole model. Output in `quint-verify.txt`.
- **By Quint's simulator**, 200,000 random traces per configuration (`quint-simulation.txt`).
  It misses the stalled-clock loss that both exhaustive methods find, which is the case for
  not relying on sampling.

## Results

| Configuration | What is assumed | Honest party | `explore.mjs` | `quint verify` | Simulator |
|---|---|---|---|---|---|
| `honest_seller` | everything | seller, against a malicious taker | no loss, 79,424 states | no violation | no violation |
| `honest_taker` | everything | taker, against a malicious seller | no loss, 251,984 states | no violation | no violation |
| `both_honest` | everything | both | no loss, 67,344 states | no violation | no violation |
| `one_liar_seller` | everything; one explorer of three lies | seller | no loss, 79,424 states | no violation | no violation |
| `one_liar_taker` | everything; one explorer of three lies | taker | no loss, 251,984 states | no violation | no violation |
| `no_u1_clocks` | chain clocks may stall | seller | **loss**, 22 steps | **counterexample** | *not found* |
| `no_u2_seller` | a published transaction may never confirm | seller | **loss**, 23 steps | **counterexample** | violation |
| `no_u2_taker` | same | taker | **loss**, 11 steps | **counterexample** | violation |
| `no_u3_view` | two explorers of three lie to the seller | seller | **loss**, 3 steps | **counterexample** | violation |
| `no_u3_taker` | two explorers of three lie to the taker | taker | **loss**, 5 steps | **counterexample** | violation |
| `no_u3_reorg_seller` | lock A may be rewound after the seller locked | seller | **loss**, 5 steps | **counterexample** | violation |
| `no_u3_reorg_taker` | lock B may be rewound after the taker claimed | taker | **loss**, 6 steps | **counterexample** | violation |
| `no_u4_finisher` | nobody with the finisher need be awake | seller | **loss**, 23 steps | **counterexample** | violation |
| `no_u4_taker` | the server withholds and the taker's page never comes back | taker | **loss** (coin stuck), 28 steps | **counterexample** | violation |
| `no_margin` | the taker claims with no margin before `tB` | taker | **loss**, 13 steps | **counterexample** | violation |

In the five configurations with no loss, both normal endings (swap completed, swap unwound)
are reachable, so the property does not hold merely because nothing can happen.

## The timing model

`lazswap.qnt` counts time in 3-hour ticks and cannot see inside one. `timing.qnt` starts where
both locks are confirmed and follows only the two races, hour by hour, with a chain's clock
allowed to run up to `SKEW` hours ahead of real time (real nodes accept blocks stamped just
under two hours ahead and no further). `timing.mjs` walks every state; `quint verify` checks
the Quint text to 50 steps; the simulator ran 100,000 traces each.

| Configuration | Who is honest | Clock ahead | Confirms within | `timing.mjs` | `quint verify` | Simulator |
|---|---|---|---|---|---|---|
| `taker_skew2_delay0` | taker | 2 h | claim: at once | no loss | no violation | no violation |
| `taker_skew2_delay1` | taker | 2 h | claim: 1 h | no loss | no violation | no violation |
| `taker_skew2_delay2` | taker | 2 h | claim: 2 h | **loss** | **counterexample** | *not found* |
| `taker_skew0_delay2` | taker | none | claim: 2 h | no loss | no violation | no violation |
| `taker_skew0_delay3` | taker | none | claim: 3 h | no loss | no violation | no violation |
| `taker_margin2_skew2` | taker, with a 2 h margin | 2 h | claim: at once | no loss | no violation | no violation |
| `seller_skew2_delay9` | seller | 2 h | payout: 9 h | no loss | not rerun | not rerun |
| `seller_skew2_delay10` | seller | 2 h | payout: 10 h | **loss** | not rerun | not rerun |
| `seller_skew2_delay11` | seller | 2 h | payout: 11 h | **loss** | not rerun | not rerun |
| `seller_skew0_delay11` | seller | none | payout: 11 h | no loss | not rerun | not rerun |
| `seller_skew0_delay12` | seller | none | payout: 12 h | **loss** | not rerun | not rerun |

The seller rows are for the new windows (lock B 8 h, 12 h between the refunds), from
`timing.mjs`; Quint's own verifier and simulator were run on the old ones (15/16/17/17/18 h,
same pattern one window longer) and not again. The taker rows do not depend on the windows.

**At any resolution.** The model's hours are not what makes these numbers; two inequalities
are, and they hold for time in minutes or seconds as well. Write `M` for the taker's margin,
`S` for how far a chain's clock can be ahead, `D` for how long a transaction takes to confirm.

- *Claim against refund B.* The taker sends its claim at a real time `c ≤ tB − M`; it is
  confirmed by `c + D`. Refund B is valid only when chain B's clock is past `tB`, and that
  clock is at most real time plus `S`: so not before real time `tB − S`. The claim is safe
  when it is confirmed no later than that: `c + D ≤ tB − S`, which for the latest `c` is
  **`D ≤ M − S`**. With `M` = 3 h: 3 h for honest clocks, 1 h for `S` = 2 h. The model's
  table is this inequality at whole hours (`delay1` safe, `delay2` not).
- *Payout against refund A.* A malicious taker can claim until the instant the seller's
  refund is first valid, real time `tB` at the latest (the seller refunds the moment its clock
  allows). The payout is sent at once and confirmed `D` later; refund A is valid not before
  `tA − S`. Safe when **`D ≤ (tA − tB) − S`**: 12 h for honest clocks, 10 h for `S` = 2 h
  (18 h and 16 h with the old windows). The model says 11 and 9 because its seller notices the refund is due only at the next whole
  hour, an hour the taker gets to claim in; in the code that gap is the watchtower's
  one-minute round, not an hour.

**Checked down to the minute.** `timing-fine.mjs` is the same model with any number of ticks
to the hour. For each resolution it finds by search the longest confirmation delay with no
loss reachable (`timing-fine-results.txt`):

| Tick | Claim, honest clocks | Claim, clock 2 h ahead | Payout, honest clocks | Payout, clock 2 h ahead | States in the largest run |
|---|---|---|---|---|---|
| 60 min | 180 min | 60 min | 1,020 min | 900 min | 2,975 |
| 30 min | 180 | 60 | 1,050 | 930 | 10,135 |
| 15 min | 180 | 60 | 1,065 | 945 | 37,127 |
| 10 min | 180 | 60 | 1,070 | 950 | 81,015 |
| 5 min | 180 | 60 | 1,075 | 955 | 314,055 |
| 3 min | 180 | 60 | 1,077 | 957 | 861,319 |
| 2 min | 180 | 60 | 1,078 | 958 | 1,925,559 |
| 1 min | 180 | 60 | 1,079 | 959 | 7,652,679 |

At every resolution the claim's bound is exactly `M − S` and the payout's exactly
`(tA − tB) − S` less one tick, as the inequalities say; at one minute that is 3 h and 1 h for
the claim, 17 h 59 min and 15 h 59 min for the payout. (To keep the finer runs small the
adversary sets a clock only to its extremes; at 60, 30 and 15 minutes the search was repeated
with every clock value and gave the same bounds.)

What it says: the taker's 3-hour margin is worth 3 hours of confirmation time with honest
clocks and 1 hour when the clock has been pushed the full 2 hours ahead. The seller's payout
has 17 hours with honest clocks and 15 in the worst case: a malicious taker can claim at the
very moment the seller's refund becomes valid (an hour past `tB` by the clock), and push chain
A's clock too. The simulator found none of the four losses.

## What each loss is

- **Stalled clock (U1).** Chain B's clock stops before `tB`. The seller's refund never becomes
  valid. After `tA` on chain A the taker refunds A, then claims B.
- **No confirmation bound (U2).** Seller's side: the payout to the seller is published and
  never confirms; after `tA` the taker refunds A. Taker's side: the taker's claim is published,
  the secret is out, the seller is paid, and the claim never confirms; after `tB` the seller
  refunds B.
- **Two lying explorers (U3).** Two of three tell the seller that lock A is there when it is
  not; the seller locks B, which the taker claims. Or two tell the taker that lock B is there;
  the taker publishes its claim, which only gives the secret to the seller. One liar can do
  neither: the two honest ones outvote it, and it cannot stop them agreeing.
- **Nobody awake (U4).** The taker claims B; the server is down and the seller's page closed
  until `tA`; the taker refunds A.
- **No margin.** The taker claims at `tB` exactly; the seller is paid with the secret and its
  refund of B wins the race.

Every one of these is an assumption the specification already lists. The model found no loss
that needs a new one.

## What the model does not cover

- **The code.** It models the protocol. That `flow.mjs` and `protocol2.rs` implement these
  rules is argued by their tests, not by this.
- **Finer time in the whole protocol.** `lazswap.qnt` has 3-hour ticks. The two races, where
  time decides who wins, are checked down to one minute; the rest of the protocol (who is
  online when, what the explorers say) is checked only at 3 hours.
- **Lost state, as such.** A page that loses its record is, to the model, a page that never
  comes back. With the server up nothing is lost (the pages may stay closed for ever in the
  no-loss configurations); with the server withholding as well it is `no_u4_taker`.
- **Reorgs shallower than the confirmations waited for.** The model has "buried" locks and a
  switch for a reorg that goes deeper; it does not count confirmations. That the page waits for
  them is tested in `web/test/flow.test.mjs`, and what a deep reorg does on real nodes in
  `taker/tests/regtest_attacks.rs`.
- **Fees, griefing, price.** Not part of the property. The fee ladder for the seller's payout
  is inside "a published transaction confirms within its bound" (U2) and is not modelled
  step by step.
