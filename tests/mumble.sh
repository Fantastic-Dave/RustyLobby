#!/bin/bash
# The compiled Mumble plugin against a real Mumble server: two people, their voices, and through a proxy.
# Needs `mumble-server`. Usage: tests/mumble.sh FOLDER_WITH_WASM
set -euo pipefail
cd "$(dirname "$0")/.."
export RL_PLUGINS; RL_PLUGINS=$(realpath "$1")
work=$(mktemp -d); trap 'kill $(jobs -p) 2>/dev/null; rm -rf "$work"' EXIT
# Started as root, the server becomes someone else.
chmod 777 "$work"
cat > "$work/server.ini" <<I
database=$work/server.sqlite
logfile=
host=127.0.0.1
port=64739
welcometext="<b>Welcome</b> to the test<br/>Have fun"
users=20
bandwidth=72000
textmessagelength=400
autobanAttempts=0
I
mumble-server -ini "$work/server.ini" -supw Admin1234 > /dev/null 2>&1 || true
mumble-server -ini "$work/server.ini" -fg > "$work/log" 2>&1 &
# The same small proxy as in irc.sh.
python3 tests/socks.py > "$work/proxy.port" 2> "$work/proxy.log" &
for _ in $(seq 40); do (exec 3<>/dev/tcp/127.0.0.1/64739) 2>/dev/null && [ -s "$work/proxy.port" ] && break; sleep 0.25; done
export RL_PROXY; RL_PROXY=$(cat "$work/proxy.port")
if ! cargo test --locked -p rl-core --test mumble -- --ignored --test-threads=1 --nocapture; then tail -40 "$work/log"; exit 1; fi
grep -q "127.0.0.1 64739" "$work/proxy.log"; echo "ok: the proxy saw the connection"
