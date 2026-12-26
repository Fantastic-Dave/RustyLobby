//! Video4Linux2, straight through the kernel's interface.

use super::{Camera, Lens};
use livekit::webrtc::{native::yuv_helper, video_frame::{I420Buffer, VideoRotation}};
use std::{ffi::CStr, fs::File, io, os::{fd::AsRawFd, unix::fs::OpenOptionsExt}, sync::atomic::{AtomicBool, Ordering}};

/// One of the kernel's structs, addressed by byte offset. All fields used here are 32 bits.
struct Arg<const N: usize>([u64; N]);

impl<const N: usize> Arg<N> {
    fn new(fields: &[(usize, u32)]) -> Self {
        let mut a = Arg([0; N]);
        for (at, v) in fields { a.put(*at, *v) }
        a
    }
    fn put(&mut self, at: usize, v: u32) {
        let (w, s) = (at / 8, at % 8 * 8);
        self.0[w] = self.0[w] & !(0xffff_ffff << s) | (v as u64) << s;
    }
    fn get(&self, at: usize) -> u32 { (self.0[at / 8] >> (at % 8 * 8)) as u32 }
    fn text(&self, at: usize, len: usize) -> String {
        let b: Vec<u8> = self.0.iter().flat_map(|w| w.to_ne_bytes()).skip(at).take(len).chain([0]).collect();
        CStr::from_bytes_until_nul(&b).map(|s| s.to_string_lossy().trim().to_string()).unwrap_or_default()
    }
    fn call(&mut self, f: &File, request: u32) -> io::Result<()> {
        loop {
            // SAFETY: the request number carries the struct's size, and every `N` here is at least that.
            if unsafe { libc::ioctl(f.as_raw_fd(), request as _, self.0.as_mut_ptr()) } == 0 { return Ok(()) }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted { return Err(e) }
        }
    }
}

const QUERYCAP: u32 = 0x8068_5600;
const ENUM_FMT: u32 = 0xc040_5602;
const S_FMT: u32 = 0xc0d0_5605;
const REQBUFS: u32 = 0xc014_5608;
const QUERYBUF: u32 = 0xc058_5609;
const QBUF: u32 = 0xc058_560f;
const DQBUF: u32 = 0xc058_5611;
const STREAMON: u32 = 0x4004_5612;
const STREAMOFF: u32 = 0x4004_5613;
const S_PARM: u32 = 0xc0cc_5616;
const CAPTURE: u32 = 1;
const MMAP: u32 = 1;

const fn code(s: &[u8; 4]) -> u32 { u32::from_le_bytes(*s) }
const MJPG: u32 = code(b"MJPG");
const YUYV: u32 = code(b"YUYV");
const NV12: u32 = code(b"NV12");
const YU12: u32 = code(b"YU12");

fn open(path: &str) -> io::Result<File> {
    File::options().read(true).write(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(path)
}

/// Best first. Raw video at 720p is too much for USB 2, so it's only asked for compressed or in planes.
const FORMATS: [(u32, u32, u32); 4] = [(MJPG, 1280, 720), (NV12, 1280, 720), (YU12, 1280, 720), (YUYV, 640, 480)];

fn pick(f: &File) -> Option<(u32, u32, u32)> {
    let mut have = vec![];
    for i in 0..64 {
        let mut d = Arg::<8>::new(&[(0, i), (4, CAPTURE)]);
        if d.call(f, ENUM_FMT).is_err() { break }
        have.push(d.get(44));
    }
    FORMATS.into_iter().find(|p| have.contains(&p.0))
}

pub fn cameras() -> Vec<Camera> {
    let mut nodes: Vec<(u32, String)> = std::fs::read_dir("/dev").into_iter().flatten().flatten()
        .filter_map(|e| { let n = e.file_name().into_string().ok()?; Some((n.strip_prefix("video")?.parse().ok()?, format!("/dev/{n}"))) }).collect();
    nodes.sort();
    nodes.into_iter().filter_map(|(_, path)| {
        let f = open(&path).ok()?;
        let mut c = Arg::<13>::new(&[]);
        c.call(&f, QUERYCAP).ok()?;
        // Many cameras add a second node that only gives metadata.
        let caps = if c.get(84) >> 31 == 1 { c.get(88) } else { c.get(84) };
        if caps & CAPTURE == 0 || caps & 0x0400_0000 == 0 { return None }
        pick(&f)?;
        Some(Camera { name: c.text(16, 32), id: path })
    }).collect()
}

struct Map(*mut libc::c_void, usize);
impl Drop for Map { fn drop(&mut self) { unsafe { libc::munmap(self.0, self.1); } } }

pub fn halt() {}

pub fn film(id: &str, lens: Lens, stop: &AtomicBool, ready: tokio::sync::oneshot::Sender<()>) -> Result<(), String> { film_as(id, lens, stop, ready, None) }

fn film_as(id: &str, mut lens: Lens, stop: &AtomicBool, ready: tokio::sync::oneshot::Sender<()>, force: Option<(u32, u32, u32)>) -> Result<(), String> {
    let id = if id.is_empty() { cameras().first().map(|c| c.id.clone()).ok_or("There's no camera here")? } else { id.to_string() };
    let f = open(&id).map_err(|e| match e.kind() {
        io::ErrorKind::PermissionDenied => "Your user isn't allowed to use the camera. On most systems that needs the \"video\" group.".into(),
        io::ErrorKind::NotFound => "That camera isn't plugged in".to_string(),
        _ => format!("Couldn't open the camera: {e}"),
    })?;
    let busy = |e: io::Error| if e.raw_os_error() == Some(libc::EBUSY) { "Another program is using the camera".to_string() } else { format!("Couldn't start the camera: {e}") };
    let (format, w, h) = force.or_else(|| pick(&f)).ok_or("That camera has no picture format this app can read")?;
    let mut fmt = Arg::<26>::new(&[(0, CAPTURE), (8, w), (12, h), (16, format), (20, 1)]);
    fmt.call(&f, S_FMT).map_err(busy)?;
    let (w, h, format, stride) = (fmt.get(8) & !1, fmt.get(12) & !1, fmt.get(16), fmt.get(24));
    if w == 0 || h == 0 || w > 8192 || h > 8192 { return Err("The camera gave an odd picture size".into()) }
    // 30 pictures a second. Cameras that can't do that keep their own rate.
    let _ = Arg::<26>::new(&[(0, CAPTURE), (12, 1), (16, 30)]).call(&f, S_PARM);
    let mut req = Arg::<3>::new(&[(0, 4), (4, CAPTURE), (8, MMAP)]);
    req.call(&f, REQBUFS).map_err(busy)?;
    let mut maps = vec![];
    for i in 0..req.get(0) {
        let mut b = Arg::<11>::new(&[(0, i), (4, CAPTURE), (60, MMAP)]);
        b.call(&f, QUERYBUF).map_err(busy)?;
        let len = b.get(72) as usize;
        // SAFETY: the driver gave this offset and length for this file.
        let p = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, f.as_raw_fd(), b.get(64) as _) };
        if p == libc::MAP_FAILED { return Err(busy(io::Error::last_os_error())) }
        maps.push(Map(p, len));
        b.call(&f, QBUF).map_err(busy)?;
    }
    let mut kind = Arg::<1>::new(&[(0, CAPTURE)]);
    kind.call(&f, STREAMON).map_err(busy)?;
    let mut ready = Some(ready);
    let mut waited = 0;
    let r = loop {
        if stop.load(Ordering::Relaxed) { break Ok(()) }
        let mut p = libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut p, 1, 250) } == 0 {
            waited += 1;
            if waited > 20 { break Err("The camera stopped sending pictures".into()) }
            continue;
        }
        let mut b = Arg::<11>::new(&[(4, CAPTURE), (60, MMAP)]);
        match b.call(&f, DQBUF) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => break Err(if e.raw_os_error() == Some(libc::ENODEV) { "The camera was unplugged".into() } else { format!("The camera stopped: {e}") }),
            Ok(()) => {}
        }
        waited = 0;
        let Some(m) = maps.get(b.get(0) as usize) else { break Err("The camera driver misbehaved".into()) };
        // SAFETY: the buffer is ours until it's queued again, and `used` is kept within it.
        let data = unsafe { std::slice::from_raw_parts(m.0 as *const u8, (b.get(8) as usize).min(m.1)) };
        // Damaged frames are common while a USB camera starts, so they're skipped.
        if let Some(pic) = to_i420(data, format, w, h, stride) {
            if let Some(r) = ready.take() { let _ = r.send(()); }
            lens.send(pic, VideoRotation::VideoRotation0)
        }
        if let Err(e) = b.call(&f, QBUF) { break Err(format!("The camera stopped: {e}")) }
    };
    let _ = kind.call(&f, STREAMOFF);
    r
}

fn to_i420(d: &[u8], format: u32, w: u32, h: u32, stride: u32) -> Option<I420Buffer> {
    let (wu, hu, s) = (w as usize, h as usize, stride as usize);
    match format {
        MJPG => jpeg(d),
        NV12 | YU12 => {
            let s = s.max(wu);
            if d.len() < s * hu * 3 / 2 { return None }
            let mut b = I420Buffer::new(w, h);
            let (dy, du, dv) = b.strides();
            let (y, u, v) = b.data_mut();
            if format == NV12 {
                yuv_helper::nv12_to_i420(&d[..s * hu], s as u32, &d[s * hu..], s as u32, y, dy, u, du, v, dv, w as i32, h as i32);
            } else {
                let (cs, cl) = (s / 2, s / 2 * hu / 2);
                plane(&d[..s * hu], s, y, dy as usize, wu);
                plane(&d[s * hu..][..cl], cs, u, du as usize, wu / 2);
                plane(&d[s * hu + cl..][..cl], cs, v, dv as usize, wu / 2);
            }
            Some(b)
        }
        YUYV => {
            let s = s.max(wu * 2);
            if d.len() < s * hu { return None }
            let mut b = I420Buffer::new(w, h);
            let (dy, du, dv) = b.strides();
            let (y, u, v) = b.data_mut();
            for (r, (row, out)) in d.chunks_exact(s).zip(y.chunks_exact_mut(dy as usize)).enumerate().take(hu) {
                for (o, p) in out[..wu].iter_mut().zip(row.chunks_exact(2)) { *o = p[0] }
                // Half the colour rows are dropped: that's what the encoder keeps anyway.
                if r % 2 == 0 {
                    let (u, v) = (&mut u[r / 2 * du as usize..], &mut v[r / 2 * dv as usize..]);
                    for ((u, v), p) in u.iter_mut().zip(v).zip(row[..wu * 2].chunks_exact(4)) { *u = p[1]; *v = p[3] }
                }
            }
            Some(b)
        }
        _ => None,
    }
}

fn plane(src: &[u8], s: usize, dst: &mut [u8], d: usize, w: usize) {
    for (a, b) in src.chunks_exact(s).zip(dst.chunks_exact_mut(d)) { b[..w].copy_from_slice(&a[..w]) }
}

fn jpeg(d: &[u8]) -> Option<I420Buffer> {
    use zune_jpeg::{zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions}, JpegDecoder};
    let o = DecoderOptions::default().set_max_width(4096).set_max_height(4096).jpeg_set_out_colorspace(ColorSpace::YCbCr);
    let mut j = JpegDecoder::new_with_options(ZCursor::new(d), o);
    let px = j.decode().ok()?;
    let (w, h) = j.dimensions()?;
    let (we, he) = (w & !1, h & !1);
    if we == 0 || he == 0 || px.len() < w * h * 3 { return None }
    let mut b = I420Buffer::new(we as u32, he as u32);
    let (dy, du, dv) = b.strides();
    let (y, u, v) = b.data_mut();
    for (r, row) in px.chunks_exact(w * 3).enumerate().take(he) {
        for (o, p) in y[r * dy as usize..][..we].iter_mut().zip(row.chunks_exact(3)) { *o = squeeze(p[0], 219) }
        if r % 2 == 0 {
            let (u, v) = (&mut u[r / 2 * du as usize..], &mut v[r / 2 * dv as usize..]);
            for ((u, v), p) in u.iter_mut().zip(v).zip(row[..we * 3].chunks_exact(6)) { *u = squeeze(p[1], 224); *v = squeeze(p[2], 224) }
        }
    }
    Some(b)
}

/// JPEG uses all 256 levels, video keeps some spare at both ends.
fn squeeze(v: u8, range: u32) -> u8 { (16 + (v as u32 * range + 127) / 255) as u8 }

#[cfg(test)]
mod tests {
    use super::*;
    use livekit::webrtc::video_frame::VideoBuffer;

    #[test]
    fn struct_fields() {
        let mut a = Arg::<2>::new(&[(0, 1), (4, 2), (12, 0xffff_fffe)]);
        assert_eq!((a.get(0), a.get(4), a.get(8), a.get(12)), (1, 2, 0, 0xffff_fffe));
        a.put(4, 9);
        assert_eq!((a.get(0), a.get(4)), (1, 9));
        // The sizes inside the request numbers.
        for (r, n) in [(QUERYCAP, 13), (ENUM_FMT, 8), (S_FMT, 26), (REQBUFS, 3), (QUERYBUF, 11), (QBUF, 11), (DQBUF, 11), (S_PARM, 26)] { assert!((r >> 16 & 0x3fff) as usize <= n * 8) }
    }

    #[test]
    fn packed_pictures() {
        let row = [10, 100, 20, 200].repeat(4);
        let b = to_i420(&row.repeat(2), YUYV, 8, 2, 16).unwrap();
        let (y, u, v) = b.data();
        assert_eq!((&y[..4], u[0], v[3]), (&[10, 20, 10, 20][..], 100, 200));
        assert!(to_i420(&row, YUYV, 8, 2, 16).is_none(), "a short frame must be refused");
        assert!(to_i420(b"not a jpeg", MJPG, 8, 2, 0).is_none());
    }

    #[test]
    fn jpegs() {
        // The second has no Huffman tables. Webcams leave them out, because they're always the standard ones.
        for (n, d) in [("full", &include_bytes!("../../tests/data/full.jpg")[..]), ("webcam", include_bytes!("../../tests/data/webcam.jpg"))] {
            let b = to_i420(d, MJPG, 0, 0, 0).unwrap_or_else(|| panic!("{n}"));
            assert_eq!((b.width(), b.height()), (64, 32));
            let ((y, u, v), (sy, su, _)) = (b.data(), b.strides());
            let at = |x: usize| (y[8 * sy as usize + x], u[4 * su as usize + x / 2], v[4 * su as usize + x / 2]);
            let near = |a: (u8, u8, u8), b: (u8, u8, u8)| a.0.abs_diff(b.0) < 6 && a.1.abs_diff(b.1) < 6 && a.2.abs_diff(b.2) < 6;
            // Red, then blue, in the limited range video uses.
            assert!(near(at(10), (85, 103, 203)) && near(at(54), (58, 203, 111)), "{n}: {:?} {:?}", at(10), at(54));
        }
    }

    /// Needs a camera, or `modprobe vivid`, whose test picture comes in every format but JPEG.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn films() {
        let c = cameras();
        println!("{c:?}");
        for f in [None, Some(FORMATS[1]), Some(FORMATS[2]), Some(FORMATS[3])] {
            let (ready, open) = tokio::sync::oneshot::channel();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let stop = std::sync::Arc::new(AtomicBool::new(false));
            let (s, id) = (stop.clone(), c[0].id.clone());
            let source = livekit::webrtc::video_source::native::NativeVideoSource::new(livekit::webrtc::video_source::VideoResolution { width: 1280, height: 720 }, false);
            let lens = Lens { source, tx, preview: std::sync::Arc::new(AtomicBool::new(true)), shown: std::time::Instant::now(), max_pixels: 0 };
            let t = std::thread::spawn(move || film_as(&id, lens, &s, ready, f));
            let r = open.await;
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            stop.store(true, Ordering::Relaxed);
            t.join().unwrap().unwrap();
            r.unwrap();
            let (mut n, mut last) = (0, None);
            while let Ok(crate::Event::Frame(_, _, f)) = rx.try_recv() { n += 1; last = Some(f) }
            let l = last.unwrap();
            // The eight bars across the top, mirrored: black first, white last.
            let bars: Vec<[u8; 3]> = (0..8).map(|i| { let p = ((l.height / 3 * l.width + (i * 2 + 1) * l.width / 16) * 4) as usize; [l.rgba[p], l.rgba[p + 1], l.rgba[p + 2]] }).collect();
            println!("{f:?}: {n} pictures of {}x{}, {bars:?}", l.width, l.height);
            assert!(n > 5);
        }
    }
}
