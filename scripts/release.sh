#!/usr/bin/env bash
# Builds a release of the page: the site with the swap code beside it, a tarball of it, and
# SHA256SUMS listing every file a browser loads plus the tarball. The release id is the SHA-256
# of the file list; the page shows it in its footer, and scripts/verify-live.mjs checks that
# swap.lazarus-xbt.xyz serves exactly these files.
#   scripts/release.sh            -> dist/lazswap-site-<commit>.tar.gz, dist/SHA256SUMS
set -euo pipefail
cd "$(dirname "$0")/.."
[ -z "$(git status --porcelain -- taker web site server)" ] || { echo "commit first: a release is built from a clean tree" >&2; exit 1; }
commit=$(git rev-parse --short=12 HEAD)
scripts/build-site.sh >/dev/null
# The release id covers every file but release.json itself, which names it.
rm -f site/app/release.json
(cd site && find index.html _headers app -type f ! -name release.json | sort | xargs sha256sum > ../dist-files.tmp)
id=$(sha256sum dist-files.tmp | cut -c1-64)
printf '{"commit":"%s","release":"%s"}\n' "$commit" "$id" > site/app/release.json
mkdir -p dist
tar --sort=name --mtime='2026-01-01 00:00Z' --owner=0 --group=0 --numeric-owner -czf "dist/lazswap-site-$commit.tar.gz" -C site index.html _headers app
{ sed 's|  |  site/|' dist-files.tmp; (cd dist && sha256sum "lazswap-site-$commit.tar.gz"); } > dist/SHA256SUMS
rm dist-files.tmp
echo "release $id (commit $commit)"
echo "files:   dist/SHA256SUMS"
echo "bundle:  dist/lazswap-site-$commit.tar.gz"
