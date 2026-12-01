# The model

`lazswap.qnt` is the swap of `docs/protocol.md` as a state machine in
[Quint](https://quint-lang.org): two locks with timed refunds, the taker's claim that makes the
secret public, the payout it unlocks, and the adversaries the property names. Time is in
3-hour ticks, so the real windows 48 h / 30 h / 12 h / 3 h are 16 / 10 / 4 / 1.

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

**The property checked** (`safe`): an honest seller never ends with lock B claimed and lock A
refunded or absent; an honest taker never ends with lock A claimed and lock B refunded or
absent.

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
| `no_u4_finisher` | nobody with the finisher need be awake | seller | **loss**, 23 steps | **counterexample** | violation |
| `no_margin` | the taker claims with no margin before `tB` | taker | **loss**, 13 steps | **counterexample** | violation |

In the five configurations with no loss, both normal endings (swap completed, swap unwound)
are reachable, so the property does not hold merely because nothing can happen.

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
- **Finer time.** A tick is three hours. The median-time lag (about an hour) and the two hours
  by which a miner may shift a timestamp are below its resolution; they are tested on real
  nodes instead (`taker/tests/regtest_attacks.rs`).
- **Lost state.** A party that loses its browser storage and has no backup is outside the
  property (U6).
- **Reorgs.** Not modelled as such. A reorg deeper than the confirmations waited for has the
  same effect as two lying explorers (the party acted on a lock that is then not there) and is
  shown on real nodes instead.
- **Fees, griefing, price.** Not part of the property. The fee ladder for the seller's payout
  is inside "a published transaction confirms within its bound" (U2) and is not modelled
  step by step.
