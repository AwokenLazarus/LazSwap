# Bot audit 2026-12-02: what was done about each finding

This responds to `docs/audit-bot-2026-12-02.md` (branch `botaudit-2026-12-02`, commit
`feaedf4`). The report's tests are in `bot/tests/audit_bot_launch.rs`, with regression tests for
the fixes added. The bot stayed unfunded and paused (`PAUSE` file) throughout.

| Finding | Status | What changed |
|---|---|---|
| H1: renewable unpaid holds give a stale-price option | **Fixed (bounded)** | Server: a listing can now carry a `ttl` (at least 30 min). No hold may start or be extended within 20 minutes (RESERVE_SECS) of its end. After the end, only the last holder may take, and only within 45 min (TAKE_GRACE); the watchtower expires it after that. The bot lists with a 45-minute life and replaces each listing (same deposit) when 25 minutes are left, so its listings can be held all along. The board hides an open listing that can no longer be held. The free option is now at most about 90 minutes from listing to the latest take (tests in `server/test/api.test.mjs`). The 3–8 h "walk away after the bot locks" option stays: it is protocol-level. It is weighed by the loss pause below. |
| H2: spoofable depth, no hedge | **Mitigated** | `price::worst_over`: a listing uses the quote worst for the bot over 15 minutes, after 5 minutes of warm-up. A spoof must stay on the book, open to fills, for the whole window. The exchange's XBT/BTC mid must also be within 5% of XBT/USDT over BTC/USDT, or there is no price. Test `h2_fix_…`. Hedging at commit is still not built. |
| H3: daily cap not a hard cap; loss pause not wired | **Fixed** | The volume is counted ahead: swaps paid in the last 24 h (by `paid_at`, when the bot first sees the payment), plus every listing on the board, plus the new one, must stay ≤ 12 XBT. There is a ledger of finished swaps, marked at the mid when each finished (`ledger-<id>`). `limits::allowed` is now wired in: per-swap cap, 30% stock share, and the 0.5 XBT daily loss pause. On a loss pause the bot writes `PAUSE` itself, takes listings down, and declines paid-but-unlocked takes. |
| H4: host compromise means the whole hot wallet | **Open: Mike's decision** | It is the accepted host design (agent SSH to the Pi). Options are in the hand-off. The float is kept small in the meantime. |
| M1: float withdrawal to a mutable file, whole balance | **Fixed** | The destination address is pinned in the script, with a BIP-173 checksum check. Totals are capped: 7.5 XBT sold across all orders, 0.0205 BTC withdrawn whatever the balance (counting earlier withdrawals). There is a single-instance lock, and the destination file was deleted. |
| M2: a crash after listing orphans a slot | **Fixed** | The record (seller state and token) is saved as `pending-<deposit>` before the POST. On the next listing of that deposit, the server names the orphan, which is adopted if its `ks` matches. The 30-minute life also ends any orphan quickly. |
| M3: an unseen signed lock is treated as "untouched" | **Fixed** | A lock not seen by the deadline is no longer marked Expired. The bot sweeps the lock's exact inputs back to the refund address, which voids the lock, and ends the record only when that sweep has 2 confirmations. If the lock appears meanwhile, the swap goes on as locked. |
| M4: twenty inputs for a small top-up; dust | **Fixed** | `pay` picks only enough coins for the amount plus a few inputs' fee, and uses all coins only if that falls short (test `m4_fix_…`). Coins under the dust limit are left out of deposit totals. |
| M5: outages not a consistent safe pause | **Fixed** | The last good price time is kept in the store across restarts. Fee or chain read failures now fail closed (listings come off) instead of skipping the round. While paused, paid-but-unlocked takes are declined (the bot's decline path, using the server's `/decline` and the taker crate's `Seller::decline`). There is still no alert mail; failures go to the journal. |
| L1: `cargo test --release` E0463 on 1.99.1 | Not reproduced | Passes on the toolchain here (1.100.1). The debug `cargo test` is the gate. |

New cross-test case: **bot declines** (`bot/regtest/cross.mjs`). The Rust bot declines a paid
buyer, and the page's buyer sends the cancel and gets its payment back at once. The bot then
never locks for that payment and takes its deposit home.

## Re-audit (branch `botreaudit-2026-12-02`, `faa93f5`): what was done

| Finding | Status | What changed |
|---|---|---|
| N1: volume race; refunds and free options outside the loss pause | **Fixed** | A take found while cancelling is added to the day's paid volume at once. The ledger books each swap when the bot **locks** for it, marked at that moment's mid (so what a stale price cost shows), with the lock's fee. At its end it books the payout fee (done), or reverses the booking and books the fees of the lock and the way back (refunded or voided). The limits see one net result per swap. Inventory markouts after a refund are holding risk, not a trade: they are left to the stock limits. |
| N2: five-minute warm-up; gaps | **Fixed** | Warm-up is the full 15-minute window. Any gap longer than a third of the window (the bot down, or no price) starts the window again (test `n2_fix_…`). A spoof kept up, and fillable, for 15 minutes still passes by design. Hedging is still to come. |
| N3: open orders not counted; short withdrawal history | **Fixed** | Every order and withdrawal is written to a local ledger (`~/.config/swapbot/nonkyc-float-ledger.json`) **before** it is sent. The caps take the larger of that ledger and the exchange's history. Open and partly filled orders count at their full quantity. Withdrawals are read 500 deep. Any read error refuses (checked offline with a mocked exchange). |
| N4: an earlier void sweep forgotten | **Fixed** | Every void txid is kept and checked. While any of them is seen, the newest is sent again and no replacement is made. |
| N5: a crash after decline strands the record | **Fixed** | `decline` treats the server's 404 (no swap: an earlier decline went through) as back to listed. The normal step already did. |
| N6: a pending record overwritten | **Fixed** | One pending record per attempt (`pending-<deposit>-<random>`), all checked on a 409. Matching is on `ks`, `recv_a`, the amounts and the chains. All are dropped once a listing of the deposit succeeds or is adopted. |
| N7: 6 XBT disables the 2-XBT slot | **Changed** | The default ladder is now sells of 0.5, 1 and 1.5 XBT and buys of 0.5 and 1 XBT, which fits a pilot float of about 6 XBT. |
| L1 | Not changed | Toolchain-specific (1.99.1). The debug test run is the gate. |

## Review 3 (branch `botreview3-2026-12-02`, `701229b`): the three conditions

Verdict was GREEN WITH CONDITIONS. Each condition:

| Condition | What changed |
|---|---|
| **R1: void-sweep finality in `Locked`; fee-bumping stuck sweeps** | `Locked` now checks every void txid first. If any has 2 confirmations, the record ends as `Expired` (and `void_confirmed` is kept). A seen-but-unconfirmed sweep is replaced only when it has waited over 2 h (`VOID_BUMP_AFTER`) and today's rate is more than 1.25× its rate. The replacement pays at least 1.5× the previous rate. Every sweep stays on the watched list. |
| **R2: volume per buyer payment** | `Record.payments` keeps each lock A txid with its own first-seen time, recorded when the take is read and when declining. `paid_at` is cleared whenever the listing goes back on the board. The day's volume sums the payments of the last 24 h, plus a take seen but not yet read. |
| **R3: real fees and commitment-time prices** | New `bot/src/ledger.rs` (pure). It reads each fee from its transaction (inputs less outputs): the lock (from its exact input coins), the payout rung that confirmed, the refund, the void sweep that confirmed, and each deposit funding payment (`ledger-fund-…`). A void books only the sweep's fee: the lock never confirmed, so it cost nothing. The booking is at the mid sampled within 5 minutes of `locked_at` (24 h of samples kept in `state`). With no such sample, it uses the mid since the lock, or now, that books the worst result for the bot. |

Tests: `bot/tests/review3_fixes.rs` covers fees from transactions, a completed sale with a 10x payout rung, refunded and voided outcomes, the exact 0.5-XBT pause boundary in both directions, and the commit-mid choice. The reviewer's `review3_bot.rs` tests pass too: 31 Rust tests and 140 JS tests in all.

## Conditions check (branch `botcheck-2026-12-02`, `5a9ccc0`): RED on two edge cases

| Finding | What changed |
|---|---|
| **R2 / C1: rejected or vanished takes escape the daily volume** | The payment is recorded by txid as soon as the take is read, **before** `check_take`, so a rejected take still counts. `Record::back_on_board()` (called by every return to `Listed`) keeps the time of a payment that was seen (`paid_at`) but never read, in `unknown_paid`. `Record::payment_times()` gives each payment once: read ones by txid, unread ones by time, and a current seen-but-unread one. The service sums these for the day's volume. Tests in `bot/tests/conditions_check.rs`: reject, request gone, repeated payments across a restart, and dedup. |
| **R1 / R3 / C2: legacy single-field `void_txid`** | `Record::void_candidates()` (`void_txids` plus `void_txid`, deduplicated) is used by `Locked`, by `void_lock`, and by end booking. End booking with no `void_confirmed` looks for a candidate with 2 confirmations. No such legacy record exists on the Pi (the bot has never traded), but the code now handles one. Test: candidate merge and dedup. |

## Conditions check 2 (branch `botcheck2-2026-12-02`, `5773037`): RED on two edge cases

| Finding | What changed |
|---|---|
| **C3: timestamp dedup loses a payment when the clock steps back or times are equal** | The read/unread state is explicit, and nothing compares times. `record_payment` takes the pending `paid_at` as that payment's time and clears it, even when the txid is already known (the same payment re-taken). `back_on_board` moves any pending `paid_at` to `unknown_paid`, unconditionally. `payment_times` = payments + unknown + pending. Tests: the reviewer's 10,000-then-9,000 case, equal timestamps (three payments at one second), and the same payment re-taken counted once. |
| **C4: legacy sweep replaced below its real rate** | `Record::migrate_void_meta` reads an old sweep's real rate from the sweep itself (its inputs from `coins`, less its outputs, over its vsize) and starts the 2 h wait at migration. With no sweep transaction or unknown inputs, the rate stays unknown and `void_lock` never replaces it, only sends it again. Tests: a legacy sweep at about 10,000 sat/kvB above both the listing's 4,000 and today's 6,000 (a replacement must then pay at least 1.5× it), and the unreadable cases. |

## Conditions check 3 (branch `botcheck3-2026-12-02`, `0fc2599`): RED on two Low edges

| Finding | What changed |
|---|---|
| **C5: an unseen legacy sweep of unknown rate could be replaced underpriced** | The decision is now `Record::void_action(seen_any, now, going)` → `Sweep` / `Wait` / `ManualCheck`. An earlier sweep of unknown rate is never replaced: if it is seen, wait; if not, `ManualCheck` (the record stops with its txids for a person). Test `c5_…` covers every branch: no earlier sweep, unknown seen / unseen, and known rate within 2 h, fees up only 20%, overdue with fees up over 25%, and none seen. |
| **C6: a known payment's consumed `paid_at` not saved before a fallible read** | `record_payment` returns true when the record changed: a new txid, **or** a pending `paid_at` consumed for a known txid. `step` saves on true before the chain read. Test `c6_…`: re-taken known payment → changed → saved and reloaded → counted once. |

## Conditions check 4 (branch `botcheck4-2026-12-02`, `5283a44`): RED on C7

| Finding | What changed |
|---|---|
| **C7: repeated unseen sweeps escalate the fee without bound** | `Record::void_action(seen_any, now, going, coins)` now returns `Sweep(rate)`, `Wait` or `ManualCheck(reason)`. With an earlier sweep of known rate, seen **or unseen**, the newest is sent again and nothing is replaced until `VOID_BUMP_AFTER` (2 h) has passed; a seen sweep also needs fees up over 25%. The replacement rate is max(listing, today, ⌈1.5 × last⌉). Above `MAX_FEE_RATE` (300,000 sat/kvB), or with a fee over 1/20 of the coins swept, a person decides; the bot never signs it. Inputs not all known → a person. Tests: `c7_…` (no per-round escalation, ⌈1.5×⌉, repeated unseen replacements always within the ceiling and 5% and ending in a stop) and the small-deposit fee-share case. |

## After the GREEN: only the two backed-up wallets (Mike, 2026-12-02)

Mike's rule: the bot uses **only** the two wallets in his Proton Pass item "LazSwap wallet keys"
(XBT `bc1q43m9c3lckw6t42xdd0drfmva3jyfwe8vxhk9fd`, BTC `bc1qrfjxk334rylt8e0g6tu5aljmljesh388qlzkgz`).
No other key may hold the bot's coins.

- **The wallet is the deposit.** Each listing is backed by its coin's wallet key itself:
  - there are no per-slot deposit keys and no funding payments;
  - the lock spends the wallet's coins and its change returns to the wallet;
  - the refund address is the wallet.

  The server allows one live listing per deposit, so the ladder is **one listing per coin** (sell
  1.5 XBT; buy 1 XBT once there is BTC), and `ladder.json` refuses a second listing on the same
  side. The funding code (`Slot`, `deposit_target`, `FUNDING_WAIT`, `ledger-fund-…`) is removed.
- **Backed-up check:** `SWAPBOT_DIR/backed-up` holds the fingerprints of the two keys,
  sha256(hex)[..8]. If the wallet's keys are not on it, the bot stays paused.
  `swapbot fingerprints` prints the fingerprints, never the keys.
- **On the Pi:** the keys were installed from the Proton Pass item, piped and never printed. The
  earlier Pi-generated keys, which were never funded, are archived in
  `SWAPBOT_DIR/archive-pi-generated-*` and backed up in Proton Pass as "LazSwap bot (Pi swapbot)
  wallet + deposit keys". They are not used.
- **Per-swap protocol keys** (the seller's `ks` in each lock) can't be avoided in an atomic swap.
  Coins in a lock go back to the wallet by the refund the bot signs when it locks, which the
  server also keeps and sends by its watchtower.
- **Cross test:** new cases "completes (wallet)" and "taker absent (wallet)", both directions.
  The deposit is the wallet and the refund address, holding more than the listing. Checked: the
  wallet keeps the rest after a sale, and gets all of it back after a refund.

## Several listings, all backed by the two wallets (Mike, 2026-12-02)

Mike: only the two wallets, but several listings of different sizes, all funded from them.

- **Server:** a request with the operator's code may hold up to `MAX_OPERATOR_LISTINGS` (8) live
  listings on one deposit. Everyone else keeps one per deposit. Test: "the operator's bot may
  back several listings with one wallet…".
- **Bot (`Bot.spare_wallet`):**
  - a lock spends only the coins its swap needs (`deposit_for`, plus 68 vB a further input), from
    coins no other live lock of the bot's spends (`reserved_coins`);
  - a shared wallet's remembered coins are never used as a fallback;
  - a lock the wallet can't cover yet (change from another swap confirming) waits, it doesn't
    stop;
  - `withdraw` is refused for a wallet-backed listing.
- **Service:**
  - the ladder is sells of 0.5 / 1 / 1.5 XBT and buys of 0.5 / 1 XBT; a slot's listing is the
    live record of that coin and size;
  - before listing, the wallet's confirmed coins must cover everything it already backs (records
    Listed or Taken) plus the new listing;
  - `swapbot split <coin> <sats> <n>` makes n coins of a size at the wallet's own address in one
    payment, and checks every output pays the wallet;
  - `Bot::adopt_pending` finds a crash-orphaned listing on the board by its seller key (the
    server no longer names one, as it allows several per deposit), and drops a pending record
    after 2 h.
- **Cross test:** "two listings on one wallet, both taken", both directions. One coin in the
  wallet; the second lock waits for the first one's change, then locks from it; both complete;
  the wallet keeps the rest.

## The exchange side: self-balancing wallets and round-trip pricing (Mike, 2026-12-02)

Mike: fund one side, and the bot balances the two wallets through NonKYC by itself; nobody can
empty one side and leave the bot stuck; pricing covers every cost of rebalancing; what is listed
must be what the exchange's book can take. None of this needs a person.

- **`bot/src/exchange.rs`:** the account client behind a trait (`Exchange`): balances, deposit
  address, limit order, order status, cancel, withdrawal, withdrawal txid, withdrawal fee.
  - **Signing:** HMAC-SHA256 of key + url + body + nonce. The nonce is in milliseconds and never
    repeats or goes back.
  - **Amounts:** parsed and written exactly, with no floating point for coins.
  - **Live check:** `examples/exchange_check.rs` is read-only. On 2026-12-02 it was run against
    the live account: signing accepted, balances zero, and both deposit addresses returned.
- **`bot/src/rebalance.rs`:**
  - **`plan`:** when a wallet's share of the total value (at mid) falls below 35%, move the heavy
    side back to 50%. Only free coins are used (confirmed, and not backing listings). A batch is
    1 to 3 XBT of value, and at most 9 XBT a day.
  - **`step`:** one batch at a time. Idle → Depositing → Trading → Settling → Withdrawing →
    Idle, or Hold. Each state is saved before the next action.
    - The payment to the exchange is saved as "depositing" before it is made.
    - Orders are limit orders that start passive (inside the spread) and step to mid, then to
      the touch, every 10 minutes, never past 1.5% from the mid when trading began.
    - A mid that has moved 5%, or 4 h of trading, ends the batch.
    - At the end, everything at the exchange is withdrawn.
    - A batch is done only when the exchange has sent every withdrawal and the chain shows each.
    - Waits that run out (8 h deposit, 6 h withdrawal) end in Hold for a person.
  - **Destinations:**
    - withdrawals go only to the bot's own two wallet addresses, derived from its keys;
    - the exchange's deposit addresses are pinned (`SWAPBOT_DIR/exchange-pins.json`), and any
      other address from the exchange is a Hold, with nothing paid.
  - **Cost:** each batch's cost (fees, spread, slippage) goes into the ledger as a loss
    (`ledger-rebal-…`) and counts towards the 0.5 XBT loss pause. Its volume counts towards the
    rebalancing day cap (`rebal-…`).
- **Pricing (`price.rs`):**
  - **Refill mode:** `XbtRefill::Book` is now the default. A sale of XBT is priced off buying it
    back on the exchange: the asks walked for the size, the trade fee, the XBT withdrawal fee,
    and the BTC deposit's mining fee. A purchase was already priced off selling into the bids.
  - **Fixed costs:** a batch's fixed costs are shared by size against the smallest batch
    (`batch_xbt` = 1 XBT), replacing the "one fifth each" rule.
  - **`price::after`:** the listings of one side draw on the same book in ladder order. Each is
    priced off what the earlier ones leave, and is not listed if that is not enough within 2%.
  - **Stock skew:** it now aims at half the total value per wallet.
- **Enabled only when** `SWAPBOT_DIR/nonkyc` (key:secret, 0600) and `exchange-pins.json` are
  installed. Without them the bot says "rebalancing is off" and lists as before.
- **Tests:** `bot/tests/rebalance.rs`, 10 tests with a fake exchange:
  - plans;
  - a whole batch each way;
  - price steps and the floor;
  - a market that runs away;
  - pinned addresses;
  - pause and no-price behaviour;
  - holds;
  - a refused withdrawal;
  - exact amounts;
  - book consumption.
- **Not exercised live:** order placement, cancel and withdrawal against the real exchange. They
  need coins there, so the first small batch is their first real run. `withdrawal_txid` reads
  the last 100 withdrawals.
- **Not built:** an instant hedge at the moment a buyer pays. That needs a standing balance at
  the exchange, which Mike's rule ("all funds in the two wallets") rules out. The price risk
  between a swap and the next rebalance is carried by the margin, the batch thresholds and the
  loss pause.

## Check 6 (branch `botcheck6-2026-12-02`, `e9c8969`, on `eeb8a82`): RED, C8–C13

| Finding | What changed (all at the commit named in the next review brief) |
|---|---|
| **C8: lock preflight, fee cap and pricing do not match the real inputs** | One function, `seller::lock_selection(free, amount, rate)`, is used both before listing and for the lock. It picks the smallest single coin covering amount + real fee, else the fewest of the largest, at most `MAX_LOCK_INPUTS` = 4. That is 153 + 3×68 = 357 vB, within the 350 vB the quote budgets for the lock, as funding payments no longer exist. It returns None if the coins do not cover it or the fee is over a tenth of the amount. Before listing, the coins every existing listing would be locked from are set aside with the same function, and a new listing must get coins of its own from what is left. Test `c8_…` includes the reviewer's 20-coin case. A lock that cannot be built yet (change confirming) waits, it does not stop. |
| **C9: `send` bypasses the backed-up rule** | `manual_ok` guards `send` and `split`: the wallet's keys must be on `backed-up`. |
| **C10: manual `send` against live listings** | `manual_ok` also refuses while any listing or swap of that coin is live. `wallet_coins` (every payment) never returns a coin a signed lock spends (`reserved_coins`). The rebalancer and the wallet reshaping spend only the coins left after every listing was given its own. `send all` is documented as 20 coins at a time. |
| **C11: a void leaves the server listing taken or abandoned, blocking re-listing** | The operator may now hold several listings on one deposit (the later change, "Several listings…"), so the stuck server listing no longer blocks the wallet. Slots re-list as soon as the local record is final. |
| **C12: the example makes a key on mainnet; its cancel self-sweeps** | On mainnet `regtest_seller list` refuses without `LAZSWAP_DEPOSIT_KEY`. With a wallet key, `cancel` of a listed record only takes it off the board. |
| **C13: the Pi ran a newer build than the one reviewed** | Builds were deployed while the review ran. The next brief names the commit and the hash on the Pi. |

**Also new (to be reviewed): wallet shaping.** When a listing cannot be given a coin although the
wallet's free coins hold enough, the service makes one payment from the wallet to itself, creating
a coin per such listing (`Ctx::split`, which checks every output pays the wallet). It does this
only when nothing of that coin is being locked for, and at most once in 30 minutes per coin.

## Shared exchange account (Mike, 2026-12-03)

The bot uses Mike's own NonKYC API key, so the account may hold his coins. `rebalance::Base`
records what the account held (free and in orders) when a batch began; the batch trades and
withdraws only what is there beyond that. Test: `coins_already_in_the_shared_account_…`.
Limit: coins Mike deposits, frees or buys on that account WHILE a batch runs look like the
batch's own and would be traded and withdrawn to the bot's wallets.

Correction: a 4-input lock is 357 vB, 7 over the 350 vB the quote budgets (stated above as within).

## Review 7 (branch `botreview7-2026-12-03`, `7c8de6e`, on `d697bf5`): RED, R7-1 to R7-12

| Finding | What changed |
|---|---|
| **R7-1** operator cap raced; leaked code floods the board | The operator's rights hold only for deposits pinned in the Worker (`OPERATOR_WALLETS`, the two wallets), which also need the wallet's key to prove. The cap is 8 compare-and-swap places per wallet (`takePlace`), and every status but ended ones holds a place. A request between its two writes keeps its place for a minute. Test: 20 at once, exactly 8 made. |
| **R7-2** coins recomputed, fees read twice | `Record.alloc`: the coins set aside when a listing is made, saved with it; its lock spends those. `reserved_coins` covers them for everything else. If they are gone: free coins, then (for a buyer who has paid) coins of listings nobody has taken. One fee reading for the quote, the check and the terms (`ListOpts.fees`). A listing whose coins are gone comes off the board. A paid buyer whose lock cannot be funded for 2 h is declined (paid straight back). |
| **R7-3** orphan lost once taken | The bot names its listing (`id`, pinned wallets only) and saves it before asking. `adopt_pending` looks it up by id in any status; dropped only on a 404 after 10 minutes. A slot with an unanswered listing is not listed again. |
| **R7-4** exchange writes not crash-safe | `rebalance.rs` rewritten. Every payment, order and withdrawal is saved as an intent (`Host::save`) before it is made. `ExErr::Refused` / `Unknown` are told apart. An order is found by the bot's own name for it, a withdrawal by coin, amount, address and not having been there before. The payment to the exchange is one signed transaction, re-sent until credited. Test: whole batches both ways, in markets that fill and never fill, with a crash (before/after), a lost answer (done/not done) or a refusal at every action; checked by three deliberate breakages. |
| **R7-5** refusal never reaches Hold | Every stage has a deadline; Settling ends in Hold with the reason. A person is mailed (`/api/operator/alert`). `swapbot resume` goes on from where it stood. |
| **R7-6** PAUSE / lost price | Pause, loss pause or no price: no new order; the resting one is cancelled, and the coins come home. Deadlines run with or without a price. |
| **R7-7** fail-open parsing and completion | Missing or malformed amounts are errors. A withdrawal is complete when the chain shows what it pays to the bot's wallet, and that amount is booked. Under half back is a Hold. |
| **R7-8** cost and volume | Value and mid are fixed when the batch begins; entries are keyed by batch id, written before the batch closes. |
| **R7-9** fee and depth budget | Lock budget 357 vB (4 inputs); margin over the whole cost, mining fees included; `Quote.book_xbt` (with fees) is what the ladder draws from the book. |
| **R7-10** spending races | One file lock for each round and every spending command. `send`/`split` need PAUSE. No batch starts in a round that reshaped a wallet. The coins of a payment to the exchange are reserved (`State::coins`). |
| **R7-11** client details | Amounts finer than a satoshi are refused. The nonce is still per process. Real order, cancel and withdrawal answers remain untested until the first small batch. |
| **R7-12** split falls short | Inputs are added until the real fee is covered. |

Also: `swapbot` mails a person for `Stop` errors and the loss pause (once a day per message).
The bot uses Mike's own NonKYC key (his choice); see "Shared exchange account".

## Pricing choice (Mike, 2026-12-03): always list, at a price that covers the refill

`max_impact` is 6% (was 2%). So that the refill a sale was priced for is really made, XBT may be
bought back above the near-market limit (1.5%) up to what the bot's own unfilled sales were paid,
less 1%, and for no more XBT than those (`rebalance::buy_back`, `Batch.limit`). Orders still start
passive and reach the limit only as the fourth step. Known: such a refill books as a loss against
the mid although the sale covered it, so the 0.5 XBT loss pause could trip after about 10 XBT of dear refills
in a day (the day's cap is 9). Alerts go to the Worker secret `ALERT_TO` when set.

## Taking other people's listings (Mike, 2026-12-03), branch `bot-take`

`bot/src/buyer.rs`: the buyer's half of `web/flow.mjs`, rule for rule (`Purchase`, `Bot::take`,
`Bot::take_step`): hold, pay, take, refund first until the secret is out, decline → cancel, claim
ladder, `lost` after repeated verdicts with the refund left at the server. Differences from the
page: the bot pays from its own wallet, so the payment is signed and saved before it is sent and
the refund and the take are made from it at once; its lock is 24 h.

When (`buyer::worth`): the listing must beat what the bot would itself pay or ask (price::quote at
the exchange round trip) by `TAKE_MARGIN` 3%, and beat the worst mid of the last 15 minutes by 3%,
watched without a gap. The service (`take_one`) takes at most one listing at a time and three a day,
never its own, never a seller who left it waiting in the last week, only funded, open listings with
25+ minutes left; within `limits::allowed` (per swap, stock share, loss pause) and the day's volume;
paid only from coins nothing else has a claim to (`spare`); its payment's coins are reserved until
final. Ledger: `ledger-take-<id>`, at the mid when taken. Purchases count as sales or purchases for
`buy_back`. `manual_ok` counts them.

Tests: `tests/buyer.rs` (worth), regtest `cross.mjs` "bot buying" × completes / seller declines /
seller absent, both directions (6/6), against the page's own seller.

Known: the seller has a free option while the bot's payment waits for its lock (about 4 h) — the 3%
margin pays for it; a seller who never answers locks the bot's payment for 24 h (one at a time,
three a day, and that seller is skipped for a week).

## Review 8 (branch `botreview8-2026-12-03`, `4b54daa`, on `bdfa6f5`): RED, R8-1 to R8-3

| Finding | What changed |
|---|---|
| **R8-1** listings priced from depth the rebalancer will not use | `rebalance::undo` (replaces `buy_back`): the bot's open position (XBT sold minus bought, by its listings, its takes and its batches) may be undone across the book up to `price::Config::max_impact` (6%), as far as the average stays within the deals' own price less/plus 1%, for no more XBT than is open; the limit is the level the refill needs, which the last order stage takes. Otherwise near the mid. Both directions. Tests: the reviewer's book, partial cover, band, under a batch, selling back; a batch reaching the cap with no more sent than is open. |
| **R8-2** Mike's open orders' proceeds | No batch starts while the account has any open order (held > 0). Mike using the account during a batch remains a documented limit. |
| **R8-3** deposit fee uncapped and unbooked | The payment to the exchange uses at most 4 coins and refuses a fee over 1% of the amount; `Batch.fee` keeps it and `Done::cost_xbt` includes it. `VB_DEPOSIT` 350 vB in pricing. |
| **R8-4** zero-conf completion | `Hands::received` counts a withdrawal only once it is in a block. |
| **R8-6** shaping fees | Booked as `ledger-fee-…`. |
| R8-5 | Real API answers: checked by the first small batches, one each way. |

## Review 9 (A: `botreview9-2026-12-03` `523c838`; B: `botreview9b-2026-12-03` `ed6d0ee`; both on `4f61ce9`): RED

| Finding | What changed |
|---|---|
| **R9-1** take payment: up to 20 inputs, no fee cap | The payment uses `seller::lock_selection` (at most 4 coins, the real fee, as `price::VB_LOCK` budgets) and refuses a fee over 1% of the amount; otherwise the listing is not taken. |
| **R9-2** take P&L gross, late loss ages out | `Purchase.got` is the confirmed claim's real output; `Purchase.returned` the buried refund or cancel, whose real output is what came back. The entry is dated when the purchase ends, so its loss counts that day. `undo` uses what really arrived. |
| **R9-3** cancel broadcast before saved | `cancel_tx` and Cancelling are saved before the broadcast, as `flow.mjs`. |
| **R9-4** take mid saved late | `Bot::take(…, mid, …)` saves it in the first record. |
| **R9-6** small | `VB_DEPOSIT` 357; `worth` sorts the samples and uses `abs_diff`/`saturating_sub`. |
| **First batches** (A and B) | `Cfg.first_batch` 1 XBT: until a batch has finished that way (`rebal-…` with `sold`/`bought` > 0), each direction's batch is at most 1 XBT. |
| **B9-1** a moved market refilled at the new mid; the pause never sees it | `undo`: with a position open, never beyond the deals' own price, and never at today's mid instead; if the book cannot give `min_batch` inside it, the size is 0 and nothing starts (also for an open position under a batch). `rebalance::open_loss`: what the open position would lose if undone at today's mid counts as a loss now in `limits::allowed` (a synthetic trade each round), so the 0.5 XBT pause sees the gap. Test: the reviewer's +8% sale with the book at +20% → no batch, loss counted, 6 XBT of it pauses. |

## Round 10 (A: `botreview10-2026-12-03` `d171fee` GREEN; B: `botreview10b-2026-12-03` `2a4e396` RED), on `2097f2c`

| Finding | What changed |
|---|---|
| **B10-1** a sale or take in flight is left out of the refill cap and the loss pause | `buyer::deals` (pure, tested): a listing counts from its lock (`lock_b_tx`) until Refunded / Expired / Cancelled; a take from its payment (Pay) until Refunded. A take whose payment is coming back (Cancelling, Lost) is not a position: its coins count as at home in the rebalancer's wallet totals. A take paid out but never collected is a ledger loss, not a position. `position` uses it for both `undo` and `open_loss`. Tests: the records the service stores — Locking / Locked / Done listings and Pay / Paid / Taken / Claiming takes give no batch and a counted gap after a 20% move; not-yet-locked, refunded, voided and coming-back ones are not positions. |
| B: a dust fill lifts the 1 XBT trial | The trial ends only after a batch that sold or bought at least half of `first_batch`. |
| B: `take_refund` marks Done without `got` | A buried spend of lock A that is not the bot's cancel means its own claim showed the secret: the phase goes to Claiming, where `got` is read from the confirmed claim. |

## Launch fix (after both GREEN on `318e6d6`, bot funded and unpaused 03:12 UTC)

| Finding | What changed |
|---|---|
| **L-1** nothing is ever listed: warm-up never ends | Rounds come every ~93 s. `worst_over` kept only samples inside the 15-minute window and required a span of 15 minutes, so the span was always just under it. It now also keeps the one sample just before the window. The worst price is taken over that one extra sample too, so it is never better for the counterparty than before. A gap over five minutes still restarts the warm-up. Tests: 93-second rounds list after 15–16.5 minutes; a spoof must now be held for the window plus one round; `review3_bot`'s 270→1200 s unbroken stretch now counts. |

## Launch fix 2 (after `becb05c`, deployed 03:53 UTC)

| Finding | What changed |
|---|---|
| **L-2** one large coin backs the smallest listing; the rest never list | After the 1-XBT deposit the XBT wallet's spendable coin was one 5.1 XBT change coin. The 0.5 listing (first in the ladder) took it, the 1 and 1.5 found no free coin, and shaping needed the free coins to cover all wanted sizes, so it never ran; every 45-minute refresh repeated it. `seller::listing_selection`: a new listing takes the lock's selection only if it is at most twice what the listing needs (else it is "unshaped" and the wallet is split first). `seller::shapeable`: the split makes coins for the longest prefix of the wanted sizes that the free coins hold, not all-or-nothing. The lock's own selection (`lock_selection`) is unchanged. The live 0.5 listing keeps its coin until its refresh. Tests: `tests/launch_coins.rs`. |

## Both directions: swaps the wallets absorb (Mike, 2026-12-03 ~00:00 UTC)

Mike: "we should offer both directions". Chosen: absorb small swaps, margin 4%.

| Change | Detail |
|---|---|
| `price::absorbed` | A swap is absorbed when the giving wallet keeps at least `absorb_floor` (35%, the rebalancer's `low`) of the total value after this swap **and every listing before it on the same side** (`Stock.committed`) are all taken: no batch is needed to undo it. Price: the mid with `absorb_margin` (4%) plus the stock skew, over the swap's own mining fees, never below cost at the guard rung of the payout ladder. `book_xbt` 0. No target (the buyer's own `worth` check) never absorbs. |
| `price::listing_quote` | The listing uses the book's quote or the absorbed one, whichever is better for the counterparty; without absorption, only the book's (the existing "always cover the refill" rule). `quote` itself is unchanged. |
| Service | Each side keeps `absorb_drawn` across the ladder like `book_drawn`. |
| What still bounds it | The 30% per-swap share, the day's volume, the 0.5 XBT loss pause, and B9-1/B10-1: an absorbed deal is part of the open position from its lock, so `undo` never refills past its price and `open_loss` marks it. |
| Tests | `tests/price.rs`: a thin book lists both directions at 4–5% from mid when absorbed; a swap that would leave a wallet under 35% is not absorbed (and the book rule then applies); earlier listings on the side are counted; the better of the two prices is listed. |

## Every round trip gains (Mike's goal, 2026-12-04)

Goal: "a bot that offers trades going both ways, but with margin to make sure we are always increasing the supply of both XBT and BTC".

| Finding | What changed |
|---|---|
| **G-1** the refill's `keep` was a fixed 1% | `rebalance::undo` refills a deal no further than its own price less (buying) or plus (selling) `keep`. Selling XBT back for BTC after the bot bought from a user costs the trade fee (0.25%) plus NonKYC's fixed 0.00005 BTC withdrawal, about 2% on a 1 XBT batch: more than 1%, so a refill "inside the deal price" could still lose about 1%. `price::refill_keep` now computes it per direction from the live withdrawal fees, the deposit's mining fee and the trade fee at the smallest batch (where fixed fees weigh most), plus 0.25%: about 1.55% buying back, about 2.3% selling back, today. Without fees or assets there is no market that round, so no batch starts. Test: at the cap `undo` allows, with every cost of the refill paid, the bot ends with at least what the deal brought in, both directions. |

## Review 14 (A: `botreview14` `4503452` RED; B: `botreview14b` `404cb30` GREEN), on `cc46cc0`

| Finding | What changed |
|---|---|
| **R14-1** the 35% floor ignored existing obligations | `buyer::owed`: one conservative tally per coin of everything still owed out of each wallet whose coins have not left it: live listings in Listed/Taken/Locking (`listing_owes`: amount plus lock fee, while their `alloc` or lock inputs are still among the wallet's coins), pending listings, the bot's own take payments at Pay, and a rebalancing deposit (amount plus fee) while its inputs are still there. The ladder's `committed` is that tally (less the slot's own live listing) plus the new listings priced before it this round; a live listing no longer adds its fresh quote. `take_one` gets each wallet's room above 35% after all of that and the round's new listings, and skips a listing whose payment (plus 1% for the fee) would not fit. |
| **R14-2** both coins not established | Own deals are booked net in `buyer::deals`: XBT sold includes its lock fee; XBT bought is less the payout fee (both make `undo` stricter). The guarantee is stated narrowly below. |
| **R14-3** a live book-priced listing could leave `book_drawn` | A live listing always keeps at least its whole size counted against the book, whatever its fresh quote. |
| **R14-4** the guard rung is non-loss, not 4% | Unchanged, and stated: the 4% holds at the ordinary payout rung; at the guard rung (3× payout fee) a quote is never below cost; above it, as for book quotes since review 3, nothing is promised. |

### What is and is not guaranteed (Mike's goal)

- **Each swap** is priced at least 4% better than the mid (absorbed), or at the cost of an immediate refill plus 1.5% (book), after its own mining fees at the ordinary payout rung.
- **Each refill** of the bot's own deals is capped by `undo` at the deals' price less `refill_keep` (trade fee, withdrawal fee, deposit fee at a 1 XBT batch, plus 0.25%). With the fees seen when the batch starts, a refill never costs more value than the deals brought in.
- **Both coins** grow through the 50/50 target: value gained stays in the wallets and the rebalancer keeps it split. Per trade, one coin goes down and the other up; a withdrawal fee is taken in the coin brought home.
- **Not guaranteed:** a market that moves past a deal before its refill (no refill happens: `undo` returns 0 and `open_loss` marks the gap toward the 0.5 XBT pause); fees that rise after a batch has started; payouts above the 3× rung; the ordinary 35/65 rebalance with nothing open (the opening split), which trades near the mid.

## Review 15 (A: `botreview15` `508cb14` RED; B: `botreview15b` `1ffe567` GREEN), on `b16b7a9`

| Finding | What changed |
|---|---|
| R14-1 rest: a deposit on Hold | `rebalance::State::deposit` finds the signed deposit inside a Hold too; `owed` counts it while its inputs remain. Test. |
| R14-1 rest: same-round lock fees | A new listing adds its lock fee (357 vB at the round's rate) to `absorb_drawn`, as `owed` counts it once it exists. |
| R14-1 rest: unconfirmed coins | The 35% floor (absorption and a take's room) uses confirmed coins only (`firm`), for what a wallet can give and for the total it is measured against. `listing_quote` takes `stock` for the book quote's skew and `firm` for absorption. |
| R14-2 rest: gross BTC | `buyer::deals` nets every fee on both coins: a listing's lock fee on what it gave, the payout at the guard rung (3×) off what it receives; a take's payment fee on what it paid, and until its claim is known, the claim at the guard rung off what it receives. Test: reviewer A's 315,123-sat sale is refilled for at most its 312,123-sat net proceeds. |
| R14-3 rest: a live sale's full draw | A live sell listing keeps `size + lock fee + XBT withdrawal fee` counted against the book. |

### Not guaranteed (added)

- An open amount under `min_batch` (1 XBT), or too little depth within the deals' cap: `undo` returns 0, so no refill and no completed round trip yet.
- A batch that mixes deals holds in total; one deal within it is not guaranteed on its own.
- The 0.5 XBT loss setting is a pause checked each round, not a hard cap: a gap can pass it before a round, and pausing does not unwind a position.

## Review 16 (A: `botreview16` `0814f28` RED; B: `botreview16b` `500aa00` GREEN), on `cd71132`

| Finding | What changed |
|---|---|
| R14-3 rest: later-live, pending and duplicate listings; saved lock fee | `buyer::book_reserve`: each of the bot's listings that is not over (and each pending one) reserves its refill on the book before any slot is priced: a sale's amount, its lock fee at its own saved rate, and the XBT withdrawal fee; a purchase's XBT. A live slot is repriced against the book less everyone else's reserve; only new listings add to it in the loop. Ladder order no longer decides who gets the depth. Test. |
| R14-1 rest: a deposit started later in the same round | **Accepted exception**, stated: the rebalancer starts a batch after the listings are decided, from free coins only (never a listing's set-aside coins). While that batch is out, the giving wallet can sit under 35% if listings fill at the same time. Those coins are in transit to come back as the other coin, which is the rebalancer doing its job; the floor is a projection for absorbing swaps, not a reserve of coins. Locks are unaffected: every listing's coins are set aside. |

## Mike's notes from the first live swap (2026-12-04), before announcing

The first live trade against the bot (Mike sold 0.5 XBT for 0.00131742 BTC, listing `87e733bd99…`) completed end to end. Mike's notes from it, all addressed here:

| Note | What changed |
|---|---|
| Payment seen | `flow.mjs` keeps `pay_seen_txid` as soon as the payment is in a mempool; the card shows "Payment seen on chain" with an explorer link; the pay box is replaced by it. |
| QR codes | Every pay box shows a QR of `bitcoin:<address>?amount=<coins>` (BIP21), drawn as SVG from the module matrix of `qrcode-generator` 1.4.4 (MIT, vendored as `web/qrcode.mjs`, UMD wrapper replaced by an export, no DOM or network use), plus Copy buttons. |
| Speeding up a payment | The take and the refund are made only from the confirmed payment, so a replacement before confirmation that still pays exactly the amount to the lock is already safe. The page now says so (RBF or CPFP), instead of forbidding it. |
| Emailed backup | "Email me an encrypted backup": encrypted in the browser (PBKDF2-SHA-256 600,000 rounds, AES-256-GCM, passphrase never sent), relayed by `POST /api/backup` (only the `LAZSWAP-BACKUP-1:` form, ≤ 48 KB, checked address, 6/hour/IP and 6/day/address, nothing stored). "Restore from emailed backup" decrypts it back. Offered after a take or a listing when an email is given; the file download stays. |
| Explorer links | Every transaction on the card links to mempool.lazarus-xbt.xyz (XBT) or mempool.space (BTC): payment (confirming), payment, seller's lock, collection, payout, return, the copy's refund. The three status emails link theirs too. |
| States and auto-collect | "The seller's lock is confirming: n of N. This page collects your coins by itself once it is confirmed; there is nothing to press." is distinct from "Collecting your coins now". The buyer's email no longer says "ready to collect" while the lock confirms: it says the lock is confirming and the page collects by itself (subject "The seller has locked: your LazSwap swap"). |
| Market distance | Each listing shows its price's distance from NonKYC's mid ("+4.8% vs NonKYC"), coloured for the person who takes it. |
| 6 XBT confirmations | `CONFIRMATIONS.xbt` 6 in the page (and the status line, journey and How it works); `conf_xbt` 6 in the bot. |
| Replay | **Bot:** a BTC coin whose outpoint is also unspent at the BTC wallet's address on the XBT chain is never spent automatically; if that cannot be read, no BTC is spent that round. **Page:** a payment that exists on the other chain, or spends coins the other chain has, gets a refund for the copy signed the other chain's way (`taker_refund_twin`, new in the wasm), sent there from the refund time until buried (`twinStep`, also after the swap is done). A **Bitcoin** payment like that stops before the seller (the seller's collection would be valid on XBT and could take the copy): both copies come back at the refund time. An XBT one goes ahead (its signatures do not carry over). **Server:** refuses a take whose Bitcoin payment exists on XBT. |
| A held listing repriced | **Server:** a listing cannot be cancelled while held, nor for `TAKE_GRACE` (45 min) after the hold ran out, while its holder may still take it. The bot's reprice of a held listing is therefore refused and retried; the buyer's payment can no longer find the listing gone. |

Not done: the coinjoin service (later work, research first).

### Follow-up to round 18 (after `8ed7bb8`)

| Finding | What changed |
|---|---|
| Note 10 (Mike): a sped-up collection shows twice in a wallet | The buyer's page records which claim version is on chain (`claim_live_txid`, its amount `claim_live_sats` via `paidBy`, its step). When it is not the first, the card says the collection was sped up, the earlier version is replaced and will never arrive, and the user receives the amount once; both linked. River had credited both versions (131,442 + 130,842) though only 130,842 exists on chain. |
| Bug: `inputsOf` read the wrong txids after the first input | `i += 2 * varint() + 8` takes `i` before `varint()` advances it, so every input after the first was misread; the replay check could miss pre-split coins in a multi-input payment. The length is now read first (also in `paidBy`). `web/test/parse.test.mjs` checks both on real transactions from the first live swap (a 7-input XBT payment, a Bitcoin claim). |
| Regtest cross: "bot declines" failed both ways | The cancel guard kept a hold alive after its take was declined or rejected. A taken listing that goes back to open now clears `reserved_until`: the hold was used. Server test added. |

## Review 18 (B: `botreview18b` `5f70f5f` RED; A: interrupted by a tool error, restarted), on `8ed7bb8`

| Finding | What changed |
|---|---|
| **B18-1** a Bitcoin payment spending pre-split coins reaches the seller unless the payment itself is on XBT; a failed read counts as "not a copy" | **Server:** the take of a Bitcoin payment is refused if the payment or any coin it spends exists on XBT (`inputsOf`, now in `web/chain.mjs`, shared); an unreadable XBT chain refuses with 503, never "not a copy". **Page:** the same check, and a failed read waits ("Checking that it cannot be copied…; trying again") instead of posting the take. Tests: server (input on XBT; XBT down), page (XBT down → waits, then takes). |
| **B18-2** an XBT QR is a `bitcoin:` URI a BTC wallet would pay | Mike chose: QR kept, plus a safety net. **Label:** "Scan with your XBT wallet only… a BTC wallet would send BTC here, which only comes back at the refund time." **Safety net:** `twinStep` now watches the swap's payment address on the OTHER chain for any coin (a replayed copy or a wrong-wallet payment), signs a refund for each with `taker_refund_twin` from that coin's own transaction, and sends it there from the refund time until buried; in every phase, and for a week after the refund time on finished swaps (the page's timer keeps checking those). The refund goes to the same refund script, which on the other chain is the same key's address; the card says so. Test: a BTC payment to an XBT swap's address comes back. |
| (from `0ff0485`) | Note 10, `inputsOf`/`paidBy` fix, a used hold cleared on decline/reject. |

## Review 19 (A: `botreview19` `d9c6ed5` RED; B: `botreview19b` `21acfd7` RED), on `2b84860`

**What is at stake, by direction.** XBT and BTC share history to block 961,639; XBT accepts a legacy `SIGHASH_ALL` signature, Bitcoin does not accept XBT's `ALL|UNIFIED`. So:
- A **Bitcoin** payment (or a bot Bitcoin lock) that can be replayed onto XBT, with a Bitcoin claim replayed after it, loses the **XBT copy**: the same number of sats in XBT, about 1/360 of the BTC's value (0.0015 BTC → ~0.0015 XBT ≈ 0.000004 BTC).
- An **XBT** payment replayed onto Bitcoin creates a **Bitcoin copy** worth ~360× the payment; no XBT signature can spend it there, so only the page's twin refund recovers it.
- **BTC sent by mistake to an XBT address** (a scanned QR) is worth ~360× an XBT amount.

| Finding | What changed |
|---|---|
| **R19-1** (A) the bot's twin guard covered only new allocations | `seller.rs`: at the lock itself, for a Bitcoin lock, the wallet's coins also unspent at its address on XBT are left out, whatever was saved, pending, or picked as a fallback; an unreadable XBT view means no lock yet ("Waiting to check the XBT chain…"). Value at stake as above: the XBT copy. |
| **R19-2** (A) the XBT seller-deposit QR promised a refund it did not have | `depositTwinStep`: a seller's deposit address is watched on the other chain while the listing lives and a week after (and on demand); coins there are swept back at once (no time lock) to the seller's refund script, signed that chain's way, at that chain's fee rate (`seller_withdraw_twin`, new in the wasm). The QR text says so for sellers, and the buyer's text says its refund time. Test: BTC sent to an XBT deposit comes back on the BTC chain. |
| **R19-3** (A) a copy first seen after the one-week window was not refunded | A copy's refund is signed when the payment is seen (from the payment itself) and kept; refunds already made are sent whenever the page is open, with no cutoff; only scanning for *new* coins stops after the week, and "Look for coins sent here by mistake" scans at any time. Test: a copy put on XBT 30 days later comes back. |
| **B19-1** (B) a Bitcoin payment whose direct parent is Bitcoin-only but whose ancestry reaches pre-split coins | **Accepted residual, stated.** Proving a coin Bitcoin-only means walking its ancestry until a branch that cannot be replayed, which has no bound. The direct-parent check stays (it catches pre-split coins spent directly, the common case of an old wallet). What is at stake in the remaining case is the XBT copy, ~1/360 of the payment's value, and it needs someone to replay the whole chain of ancestors. The page's "How it works" tells holders of old coins to split them first. |
| (A) wording | The status line and "How it works" now say: a payment is passed to the seller after 1 confirmation; a seller locks after 6 (XBT) / 2 (BTC); the buyer collects after as many. |
| (A) sped-up note shown when the base claim confirms | Shown only when the version on chain is a later step (or none is seen yet and a later one was sent). |
| (A) accepted and stated | The `/api/backup` relay is unauthenticated, fixed-content, capped per IP and per recipient. Rotating holds can delay a seller's cancel (holds were already a liveness surface; per-listing hold limits apply). A payment confirming after `reserved_until + TAKE_GRACE` can find the listing cancelled; its timed refund applies. Server input checks cost `3 × (inputs + 1)` explorer requests per Bitcoin take. |

## Review 20 (A: `botreview20` `28fa44b` GREEN; B: `botreview20b` `71e933a` GREEN WITH CONDITIONS), on `fea8b18`

| Finding | What changed |
|---|---|
| **B20-1** (condition) a seller's wrong-chain sweep of a shared outpoint spends the real deposit | A Bitcoin signature is valid on XBT: sweeping, from Bitcoin, an outpoint that is also unspent at the deposit on XBT would move the real XBT deposit (to the seller's own refund address). `depositTwinStep` now leaves out any coin still unspent at the deposit on the listing's own chain; if that chain cannot be read, nothing is swept. Test: a deposit funded from pre-split coins (the same funding on both chains) is not swept. |
| (A, hardening) unbounded sweep | At most 20 coins a sweep; the rest the next time. |
| (A, hardening) the scan button said it looked when the chain was unreadable | With the button (`force`), an unreadable chain is reported; the timer retries quietly. Test. |
| (A, noted) no fee bump for a deposit twin sweep; nonstandard multi-output payments to a lock | Left as stated: the sweep is rebroadcast as signed; a payment with two outputs to the same lock is not refunded automatically. |

## Dollar values on the board (Mike, 2026-12-04), after both GREEN on `d371506` (deployed)

Mike: instead of "+x% vs NonKYC", show what each side is worth in dollars.

| Change | Detail |
|---|---|
| Server | `GET /api/price` adds `btc_usd` (mempool.space `/api/v1/prices`, Worker fetch cached 120 s, 5 s timeout), `xbt_usd` (= `btc_usd` × NonKYC mid) and `usd_source`. A failed or absurd USD price (outside 1,000–10,000,000) leaves them `null`; the market price still comes. Display only: no swap, quote or bot decision uses it. Test. |
| Page | Each listing shows "≈ $" under "You get" and "You pay"; the take form shows it under both big amounts. The "% vs NonKYC" tag is gone. Without a USD price nothing is shown. |

## Chinese (Mike, 2026-12-04): "a Chinese version of LazSwap for IPs detected in China, same as Lazarus pool site"

| Change | Detail |
|---|---|
| `site/app/i18n.mjs` (new) | Language: `?lang=zh|en`, else the `lz_lang` cookie (domain `.lazarus-xbt.xyz`, shared with the pool site, same values `zh-CN`/`en`), else a Chinese browser, else a China IP (`loc=CN` from Cloudflare's same-origin `/cdn-cgi/trace`; unknown → English). A 中文/EN button switches, sets the cookie and reloads. In Chinese, a MutationObserver rewrites shown text nodes and `placeholder`/`title`/`aria-label` by exact string or by pattern (amounts, times, ids captured and kept). Never `code`, `textarea`, inputs' values, `svg`, addresses or links. Unknown text stays English. English visitors: nothing changes. |
| `ui.mjs` / `index.html` / `style.css` | `startI18n()` at start; the button in the top bar. No swap, server or bot code changes. |
| Checks | Headless Chrome: every tab and sample swap cards in Chinese with no English left in visible text; a China IP with an English browser gets Chinese; a US visitor stays English; the toggle works both ways and sets the shared cookie. |

### Review 23 (A: `botreview23` `9cf7846` GREEN WITH CONDITIONS; B: `botreview23b` `fdb3955` GREEN), on `08ccbf1`

| Finding | What changed |
|---|---|
| **R23-1** the dynamic wrong-chain / wrong-wallet cards stayed English | In Chinese, `ui.mjs` writes the `twin_refunds` and `deposit_twins` cards whole (pending and done, copy and wrong wallet, buyer and seller), with the same links in the same places, including the refund time, the refund address on the other chain, opening the key in the other coin's wallet, and keeping the page or the backup. Checked in Chrome. |
| **R23-2** mixed-language seller statuses | "Waiting for N sats at the deposit address (confirmed)." and "Funded and on the board. Waiting for a buyer." translated whole (the broad partial pattern is gone); a line of " · "-joined parts (the Sell price line) translated part by part when its parts are known; the beta-limit part, the USD title and the release title added. Raw error text from explorers or the server after "等待中：" stays as it is. |
| **R23-3** a malformed `lz_lang` cookie rejected `startI18n` | The decode is guarded; a damaged cookie is ignored. Checked in Chrome (no page error). |

### Review 24 (A: `botreview24` `bb0b340` GREEN WITH CONDITIONS; B: `botreview24b` `90d75cc` GREEN), on `a302247`

| Finding | What changed |
|---|---|
| **R24-1** the China-IP check answers after the first draw; cards written whole in English stayed English | `useZh()` dispatches `lazswap:lang` when the language actually changes; `ui.mjs` redraws the swap cards on it (a hidden tab draws in Chinese when opened). Regression check `scripts/check-zh-delayed.mjs` (Playwright, a 3 s late `/cdn-cgi/trace` answering `loc=CN`, English browser, a buyer and a seller wrong-chain card saved before the page starts): passes with the fix; **fails** on `a302247`'s `ui.mjs` (2 cards left with English sentences). Not part of `node --test` (needs Chrome). |

## Live finding (2026-12-04 ~09:30 UTC): a batch never stepped its price

The 3 XBT XBT-to-BTC batch was credited and placed a passive sell at stage 0 (just under the ask). After 10 minutes the bot cancelled it, as designed, to step the price. NonKYC reports a cancelled, unfilled order with `remainQuantity` **0** (raw `/getorders`: `executedQuantity` 0.00, status Cancelled). The step rule was `if x.remaining == 0 { stage } else { stage + 1 }`, so every cancel looked filled and the batch stayed at stage 0, reposting above the bids three times. (The earlier 2 XBT batch did step: its orders partly filled.)

| Change | Detail |
|---|---|
| `rebalance.rs` | The stage steps on when the order filled less than it asked (`x.executed < o.xbt`), whatever `remaining` says. |
| Test | `tests/rebalance.rs`: the fake exchange gains `cancel_shows_nothing_left` (NonKYC's report) and `sell_fills_at_most` (buyers at the bid). The batch reaches stage 2 and sells. With the old rule the test fails. |
| Live impact until deployed | None lost: the stuck batch ends at its 4-hour trading limit and brings the 3 XBT home (one withdrawal fee). |

## Bot listings labelled (Mike, 2026-12-05): "indicate which trades are from our bot … don't erase any current non-bot listings"

| Change | Detail |
|---|---|
| Server | `GET /api/listings` and `GET /api/listings/<id>` add `bot: true` when the listing's deposit script is one of `OPERATOR_WALLETS` (the deposit proof already shows the lister holds that key). A response field only: no stored listing is read differently or written. Test: a bot listing is `bot: true`, another is `false`, and the other listing's stored record is unchanged. The public-fields test now expects `bot`. |
| Page | A pill per listing: "🤖 Lazarus bot" (title: answers within minutes, any hour) or "Trader" (title: answers when they come back; otherwise the refund at the refund time). Chinese: "🤖 Lazarus 机器人" / "个人卖家". |
| Deploy order | Server first (until it sends `bot`, the page shows every listing as "Trader"), then the site. |

## Top-right tag (Mike, 2026-12-05)

The header tag reads "Beta" (Chinese "测试版") instead of "Beta · test amounts only". The beta per-listing limits are unchanged and still stated in "How it works" and enforced by the server and the Sell form. The "Preview · not open yet" tag shown while LazSwap is closed is unchanged.

## Take margin 3% → 2% (Mike, 2026-12-05: "I want more volume to attract more users")

`buyer::TAKE_MARGIN` 0.02. Everything else in `worth()` is unchanged: every fee on both coins, the exchange's trade fee and withdrawal, the worst mid of the last 15 minutes, the book's own guards. Measured cutoffs vs mid, 2% (3% before): 0.5 XBT +4.1%/−5.1% (+5.2%/−6.0%); 1 XBT +3.8%/−4.6% (+4.9%/−5.5%); 3 XBT +2.9%/−3.1% (+3.9%/−4.0%). Test: `a_two_percent_bargain_after_every_cost_is_taken`. Accepted risk, unchanged in kind: a taken seller holds a free option for up to 24 h; at 2% the cushion against that is one point thinner.

## Rebalancing by taking listings (Mike, 2026-12-05: "Bot can also take listings to re-up after someone takes the bot's listing, to rebalance wallets, so long as trade is good")

| Change | Detail |
|---|---|
| Rule | `buyer::rebalances`: the listing is at least `REBALANCE_MARGIN` (1%) better than the worst mid of the 15-minute window, after the bot's lock fee and the payout fee at the guard rung. No exchange cost is counted: the take replaces a batch on the exchange. |
| When | `take_one`: the listing gives the coin the bot is short of (`need`: how far each wallet is under half the total value, confirmed coins plus coins on their way back from the exchange, as the rebalancer counts them), and `amount_b` is under twice the shortfall, so the wallets end nearer even than they started. If the position cannot be read, `need` is (0, 0): no rebalance takes. |
| Unchanged | Every other guard: the paying wallet keeps 35% (`room`), open/daily take caps, `limits::allowed`, the daily XBT cap, shy sellers, 25 min left on the listing, the four-coin and 1% fee limits on the payment. The round-trip rule (`worth`, 2%) still takes any listing that clears it. |
| Log | "took listing <id> to rebalance" when only the rebalance rule passed. |
| Tests | `a_rebalance_is_taken_one_percent_better_than_the_market_after_its_own_fees` (3 XBT: +2.6% taken, +1.0% not; worst mid decides; no full window, no take; the same listing fails `worth`). |

## Market section (Mike, 2026-12-05: "charts to show trade volume, price changes, etc... tools to help inform users")

| Change | Detail |
|---|---|
| Server | `GET /api/market` (Cloudflare cache 300 s, read rate limit as the board): NonKYC's public candles (30 days hourly, 24 h at 15 min; `env.candles`, no key) and the finished swaps (`done` listings, newest 2000) as `{at, xbt, btc, sold}` only: no ids, no addresses, no scripts. Bad candle points dropped. No price history: `prices: null`, swaps still shown. Test: fields, filtering, the outage case. |
| Page | `site/app/market.mjs`: above the board, three tiles (NonKYC's price; the board's best price to buy and to sell XBT, funded open listings only, with the dollar difference per XBT); below it, "Market activity": 24h/7d/30d, totals tiles, the price line with each swap as a dot (swaps more than 20% off the exchange price at the time, the first small tests, are counted in volume but not drawn, and the chart says so), XBT per hour/day bars, hover tooltips, and the swaps as a table. SVG drawn in the page from text nodes and attributes; no third-party code, no innerHTML. Fetched at most every five minutes. |
| Colours | Price line oklch(66% 0.11 235), swaps and bars oklch(66% 0.115 84): the dataviz validator passes lightness, chroma, colour-blind separation (ΔE ≥ 19.8), normal vision and contrast on the dark surface. |
| Chinese | All strings in `EXACT`/`PATTERNS`; dates in zh-CN. Existing keys untouched (checked for duplicate keys: none). |

### Review 30 conditions (both GREEN WITH CONDITIONS)

| Condition | Fix |
|---|---|
| `id="market"` already the Sell form's price line (A) | The section is `#activity` / `.activity`; the Sell line's `#market` / `.market` are as before (its CSS rule untouched). Checked: the Sell price line and the charts both render. |
| Empty board: Market stays "Loading…", stale tiles (A, B) | `loadBoard` draws the snapshot and loads Market before the empty-board return. Checked with an empty board: charts load, tiles read "no listing". |
| Two strings untranslated (A) | The load error is one fixed string, translated. The translator never enters SVG, so `market.mjs` picks the charts' `aria-label` in the page's language (`L(en, cn)`). |
| Malformed `/api/market` throws (A) | `clean()` keeps only well-formed points and swaps (finite numbers, price between 0 and 1); a response without `at` is "Could not load the market data."; drawing is wrapped too. Checked `{}` and a mix of bad and good swaps: no page error, the good swap shown. |

## Coin names and the coin check before paying (Mike, 2026-12-05)

Mike: label the chains "Bitcoin XBT" and "SHA-256 SPM", and warn that other exchanges and wallets call SPM "BTC", so nobody sends the wrong coin.

| Change | Detail |
|---|---|
| Names shown | Chips: "Bitcoin XBT" / "SHA-256 SPM"; tickers in running text and amount fields: XBT / SPM; prices "SPM per XBT"; the NonKYC tile leads with "1 SPM = N XBT". A note under the heading: SPM is the SHA-256 chain, which most wallets and exchanges call "BTC" or "Bitcoin"; both use `bc1` addresses. Internals unchanged: `xbt`/`btc` in the API, bot, storage and URLs. |
| Before every payment address (`payBox`) | A warning naming the coin and what wallets call it, and a button ("I've checked: my wallet is sending SHA-256 SPM (shown there as BTC)" / "… Bitcoin XBT"); the address, amount and QR code appear only after it, remembered for that address while the page is open. |
| QR codes | The address only. Before, a `bitcoin:` link (BIP21) for both chains, which a phone opens in its default wallet, usually an SPM ("BTC") wallet even for an XBT payment. The amount is shown and copied separately, and the box says so. |
| Messages | Flow fee/amount messages and the server's beta-cap message name SPM/XBT. Tests updated. |
| Chinese | 比特币 XBT / SHA-256 SPM; every changed string re-keyed (81 ticker replacements plus new entries); no duplicate keys; a scan of all three tabs in Chinese leaves no untranslated English. |
| README | First line and beta cap use the new names; a note that internals keep `xbt`/`btc`. |

### Review 32 condition (B: GREEN WITH CONDITIONS)

Every place that names an SPM wallet now says it shows the coin as "BTC": the wrong-wallet cards (both kinds, English and Chinese, through `aWallet`/`zhWallet`) and the two payment headings ("Pay from your SPM wallet (it shows the coin as BTC), …", "Fund the listing: send from your SPM wallet (it shows the coin as BTC) to"; patterns updated, checked in Chinese).

## Without JavaScript (Mike, 2026-12-05: "ensure the page loads without javascript for security")

The swap itself needs the page's code: keys are made and used in the visitor's browser (that is what keeps it non-custodial). Without JavaScript the page now reads as a document instead of hanging on "Loading…".

| Change | Detail |
|---|---|
| Notice | `<noscript>` boxes in English and Chinese: why taking/posting needs JavaScript, that keys never leave the browser, where to verify the code (GitHub releases, run locally), and a link to the listings page. |
| `site/app/nojs.css` | Loaded only from `<noscript>` in `<head>` (CSP `style-src 'self'` allows it; no inline style). Hides what needs code (status line, board, snapshot, take, Market activity, tab buttons, language switch, Sell, My swaps) and shows How it works. |
| `/api/board.html` | `server/src/board.mjs`: the listings as plain HTML from the same data as `/api/listings` and `/api/price` (bot/trader label, state, amounts, dollar values, 1 SPM = N XBT, coin-name note), English or `?lang=zh`. Every value escaped; no script, form or inline style; `<meta refresh 60>`. Served by the Worker with `content-security-policy: default-src 'none'; style-src 'self'; font-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`, `nosniff`, `no-referrer`; cached 30 s by URL; the board's read limit applies on a miss. Test: labels, states, price line, escaping of hostile terms, no `<script>`/handlers, Chinese. |
| Checked | Chrome with JavaScript disabled, 1100 and 390 px: the notice, names note, steps and How it works show; no tab buttons; no horizontal page scroll; the listings page in both languages. |

### Cache lifetime on cached copies (found after the v0.2.7-beta deploy)

Responses served from the Worker's cache (`caches.default.match`) came back with `cache-control: public, max-age=14400`, the zone's browser cache lifetime, instead of the Worker's 10–300 s; fresh responses kept the Worker's value. The page's own fetches use `cache: "no-store"` and the bot has no browser cache, so neither was affected; the no-JavaScript listings page (`<meta refresh 60>`) could have reloaded a copy up to 4 hours old. A cache hit now gets the Worker's `max-age` set again before it is returned.

## Beta cap raised (Mike, 2026-12-05: "are we confident enough to fund more and raise limits?")

After 7 mainnet swaps (4 bot sales, 2.5 XBT) and 8 refunds without a loss, and with every outside listing sitting at the old cap, one listing may carry up to **10 XBT or 0.03 SPM** (`btc`), about $1,300, instead of 3 XBT or 0.01. `BETA_CAP` (server), `CAP` (page), How it works (English and Chinese), README and the cap test. The bot's own limits are unchanged (2 XBT a swap, 12 XBT a day, pause at 0.5 XBT lost in a day, 30% of a coin's stock per listing).

## Bot per-swap limit 2 → 3 XBT (Mike, 2026-12-05)

So the bot can take the ~3 XBT listings others post (all three outside listings are 2.9–3.0 XBT; two would rebalance it toward even at ~2.5% better than NonKYC, after Mike's 10 XBT deposit leaves it ~70% XBT). `Limits::default()`: `per_swap` and `ceiling` 3 XBT. The confirmation rule the ceiling waited for: Mike reviewed the analysis (round 38: rentable blake2b hashpower can rewrite blocks, and replacement blocks pay their rewards to the attacker, so six confirmations are an accepted risk, not proof of finality) and chose six XBT confirmations with a 3 XBT cap: "6 block re org is very difficult even with rental market being highly available". (An earlier draft of this note argued that a rewrite forfeits about 6 block rewards; review 38 showed that is wrong, since the replacement blocks pay the attacker.) Unchanged: 12 XBT a day, the 0.5 XBT daily loss pause, 30% of the paying coin's stock per swap, one open take, three takes a day, the take rules. Test `caps_per_swap_day_loss_stock_doubling_and_reset` updated (3 XBT allowed, 3 XBT + 1 sat refused; doubling from 3).

## The board stays full when listings are repriced (note 11; Mike, 2026-12-05)

Before: a listing due for refresh, or repriced, was cancelled and `continue`d; the replacement came on the next round (~95 s), and then waited for the server's once-a-minute funding check: 2–3 minutes with nothing in that slot, every slot at once on a price jump.

Round 40 tried make-before-break (the new listing first, the old off once the new was open). Both reviewers: RED. The overlap left two takeable listings counted as one (daily cap, 35% floor, book depth), and a lost replacement could hold a stale listing up. Withdrawn; this replaces it:

| Change | Detail |
|---|---|
| Bot: same-round relist | A listing that comes off (refresh, price move, coins gone, no quote) is cancelled first, as before; a stale price never stays up and only one listing per slot is ever live. After a clean cancel (not `Taken`, not an error, not still `Listed`), the new quote is listed in the same round. |
| Bot: the round's totals (R40-3) | On that clean cancel: the old listing's `listing_owes` leaves `owed` (now mutable; `owed_of(&owed, c)`), its `book_reserve` leaves `book_drawn`, its own confirmed coins return to `spare` (BTC only if not twinned on XBT, never twice), and the replacement's `book_xbt` and `amount_b` + lock fee are added to `book_drawn` / `absorb_drawn`, as for any new listing. Later slots and `take_one` (`room`) in the same round see the new listing, not the old. |
| Server: open at once | `createListing`: when the deposit already holds enough confirmed coins (the same test as the watchtower's), the listing is stored `open` at once instead of waiting for the next minute's run. A chain read failure leaves it `unfunded` for the watchtower. Test: confirmed enough → open and on the board; unconfirmed, one sat short, or explorer down → unfunded. |
| Result | The slot is empty only between the cancel and the new listing's POST in the same round: seconds. |

## The board before the exchange, and the bot's own fees (Mike, 2026-12-05)

Mike: "why use nonkyc when we can use other listings selling SPM". Seen live: after a 10 XBT deposit, the rebalancer sent a 3 XBT batch to NonKYC the same round the wallets passed 65/35; and the bot's own transactions sat for hours at 8.8 sat/vB because one XBT explorer reported "fastest 1 sat/vB" (the others 8 and 10, blocks clearing at ~11).

| Change | Detail |
|---|---|
| Board first | `take_one` returns `BoardFirst { took, candidate }`. `candidate`: an open, funded listing (not ours, not a shy seller's, enough life left) that brings in the coin the bot is short of, under twice the shortfall, and passes `buyer::rebalances`, whatever stops it being taken this round (room, limits, coins). `took`: taken this round, or a take of ours under an hour old (`BOARD_WAIT`) that brings in the short coin is still running. `rebalance_round(…, board_first, …)`: when idle and `board_first`, no new batch this round (a batch already under way carries on). `board_first` = `took`, or `candidate` first seen (store key `board-first`) under `BOARD_WAIT` (1 h) ago; the key is cleared when no candidate remains. After the hour the exchange is the fallback. |
| Own-transaction fee | `Chain::fee_rate_own()`: the highest explorer estimate, at most 3× the median, same quorum. Used for the bot's own wallet transactions (`split`, `build_at_most`: reshaping, batches to the exchange, sends). `fee_rate()` (median) stays for checking others' listings and for swap terms. Test `the_bots_own_fee_is_the_highest_estimate_but_at_most_three_times_the_median`. |

### Review 42 (A: RED; B: GREEN)

| Kimi's finding | Fix |
|---|---|
| A failed take discarded the board-first state (`take_one` returned `Err`, the round kept `BoardFirst::default()`) | `take_one(…, seen: &mut BoardFirst) -> Result<(), Error>`: the caller's record is filled in as the board is read, so an error afterwards keeps `candidate`/`took`. If the board itself cannot be read, `candidate` is what was last known (the `board-first` mark is present), not "none". |
| At the take limits (`OPEN_TAKES`, `TAKES_A_DAY`) the board was not read, so no candidate was seen | The limits now stop only the take: the board is read and candidates marked, and `capped` returns before a listing is chosen. |

## A deposit short of its amount (2026-12-05)

Seen live: a seller's wallet took its 575-sat fee out of the deposit (listing `b3a1569639…`, 925,625 of 928,648 sats). The page said only "Waiting for 928648 sats", the server kept it `unfunded`, and it would have expired two hours after it was made.

| Change | Detail |
|---|---|
| Page (`web/flow.mjs`, `ui.mjs`) | `rec.deposit_have`: everything at the deposit, confirmed or not. Short: "N sats have arrived, M short of the X needed. Send at least M sats more to the same address, with your wallet's fee on top of it." and the pay box asks only for the rest ("Send the rest … to the same address"). All there but unconfirmed: "The full amount has arrived. It goes on the board at 1 confirmation." with no pay box (no double payment). Every pay box adds: send at least this amount with the fee on top; turn off "subtract fee from amount". Chinese for all. |
| Server (`watch.mjs`) | A deposit holding at least half its amount (confirmed or not) waits `PART_FUNDED_TTL` (24 h) before "never funded", instead of `UNFUNDED_TTL` (2 h). |
| Tests | Server: short by the fee survives past 2 h and opens when the rest confirms; half (unconfirmed) ends after exactly 24 h; under half ends after 2 h. Page: the shortfall note, the unconfirmed-rest note, then funded. |

### Review 43 (A: RED; B: GREEN WITH CONDITIONS), and what was found while fixing it

| Finding | Fix |
|---|---|
| A chain read that fails left `seen` at 0, so a half-funded listing could end on the 2-hour clock (A, B) | The watchtower keeps `l.deposit_seen` from the last read that worked, and ends nothing on a run whose read failed. |
| The page's fallback to remembered coins could ask again for a top-up already on its way (A, B) | `deposit()` sets `rec.deposit_read`; what is missing is worked out only from a full read, otherwise the last answer stands. |
| Unconfirmed half-deposits could hold the 200-listing unfunded queue for 24 h (A) | Only confirmed coins count toward `PART_FUNDED_TTL`. |
| **Found here: a deposit in several coins could read as funded and still fail to lock** | `deposit_sats` (`wallet::deposit_for`) pays the lock from one coin; the lock spends every usable coin and each extra one adds a 68-vbyte input. A top-up of exactly the missing amount left the lock short (≈1,100 sats at 16 sat/vB) and it would have failed when a buyer paid. `web/chain.mjs` `depositNeed`/`depositCoins` (one rule for the page, the server's watchtower and `createListing`, the buyer's check before paying, and the coins the lock spends): every confirmed coin worth more than its own input fee (≥ 1,000 sats), the largest 20, funded when they cover `deposit_sats` plus 68 vB per extra coin. The "missing" amount includes the top-up's own input and is at least the 1,000-sat floor. |

## Shrink to fit (Mike, 2026-12-05: "can we make it so the listing … can decrease slightly if they send slightly less in the case they subtract fee?")

| Part | Detail |
|---|---|
| Swap engine | `seller_relist` (20th op): from an earlier listing's state, new terms and a fresh seed, a listing with the **same deposit key and refund address** and a **fresh swap key** (`ks`). Refused: a different coin (`chain_b`), a larger `amount_b`, or a seed that gives the old deposit key. `seller_new` and it share `new_listing`. Tests (`api_relist.rs`): same deposit address and pubkey, different `ks`, `deposit_sats` equals what arrived, `listing_check` passes, a whole take locks from the one coin that arrived (the old state cannot); the refusals. WebAssembly rebuilt (sha256 0794ecd8…), transcript replay identical. |
| Page | When the listing is `unfunded` on the server, the deposit was fully read, every coin there is confirmed, and they are at most `SHRINK_MAX` (2%) short: the size they pay for (less each extra coin's input fee, less the lock's own fee part), `amount_a` scaled down at the same price. Steps, each resumable: the new listing's state, seed result and token saved in the old record (`rec.relist`) first; the old listing cancelled; the new one posted (a lost answer is recognised by its `ks` on the 409); its record written; the old one closed as `relisted` (final, no withdrawal, `relisted_to`). `withdraw` refuses a relisted record or one being relisted. The seller's email is now kept in the record so a relisting carries it (listings made before this keep their server-side email only). Chinese for the new notes. |
| Tests | Page: the 575-short deposit is listed again (new id, same deposit, −575, same price), the old record is `relisted` and refuses to withdraw, the old listing is cancelled and the new one opens and is funded; nothing is done while a top-up is on its way. The short-deposit tests now use 5% short (beyond `SHRINK_MAX`). |

### Review 44 (A: RED; B: GREEN)

| Kimi's finding | Fix |
|---|---|
| R44-1: a top-up confirming meanwhile could get the old listing taken before the cancel; every later step went to `shrink`, which threw, so the buyer's swap never ran and the deposit could not be withdrawn | Before the new listing is posted, an old listing that is not `cancelled`/`expired` drops the plan (`delete rec.relist`, saved, note "Your listing is …, so it was not made again at a smaller size."), and the next step handles the old listing as before, a take included. Once `r.posted` exists the new listing owns the deposit and the plan is never dropped. Test: plan saved, the page stops before the cancel, the old listing is taken; the next step drops the plan, the one after goes to `taken`. |
| R44-2: at 20 coins the top-up was priced for a 21st input that cannot be built | At `DEPOSIT_MAX_INPUTS`, `missing` is priced as a replacement of the smallest coin: at least `smallest + 1` (to be chosen at all) and enough that `sum − smallest + new` covers `depositNeed(…, 20)`. Test: 20 coins of 90,000: a coin too small to be chosen changes nothing; one sat short of the ask is chosen but still short; exactly the ask funds it, still 20 coins. |

## What sellers are told while a listing waits for its deposit (Mike, 2026-12-05: "does the site inform people well of these different states")

| Gap | Now |
|---|---|
| A top-up still confirming was asked for again | `rec.deposit_will_fit`: a payment still confirming that, once confirmed, funds the listing or leaves it within `SHRINK_MAX`: "Your payment is on its way. Once it confirms, the listing goes on the board, made a little smaller if it is still short, at the same price. There is nothing more to send." and no pay box (`deposit_missing` 0). |
| No deadline shown | `unfundedEnds(l)` (one helper for the watchtower's expiry and the page): the single-listing view carries `unfunded_ends` while `unfunded`; the page shows "If not enough has arrived by <date time> UTC, the listing ends. Your coins stay at the deposit address for you to take back." |
| A seller who closed the page heard nothing | The watchtower mails the seller once (if they gave an address) when the deposit has been confirmed but short for ten minutes ("Your LazSwap listing needs one more step": open LazSwap; it resizes itself if a little short, otherwise says how much; when it ends). `short_sent` is kept apart from the "taken" mail's `sent`. |
| Technical wording, raw sats | Coin amounts with the ticker: "0.00925625 SPM has arrived; 0.00004111 SPM more is needed (a second payment costs a little extra to spend)…", "Waiting for 0.00928648 SPM at the deposit address." Chinese for all, status names translated. |
| Tests | Server: `unfunded_ends` on the public view (2 h from making); the mail after exactly 600 s, once, apart from the taken mail, none without an address. Page: the coin-amount notes, `unfunded_ends` known, the top-up-on-its-way note with no pay box, then the resize once it confirms. |

### Review 46 (A: GREEN WITH CONDITIONS, after deploy on B's GREEN; B: GREEN)

v0.2.10-beta was deployed on Grok's GREEN alone while Kimi was out of quota (Mike's one-time exception, recorded in the build log). Kimi's conditions, fixed here:

| Condition | Fix |
|---|---|
| `unfunded_ends` and the short-deposit mail must use the real end, including the listing's own TTL and any take grace | `unfundedEnds(l)` is the earlier of the deposit rule and `l.expires` (+ `TAKE_GRACE` while held). Test: a one-hour listing ends at its hour; with a holder, an hour plus the grace. |
| A freshly relisted record showed the full "fund the listing" pay box until its deposit was read | The new record is written with `deposit_have` (what arrived), `deposit_missing: 0` and `deposit_full: true`: it was made to fit those coins. Test: after the relist, `deposit_missing` 0 and `deposit_have` the coins there. |

## The loss pause and a trending market (Mike, 2026-12-05)

Seen live: at 10:16 UTC the bot paused itself on its loss limit ("lost 0.59 XBT in the last 24 h") while its realised result for the day was +0.065 XBT. The rest was the open-position term (review 9b, B9-1): 9.14 XBT "sold" (mostly the opening split of Mike's all-XBT deposit) valued at today's price after XBT rose ~10% against BTC. Meanwhile the rebalancer sent two batches to NonKYC that both came home untraded (the market moved past them during 15 confirmations), each costing ~0.007 XBT. Mike unpaused the bot (14:29 UTC) and asked for both fixed.

| Change | Detail |
|---|---|
| Loss pause: inventory | `limits::beyond_target(open, sold, held, mid)`: only the part of the open position held beyond half the total value in the coin the bot is long counts toward the pause; up to half in each coin is the inventory a market maker is meant to hold. `held` is the previous round's wallets plus coins on their way back (`Saved::held`), since the guard runs before this round's read; `None` (first round) or no price: all of it counts, as before. Realised losses count as before. Test `the_loss_pause_counts_only_what_is_held_beyond_half_in_each_coin` (today's numbers: none counts; an excess is counted up to the position; bought side; no read, no price). |
| Rebalancer: after nothing traded | A batch that came home having traded nothing (`sold` and `bought` 0) is followed by `REBALANCE_PAUSE_AFTER_NOTHING` (6 h, from the batch's start) before the next may start. |

### Review 48 (A: GREEN WITH CONDITIONS; B: RED)

| Finding | Fix |
|---|---|
| The 6 h pause never started for an untraded XBT→BTC batch: `sold` was recorded as `sats − got_xbt`, the withdrawal fee (B: RED; A) | `rebalance::traded(dir, got_xbt, got_btc)`: some of the other coin came back. `Rebalanced.traded: Option<bool>` (older records `None`, taken as traded). An untraded batch records `sold` 0 (its withdrawal fee is a cost in the ledger, not XBT sold). `rebalance::waits_until(newest, now)` decides the pause. Test: untraded/traded/partly traded in both directions; the pause holds until exactly 6 h after the untraded batch's start, and not after a traded one, an old record, or none. |
| The inventory for the loss pause missed coins in an active batch, and could be stale (A) | `State::in_flight()`: a batch's XBT value in the coin it is in now (source while depositing and trading; the other coin while settling home). `Saved::held` includes it; without a price for it, or an unreadable record, `held` is `None`. `Saved::held_at`: older than `HELD_FRESH` (600 s), the whole open position counts. |

### Review 49 (A: GREEN WITH CONDITIONS; B: RED)

Both: settling counted the whole batch as the other coin, which an untraded or half-traded batch does not hold. `State::in_flight()` now returns only coins known exactly, each in its own coin and sats, or `None`: Idle nothing; Depositing the deposit in the source coin; Settling the withdrawals not yet arrived (`asks` with `got` none), each of its own coin, and `None` while none has been asked for; Trading (possibly part filled) and Hold `None`. With `None`, `Saved::held` is not kept and the whole open position counts. Test `a_batch_away_counts_only_the_coins_known_to_be_there_either_way`: idle; depositing either way; part-traded settling either way (an arrived withdrawal not counted again); untraded settling in its own coin; unknown cases.

### Review 50 (A: GREEN WITH CONDITIONS; B: RED)

Settling still could not be counted exactly (B: an unconfirmed withdrawal is already in the wallet and was added again; A, B: a coin still at the exchange was left out once one withdrawal had been asked for). Taken Kimi's simple option: `State::in_flight` is replaced by `State::all_home()` (Idle only). `Saved::held` is kept only when every coin is at home; while a batch is away in any state, the whole open position counts toward the loss pause, as before round 48. Test `only_an_idle_rebalancer_lets_the_loss_pause_count_by_inventory`: every non-idle state, both directions, settling with none, one or two withdrawals asked for, and hold.

## Rebalancing takes do not count toward the day's volume (Mike, 2026-12-05)

Seen live: after two rebalancing takes (2.5565 and 2.861 XBT) and the day's sales, the 2 XBT sell slot stopped listing ("the day's 12 XBT would be passed"). Mike: takes that rebalance should not count.

| Change | Detail |
|---|---|
| Mark | `Purchase.rebalance` (serde default false): set and saved (`Bot::save_purchase`) right after a take chosen as a rebalance (`take_one`: it brings in the short coin, under twice the shortfall, and passes `rebalances`). If the bot stops between the take and the mark, it counts as an ordinary take (the safe way round). |
| Not counted | `day_paid` skips marked takes; a marked take's ledger entry books its gain or loss with `xbt: 0`, so `limits::allowed`'s daily volume skips it while its loss still counts toward the loss pause. |
| Not stopped | A rebalance candidate is checked with `Limits { per_day: u64::MAX, .. }` and without `PER_DAY_XBT`; the loss pause, the cap per swap, the share of stock, `room`, the take caps and the shy-seller rule still apply. |
| Tests | An older record (no field) is an ordinary take; the mark round-trips. |

## Deep review, 2026-12-05 (round 54)

Five read-only passes over the bot, the page and the server at `cec79ad`. Their full reports are kept outside the repository. What this round fixes; the rest is listed at the end.

| Finding | Fix |
|---|---|
| **Critical.** A claim (or refund) whose signer used another hash type for their own signature is the same transaction and valid on chain, but `classify_spend` judged every signature by the swap's one hash type and threw it away. The seller (bot, page, watchtower) never read the secret; the buyer kept lock B and took lock A back at its refund time | `Chain::verify_seen`: each signature is checked under its own hash type byte (BIP143 for any byte; the unified message when 0x20 is set on XBT), high S accepted. `classify_spend` uses it for claims and refunds. Test `taker/tests/mixed_hashtype.rs` (0x81 and 0x02 on BTC, 0x01 and 0xa1 on XBT, high S, wrong key, other outputs). New wasm `66ecd94a…` |
| **High.** A listing's proof signs `ks`, `recv_a` and the deposit key, not the terms: copied from the board and posted with other terms and another token, it made a funded "Lazarus bot" listing the bot never sees (buyers' coins locked to their refund time), or took an ended listing's deposit place | Server: a pinned wallet's script lists only with the operator's code (403); a swap key `ks` lists once, ever (`ks/<ks>` record, atomic claim; a lost answer is still named "already backs listing"). Existing listings' keys are entered once at deploy (SQL in the brief) |
| A locked swap whose payout can never confirm held one of the 25 active places for good | Watchtower: unresolved a week past the taker's refund time, it ends "expired" with outcome "ended unresolved" |
| A rejected buyer's address stayed; the next buyer's lock was mailed to it | `reject` deletes it |
| Cached reads were keyed by the whole URL: any query string made a database read; refunded swaps showed as trades | Cache key is the path (and `lang=zh` for the board); `/api/market` lists `outcome === "completed"` only |
| Rebalancer: with a position open the batch's limit was the dearest level of an average, so a thinned book could fill it past break-even | `undo` takes only levels within the deals' own price; the limit is the worst of them |
| Rebalancer: coins the owner moved onto the shared account mid-batch were traded and withdrawn as the batch's | `rebalance::stranger`: more of the source coin than the batch sent, or more proceeds than it could have fetched: hold, nothing traded or withdrawn |
| Rebalancer: on hold after a long outage the order stayed on the book | Cancelled on the way to hold, and again each round while on hold |
| Rebalancer: the 6 h pause ran from a batch's start and was skipped after a small fill; one round without a fee reading ended a batch under way | `Rebalanced.share`/`ended`; pause after a batch less than half traded, from its end; `go` no longer needs fees |
| `board-first` got a fresh hour whenever a listing left and came back | The mark is kept six hours |
| `fee_rate()` took the lower of two answers | The higher, capped at three times the lower |
| The seller's payout waited for both chains' tips | Falls back to the clock, as the buyer's claim does |
| `take_one` ranked by bare price, so any listing giving BTC beat any giving XBT | Ranked by edge against the mid; a rebalance first |
| Takes were costed at the bot's own fee rate for the claim | At least the listing's `fee_rate_b` |
| Board terms were used in sums before `validate()` | Validated first |
| Page: the buyer's pay box said "at least" | "Exactly, in one payment, never twice" for the buyer |
| Page: flipping the coin on the Sell form kept the typed addresses under swapped labels | Both cleared |

The fixed 0.02 BTC float (`1831a3d`, round 53) is reverted here (tag `float-v1-1831a3d`): both reviewers' findings on it stand, and it needs a decision from Mike on buying back above the sale prices.

Still open from the five reports (next rounds): a loss is never recognised or alerted in either role; lock B / refund B at a stale fee (void, bump, chain-B fee check before locking); claim ladder adequacy before revealing the secret; `pay_out_at` climbing past refused rungs; extra payments to a buyer's lock address; wrong-chain coins returned to the other coin's refund script; a relist the server refuses; server-chosen ids trusted by the page; reference price for rebalance takes and absorbed quotes that a thin top of book cannot move; watchtower stalls on one slow explorer; conditional writes on status only (double hold); unfunded and hold caps per address prefix; mail caps; `/api/refunds` bounds; a v2 listing proof that signs the terms.

### Reviews 54 to 54i (both GREEN at `e83bb02`; deployed as v0.2.12-beta)

The `ks` rule's recovery: a key whose listing exists, in any status, is answered with that listing's id; a key left without a listing (the cap, a fault, a crash between the two writes) is taken over by a retry after `PLACE_GRACE`, by one conditional write; nothing is ever rolled back by delete (two posts of one named bot listing raced it).

## Deep review, round 55

| Finding | Fix |
|---|---|
| Lock B and its refund are signed at the listing's `fee_rate_b`; if they do not confirm, the buyer can take lock A back and still collect | Before locking, chain B's going rate must be at most twice `fee_rate_b` (as for chain A). A lock still unconfirmed when the buyer could no longer collect in time (`CLAIM_MARGIN` before `tB`) is voided by the existing sweep. A refund unconfirmed two hours after its time raises an alert |
| `pay_out_at` sent one rung and waited when every explorer refused it | It climbs at once past a rung refused for its fee (not when explorers are unreachable), as the page and watchtower do |
| As buyer, the secret was shown without checking the claim could confirm at today's fees | Before the first claim: the top rung (`fee_rate_b` × 10) must be at least twice chain B's going rate; otherwise the purchase is given up and refunds at its time |
| A loss was never noticed in either role | Alert for any swap or purchase still open six hours past the buyer's refund time |
| Rebalance takes were judged against the book's mid alone, which a small order held at the top of a thin book moves by up to the 5% cross band | `buyer::rebalances_against`: the listing must be `REBALANCE_MARGIN` better than both the window's worst mid and the cross price (XBT/USDT over BTC/USDT); no rebalance take without a cross price |
| Page: after a hold ran out the pay box and "Pay now" stayed | No address, amount or QR code once the hold is over and nothing was seen; a warning in its place |
| Page: a listing id from the server was trusted | `newId`: right shape, and not one this browser already has a record for (`list` and `shrink`) |
| Page: payments to a buyer's lock address beyond the swap's own were signed for only in phase `pay` and sent back only with the swap's own refund | `strayStep`, run with the twin scan in every phase, finished ones included: signs a refund for each, sends them from the refund time on, marks them done when spent; a note on the card |
| An address's coins could not be read while explorers disagreed about unconfirmed ones | `utxos` agrees on the confirmed coins only |

### Review 55 and 55c (both GREEN at `2857b52`; deployed as v0.2.13-beta)

The buyer's fee check uses `top_claim_rate`, what the dearest claim actually built pays. `utxos` returns every unconfirmed coin any explorer reports.

## Deep review, round 56

| Finding | Fix |
|---|---|
| Server: conditional writes compared the status only. Two holds at once both succeeded; a take that spent seconds on the chain, or the watchtower, could bury a newer write of the same status | Every conditional listing write also carries the `rev` it read (`store.put(…, rev)`: `COALESCE(json_extract(body,'$.rev'),0) = ?`); `save` and the watchtower's `put` pass it and add one |
| Server: mail to any address, with no cap, through a listing's or a take's address | `mailTo`: 8 a day per address (lower case, without `+tag`), 400 a day in all; the bot's alerts are apart |
| Server: `/api/refunds` took a refund dated years ahead, which then held a place for good | Its time must be a clock time within 52 hours; one input |
| Server: IPv6 limits were cut from the compressed text | `ipKey`: written out in full, keyed by /56 |
| Server: one explorer that connects and says nothing made every question of a watchtower run wait 15 s | The server's explorer timeout is 5 s (the page keeps 15 s) |
| Server: a full queue of unfunded listings kept the bot's listings off the board | The pinned wallets are outside the unfunded count |
| Bot: a slot with no quote for a round (coins unconfirmed, a thin book) lost its price record and then waited a whole new window | `price::watch_sample` and `keep_watching`: in such a round the slot records what it would ask or give at the full skew; a real gap in prices still starts the window again |
| Page: a smaller listing that the server refuses left the deposit with no way out | `withdraw` tries the post once more; refused with an answer, the plan is dropped and the deposit swept; unreachable, nothing changes. The button shows while the plan is unposted |
| Page: restoring a backup could put an older copy over a record that had gone further | A record holding a lock, refund, finisher, claims or a relist the backup's copy lacks is kept |

### Reviews 56 and 56c (both GREEN at `8f9562d`; deployed as v0.2.14-beta)

`withdraw` drops an unposted relist only when the new listing's own post was answered 400, 403 or 429 and a fresh read shows the old listing cancelled or expired; anything else changes nothing.

## Deep review, round 57

| Finding | Fix |
|---|---|
| Holds are free; a fresh token passed every per-taker rule, so one address kept several listings held, and their sellers (the bot included, seen live) could not reprice | Server: one address (/56) holds one listing at a time (`holder/<ip>` names the listing and its hold's end); the same listing may be held again |
| Bot as buyer: after a lost race (the seller refunded lock B and collected lock A with the secret) the purchase went between `Lost` and `Claiming` for ever, was never booked, and stopped every later take | In `Claiming`, the seller's refund of lock B buried and lock A paid out by a claim that is not the bot's cancel: `Done` with `got = 0` (booked as a loss by the ledger) and `Error::Stop` (an alert) |
| Coins at a swap's address on the OTHER chain (a wrong wallet, or a copy) were returned to the refund script, an address given for the chain paid from; where that was an exchange's deposit address, nobody held its key on the other chain | Engine: `Taker::refund_twin` pays the taker's `recv_b`, and `seller_withdraw_twin` the seller's `recv_a`: each is the address that party gave for that chain. New wasm `3fb4805d…`. Page: new twin records carry `to: "recv"` and are worded so; ones signed before keep their wording; the help text says "the address you gave for that coin" |

### Reviews 57 to 57g (both GREEN at `17b9e16`; deployed as v0.2.15-beta)

`deals()` leaves out a purchase ended `Done` with nothing received. The address's hold place is taken by one conditional write before the listing is written, lasts for the hold and the grace after it, is freed at once by a take, and goes back to its earlier end when a repeat hold is refused.

## Deep review, round 58

| Finding | Fix |
|---|---|
| Page: the mark that the secret had been shown (`claim_sent`) was saved before the first send; a page whose every send failed, opened again after the seller's refund time, still published the claim, showing the secret for a lock already going back | `claim_out`: set once a claim can have reached anyone (an explorer took it, or did not answer; or a version is on chain). While it is false the two guards before the first claim (no refund of lock B in sight, `CLAIM_MARGIN` left) apply again each time. `Chain.broadcast` reports `allRefused` (every explorer answered, and answered no) and `payOut` reports `nowhere` (every version tried was). Records that had sent before the flag count as out |
| Page: the emailed backup held every swap ever made and outgrew the server's size after about four; `btoa(String.fromCharCode(...bytes))` fails on a large one | The emailed copy holds open swaps and finished ones still inside their week of watching; encoded in pieces; a clear message if still too large. The backup file still holds everything |

### Reviews 58 to 58e (both GREEN at `9f404f1`; deployed as v0.2.16-beta)

Whether a claim is out is asked of the chain (`Chain.anySees`: any explorer showing any version), not read from a failed send's answer. The emailed backup keeps every cancelled or expired seller record and any record with an unfinished refund, whatever its age.

## Deep review, round 59

| Finding | Fix |
|---|---|
| Page: a seller's lock that reached the mempools and never confirmed left the record `locked` for good, saying the refund had been sent, with the coins still at the deposit address and no way to them | Past the refund time, with the lock absent by the explorers' agreement and no refund seen, the coins the lock would have spent are swept to the refund address (`seller_withdraw`), which also keeps the lock from confirming late; the record ends `expired` once that sweep is buried (`void_txid`). A refund that could not be published says so |
| Bot: a paid listing waited for mining fees to come down until the take ran out of time, the buyer's coin locked a day or two | Three hours after the payment was first seen (`FEE_WAIT`), with fees on either chain still over twice the listing's rate, the bot declines: the payment is signed straight back |

### Reviews 59 and 59c (both GREEN at `b04eea1`; deployed as v0.2.17-beta)

The page's void spends exactly the lock's own inputs, all still unspent, and a lock or claim that is seen comes before its result.

## Deep review, round 60

| Finding | Fix |
|---|---|
| The bot's refund of lock B is signed once, at the listing's rate; while it does not confirm the buyer can still collect, after taking its own payment back | `Seller::refund_at` (engine): the refund signed again at another rate, same lock, time and refund script. Bot, phase `Locked`: an hour after the refund's time, still unconfirmed, with chain B's going rate above what it pays: signed at one and a half times the going rate (at most `MAX_FEE_RATE`, a fee of at most a twentieth of the coin), saved (`refund_tx`, `refund_bumped_rate`), then sent. Again later only if a quarter above the last. New wasm `c4626e98…` (the page does not call it) |
| Wallet-absorbed quotes were priced from the book's mid, which a small order at the top of a thin book moves by up to the cross band (5%), more than the 4% margin | The mid used for a slot is the higher of the book's mid and the cross price when the bot sells XBT, the lower when it buys: a propped mid moves the bot's price only in the bot's favour |

## The replay check refused coins already moved on XBT (a buyer's report, 2026-12-06)

A buyer paying SPM was told "your payment was made from coins that also exist on the XBT chain" and the swap stopped. They had moved those coins on XBT weeks before (to split them), so the payment could not be copied there.

| Cause | Fix |
|---|---|
| The page (`web/flow.mjs`, phase `pay`) and the server (`take`) asked only whether the payment's parent transactions existed on XBT. That is true of every coin from before the split, moved or not | `replayable(there, txid, hex)` in `web/chain.mjs`, used by both: a payment can be copied if it is already on the other chain, or if every coin it spends exists there and has not been spent there in a buried block. `Chain.spentFor(txid, vout, depth = 6)`: any explorer may name the spender; the spender is read by quorum, must be `depth` blocks deep, and its bytes must spend that output. Unspent, spent only in a mempool or shallowly, or unknown: still treated as copyable. The other chain unreadable is still no answer |

Checked against the live XBT explorers with the buyer's payment: copyable = false, so it would now be taken.

### Reviews 60, 60c and 61 (deployed as v0.2.18-beta and v0.2.19-beta)

Round 60 at `5dd8a42`: both GREEN. Round 61 (the replay check) at `a782858`: the second reviewer GREEN; the first ran out of quota before its verdict (its notes found the rule sound), and Mike chose to deploy on the one GREEN, the other review to follow.

## Round 62 (Mike, 2026-12-06)

| Asked | Change |
|---|---|
| "Lots of XBT being taken from bot, do we have good plan to re-up while maintaining profit?" The bot had sold 3 XBT in a day at an average 0.003516 BTC/XBT with the market at 0.003208; the exchange's book held under 0.5 XBT near the market, and the bot's own bids stood about 5% under it, where nobody sells | **The refill bid.** `price::refill_quote`: for XBT sold and still open (`position`: net sold, and `rebalance::open_price` for what it was sold for), a buy slot bids 1% under the safer mid (`REFILL_UNDER_MID`) and never above 2% under the average price of those sales (`REFILL_UNDER_SALE`), if the BTC wallet can absorb it. Watched over the same 15-minute window as any quote, in its own record (`<slot>-refill`). It replaces the slot's ordinary quote only when it gives the seller more; slots are served in ladder order until the XBT sold is covered. Every XBT bought this way costs less than it was sold for: the round trip ends with more XBT |
| The grace after a hold: 15 minutes | Server: `SHORT_GRACE` (15 min) after a hold that could have been extended and was not; `TAKE_GRACE` (45 min) after one that was extended, or that could not be because the listing's end was too near (its buyer may have paid). It sets how soon the seller may cancel and how soon the holder's address may hold another listing. What the last holder may do after the listing's own end is unchanged |
## A fixed BTC float; everything else in XBT (Mike, 2026-12-05)

Mike: "XBT bitcoin is the more valuable asset we need to hinge profitability questions around. maybe we should hold a fixed amount of SPM and the bot trades to maintain that fixed supply of SPM while increasing its supply of XBT?" Float chosen: 0.02 BTC (≈ 6 XBT at the day's price).

| Part | Change |
|---|---|
| Targets | `price::BTC_FLOAT` 2,000,000 sats; `price::targets(total_xbt, mid, cfg)`: BTC aims at the float (never more than the whole) with a floor of half of it; XBT aims at the rest with a floor of `absorb_floor` (35%) of the total. No price: no targets. |
| Pricing | `listing_quote`'s two `Stock`s (all coins and confirmed coins) take their target and floor from `targets`. `Stock.floor` is new: the least a wallet keeps after an absorbed swap; 0 keeps the old rule (`absorb_floor` of twice `target`), so every other caller and test is unchanged. |
| Takes | `room` keeps each coin's floor (XBT 35% of the total, BTC half the float); `need` (rebalance takes) is the shortfall from each coin's target. |
| Rebalancer | `rebalance::Cfg.btc_float` (default `None`: the share rule, as before); the live bot sets `Some(BTC_FLOAT)`. `plan` buys XBT with the BTC over the float when BTC is above 1.5× it, and sells XBT for the shortfall when BTC is under half of it; batch size, daily cap, free coins and the first-batch trial as before. |
| Loss pause | `limits::beyond_target` counts what is held beyond the coin's target from `targets` (BTC over the float when long BTC; XBT over its target when long XBT). |
| Tests | `the_btc_float_and_the_xbt_rest_are_the_targets_with_their_floors`; `the_loss_pause_counts_only_what_is_held_beyond_the_targets` (replaces the half-based test); `with_a_btc_float_the_rebalancer_brings_btc_back_to_it`. |

Expected on deploy: the bot holds ~0.0488 BTC, 0.029 over the float. The rebalancer (after the board, `BoardFirst`) buys XBT with the excess in batches; rebalance takes of listings that sell XBT for BTC qualify (the bot is short of XBT against its target); its own buy listings stay priced at its usual margin.

## Round 63: the fixed BTC float, under the owner's rule (Mike, 2026-12-06)

Round 53's float (`1831a3d`, reverted in round 54) is back, changed to meet what both reviewers found in it and what the owner has decided since: "wait for price, take sellers' XBT listings if their margins are good ... find a way to not lose money on this", and "the prime goal of the bot is to earn more XBT".

| Point | How it stands now |
|---|---|
| Targets | `price::targets`: BTC aims at the float (0.02), never more than `FLOAT_MOST` (30%) of the whole; XBT at the rest. Floors as in round 53 |
| One band (review 53, second finding) | `price::float_excess(btc, float)`: zero between `FLOAT_BAND` (0.5 and 1.5 times the float), the difference outside it. `rebalance::plan` and `limits::beyond_target` both use it: the loss pause counts nothing where the rebalancer rests |
| The exchange only undoes the bot's own deals, at no loss | In `rebalance_round`, `buy_most` is 0 with no XBT sold and open, `sell_most` 0 with none bought and open: no batch at the market's price for BTC that no sale accounts for. With a position open, `undo` is as before: only levels within the deals' own price |
| "The batch never starts while the asks are above the sales" (review 53, first finding) | The owner's choice: it waits |
| How BTC beyond the float becomes XBT | The refill bid (round 62) now covers the larger of the XBT sold and open and the BTC beyond the float's band (as XBT at the mid): 1% under the safer mid, and while a sale is open never above 2% under its price. Rebalancing takes of others' XBT listings, as before, when they beat the market and the cross price by 1% |
| Comments that still said "half the total" | Corrected |

## Round 64 (the owner's picks, 2026-12-06)

| Asked | Change |
|---|---|
| "Stop selling only": the mark on the open position should not pause the whole bot | The open position's loss if undone now is no longer added to the day's losses. Past the limit (with the booked losses) it sets `side_stopped`: no new listing on the side that would add to the position (sells while XBT is sold and open), and a live one on that side comes off; the other side, the refill bid and the takes go on. Booked losses still pause the whole bot |
| Seller-side loss booking | `seller::Phase::Lost` (final): in `Locked`, a claim seen, no payout in a block, and the buyer's own refund of lock A buried. `ledger::End::Lost { amount_a }`: what was owed never came. `buyer::deals` leaves the record out. `Error::Stop` raises the alert |
| A tool for replayed coins | An alert (once a day for the same coins) when confirmed coins in the BTC wallet are also unspent on XBT and so left unused. `swapbot sweep-twins`: sweeps the XBT copies at the BTC wallet's address to the XBT wallet, signed the XBT way (not valid on the other chain), with the BTC wallet's key |
| A larger buy slot | Not code: `ladder.json` on the bot's host gained a 2 XBT buy slot |

## Round 65 (the owner's picks, 2026-12-06): a proof that signs the terms; server scaling

| Asked | Change |
|---|---|
| A listing proof that signs the price | Engine: `prove_listing_terms` / `check_listing_terms`. The message is "LazSwap/listing/v2", the swap key, the receive script (with its length), the deposit key, both chains, both amounts and both fee rates. `seller_new` and `seller_relist` make it and say `proof_v: 2`; `listing_check` with `terms` checks it, without `terms` checks the first form. Server: `proof_v` posted with a listing picks the check, is kept and is shown. Page: a listing shown with `proof_v: 2` is checked against the very terms being taken; a proof of one form never passes as the other. Bot: makes the second form, and checks board listings by the form they show. Listings made before keep the first form until they end; a seller's new page signs only the second, so no first-form proof of its key exists to downgrade to. The once-only rule for a swap key stays. New wasm `689425d9…` |
| Server scaling | `store.count` (a `COUNT(*)`): the active-swap and unfunded checks no longer load documents. The Market view reads small `trade` records (amounts, direction, time) that the watchtower writes when a swap completes; swaps completed earlier are entered once (`backfillTrades`, flag `meta/trades-backfilled`) |

Left as they are, by choice: a cap on unfunded listings per address prefix (the per-address listing limit and the bot's exemption already cover the case seen) and paging of the board (200 listings shown; today there are under ten).

## Round 66 (2026-12-06): the first reviewer's catch-up on rounds 61 to 65

The first reviewer was out of quota from round 61; rounds 61 to 65 went live on the second reviewer's GREEN (the owner's rule of 2026-12-06). Its catch-up passed round 61 and set four conditions on the rest. All four are fixed here.

1. **A new slot reserved its ordinary quote, not the refill bid that replaced it** (rounds 62 to 64). The refill pays more SPM than the ordinary quote, so the slots after it and the takes counted too little as committed. The reservation is now made once the slot's price is settled, at the larger of the two (`price::new_listing_gives`).
2. **The open position counted the exchange's batches, its price did not** (rounds 62 to 64). `position` now enters each batch as a deal at its own price (`rebalance::batch_deal`; `Rebalanced.btc`, or the batch's ledger entry for an older purchase), so the open amount and its price come from one list. When the deals do not cover the open amount, the refill buys back only the covered part and the float does not stand in for the rest. The reviewer's underflow in `open_price` does not occur: `xbt` never exceeds `open` and the loop ends when they are equal; a test now pins the partial case.
   **The owner's decision, 2026-12-06 ("They are the float"):** the 7.1 XBT sold on the exchange from 30 November to 3 December, at about 0.00267, brought in the 0.02 SPM float the bot keeps. Those records (a sale without a recorded price) are left out of the position. Since round 63 the exchange only sells to undo the bot's own purchases, and those sales are recorded with their price.
3. **A later hold by someone else shortened an earlier holder's grace** (round 62, server). The listing keeps `keep_until`, the latest end of an earlier holder's grace; it only moves later, and the seller cannot cancel before it.
4. **A failed trade-record write left a completed swap out of the Market history for good** (round 65, server). The record is now written before the listing is closed; if the write fails the listing stays as it was and is tried again next run. The record is named by the listing and made once.

Round 65's first condition (the losing swap's time) was already met by `626ec3e`.

### Round 66b: the first reviewer's two conditions on round 66

- **An open position with no priced deal undid "any amount".** `undo` gave its nothing-open answer whenever `open_price` found no deal, also with a position open (a batch whose price is unknown). It now gives size 0 then, on both sides.
- **An exchange sale left its payment's mining fee out of its deal.** `Rebalanced.sold` is now all the XBT that left the wallet: sent, plus the payment's fee, less what came back (`rebalance::batch_sold`), as a swap's deal counts its lock fee.

## Round 67 (the owner's pick, 2026-12-06): a standing balance at the exchange, and hedging out of it

The owner asked whether the bot should "have liquidity for XBT and SPM on nonkyc that stays there, so that when trades are taken on lazswap, we can execute the inverse trade (for profit) immediately", and chose to build it with at most **0.012 SPM + 1 XBT** kept there. Until now every buy-back on the exchange first sent coins there (confirmations, a withdrawal each way), and the price could move away in between.

**The float.** What the bot keeps at the exchange is counted by its own books (`rebalance::Float`, the record `exchange-float`), never by the account's balance: the account is the owner's too. Top-ups add to the books, hedges and drains take from them, each once, by the batch's name. The target is the operator's to write (`hedge.json`: `{"xbt": sats, "btc": sats}`), and is never more than `FLOAT_MOST` (1 XBT, 0.012 BTC) whatever the file says. **Without the file there is no float and nothing below ever starts: the bot behaves as before.** Writing it is the owner's go-ahead to fund.

**Three new kinds of batch** in the one state machine (`rebalance::Kind`; one batch at a time, every step saved first, as before):
- `Hedge`: trades the float's coin at once, with no payment to the exchange first. Its baseline is the account less its own amount, so only that much is its own. Its order is marketable from the start, and goes no further than `undo`'s price for the bot's own deals (so never past break-even, all fees counted) nor more than 3% from the mid. The proceeds come home; what it did not spend stays as the float. It trades for half an hour at most; unfilled, it ends with the float whole and nothing booked.
- `Topup`: one payment from the wallet to the pinned deposit address, to stay. BTC only from what the wallet has free beyond its own 0.02 float. Booked: its mining fee.
- `Drain`: what the float holds beyond its target (all of it, with the file removed) is withdrawn to the bot's wallet, also while the bot is paused.

**What is hedged.** Only the bot's swaps that are over (`buyer::unsettled` is left out): a sale still locked may yet be refunded. At least 1 XBT at a time, since the price a hedge may pay spreads the fixed fees over a batch of that size. A hedge that traded is booked as any batch is (`Rebalanced`, with its real BTC and XBT), so the position, the refill bid and the day's 9 XBT of batches all see it. While a batch is buying XBT, the board's refill bid leaves that amount out.

**If the account holds less than the books say**, nothing starts and a person is told (`Hold`).

**Costs, measured 2026-12-06:** reaching real depth on the book costs about 1.24% from the mid, the trade fee is 0.25%, and the exchange's XBT withdrawal fee is 0.0073 XBT (0.73% of a 1 XBT hedge, 0.24% of 3 XBT). The bot's last ten sales carried 3.4% to 10.6%.

**Tests** (`bot/tests/rebalance.rs`): a sale bought back at once and the float refilled; a purchase sold; nothing hedged that is too small, unpriced, paused or beyond the float, with the owner's coins beside it untouched; an unfilled hedge; the drain; and a crash or lost answer at every single action of a hedge and its top-up, after which the account holds the owner's coins, the float by its books and at most dust, each batch booked once, nothing lost.

### Round 67b: the reviewer's condition on round 67

**A listing could be taken "to rebalance" for coins a hedge was already buying.** The takes' need came from the wallets alone; a batch's proceeds are in neither the wallets nor the position until home. While a hedge or an ordinary batch is fetching a coin, that coin's need is now none (`State::need_less_incoming`), held or not. Bargains taken on their own merits are unchanged.

Noted, not changed: an unfilled hedge leaves no record, so it may be tried again each half hour (it costs nothing); a drain needs a price, and a `Hold` waits for `swapbot resume`, so removing `hedge.json` is not an emergency exit during a price outage (the coins stay at the exchange, counted).

## Round 68 (the owner's picks, 2026-12-06): demand-based sell price, hedge all that is sold, hold less SPM

Asked whether the bot uses the best tactics to increase its XBT, the answer was: the edge is real (buyers pay about 6% over the exchange's price, a buy-back there costs about 2%), but the sell listings sell out at that price, the exchange side could not keep up with the sales, and half the bot's value sat in SPM. The owner picked three changes.

1. **Demand-based sell price** (`price::demand_markup`). Added to the margin of the XBT sell listings only (`spread` and `absorb_margin` alike): 0.5% for each XBT sold to buyers in the last six hours, fading linearly to nothing over them; plus up to 2% as the day's sales go from half of the 12 XBT cap to all of it. At most 5%, in steps of 0.25%. From the bot's own sale records (`paid_at`), so it needs no state. With no sales it is zero and the price is as before; it never lowers a price.
2. **The exchange keeps up with the sales.** The rebalancer's 24-hour limit is the swaps' own 12 XBT (it was 9), so a full day's sales can be bought back there. The float at the exchange is unchanged (the owner's 0.012 SPM).
3. **Hold less SPM.** `BTC_FLOAT` is 0.01 BTC (it was 0.02). Its band is 0.005 to 0.015; what the wallet holds above the band is bought into XBT as before: against the bot's open sales at no more than their price (the hedge, a batch, the refill bid), otherwise by the board bid under the market. On the Pi the 2 XBT buy slot is taken off the ladder; a 1 XBT buy needs the wallet a little above the float (30% of the stock per swap).

## Round 69 (the owner's picks, 2026-12-06): hedge at lock, sell listings first on the cap, a resting order first, the daily scoreboard

Measured first, from the site's 16 completed swaps and the exchange's last day of prices: a sale takes about 95 minutes from the buyer's payment to done, and the exchange's price moved 3.8% on average over 95 minutes, as much as the bot's margin (one sale saw +18.6%); the bot's buy bids, which had bought 0.5 XBT in all, were holding 3.5 XBT of the day's 12 while three of four sell listings were off; the last resting order on the exchange filled 2.93 XBT in under five minutes, under the mid, while a taking order pays about 1.24% over it.

1. **Hedge at lock** (`buyer::unlocked`, was `unsettled`). The hedge takes a deal from the moment it is locked both ways: a sale once its own lock is seen on its chain (`Locked`), a purchase once the seller has locked (`Claiming`). It still leaves alone a sale whose lock is only signed and a purchase the seller has not locked for. A locked sale that is refunded after all (none of the bot's ten so far) leaves what the hedge bought as a purchase of the bot's own: more XBT, less SPM, to be sold again at no less than it cost.
2. **Sell listings first on the cap** (`price::sell_waits_for_bids`, the slot loop). The day's 12 XBT and what counts toward it are unchanged. The slots are now priced sell side first. A sell listing that the cap keeps out, and that would fit with the bot's own buy bids gone, is waited for: a buy bid is then made or kept only if the cap has room for it and the waiting sell listings together, so the bids come off and the sell listing is made the round after. A sell listing that would not fit even then takes no bid off.
3. **A resting order first** (`Cfg.hedge_rest_secs`, `Batch.want_xbt`). A hedge's first order rests just inside the spread (stage 0) for five minutes; what that leaves is taken at the hedge's limit (stage 3), as before. The limit is unchanged (`undo`'s price, and 3% from the mid). At the resting price the hedge's coins would buy more XBT than it set out to, so its orders are capped at `want_xbt` less what it has bought.
4. **The daily scoreboard** (`bot/src/report.rs`, `swapbot report`, one mail a day after 13:00 UTC through the new `POST /api/operator/report`: the operator's code, 3 a day, 4,000 characters). Everything held, in XBT at the moment's mid: both wallets, the float at the exchange, what swaps under way are to bring, a batch away. Against what was put in (`baseline.json`, the operator's to write: sats of XBT and BTC), if recorded. The last day's swaps with their average edge over the exchange's price when locked, the batches and their cost, and the ledger by kind for the day and since the start. It says how much of the stack is held as SPM, since that part moves with the price.

### Round 69b: the reviewer's condition on round 68

**The demand signal lost each sale as soon as its payment was read.** It was taken from `paid_at`, which `record_payment` consumes; the tests of `demand_markup` alone did not show it. It is now `buyer::demand_sales`: each sale the bot locked its coins for, by `locked_at` (kept for good), and each XBT-buying listing the bot took once the seller had locked. A sale that ends refunded, expired, cancelled or lost is out from then on, and a payment that never led to a lock was never in, so paying without collecting does not keep the price up. The test goes through `record_payment` and `back_on_board`.

## Round 69c (2026-12-06): the scoreboard counts arrived coins once; one report mail a day

Kimi's review of rounds 68–69b (`docs/review69-bot-2026-12-06.md` in its worktree) set two conditions, both in the scoreboard, neither in trading.

1. **Received coins were counted twice.** The wallet balance includes coins not yet in a block, and a swap's proceeds stayed "due" in full until the record's last confirmation; an open batch stayed at its whole starting value while a withdrawal of its was already in the wallet.
   - `report::expected(records, takes)` lists what each swap under way is to bring, with the transactions that would bring it (a sale's payout or refund; a purchase's claims, return, cancel and refund).
   - `report::due(expected, home)` leaves out any whose transaction is home. `report_inputs` calls a transaction home when the wallet read for this report shows a coin of it, or when it is in a block.
   - `rebalance::Ask.txid` keeps a withdrawal's chain transaction once the exchange names it (old records read as none). `State::withdrawals()` and `report::batch_left` take arrived withdrawals off the batch's figure, BTC at the batch's own mid.
   - `report_inputs` now reads both wallets itself, so the coins and the balance are one reading.
   - Tests: `coins_already_in_the_wallet_are_not_also_counted_as_due_from_their_swap` (unconfirmed seller payout, buyer claim, returned payment, a batch with one withdrawal home and one out) and the withdrawals check in `only_an_idle_rebalancer_lets_the_loss_pause_count_by_inventory`.
2. **A lost answer could mail the day's report twice.** The bot now sends the UTC day with the text. The server claims `report/<day>` before mailing and answers `{already: true}` to any later request for that day; a mail (or rate limit) that fails gives the day back, so the bot's hourly retry is mailed. A day more than one from the server's own is refused. A request without a day behaves as before. Test: `a day's report is mailed once, however often the bot asks, and again only if the mail failed`.

Also from the review's notes: a sale that ended Lost is no longer listed among the day's sold/bought swaps; the comment on the report call says it is the round's last call rather than that nothing waits for it. Left as noted: a hedge whose first resting order fills completely may rest a second small order for five minutes before going to its limit (timing only, capped by `want_xbt`).

## Round 69d (2026-12-06): the rest of the scoreboard's "counted once"

Kimi's review of 69c closed the mail condition and named three residual cases in the scoreboard (reporting only):

1. **An arrived refund next to the proceeds that will not come.** Every ending transaction was looked for on the chain of the proceeds expected, though a refund pays on the other chain. `report::Expect.by` now carries each transaction's own chain: a sale's payout on the buyer's chain and its lock's refund on its own; a purchase's claims on the seller's chain and its return, cancel and refund on its own. `due` asks `home(chain, txid)` per candidate, so an arrival on either ending replaces the expectation, and a transaction id is never looked for on the other chain.
2. **A recorded payment that has not left the wallet as read.** `Expect.spends` lists the coins the bot's own payment into the swap spends (the seller's lock, the buyer's payment). While the wallet read for the report still shows one, the swap adds nothing to `due`: the balance still holds what it pays with. The same for a batch whose deposit (`State::deposit`) still has an input in the wallet: the batch figure is 0.
3. **A withdrawal recorded as arrived before its transaction was kept.** `State::withdrawals` also says whether the chain showed it paid (`got`); that counts as home with or without a txid.

Tests: `coins_already_in_the_wallet_are_not_also_counted_as_due_from_their_swap` now covers a seller's refund on its own chain, a purchase in Pay/Paid/Taken whose refund or cancel is back, a signed lock and a saved payment whose inputs the wallet still shows, and the same id or coin on the wrong chain; the rebalancer test covers a `got` withdrawal without a txid and `deposit()` held or not.
