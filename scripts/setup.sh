#!/usr/bin/env bash
# Clone the pinned BasicSwap fork beside this repo, install it into a venv, and download and
# verify the node binaries the regtest tests need.
set -euo pipefail
HERE=$(cd "$(dirname "$0")/.." && pwd)
. "$HERE/basicswap.pin"
SRC=${LAZSWAP_SRC:-$HERE/basicswap}
VENV=${LAZSWAP_VENV:-$HERE/.venv}
BIN=${LAZSWAP_BIN:-$HOME/.basicswap/bin}

if [ ! -d "$SRC/.git" ]; then
  git clone "$BASICSWAP_REPO" "$SRC"
fi
git -C "$SRC" fetch -q origin
git -C "$SRC" checkout -q --detach "$BASICSWAP_COMMIT"

python3 -m venv "$VENV"
. "$VENV/bin/activate"
pip -q install --upgrade pip
pip -q install -r "$SRC/requirements.txt" --require-hashes
pip -q install -e "$SRC[dev]"

basicswap-prepare --bindir="$BIN" --preparebinonly --withcoins=particl,bitcoin,monero,xbt
echo "ready: $SRC at $BASICSWAP_COMMIT, nodes in $BIN"
