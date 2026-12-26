//! Media Foundation, Windows' own way to cameras.

use super::{Camera, Lens};
use livekit::webrtc::{native::yuv_helper, video_frame::{I420Buffer, VideoRotation}};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::{core::{GUID, PWSTR}, Win32::{Foundation::E_ACCESSDENIED, Media::MediaFoundation::*, System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED}}};

struct Session;
impl Session {
    fn new() -> windows::core::Result<Self> {
        unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); MFStartup(MF_VERSION, MFSTARTUP_LITE)?; }
        Ok(Session)
    }
}
impl Drop for Session { fn drop(&mut self) { unsafe { let _ = MFShutdown(); } } }

unsafe fn text(a: &IMFActivate, key: &GUID) -> Option<String> {
    let (mut p, mut n) = (PWSTR::null(), 0);
    a.GetAllocatedString(key, &mut p, &mut n).ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as _));
    s
}

unsafe fn devices() -> windows::core::Result<Vec<(Camera, IMFActivate)>> {
    let mut a = None;
    MFCreateAttributes(&mut a, 1)?;
    let a = a.unwrap();
    a.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
    let (mut p, mut n) = (std::ptr::null_mut(), 0);
    MFEnumDeviceSources(&a, &mut p, &mut n)?;
    let mut out = vec![];
    for i in 0..n as usize {
        // Taking each entry also releases it.
        let Some(d) = std::ptr::read(p.add(i)) else { continue };
        let id = text(&d, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK).unwrap_or_default();
        out.push((Camera { id, name: text(&d, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).unwrap_or_else(|| "Camera".into()) }, d));
    }
    if !p.is_null() { CoTaskMemFree(Some(p as _)) }
    Ok(out)
}

pub fn cameras() -> Vec<Camera> {
    let Ok(_s) = Session::new() else { return vec![] };
    unsafe { devices() }.unwrap_or_default().into_iter().map(|d| d.0).collect()
}

pub fn halt() {}

pub fn film(id: &str, mut lens: Lens, stop: &AtomicBool, ready: tokio::sync::oneshot::Sender<()>) -> Result<(), String> {
    let why = |e: windows::core::Error| match e.code() {
        E_ACCESSDENIED => "Windows is blocking the camera. Allow desktop apps under Settings, Privacy, Camera.".to_string(),
        MF_E_HW_MFT_FAILED_START_STREAMING => "Another program is using the camera".into(),
        MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED => "The camera was unplugged".into(),
        _ => format!("The camera stopped: {}", e.message()),
    };
    let _s = Session::new().map_err(why)?;
    let mut ready = Some(ready);
    unsafe {
        let mut list = devices().map_err(why)?;
        if list.is_empty() { return Err("There's no camera here".into()) }
        let at = if id.is_empty() { 0 } else { list.iter().position(|d| d.0.id == id).ok_or("That camera isn't plugged in")? };
        let act = list.swap_remove(at).1;
        drop(list);
        let source: IMFMediaSource = act.ActivateObject().map_err(why)?;
        let r = read(&source, &mut lens, stop, &mut ready).map_err(why);
        let _ = source.Shutdown();
        let _ = act.ShutdownObject();
        r
    }
}

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

unsafe fn read(source: &IMFMediaSource, lens: &mut Lens, stop: &AtomicBool, ready: &mut Option<tokio::sync::oneshot::Sender<()>>) -> windows::core::Result<()> {
    let mut a = None;
    MFCreateAttributes(&mut a, 1)?;
    let a = a.unwrap();
    // Lets Windows decode and convert whatever the camera gives.
    a.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
    let reader = MFCreateSourceReaderFromMediaSource(source, &a)?;
    let pair = |t: &IMFMediaType, k: &GUID| t.GetUINT64(k).map(|v| ((v >> 32) as u32, v as u32)).unwrap_or((0, 1));

    // The mode closest to 720p at 30 a second.
    let mut best: Option<(u32, IMFMediaType)> = None;
    for i in 0.. {
        let Ok(t) = reader.GetNativeMediaType(VIDEO, i) else { break };
        let ((_, h), (n, d)) = (pair(&t, &MF_MT_FRAME_SIZE), pair(&t, &MF_MT_FRAME_RATE));
        let fps = n / d.max(1);
        let score = h.abs_diff(720) + if fps < 24 { 1000 } else { 0 } + fps.abs_diff(30);
        if best.as_ref().is_none_or(|b| score < b.0) { best = Some((score, t)) }
    }
    if let Some((_, t)) = best { reader.SetCurrentMediaType(VIDEO, None, &t)? }
    let want = MFCreateMediaType()?;
    want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    want.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
    reader.SetCurrentMediaType(VIDEO, None, &want)?;
    let size = || -> windows::core::Result<(u32, u32, u32)> {
        let t = reader.GetCurrentMediaType(VIDEO)?;
        let (w, h) = pair(&t, &MF_MT_FRAME_SIZE);
        let s = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(w);
        Ok((w, h, if (s as i32) < w as i32 { w } else { s }))
    };
    let mut dims = size()?;

    while !stop.load(Ordering::Relaxed) {
        let (mut flags, mut sample) = (0u32, None);
        reader.ReadSample(VIDEO, 0, None, Some(&mut flags), None, Some(&mut sample))?;
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 { return Err(MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED.into()) }
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 { dims = size()? }
        let Some(sample) = sample else { continue };
        let buf = sample.ConvertToContiguousBuffer()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0);
        buf.Lock(&mut p, None, Some(&mut n))?;
        // SAFETY: Windows keeps `n` bytes at `p` until Unlock.
        let pic = if p.is_null() { None } else { nv12(std::slice::from_raw_parts(p, n as usize), dims) };
        buf.Unlock()?;
        if let Some(b) = pic {
            if let Some(r) = ready.take() { let _ = r.send(()); }
            lens.send(b, VideoRotation::VideoRotation0);
        }
    }
    Ok(())
}

fn nv12(d: &[u8], (w, h, s): (u32, u32, u32)) -> Option<I420Buffer> {
    let (w, rows) = (w & !1, h as usize);
    let y_len = s as usize * rows;
    if w == 0 || rows < 2 || d.len() < y_len * 3 / 2 { return None }
    let h = h & !1;
    let mut b = I420Buffer::new(w, h);
    let (dy, du, dv) = b.strides();
    let (y, u, v) = b.data_mut();
    yuv_helper::nv12_to_i420(&d[..y_len], s, &d[y_len..], s, y, dy, u, du, v, dv, w as i32, h as i32);
    Some(b)
}

#[cfg(test)]
mod tests {
    /// Build machines have no camera, but this still runs Media Foundation.
    #[test]
    fn lists_cameras() { println!("{:?}", super::cameras()) }
}
