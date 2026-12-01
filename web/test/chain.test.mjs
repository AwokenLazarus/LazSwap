// chain.mjs against explorers that lie, disagree or are down.   node --test web/test/chain.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { Chain, NoQuorum } from "../chain.mjs";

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
  "/address/addr/txs": [], "/v1/fees/recommended": { fastestFee: 3 }, [`/tx/${TX}/outspends`]: [{ spent: false }, { spent: false }],
});
// In these tests a transaction "spends" an output when its bytes say so in plain text.
const verifySpend = (hex, txid, vout) => (hex === `spend:${txid}:${vout}` ? "ef".repeat(32) : null);
const chain = (explorers, quorum = 2) => new Chain(Object.keys(explorers), { quorum, fetchFn: net(explorers), timeoutMs: 500, verifySpend });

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
  await assert.rejects(alone.tip(), NoQuorum);
  // "Could not find out" is an error, never "there is no such transaction".
  await assert.rejects(alone.tx(TX), NoQuorum);
  await assert.rejects(alone.utxos("addr"), NoQuorum);
  await assert.rejects(alone.feeRate(), NoQuorum);
  assert.equal((await alone.spends(TX, 0, "addr")).unspent, null);
  // A quorum that says "no such transaction" is an answer.
  assert.equal(await chain({ [A]: honest(), [B]: honest() }).tx("99".repeat(32)), null);
});

test("two explorers that disagree are not a quorum", async () => {
  const other = { ...honest(), "/address/addr/utxo": [] };
  const c = chain({ [A]: honest(), [B]: other });
  await assert.rejects(c.utxos("addr"), NoQuorum);
});

test("confirmations come only from a height the quorum agrees on", async () => {
  const pending = () => ({ ...honest(), [`/tx/${TX}/status`]: { confirmed: false } });
  assert.equal((await chain({ [A]: pending(), [B]: pending() }).tx(TX)).confirmations, 0);
  // One explorer saying "confirmed" against one saying "not" is no agreement: not confirmed.
  assert.equal((await chain({ [A]: honest(), [B]: pending() }).tx(TX)).confirmations, 0);
  // One explorer agreeing on the block but lying about its height does not deepen it.
  const deep = { ...honest(), [`/tx/${TX}/status`]: { confirmed: true, block_height: 1, block_hash: HASH } };
  assert.equal((await chain({ [A]: deep, [B]: honest(), [C]: honest() }).tx(TX)).confirmations, 3);
  assert.equal((await chain({ [A]: deep, [B]: honest() }).tx(TX)).confirmations, 0, "two that differ on the height agree on nothing");
  const none = { ...honest(), [`/tx/${TX}/status`]: { confirmed: true, block_hash: HASH } };
  assert.equal((await chain({ [A]: none, [B]: none }).tx(TX)).confirmations, 0, "a missing height is not a number");
});

test("broadcast reaches every explorer and counts those that took it", async () => {
  const ex = { [A]: honest(), [B]: { ...honest(), reject: true }, [C]: "down" };
  const sent = await chain(ex).broadcast("0200");
  assert.equal(sent.accepted, 1);
  assert.equal(sent.errors.length, 2);
  assert.deepEqual(ex[A].posted, ["0200"]);
});

test("spends: what the explorers offer, and whether a quorum calls the output spent", async () => {
  const SP = "ef".repeat(32), FAKE = "aa".repeat(32);
  const proof = `spend:${TX}:0`;
  const knows = () => ({ ...honest(), [`/tx/${TX}/outspends`]: [{ spent: true, txid: SP, status: { confirmed: true } }, { spent: false }], [`/tx/${SP}/hex`]: proof });
  assert.deepEqual(await chain({ [A]: knows(), [B]: knows(), [C]: honest() }).spends(TX, 0, "addr"), { unspent: false, candidates: [{ txid: SP, hex: proof }] });
  assert.deepEqual(await chain({ [A]: knows(), [B]: knows() }).spends(TX, 1, "addr"), { unspent: true, candidates: [] });
  // One explorer alone has seen a spend: it is offered, while the quorum still says unspent.
  const early = { ...honest(), "/address/addr/txs": [{ txid: SP, vin: [{ txid: TX, vout: 0 }], status: { confirmed: false } }], [`/tx/${SP}/hex`]: proof };
  assert.deepEqual(await chain({ [A]: honest(), [B]: honest(), [C]: early }).spends(TX, 0, "addr"), { unspent: true, candidates: [{ txid: SP, hex: proof }] });
  // A liar's bytes that do not even name the output are dropped here; bytes that do are
  // offered, and it is the caller that judges them by their signatures.
  const liar = { ...honest(), [`/tx/${TX}/outspends`]: [{ spent: true, txid: FAKE, status: { confirmed: true } }, { spent: false }], [`/tx/${FAKE}/hex`]: "0200" };
  assert.deepEqual(await chain({ [A]: liar, [B]: honest(), [C]: honest() }).spends(TX, 0, "addr"), { unspent: true, candidates: [] });
  assert.equal((await chain({ [A]: liar, [B]: honest() }).spends(TX, 0, "addr")).unspent, null, "one against one: no agreement");
  // Missing, short or broken answers are not answers.
  const broken = { ...honest(), [`/tx/${TX}/outspends`]: null };
  const short = { ...honest(), [`/tx/${TX}/outspends`]: [] };
  assert.equal((await chain({ [A]: broken, [B]: short, [C]: honest() }).spends(TX, 0, "addr")).unspent, null);
  // The real spend is offered even when a liar's candidate comes first.
  const both = { ...knows(), [`/tx/${TX}/outspends`]: [{ spent: true, txid: FAKE }, { spent: false }], [`/tx/${FAKE}/hex`]: "0200" };
  assert.deepEqual((await chain({ [A]: both, [B]: knows(), [C]: knows() }).spends(TX, 0, "addr")).candidates, [{ txid: SP, hex: proof }]);
});

test("the fee rate is the median of a quorum", async () => {
  const at = (n) => ({ ...honest(), "/v1/fees/recommended": { fastestFee: n } });
  assert.equal(await chain({ [A]: at(3), [B]: at(5), [C]: at(100000) }).feeRate(), 5000, "one explorer cannot push it up");
  assert.equal(await chain({ [A]: at(3), [B]: at(5), [C]: at(0.001) }).feeRate(), 3000, "nor down");
  // An explorer without the mempool endpoint answers through the esplora one.
  const esplora = { ...honest(), "/v1/fees/recommended": undefined, "/fee-estimates": { 2: 4.2, 6: 1 } };
  delete esplora["/v1/fees/recommended"];
  assert.equal(await chain({ [A]: at(3), [B]: esplora }).feeRate(), 3000);
});

// The fee ladder: which step of the seller's payout goes out, and when.
import { ladderStep, payOut, BUMP_AFTER, BUMP_ALL_BEFORE } from "../chain.mjs";

test("the payout moves up a step for every two hours unconfirmed, and to the top near the deadline", () => {
  const far = 40 * 3600;
  assert.equal(ladderStep(3, 0, far), 0);
  assert.equal(ladderStep(3, BUMP_AFTER - 1, far), 0);
  assert.equal(ladderStep(3, BUMP_AFTER, far), 1);
  assert.equal(ladderStep(3, 2 * BUMP_AFTER - 1, far), 1);
  assert.equal(ladderStep(3, 2 * BUMP_AFTER, far), 2);
  assert.equal(ladderStep(3, 50 * BUMP_AFTER, far), 2, "never past the top");
  assert.equal(ladderStep(3, 0, BUMP_ALL_BEFORE), 0);
  assert.equal(ladderStep(3, 0, BUMP_ALL_BEFORE - 1), 2, "little time left: the highest at once");
  assert.equal(ladderStep(3, 0, -5), 2, "past the deadline it is still worth sending");
  assert.equal(ladderStep(1, 9 * BUMP_AFTER, 0), 0, "a ladder of one has one step");
  assert.equal(ladderStep(3, -100, far), 0, "a clock that went backwards");
});

test("payOut sends the step that is due, and nothing once a step has confirmed", async () => {
  const ladder = [{ txid: "t0", hex: "h0" }, { txid: "t1", hex: "h1" }, { txid: "t2", hex: "h2" }];
  const chain = (seen) => {
    const sent = [];
    return { sent, tx: async (id) => { if (seen[id] === "down") throw new Error("no quorum"); return seen[id] ?? null; }, broadcast: async (hex) => { sent.push(hex); return { accepted: 2, errors: [] }; } };
  };
  const at = (waited, left = 40 * 3600) => ({ firstSent: 1000, now: 1000 + waited, refundTime: 1000 + waited + left });

  let c = chain({});
  assert.deepEqual(await payOut(c, ladder, at(0)), { txid: "t0", confirmations: 0, step: 0, sent: { accepted: 2, errors: [] } });
  assert.deepEqual(c.sent, ["h0"]);

  c = chain({ t0: { confirmations: 0 } });
  assert.equal((await payOut(c, ladder, at(BUMP_AFTER))).txid, "t1");
  assert.deepEqual(c.sent, ["h1"], "an unconfirmed payout is replaced after the wait");

  c = chain({ t0: { confirmations: 0 } });
  assert.equal((await payOut(c, ladder, at(60, 3600))).step, 2);
  assert.deepEqual(c.sent, ["h2"]);

  // One confirmed: reported, whichever step it was, and nothing is sent against it.
  c = chain({ t1: { confirmations: 1 } });
  assert.deepEqual(await payOut(c, ladder, at(9 * BUMP_AFTER)), { txid: "t1", confirmations: 1, step: 1, sent: null });
  assert.deepEqual(c.sent, []);

  // Explorers that cannot be read do not stop the payout from being sent.
  c = chain({ t0: "down", t1: "down", t2: "down" });
  assert.equal((await payOut(c, ladder, at(0))).txid, "t0");
  assert.deepEqual(c.sent, ["h0"]);

  // An old finisher with no higher steps is a ladder of one.
  c = chain({});
  assert.equal((await payOut(c, ladder.slice(0, 1), at(20 * BUMP_AFTER, 60))).txid, "t0");
});

// Which of the coins at a deposit address the page spends.
import { pick } from "../flow.mjs";

test("the page spends its own deposit, not the dust a stranger buried it under", () => {
  const dust = Array.from({ length: 3000 }, (_, n) => ({ txid: String(n).padStart(64, "0"), vout: 0, value: 546 + (n % 400) }));
  const own = { txid: "f".repeat(64), vout: 1, value: 4_000_300 };
  // Asked for just enough: the one real coin, and nothing else.
  assert.deepEqual(pick([...dust, own], 4_000_300, 20), [own]);
  // Asked for everything worth spending (what a lock takes): the real coin and no dust.
  assert.deepEqual(pick([...dust, own], Infinity, 20), [own]);
  // Two deposits that are both needed.
  const half = [{ txid: "a".repeat(64), vout: 0, value: 2_500_000 }, { txid: "b".repeat(64), vout: 0, value: 2_000_000 }];
  assert.deepEqual(pick([...dust, ...half], 4_000_300, 20), half);
  // A sweep takes the largest, never more than the limit, never coins under 1000 sats.
  const swept = pick([...dust, own], Infinity, 20);
  assert.equal(swept.length, 1);
  const many = Array.from({ length: 50 }, (_, n) => ({ txid: String(n).padStart(64, "1"), vout: 0, value: 5000 + n }));
  const top = pick(many, Infinity, 20);
  assert.equal(top.length, 20);
  assert.equal(top[0].value, 5049);
  assert.equal(top[19].value, 5030);
  assert.deepEqual(pick([], 1, 20), []);
  assert.deepEqual(pick(dust.slice(0, 400), 1, 20).length, 0, "nothing but dust under 1000 sats");
});

test("coins are chosen largest first, in a fixed order, and no further than needed", () => {
  const c = (txid, vout, value) => ({ txid: txid.repeat(64), vout, value });
  const coins = [c("b", 1, 5000), c("a", 0, 5000), c("b", 0, 5000), c("c", 0, 9000), c("d", 0, 1000), c("e", 0, 999)];
  // Equal values go by txid, then by output number: the same list whatever order it came in.
  const order = [c("c", 0, 9000), c("a", 0, 5000), c("b", 0, 5000), c("b", 1, 5000), c("d", 0, 1000)];
  assert.deepEqual(pick(coins, Infinity, 20), order);
  assert.deepEqual(pick([...coins].reverse(), Infinity, 20), order);
  // A coin of exactly 1000 sats is spendable; 999 is dust.
  assert.equal(pick(coins, Infinity, 20).at(-1).value, 1000);
  // It stops as soon as the sum reaches what is needed, not one coin later.
  assert.deepEqual(pick(coins, 9000, 20), order.slice(0, 1));
  assert.deepEqual(pick(coins, 9001, 20), order.slice(0, 2));
  assert.deepEqual(pick(coins, 14000, 20), order.slice(0, 2));
  assert.deepEqual(pick(coins, 14001, 20), order.slice(0, 3));
  assert.deepEqual(pick(coins, 10 ** 9, 3), order.slice(0, 3));
});
