webrtc-sys 0.4.2 from LiveKit (https://github.com/livekit/rust-sdks, Apache-2.0), with two additions: a hook
for noise cancelling, and a choice of WebRTC's own microphone processing, which is otherwise always on. The changes are in `src/peer_connection_factory.cpp` (search for "Rusty Lobby"),
`src/capture_filter.rs` and one line of `src/lib.rs`. Tests and WebRTC build scripts are left out.
