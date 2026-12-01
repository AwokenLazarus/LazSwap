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

These four have one input and fixed outputs and fees, set when signed. **Payout A is signed at
three fees:** the agreed rate, 3 times and 10 times it (a step is dropped if its rate is over
1,000 sat/vB or its fee over a tenth of `a`). Every version pays S's address; at most one
confirms. XBT signatures use hash type `0x21` (unified sighash), the SHA-256 fork's `0x01`.

## Steps

1. **Listing.** S publishes `ks`, its address for coin A, the terms (`a`, `b`, two fee rates)
   and a signature of these by the deposit key.
2. **Take.** T checks the terms, the fee rates against today's, the listing's signature, and
   that the deposit is confirmed. T sets `tA = now + 48 h` and pays lock A from any wallet. At
   one confirmation T signs and keeps refund A, and sends S: `kt`, `Y`, `tA`, lock A, its
   address for coin B, and **σT**: an adaptor signature by `kt`, encrypted to `Y`, on each
   version of payout A.
3. **S's visit.** S checks from two of three explorers that lock A pays lock(`kt`, `ks`, `tA`)
   exactly `a` with `CA` confirmations; that `now + 30 h ≤ tA ≤ now + 50 h`; and that every σT
   verifies, none missing, none extra. S sets `tB = now + 12 h`, publishes lock B, signs
   refund B and its own half **πS** of each payout A, and gives T **σS**, an adaptor signature
   by `ks` on claim B encrypted to `Y`. S leaves the *finisher* (payouts, πS, σT, σS, `Y`) and
   refund B with the server and keeps both.
4. **T's claim.** T checks that lock B pays lock(`kt`, `ks`, `tB`) exactly `b` with `CB`
   confirmations, that σS verifies, and that `now + 3 h ≤ tB`. T decrypts σS with `y`, adds its
   signature and publishes claim B until it has two confirmations.
5. **Finish.** Whoever holds the finisher and sees claim B, in a block or a mempool, extracts
   `y`, decrypts σT and publishes payout A until it has two confirmations. Unconfirmed after
   2 h, or refused by every explorer, it is replaced by the next fee up; with under 6 h left
   before `tA` the highest goes out at once.
6. **Refunds.** Refund B is published once chain B's median time has passed `tB` with lock B
   unclaimed; refund A once chain A's has passed `tA` with lock A unspent. The server does
   this and so does each party's page. For T it comes first: from lock A's confirmation until
   claim B is out, T's page looks to refund A before anything else, so no answer from the
   server or from S can hold it waiting past `tA`. Once claim B is out T never refunds.

`CA`, `CB` are 2 on the SHA-256 fork and 3 on XBT. `tA − tB ≥ 18 h` follows from step 3.

## The property

> An honest party that follows these steps never ends with neither coin: T does not lose `a`
> without receiving `b`, nor S `b` without `a`, and neither coin stays locked for good —
> whatever the other party, the server, one explorer per chain, or a miner with a minority of
> hashrate does.

Why it should hold: payout A needs T's signature, which exists only as σT, which opens only
with `y`, which leaves T only inside claim B. Claim B needs S's signature, which exists only
as σS, made after S saw lock A buried. T publishes claim B only while refund B cannot be
valid; S, or anyone with the finisher, then has until `tA` to get payout A confirmed.

## What it relies on

Each **[U]** is something the code relied on that the protocol does not itself guarantee.

- **[U1] Both chains keep making blocks.** `tB` is judged by chain B and `tA` by chain A. If B
  stalls for 18 h while A runs, T can refund A and still claim B.
- **[U2] A transaction with a fee fixed up to 48 h earlier confirms within its window**
  (`model/timing.qnt`): claim B within 3 h of being sent, or within 1 h if chain B's clock has
  been pushed 2 h ahead; payout A within 17 h of the claim, or 15 h in the worst case. Pushing
  a clock takes six of a chain's last eleven blocks. For payout A the highest fee version is
  what must suffice; claim B has one version. Past that, the recipient's wallet can spend the
  output at a higher fee.
- **[U3] Two of three explorers per chain tell the truth and answer,** and no reorg goes
  deeper than `CA` / `CB`.
- **[U4] Someone acts inside the windows.** After step 4 someone with the finisher publishes
  payout A before `tA`: the server, or S's page. T's page is open between S's visit and
  `tB − 3 h`, or the swap unwinds. With the server withholding, each party's own page must
  come back before its refund is needed.
- **[U5] The party's clock is right:** not behind either chain's median time, not more than
  2 h ahead of both tips. The page checks this.
- **[U6] The party's browser keeps its record,** or the party kept the backup file. `kt`, `y`
  and `ks` exist nowhere else.
- **[U7] The adaptor signature is sound** (`docs/adaptor.md`).
- **[U8] One swap per key.** A seller's page signs lock B once; a second device or an old
  backup that signs again breaks this. The page refuses when it can tell.
- **[U9] The chains' rules are as the code assumes:** median-time lock times, the unified
  sighash on XBT (opt-in there, so a plain SHA-256-fork signature also verifies on XBT),
  replacement by fee, standard relay of these scripts. Tested on real nodes in `taker/tests/`.

## Not covered

Delay and nuisance: a seller who never answers costs T 48 h; a taker who never claims costs S
12 h; the taker holds a free option on the price from S's visit until `tB − 3 h`. A party who
pays from coins older than the chains' split can have that payment repeated on the other
chain; the page warns.
