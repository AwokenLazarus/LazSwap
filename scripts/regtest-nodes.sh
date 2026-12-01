#!/usr/bin/env bash
# Two regtest chains for the taker's swap tests: the SHA-256 fork on RPC port 19443 and XBT on
# 19543 (BLAKE2b from block 150), each with a funded wallet. Data in memory, gone on reboot.
# The time-lock tests push the clocks forward by weeks, so the XBT node runs with its software
# expiry off.
#   scripts/regtest-nodes.sh start | stop
# A second pair for tests that need their own chains or their own node options:
#   LAZSWAP_NODES=/dev/shm/lazswap-nodes2 LAZSWAP_PORTS=19600 LAZSWAP_NODE_ARGS=-blockmaxweight=8000 scripts/regtest-nodes.sh start
# puts RPC on 19643 (btc) and 19743 (xbt). LAZSWAP_XBT_ARGS adds options for the XBT node alone.
set -euo pipefail
BIN=${LAZSWAP_BIN:-$HOME/.basicswap/bin}
DIR=${LAZSWAP_NODES:-/dev/shm/lazswap-nodes}
AUTH="-rpcuser=lazswap -rpcpassword=regtest"
P=${LAZSWAP_PORTS:-19400}
EXTRA=${LAZSWAP_NODE_ARGS:-}

node() { # name daemon cli rpcport p2pport extra...
  local name=$1 daemon=$2 cli=$3 rpc=$4 p2p=$5; shift 5
  mkdir -p "$DIR/$name"
  "$daemon" -regtest -datadir="$DIR/$name" -daemonwait -server $AUTH -rpcport="$rpc" -port="$p2p" \
    -listen=0 -fallbackfee=0.0001 -txindex=1 $EXTRA "$@"
  local c="$cli -regtest -datadir=$DIR/$name $AUTH -rpcport=$rpc"
  $c createwallet funds >/dev/null
  $c generatetoaddress 201 "$($c getnewaddress)" >/dev/null
  echo "$name: height $($c getblockcount), balance $($c getbalance)"
}

case ${1:-} in
  start)
    node btc "$BIN/bitcoin/bitcoind" "$BIN/bitcoin/bitcoin-cli" $((P + 43)) $((P + 44))
    node xbt "$BIN/xbt/xbtd" "$BIN/xbt/xbt-cli" $((P + 143)) $((P + 144)) -testactivationheight=blake2b@150 -softwareexpiry=0 ${LAZSWAP_XBT_ARGS:-}
    ;;
  stop)
    "$BIN/bitcoin/bitcoin-cli" -regtest -datadir="$DIR/btc" $AUTH -rpcport=$((P + 43)) stop || true
    "$BIN/xbt/xbt-cli" -regtest -datadir="$DIR/xbt" $AUTH -rpcport=$((P + 143)) stop || true
    sleep 3; rm -rf "$DIR"
    ;;
  *) echo "usage: $0 start|stop" >&2; exit 2 ;;
esac
