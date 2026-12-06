// chain.mjs against explorers that lie, disagree or are down.   node --test web/test/chain.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { Chain, NoQuorum, HISTORY_PER_EXPLORER } from "../chain.mjs";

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

// ---- what explorers send is never trusted to be well formed

import { lockSpends } from "../chain.mjs";

test("the tip is the highest block two explorers have reached, whatever order they answer in", async () => {
  const at = (h, hash) => ({ ...honest(), "/blocks/tip/height": String(h), [`/block-height/${h}`]: hash });
  const H102 = "00".repeat(31) + "02", H105 = "00".repeat(31) + "05";
  const block = (hash, t) => ({ [`/block/${hash}`]: { id: hash, timestamp: t, mediantime: t - 100 } });
  // 105, 102, 100: two have reached 102. Every explorer knows the block at that height.
  const mk = (h, hash) => ({ ...at(h, hash), "/block-height/102": H102, ...block(H102, 1200), ...block(H105, 1500), ...block(HASH, 1000) });
  for (const order of [[105, 102, 100], [100, 105, 102], [102, 100, 105]]) {
    const hashes = { 105: H105, 102: H102, 100: HASH };
    const c = chain({ [A]: mk(order[0], hashes[order[0]]), [B]: mk(order[1], hashes[order[1]]), [C]: mk(order[2], hashes[order[2]]) });
    assert.deepEqual(await c.tip(), { height: 102, hash: H102, time: 1200, mediantime: 1100 }, String(order));
  }
  // Heights that are not numbers are not answers.
  const junk = { ...honest(), "/blocks/tip/height": "soon" };
  assert.equal((await chain({ [A]: junk, [B]: honest(), [C]: honest() }).tip()).height, 100);
  await assert.rejects(chain({ [A]: junk, [B]: junk, [C]: honest() }).tip(), NoQuorum);
  await assert.rejects(chain({ [A]: { ...honest(), "/blocks/tip/height": "1.5" }, [B]: { ...honest(), "/blocks/tip/height": "" }, [C]: honest() }).tip(), NoQuorum);
  // A block without times, or with times that are not whole numbers, is not a tip.
  for (const bad of [null, {}, { id: HASH, timestamp: 1000 }, { id: HASH, mediantime: 900 }, { id: HASH, timestamp: "1000", mediantime: 900 }, { id: HASH, timestamp: 1000, mediantime: 9.5 }]) {
    const b = { ...honest(), [`/block/${HASH}`]: bad };
    await assert.rejects(chain({ [A]: b, [B]: b, [C]: b }).tip(), NoQuorum, JSON.stringify(bad));
  }
  // Explorers that agree on the hash but not on its times do not make a tip.
  const t2 = { ...honest(), [`/block/${HASH}`]: { id: HASH, timestamp: 1001, mediantime: 900 } }, t3 = { ...honest(), [`/block/${HASH}`]: { id: HASH, timestamp: 1000, mediantime: 901 } };
  await assert.rejects(chain({ [A]: honest(), [B]: t2, [C]: t3 }).tip(), NoQuorum);
});

test("a transaction's status must be whole and agreed to count as confirmed", async () => {
  const withStatus = (s) => ({ ...honest(), [`/tx/${TX}/status`]: s });
  const conf = async (s) => (await chain({ [A]: withStatus(s), [B]: withStatus(s), [C]: withStatus(s) }).tx(TX)).confirmations;
  assert.equal(await conf({ confirmed: true, block_height: 100, block_hash: HASH }), 1);
  assert.equal(await conf({ confirmed: true, block_height: 0, block_hash: HASH }), 101, "the genesis block is a block");
  assert.equal(await conf({ confirmed: true, block_height: 101, block_hash: HASH }), 0, "a block past the tip gives no confirmations, never a negative number");
  for (const s of [{ confirmed: "true", block_height: 98 }, { confirmed: true }, { confirmed: true, block_height: -1 }, { confirmed: true, block_height: "98" }, { confirmed: true, block_height: 98.5 }, { confirmed: false, block_height: 98 }, null, "ok"]) {
    assert.equal(await conf(s), 0, JSON.stringify(s));
  }
  // Explorers that cannot agree on the status: the transaction exists, unconfirmed.
  const c = chain({ [A]: withStatus({ confirmed: true, block_height: 98, block_hash: HASH }), [B]: withStatus({ confirmed: true, block_height: 97, block_hash: HASH }), [C]: withStatus({ confirmed: true, block_height: 98, block_hash: "11".repeat(32) }) });
  assert.deepEqual(await c.tx(TX), { txid: TX, hex: "0200", confirmations: 0, blockHash: null });
  // Bytes come back trimmed.
  const sp = { ...honest(), [`/tx/${TX}/hex`]: "0200\n" };
  assert.equal((await chain({ [A]: sp, [B]: sp, [C]: honest() }).tx(TX)).hex, "0200");
});

test("coin lists that are missing, malformed or disagree", async () => {
  const withList = (l) => ({ ...honest(), "/address/addr/utxo": l });
  const list = (l) => chain({ [A]: withList(l), [B]: withList(l), [C]: withList(l) }).utxos("addr");
  assert.deepEqual(await list([]), []);
  assert.deepEqual(await list([{ txid: TX, vout: 1, value: 7 }]), [{ txid: TX, vout: 1, value: 7, confirmed: false }], "no status is unconfirmed");
  assert.deepEqual(await list([{ txid: TX, vout: 1, value: 7, status: { confirmed: "yes" } }]), [{ txid: TX, vout: 1, value: 7, confirmed: false }]);
  // The same coins in another order are the same answer; another value or state is not.
  const two = [{ txid: TX, vout: 0, value: 5000, status: { confirmed: true } }, { txid: TX, vout: 1, value: 6000, status: { confirmed: true } }];
  assert.equal((await chain({ [A]: withList(two), [B]: withList([...two].reverse()), [C]: "down" }).utxos("addr")).length, 2);
  await assert.rejects(chain({ [A]: withList(two), [B]: withList([two[0], { ...two[1], value: 6001 }]), [C]: "down" }).utxos("addr"), NoQuorum);
  await assert.rejects(chain({ [A]: withList(two), [B]: withList([two[0], { ...two[1], status: { confirmed: false } }]), [C]: "down" }).utxos("addr"), NoQuorum);
  await assert.rejects(chain({ [A]: withList(two), [B]: withList([two[0]]), [C]: "down" }).utxos("addr"), NoQuorum);
});

test("what explorers offer as a spend is filtered before it is judged", async () => {
  const OUT = `/tx/${TX}/outspends`, S1 = "c1".repeat(32), S2 = "c2".repeat(32);
  const real = `spend:${TX}:1`;
  const base = (extra) => ({ ...honest(), ...extra });
  // Entries of the wrong shape say nothing either way.
  let c = chain({ [A]: base({ [OUT]: [{ spent: false }, { spent: "true", txid: S1 }] }), [B]: base({ [OUT]: [{ spent: false }, null] }), [C]: base({ [OUT]: "nope" }) });
  assert.deepEqual(await c.spends(TX, 1), { unspent: null, candidates: [] });
  // Two say unspent: unspent. Two say spent: spent. One each: unknown.
  const yes = { [OUT]: [{ spent: false }, { spent: true, txid: S1 }], [`/tx/${S1}/hex`]: real }, no = { [OUT]: [{ spent: false }, { spent: false }] };
  assert.equal((await chain({ [A]: base(no), [B]: base(no), [C]: base(yes) }).spends(TX, 1)).unspent, true);
  assert.equal((await chain({ [A]: base(yes), [B]: base(yes), [C]: base(no) }).spends(TX, 1)).unspent, false);
  assert.equal((await chain({ [A]: base(yes), [B]: base(no), [C]: "down" }).spends(TX, 1)).unspent, null);
  // One explorer's candidate is enough to be looked at: it proves itself by its bytes.
  assert.deepEqual((await chain({ [A]: base(no), [B]: base(no), [C]: base(yes) }).spends(TX, 1)).candidates, [{ txid: "ef".repeat(32), hex: real }]);
  // Ids that are not ids are not fetched; bytes that do not spend the output are dropped; so are absurdly long ones.
  const odd = (id, hex) => base({ [OUT]: [{ spent: false }, { spent: true, txid: id }], ...(hex !== undefined ? { [`/tx/${id}/hex`]: hex } : {}) });
  for (const [id, hex] of [[42, real], ["zz".repeat(32), real], [S1.slice(2), real], [S1, "0200"], [S1, `spend:${TX}:0`]]) {
    c = chain({ [A]: odd(id, hex), [B]: odd(id, hex), [C]: odd(id, hex) });
    assert.deepEqual((await c.spends(TX, 1)).candidates, [], JSON.stringify([id, String(hex).length]));
  }
  // Absurdly long bytes are not even handed to the check (19,999 characters are; 20,000 are not).
  const lenient = (hex, txid, vout) => (hex.startsWith(`spend:${txid}:${vout}`) ? "ef".repeat(32) : null);
  for (const [pad, n] of [[19_999, 1], [20_000, 0], [50_000, 0]]) {
    const hex = real.padEnd(pad, "f");
    const ex = { [A]: odd(S1, hex), [B]: odd(S1, hex), [C]: odd(S1, hex) };
    assert.equal((await new Chain([A, B, C], { fetchFn: net(ex), verifySpend: lenient }).spends(TX, 1)).candidates.length, n, String(pad));
  }
  // The address history is a second place to find the spender, and only entries that name the output count.
  const hist = (txs) => base({ ...no, "/address/lock/txs": txs, [`/tx/${S2}/hex`]: real });
  const found = async (txs) => (await chain({ [A]: hist(txs), [B]: base(no), [C]: base(no) }).spends(TX, 1, "lock")).candidates.length;
  assert.equal(await found([{ txid: S2, vin: [{ txid: TX, vout: 1 }] }]), 1);
  assert.equal(await found([{ txid: S2, vin: [{ txid: "99".repeat(32), vout: 0 }, { txid: TX, vout: 1 }] }]), 1);
  for (const txs of [[{ txid: S2, vin: [{ txid: TX, vout: 0 }] }], [{ txid: S2, vin: [{ txid: "99".repeat(32), vout: 1 }] }], [{ txid: S2 }], [{ txid: S2, vin: "x" }], [{ txid: S2, vin: [null] }], [null], "none", [{ txid: "nope", vin: [{ txid: TX, vout: 1 }] }]]) {
    assert.equal(await found(txs), 0, JSON.stringify(txs));
  }
  assert.equal((await chain({ [A]: hist([{ txid: S2, vin: [{ txid: TX, vout: 1 }] }]), [B]: base(no), [C]: base(no) }).spends(TX, 1)).candidates.length, 0, "without an address the history is not read");
  // One explorer's flood of candidate ids is cut off at HISTORY_PER_EXPLORER, its own share.
  const many = Array.from({ length: 30 }, (_, n) => ({ txid: n.toString(16).padStart(64, "0"), vin: [{ txid: TX, vout: 1 }] }));
  const asked = [];
  const flood = { ...base(no), "/address/lock/txs": many };
  const counting = async (url, init) => { const u = new URL(url); if (/\/hex$/.test(u.pathname) && !u.pathname.includes(TX)) asked.push(u.pathname); return net({ [A]: flood, [B]: base(no), [C]: base(no) })(url, init); };
  await new Chain([A, B, C], { fetchFn: counting, verifySpend }).spends(TX, 1, "lock");
  assert.equal(new Set(asked).size, HISTORY_PER_EXPLORER);
  // ...and cannot crowd out what the others show (audit 2026-12-02, C2): ids that sort first, in
  // a liar's history, while the honest two name the real spend, by outspends or only in history.
  const low = Array.from({ length: 12 }, (_, n) => ({ txid: n.toString(16).padStart(64, "0"), vin: [{ txid: TX, vout: 1 }] }));
  const REAL = "ff".repeat(32);
  const liar = { ...base(no), [OUT]: [{ spent: false }, { spent: true, txid: low[0].txid }], "/address/lock/txs": low };
  const viaOutspends = { ...base(no), [OUT]: [{ spent: false }, { spent: true, txid: REAL }], [`/tx/${REAL}/hex`]: real };
  const viaHistory = { ...base(no), "/address/lock/txs": [{ txid: REAL, vin: [{ txid: TX, vout: 1 }] }], [`/tx/${REAL}/hex`]: real };
  for (const honestOnes of [[viaOutspends, viaOutspends], [viaHistory, viaHistory], [viaHistory, base(no)]]) {
    const got = await chain({ [A]: liar, [B]: honestOnes[0], [C]: honestOnes[1] }).spends(TX, 1, "lock");
    assert.deepEqual(got.candidates.map((x) => x.hex), [real], "the real spend is judged, whatever the liar offers");
  }
  // spends() cannot work without a way to check bytes.
  await assert.rejects(new Chain([A, B, C], { fetchFn: net({ [A]: honest(), [B]: honest(), [C]: honest() }) }).spends(TX, 0), /verifySpend/);
});

test("a lock's spend is the best-confirmed transaction of each kind that proves itself", async () => {
  const lock = { chain: "btc", txid: TX, vout: 0, address: "lock", hex: "lockhex", script: "s", kt: "kt", ks: "ks", owner: "ks" };
  const tx = (id, confirmations) => ({ txid: id, hex: `hex-${id}`, confirmations });
  const fake = (candidates, confs) => ({ spends: async () => ({ unspent: false, candidates }), tx: async (id) => { if (confs[id] === "down") throw new Error("no quorum"); return { confirmations: confs[id] }; } });
  // The swap code's verdict per candidate: by its bytes.
  const judge = (req) => { if (req.seen.includes("junk")) throw new Error("Refused"); return { kind: req.seen.includes("refund") ? "refund" : "claim" }; };
  const cands = [{ txid: "claim-a", hex: "claim-a" }, { txid: "junk", hex: "junk" }, { txid: "claim-b", hex: "claim-b" }, { txid: "refund-a", hex: "refund-a" }, { txid: "claim-c", hex: "claim-c" }];
  let out = await lockSpends(fake(cands, { "claim-a": 1, "claim-b": 3, "claim-c": 3, "refund-a": 0 }), judge, lock);
  assert.deepEqual(out, { unspent: false, claim: { txid: "claim-b", hex: "claim-b", confirmations: 3 }, refund: { txid: "refund-a", hex: "refund-a", confirmations: 0 } });
  // A candidate whose depth cannot be read counts as unconfirmed, and is still reported.
  out = await lockSpends(fake(cands.slice(0, 1), { "claim-a": "down" }), judge, lock);
  assert.deepEqual(out.claim, { txid: "claim-a", hex: "claim-a", confirmations: 0 });
  assert.equal(out.refund, null);
  out = await lockSpends(fake([{ txid: "junk", hex: "junk" }], {}), judge, lock);
  assert.deepEqual(out, { unspent: false, claim: null, refund: null });
  assert.ok(tx);
});

test("payOut reports the deepest confirmed step when more than one is in a block", async () => {
  const ladder = [{ txid: "t0", hex: "h0" }, { txid: "t1", hex: "h1" }, { txid: "t2", hex: "h2" }];
  const c = (seen) => ({ sent: [], tx: async (id) => seen[id] ?? null, async broadcast(hex) { this.sent.push(hex); return { accepted: 1, errors: [] }; } });
  const when = { firstSent: 0, now: 0, refundTime: 10 ** 6 };
  // (After a reorg two steps can each have been seen confirmed by different readings.)
  assert.equal((await payOut(c({ t0: { confirmations: 1 }, t1: { confirmations: 4 }, t2: { confirmations: 2 } }), ladder, when)).txid, "t1");
  assert.equal((await payOut(c({ t0: { confirmations: 2 }, t1: { confirmations: 2 } }), ladder, when)).txid, "t0", "equal depth: the first");
  assert.equal((await payOut(c({ t2: { confirmations: 1 } }), ladder, when)).step, 2);
  const fresh = c({ t0: { confirmations: 0 }, t1: {} });
  assert.equal((await payOut(fresh, ladder, when)).confirmations, 0);
  assert.deepEqual(fresh.sent, ["h0"]);
});

test("broadcast counts who took it and says why the others did not; the fee rate is a median of real numbers", async () => {
  const ok = honest(), no = { ...honest(), reject: true };
  let r = await chain({ [A]: ok, [B]: no, [C]: "down" }).broadcast("00");
  assert.equal(r.accepted, 1);
  assert.deepEqual(r.errors.sort(), ["bad-txns", "connection refused"]);
  // "Already known" is a yes; a long refusal is cut short.
  const already = async (url, init) => (init?.method === "POST" ? new Response("Transaction already in block chain", { status: 400 }) : net({ [A]: ok })(url, init));
  assert.equal((await new Chain([A], { quorum: 1, fetchFn: already }).broadcast("00")).accepted, 1);
  const long = async () => new Response("x".repeat(900), { status: 400 });
  assert.equal((await new Chain([A], { quorum: 1, fetchFn: long }).broadcast("00")).errors[0].length, 200);
  const odd = async () => { throw "plain string"; };
  assert.deepEqual((await new Chain([A], { quorum: 1, fetchFn: odd }).broadcast("00")).errors, ["plain string"]);

  const fee = (v1, est) => ({ ...honest(), "/v1/fees/recommended": v1, ...(est !== undefined ? { "/fee-estimates": est } : {}) });
  assert.equal(await chain({ [A]: fee({ fastestFee: 2 }), [B]: fee({ fastestFee: 9 }), [C]: fee({ fastestFee: 4 }) }).feeRate(), 4000, "the median of three");
  assert.equal(await chain({ [A]: fee({ fastestFee: 2 }), [B]: fee({ fastestFee: 9 }), [C]: "down" }).feeRate(), 2000, "of two, the lower");
  assert.equal(await chain({ [A]: fee({ fastestFee: 2.4 }), [B]: fee({ fastestFee: 2.4 }), [C]: "down" }).feeRate(), 2400);
  // No recommended fee, or a zero one: the block-target estimates, the two-block one first.
  assert.equal(await chain({ [A]: fee({ fastestFee: 0 }, { 1: 8, 2: 5 }), [B]: fee(null, { 1: 8, 2: 5 }), [C]: "down" }).feeRate(), 5000);
  assert.equal(await chain({ [A]: fee({}, { 1: 8 }), [B]: fee("?", { 1: 8 }), [C]: "down" }).feeRate(), 8000);
  // Nothing usable from two of three: no answer.
  for (const est of [{}, { 2: 0 }, { 2: -1 }, { 2: "fast" }, null]) await assert.rejects(chain({ [A]: fee(null, est), [B]: fee(null, est), [C]: fee({ fastestFee: 3 }) }).feeRate(), NoQuorum, JSON.stringify(est));
  await assert.rejects(chain({ [A]: fee(null), [B]: fee({ fastestFee: -2 }), [C]: fee({ fastestFee: 3 }) }).feeRate(), NoQuorum);
});

test("a server error from an explorer is no answer; a 404 is the answer 'nothing'", async () => {
  const broken = async (url, init) => (new URL(url).origin === A ? new Response("oops", { status: 500 }) : net({ [B]: honest(), [C]: honest() })(url, init));
  const c = new Chain([A, B, C], { fetchFn: broken, verifySpend });
  assert.equal((await c.tip()).height, 100);
  const two = async (url) => (new URL(url).origin === C ? new Response("not found", { status: 404 }) : new Response("oops", { status: 502 }));
  await assert.rejects(new Chain([A, B, C], { fetchFn: two }).tx(TX), NoQuorum, "one 'nothing' and two failures is not 'nothing'");
  const gone = async () => new Response("not found", { status: 404 });
  assert.equal(await new Chain([A, B, C], { fetchFn: gone }).tx(TX), null);
  // Every request carries a time limit.
  let signals = 0;
  const watch = async (url, init) => { if (init?.signal instanceof AbortSignal) signals++; return net({ [A]: honest(), [B]: honest(), [C]: honest() })(url, init); };
  const w = new Chain([A, B, C], { fetchFn: watch });
  await w.tx(TX); await w.broadcast("00");
  assert.ok(signals >= 9);
});

test("a payout step that no explorer will take gives way to the next one up, at once", async () => {
  const ladder = [{ txid: "t0", hex: "h0" }, { txid: "t1", hex: "h1" }, { txid: "t2", hex: "h2" }];
  // A mempool that takes nothing under its floor: the first `refused` steps are turned away.
  const full = (refused) => ({ tried: [], tx: async () => null, async broadcast(hex) { this.tried.push(hex); return Number(hex[1]) < refused ? { accepted: 0, errors: ["mempool min fee not met"] } : { accepted: 2, errors: [] }; } });
  const when = { firstSent: 0, now: 0, refundTime: 10 ** 6 };
  let c = full(2);
  assert.deepEqual(await payOut(c, ladder, when), { txid: "t2", confirmations: 0, step: 2, sent: { accepted: 2, errors: [] } });
  assert.deepEqual(c.tried, ["h0", "h1", "h2"]);
  c = full(1);
  assert.equal((await payOut(c, ladder, when)).step, 1);
  assert.deepEqual(c.tried, ["h0", "h1"]);
  // Taken at once: nothing higher is tried.
  c = full(0);
  assert.equal((await payOut(c, ladder, when)).step, 0);
  assert.deepEqual(c.tried, ["h0"]);
  // Nobody takes anything (the explorers are down): the top is reached and reported as unsent.
  c = full(9);
  const out = await payOut(c, ladder, when);
  assert.equal(out.step, 2);
  assert.equal(out.sent.accepted, 0);
  assert.deepEqual(c.tried, ["h0", "h1", "h2"]);
  // One explorer taking it is enough to stay on the step.
  const one = { tried: [], tx: async () => null, async broadcast(hex) { this.tried.push(hex); return { accepted: 1, errors: ["down", "down"] }; } };
  assert.equal((await payOut(one, ladder, when)).step, 0);
});

test("an address no explorer has heard of has no coins, and votes without a yes or no are not votes", async () => {
  // Explorers answer "not found" for an unknown address.
  const unknown = () => { const h = honest(); delete h["/address/addr/utxo"]; return h; };
  assert.deepEqual(await chain({ [A]: unknown(), [B]: unknown(), [C]: unknown() }).utxos("addr"), []);
  assert.deepEqual(await chain({ [A]: unknown(), [B]: unknown(), [C]: honest() }).utxos("addr"), []);
  // "Unspent" needs two explorers that say so in so many words.
  const OUT = `/tx/${TX}/outspends`;
  const vague = { ...honest(), [OUT]: [{}, { txid: "c1".repeat(32) }] }, clear = { ...honest(), [OUT]: [{ spent: false }, { spent: false }] };
  assert.equal((await chain({ [A]: vague, [B]: vague, [C]: clear }).spends(TX, 1)).unspent, null);
  assert.equal((await chain({ [A]: vague, [B]: clear, [C]: clear }).spends(TX, 1)).unspent, true);
  // Without an address the address history is not asked for at all.
  const asked = [];
  const spy = async (url, init) => { asked.push(new URL(url).pathname); return net({ [A]: clear, [B]: clear, [C]: clear })(url, init); };
  await new Chain([A, B, C], { fetchFn: spy, verifySpend }).spends(TX, 1);
  assert.equal(asked.filter((p) => p.includes("/address/")).length, 0);
  await new Chain([A, B, C], { fetchFn: spy, verifySpend }).spends(TX, 1, "lock");
  assert.equal(asked.filter((p) => p === "/api/address/lock/txs").length, 3);
});

test("coins of equal value come out in one order from every order they can come in", () => {
  const coins = ["a", "b", "c", "d"].map((t, i) => ({ txid: t.repeat(64), vout: 3 - i, value: 7000 }));
  const want = ["a", "b", "c", "d"];
  const orders = (list) => (list.length < 2 ? [list] : list.flatMap((x, i) => orders([...list.slice(0, i), ...list.slice(i + 1)]).map((r) => [x, ...r])));
  for (const order of orders(coins)) assert.deepEqual(pick(order, Infinity, 9).map((u) => u.txid[0]), want);
});

import { EXPLORERS } from "../chain.mjs";

test("the built-in explorers are the three per chain that were agreed, and the default transport is the platform's fetch", async () => {
  assert.deepEqual(EXPLORERS, {
    xbt: ["https://mempool.lazarus-xbt.xyz", "https://mempool.guide", "https://mempool.kilombino.com"],
    btc: ["https://mempool.space", "https://blockstream.info", "https://mempool.emzy.de"],
  });
  // With no transport given, requests go through the global fetch (called plainly, as a browser requires).
  const real = globalThis.fetch;
  const seen = [];
  globalThis.fetch = function (url, init) { assert.equal(this, undefined, "not called as a method"); seen.push(String(url)); return net({ [A]: honest(), [B]: honest() })(url, init); };
  try {
    const c = new Chain([A, B]);
    assert.equal(c.quorum, 2);
    assert.equal((await c.tip()).height, 100);
    assert.ok(seen.length >= 2 && seen.every((u) => u.startsWith("https://")));
    assert.equal(new Chain([A]).quorum, 1, "one explorer can only agree with itself");
  } finally { globalThis.fetch = real; }
  // A transport that fails with nothing at all still gives a readable reason.
  const bare = async () => { throw undefined; };
  assert.deepEqual((await new Chain([A], { quorum: 1, fetchFn: bare }).broadcast("00")).errors, ["undefined"]);
});

test("only ids of exactly 64 hex digits are ever asked about", async () => {
  const OUT = `/tx/${TX}/outspends`;
  const ids = ["ab".repeat(33), "zz" + "ab".repeat(32), "ab".repeat(32) + "zz", "ab".repeat(31)];
  const asked = [];
  const answers = (id) => ({ ...honest(), [OUT]: [{ spent: false }, { spent: true, txid: id }], "/address/lock/txs": [{ txid: id, vin: [{ txid: TX, vout: 1 }] }] });
  for (const id of ids) {
    const spy = async (url, init) => { asked.push(new URL(url).pathname); return net({ [A]: answers(id), [B]: answers(id), [C]: answers(id) })(url, init); };
    await new Chain([A, B, C], { fetchFn: spy, verifySpend }).spends(TX, 1, "lock");
  }
  assert.deepEqual(asked.filter((p) => /\/hex$/.test(p)), [], "none of the malformed ids was fetched");
});

import { CLAIM_BUMP_AFTER, CLAIM_BUMP_ALL_BEFORE } from "../chain.mjs";

test("the claim's ladder runs on its own, shorter clock", async () => {
  assert.equal(CLAIM_BUMP_AFTER, 1800);
  assert.equal(CLAIM_BUMP_ALL_BEFORE, 7200);
  const far = 3 * 3600;
  const step = (waited, left) => ladderStep(3, waited, left, CLAIM_BUMP_AFTER, CLAIM_BUMP_ALL_BEFORE);
  assert.deepEqual([step(0, far), step(1799, far), step(1800, far), step(3599, far), step(3600, far), step(99999, far)], [0, 0, 1, 1, 2, 2]);
  assert.equal(step(0, 7200), 0);
  assert.equal(step(0, 7199), 2);
  // Left at the payout's clock, the same waits would not have moved it.
  assert.equal(ladderStep(3, 1800, 40 * 3600), 0);
  const ladder = [{ txid: "t0", hex: "h0" }, { txid: "t1", hex: "h1" }, { txid: "t2", hex: "h2" }];
  const c = { sent: [], tx: async () => null, async broadcast(hex) { this.sent.push(hex); return { accepted: 2, errors: [] }; } };
  const out = await payOut(c, ladder, { firstSent: 0, now: 1800, refundTime: 1800 + far, after: CLAIM_BUMP_AFTER, allBefore: CLAIM_BUMP_ALL_BEFORE });
  assert.equal(out.step, 1);
  assert.deepEqual(c.sent, ["h1"]);
});

test("coins are agreed on by their confirmed set; every unconfirmed coin any explorer reports is returned", async () => {
  // Deep review and review 55, 2026-12-05.
  const ok = { txid: TX, vout: 0, value: 5000, status: { confirmed: true } };
  const p1 = { txid: "a1".repeat(32), vout: 1, value: 700, status: { confirmed: false } };
  const p2 = { txid: "b2".repeat(32), vout: 0, value: 900, status: { confirmed: false } };
  const withUtxo = (l) => ({ ...honest(), "/address/addr/utxo": l });
  // Each explorer was sent a different unconfirmed payment: still readable, and none is hidden,
  // whichever explorer's answer carries the agreed confirmed set.
  const got = await chain({ [A]: withUtxo([ok]), [B]: withUtxo([ok, p1]), [C]: withUtxo([ok, p2]) }).utxos("addr");
  assert.deepEqual(got.filter((u) => u.confirmed), [{ txid: TX, vout: 0, value: 5000, confirmed: true }]);
  assert.deepEqual(got.filter((u) => !u.confirmed).map((u) => u.txid).sort(), [p1.txid, p2.txid].sort());
  // A lone explorer cannot add a confirmed coin, nor change one.
  const liar = withUtxo([ok, { txid: "cc".repeat(32), vout: 0, value: 9_000_000, status: { confirmed: true } }]);
  assert.deepEqual((await chain({ [A]: withUtxo([ok]), [B]: withUtxo([ok]), [C]: liar }).utxos("addr")).filter((u) => u.confirmed).length, 1);
  await assert.rejects(chain({ [A]: withUtxo([ok]), [B]: liar, [C]: withUtxo([]) }).utxos("addr"), NoQuorum);
});

// A raw transaction with one input spending `txid:vout` (and one empty output).
const rawSpending = (txid, vout) => "02000000" + "01" + txid.match(/../g).reverse().join("") + vout.toString(16).padStart(2, "0") + "000000" + "00" + "ffffffff" + "01" + "0000000000000000" + "00" + "00000000";

test("a payment can be copied to the other chain only while every coin it spends is still unspent there", async () => {
  // A buyer's report, 2026-12-06: refused although the coin had been moved on XBT weeks before.
  const { replayable, inputsOf } = await import("../chain.mjs");
  const COIN = "c1".repeat(32), PAY = "d2".repeat(32), MOVE = "e3".repeat(32);
  const payHex = rawSpending(COIN, 0);
  assert.deepEqual(inputsOf(payHex), [[COIN, 0]]);
  // The other chain: the coin's transaction is there (shared history), deep in the chain.
  const base = () => ({ ...honest(), [`/tx/${COIN}/hex`]: "0200", [`/tx/${COIN}/status`]: { confirmed: true, block_height: 10, block_hash: HASH } });
  const all = (ex) => chain({ [A]: ex(), [B]: ex(), [C]: ex() });
  // Unspent there: it can be copied.
  const unspent = () => ({ ...base(), [`/tx/${COIN}/outspends`]: [{ spent: false }] });
  assert.equal(await replayable(all(unspent), PAY, payHex), true);
  // Moved there in a buried block, by a transaction whose bytes spend it: never copyable.
  const moved = (height) => () => ({ ...base(), [`/tx/${COIN}/outspends`]: [{ spent: true, txid: MOVE }], [`/tx/${MOVE}/hex`]: rawSpending(COIN, 0), [`/tx/${MOVE}/status`]: { confirmed: true, block_height: height, block_hash: HASH } });
  assert.equal(await replayable(all(moved(50)), PAY, payHex), false);
  // Moved only just now (shallow), or only in a mempool: it may yet come back, so still copyable.
  assert.equal(await replayable(all(moved(99)), PAY, payHex), true);
  const pending = () => ({ ...base(), [`/tx/${COIN}/outspends`]: [{ spent: true, txid: MOVE }], [`/tx/${MOVE}/hex`]: rawSpending(COIN, 0) });
  assert.equal(await replayable(all(pending), PAY, payHex), true);
  // An explorer that names a spender whose bytes do not spend the coin proves nothing.
  const liar = () => ({ ...base(), [`/tx/${COIN}/outspends`]: [{ spent: true, txid: MOVE }], [`/tx/${MOVE}/hex`]: rawSpending("f4".repeat(32), 0), [`/tx/${MOVE}/status`]: { confirmed: true, block_height: 50, block_hash: HASH } });
  assert.equal(await replayable(all(liar), PAY, payHex), true);
  // A coin the other chain never had: nothing to copy with.
  assert.equal(await replayable(all(honest), PAY, payHex), false);
  // Already there itself: a copy exists.
  const copied = () => ({ ...unspent(), [`/tx/${PAY}/hex`]: payHex, [`/tx/${PAY}/status`]: { confirmed: true, block_height: 90, block_hash: HASH } });
  assert.equal(await replayable(all(copied), PAY, payHex), true);
  // The other chain unreadable is not an answer.
  await assert.rejects(replayable(chain({ [A]: "down", [B]: "down", [C]: unspent() }), PAY, payHex));
});
