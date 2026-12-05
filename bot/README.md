# The Lazarus bot

Rust (Mike, 2026-12-01): one small static binary on the Pi, linking `lazswap-taker` natively.
`cargo test` runs the tests; `cargo run --example live` looks at the live chains and book and changes nothing.

A seller that is always there: it answers buyers on the LazSwap board with a fresh price, locks
its own coins with the same code a seller's page runs (`web/flow.mjs`), and refills its stock
without ever trading at a loss. It runs on its own Raspberry Pi (`docs/bot-host.md`).

## Decisions (Mike, 2026-12-01)

- Margin 1.5% over all costs (2% until 2026-12-02). No loss guaranteed up to the payout ladder's 3x fee rung (10x can cost a few dollars, counted by the loss limit). Limits in XBT: 3 a swap (2 until 2026-12-05), 12 a day, 0.5 lost in a day pauses and alerts.
  The per-swap cap doubles after each 14 clean days, up to the ceiling the XBT confirmation rule
  allows (held at 2 XBT until that rule is set). Raised to 3 XBT (Mike, 2026-12-05) as an accepted
  risk: swaps wait for 6 XBT confirmations; rentable blake2b hashpower could rewrite them and the
  replacement blocks would pay the attacker (review 38), and Mike chose 6 confirmations anyway.
- Float about 9 XBT a side, from jfaq, moved only after Mike's yes. Above float + 9 XBT the
  excess is swept to Mike's profit addresses: 100% (Mike, 2026-12-05: the bot trades his own
  liquidity, so there is no partner share; the 95/5 rule planned earlier is withdrawn, and was never
  built).
- The bot may place NonKYC limit orders and withdrawals itself, within the limits, only to
  allow-listed addresses, never below break-even.
- **Quote on request**: the board shows the bot's current price and largest size; a buyer asks
  for an amount; the bot answers within about 20 s with a listing at a fresh price, held for
  that buyer for 15 minutes. Large trades: one quote, settled as several swaps of the cap.

## Parts

| File | What | State |
|---|---|---|
| `src/price.rs` | Quotes from the NonKYC book: whole-size book walk, every fee, worst-case payout rung, margin, stock skew; refuses on stale/thin/wide/paused books or closed deposits/withdrawals | done, `tests/price.rs` |
| `src/limits.rs` | Per-swap, per-day, loss pause, share of stock, automatic doubling | done, `tests/price.rs` |
| `src/chain.rs` | Explorers with a 2-of-3 quorum, spends judged by signatures, payout fee ladder (port of `web/chain.mjs`) | done, `tests/chain.rs` |
| `src/nonkyc.rs` | Public book, market flags, assets | done; account side to do |
| deposit pool | Funded deposit keys of several sizes, ready to back a quote at once. No swap-code change needed: the listing proof binds `ks`, `recv_a` and the deposit key, not the price, so one deposit key can back successive listings (`Seller::new` + `prove_listing`). The bot must keep one live quote per deposit. | to do |
| quote requests | Server: request, answer, 15-min hold; page: "ask the bot" | to do |
| `src/main.rs` | Loop: poll requests, quote, list, step each swap through `Flow.sellerStep`, ledger | to do |
| seller | Port of `web/flow.mjs` seller steps; cross-tested against the JS taker on regtest | to do |
| ledger | Per swap: price, costs, break-even refill price, P&L in coin units; incidents | to do |
| refill | Resting limit orders at or better than break-even; XBT from pool income | to do |
| sweep | Above float + 9 XBT to Mike's profit addresses, 100% | to do |

## Live check, 2026-12-01

Mid 0.00301 BTC; NonKYC bids within 2%: 3.3 XBT; asks within 2%: 0.006 XBT.

| Bot | 0.25 XBT | 1 XBT | 2 XBT |
|---|---|---|---|
| sells XBT (stock from pool income) | +10.6% over mid | +2.7% | +2.1% |
| sells XBT (buy back on NonKYC) | no quote: asks too thin | no quote | no quote |
| buys XBT | −6.3% | −3.9% | −3.5% |

Small swaps are dear because the payout to the bot is priced so that even its highest-fee
version leaves no loss; a minimum swap of about 0.5 XBT keeps quotes reasonable. Buying XBT
back on NonKYC is not possible at these sizes today, so the XBT side relies on pool income.

## Pricing direction (Mike, 2026-12-02)

Goal: always make money, growing both the XBT and the BTC held; encourage users to trade with
the bot. So:

- **Every quote is honoured.** No declines for price moves. Price risk is removed by
  **hedging at commit**: when a buyer's payment confirms, the bot places the opposite NonKYC
  trade at once, as far as depth allows. Quotes are valid 15 minutes to pay.
- **Declines are for safety only** (the bot cannot lock safely: its own data fails, the stock
  was used); the buyer gets the payment back within the hour by the cooperative cancel.
- **Margin 1.5%** over every cost, shown plainly to users ("Lazarus bot: 1.5% + network fees").
- Next, in order: hedge at commit; per-trade ledger in coin units (XBT and BTC deltas, refill
  price, every fee); refills by resting maker orders near mid, never worse than break-even;
  margin that widens with recent volatility x hours open and narrows when calm (auto-tuned from
  the ledger's markouts); size tiers (fixed costs amortise); minimum swap ~0.5 XBT; batched
  withdrawals and low-fee consolidation; swap fee rate ~1.5x going with the ladder behind it;
  pool income as XBT stock booked at market; the bot taking underpriced LazSwap listings (buy
  low on the board, sell on NonKYC) as a second income.
- Price sources: NonKYC XBT/BTC book (BTCB2/BTC before 2026-12-02; where it refills) with guards: cross-check XBT/USDT /
  BTC/USDT, a short-term sanity band, and a second venue when one lists XBT. The LazSwap board
  is shown for comparison, never used as the price.

## Lazarus Pool miner perks (Mike, 2026-12-02)

Chosen: **tiered bot margin**, **higher caps for verified miners**, **a "Verified Lazarus miner"
badge** on their board listings. Not now: payouts swapped to BTC automatically.

- Tiers: 1.5% everyone; **1.0% Lazarus miners** (earned at least ~0.1 XBT from the pool in the
  last 30 days, to resist sybils); **0.5% supporters**, exactly the pool website's rule (Mike,
  2026-12-02): tips over the last 7 days of at least 0.5% of what the address earned in the pool's
  blocks over those days, all its machines together, and at least 1,000 sats
  (`pool/supporters.py`: SUPPORTER_DAYS 7, SUPPORTER_MIN_PERCENT 0.5, SUPPORTER_MIN_TIP_SATS
  1_000; the pool's own addresses always count). The bot does not recompute it: it reads
  `https://pool.lazarus-xbt.xyz/api/miner/<address>`, whose `support.supporter` is the website's
  verdict (read-only, cached a few minutes).
- Proof: automatic when the buyer's payment to the bot spends coins from a Lazarus payout or a
  DATUM coinbase (checked against pool payout records); otherwise a signed message
  (BIP-322 style) by a pool payout address. Opt-out, and say plainly on the page that the check
  links pool and swap (already public on chain).
- Needs: read-only pool data per address (payouts, coinbase outputs, tips, last 30 days): check
  what the pool API exposes before building.
