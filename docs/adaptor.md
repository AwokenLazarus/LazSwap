# The adaptor signature: what was compared, what was decided

The swap's one piece of non-standard cryptography is the adaptor signature: a signature that is
handed over encrypted to a point `Y`, that can be checked while still encrypted, and that
reveals `y` once its decryption is published.

## What was there

`taker/src/adaptor.rs` (since deleted; see the git history) was a port of BasicSwap's `ecdsaotves` C module (their secp256k1 fork,
`src/modules/ecdsaotves/main_impl.h`). It matched BasicSwap's own library byte for byte on 64
vectors. Its proof that the two nonce points share one secret is a Fiat-Shamir proof whose
challenge hashes `R1 ‖ R2 ‖ K1 ‖ K2` and nothing else.

## What the published construction does

The construction specified for Discreet Log Contracts
([dlcspecs, ECDSA-adaptor.md](https://github.com/discreetlogcontracts/dlcspecs/blob/master/ECDSA-adaptor.md))
and implemented in `secp256k1-zkp` (`src/modules/ecdsa_adaptor/`) hashes
`R' ‖ Y ‖ R ‖ R1 ‖ R2` into the challenge (`dleq_impl.h`, `secp256k1_dleq_challenge`): the
encryption key `Y` is part of the statement being proven. The underlying scheme and its security
argument are in Aumayr et al., *Generalized Channels from Limited Blockchain Scripts and Adaptor
Signatures* (2020), and Fournier, *One-Time Verifiably Encrypted Signatures* (2019).

## Why the difference matters here

In BasicSwap the party that verifies an encrypted signature also supplied the encryption key,
so the signer cannot choose it. In this swap the taker signs *and* chooses `Y`. With `Y` left
out of the challenge, a signer can fix every other value first and then solve for a `Y` that
makes the proof pass, while the "signature" decrypts to nothing. A seller who accepted it would
lock coin B against a payout that can never be made. `taker/tests/protocol2_attacks.rs` makes
the same move against the published proof and shows it refused.

An interim fix added the signer's key, `Y` and the message to BasicSwap's challenge. That
closed the attack, but it was a construction of our own, with no outside vectors and no outside
review.

## What was decided

**Replaced.** The swap uses the published construction, implemented in
`taker/src/ecdsa_adaptor.rs` in the same 162-byte format as `secp256k1-zkp`. The home-made
variant and the BasicSwap format are both deleted; no other adaptor signature is in the code.

## What shows the replacement is right

All of this is run by `cargo test --test ecdsa_adaptor_vectors`:

| Evidence | Source | Result |
|---|---|---|
| The 11 specification vectors: verify, decrypt, recover, serialization, including the negated-signature and wrong-proof cases | `secp256k1-zkp` `tests_impl.h` (commit 6a01f716) and, independently, dlcspecs `test/ecdsa_adaptor.json` (master) — the same 11 from both | all as specified |
| Encryption, which those vectors do not cover: 24 key/message sets, each with and without auxiliary randomness | made by `secp256k1-zkp` itself (commit a2c9ab3), compiled from source with gcc, driver in `scripts/zkp_encrypt_vectors.c` | 48 of 48 signatures identical, all 162 bytes |
| What it makes verifies, decrypts to a valid ECDSA signature, and gives `y` back; a changed signer, message or `Y` is refused | own test, 40 key sets | pass |
| The forgery that works against the old proof | `protocol2_attacks.rs` | accepted by the old check, refused by the new one under every key the forger can offer |
| Whole swaps with it on two chains | `regtest_swap2.rs`, real nodes | pass, both directions |

## How confident, and what is not shown

- **That the code computes the published scheme:** high. Byte-identical output against the
  reference implementation, for encryption and for every published vector, leaves little room.
- **That the published scheme is secure:** this rests on the cited papers and on the review
  the DLC specification and `secp256k1-zkp` have had, not on anything done here.
- **Not shown: resistance to side channels.** The arithmetic is the `k256` crate's, which is
  written to be constant-time, but this code has had no side-channel review. In a browser, the
  key is in the page's memory anyway.
- **Not shown: that the swap uses it correctly.** A sound signature scheme used in the wrong
  order is still unsafe. That is what `docs/protocol.md` and the model in `model/` are for.
- **A single author.** No cryptographer has read this implementation.
