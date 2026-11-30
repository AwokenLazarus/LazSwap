# The model

`lazswap.qnt` is the swap of `docs/protocol.md` as a state machine in
[Quint](https://quint-lang.org): two locks with timed refunds, the taker's claim that makes the
secret public, the payout it unlocks, pages that close and reopen, a server that goes down, a
chain whose clock stalls, transactions that wait. Time is in 3-hour ticks, so the real windows
48 h / 30 h / 12 h / 3 h are 16 / 10 / 4 / 1.

**The property checked** (`safe`): an honest seller never ends with lock B claimed and lock A
refunded or absent; an honest taker never ends with lock A claimed and lock B refunded or
absent.

Each assumption of the specification is a switch. With all of them on, the other party is
malicious and the order of events is the adversary's. Then each is switched off in turn.

## How it was checked

- **Exhaustively**, by `explore.mjs`: every reachable state of each configuration, breadth
  first, so a counterexample is a shortest one and "no loss reachable" means none exists in the
  model. `explore.mjs` is a line-by-line transcription of the Quint actions.
- **By Quint's simulator**, 200,000 random traces per configuration.
- **By Quint's own checker**, `quint verify` (Apalache 0.62.4), which checks the Quint text
  directly and symbolically, up to a bound on the number of steps. Run on the three
  configurations with all assumptions and on three with one dropped. Output in
  `quint-verify.txt`.

The three methods agree wherever they overlap, with one exception that shows why sampling is
not enough: the simulator found nothing in the stalled-clock configuration, where both
exhaustive methods find a loss.

`explore.mjs` also reports how far the farthest reachable state is from the start (33 or 34
steps in the configurations with all assumptions). A bounded check at least that deep has seen
every state, so Apalache's bound of 70 steps (36 for `honest_seller`, which did not finish 70
in 50 minutes) covers the whole model.

## Results

`node explore.mjs --trace` (output in `results.txt`), and `quint-simulation.txt`:

| Configuration | Assumptions | Honest party | `explore.mjs`, exhaustive | Quint simulator, 200k traces | `quint verify` (Apalache) |
|---|---|---|---|---|---|
| `honest_seller` | all | seller, against a malicious taker | no loss in 79,424 states | no violation | no violation, 36 steps |
| `honest_taker` | all | taker, against a malicious seller | no loss in 251,984 states | no violation | no violation, 70 steps |
| `both_honest` | all | both | no loss in 67,344 states | no violation | no violation, 70 steps |
| `no_u1_clocks` | chain clocks may stall | seller | **loss**, 22 steps | *not found* | **counterexample** |
| `no_u2_seller` | a published transaction may never confirm | seller | **loss**, 23 steps | violation | not run |
| `no_u2_taker` | same | taker | **loss**, 11 steps | violation | **counterexample** |
| `no_u3_view` | the seller's view of chain A may be false | seller | **loss**, 3 steps | violation | not run |
| `no_u3_taker` | the taker's view of chain B may be false | taker | **loss**, 5 steps | violation | not run |
| `no_u4_finisher` | nobody with the finisher need be awake | seller | **loss**, 23 steps | violation | **counterexample** |
| `no_margin` | the taker claims with no margin before `tB` | taker | **loss**, 13 steps | violation | not run |

In the three configurations with all assumptions, both normal endings (swap completed, swap
unwound) are reachable, so the property does not hold merely because nothing can happen.

## What each loss is

- **Stalled clock (U1).** Chain B's clock stops before `tB`. The seller's refund never becomes
  valid. After `tA` on chain A the taker refunds A, then claims B.
- **No confirmation bound (U2).** Seller's side: the payout to the seller is published and
  never confirms; after `tA` the taker refunds A. Taker's side: the taker's claim is published,
  the secret is out, the seller is paid, and the claim never confirms; after `tB` the seller
  refunds B.
- **False view (U3).** The seller "sees" a lock A that does not exist and locks B, which the
  taker claims. Or the taker "sees" a lock B that does not exist and publishes its claim, which
  only gives the secret to the seller.
- **Nobody awake (U4).** The taker claims B; the server is down and the seller's page closed
  until `tA`; the taker refunds A.
- **No margin.** The taker claims at `tB` exactly; the seller is paid with the secret and its
  refund of B wins the race.

Every one of these is an assumption the specification already lists. The model found no loss
that needs a new one.

## What the model does not cover

- **The code.** It models the protocol. That `flow.mjs` and `protocol2.rs` implement these
  rules is argued by their tests, not by this.
- **Finer time.** A tick is three hours. The median-time lag (about an hour) and the two hours
  by which a miner may shift a timestamp are below its resolution; they are tested on real
  nodes instead (`taker/tests/regtest_attacks.rs`).
- **Lost state.** A party that loses its browser storage and has no backup is outside the
  property (U6).
- **Reorgs.** Folded into "the view may be false" (U3).
- **Fees, griefing, price.** Not part of the property. The fee ladder for the seller's payout
  is inside "a published transaction confirms within its bound" (U2) and is not modelled
  step by step.
