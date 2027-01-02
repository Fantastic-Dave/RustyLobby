//! When the microphone is heard, and how loud everyone else is.

use crate::{app::{post, rt, App, MenuFn}, platform, MixItem};
use rl_core::{notice::place, settings::Key, Id};
use rl_voice::{Check, CheckEvent, Feed, Options};
use slint::{ModelRc, VecModel};
use std::time::Duration;

/// A key that's being chosen, and for what.
pub struct Choosing { talk: bool, _watch: Option<Watch> }

#[cfg(not(target_os = "android"))]
use crate::keys;
#[cfg(not(target_os = "android"))]
pub use crate::keys::Watch;
#[cfg(target_os = "android")]
pub struct Watch;
#[cfg(target_os = "android")]
mod keys {
    pub type Act = Box<dyn Fn(bool) + Send>;
    pub fn everywhere() -> bool { false }
    pub fn watch(_: Vec<(u32, Act)>) -> Option<super::Watch> { None }
    pub fn next(_: impl FnOnce(Option<(u32, String)>) + Send + 'static) -> Option<super::Watch> { None }
}

/// What the interface calls a key, for where other programs' keys are out of reach.
fn name_of(text: &str) -> String {
    use slint::platform::Key as K;
    let named = [(K::Control, "Ctrl"), (K::ControlR, "Right Ctrl"), (K::Shift, "Shift"), (K::ShiftR, "Right Shift"), (K::Alt, "Alt"), (K::AltGr, "AltGr"), (K::Tab, "Tab"), (K::Space, "Space"), (K::CapsLock, "Caps Lock"), (K::Backspace, "Backspace"), (K::Delete, "Delete"), (K::Insert, "Insert"), (K::Home, "Home"), (K::End, "End"), (K::PageUp, "Page Up"), (K::PageDown, "Page Down"), (K::Pause, "Pause"), (K::ScrollLock, "Scroll Lock"), (K::Menu, "Menu"), (K::UpArrow, "Up"), (K::DownArrow, "Down"), (K::LeftArrow, "Left"), (K::RightArrow, "Right"),
        (K::F1, "F1"), (K::F2, "F2"), (K::F3, "F3"), (K::F4, "F4"), (K::F5, "F5"), (K::F6, "F6"), (K::F7, "F7"), (K::F8, "F8"), (K::F9, "F9"), (K::F10, "F10"), (K::F11, "F11"), (K::F12, "F12")];
    named.into_iter().find(|(k, _)| slint::SharedString::from(*k) == text).map_or_else(|| text.to_uppercase(), |n| n.1.into())
}

/// Speech is quiet on a straight scale, so the bar and its handle use this one.
fn shown(level: f32) -> f32 { level.clamp(0.0, 1.0).sqrt() }

impl App {
    /// Puts the choices to work, in a call that's going on too.
    pub fn apply_talk(&mut self) {
        let s = &self.store.data;
        rl_voice::door(s.push, if s.push { 0.0 } else { s.least });
        self.keys = None;
        self.pressed(false);
        if self.call.is_none() { return }
        let s = &self.store.data;
        let mut list: Vec<(u32, keys::Act)> = vec![];
        if s.push && s.talk_key.code != 0 { list.push((s.talk_key.code, Box::new(|down| { rl_voice::press(down); post(move |a| a.show_pressed(down)) }))) }
        if s.mute_key.code != 0 { list.push((s.mute_key.code, Box::new(|down| if down { post(|a| a.act("mute", "", "")) }))) }
        self.keys = keys::watch(list);
    }

    pub fn stop_talk(&mut self) {
        self.keys = None;
        self.pressed(false)
    }

    /// From the button on screen.
    pub fn pressed(&mut self, down: bool) { self.held = down; rl_voice::press(down); self.show_pressed(down) }
    /// A button that isn't there any more can't be let go of.
    pub fn page_changed(&mut self) { if self.held { self.pressed(false) } }
    fn show_pressed(&mut self, down: bool) { self.ui.set_talking(down) }

    /// Where the system keeps other programs' keys to itself, those typed into the window still count.
    pub fn seen_key(&mut self, text: &str, down: bool) {
        if keys::everywhere() || text.is_empty() { return }
        if let Some(c) = &self.choosing {
            if down && text != slint::SharedString::from(slint::platform::Key::Escape).as_str() { let talk = c.talk; self.chosen(talk, Some(Key { code: 0, text: text.into(), name: name_of(text) })) }
            return;
        }
        if self.call.is_none() { return }
        let s = &self.store.data;
        let (talk, mute) = (s.push && s.talk_key.text == text, s.mute_key.text == text);
        if talk {
            self.pressed(down);
            // Nobody says so when a key comes up in another window.
            if down { self.hold_check() }
        }
        if mute && down { self.act("mute", "", "") }
    }

    fn hold_check(&mut self) {
        slint::Timer::single_shot(Duration::from_millis(200), || crate::app::with(|a| if a.ui.get_talking() { if crate::app::platform_focused(&a.ui) { a.hold_check() } else { a.pressed(false) } }));
    }

    pub fn choose_key(&mut self, talk: bool) {
        self.choosing = None;
        // The old keys don't do their work while a new one is pressed.
        self.stop_talk();
        let had = { let s = &self.store.data; !(if talk { &s.talk_key } else { &s.mute_key }).name.is_empty() };
        let note = if keys::everywhere() { "A mouse button works too. It's heard while another program is in front, and keeps doing what it does there." } else { "This desktop keeps the keys of other programs to itself, so it works while Rusty Lobby is in front." };
        self.open_form(if talk { "Press the key to talk with" } else { "Press the key to mute and unmute with" }, note, if had { "Use none" } else { "" }, false, &[], Box::new(move |a, _| a.chosen(talk, None)));
        let w = keys::next(move |k| post(move |a| if a.choosing.as_ref().is_some_and(|c| c.talk == talk) {
            match k { Some((code, name)) => a.chosen(talk, Some(Key { code, name, text: String::new() })), None => a.ui.set_form_open(false) }
        }));
        self.choosing = Some(Choosing { talk, _watch: w });
    }

    fn chosen(&mut self, talk: bool, k: Option<Key>) {
        self.choosing = None;
        self.ui.set_form_open(false);
        let s = &mut self.store.data;
        let k = k.unwrap_or_default();
        // One key for both would mute whoever starts talking.
        let other = if talk { &mut s.mute_key } else { &mut s.talk_key };
        if *other == k { *other = Key::default() }
        *(if talk { &mut s.talk_key } else { &mut s.mute_key }) = k;
        self.save();
        self.apply_talk();
        self.talk_ui()
    }

    /// The form about it was closed some other way.
    pub fn form_gone(&mut self) { if self.choosing.take().is_some() { self.apply_talk() } }

    pub fn talk_set(&mut self, k: &str, v: &str) {
        let s = &mut self.store.data;
        match k {
            "push" => {
                s.push = !v.is_empty();
            }
            // A little above a quiet room.
            "least-on" => s.least = if v.is_empty() { 0.0 } else { 0.02 },
            "least" => {
                let x: f32 = v.parse().unwrap_or(0.0);
                s.least = (x * x).clamp(0.0001, 1.0);
                rl_voice::door(s.push, s.least);
                self.save();
                return self.talk_ui();
            }
            "all" => return self.mix("", v.parse().unwrap_or(1.0)),
            _ => return,
        }
        self.save();
        self.apply_talk();
        self.talk_ui();
        self.meter();
        let s = &self.store.data;
        if k == "push" && s.push && self.ui.get_desktop() && s.talk_key.name.is_empty() { self.choose_key(true) }
    }

    pub fn talk_ui(&mut self) {
        let s = &self.store.data;
        let none = |k: &Key| if k.name.is_empty() { "None".into() } else { k.name.as_str().into() };
        self.ui.set_push(s.push);
        self.ui.set_talk_key(none(&s.talk_key));
        self.ui.set_mute_key(none(&s.mute_key));
        self.ui.set_keys_everywhere(keys::everywhere());
        self.ui.set_least(shown(s.least));
        self.ui.set_volume_all(s.volume);
        self.ui.set_set_talk(if s.push { if s.talk_key.name.is_empty() { "Push to talk".into() } else { format!("Push to talk: {}", s.talk_key.name) } } else if s.least > 0.0 { "When I'm loud enough".into() } else { "Always".to_string() }.into());
    }

    // ------------------------------------------------------------ the level bar

    /// Runs while its page is open and the bar is shown. Outside a call that opens the microphone, and closes it again after.
    pub fn meter(&mut self) {
        let want = self.ui.get_page() == "talk" && platform::visible() && !self.store.data.push && self.store.data.least > 0.0 && !self.locked();
        if !want { self.ear = None; return self.ui.set_level(0.0) }
        if self.call.is_some() {
            self.ear = None;
            if std::mem::replace(&mut self.metering, true) { return }
            return slint::Timer::single_shot(Duration::from_millis(80), || crate::app::with(|a| { a.metering = false; a.ui.set_level(shown(rl_voice::mic_meter())); a.meter() }));
        }
        if self.ear.is_some() { return }
        platform::with_mic(|a, ok| {
            if a.ear.is_some() || a.call.is_some() || a.ui.get_page() != "talk" { return }
            if !ok { return a.toast("Rusty Lobby isn't allowed to use the microphone. You can change that in your phone's settings.") }
            let s = &a.store.data;
            let o = Options { echo_cancellation: s.echo_cancellation, auto_gain: s.auto_gain, mic: s.mic.clone(), speaker: s.speaker.clone(), ..Default::default() };
            let filter = crate::calls::noise(s.noise);
            let _rt = rt().enter();
            a.serial += 1;
            let serial = a.serial;
            let (c, mut rx) = Check::new(o);
            c.listen(filter);
            a.ear = Some((c, serial));
            rt().spawn(async move {
                while let Some(e) = rx.recv().await {
                    post(move |a| if a.ear.as_ref().is_some_and(|c| c.1 == serial) { match e {
                        CheckEvent::Recording(l, _) => a.ui.set_level(shown(l)),
                        CheckEvent::Failed(m) => { a.ear = None; a.toast(&m) }
                        _ => {}
                    } })
                }
            });
        });
    }

    // ------------------------------------------------------------ volumes

    /// A plugin's network may number people anew each time, so there it goes by name.
    fn volume_place(&self, acc: u32, user: &str) -> Option<String> {
        let a = self.acc(acc)?;
        let who = if a.cfg.net.full() { user.to_string() } else { format!("@{}", a.state.users.get(user)?.username) };
        Some(place(&a.cfg, &who))
    }

    fn volume_of(&self, acc: u32, user: &str, screen: bool) -> f32 {
        self.volume_place(acc, user).and_then(|p| self.store.data.volumes.get(&if screen { p + "|screen" } else { p })).map_or(1.0, |v| *v as f32 / 100.0)
    }

    /// Tells the call what was chosen for the people in it. Only what it doesn't know yet.
    pub fn send_volumes(&mut self) {
        let Some(c) = self.call.as_ref().filter(|c| c.voice.is_some()) else { return };
        let Some(a) = self.acc(c.acc) else { return };
        let mut new = vec![];
        for v in a.state.voice_in(&c.channel).iter().filter(|v| v.user != a.state.me) {
            for screen in [false, true] {
                let want = self.volume_of(c.acc, &v.user, screen);
                if c.volumes.get(&(v.user.clone(), screen)).copied().unwrap_or(1.0) != want { new.push(((v.user.clone(), screen), want)) }
            }
        }
        let c = self.call.as_mut().expect("checked");
        for ((u, s), v) in new { if let Some(x) = &c.voice { x.volume(&u, s, v) } c.volumes.insert((u, s), v); }
    }

    pub fn open_mix(&mut self) {
        let Some(c) = &self.call else { return };
        let Some(a) = self.acc(c.acc) else { return };
        let server = a.state.channels.get(&c.channel).and_then(|x| x.server.clone());
        let mut seen = std::collections::HashSet::new();
        let mut rows = vec![MixItem { id: "".into(), name: "Everyone".into(), value: self.store.data.volume }];
        for v in a.state.voice_in(&c.channel).iter().filter(|v| v.user != a.state.me) {
            if !seen.insert(v.user.clone()) { continue }
            let name = a.state.display_name(server.as_deref(), &v.user);
            rows.push(MixItem { id: v.user.as_str().into(), name: name.as_str().into(), value: self.volume_of(c.acc, &v.user, false) });
            if c.feeds.contains(&(v.user.clone(), Feed::Screen)) { rows.push(MixItem { id: format!("{}|screen", v.user).into(), name: format!("{name}'s screen").into(), value: self.volume_of(c.acc, &v.user, true) }) }
        }
        self.ui.set_mix(ModelRc::new(VecModel::from(rows)));
        self.ui.set_mix_open(true)
    }

    pub fn mix(&mut self, id: &str, v: f32) {
        // Whole percents, and nothing to remember about what's as it comes.
        let v = (v.clamp(0.0, 2.0) * 100.0).round() / 100.0;
        if id.is_empty() {
            self.store.data.volume = v;
            if let Some(x) = self.call.as_ref().and_then(|c| c.voice.as_ref()) { x.loud(v) }
            self.ui.set_volume_all(v);
            return self.save();
        }
        let (user, screen) = id.strip_suffix("|screen").map_or((id, false), |u| (u, true));
        let Some(acc) = self.call.as_ref().map(|c| c.acc) else { return };
        let Some(p) = self.volume_place(acc, user) else { return };
        let p = if screen { p + "|screen" } else { p };
        if v == 1.0 { self.store.data.volumes.remove(&p); } else { self.store.data.volumes.insert(p, (v * 100.0) as u16); }
        self.save();
        self.send_volumes()
    }

    /// For the menu of someone in the same call.
    pub fn volume_entry(&self, acc: u32, user: &Id) -> Option<(&'static str, bool, MenuFn)> {
        let c = self.call.as_ref().filter(|c| c.acc == acc)?;
        self.acc(acc)?.state.voice_in(&c.channel).iter().any(|v| v.user == *user).then(|| ("Volume", false, Box::new(|x: &mut App| x.open_mix()) as MenuFn))
    }

}

#[cfg(test)]
mod tests {
    #[test]
    fn key_names() {
        use slint::platform::Key as K;
        let n = |k: K| super::name_of(slint::SharedString::from(k).as_str());
        assert_eq!((n(K::Space).as_str(), n(K::F5).as_str(), super::name_of("v").as_str(), super::name_of("é").as_str()), ("Space", "F5", "V", "É"));
    }
    /// The chosen key goes down and comes up, whatever window is in front. Needs an X server and `xtest` keys from outside.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore]
    fn a_key_from_anywhere() {
        use std::{sync::mpsc::channel, time::Duration};
        let (tx, rx) = channel();
        let _w = crate::keys::next(move |k| { let _ = tx.send(k); }).expect("X");
        println!("ready");
        let (code, name) = rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        println!("chose {name}");
        let (tx, rx) = channel();
        let _w = crate::keys::watch(vec![(code, Box::new(move |d| { let _ = tx.send(d); }))]).unwrap();
        println!("watching");
        assert!(rx.recv_timeout(Duration::from_secs(10)).unwrap() && !rx.recv_timeout(Duration::from_secs(10)).unwrap());
        println!("{name} went down and up");
    }
}
