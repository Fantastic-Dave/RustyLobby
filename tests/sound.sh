#!/bin/bash
# Calls with a virtual microphone and virtual speakers. Needs `livekit-server --dev` to be running.
set -euo pipefail
export XDG_RUNTIME_DIR; XDG_RUNTIME_DIR=$(mktemp -d); chmod 700 "$XDG_RUNTIME_DIR"
trap 'kill $(jobs -p) 2>/dev/null; rm -rf "$XDG_RUNTIME_DIR"' EXIT
pulseaudio --daemonize=no --exit-idle-time=-1 -n -L module-native-protocol-unix -L "module-null-sink sink_name=out rate=48000" \
    -L "module-null-sink sink_name=mic rate=48000 channels=1" 2>/dev/null &
for _ in $(seq 50); do pactl info >/dev/null 2>&1 && break; sleep 0.2; done
pactl set-default-sink out; pactl set-default-source mic.monitor
timeout 400 cargo test -p rl-voice --locked --test sound -- --ignored --test-threads=1
