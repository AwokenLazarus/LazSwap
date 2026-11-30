// chain.mjs against explorers that lie, disagree or are down.   node --test web/test/chain.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { Chain } from "../chain.mjs";

// An explorer as a table of path -> answer; a missing path is a 404, "down" throws.
function net(explorers) {
  return async (url, init = {}) => {
    const u = new URL(url);
    const ex = explorers[u.origin];
    if (!ex || ex === "down") throw new Error("connection refused");
    if (init.method === "POST") { (ex.posted ||= []).push(init.body); return new Response(ex.reject ? "bad-txns" : "txid", { status: ex.reject ? 400 : 200 }); }
    const v = ex[u.pathname.replace(/^\/api/, "")];
    if (v === undefined) return new Response("not found", { status: 404 });
    return new Response(typeof v === "string" ? v : JSON.stringify(v), { status: 200 });
  };
}
const A = "https://a.example", B = "https://b.example", C = "https://c.example";
const TX = "ab".repeat(32), HASH = "00".repeat(31) + "01";
const honest = () => ({
  "/blocks/tip/height": "100", "/block-height/100": HASH, [`/block/${HASH}`]: { id: HASH, timestamp: 1000, mediantime: 900 },
  [`/tx/${TX}/hex`]: "0200", [`/tx/${TX}/status`]: { confirmed: true, block_height: 98, block_hash: HASH },
  "/address/addr/utxo": [{ txid: TX, vout: 0, value: 5000, status: { confirmed: true } }],
  "/address/addr/txs": [], "/v1/fees/recommended": { fastestFee: 3 },
});
const chain = (explorers, quorum = 2) => new Chain(Object.keys(explorers), { quorum, fetchFn: net(explorers), timeoutMs: 500 });

test("three honest explorers agree", async () => {
  const c = chain({ [A]: honest(), [B]: honest(), [C]: honest() });
  assert.deepEqual(await c.tip(), { height: 100, hash: HASH, time: 1000, mediantime: 900 });
  assert.deepEqual(await c.tx(TX), { txid: TX, hex: "0200", confirmations: 3, blockHash: HASH });
  assert.deepEqual(await c.utxos("addr"), [{ txid: TX, vout: 0, value: 5000, confirmed: true }]);
  assert.equal(await c.feeRate(), 3000);
});

test("one lying explorer out of three changes nothing", async () => {
  const liar = { ...honest(), "/blocks/tip/height": "999", "/block-height/999": "ff".repeat(32), [`/block/${"ff".repeat(32)}`]: { id: "ff".repeat(32), timestamp: 9_999_999, mediantime: 9_999_000 },
    [`/tx/${TX}/hex`]: "0200ff", [`/tx/${TX}/status`]: { confirmed: true, block_height: 1, block_hash: "ee".repeat(32) },
    "/address/addr/utxo": [{ txid: TX, vout: 0, value: 5_000_000, status: { confirmed: true } }],
    [`/tx/${"cd".repeat(32)}/hex`]: "0200", [`/tx/${"cd".repeat(32)}/status`]: { confirmed: true, block_height: 50, block_hash: HASH } };
  const c = chain({ [A]: liar, [B]: honest(), [C]: honest() });
  assert.equal((await c.tip()).height, 100, "a height only one explorer claims is not the tip");
  assert.equal((await c.tip()).time, 1000);
  assert.equal((await c.tx(TX)).hex, "0200");
  assert.equal((await c.tx(TX)).confirmations, 3);
  assert.equal((await c.utxos("addr"))[0].value, 5000);
  assert.equal(await c.tx("cd".repeat(32)), null, "a transaction only one explorer knows does not exist");
});

test("with one explorer down the other two still carry it; with two down nothing is believed", async () => {
  const c = chain({ [A]: "down", [B]: honest(), [C]: honest() });
  assert.equal((await c.tip()).height, 100);
  assert.equal((await c.tx(TX)).confirmations, 3);
  const alone = chain({ [A]: "down", [B]: "down", [C]: honest() });
  await assert.rejects(alone.tip(), /do not answer/);
  assert.equal(await alone.tx(TX), null);
  await assert.rejects(alone.utxos("addr"), /do not agree/);
});

test("two explorers that disagree are not a quorum", async () => {
  const other = { ...honest(), "/address/addr/utxo": [] };
  const c = chain({ [A]: honest(), [B]: other });
  await assert.rejects(c.utxos("addr"), /do not agree/);
});

test("a transaction seen unconfirmed has no confirmations", async () => {
  const pending = () => ({ ...honest(), [`/tx/${TX}/status`]: { confirmed: false } });
  const c = chain({ [A]: pending(), [B]: pending() });
  assert.equal((await c.tx(TX)).confirmations, 0);
  // One explorer saying "confirmed" against one saying "not" is no agreement: not confirmed.
  const split = chain({ [A]: honest(), [B]: pending() });
  assert.equal((await split.tx(TX)).confirmations, 0);
});

test("broadcast reaches every explorer and counts those that took it", async () => {
  const ex = { [A]: honest(), [B]: { ...honest(), reject: true }, [C]: "down" };
  const sent = await chain(ex).broadcast("0200");
  assert.equal(sent.accepted, 1);
  assert.equal(sent.errors.length, 2);
  assert.deepEqual(ex[A].posted, ["0200"]);
});

test("the spender of an output is found through its address, from any explorer that has it", async () => {
  const SP = "ef".repeat(32);
  const knows = { ...honest(), "/address/addr/txs": [{ txid: SP, vin: [{ txid: TX, vout: 0 }], status: { confirmed: false } }], [`/tx/${SP}/hex`]: "0200aa" };
  const c = chain({ [A]: honest(), [B]: knows });
  assert.deepEqual(await c.spender(TX, 0, "addr"), { txid: SP, hex: "0200aa", confirmed: false });
  assert.equal(await c.spender(TX, 1, "addr"), null);
});
