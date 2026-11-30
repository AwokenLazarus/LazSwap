# LazSwap

Swap XBT and BTC directly with another person, on chain, from a web page:
[swap.lazarus-xbt.xyz](https://swap.lazarus-xbt.xyz/). No account, no fee between users, and
nobody in the middle holds a key or a coin.

**Status: beta, small amounts only.** The swap has passed on two regtest chains and is being
tested on mainnet. XMR is planned, not built.

## How a swap goes

1. **A seller posts a listing** and sends the coins to a deposit address whose key exists only
   in the seller's browser.
2. **A buyer takes it** and pays, from any wallet, into a lock that the two of them can open
   together, or the buyer alone after two days.
3. **The seller comes back once**, for about a minute. The page checks the buyer's payment on
   chain, locks the seller's coins the same way, signs, and the seller can leave.
4. **The buyer's page collects** the seller's coins. Collecting reveals the secret that releases
   the buyer's payment to the seller, and the site delivers it.
5. **If either side stops**, each gets their own coins back after a waiting time. Refunds are
   signed in advance.

The site keeps the listings board, passes messages between the two parties, and runs a
watchtower that publishes transactions the parties signed. Every one of those pays an address
fixed by the party that signed it, so the site can withhold but cannot redirect.

## What is here

| Part | Where |
|---|---|
| The swap: scripts, transactions, both parties, adaptor signatures, XBT's signature hash | [`taker/`](taker) (Rust, also built to WebAssembly) |
| What the page does for a user, step by step; reading chains through several explorers | [`web/`](web) |
| The page | [`site/`](site) |
| The server: board, mailbox, watchtower (a Cloudflare Worker) | [`server/`](server) |
| Regtest chains, builds, the mainnet test driver | [`scripts/`](scripts) |
| Design notes | [`docs/`](docs) |

## Safety properties, and their limits

- **On XBT every swap signature uses the unified signature hash** (`SIGHASH_UNIFIED`), which
  the SHA-256 fork rejects, so a swap transaction cannot be replayed there. A user who pays
  from coins that exist on both chains can still have *that payment* repeated on the other
  chain: split such coins first. The page warns when it sees this.
- **A chain fact counts only when two independent block explorers agree on it.**
- **Each party checks the other's messages before it signs**: amounts, scripts, signatures,
  time locks, the terms themselves. Attacks found in review are kept as tests
  (`taker/tests/protocol2_attacks.rs`).
- **The page loads no third-party code**, and its Content-Security-Policy allows connections
  only to the site and the named explorers. The page's code is still the trust point: whoever
  can change what the site serves can take keys held in a browser. `scripts/build-site.sh`
  prints the hash of every file a browser loads.
- **Liveness matters inside the time windows.** After a buyer collects, the seller's payout
  must confirm before the buyer's refund time (at least 18 hours later). The watchtower does
  this; the seller's safety file lets anyone do it.
- **Fees on signed transactions are fixed** when a swap starts, at twice the going rate.

## Running the tests

```sh
cd taker && cargo test                      # unit tests, vectors, attacks
scripts/regtest-nodes.sh start              # two regtest chains (needs the node binaries)
LAZSWAP_BTC_RPC=http://127.0.0.1:19443 LAZSWAP_XBT_RPC=http://127.0.0.1:19543 \
  cargo test -- --test-threads=1            # adds whole swaps on the chains
scripts/build-wasm.sh                       # needs clang and the wasm32 target
node --test server/test/api.test.mjs        # server and watchtower
LAZSWAP_BTC_RPC=… LAZSWAP_XBT_RPC=… node web/test/flow-regtest.mjs   # both users, end to end
```

`taker/` also holds an earlier swap in BasicSwap's shape (`protocol.rs`, `swap_tx.rs`), kept
with its test vectors; the site does not use it. XBT support for BasicSwap itself is in
[AwokenLazarus/basicswap](https://github.com/AwokenLazarus/basicswap), branch `xbt`.

MIT licence.

## Evidence

`docs/assurance.md` says what has been shown about the swap and what has not: the specification, the model, the signature vectors, hostile schedules on real nodes, and the mutation and fuzzing scores.
