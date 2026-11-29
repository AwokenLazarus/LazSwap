# LazSwap

Layer 1 atomic swaps for Bitcoin (XBT): XBT/BTC and XBT/XMR, with no custodian.

Each side locks coins in a transaction on its own chain. Both then redeem, or both are
refunded after a timeout. Nobody holds anyone else's coins at any point, and no Lightning
channel is involved, so a swap is as large as the two parties want it to be.

**Status: regtest only. Do not use with real coins yet.**

## How it is built

LazSwap is [BasicSwap](https://github.com/basicswap/basicswap) with XBT added as a coin.
The swap engine, protocols and wallet handling are BasicSwap's; they are not copied here.

| Part | Where |
|------|-------|
| BasicSwap with the XBT coin module | fork: [AwokenLazarus/basicswap](https://github.com/AwokenLazarus/basicswap), branch `xbt` |
| The commit this repo is tested against | [`basicswap.pin`](basicswap.pin) |
| Scripts to run the regtest swaps and audit them | [`scripts/`](scripts) |
| The taker's side as a Rust library, for the web page (started) | [`taker/`](taker) |
| Design notes: replay protection, the service fee, what is tested | [`docs/design.md`](docs/design.md) |
| Plan for the web page a swap is made from | [`docs/web-taker.md`](docs/web-taker.md) |

XBT is Bitcoin on BLAKE2b proof of work (Bitcoin Knots 29.4.1 and later, from block 961,640).
BTC here means the coin of the SHA-256 fork. The two share their history up to that block,
which is the one thing a swap between them has to be careful about: see the design notes.

## What works on regtest

- XBT to XMR and XMR to XBT
- XBT to BTC and BTC to XBT
- Refunds for both pairs, for whichever side walks away
- Every signature a swap puts on the XBT chain is replay protected (`SIGHASH_UNIFIED`)
- A service fee (1% in the tests) paid on-chain by a completed swap, and by none that is refunded

## Run the tests

You need a Linux machine with Python 3.12 and about 8 GB of memory.

```bash
git clone https://github.com/AwokenLazarus/LazSwap && cd LazSwap
scripts/setup.sh          # clones the pinned fork, installs it, downloads and verifies the nodes
scripts/regtest.sh        # runs the XBT swap and refund tests
scripts/sigaudit.sh       # counts signature types on the XBT regtest chain the tests left
```

## Your own node

A swap talks to nodes you run: your Bitcoin Knots node for XBT, and your own BTC or Monero
node for the other side. There is no hosted node and there will not be one.

## Licence

MIT. BasicSwap is MIT, copyright its authors.
