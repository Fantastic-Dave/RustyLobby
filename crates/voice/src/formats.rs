//! Tells Fluxer's own apps which video formats we can show, so they pick one that suits us when sharing.

use livekit::{prelude::*, rtc_engine::lk_runtime::LkRuntime, webrtc::MediaType};
use serde_json::{json, Value};

/// Name, payload type and priority, as Fluxer numbers them.
const VIDEO: [(&str, u32, u32); 5] = [("AV1", 101, 5000), ("H265", 105, 4000), ("H264", 103, 3000), ("VP9", 109, 2000), ("VP8", 107, 1000)];

fn message(shows: &[String]) -> Value {
    let can = |n: &str| shows.iter().any(|m| m.eq_ignore_ascii_case(&format!("video/{n}")));
    let mut list = vec![json!({"name": "opus", "type": "audio", "payload_type": 120, "priority": 1000, "encode": true, "decode": true})];
    list.extend(VIDEO.iter().map(|(n, p, pri)| {
        // Phones decode AV1 on the processor, which drains the battery. H.264 has its own hardware.
        let decode = can(n) && !(cfg!(target_os = "android") && *n == "AV1");
        json!({"name": n, "type": "video", "payload_type": p, "rtx_payload_type": p + 1, "priority": pri, "encode": *n == "VP8", "decode": decode})
    }));
    json!({"op": 1, "d": {"protocol": "livekit", "data": {"mode": "livekit-sfu"}, "codecs": list, "rtc_connection_id": null, "experiments": []}})
}

pub(crate) fn announce(room: &Room) {
    let me = room.local_participant();
    // Stoat's apps don't use this.
    if !me.identity().as_str().starts_with("user_") { return }
    let shows: Vec<String> = LkRuntime::instance().pc_factory().get_rtp_receiver_capabilities(MediaType::Video).codecs.into_iter().map(|c| c.mime_type).collect();
    let payload = message(&shows).to_string().into_bytes();
    // Listeners on a stage may not send, and nobody needs to know their formats.
    tokio::spawn(async move { let _ = me.publish_data(DataPacket { payload, topic: Some("fluxer.rtc.codec-negotiation.v1".into()), reliable: true, ..Default::default() }).await; });
}

#[cfg(test)]
mod tests {
    #[test]
    fn says_what_it_can_show() {
        let m = super::message(&["video/VP8".into(), "video/h264".into(), "video/rtx".into()]);
        let c = m["d"]["codecs"].as_array().unwrap();
        assert!(c.len() <= 16);
        let decodes: Vec<&str> = c.iter().filter(|c| c["type"] == "video" && c["decode"] == true).map(|c| c["name"].as_str().unwrap()).collect();
        assert_eq!(decodes, ["H264", "VP8"]);
    }
}
