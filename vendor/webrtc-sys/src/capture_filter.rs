//! Added for Rusty Lobby: the microphone, 10 ms at a time, after echo cancelling and gain control.

/// `(channels, how many, samples in each, sample rate)`, in the scale of 16-bit samples. Runs on the audio thread.
pub type Filter = unsafe extern "C" fn(*const *mut f32, usize, usize, i32);

extern "C" {
    fn lobby_set_capture_filter(f: Option<Filter>);
    fn lobby_set_capture_options(echo: bool, gain: bool, noise: bool);
    fn lobby_set_interface(only: bool, name: *const std::ffi::c_char, addresses: *const std::ffi::c_char, android: u64);
}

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

/// WebRTC's own processing for microphone tracks made from now on.
pub fn set_options(echo: bool, gain: bool, noise: bool) {
    unsafe { lobby_set_capture_options(echo, gain, noise) }
}
