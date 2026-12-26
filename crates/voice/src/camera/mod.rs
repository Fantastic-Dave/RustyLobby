//! Sending your own camera.

use crate::{share::shrink, turn, Event, Feed, Frame};
use livekit::{
    options::{TrackPublishOptions, VideoCodec, VideoEncoding},
    prelude::*,
    webrtc::{
        native::yuv_helper,
        video_frame::{I420Buffer, VideoBuffer, VideoFrame, VideoRotation},
        video_source::{native::NativeVideoSource, RtcVideoSource, VideoResolution},
    },
};
use std::{sync::{atomic::{AtomicBool, Ordering}, Arc}, time::{Duration, Instant}};
use tokio::sync::{mpsc::UnboundedSender, watch};

#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "android", path = "android.rs")]
mod system;

#[cfg(target_os = "android")]
pub use system::{frame as android_frame, lost as android_lost};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Camera {
    pub id: String,
    pub name: String,
}

/// Cameras that can be used now. Talks to the drivers, so not on the UI thread.
pub fn cameras() -> Vec<Camera> { system::cameras() }

pub(crate) struct Filming {
    stop: Arc<AtomicBool>,
    video: TrackSid,
    done: watch::Receiver<Option<String>>,
}

/// Gets frames from the system, sends them, and shows a small mirrored copy to the person themself.
pub(crate) struct Lens {
    source: NativeVideoSource,
    tx: UnboundedSender<Event>,
    preview: Arc<AtomicBool>,
    shown: Instant,
}

const HEIGHT: u32 = 720;
const PREVIEW: u32 = 360;

impl Lens {
    fn send(&mut self, b: I420Buffer, rotation: VideoRotation) {
        let b = shrink(b, HEIGHT);
        if self.preview.load(Ordering::Relaxed) && self.shown.elapsed() > Duration::from_millis(60) {
            self.shown = Instant::now();
            let (w, h) = (b.width(), b.height());
            let mut c = I420Buffer::new(w, h);
            let ((sy, su, sv), (dy, du, dv)) = (b.data(), c.data_mut());
            dy.copy_from_slice(sy);
            du.copy_from_slice(su);
            dv.copy_from_slice(sv);
            let c = shrink(c, PREVIEW);
            let (w, h, (y, u, v), (ys, us, vs)) = (c.width(), c.height(), c.data(), c.strides());
            let mut rgba = vec![0u8; (w * h * 4) as usize];
            yuv_helper::i420_to_abgr(y, ys, u, us, v, vs, &mut rgba, w * 4, w as i32, h as i32);
            let mut f = turn(Frame { width: w, height: h, rgba }, rotation);
            // People expect to see themselves as in a mirror. Others get the picture the right way round.
            for row in f.rgba.chunks_exact_mut(f.width as usize * 4) {
                let (p, _) = row.as_chunks_mut::<4>();
                p.reverse();
            }
            let _ = self.tx.send(Event::Frame(String::new(), Feed::Camera, f));
        }
        self.source.capture_frame(&VideoFrame::new(rotation, b));
    }
}

impl Filming {
    /// `preview` follows whether the call is on screen.
    pub async fn start(me: &LocalParticipant, id: String, preview: Arc<AtomicBool>, tx: UnboundedSender<Event>) -> Result<Self, String> {
        let source = NativeVideoSource::new(VideoResolution { width: HEIGHT * 16 / 9, height: HEIGHT }, false);
        let track = LocalVideoTrack::create_video_track("camera", RtcVideoSource::Native(source.clone()));
        let (say, mut done) = watch::channel(None);
        let stop = Arc::new(AtomicBool::new(false));
        let lens = Lens { source, tx, preview, shown: Instant::now() - Duration::from_secs(1) };
        // The camera opens before anyone is told about it, so a busy one never shows as a black tile.
        let (ready, open) = tokio::sync::oneshot::channel();
        let s = stop.clone();
        std::thread::spawn(move || {
            let r = if id == PATTERN { pattern(lens, &s, ready) } else { system::film(&id, lens, &s, ready) };
            let _ = say.send(Some(r.err().unwrap_or_default()));
        });
        if tokio::time::timeout(Duration::from_secs(10), open).await.is_ok_and(|r| r.is_err()) {
            let _ = done.wait_for(|d| d.is_some()).await;
            let why = done.borrow().clone().unwrap_or_default();
            return Err(if why.is_empty() { "The camera didn't start".into() } else { why });
        }
        let po = TrackPublishOptions { source: TrackSource::Camera, video_codec: VideoCodec::VP8, video_encoding: Some(VideoEncoding { max_bitrate: 1_700_000, max_framerate: 30.0 }), simulcast: true, ..Default::default() };
        match me.publish_track(LocalTrack::Video(track), po).await {
            Ok(p) => Ok(Filming { stop, video: p.sid(), done }),
            Err(e) => { stop.store(true, Ordering::Relaxed); system::halt(); Err(format!("Couldn't send the camera: {e}")) }
        }
    }

    pub async fn stop(self, me: &LocalParticipant) {
        self.stop.store(true, Ordering::Relaxed);
        system::halt();
        let _ = me.unpublish_track(&self.video).await;
    }
}

/// Resolves with the reason when the camera is unplugged or taken by the system.
pub(crate) async fn ended(f: &mut Option<Filming>) -> String {
    match f {
        Some(f) => match f.done.wait_for(|d| d.is_some()).await { Ok(d) => d.clone().unwrap_or_default(), Err(_) => String::new() },
        None => std::future::pending().await,
    }
}

/// Stands in for a camera in tests: white on the left, held sideways like a phone.
pub const PATTERN: &str = "pattern";

fn pattern(mut lens: Lens, stop: &AtomicBool, ready: tokio::sync::oneshot::Sender<()>) -> Result<(), String> {
    let _ = ready.send(());
    while !stop.load(Ordering::Relaxed) {
        let mut b = I420Buffer::new(640, 360);
        let (sy, ..) = b.strides();
        let (y, u, v) = b.data_mut();
        // Turned clockwise, the bottom of this ends up on the left.
        for (r, row) in y.chunks_exact_mut(sy as usize).enumerate() { row.fill(if r >= 180 { 230 } else { 20 }) }
        u.fill(128);
        v.fill(128);
        lens.send(b, VideoRotation::VideoRotation90);
        std::thread::sleep(Duration::from_millis(33));
    }
    Ok(())
}
