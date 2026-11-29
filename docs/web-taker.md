# Web taker: plan

The aim is a page where a swap is four steps: pick the pair and amount, paste the address to
be paid at, send to a one-time deposit address, receive. That is how custodial instant-swap
sites feel. Here nobody but the customer holds the customer's coins: the page is the taker's
side of an atomic swap, running in the browser, against a maker who runs LazSwap.

Scope of the first version: XBT/BTC. XBT/XMR stays in the desktop app for now, because a
Monero wallet in a browser is a project of its own.

## How it works

1. The page reads the makers' offers and shows the best rate for the amount asked.
2. The customer pastes the address to be paid at. The page makes a one-time key in the tab
   and shows the address to deposit to. That address is the customer's own: its key never
   leaves the browser.
3. When the deposit arrives, the page runs the swap with the chosen maker: both sides lock,
   and the page claims the customer's coins to the pasted address.
4. If the maker stops answering, the page refunds the deposit after the lock time.

The tab has to stay open until the swap finishes or refunds. To survive a closed tab or a
dead laptop, the page offers a one-line recovery code (the one-time key and the swap's
details) before the customer sends anything; pasting it back on any device resumes the swap
or takes the refund.

## What the browser has to speak

Makers are stock LazSwap nodes. The page is one more peer to them, so it implements the
bidder's half of what BasicSwap already does:

| Piece | In BasicSwap | For the browser |
|-------|--------------|-----------------|
| Transport | Nostr relays (`doc/nostr.md`), events of kind 4859 | WebSocket to the same relays |
| Payload encryption and message formats | `util/smsg.py`, `messages_npb.py` | port, checked against vectors made by the Python code |
| Swap protocol | adaptor-signature swap, bidder side | port of the bidder's state machine |
| Adaptor signatures | `ecdsaotves` module of BasicSwap's secp256k1 fork | the same C code built for WebAssembly |
| XBT signatures | unified sighash (`interface/xbt/sighash.py`) | port, checked against the Knots vectors |
| Chain access | the user's own nodes over RPC | explorer HTTP APIs: watch an address, read a transaction, broadcast |

The adaptor-signature protocol is used, not the simpler hash-lock one, for a reason: in it
the transaction that pays the swap out is agreed and signed by both sides in advance, which
is what lets a maker and a taker each check that the 1% service fee output is in it. In a
hash-lock swap the redeemer signs alone and nothing can make them include a fee.

## Trust

- **Coins:** never held by the site or the maker. A swap completes for both or refunds for both.
- **The page's code:** the customer trusts the JavaScript the site serves, as with any web
  wallet. The build is reproducible from this repository and the page can be saved and run
  from disk.
- **Chain data:** the page believes the explorer it asks. It asks two independent ones for
  the facts money depends on (that a lock is confirmed, and for how much) and stops if they
  disagree. A customer can point it at their own node's explorer.

## Order of work

1. A headless taker (the same code the page will use, run under Node) completes an XBT/BTC
   swap and a refund against a LazSwap maker on regtest, over a local Nostr relay.
2. The page on top of it, with the recovery code.
3. A maker running on test coins, then a mainnet trial with small amounts.

Not decided: whether the taker code is TypeScript or Rust compiled to WebAssembly. Rust would
let the same code go into wallets later.
