#!/usr/bin/env python3
"""Make test vectors for the taker's messages from BasicSwap's own classes.

    PYTHONPATH=<basicswap checkout> python scripts/message_vectors.py > taker/tests/data/message_vectors.json

Seeded, so the output is the same on every run.
"""
import ast
import inspect
import json
import os
import random

import basicswap
import basicswap.messages_npb as npb


def message_types():
    # Read from the source: importing basicswap_util needs BasicSwap's whole environment.
    path = os.path.join(os.path.dirname(basicswap.__file__), "basicswap_util.py")
    tree = ast.parse(open(path).read())
    cls = next(n for n in tree.body if isinstance(n, ast.ClassDef) and n.name == "MessageTypes")
    names = [n.targets[0].id for n in cls.body if isinstance(n, ast.Assign)]
    assert all(ast.unparse(n.value) == "auto()" for n in cls.body if isinstance(n, ast.Assign))
    return {name: i + 1 for i, name in enumerate(names)}


rng = random.Random("lazswap/messages")
KINDS = {(0, 0): "Int", (0, npb.NPBF_BOOL): "Int", (2, 0): "Bytes", (2, npb.NPBF_STR): "String"}


def value(kind, full):
    if not full and rng.random() < 0.3:
        return {"Int": 0, "Bytes": b"", "String": ""}[kind]
    if kind == "Int":
        return rng.choice([1, 127, 128, 16383, 16384, rng.getrandbits(32), rng.getrandbits(63)])
    if kind == "Bytes":
        return rng.randbytes(rng.choice([1, 20, 32, 33, 127, 128, 196, 300]))
    return "".join(rng.choice("abcXYZ019,_é漢") for _ in range(rng.randint(1, 40)))


out = {"types": message_types(), "classes": {}}
for name, cls in inspect.getmembers(npb, inspect.isclass):
    if cls is npb.NonProtobufClass or not issubclass(cls, npb.NonProtobufClass):
        continue
    fields = [[num, fname, KINDS[(wire, ftype)]] for num, (fname, wire, ftype) in cls._map.items()]
    cases = []
    for i in range(12):
        values = {fname: value(kind, full=i == 0) for _, fname, kind in fields}
        encoded = cls(**values).to_bytes()
        back = cls()
        back.from_bytes(encoded)
        assert all(getattr(back, k) == v for k, v in values.items())
        cases.append(encoded.hex())
    out["classes"][name] = {"fields": fields, "cases": cases}
print(json.dumps(out, ensure_ascii=False, indent=0))
