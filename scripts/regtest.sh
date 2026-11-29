#!/usr/bin/env bash
# Run the XBT swap and refund tests on regtest. Extra arguments go to pytest, for example
#   scripts/regtest.sh -k "test_30 or test_31"
# Node data is kept in memory (/dev/shm): on a slow disk, mining the regtest chains times out.
set -euo pipefail
HERE=$(cd "$(dirname "$0")/.." && pwd)
SRC=${LAZSWAP_SRC:-$HERE/basicswap}
. "${LAZSWAP_VENV:-$HERE/.venv}/bin/activate"
export PYTHONPATH=$SRC
export DATADIRS=${DATADIRS:-/dev/shm/lazswap-regtest}
rm -rf "$DATADIRS"
cd "$SRC"
if [ $# -eq 0 ]; then
  set -- -k "test_01_a_full_swap or test_01_b or test_02_a or test_03_a or test_04_a or test_3 or test_4"
fi
python -m pytest -p no:cacheprovider tests/basicswap/test_xbt_sighash.py tests/basicswap/test_xbt_shared_history.py tests/basicswap/test_xbt_rates.py
python -m pytest -p no:cacheprovider tests/basicswap/extended/test_xbt.py "$@"
