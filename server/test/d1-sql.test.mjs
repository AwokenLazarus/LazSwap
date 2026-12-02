// The D1 store's SQL, run on real SQLite (what D1 is), through a D1-shaped adapter: the capped
// writes must admit no more than their cap however the requests interleave.
//   node --test server/test/d1-sql.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { D1Store, SCHEMA } from "../src/store.mjs";

// prepare(sql).bind(...args).run() / .first() / .all(), each statement on its own, async: as D1.
function d1() {
  const db = new DatabaseSync(":memory:");
  db.exec(SCHEMA);
  return {
    prepare: (sql) => ({
      bind: (...args) => ({
        run: async () => { await null; const r = db.prepare(sql).run(...args); return { meta: { changes: Number(r.changes) } }; },
        first: async () => { await null; return db.prepare(sql).get(...args) ?? null; },
        all: async () => { await null; return { results: db.prepare(sql).all(...args) }; },
      }),
    }),
  };
}

test("a capped claim admits exactly the cap, with every request in flight at once", async () => {
  const store = new D1Store(d1());
  const cap = { kind: "listing", statuses: ["unfunded"], max: 200 };
  const made = await Promise.all(Array.from({ length: 250 }, (_, i) => store.claim("listing", `l${i}`, "unfunded", { updated: i }, cap)));
  assert.equal(made.filter(Boolean).length, 200);
  assert.equal((await store.list("listing", ["unfunded"], 1000)).length, 200);
  assert.equal(await store.claim("listing", "l0", "unfunded", { updated: 1 }), false, "an id already there is never written over");
});

test("a capped status change admits exactly the cap, and the losers stay as they were", async () => {
  const store = new D1Store(d1());
  for (let i = 0; i < 30; i++) await store.put("listing", `o${i}`, "open", { updated: i });
  await store.put("listing", "busy", "abandoned", { updated: 0 });
  const cap = { kind: "listing", statuses: ["taken", "locked", "abandoned"], max: 25 };
  const took = await Promise.all(Array.from({ length: 30 }, (_, i) => store.put("listing", `o${i}`, "taken", { updated: 99 }, ["open", "reserved"], cap)));
  assert.equal(took.filter(Boolean).length, 24, "one place was already held by the abandoned swap");
  assert.equal((await store.list("listing", ["open"], 100)).length, 6, "the losers are still open");
  // A plain write and an uncapped conditional one behave as before.
  assert.equal(await store.put("listing", "o0", "locked", { updated: 100 }, ["taken"]), true);
  assert.equal(await store.put("listing", "o0", "done", { updated: 101 }, ["open"]), false);
  await assert.rejects(store.put("listing", "x", "taken", { updated: 1 }, null, cap), /needs `from`/);
});
