#!/usr/bin/env bash
# Count signature hash types on the XBT regtest chain the last test run left behind.
set -euo pipefail
BIN=${LAZSWAP_BIN:-$HOME/.basicswap/bin}
DATADIRS=${DATADIRS:-/dev/shm/lazswap-regtest}
python3 "$(dirname "$0")/sigaudit.py" "$DATADIRS/xbt_0" "$BIN/xbt/xbtd" "$BIN/xbt/xbt-cli"
