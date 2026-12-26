//! Added for Rusty Lobby: the microphone, 10 ms at a time, after echo cancelling and gain control.

/// `(channels, how many, samples in each, sample rate)`, in the scale of 16-bit samples. Runs on the audio thread.
pub type Filter = unsafe extern "C" fn(*const *mut f32, usize, usize, i32);

extern "C" {
    fn lobby_set_capture_filter(f: Option<Filter>);
    fn lobby_set_capture_options(echo: bool, gain: bool, noise: bool);
}

pub fn set(f: Option<Filter>) {
    unsafe { lobby_set_capture_filter(f) }
}

/// WebRTC's own processing for microphone tracks made from now on.
pub fn set_options(echo: bool, gain: bool, noise: bool) {
    unsafe { lobby_set_capture_options(echo, gain, noise) }
}
