// Failing regression tests from the 2026-12-02 audit; each documents behavior at eef530f.
import { test } from "node:test";
import assert from "node:assert/strict";
import { Chain } from "../chain.mjs";

const A = "https://a.example", B = "https://b.example", C = "https://c.example";
const LOCK = "ab".repeat(32), REAL = "cd".repeat(32);

function transport(explorers) {
  return async (url) => {
    const u = new URL(url), explorer = explorers[u.origin];
    const value = explorer?.[u.pathname.replace(/^\/api/, "")];
    if (value === undefined) return new Response("not found", { status: 404 });
    return new Response(typeof value === "string" ? value : JSON.stringify(value));
  };
}

test("one explorer cannot hide a real spend behind twelve fake candidate ids", async () => {
  const fakeIds = Array.from({ length: 12 }, (_, n) => (n + 1).toString(16).padStart(64, "0"));
  const realHex = `spend:${LOCK}:0`;
  const honest = () => ({
    [`/tx/${LOCK}/outspends`]: [{ spent: false }],
    "/address/lock/txs": [{ txid: REAL, vin: [{ txid: LOCK, vout: 0 }] }],
    [`/tx/${REAL}/hex`]: realHex,
  });
  const liar = {
    [`/tx/${LOCK}/outspends`]: [{ spent: false }],
    "/address/lock/txs": fakeIds.map((txid) => ({ txid, vin: [{ txid: LOCK, vout: 0 }] })),
    ...Object.fromEntries(fakeIds.map((txid) => [`/tx/${txid}/hex`, "0200"])),
  };
  const chain = new Chain([A, B, C], {
    fetchFn: transport({ [A]: liar, [B]: honest(), [C]: honest() }),
    verifySpend: (hex, txid, vout) => hex === `spend:${txid}:${vout}` ? REAL : null,
  });
  const seen = await chain.spends(LOCK, 0, "lock");
  assert.deepEqual(seen.candidates, [{ txid: REAL, hex: realHex }]);
});
