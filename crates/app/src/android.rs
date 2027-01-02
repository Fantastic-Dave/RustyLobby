//! Android's side: the Java in `android/` owns system dialogs, the call service and screen capture,
//! and this file is the bridge to it.

use crate::app::{self, App};
use jni::{objects::{GlobalRef, JByteArray, JByteBuffer, JClass, JObject, JLongArray, JObjectArray, JShortArray, JString, JValue}, sys::{jboolean, jint}, JNIEnv, JavaVM};
use rl_core::FilePart;
use std::{cell::RefCell, path::PathBuf, sync::{atomic::{AtomicBool, Ordering}, OnceLock}};

static VM: OnceLock<JavaVM> = OnceLock::new();
static ACTIVITY: std::sync::Mutex<Option<GlobalRef>> = std::sync::Mutex::new(None);
/// The service that runs without a window.
static SERVICE: std::sync::Mutex<Option<GlobalRef>> = std::sync::Mutex::new(None);
static DATA: OnceLock<PathBuf> = OnceLock::new();
static STAY: AtomicBool = AtomicBool::new(false);
/// The app itself stays connected in the background, so it does the notifying too.
static HELD: AtomicBool = AtomicBool::new(false);
static VISIBLE: AtomicBool = AtomicBool::new(true);

type Then = Box<dyn FnOnce(&mut App, bool)>;
type Finger = Box<dyn FnOnce(&mut App, Result<zeroize::Zeroizing<Vec<u8>>, String>)>;
thread_local! {
    static FINGER: RefCell<Option<Finger>> = const { RefCell::new(None) };
    static MIC: RefCell<Option<Then>> = const { RefCell::new(None) };
    static CAMERA: RefCell<Option<Then>> = const { RefCell::new(None) };
    static SHARE: RefCell<Option<Then>> = const { RefCell::new(None) };
}

#[no_mangle]
fn android_main(a: slint::android::AndroidApp) {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("RustyLobby"));
    let _ = DATA.set(a.internal_data_path().unwrap_or_default());
    if let Err(e) = slint::android::init(a) { return log::error!("no window: {e}") }
    if let Err(e) = app::run() { log::error!("{e}") }
}

fn call(f: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<()>) {
    let on = ACTIVITY.lock().unwrap().clone().or_else(|| SERVICE.lock().unwrap().clone());
    let (Some(vm), Some(act)) = (VM.get(), on) else { return };
    let Ok(mut env) = vm.attach_current_thread_permanently() else { return };
    let r = env.with_local_frame(16, |env| f(env, act.as_obj()));
    if let Err(e) = r {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
        log::error!("java: {e}");
    }
}

fn simple(name: &str) {
    call(|e, a| e.call_method(a, name, "()V", &[]).map(drop));
}

fn text(name: &str, s: &[&str]) {
    call(|e, a| {
        let v: Vec<JString> = s.iter().map(|s| e.new_string(s)).collect::<Result<_, _>>()?;
        let args: Vec<JValue> = v.iter().map(|s| JValue::Object(s)).collect();
        e.call_method(a, name, format!("({})V", "Ljava/lang/String;".repeat(s.len())), &args).map(drop)
    });
}

pub fn data_dir() -> PathBuf { DATA.get().cloned().unwrap_or_default() }
pub fn open_url(u: &str) { text("openUrl", &[u]) }
pub fn copy(t: &str) { text("copy", &[t]) }
/// The background service does this while it's on and the window isn't.
pub fn notify(t: &str, b: &str, at: &str) { if !visible() && (!STAY.load(Ordering::Relaxed) || HELD.load(Ordering::Relaxed)) { text("notifyMessage", &[t, b, at]) } }
/// Only from the picker so far.
pub fn paste() -> bool { false }
pub fn pick_files() { simple("pickFiles") }
pub fn call_started(_: &str) { simple("callStarted") }
pub fn call_ended() { simple("callEnded") }
/// Plays the filter comparison where calls play, without starting one.
pub fn loudspeaker(on: bool) { call(|e, a| e.call_method(a, "loudspeaker", "(Z)V", &[JValue::Bool(on as jboolean)]).map(drop)) }
pub fn share_stopped() { simple("stopShare") }
pub fn background() { simple("toBackground") }
pub fn visible() -> bool { VISIBLE.load(Ordering::Relaxed) }

/// From a notification that started the app, before there was anything to tell.
static OPEN: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
fn open_tapped(a: &mut App) { if let Some(at) = OPEN.lock().unwrap().take() { a.open_address(&at) } }

#[no_mangle]
extern "system" fn Java_app_rustylobby_MainActivity_nativeOpen(mut env: JNIEnv, _: JClass, at: JString) {
    if let Ok(s) = env.get_string(&at) { *OPEN.lock().unwrap() = Some(s.into()) }
    app::post(open_tapped);
}

pub fn ready(_: &crate::App) { app::later(|a| { a.apply_stay(); open_tapped(a) }) }
pub fn run(ui: &crate::App) -> Result<(), slint::PlatformError> { slint::ComponentHandle::run(ui) }
pub fn stay(on: bool) {
    STAY.store(on, Ordering::Relaxed);
    call(|e, a| e.call_method(a, "stay", "(Z)V", &[JValue::Bool(on as jboolean)]).map(drop))
}
pub fn hold(on: bool) {
    if HELD.swap(on, Ordering::Relaxed) != on { call(|e, a| e.call_method(a, "hold", "(Z)V", &[JValue::Bool(on as jboolean)]).map(drop)) }
}
/// Other apps can't look into this one's folders, so they get a copy.
pub fn show_files(dir: &std::path::Path, name: &str) {
    let z = match crate::zip::folder(dir) {
        Ok(z) if z.is_empty() => return app::later(|a| a.toast("There's nothing in it yet")),
        Ok(z) => z,
        Err(e) => return app::later(move |a| a.toast(&e.to_string())),
    };
    save_file(name, "application/zip", z)
}
pub fn save_file(name: &str, mime: &str, data: Vec<u8>) {
    app::later(|a| a.picking = true);
    call(|e, a| {
        let (n, m, d) = (e.new_string(name)?, e.new_string(mime)?, e.byte_array_from_slice(&data)?);
        e.call_method(a, "saveFile", "(Ljava/lang/String;Ljava/lang/String;[B)V", &[JValue::Object(&n), JValue::Object(&m), JValue::Object(&d)]).map(drop)
    })
}
/// 0: no way to lock the app here. 1: only with the phone's screen lock. 2: with a fingerprint or face too.
pub fn finger_state() -> i32 {
    let mut n = 0;
    call(|e, a| { n = e.call_method(a, "fingerState", "()I", &[])?.i()?; Ok(()) });
    n
}
/// Shows Android's own fingerprint prompt, then wraps `data` (`lock`) or unwraps it. An empty error means cancelled.
pub fn finger(data: &[u8], lock: bool, then: impl FnOnce(&mut App, Result<zeroize::Zeroizing<Vec<u8>>, String>) + 'static) {
    FINGER.with_borrow_mut(|f| *f = Some(Box::new(then)));
    call(|e, a| {
        let d = e.byte_array_from_slice(data)?;
        e.call_method(a, "finger", "([BZ)V", &[JValue::Object(&d), JValue::Bool(lock as jboolean)]).map(drop)
    })
}
/// For the background service, while a lock keeps it from opening the sign-ins itself. Empty when there's none.
pub fn stay_key(k: &[u8]) {
    call(|e, a| { let d = e.byte_array_from_slice(k)?; e.call_method(a, "stayKey", "([B)V", &[JValue::Object(&d)]).map(drop) })
}
pub fn hide_recents(on: bool) { call(|e, a| e.call_method(a, "hideRecents", "(Z)V", &[JValue::Bool(on as jboolean)]).map(drop)) }
pub fn allow_battery() { simple("allowBattery") }
pub fn camera_stopped() { simple("stopCamera") }

pub fn before_camera(id: &str, then: impl FnOnce(&mut App, bool) + 'static) {
    CAMERA.with_borrow_mut(|m| *m = Some(Box::new(then)));
    let front = id != "back";
    call(|e, a| e.call_method(a, "startCamera", "(Z)V", &[JValue::Bool(front as jboolean)]).map(drop));
}

pub fn with_mic(then: impl FnOnce(&mut App, bool) + 'static) {
    MIC.with_borrow_mut(|m| *m = Some(Box::new(then)));
    simple("askMic");
}

pub fn before_share(then: impl FnOnce(&mut App, bool) + 'static) {
    SHARE.with_borrow_mut(|m| *m = Some(Box::new(then)));
    app::later(|a| {
        let s = &a.store.data;
        let (h, fps, audio) = (s.share_height as jint, s.share_fps as jint, s.share_audio as jboolean);
        call(move |e, act| e.call_method(act, "startShare", "(IIZ)V", &[JValue::Int(h), JValue::Int(fps), JValue::Bool(audio)]).map(drop));
    });
}

/// From `onCreate`, on Java's main thread: WebRTC can only find its Java classes from there.
#[no_mangle]
extern "system" fn Java_app_rustylobby_MainActivity_nativeInit(env: JNIEnv, act: JObject, context: JObject) {
    let Ok(vm) = env.get_java_vm() else { return };
    if !livekit::webrtc::android::initialize_android_context(&vm, &context) { log::error!("voice isn't available on this phone") }
    // A new activity replaces the old one after rotation or a restart.
    *ACTIVITY.lock().unwrap() = env.new_global_ref(act).ok();
    let _ = VM.set(vm);
}

#[no_mangle]
extern "system" fn Java_app_rustylobby_MainActivity_nativeVisible(_: JNIEnv, _: JClass, on: jboolean) {
    VISIBLE.store(on != 0, Ordering::Relaxed);
    app::post(move |a| if on != 0 { a.came_back() } else { a.went_away() });
}

/// In both processes: the networks there are now, each with its addresses.
#[no_mangle]
extern "system" fn Java_app_rustylobby_Networks_nativeNetworks(mut env: JNIEnv, _: JClass, names: JObjectArray, ips: JObjectArray, handles: JLongArray, proxy: JString) {
    let n = env.get_array_length(&names).unwrap_or(0);
    let mut h = vec![0i64; n.max(0) as usize];
    if env.get_long_array_region(&handles, 0, &mut h).is_err() { return }
    let mut get = |a: &JObjectArray, i| { let s = JString::from(env.get_object_array_element(a, i).ok()?); let t = env.get_string(&s).ok().map(String::from); let _ = env.delete_local_ref(s); t };
    let list = (0..n).filter_map(|i| Some(rl_core::net::Interface { name: get(&names, i)?, ips: get(&ips, i)?.split(' ').filter_map(|x| x.split('%').next()?.parse().ok()).collect(), handle: h[i as usize] as u64 })).collect();
    let proxy = env.get_string(&proxy).map(String::from).unwrap_or_default();
    rl_core::net::set_android(list, proxy);
    crate::network::proxy_changed()
}

/// The window left the screen, and isn't just behind a dialog.
#[no_mangle]
extern "system" fn Java_app_rustylobby_MainActivity_nativeGone(_: JNIEnv, _: JClass) { app::post(|a| a.cover()) }

#[no_mangle]
extern "system" fn Java_app_rustylobby_MainActivity_nativeFinger(mut env: JNIEnv, _: JClass, out: JByteArray, why: JString) {
    let r = if out.is_null() { Err(env.get_string(&why).map(String::from).unwrap_or_default()) } else { env.convert_byte_array(&out).map(Into::into).map_err(|e| e.to_string()) };
    app::post(move |a| if let Some(f) = FINGER.with_borrow_mut(Option::take) { f(a, r) });
}

#[no_mangle]
extern "system" fn Java_app_rustylobby_MainActivity_nativeMic(_: JNIEnv, _: JClass, ok: jboolean) {
    app::post(move |a| if let Some(f) = MIC.with_borrow_mut(Option::take) { f(a, ok != 0) });
}

#[no_mangle]
extern "system" fn Java_app_rustylobby_MainActivity_nativeCamera(_: JNIEnv, _: JClass, ok: jboolean) {
    app::post(move |a| if let Some(f) = CAMERA.with_borrow_mut(Option::take) { f(a, ok != 0) });
}

#[no_mangle]
extern "system" fn Java_app_rustylobby_CameraFeed_nativeLost(mut env: JNIEnv, _: JClass, m: JString) {
    if let Ok(m) = env.get_string(&m).map(String::from) { rl_voice::android_lost(m) }
}

#[allow(clippy::too_many_arguments)]
#[no_mangle]
extern "system" fn Java_app_rustylobby_CameraFeed_nativePicture(env: JNIEnv, _: JClass, y: JByteBuffer, u: JByteBuffer, v: JByteBuffer, ys: jint, cs: jint, step: jint, w: jint, h: jint, turn: jint) {
    let plane = |b: &JByteBuffer| {
        let (p, n) = (env.get_direct_buffer_address(b).ok()?, env.get_direct_buffer_capacity(b).ok()?);
        // SAFETY: Java holds the picture open until this returns, and `n` is its real size.
        (!p.is_null()).then(|| unsafe { std::slice::from_raw_parts(p as *const u8, n) })
    };
    let (Some(y), Some(u), Some(v)) = (plane(&y), plane(&u), plane(&v)) else { return };
    if [ys, cs, step, w, h].iter().any(|n| *n <= 0) { return }
    rl_voice::android_frame(y, u, v, ys as usize, cs as usize, step as usize, w as u32, h as u32, turn)
}

/// In the background service's own process: sign in and show notifications from here.
#[no_mangle]
extern "system" fn Java_app_rustylobby_StayService_nativeWatch(mut env: JNIEnv, service: JObject, dir: JString, key: JByteArray) -> jint {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("RustyLobby"));
    if let Ok(vm) = env.get_java_vm() { let _ = VM.set(vm); }
    *SERVICE.lock().unwrap() = env.new_global_ref(service).ok();
    let Ok(dir) = env.get_string(&dir).map(String::from) else { return 0 };
    let key = if key.is_null() { None } else { env.convert_byte_array(&key).ok().map(zeroize::Zeroizing::new) };
    match crate::watch::start(&PathBuf::from(dir), &Keys, key.as_ref().map(|k| k.as_slice()), |t, b, at| text("notifyMessage", &[t, b, at])) {
        crate::watch::Watch::Nothing => 0,
        crate::watch::Watch::Running => 1,
        crate::watch::Watch::Locked => 2,
    }
}

#[no_mangle]
extern "system" fn Java_app_rustylobby_StayService_nativeUnwatch(_: JNIEnv, _: JClass) {
    crate::watch::stop();
    *SERVICE.lock().unwrap() = None;
}

#[no_mangle]
extern "system" fn Java_app_rustylobby_MainActivity_nativeShare(_: JNIEnv, _: JClass, ok: jboolean) {
    app::post(move |a| if let Some(f) = SHARE.with_borrow_mut(Option::take) { f(a, ok != 0) });
}

#[no_mangle]
extern "system" fn Java_app_rustylobby_MainActivity_nativeFile(mut env: JNIEnv, _: JClass, name: JString, mime: JString, data: JByteArray) {
    let (Ok(name), Ok(mime), Ok(data)) = (env.get_string(&name).map(String::from), env.get_string(&mime).map(String::from), env.convert_byte_array(&data)) else { return };
    app::post(move |a| a.add_files(vec![FilePart { name, mime, data: data.into(), ..Default::default() }]));
}

#[no_mangle]
extern "system" fn Java_app_rustylobby_MainActivity_nativeProblem(mut env: JNIEnv, _: JClass, m: JString) {
    if let Ok(m) = env.get_string(&m).map(String::from) { app::post(move |a| a.toast(&m)) }
}

#[no_mangle]
extern "system" fn Java_app_rustylobby_CallService_nativeFrame(env: JNIEnv, _: JClass, buf: JByteBuffer, stride: jint, w: jint, h: jint) {
    let (Ok(p), Ok(n)) = (env.get_direct_buffer_address(&buf), env.get_direct_buffer_capacity(&buf)) else { return };
    if p.is_null() || stride <= 0 || w <= 0 || h <= 0 { return }
    // SAFETY: Java holds the image open until this returns, and `n` is its real size.
    let data = unsafe { std::slice::from_raw_parts(p, n) };
    rl_voice::android::video(data, stride as u32, w as u32, h as u32);
}

#[no_mangle]
extern "system" fn Java_app_rustylobby_CallService_nativeAudio(env: JNIEnv, _: JClass, data: JShortArray, n: jint) {
    let mut v = vec![0i16; n.max(0) as usize];
    if env.get_short_array_region(&data, 0, &mut v).is_ok() { rl_voice::android::audio(&v) }
}

#[no_mangle]
extern "system" fn Java_app_rustylobby_CallService_nativeShareEnded(_: JNIEnv, _: JClass) {
    rl_voice::android::ended();
}

#[no_mangle]
extern "system" fn Java_app_rustylobby_CallService_nativeHangUp(_: JNIEnv, _: JClass) {
    app::post(|a| a.end_call());
}

/// Android's Keystore: the key that opens the vault is made in secure hardware and can't leave it.
pub struct Keys;

fn keystore(name: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Err("Android's key storage didn't answer".to_string());
    call(|e, a| {
        let arg = e.byte_array_from_slice(data)?;
        let r = e.call_method(a, name, "([B)[B", &[JValue::Object(&arg)])?.l()?;
        if !r.is_null() { out = Ok(e.convert_byte_array(JByteArray::from(r))?) }
        Ok(())
    });
    out
}

impl rl_core::vault::KeyStore for Keys {
    fn seal(&self, key: &[u8]) -> Result<Vec<u8>, String> { keystore("seal", key) }
    fn open(&self, sealed: &[u8]) -> Result<zeroize::Zeroizing<Vec<u8>>, String> { keystore("unseal", sealed).map(Into::into) }
}
