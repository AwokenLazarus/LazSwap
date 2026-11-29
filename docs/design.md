# Design notes

## Why a fork of BasicSwap

BasicSwap already does adaptor-signature atomic swaps between Bitcoin-like coins and Monero,
with refunds, a peer-to-peer offer book and a market-making script. XBT has Bitcoin's script,
addresses and wallet RPC, so it is a thin coin module on top: chain parameters, provisioning
from the Bitcoin Knots release, and an interface that differs from Bitcoin's in one respect,
the signature hash.

## Shared history and replay

XBT and the SHA-256 fork share every block up to 961,639. An output created before the fork
exists on both chains until it is spent on each. A transaction valid on both can be
rebroadcast from one to the other by anyone.

**XBT side.** Bitcoin Knots defines an opt-in signature hash, `SIGHASH_UNIFIED` (0x20,
`doc/unified-sighash.md` in Knots). A signature that opts in signs a different message, which
a node without the fork cannot verify, so the transaction cannot be replayed on the SHA-256
fork. In the XBT coin module:

- every swap signature is made as `SIGHASH_ALL | SIGHASH_UNIFIED` (0x21): lock spend, refund,
  refund spend, and the adaptor signatures;
- a counterparty's signature of any other type is rejected;
- the signature hash is implemented from the Knots document and checked against Knots' own
  test vectors (`tests/basicswap/test_xbt_sighash.py` in the fork).

The Knots wallet signs its own transactions the same way, so the transaction that funds a
swap is protected too. `scripts/sigaudit.sh` verifies this on the chain the tests leave
behind: it reads every signature in every non-coinbase transaction and counts them by type.

**BTC side.** The SHA-256 fork has no such signature type, and XBT still accepts the legacy
one. A BTC swap funded from an output that predates the fork and has not moved on XBT since
could be replayed on XBT: the twin coins there would enter the same swap script, and the
swap's later spends could be replayed after them. So when an XBT node is configured, BTC
funding checks each chosen input against the XBT node (`gettxout`) and leaves out any output
that is still unspent there. If nothing else can pay, funding fails with a message saying
so. Moving those coins once on XBT, with any XBT wallet, splits them.

## Service fee

A completed swap pays a service fee, on-chain, with no account and no custody. The
transaction that pays the locked coin out to its new owner has a second output: the fee, a
share of the locked amount (`ppm`), with a floor in sats, to an address per coin. It is set
in `basicswap.json`:

```json
"swap_service_fee": {"ppm": 10000, "min_sats": 546, "dest": {"XBT": "<address>", "BTC": "<address>"}}
```

Both sides sign that transaction before any coin is locked, and each checks it against its
own setting: a spend that leaves the fee out, pays it short or pays it elsewhere is refused.
So two parties running LazSwap as shipped cannot skip it, and one cannot skip it on the
other. A swap that is refunded never broadcasts that transaction and pays no fee. The fee is
in the coin locked first (XBT in an XBT/XMR swap; XBT or BTC in an XBT/BTC swap).

It works only for adaptor-signature swaps, where the payout is agreed in advance. The code
is open: two parties who both patch it out can swap without it.

## What is tested

In the fork, `tests/basicswap/extended/test_xbt.py` runs against regtest nodes (Bitcoin Knots
with the fork active, Bitcoin Core, Monero, Particl for the message network):

| Case | Pairs |
|------|-------|
| Full swap, both directions | XBT/XMR, XBT/BTC |
| Leader recovers its lock | XBT/XMR, XBT/BTC both directions |
| Follower recovers its lock | XBT/XMR, XBT/BTC both directions |
| Follower recovers the second lock | XBT/XMR |
| Service fee paid by completed swaps on both chains, none by a refund | XBT, BTC |
| A payout without the fee, with less, or to another address is refused | XBT |

The regtest XBT nodes run with standard relay policy (`acceptnonstdtxn=0`), so every swap
transaction in those tests is one the node relays and mines by its default rules.

## Not done yet

- A run on mainnet nodes with small amounts.
- The market-making bot and where its prices come from.
- Swap types other than adaptor-signature are untested for XBT and should stay off.
