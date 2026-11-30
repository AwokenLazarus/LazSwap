#!/usr/bin/env python3
"""Make test vectors for the taker's swap transactions from the LazSwap fork of BasicSwap.

Run in BasicSwap's Python environment, from its checkout:
    python <LazSwap>/scripts/swap_tx_vectors.py > <LazSwap>/taker/tests/data/swap_tx_vectors.json

Seeded, so the output is the same on every run.
"""
import json
import logging
import random

from coincurve.keys import PrivateKey

from basicswap.contrib.test_framework.messages import COutPoint, CTxIn, CTxOut
from basicswap.contrib.test_framework.script import CScript, OP_0
from basicswap.contrib.test_framework.segwit_addr import encode_segwit_address
from basicswap.interface.btc.btc import BTCInterface
from basicswap.protocols.xmr_swap_1 import XmrSwapInterface
from tests.basicswap.util.common import REQUIRED_SETTINGS

rng = random.Random("lazswap/swap-tx")
FEE_ADDRESS = encode_segwit_address("bcrt", 0, bytes([0x11] * 20))


class Log:
    safe_logs = True

    def id(self, b):
        return b.hex()

    def info(self, *a):
        pass

    debug = warning = error = info


class Client:
    log = Log()

    def __init__(self, fee):
        self.settings = {"swap_service_fee": fee} if fee else {}


def interface(fee):
    settings = {"rpcport": 0, "rpcauth": "none"}
    settings.update(REQUIRED_SETTINGS)
    ci = BTCInterface(settings, "regtest")
    # Only the settings and the log of a swap client are used here.
    ci._sc = Client(fee)
    ci._log = Client.log
    return ci


def pubkey():
    return PrivateKey(rng.randbytes(32)).public_key.format()


cases = []
for i in range(48):
    fee = None
    if i % 3:
        fee = {"ppm": rng.choice([10000, 2500, 100000]), "min_sats": rng.choice([546, 1000]), "dest": {"BTC": FEE_ADDRESS}}
    ci = interface(fee)
    kal, kaf = pubkey(), pubkey()
    value = rng.choice([20000, 100000, 12345678, 4000000000, rng.randrange(30000, 10**10)])
    fee_rate = rng.choice([1000, 1001, 2500, 10000, 33333])
    lock1 = rng.choice([1, 16, 17, 96, 144, 2016, (1 << 22) | 20])
    csv = rng.choice([1, 16, 17, 127, 128, 144, 32767, 32768, (1 << 22) | 127])
    script = XmrSwapInterface().genScriptLockTxScript(ci, kal, kaf)

    # A funded lock tx: an input, and the lock output among change outputs.
    lock = ci.loadTx(ci.createSCLockTx(value, script), allow_witness=False)
    lock.vin.append(CTxIn(COutPoint(rng.getrandbits(256), rng.randrange(4)), nSequence=0xFFFFFFFD))
    for _ in range(rng.randrange(3)):
        change = CTxOut(rng.randrange(1000, 10**9), CScript([OP_0, rng.randbytes(20)]))
        lock.vout.insert(rng.randrange(len(lock.vout) + 1), change)
    lock_bytes = lock.serialize_without_witness()

    refund, refund_script, refund_value = ci.createSCLockRefundTx(lock_bytes, script, kal, kaf, lock1, csv, fee_rate)
    pkh_refund = rng.randbytes(20)
    refund_spend = ci.createSCLockRefundSpendTx(refund, refund_script, pkh_refund, fee_rate)
    dest = rng.randbytes(20) if i % 2 else bytes(CScript([OP_0, rng.randbytes(32)]))
    dest_script = bytes(ci.getScriptForPubkeyHash(dest)) if len(dest) == 20 else dest
    spend = ci.createSCLockSpendTx(lock_bytes, script, dest, fee_rate, tx_lock_refund_bytes=refund)
    spend_alone = ci.createSCLockSpendTx(lock_bytes, script, dest, fee_rate)
    service = ci.swapServiceFee(value)
    cases.append({
        "kal": kal.hex(), "kaf": kaf.hex(), "fee_rate": fee_rate, "lock1": lock1, "csv": csv, "value": value,
        "service_fee": None if fee is None else {"ppm": fee["ppm"], "min_sats": fee["min_sats"], "script": service[0].hex(), "value": service[1]},
        "lock_script": bytes(script).hex(), "lock_tx": lock_bytes.hex(),
        "lock_refund_tx": refund.hex(), "lock_refund_script": bytes(refund_script).hex(), "lock_refund_value": refund_value,
        "refund_to": pkh_refund.hex(), "lock_refund_spend_tx": refund_spend.hex(),
        "dest_script": dest_script.hex(), "lock_spend_tx": spend.hex(), "lock_spend_tx_own_fee": spend_alone.hex(),
    })
print(json.dumps(cases, indent=0))
