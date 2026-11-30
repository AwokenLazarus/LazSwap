// Replays taker/target/api_transcript.json against the WebAssembly build: every reply must be
// the one the native build gave.   node web/test/replay.mjs web/lazswap.wasm taker/target/api_transcript.json
import { readFileSync } from "node:fs";
import { loadSwap } from "../lazswap.mjs";

const [wasmPath, transcriptPath] = process.argv.slice(2);
const call = await loadSwap(readFileSync(wasmPath));
const transcript = JSON.parse(readFileSync(transcriptPath, "utf8"));
let n = 0;
for (const { request, reply } of transcript) {
  const got = call(request);
  if (JSON.stringify(got) !== JSON.stringify(reply.ok)) {
    console.error(`differs at ${request.op}:\n native ${JSON.stringify(reply.ok)}\n wasm   ${JSON.stringify(got)}`);
    process.exit(1);
  }
  n += 1;
}
let refused = false;
try { call({ op: "address", address: "1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2" }); } catch (e) { refused = /segwit/.test(e.message); }
if (!refused) { console.error("an error reply did not throw"); process.exit(1); }
for (let i = 0; i < 2000; i++) call({ op: "key", key: "07".repeat(32) }); // memory is given back
console.log(`${n} replies identical to the native build`);
