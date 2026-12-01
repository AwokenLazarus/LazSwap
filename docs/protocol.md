# The LazSwap swap: specification

What `taker/src/swap2.rs`, `taker/src/protocol2.rs` and `web/flow.mjs` are meant to do, stated
so that it can be checked against something other than the code. **[U]** marks what the code
relies on that the protocol does not itself guarantee.

## Parties, coins, keys

**T**, the taker, pays coin A (`a` on chain A). **S**, the seller, pays coin B (`b` on chain B).
The chains are the SHA-256 fork and XBT, in either order. T holds key `kt` and a secret `y`
with point `Y = y·G`; S holds key `ks` and a deposit key whose address on chain B holds `b`
plus a fee. `kt`, `y`, `ks` are new for each swap. `y` becomes public when the swap completes.

## Transactions

A lock is a P2WSH output of
`IF 2 <kt> <ks> 2 CHECKMULTISIG ELSE <t> CHECKLOCKTIMEVERIFY DROP <owner> CHECKSIG ENDIF`;
`t` is a Unix time, compared by the chain with the median time of its last 11 blocks.

| Name | Spends | Pays | Valid |
|---|---|---|---|
| lock A | T's coins | `a` to lock(owner `kt`, time `tA`) | any time |
| lock B | S's deposit | `b` to lock(owner `ks`, time `tB`) | any time |
| claim B | lock B, both signatures | T's address | any time |
| payout A | lock A, both signatures | S's address | any time |
| refund A | lock A, `kt` alone | T's refund address | chain A median time > `tA` |
| refund B | lock B, `ks` alone | S's refund address | chain B median time > `tB` |

These four have one input and fixed outputs and fees, set when signed. **Payout A and claim B
are each signed at three fees:** the agreed rate, 3 times and 10 times it (a step is dropped
if its rate is over 1,000 sat/vB or its fee over a tenth of the coin). Every version of one
pays the same address; at most one confirms. XBT signatures use hash type `0x21` (unified
sighash), the SHA-256 fork's `0x01`.

## Steps

1. **Listing.** S publishes `ks`, its address for coin A, the terms (`a`, `b`, two fee rates)
   and a signature of these by the deposit key.
2. **Take.** T checks the terms, the fee rates against today's, the signature, and that the
   deposit is confirmed. T sets `tA = now + L`, `L` its own choice from 22 h to 48 h (48 h if
   it does not choose), and pays lock A. At one confirmation T signs and keeps refund A and
   sends S: `kt`, `Y`, `tA`, lock A, its addresses for coin B and for refund A, and **σT**,
   an adaptor signature by `kt`, encrypted to `Y`, on each version of payout A.
3. **S's visit.** S checks from two of three explorers that lock A pays lock(`kt`, `ks`, `tA`)
   exactly `a` with `CA` confirmations; that `now + 20 h ≤ tA ≤ now + 50 h`; that every σT
   verifies, none missing or extra. S sets `tB = now + 8 h`, publishes lock B, signs refund B
   and its half **πS** of each payout A, and gives T **σS**: an adaptor signature by `ks`,
   encrypted to `Y`, on each version of claim B. S leaves the *finisher* (payouts, πS, σT, σS,
   `Y`) and refund B with the server and keeps both.
4. **T's claim.** T checks that lock B pays lock(`kt`, `ks`, `tB`) exactly `b` with `CB`
   confirmations, that every σS verifies (none missing, none extra), and that `now + 3 h ≤ tB`.
   T decrypts σS with `y`, adds its signature and publishes claim B until it has two
   confirmations. Unconfirmed after 30 min, or refused by every explorer, it is replaced by
   the next fee up; with under 2 h left before `tB` the highest goes out at once.
5. **Finish.** Whoever holds the finisher and sees any version of claim B, in a block or a
   mempool, extracts `y`, decrypts σT and publishes payout A until it has two confirmations. Unconfirmed after
   2 h, or refused by every explorer, it is replaced by the next fee up; with under 6 h left
   before `tA` the highest goes out at once.
6. **Refunds.** Refund B is published once chain B's median time has passed `tB` with lock B
   unclaimed; refund A once chain A's has passed `tA` with lock A unspent: by the server and
   by each party's page. For T it comes first: from lock A's confirmation until claim B is
   out, T's page looks to refund A before anything else, so no answer from the server or S
   can hold it waiting past `tA`. Once claim B is out T never refunds.

`CA`, `CB` are 2 on the SHA-256 fork, 3 on XBT. `tA − tB ≥ 12 h` follows from step 3.

**Decline**, instead of step 3. S signs with `ks` the spend of lock A through both keys to T's
refund address, after recording lock A as declined, and never locks for it afterwards. The
server checks the signature and hands it to T, whose page adds its own and publishes it: coin
A is back at once, with no wait for `tA`. The Lazarus bot declines any take it has not locked
for within an hour of lock A's confirmation. A seller who neither locks nor declines leaves T
its refund at `tA`, as before.

## The property

> An honest party that follows these steps never ends with neither coin: T does not lose `a`
> without receiving `b`, nor S `b` without `a`, and neither coin stays locked for good,
> whatever the other party, the server, one explorer per chain, or a miner with a minority
> of hashrate does.

Why: payout A needs T's signature, which exists only as σT, which opens only with `y`, which
leaves T only inside claim B. Claim B needs S's signature, which exists only as σS, made after
S saw lock A buried. T publishes claim B only while refund B cannot be valid; S, or anyone
with the finisher, then has until `tA` to confirm payout A.

## What it relies on

- **[U1] Both chains keep making blocks.** If B stalls for 12 h while A runs, T can refund A
  and still claim B.
- **[U2] Fees fixed up to 48 h earlier confirm in time** (`model/`): claim B within 3 h of
  being sent, 1 h if chain B's clock has been pushed 2 h ahead; payout A within 12 h of the
  claim, 10 h in that worst case. For each, the highest fee version is what must suffice.
  Pushing a clock takes six of a chain's last eleven blocks. Past that, the recipient's wallet
  can spend the output at a higher fee.
- **[U3] Two of three explorers per chain tell the truth and answer,** and no reorg goes
  deeper than `CA` / `CB`.
- **[U4] Someone acts inside the windows:** after step 4, the server or S's page publishes
  payout A before `tA`; T's page is open between S's visit and `tB − 3 h`, or the swap unwinds;
  with the server withholding, each party's own page comes back before its refund is needed.
- **[U5] The party's clock is right:** not behind either chain's median time, not over 2 h
  ahead of both tips. The page checks.
- **[U6] The browser keeps its record,** or the party kept the backup file: `kt`, `y`, `ks`
  exist nowhere else.
- **[U7] The adaptor signature is sound** (`docs/adaptor.md`).
- **[U8] One swap per key:** a second device or old backup that signs lock B again breaks
  this. The page refuses when it can tell.
- **[U9] The chains' rules are as assumed:** median-time lock times, the unified sighash on
  XBT (opt-in, so a plain SHA-256-fork signature also verifies there), replacement by fee,
  relay of these scripts. Tested on real nodes in `taker/tests/`.

## Not covered

Delay: a seller who neither locks nor declines costs T its chosen `L` (22 h to 48 h), a taker
who never claims costs S 8 h, and the
taker holds a free option on the price from S's visit until `tB − 3 h`. A payment made from
coins older than the chains' split can be repeated on the other chain; the page warns.
