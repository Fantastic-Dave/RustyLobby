//! Added for Rusty Lobby: the microphone, 10 ms at a time, after echo cancelling and gain control.

/// `(channels, how many, samples in each, sample rate)`, in the scale of 16-bit samples. Runs on the audio thread.
pub type Filter = unsafe extern "C" fn(*const *mut f32, usize, usize, i32);

extern "C" {
    fn lobby_set_capture_filter(f: Option<Filter>);
    fn lobby_set_capture_options(echo: bool, gain: bool, noise: bool);
    fn lobby_set_interface(only: bool, name: *const std::ffi::c_char, addresses: *const std::ffi::c_char, android: u64);
    fn lobby_sound_start(echo: bool, gain: bool, noise: bool, mic: Mic, play: Play) -> i32;
    fn lobby_sound_options(echo: bool, gain: bool, noise: bool);
    fn lobby_sound_stop();
    fn lobby_next_volume(v: f64);
}

/// How loud the sound track that this thread switches on or off next should be: 1 is as it comes, 2 is twice that.
pub fn next_volume(v: f32) { unsafe { lobby_next_volume(v.clamp(0.0, 10.0) as f64) } }

/// Keeps calls on one network interface, given with its addresses right now. `None` leaves it to the system.
/// `android` is that system's number for the network.
pub fn set_interface(one: Option<(&str, &[std::net::IpAddr], u64)>) {
    let (name, ips, android) = one.unwrap_or(("", &[], 0));
    let list = format!(",{}", ips.iter().map(|i| format!("{i},")).collect::<String>());
    let c = |s: String| std::ffi::CString::new(s.replace('\0', "")).unwrap_or_default();
    let (n, a) = (c(name.into()), c(list));
    unsafe { lobby_set_interface(one.is_some(), n.as_ptr(), a.as_ptr(), android) }
}

pub fn set(f: Option<Filter>) {
    unsafe { lobby_set_capture_filter(f) }
}

/// 10 ms of mono at 48 kHz: from the microphone, and room for what the speakers should play.
pub type Mic = unsafe extern "C" fn(*const i16, usize);
pub type Play = unsafe extern "C" fn(*mut i16, usize);

/// Runs the microphone and speakers without a call of WebRTC's own. The devices have to be open.
/// Says whether people can be heard, and whether the microphone works.
pub fn sound_start(echo: bool, gain: bool, noise: bool, mic: Mic, play: Play) -> (bool, bool) {
    let r = unsafe { lobby_sound_start(echo, gain, noise, mic, play) };
    (r & 1 != 0, r & 2 != 0)
}
pub fn sound_options(echo: bool, gain: bool, noise: bool) { unsafe { lobby_sound_options(echo, gain, noise) } }
/// Neither function is called again once this returns.
pub fn sound_stop() { unsafe { lobby_sound_stop() } }

/// WebRTC's own processing for microphone tracks made from now on.
pub fn set_options(echo: bool, gain: bool, noise: bool) {
    unsafe { lobby_set_capture_options(echo, gain, noise) }
}

/// Opus, which is inside the call library anyway.
pub mod opus {
    use std::ffi::{c_int, c_void};

    extern "C" {
        fn opus_encoder_create(rate: i32, channels: c_int, application: c_int, error: *mut c_int) -> *mut c_void;
        fn opus_encoder_destroy(e: *mut c_void);
        fn opus_encoder_ctl(e: *mut c_void, request: c_int, ...) -> c_int;
        fn opus_encode(e: *mut c_void, pcm: *const i16, frame: c_int, out: *mut u8, max: i32) -> i32;
        fn opus_decoder_create(rate: i32, channels: c_int, error: *mut c_int) -> *mut c_void;
        fn opus_decoder_destroy(d: *mut c_void);
        fn opus_decode(d: *mut c_void, data: *const u8, len: i32, pcm: *mut i16, frame: c_int, fec: c_int) -> c_int;
        fn opus_packet_get_nb_samples(data: *const u8, len: i32, rate: i32) -> c_int;
    }

    /// Mono at 48 kHz, tuned for speech.
    pub struct Encoder(*mut c_void);
    // SAFETY: the state has no ties to a thread, and `&mut self` keeps it to one at a time.
    unsafe impl Send for Encoder {}

    impl Encoder {
        /// `loss`: how much of 100 is expected to get lost. `effort`: 0 to 10.
        pub fn new(bitrate: i32, loss: i32, effort: i32) -> Option<Encoder> {
            const VOIP: c_int = 2048;
            unsafe {
                let mut err = 0;
                let e = opus_encoder_create(48_000, 1, VOIP, &mut err);
                if e.is_null() || err != 0 { return None }
                // Bit rate, repairs inside later packets, expected loss, effort, and that it's speech.
                for (what, v) in [(4002, bitrate), (4012, 1), (4014, loss), (4010, effort), (4024, 3001)] { opus_encoder_ctl(e, what, v as c_int); }
                Some(Encoder(e))
            }
        }
        /// 10, 20, 40 or 60 ms of sound.
        pub fn encode(&mut self, pcm: &[i16], out: &mut [u8]) -> Option<usize> {
            if !matches!(pcm.len(), 480 | 960 | 1920 | 2880) { return None }
            let n = unsafe { opus_encode(self.0, pcm.as_ptr(), pcm.len() as c_int, out.as_mut_ptr(), out.len().min(4000) as i32) };
            (n > 0).then_some(n as usize)
        }
    }
    impl Drop for Encoder { fn drop(&mut self) { unsafe { opus_encoder_destroy(self.0) } } }

    pub struct Decoder(*mut c_void);
    // SAFETY: as above.
    unsafe impl Send for Decoder {}

    impl Decoder {
        pub fn new() -> Option<Decoder> {
            unsafe {
                let mut err = 0;
                let d = opus_decoder_create(48_000, 1, &mut err);
                (!d.is_null() && err == 0).then_some(Decoder(d))
            }
        }
        /// Fills `pcm`, or part of it, and says how much. Without a packet it makes up something close to what
        /// came before. `repair` takes the copy of the packet before this one instead; `pcm` has to be that one's length.
        pub fn decode(&mut self, packet: Option<&[u8]>, repair: bool, pcm: &mut [i16]) -> Option<usize> {
            let (p, n) = packet.map_or((std::ptr::null(), 0), |p| (p.as_ptr(), p.len() as i32));
            if packet.is_some() && n == 0 { return None }
            let n = unsafe { opus_decode(self.0, p, n, pcm.as_mut_ptr(), pcm.len() as c_int, repair as c_int) };
            (n > 0).then_some(n as usize)
        }
    }
    impl Drop for Decoder { fn drop(&mut self) { unsafe { opus_decoder_destroy(self.0) } } }

    /// How many samples at 48 kHz a packet holds. `None` when it isn't Opus.
    pub fn length(packet: &[u8]) -> Option<usize> {
        if packet.is_empty() || packet.len() > 8000 { return None }
        let n = unsafe { opus_packet_get_nb_samples(packet.as_ptr(), packet.len() as i32, 48_000) };
        (n > 0 && n <= 5760).then_some(n as usize)
    }
}
