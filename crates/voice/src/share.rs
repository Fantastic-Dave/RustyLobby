//! Sending a screen. Desktop frames come from WebRTC's capturer; Android pushes them in from
//! MediaProjection through [`android`].

use crate::{media::{Out, Sent}, Options};
use livekit::{
    options::{AudioEncoding, TrackPublishOptions, VideoCodec},
    prelude::TrackSource,
    webrtc::{
        audio_source::{native::NativeAudioSource, AudioSourceOptions, RtcAudioSource},
        native::yuv_helper,
        video_frame::{I420Buffer, VideoBuffer, VideoFrame, VideoRotation},
        video_source::{native::NativeVideoSource, VideoResolution},
    },
};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Screen,
    Window,
    /// The system shows its own picker (Wayland, Android).
    System,
    /// A moving pattern, for tests.
    Pattern,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub kind: SourceKind,
    pub id: u64,
    pub title: String,
}

pub(crate) struct Sharing {
    stop: Arc<AtomicBool>,
    video: Sent,
    audio: Option<Sent>,
    done: watch::Receiver<bool>,
}

/// Takes frames in any size and hands them to the encoder at the chosen height and rate.
#[derive(Clone)]
struct VideoSink {
    source: NativeVideoSource,
    max_height: u32,
    max_pixels: u32,
}

/// The size to send. `short` limits the short side, so an upright phone keeps its sharpness, and `pixels` the
/// whole picture, where 0 is no limit.
pub(crate) fn fit(w: u32, h: u32, short: u32, pixels: u32) -> (u32, u32) {
    let small = |w: u32, h: u32| w.min(h) <= short && (pixels == 0 || w as u64 * h as u64 <= pixels as u64);
    if w == 0 || h == 0 || small(w, h) { return (w, h) }
    let mut k = short as f64 / w.min(h) as f64;
    if pixels > 0 { k = k.min((pixels as f64 / (w as f64 * h as f64)).sqrt()) }
    // Just enough to keep 1280 from coming out as 1279.99.
    let even = |x: u32| ((x as f64 * k + 1e-6) as u32 & !1).max(2);
    (even(w), even(h))
}

pub(crate) fn shrink(mut b: I420Buffer, short: u32, pixels: u32) -> I420Buffer {
    let (w, h) = fit(b.width(), b.height(), short, pixels);
    if (w, h) == (b.width(), b.height()) { return b }
    b.scale(w as i32, h as i32)
}

impl VideoSink {
    /// `rgba`: byte order R,G,B,A when true, B,G,R,A when false.
    fn push(&self, data: &[u8], stride: u32, w: u32, h: u32, rgba: bool) {
        // Encoders need even sizes.
        let (w, h) = (w & !1, h & !1);
        if w == 0 || h == 0 || (data.len() as u64) < stride as u64 * (h as u64 - 1) + w as u64 * 4 { return }
        let mut b = I420Buffer::new(w, h);
        let (sy, su, sv) = b.strides();
        {
            let (y, u, v) = b.data_mut();
            let f = if rgba { yuv_helper::abgr_to_i420 } else { yuv_helper::argb_to_i420 };
            f(data, stride, y, sy, u, su, v, sv, w as i32, h as i32);
        }
        let b = shrink(b, self.max_height, self.max_pixels);
        self.source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, b));
    }
}

impl Sharing {
    pub async fn start(out: &Out, what: Source, o: &Options) -> Result<Self, String> {
        // Stoat throws people out of the call for announcing more than their account may send.
        let (width, height) = fit(o.share_height * 16 / 9 & !1, o.share_height, o.share_height, o.max_pixels);
        let source = NativeVideoSource::new(VideoResolution { width, height }, true);
        let po = TrackPublishOptions { source: TrackSource::Screenshare, video_codec: VideoCodec::VP8, video_encoding: Some(crate::share_encoding(height, o.share_fps)), simulcast: false, ..Default::default() };
        let video = out.video(source.clone(), po).await.map_err(|e| format!("Couldn't share the screen: {e}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let (end, done) = watch::channel(false);
        let sink = VideoSink { source, max_height: o.share_height, max_pixels: o.max_pixels };

        let mut audio = None;
        if o.share_audio && HAS_AUDIO && (o.devices || what.kind != SourceKind::Pattern) {
            let src = NativeAudioSource::new(AudioSourceOptions::default(), 48_000, 2, 200);
            let po = TrackPublishOptions { source: TrackSource::ScreenshareAudio, audio_encoding: Some(AudioEncoding { max_bitrate: 128_000 }), dtx: false, red: false, ..Default::default() };
            match out.audio(RtcAudioSource::Native(src.clone()), false, po).await {
                Ok((s, _)) => { audio = Some(s); capture_audio(src, stop.clone()) }
                // A silent share beats none.
                Err(e) => log::warn!("screen audio: {e}"),
            }
        }
        if what.kind == SourceKind::Pattern { pattern(sink, o.share_fps, stop.clone(), end) } else { capture(sink, what, o.share_fps, stop.clone(), end) }
        Ok(Sharing { stop, video, audio, done })
    }

    pub async fn stop(self, out: &Out) {
        self.stop.store(true, Ordering::Relaxed);
        #[cfg(target_os = "android")]
        android::clear();
        out.drop(self.video).await;
        if let Some(a) = self.audio { out.drop(a).await }
    }
}

/// Resolves when the capture stops by itself.
pub(crate) async fn ended(s: &mut Option<Sharing>) {
    match s {
        // The sender going away also means the capture thread is gone.
        Some(s) => { let _ = s.done.wait_for(|d| *d).await; }
        None => std::future::pending().await,
    }
}

fn pattern(sink: VideoSink, fps: u32, stop: Arc<AtomicBool>, end: watch::Sender<bool>) {
    std::thread::spawn(move || {
        let _end = end;
        let (w, h) = (1280u32, 720u32);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let mut n = 0u32;
        while !stop.load(Ordering::Relaxed) {
            for (i, p) in buf.chunks_exact_mut(4).enumerate() {
                let x = i as u32 % w;
                p.copy_from_slice(if (x + n * 8) % w < w / 2 { &[220, 40, 40, 255] } else { &[40, 40, 220, 255] });
            }
            sink.push(&buf, w * 4, w, h, true);
            n += 1;
            std::thread::sleep(std::time::Duration::from_millis(1000 / fps as u64));
        }
    });
}

#[cfg(not(target_os = "android"))]
mod desktop {
    use super::*;
    use livekit::webrtc::desktop_capturer::{CaptureError, DesktopCaptureSourceType as T, DesktopCapturer, DesktopCapturerOptions};
    use std::time::{Duration, Instant};

    fn capturer(t: T) -> Option<DesktopCapturer> {
        let mut o = DesktopCapturerOptions::new(t);
        o.set_include_cursor(true);
        DesktopCapturer::new(o)
    }

    #[cfg(target_os = "linux")]
    fn wayland() -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_some()
    }

    /// What can be shared, for the picker.
    pub fn sources() -> Vec<Source> {
        #[cfg(target_os = "linux")]
        if wayland() {
            return vec![Source { kind: SourceKind::System, id: 0, title: "Choose a screen or window…".into() }];
        }
        let mut out = vec![];
        for (kind, t) in [(SourceKind::Screen, T::Screen), (SourceKind::Window, T::Window)] {
            let Some(c) = capturer(t) else { continue };
            for (i, s) in c.get_source_list().into_iter().enumerate() {
                let title = s.title();
                if kind == SourceKind::Window && title.trim().is_empty() { continue }
                out.push(Source { kind, id: s.id(), title: if title.is_empty() { format!("Screen {}", i + 1) } else { title } });
            }
        }
        out
    }

    pub fn capture(sink: VideoSink, what: Source, fps: u32, stop: Arc<AtomicBool>, end: watch::Sender<bool>) {
        #[cfg(target_os = "linux")]
        if what.kind == SourceKind::System {
            static LOOP: std::sync::Once = std::sync::Once::new();
            LOOP.call_once(|| { std::thread::spawn(|| glib::MainLoop::new(None, false).run()); });
        }
        std::thread::spawn(move || {
            let t = match what.kind {
                SourceKind::Window => T::Window,
                #[cfg(target_os = "linux")]
                SourceKind::System => T::Generic,
                _ => T::Screen,
            };
            // Made on this thread: Windows ties capturers to the thread that created them.
            let Some(mut c) = capturer(t) else { let _ = end.send(true); return };
            let source = c.get_source_list().into_iter().find(|s| s.id() == what.id);
            if source.is_none() && what.kind != SourceKind::System { let _ = end.send(true); return }
            let lost = Arc::new(AtomicBool::new(false));
            let l = lost.clone();
            c.start_capture(source, move |r| match r {
                Ok(f) => sink.push(f.data(), f.stride(), f.width() as u32, f.height() as u32, false),
                Err(CaptureError::Permanent) => l.store(true, Ordering::Relaxed),
                Err(_) => {}
            });
            let gap = Duration::from_micros(1_000_000 / fps.clamp(5, 60) as u64);
            while !stop.load(Ordering::Relaxed) && !lost.load(Ordering::Relaxed) {
                let t = Instant::now();
                c.capture_frame();
                std::thread::sleep(gap.saturating_sub(t.elapsed()));
            }
            let _ = end.send(true);
        });
    }
}
#[cfg(not(target_os = "android"))]
use desktop::capture;
#[cfg(not(target_os = "android"))]
pub use desktop::sources;

const HAS_AUDIO: bool = cfg!(any(windows, target_os = "android", target_os = "linux"));

#[cfg(not(any(windows, target_os = "android", target_os = "linux")))]
fn capture_audio(_: NativeAudioSource, _: Arc<AtomicBool>) {}

#[cfg(target_os = "linux")]
fn capture_audio(out: NativeAudioSource, stop: Arc<AtomicBool>) {
    tokio::spawn(async move { if let Err(e) = crate::sound_linux::capture(out, stop).await { log::warn!("screen audio: {e}") } });
}

/// Everything the PC plays except this app, so the call isn't echoed back.
#[cfg(windows)]
fn capture_audio(out: NativeAudioSource, stop: Arc<AtomicBool>) {
    use livekit::webrtc::audio_frame::AudioFrame;
    let rt = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        let go = || -> Result<(), Box<dyn std::error::Error>> {
            wasapi::initialize_mta().ok()?;
            let fmt = wasapi::WaveFormat::new(16, 16, &wasapi::SampleType::Int, 48_000, 2, None);
            let mut client = wasapi::AudioClient::new_application_loopback_client(std::process::id(), false)?;
            client.initialize_client(&fmt, &wasapi::Direction::Capture, &wasapi::StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 })?;
            let event = client.set_get_eventhandle()?;
            let cap = client.get_audiocaptureclient()?;
            let mut q = std::collections::VecDeque::<u8>::new();
            client.start_stream()?;
            while !stop.load(Ordering::Relaxed) {
                // Silence sends no events, so a timeout is normal.
                if event.wait_for_event(200).is_err() { continue }
                cap.read_from_device_to_deque(&mut q)?;
                while q.len() >= 1920 {
                    let data: Vec<i16> = q.drain(..1920).collect::<Vec<u8>>().chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
                    let _ = rt.block_on(out.capture_frame(&AudioFrame { data: data.into(), sample_rate: 48_000, num_channels: 2, samples_per_channel: 480 }));
                }
            }
            client.stop_stream()?;
            Ok(())
        };
        if let Err(e) = go() { log::warn!("screen audio: {e}") }
    });
}

#[cfg(target_os = "android")]
pub fn sources() -> Vec<Source> {
    vec![Source { kind: SourceKind::System, id: 0, title: "Share this phone's screen".into() }]
}

#[cfg(target_os = "android")]
fn capture(sink: VideoSink, _: Source, _: u32, _: Arc<AtomicBool>, end: watch::Sender<bool>) {
    *android::VIDEO.lock().unwrap() = Some((sink, end));
}

#[cfg(target_os = "android")]
fn capture_audio(out: NativeAudioSource, _: Arc<AtomicBool>) {
    *android::AUDIO.lock().unwrap() = Some((out, tokio::runtime::Handle::current()));
}

/// Called from the Java capture service.
#[cfg(target_os = "android")]
pub mod android {
    use super::*;
    use livekit::webrtc::audio_frame::AudioFrame;
    use std::sync::Mutex;

    pub(super) static VIDEO: Mutex<Option<(VideoSink, watch::Sender<bool>)>> = Mutex::new(None);
    pub(super) static AUDIO: Mutex<Option<(NativeAudioSource, tokio::runtime::Handle)>> = Mutex::new(None);

    pub fn video(data: &[u8], stride: u32, w: u32, h: u32) {
        if let Some((s, _)) = VIDEO.lock().unwrap().as_ref() { s.push(data, stride, w, h, true) }
    }

    /// 48 kHz stereo, 10 ms at a time.
    pub fn audio(data: &[i16]) {
        let Some((s, rt)) = AUDIO.lock().unwrap().clone() else { return };
        for c in data.chunks_exact(960) {
            let _ = rt.block_on(s.capture_frame(&AudioFrame { data: c.into(), sample_rate: 48_000, num_channels: 2, samples_per_channel: 480 }));
        }
    }

    /// The person pressed Stop in the system's own controls.
    pub fn ended() {
        if let Some((_, end)) = VIDEO.lock().unwrap().as_ref() { let _ = end.send(true); }
    }

    pub(super) fn clear() {
        VIDEO.lock().unwrap().take();
        AUDIO.lock().unwrap().take();
    }
}

#[cfg(test)]
mod tests {
    use super::fit;

    #[test]
    fn sizes_stay_within_the_limits() {
        assert_eq!(fit(1920, 1080, 1080, 0), (1920, 1080));
        assert_eq!(fit(1920, 1080, 1080, 1280 * 720), (1280, 720));
        assert_eq!(fit(1280, 720, 1080, 1280 * 720), (1280, 720));
        assert_eq!(fit(2560, 1440, 720, 0), (1280, 720));
        // A tall phone, an ultrawide and a new account.
        for (w, h, px) in [(1080, 2340, 1280 * 720), (3440, 1440, 1280 * 720), (1920, 1080, 1080 * 720), (1366, 768, 1080 * 720)] {
            let (a, b) = fit(w, h, 1440, px);
            assert!(a * b <= px && a * b > px * 97 / 100 && a % 2 == 0 && b % 2 == 0, "{a}x{b}");
            assert!((a as f64 / b as f64 - w as f64 / h as f64).abs() < 0.02, "{a}x{b}");
        }
    }
}
