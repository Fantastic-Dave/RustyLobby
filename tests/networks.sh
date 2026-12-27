#!/bin/bash
# The compiled Fluxer and Stoat plugins against the stand-in servers. Usage: tests/networks.sh FOLDER_WITH_WASM
set -euo pipefail
cd "$(dirname "$0")/.."
export RL_PLUGINS; RL_PLUGINS=$(realpath "$1")
python3 tests/mock/mock.py > /tmp/mock-networks.log 2>&1 &
trap 'kill %1 2>/dev/null' EXIT
for _ in $(seq 40); do curl -sf localhost:9100/log > /dev/null && break; sleep 0.25; done
cargo test --locked -p rl-core --test networks -- --ignored --skip real_servers --test-threads=1
