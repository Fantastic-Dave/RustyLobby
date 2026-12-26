//! Java's `CameraFeed` owns the camera and pushes pictures in here.

use super::{Camera, Lens};
use livekit::webrtc::video_frame::{I420Buffer, VideoRotation};
use std::{sync::{atomic::{AtomicBool, Ordering}, Condvar, Mutex}, time::{Duration, Instant}};

struct State {
    /// Tells a camera that's closing from the one that replaced it.
    turn: u64,
    lens: Option<Lens>,
    ready: Option<tokio::sync::oneshot::Sender<()>>,
    lost: Option<String>,
}

static STATE: Mutex<State> = Mutex::new(State { turn: 0, lens: None, ready: None, lost: None });
static CHANGED: Condvar = Condvar::new();

pub fn cameras() -> Vec<Camera> {
    vec![Camera { id: "front".into(), name: "Front camera".into() }, Camera { id: "back".into(), name: "Back camera".into() }]
}

/// The person turned the camera off.
pub fn halt() { CHANGED.notify_all() }

/// The app starts the Java side itself, because Android asks for permission first.
pub fn film(_: &str, lens: Lens, stop: &AtomicBool, ready: tokio::sync::oneshot::Sender<()>) -> Result<(), String> {
    let mut s = STATE.lock().unwrap();
    let turn = s.turn + 1;
    *s = State { turn, lens: Some(lens), ready: Some(ready), lost: None };
    let start = Instant::now();
    let r = loop {
        if stop.load(Ordering::Relaxed) || s.turn != turn { break Ok(()) }
        if let Some(e) = s.lost.take() { break Err(e) }
        if s.ready.is_some() && start.elapsed() > Duration::from_secs(8) { break Err("The camera didn't start".into()) }
        s = CHANGED.wait_timeout(s, Duration::from_millis(500)).unwrap().0;
    };
    if s.turn == turn { s.lens = None; s.ready = None }
    r
}

pub fn lost(why: String) {
    STATE.lock().unwrap().lost = Some(why);
    CHANGED.notify_all();
}

/// Android's `YUV_420_888`: colour samples sit `step` bytes apart. `turn` is how far to rotate it clockwise.
#[allow(clippy::too_many_arguments)]
pub fn frame(y: &[u8], u: &[u8], v: &[u8], y_stride: usize, c_stride: usize, step: usize, w: u32, h: u32, turn: i32) {
    let mut st = STATE.lock().unwrap();
    let (w, h) = (w & !1, h & !1);
    let (wu, hu) = (w as usize, h as usize);
    if st.lens.is_none() || w < 2 || h < 2 || step == 0 || y_stride < wu || y.len() < y_stride * (hu - 1) + wu { return }
    let last = c_stride * (hu / 2 - 1) + (wu / 2 - 1) * step;
    if u.len() <= last || v.len() <= last { return }
    let mut b = I420Buffer::new(w, h);
    let (dy, du, dv) = b.strides();
    let (oy, ou, ov) = b.data_mut();
    for r in 0..hu { oy[r * dy as usize..][..wu].copy_from_slice(&y[r * y_stride..][..wu]) }
    for (src, dst, d) in [(u, ou, du), (v, ov, dv)] {
        for r in 0..hu / 2 { for (o, p) in dst[r * d as usize..][..wu / 2].iter_mut().zip(src[r * c_stride..].iter().step_by(step)) { *o = *p } }
    }
    let rot = match turn.rem_euclid(360) { 90 => VideoRotation::VideoRotation90, 180 => VideoRotation::VideoRotation180, 270 => VideoRotation::VideoRotation270, _ => VideoRotation::VideoRotation0 };
    if let Some(r) = st.ready.take() { let _ = r.send(()); }
    if let Some(l) = &mut st.lens { l.send(b, rot) }
}
