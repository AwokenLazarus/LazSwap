#!/usr/bin/env node
// Runs a LazSwap release on your own machine: serves the page from a folder you have checked
// against SHA256SUMS, with the live site's security headers, and passes /api/ through to the
// LazSwap server. The browser sees one origin, so the server needs no cross-origin access, and
// the code that holds your keys is the code you verified, not whatever a host serves today.
//   tar xzf lazswap-site-<commit>.tar.gz -C mysite && node scripts/run-local.mjs mysite
//   then open http://127.0.0.1:8730/
import http from "node:http";
import { readFileSync, existsSync, statSync } from "node:fs";
import { join, normalize, extname } from "node:path";

const [dir = "site", api = "https://swap.lazarus-xbt.xyz", port = "8730"] = process.argv.slice(2);
const TYPES = { ".html": "text/html; charset=utf-8", ".mjs": "text/javascript", ".js": "text/javascript", ".css": "text/css", ".wasm": "application/wasm", ".json": "application/json",
  ".svg": "image/svg+xml", ".png": "image/png", ".woff2": "font/woff2" };
// The headers the host applies to every page (site/_headers, first block).
const headers = {};
for (const line of readFileSync(join(dir, "_headers"), "utf8").split("\n").slice(1)) {
  const m = line.match(/^\s+([A-Za-z-]+):\s*(.+)$/);
  if (!m) break;
  if (m[1] !== "Strict-Transport-Security") headers[m[1]] = m[2];
}

http.createServer(async (req, res) => {
  const url = new URL(req.url, "http://local");
  if (url.pathname.startsWith("/api/")) {
    let body = "";
    for await (const chunk of req) body += chunk;
    const pass = {};
    for (const h of ["content-type", "x-lazswap-token", "x-lazswap-operator"]) if (req.headers[h]) pass[h] = req.headers[h];
    try {
      const r = await fetch(api + url.pathname + url.search, { method: req.method, headers: pass, body: ["GET", "HEAD"].includes(req.method) ? undefined : body });
      res.writeHead(r.status, { "content-type": r.headers.get("content-type") || "application/json", "cache-control": "no-store" });
      res.end(Buffer.from(await r.arrayBuffer()));
    } catch (e) { res.writeHead(502, { "content-type": "application/json" }).end(JSON.stringify({ error: `could not reach ${api}: ${e.message}` })); }
    return;
  }
  const rel = normalize(url.pathname === "/" ? "/index.html" : url.pathname).replace(/^(\.\.[/\\])+/, "");
  const file = join(dir, rel);
  if (!file.startsWith(normalize(dir)) || !existsSync(file) || !statSync(file).isFile() || rel.endsWith("_headers")) { res.writeHead(404, headers).end("not found"); return; }
  res.writeHead(200, { ...headers, "content-type": TYPES[extname(file)] || "application/octet-stream", "cache-control": "no-cache" });
  res.end(readFileSync(file));
}).listen(Number(port), "127.0.0.1", () => console.log(`LazSwap from ${dir}, API ${api}: http://127.0.0.1:${port}/`));
