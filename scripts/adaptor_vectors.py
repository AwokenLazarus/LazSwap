#!/usr/bin/env python3
"""Make test vectors for the taker's adaptor signatures from BasicSwap's own library.

Run in BasicSwap's Python environment (its coincurve fork):
    python scripts/adaptor_vectors.py > taker/tests/data/adaptor_vectors.json

Keys and messages come from a fixed seed, so the output is the same on every run with the same
library version.
"""
import hashlib
import json

from coincurve.ecdsaotves import (
    ecdsaotves_dec_sig,
    ecdsaotves_enc_sign,
    ecdsaotves_enc_verify,
    ecdsaotves_rec_enc_key,
)
from coincurve.keys import PrivateKey, PublicKey

ORDER = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141


def h(tag, i):
    return hashlib.sha256(f"lazswap/{tag}/{i}".encode()).digest()


def key(tag, i):
    return ((int.from_bytes(h(tag, i), "big") % (ORDER - 1)) + 1).to_bytes(32, "big")


valid, invalid = [], []
for i in range(64):
    sk_s, sk_e = key("sign", i), key("encrypt", i)
    if i == 0:
        sk_s = (1).to_bytes(32, "big")
    if i == 1:
        sk_e = (ORDER - 1).to_bytes(32, "big")
    msg = h("msg", i)
    if i == 2:
        msg = b"\xff" * 32  # above the group order: reduced
    pk_s = PrivateKey(sk_s).public_key.format()
    pk_e = PrivateKey(sk_e).public_key.format()
    ct = ecdsaotves_enc_sign(sk_s, pk_e, msg)
    assert ecdsaotves_enc_verify(pk_s, pk_e, msg, ct)
    sig = ecdsaotves_dec_sig(sk_e, ct)
    assert PublicKey(pk_s).verify(sig, msg, hasher=None)
    rec = ecdsaotves_rec_enc_key(pk_e, ct, sig)
    assert PrivateKey(rec).public_key.format() == pk_e
    valid.append({
        "sign_key": sk_s.hex(), "encrypt_key": sk_e.hex(), "sign_pubkey": pk_s.hex(),
        "encrypt_pubkey": pk_e.hex(), "msg": msg.hex(), "ciphertext": ct.hex(),
        "signature": sig.hex(), "recovered_key": rec.hex(),
    })

    # One changed byte in each field, and each wrong input: all must be refused.
    other = PrivateKey(key("other", i)).public_key.format()
    cases = [("wrong signer", other, pk_e, msg, ct), ("wrong encryption key", pk_s, other, msg, ct),
             ("wrong message", pk_s, pk_e, h("other-msg", i), ct)]
    for name, at in (("R1", 5), ("R2", 40), ("s", 70), ("K1", 100), ("K2", 140), ("r", 170)):
        bad = bytearray(ct)
        bad[at] ^= 1 << (i % 8)
        cases.append((f"changed {name}", pk_s, pk_e, msg, bytes(bad)))
    for name, a, b, m, c in cases if i < 16 else []:
        assert not ecdsaotves_enc_verify(a, b, m, c), name
        invalid.append({"why": name, "sign_pubkey": a.hex(), "encrypt_pubkey": b.hex(), "msg": m.hex(), "ciphertext": c.hex()})

print(json.dumps({"valid": valid, "invalid": invalid}, indent=0))
