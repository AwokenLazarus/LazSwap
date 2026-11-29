# lazswap-taker

The taker's half of a LazSwap swap as a Rust library, so the same code can run in a browser
tab (compiled to WebAssembly), under Node for tests, and inside a wallet. Plan:
[`../docs/web-taker.md`](../docs/web-taker.md).

What is here so far:

- `sighash`: XBT's unified signature hash (`SIGHASH_UNIFIED`), written from Bitcoin Knots'
  `doc/unified-sighash.md` and checked against Knots' own vectors
  (`tests/data/unified_sighash.json` is Knots' `src/test/data/unified_sighash.json`, MIT, unchanged).

```bash
cargo test
```
