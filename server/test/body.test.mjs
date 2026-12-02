// The Worker's body limit, with real Request objects.   node --test server/test/body.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readLimited } from "../src/body.mjs";

const req = (body) => new Request("https://x/api/listings", { method: "POST", body, duplex: "half" });
const stream = (chunks, size) => new ReadableStream({ start(c) { for (let i = 0; i < chunks; i++) c.enqueue(new Uint8Array(size).fill(32)); c.close(); } });

test("a body is read whole up to the limit and refused past it, without being held past it", async () => {
  assert.equal(await readLimited(req('{"a":1}'), 64), '{"a":1}');
  assert.equal((await readLimited(req(stream(4, 16)), 64)).length, 64, "exactly the limit");
  await assert.rejects(readLimited(req(stream(5, 16)), 64), (e) => e.status === 413);
  await assert.rejects(readLimited(req(stream(1000, 1024)), 64 * 1024), (e) => e.status === 413);
  assert.equal(await readLimited(new Request("https://x/", { method: "POST" }), 64), "");
  assert.equal(await readLimited(req("é".repeat(10)), 64), "é".repeat(10), "multi-byte text survives the pieces");
});
