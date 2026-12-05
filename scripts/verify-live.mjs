#!/usr/bin/env node
// Checks that a site serves exactly the files of a release: each one listed in SHA256SUMS is
// fetched and hashed. Anyone can run it; it needs nothing but Node.
//   node scripts/verify-live.mjs dist/SHA256SUMS [https://swap.lazarus-xbt.xyz]
import { readFileSync, existsSync } from "node:fs";
import { createHash } from "node:crypto";
import { dirname, join } from "node:path";

const [sums, base = "https://swap.lazarus-xbt.xyz"] = process.argv.slice(2);
if (!sums) { console.error("usage: verify-live.mjs SHA256SUMS [site]"); process.exit(2); }
let bad = 0, n = 0;
for (const line of readFileSync(sums, "utf8").split("\n")) {
  const m = line.match(/^([0-9a-f]{64})  site\/(.+)$/);
  // _headers is applied by the host, not served; the headers are checked below instead.
  if (!m || m[2] === "_headers") continue;
  const path = m[2] === "index.html" ? "/" : `/${m[2]}`;
  const res = await fetch(base + path, { cache: "no-store" });
  const got = createHash("sha256").update(Buffer.from(await res.arrayBuffer())).digest("hex");
  n += 1;
  if (!res.ok || got !== m[1]) { bad += 1; console.log(`DIFFERS ${path} (${res.status}): ${got}`); }
}
const live = (await fetch(base + "/", { cache: "no-store" })).headers;
const csp = live.get("content-security-policy") || "";
console.log(`${n - bad} of ${n} files identical to the release${bad ? "" : "."}`);
console.log(`content-security-policy: ${csp ? csp.slice(0, 90) + "…" : "MISSING"}`);
// The headers the release asks the host to send for every page (site/_headers, its "/*" block):
// when that file is at hand and is the release's own (its hash is in SHA256SUMS), each one is
// compared with what the site sends. A host that loosened the policy would otherwise pass.
let wrong = 0;
const want = sumsLine("_headers");
const file = join(dirname(sums), "..", "site", "_headers");
if (want && existsSync(file) && createHash("sha256").update(readFileSync(file)).digest("hex") === want) {
  const block = readFileSync(file, "utf8").split("\n");
  const from = block.indexOf("/*");
  let checked = 0;
  for (const line of from < 0 ? [] : block.slice(from + 1)) {
    if (!/^\s/.test(line)) break;
    const m = line.trim().match(/^([A-Za-z-]+):\s*(.*)$/);
    if (!m) continue;
    checked += 1;
    const got = (live.get(m[1]) || "").trim();
    if (got !== m[2].trim()) { wrong += 1; console.log(`HEADER DIFFERS ${m[1]}: site sends ${got ? JSON.stringify(got.slice(0, 120)) : "nothing"}`); }
  }
  console.log(`${checked - wrong} of ${checked} headers as the release sets them${wrong ? "" : "."}`);
} else {
  console.log("headers not compared: site/_headers of this release is not beside SHA256SUMS");
}
process.exit(bad || !csp || wrong ? 1 : 0);

function sumsLine(name) {
  return readFileSync(sums, "utf8").split("\n").map((l) => l.match(/^([0-9a-f]{64})  site\/(.+)$/)).find((m) => m && m[2] === name)?.[1];
}
