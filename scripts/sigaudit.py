#!/usr/bin/env python3
"""Start the XBT regtest node of a finished test run and count signature hash types on chain.

Every ECDSA signature in every non-coinbase transaction is classified by its last byte. On XBT
a swap is replay-safe only if all of them carry SIGHASH_UNIFIED (0x20).
usage: audit_sighash.py <datadir of xbt_0> <xbtd> <xbt-cli>
"""
import collections, json, subprocess, sys, time

datadir, xbtd, cli = sys.argv[1:4]
base = [cli, f"-datadir={datadir}", "-regtest", "-rpcwait", "-rpcwaittimeout=60", "-rpcuser=test0", "-rpcpassword=test_pass0"]
proc = subprocess.Popen([xbtd, f"-datadir={datadir}", "-noconnect"])
if True:
    time.sleep(3)
    assert proc.poll() is None, "node did not start"
try:
    def rpc(*a):
        return json.loads(subprocess.check_output(base + list(a)) or b"null")
    time.sleep(2)
    height = rpc("getblockcount")
    def is_der(h):
        if len(h) < 18 or h[:2] != "30": return False
        n = int(h[2:4], 16)
        return len(h) == n * 2 + 6
    counts = collections.Counter(); by_kind = collections.Counter(); legacy = []
    for hgt in range(1, height + 1):
        blk = rpc("getblock", subprocess.check_output(base + ["getblockhash", str(hgt)]).decode().strip(), "2")
        for tx in blk["tx"][1:]:
            for vin in tx["vin"]:
                wit = vin.get("txinwitness", [])
                kind = "p2wpkh" if len(wit) == 2 and len(wit[1]) == 66 else f"script({len(wit)} items)"
                for el in wit:
                    if is_der(el):
                        t = int(el[-2:], 16)
                        counts[hex(t)] += 1; by_kind[(kind, hex(t))] += 1
                        if not t & 0x20: legacy.append((hgt, tx["txid"], kind))
    print("height", height)
    print("signatures by hash type:", dict(counts))
    for k, v in sorted(by_kind.items()): print("  ", k, v)
    print("legacy (replayable) signatures:", len(legacy))
    for l in legacy[:10]: print("  ", l)
finally:
    subprocess.call(base + ["stop"]); proc.wait(timeout=60)
