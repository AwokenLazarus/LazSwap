# The LazSwap swap: specification

What the code in `taker/src/swap2.rs`, `taker/src/protocol2.rs` and `web/flow.mjs` is meant to
do, stated so that it can be checked against something other than itself. Items marked **[U]**
are things the code relies on that this protocol does not itself guarantee.

## Parties, coins, keys

- **T**, the taker, pays coin A (amount `a` on chain A). **S**, the seller, pays coin B (amount
  `b` on chain B). The two chains are the SHA-256 fork and XBT, in either order.
- T holds key `kt` and a secret `y` with public point `Y = y·G`. S holds key `ks`. S also holds
  a deposit key whose P2WPKH address on chain B is funded with at least `b` plus a fee.
- All of `kt`, `y`, `ks` are fresh for each swap. `y` becomes public when the swap completes.

## Transactions

Each lock is a P2WSH output of the script
`IF 2 <kt> <ks> 2 CHECKMULTISIG ELSE <t> CHECKLOCKTIMEVERIFY DROP <owner> CHECKSIG ENDIF`,
where `t` is a Unix time compared by the chain with the median time of its last 11 blocks.

| Name | Spends | Pays | Valid |
|---|---|---|---|
| lock A | T's own coins | `a` to lock(owner `kt`, time `tA`) | any time |
| lock B | S's deposit | `b` to lock(owner `ks`, time `tB`) | any time |
| claim B | lock B, both signatures | T's address | any time |
| payout A | lock A, both signatures | S's address | any time |
| refund A | lock A, `kt` alone | T's refund address | chain A median time > `tA` |
| refund B | lock B, `ks` alone | S's refund address | chain B median time > `tB` |

Claim B, payout A and both refunds have one input and fixed outputs and fees, set when they are
signed. **Payout A is signed more than once:** at the agreed fee rate, and again at 3 and 10
times it (a step is left out if its rate is outside 1 to 1,000 sat/vB or its fee is more than a
tenth of `a`). All versions spend lock A and pay S's address; a higher one pays S less and the
miner more. At most one can confirm. On XBT every signature uses hash type `0x21` (unified sighash); on the SHA-256 fork `0x01`.

## Messages and steps

1. **Listing.** S publishes `ks`, its address for coin A, the terms (`a`, `b`, two fee rates) and
   a signature by the deposit key over these.
2. **Take.** T checks the terms and the fee rates against the market, checks the listing's
   signature and that the deposit is funded and confirmed, sets `tA = now + 48 h`, and pays
   lock A from any wallet. When lock A has one confirmation T signs refund A, keeps it, and
   sends S: `kt`, `Y`, `tA`, lock A, T's address for coin B, and **σT**, an adaptor signature
   by `kt` on payout A encrypted to `Y`, with one more such signature for each higher-fee
   version of payout A.
3. **S's visit.** S checks, on chain A from at least two explorers, that lock A pays the lock
   script built from (`kt`, `ks`, `tA`) exactly `a`, with `CA` confirmations; that
   `now + 30 h ≤ tA ≤ now + 50 h`; and that σT verifies for payout A under (`kt`, `Y`), as does
   each higher-fee signature for its version, with none missing and none extra. Then S
   sets `tB = now + 12 h`, signs and publishes lock B, signs refund B and its own plain
   signature **πS** on every version of payout A, and gives T **σS**, an adaptor signature by `ks` on claim B
   encrypted to `Y`. S hands (payout A, πS, σT, σS, `Y`) — the *finisher* — and refund B to the
   server, and keeps both.
4. **T's claim.** T checks, on chain B, that lock B pays the lock script built from
   (`kt`, `ks`, `tB`) exactly `b` with `CB` confirmations, that σS verifies for claim B, and
   that `now + 3 h ≤ tB`. T decrypts σS with `y`, adds its own signature, publishes claim B and
   keeps publishing it until it has two confirmations.
5. **Finish.** Whoever holds the finisher and sees claim B (in a block or a mempool) extracts
   `y` from its signature, decrypts σT, and publishes payout A until it has two confirmations.
   If payout A is still unconfirmed after 2 h, the next higher-fee version is published in its
   place, and again 2 h later; with less than 6 h left before `tA` the highest goes out at once.
6. **Refunds.** Once chain B's median time passes `tB` and lock B is unclaimed, refund B is
   published. Once chain A's median time passes `tA` and lock A is unspent, refund A is.
   Each party's own page does this as well as the server, and for T it comes before anything
   else: from the moment lock A is confirmed until T has published claim B, T's page looks to
   refund A first on every step, so that no answer from the server or from S (an unreadable
   lock, a lock that never confirms, an error repeated for ever) can hold it in a waiting
   state past `tA`. After claim B is out T does not refund: lock A is then S's.

`CA`, `CB` are 2 on the SHA-256 fork and 3 on XBT. `tA − tB ≥ 18 h` follows from step 3.

## The property

> An honest party that follows these steps never ends with neither coin: T does not lose `a`
> without receiving `b`, and S does not lose `b` without receiving `a` — whatever the other
> party, the server, one explorer per chain, or a miner with a minority of hashrate does.

## Why it should hold

- Payout A needs T's signature, which exists only as σT; σT opens only with `y`; `y` leaves T
  only inside claim B. So S is paid only if T has published a valid claim of lock B.
- Claim B needs S's signature, which exists only as σS, made after S has seen lock A buried.
- T publishes claim B only while refund B cannot yet be valid. S, or anyone with the
  finisher, has from then until `tA` to get payout A confirmed.

## What it relies on

- **[U1] Both chains keep making blocks with honest timestamps.** `tB` is judged by chain B and
  `tA` by chain A. If chain B stalls for 18 h while chain A does not, T can refund A and still
  claim B. Miners may also stamp blocks up to 2 h ahead; the 3 h margin in step 4 covers that.
- **[U2] A transaction with a fee fixed up to 48 h earlier confirms within its window.** The
  windows, hour by hour (`model/timing.qnt`): claim B must confirm within 3 h of being sent if
  chain B's clock is honest, and within 1 h if miners have pushed it the full 2 h ahead.
  Payout A must confirm within 17 h of the claim with honest clocks and within 15 h in the
  worst case (a claim at the last moment and chain A's clock 2 h ahead). For payout A the fee
  that must suffice is the highest version's, up to 10 times the agreed rate; real nodes with a
  full mempool refused the lower versions and took that one. Claim B has one version. Beyond
  that, the recipient's own wallet can bump either by spending its output. Pushing a chain's
  clock ahead takes six of its last eleven blocks, which a minority miner gets only by luck.
- **[U3] At least two of three explorers per chain tell the truth and answer,** and no reorg
  is deeper than `CA` / `CB`. A deeper reorg of lock A after S has locked, or of lock B after T
  has claimed, breaks the property.
- **[U4] Someone acts inside the windows.** After step 4 somebody holding the finisher must
  publish payout A before `tA`: the server, or S's page. T's page must be open between S's
  visit and `tB − 3 h` to claim, or the swap unwinds. A party whose page is closed for a whole
  window depends on the server alone.
- **[U5] The party's clock is right** to within what the page checks (not behind either
  chain's median time, not more than 2 h ahead of both tips).
- **[U6] The party's browser keeps its state,** or the party kept the backup. `kt`, `y` and
  `ks` exist nowhere else.
- **[U7] The adaptor signature is sound:** a σ that verifies decrypts, with the secret of the
  encryption point, to a valid signature, and a valid signature reveals that secret. See
  `docs/adaptor.md`.
- **[U8] One swap per key.** A seller's page signs lock B once; a second device or a restored
  old backup that signs again breaks this.
- **[U9] The chains' rules are as the code assumes:** median-time-past lock times, the
  unified sighash on XBT, standard relay of these scripts. Tested against real nodes in
  `taker/tests/`.

## Not covered by the property

Delay and nuisance: a seller who never answers costs T 48 h; a taker who never claims costs S
12 h; the taker holds a free option on the price between S's visit and `tB − 3 h`.
