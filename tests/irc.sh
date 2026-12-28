#!/bin/bash
# The compiled plugins against a real IRC server, plainly, with TLS and an account, and through a proxy.
# Usage: tests/irc.sh FOLDER_WITH_WASM [ergo folder]
set -euo pipefail
cd "$(dirname "$0")/.."
export RL_PLUGINS; RL_PLUGINS=$(realpath "$1")
work=$(mktemp -d); trap 'kill $(jobs -p) 2>/dev/null; rm -rf "$work"' EXIT
ergo=${2:-}
if [ -z "$ergo" ]; then
    curl -sfL https://github.com/ergochat/ergo/releases/download/v2.14.0/ergo-2.14.0-linux-x86_64.tar.gz | tar xz -C "$work"
    ergo=$work/ergo-2.14.0-linux-x86_64
fi
ergo=$(realpath "$ergo")
python3 - "$ergo" "$work" <<'P'
import re, sys
ergo, work = sys.argv[1:]
s = open(f"{ergo}/default.yaml").read()
s = s.replace('"[::1]:6667":', '"127.0.0.1:6668":').replace("path: languages", f"path: {ergo}/languages").replace("motd: ergo.motd", f"motd: {ergo}/ergo.motd").replace("path: ircd.db", f"path: {work}/ircd.db")
open(f"{work}/ircd.yaml", "w").write(s)
P
(cd "$work" && "$ergo/ergo" mkcerts --conf ircd.yaml --quiet && "$ergo/ergo" initdb --conf ircd.yaml --quiet)
(cd "$work" && exec "$ergo/ergo" run --conf ircd.yaml > ergo.log 2>&1) &
# A small SOCKS5 server that also writes down where it's sent.
python3 tests/socks.py > "$work/proxy.port" 2> "$work/proxy.log" &
for _ in $(seq 40); do (exec 3<>/dev/tcp/127.0.0.1/6697) 2>/dev/null && [ -s "$work/proxy.port" ] && break; sleep 0.25; done
export RL_PROXY RL_PIN
RL_PROXY=$(cat "$work/proxy.port")
RL_PIN=$(openssl s_client -connect 127.0.0.1:6697 < /dev/null 2>/dev/null | openssl x509 -outform der | sha256sum | cut -d' ' -f1)
cargo test --locked -p rl-core --test plugins -- --ignored --test-threads=1
grep -q "127.0.0.1 6667" "$work/proxy.log"; echo "ok: the proxy saw the connection"
