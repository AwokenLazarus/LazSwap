#!/usr/bin/env node
// Checks that a site serves exactly the files of a release: each one listed in SHA256SUMS is
// fetched and hashed. Anyone can run it; it needs nothing but Node.
//   node scripts/verify-live.mjs dist/SHA256SUMS [https://swap.lazarus-xbt.xyz]
import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";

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
const csp = (await fetch(base + "/", { cache: "no-store" })).headers.get("content-security-policy") || "";
console.log(`${n - bad} of ${n} files identical to the release${bad ? "" : "."}`);
console.log(`content-security-policy: ${csp ? csp.slice(0, 90) + "…" : "MISSING"}`);
process.exit(bad || !csp ? 1 : 0);
