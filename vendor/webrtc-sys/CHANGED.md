webrtc-sys 0.4.2 from LiveKit (https://github.com/livekit/rust-sdks, Apache-2.0), with a hook for
noise cancelling, a way to keep calls on one network interface, a choice of WebRTC's own microphone processing, which is otherwise always on, and a
fix for a crash when a sender's track is cleared. The changes are in `src/peer_connection_factory.cpp` (search for "Rusty Lobby"),
`src/rtp_sender.cpp`,
`src/capture_filter.rs` and one line of `src/lib.rs`. Tests and WebRTC build scripts are left out.
