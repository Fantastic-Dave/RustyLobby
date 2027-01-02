//! Joining calls, and everything the call screen does.

use crate::{FilterRow, app::{go, post, rt, with, App, Call, MenuFn}, platform};
use rl_core::{StageChange, settings::Noise, ChannelKind, Event, Id, StageRole, VoiceGrant};
use rl_voice::{Check, CheckEvent, Direct, Ear, Kind, Line, Packet, Event as VEvent, Feed, Options, Voice};
use std::{collections::{HashMap, HashSet}, sync::{atomic::{AtomicBool, Ordering}, Arc}, time::Duration};

impl App {
    pub fn join_call(&mut self, acc: u32, ch: Id) {
        if self.call.as_ref().is_some_and(|c| c.acc == acc && c.channel == ch) { self.ui.set_page("call".into()); return self.ui.set_chat_open(true) }
        platform::with_mic(move |a, ok| {
            if !ok { a.toast("Without the microphone you can listen, but not talk. Allow it in your phone's settings.") }
            a.join_now(acc, ch, ok, false)
        });
    }

    fn join_now(&mut self, acc: u32, ch: Id, mic: bool, direct: bool) {
        // Before the server hears of it, or others would see us join and drop out.
        // A plugin's voice goes over its own connection, which keeps to the proxy.
        let packets = self.acc(acc).is_some_and(|a| !a.cfg.net.full());
        if let Some(m) = rl_voice::blocked().filter(|_| !packets) { return self.toast(&m) }
        self.ui.set_compare_open(false);
        self.stop_check();
        self.ear = None;
        self.end_call();
        let Some(a) = self.acc(acc) else { return };
        let Some(c) = a.state.channels.get(&ch).cloned() else { return };
        // Only the person starting a private call makes it ring.
        let ring: Vec<Id> = if c.server.is_none() && a.state.voice_in(&ch).is_empty() { c.recipients.iter().filter(|r| **r != a.state.me).cloned().collect() } else { vec![] };
        self.serial += 1;
        let role = if c.kind == ChannelKind::Stage { StageRole::Audience } else { StageRole::Speaker };
        self.call = Some(Call { acc, channel: ch.clone(), voice: None, state: "Connecting…".into(), muted: !mic, deaf: false, sharing: false, filming: false, connection: None, direct: false, packets, lost: false, role, speaking: HashSet::new(), feeds: HashSet::new(), watching: HashSet::new(), silenced: HashSet::new(), frames: HashMap::new(), big: None, volumes: HashMap::new(), serial: self.serial });
        self.waiting_call = Some((acc, ch.clone()));
        if let Some(a) = self.acc_mut(acc) { a.state.apply(Event::Ring { channel: ch.clone(), from: String::new(), ringing: false }) }
        self.ui.set_page("call".into());
        self.ui.set_chat_open(true);
        self.render();
        let Some(cl) = self.client(acc) else { return };
        let serial = self.serial;
        go(async move { cl.voice_join(c.server.as_deref(), &ch, &ring, !mic, false, direct).await }, move |a, r| {
            if a.call.as_ref().is_none_or(|c| c.serial != serial) { return }
            match r {
                Ok(Some(g)) => a.start_voice(acc, g),
                Ok(None) => slint::Timer::single_shot(Duration::from_secs(20), move || with(|a| if a.waiting_call.is_some() && a.call.as_ref().is_some_and(|c| c.serial == serial) { a.end_call(); a.toast("Voice didn't answer. Try again.") })),
                Err(e) => { a.end_call(); a.toast(&e.to_string()) }
            }
        });
    }

    /// The channel connects people straight to each other. That shows addresses, so it's asked every time.
    pub fn ask_direct(&mut self, acc: u32) {
        let Some((_, ch)) = self.waiting_call.clone().filter(|c| c.0 == acc) else { return };
        let mic = self.call.as_ref().is_some_and(|c| !c.muted);
        self.end_call();
        self.open_form("Connect directly?", "In this call your voice goes straight to the others, not through a server. Everyone in it can find out your IP address, which shows roughly where you are.", "Join anyway", true, &[], Box::new(move |x, _| x.join_now(acc, ch, mic, true)));
    }

    pub fn start_voice(&mut self, acc: u32, g: VoiceGrant) {
        let max_pixels = g.max_pixels;
        // A moderator can move us, and a region change sends a new grant for the same call.
        let Some(call) = self.call.as_mut().filter(|c| c.acc == acc) else { return };
        self.waiting_call = None;
        if let Some(v) = call.voice.take() { v.leave() }
        self.serial += 1;
        call.serial = self.serial;
        call.channel = g.channel.clone();
        call.feeds.clear();
        call.watching.clear();
        call.frames.clear();
        call.big = None;
        call.sharing = false;
        call.filming = false;
        call.volumes.clear();
        call.connection = g.connection.clone();
        call.direct = g.direct.is_some();
        let s = &self.store.data;
        let o = Options { max_pixels, mute: call.muted, deaf: call.deaf, noise: noise(s.noise), echo_cancellation: s.echo_cancellation, auto_gain: s.auto_gain, mic: s.mic.clone(), speaker: s.speaker.clone(), share_fps: s.share_fps, share_height: s.share_height, share_audio: s.share_audio, listen_only: call.role != StageRole::Speaker, devices: std::env::var_os("RUSTY_LOBBY_NO_AUDIO").is_none() };
        let serial = self.serial;
        let _rt = rt().enter();
        let (v, mut rx) = match g.direct {
            None if g.packets.is_some() => {
                let Some(cl) = self.accs.iter().find(|a| a.id == acc).and_then(|a| a.client.clone()) else { return };
                let ear = Ear::default();
                let e = ear.clone();
                cl.hear(Some(Box::new(move |who, at, last, opus| e.hear(Packet { who, at, last, opus: opus.to_vec() }))));
                Voice::packets(Line { send: Box::new(move |p| cl.say(p.at, p.last, &p.opus)), ear, bitrate: g.packets.unwrap_or(40_000) }, o)
            }
            Some(stun) => Voice::direct(Direct { connection: g.connection.unwrap_or_default(), stun }, o),
            None => Voice::join(g.url, g.token, g.e2ee_key, o),
        };
        v.show_video(self.video_on);
        v.loud(self.store.data.volume);
        call.voice = Some(v);
        platform::call_started(&g.channel);
        rt().spawn(async move {
            // If the window is busy, a new frame replaces the wait instead of queueing behind it.
            let busy = Arc::new(AtomicBool::new(false));
            while let Some(e) = rx.recv().await {
                if matches!(e, VEvent::Frame(..)) {
                    if busy.swap(true, Ordering::AcqRel) { continue }
                    let b = busy.clone();
                    post(move |a| { b.store(false, Ordering::Release); a.on_voice(serial, e) });
                } else {
                    post(move |a| a.on_voice(serial, e));
                }
            }
        });
        self.voice_changed(acc);
        self.apply_talk();
        self.render();
    }

    /// Someone joined, left or changed. Direct calls connect to whoever is there, and stages say who may speak.
    pub fn voice_changed(&mut self, acc: u32) {
        if self.call.as_ref().is_some_and(|c| c.acc == acc) { self.send_volumes() }
        let Some(a) = self.acc(acc) else { return };
        let Some(c) = self.call.as_ref().filter(|c| c.acc == acc) else { return };
        let list = a.state.voice_in(&c.channel);
        if let Some(v) = c.voice.as_ref().filter(|_| c.direct) {
            v.roster(list.iter().filter(|x| x.p2p && x.connection != c.connection).filter_map(|x| Some((x.connection.clone()?, x.user.clone()))).collect());
        }
        if c.packets && c.voice.is_some() { return self.seat_changed(acc) }
        if a.state.channels.get(&c.channel).is_none_or(|x| x.kind != ChannelKind::Stage) { return }
        let Some(role) = list.iter().find(|x| x.user == a.state.me && (c.connection.is_none() || x.connection == c.connection)).map(|x| x.stage) else { return };
        if role == c.role { return }
        let was = std::mem::replace(&mut self.call.as_mut().expect("checked").role, role);
        if let Some(v) = self.call.as_ref().and_then(|c| c.voice.as_ref()) { if (was == StageRole::Speaker) != (role == StageRole::Speaker) { v.talk(role == StageRole::Speaker) } }
        match (was, role) {
            (_, StageRole::Invited) => self.open_form("Speak on this stage?", "A moderator invited you. Everyone listening will hear you.", "Speak", false, &[], Box::new(|x, _| x.stage(None, StageChange::Accept))),
            (_, StageRole::Speaker) => self.toast("You're a speaker now"),
            (StageRole::Speaker, _) => self.toast("You're in the audience now"),
            _ => {}
        }
    }

    /// Someone may have moved us, or thrown us out. Only for networks whose plugin says where we are.
    fn seat_changed(&mut self, acc: u32) {
        let Some(a) = self.acc(acc) else { return };
        let Some(c) = self.call.as_ref() else { return };
        match a.state.voice.values().find(|v| v.user == a.state.me) {
            Some(v) if v.channel != c.channel => {
                let (to, name) = (v.channel.clone(), a.state.channels.get(&v.channel).map(|c| c.name.clone()).unwrap_or_default());
                platform::call_started(&to);
                self.call.as_mut().expect("checked").channel = to;
                self.toast(&format!("You were moved to {name}"))
            }
            Some(_) => {}
            // News about an earlier call can come after a new one has started, so this one gets a moment.
            None => {
                let serial = c.serial;
                slint::Timer::single_shot(Duration::from_millis(700), move || with(move |x| {
                    let gone = x.call.as_ref().is_some_and(|c| c.serial == serial && !c.lost) && x.acc(acc).is_some_and(|a| !a.state.voice.values().any(|v| v.user == a.state.me));
                    if gone { x.end_call(); x.toast("You're no longer in the call") }
                }))
            }
        }
    }

    /// The connection a call depends on went away or came back.
    pub fn line_changed(&mut self, acc: u32, up: bool) {
        let Some(c) = self.call.as_mut().filter(|c| c.acc == acc && c.packets && c.voice.is_some()) else { return };
        if !up {
            c.lost = true;
            c.state = "Reconnecting…".into();
            c.speaking.clear();
            return self.render_side();
        }
        if !c.lost { return }
        let (serial, ch, mute, deaf) = (c.serial, c.channel.clone(), c.muted, c.deaf);
        let Some(cl) = self.client(acc) else { return };
        go(async move { cl.voice_join(None, &ch, &[], mute, deaf, false).await }, move |a, r| {
            let Some(c) = a.call.as_mut().filter(|c| c.serial == serial) else { return };
            match r {
                Ok(_) => { c.lost = false; c.state = "Connected".into(); a.tell_voice(); a.render() }
                // Gone again already: the next time it's back, this is tried once more.
                Err(_) if a.acc(acc).is_some_and(|x| !x.state.online) => {}
                Err(e) => { a.end_call(); a.toast(&e.to_string()) }
            }
        })
    }

    pub fn on_voice(&mut self, serial: u64, e: VEvent) {
        let me = self.call.as_ref().and_then(|c| self.acc(c.acc)).map(|a| a.state.me.clone()).unwrap_or_default();
        let Some(c) = self.call.as_mut().filter(|c| c.serial == serial) else { return };
        match e {
            VEvent::Connected { mic } => {
                c.state = "Connected".into();
                if let Err(m) = mic { c.muted = true; self.toast(&format!("You can listen but not talk: {m}")) }
                self.tell_voice();
            }
            VEvent::Reconnecting => c.state = "Reconnecting…".into(),
            VEvent::Ended(why) => { self.end_call(); if let Some(w) = why { self.toast(&w) } }
            VEvent::Speaking(s) => c.speaking = s.into_iter().map(|u| if u.is_empty() { me.clone() } else { u }).collect(),
            VEvent::FeedOn(u, f) => {
                c.feeds.insert((u.clone(), f));
                // Cameras show by themselves; screens wait to be opened.
                if f == Feed::Camera { if let Some(v) = &c.voice { v.watch(&u, f, true) } }
            }
            VEvent::FeedOff(u, f) => self.feed_off((u, f)),
            VEvent::Frame(u, f, p) => {
                let mine = u.is_empty();
                if mine && !c.filming { return }
                let img = slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&p.rgba, p.width, p.height));
                let k = (if mine { me } else { u }, f);
                let first = !c.frames.contains_key(&k);
                if c.big.as_ref() == Some(&k) { self.ui.set_big_pic(img.clone()); }
                c.frames.insert(k, img);
                // The big picture is set directly; the grid only matters when it's on screen.
                if !first && c.big.is_some() { return }
                if self.ui.get_page() != "call" { return }
                return self.render_call();
            }
            VEvent::Sharing(on) => { c.sharing = on; if !on { platform::share_stopped() } self.tell_voice() }
            VEvent::Filming(on) => {
                c.filming = on;
                if !on { platform::camera_stopped(); self.feed_off((me, Feed::Camera)) }
                self.tell_voice()
            }
            VEvent::Signal { to, data } => { if let Some(cl) = self.call.as_ref().and_then(|c| self.client(c.acc)) { cl.voice_signal(&to, data) } return }
            VEvent::Eased(n) => {
                let name = Noise::ALL.iter().find(|x| noise(x.0) == n).map_or("", |x| x.1);
                self.toast(&format!("That noise filter is too much for this device, so {name} is on for this call"))
            }
            VEvent::Problem(m) => self.toast(&m),
        }
        self.render_side();
        self.render_call();
    }

    fn feed_off(&mut self, k: (Id, Feed)) {
        let Some(c) = &mut self.call else { return };
        c.feeds.remove(&k);
        c.frames.remove(&k);
        if k.1 == Feed::Screen { c.watching.remove(&k.0); }
        if c.big.as_ref() == Some(&k) { c.big = None; self.set_full(false) }
    }

    pub fn tell_voice(&mut self) {
        if let Some(c) = &self.call {
            if let Some(cl) = self.client(c.acc) { cl.voice_update(c.muted, c.deaf, c.filming, c.sharing) }
        }
    }

    // ------------------------------------------------------------ camera

    pub fn toggle_camera(&mut self) {
        let Some(c) = &self.call else { return };
        if c.filming { if let Some(v) = &c.voice { v.camera(None) } return }
        if c.state != "Connected" { return self.toast("Wait until the call connects") }
        let id = self.store.data.camera.clone();
        self.film(id)
    }

    fn film(&mut self, id: String) {
        platform::before_camera(&id.clone(), move |a, ok| {
            if !ok { return a.toast("This app isn't allowed to use the camera. You can change that in your phone's settings.") }
            if let Some(v) = a.call.as_ref().and_then(|c| c.voice.as_ref()) { v.camera(Some(id)) }
        });
    }

    pub fn camera_menu(&mut self) {
        // Asking the drivers can take a moment.
        go(async { tokio::task::spawn_blocking(rl_voice::cameras).await.unwrap_or_default() }, |x, list| {
            if list.is_empty() { return x.toast("There's no camera here") }
            let items = list.iter().map(|c| {
                let id = c.id.clone();
                let f: MenuFn = Box::new(move |x| {
                    x.store.data.camera = id.clone();
                    x.save();
                    x.settings_ui();
                    if x.call.as_ref().is_some_and(|c| c.filming) { x.film(id) }
                });
                (c.name.as_str(), false, f)
            }).collect();
            x.open_menu("Camera", items)
        })
    }

    // ------------------------------------------------------------ noise

    pub fn noise_menu(&mut self) {
        let now = self.store.data.noise;
        let labels: Vec<String> = Noise::ALL.iter().map(|(n, name, note)| format!("{name}: {note}{}", if *n == now { "  ✓" } else { "" })).collect();
        let items = Noise::ALL.iter().zip(&labels).map(|((n, ..), l)| {
            let f: MenuFn = Box::new(move |x| x.set_noise(*n));
            (l.as_str(), false, f)
        }).collect();
        self.open_menu("Noise cancelling", items)
    }

    fn set_noise(&mut self, n: Noise) {
        self.store.data.noise = n;
        self.save();
        self.settings_ui();
        if let Some(v) = self.call.as_ref().and_then(|c| c.voice.as_ref()) { v.noise(noise(n)) }
        self.render_filters();
    }

    /// From the comparison, by place in the list.
    pub fn pick_noise(&mut self, i: &str) {
        if let Some(n) = i.parse().ok().and_then(|i: usize| Noise::ALL.get(i)) { self.set_noise(n.0) }
    }

    pub fn compare(&mut self) {
        if self.call.is_some() { return self.toast("Leave the call first. In a call you can switch filters right away from its menu.") }
        self.ear = None;
        self.ui.set_compare_step(0);
        self.ui.set_compare_note("Talk for six seconds with your usual noise going, such as a fan, a keyboard or the TV. Then play it back through each filter. The recording stays in this app's memory and is gone when you close this.".into());
        self.ui.set_compare_open(true);
    }

    pub fn compare_record(&mut self) {
        if let Some(c) = &self.check { return c.0.record() }
        platform::with_mic(|a, ok| {
            if !a.ui.get_compare_open() || a.call.is_some() { return }
            if !ok { return a.ui.set_compare_note("Rusty Lobby isn't allowed to use the microphone. You can change that in your phone's settings.".into()) }
            let s = &a.store.data;
            let o = Options { echo_cancellation: s.echo_cancellation, auto_gain: s.auto_gain, mic: s.mic.clone(), speaker: s.speaker.clone(), ..Default::default() };
            let _rt = rt().enter();
            a.serial += 1;
            let serial = a.serial;
            platform::loudspeaker(true);
            let (c, mut rx) = Check::new(o);
            c.record();
            a.check = Some((c, serial, None));
            rt().spawn(async move { while let Some(e) = rx.recv().await { post(move |a| a.on_check(serial, e)) } });
        });
    }

    fn on_check(&mut self, serial: u64, e: CheckEvent) {
        let Some(c) = self.check.as_mut().filter(|c| c.1 == serial) else { return };
        match e {
            CheckEvent::Recording(level, left) => {
                if self.ui.get_compare_step() != 1 { self.ui.set_compare_step(1) }
                // Speech is quiet on a straight scale.
                self.ui.set_compare_level(level.sqrt());
                self.ui.set_compare_note(format!("Recording. Keep talking for {left} more second{}.", if left == 1 { "" } else { "s" }).into());
            }
            CheckEvent::Recorded(loud) => {
                self.ui.set_compare_note(if loud { "Press play to hear how each one makes you sound to others." } else { "That was almost silent. Check the microphone and record again." }.into());
                self.ui.set_compare_step(2);
                self.render_filters();
            }
            CheckEvent::Playing(n, fast) => {
                c.2 = Noise::ALL.iter().map(|x| x.0).find(|x| noise(*x) == n);
                let name = c.2.and_then(|n| Noise::ALL.iter().find(|x| x.0 == n)).map_or("", |x| x.1);
                self.ui.set_compare_note(if fast { format!("Playing: {name}") } else { format!("Playing: {name}. It's too much work for this device in a call, so pick another one.") }.into());
                self.render_filters();
            }
            CheckEvent::Stopped => { c.2 = None; self.render_filters() }
            CheckEvent::Failed(e) => { self.stop_check(); self.ui.set_compare_step(0); self.ui.set_compare_note(e.into()) }
        }
    }

    pub fn compare_play(&mut self, i: &str) {
        let (Some(n), Some(c)) = (i.parse().ok().and_then(|i: usize| Noise::ALL.get(i)), &self.check) else { return };
        if c.2 == Some(n.0) { c.0.stop() } else { c.0.play(noise(n.0)) }
    }

    /// Closes the microphone and forgets the recording.
    pub fn stop_check(&mut self) { if self.check.take().is_some() { platform::loudspeaker(false) } }

    fn render_filters(&mut self) {
        let Some(c) = &self.check else { return };
        let rows: Vec<FilterRow> = Noise::ALL.iter().enumerate().map(|(i, (n, name, note))| FilterRow { id: i.to_string().into(), name: (*name).into(), note: format!("{}{}", note[..1].to_uppercase(), &note[1..]).into(), chosen: *n == self.store.data.noise, playing: c.2 == Some(*n) }).collect();
        crate::render::sync(&self.models.filters, rows);
    }

    pub fn call_menu(&mut self) {
        let Some(c) = &self.call else { return };
        let (acc, stage) = (c.acc, self.acc(c.acc).and_then(|a| a.state.channels.get(&c.channel)).is_some_and(|c| c.kind == ChannelKind::Stage));
        let name = Noise::ALL.iter().find(|n| n.0 == self.store.data.noise).map_or("", |n| n.1);
        let title = format!("Noise cancelling: {name}");
        let mut v: Vec<(&str, bool, MenuFn)> = vec![
            ("Volumes", false, Box::new(|x| x.open_mix())),
            (&title, false, Box::new(|x| later_menu(|x| x.noise_menu(), x))),
            ("When others hear me", false, Box::new(|x| x.act("talk-page", "", ""))),
        ];
        if !c.packets { v.push(("Choose a camera", false, Box::new(|x| x.camera_menu()))) }
        if stage {
            let me = self.acc(acc).map(|a| a.state.me.clone()).unwrap_or_default();
            self.stage_menu(acc, &me, &mut v)
        }
        self.open_menu("Call", v)
    }

    // ------------------------------------------------------------ stages

    fn stage(&mut self, user: Option<Id>, change: StageChange) {
        let Some(c) = &self.call else { return };
        let (acc, ch) = (c.acc, c.channel.clone());
        let Some(server) = self.acc(acc).and_then(|a| a.state.channels.get(&ch)?.server.clone()) else { return };
        self.run(acc, "", move |cl| async move { cl.stage(&server, &ch, user.as_deref(), change).await })
    }

    /// The hand button: raise, lower, or answer an invite.
    pub fn hand(&mut self) {
        match self.call.as_ref().map(|c| c.role) {
            Some(StageRole::Audience) => self.stage(None, StageChange::RaiseHand),
            Some(StageRole::HandUp) => self.stage(None, StageChange::LowerHand),
            Some(StageRole::Invited) => self.stage(None, StageChange::Accept),
            _ => {}
        }
    }

    /// What can be done about someone's place on the stage. Fluxer refuses what our roles don't allow.
    pub fn stage_menu(&self, acc: u32, user: &str, v: &mut Vec<(&str, bool, MenuFn)>) {
        let Some(c) = self.call.as_ref().filter(|c| c.acc == acc) else { return };
        let Some(a) = self.acc(acc).filter(|a| a.state.channels.get(&c.channel).is_some_and(|c| c.kind == ChannelKind::Stage)) else { return };
        let Some(role) = a.state.voice_in(&c.channel).iter().find(|x| x.user == user).map(|x| x.stage) else { return };
        let who = (user != a.state.me).then(|| user.to_string());
        let mut add = |l: &'static str, c: StageChange| { let w = who.clone(); v.push((l, false, Box::new(move |x| x.stage(w, c)))) };
        match (role, who.is_some()) {
            (StageRole::Speaker, _) => add("Move to the audience", StageChange::Listen),
            (StageRole::Invited, true) => add("Take back the invite", StageChange::Listen),
            (StageRole::HandUp, true) => { add("Invite to speak", StageChange::Speak); add("Lower their hand", StageChange::Listen) }
            (StageRole::Audience, true) => add("Invite to speak", StageChange::Speak),
            (StageRole::Invited, false) => { add("Speak", StageChange::Accept); add("No thanks", StageChange::Listen) }
            (StageRole::HandUp, false) => add("Lower my hand", StageChange::LowerHand),
            (StageRole::Audience, false) => add("Raise my hand", StageChange::RaiseHand),
        }
    }
}

/// Opens a second menu from the first one's choice.
fn later_menu(f: impl FnOnce(&mut App) + 'static, _: &mut App) { crate::app::later(f) }

pub fn noise(n: Noise) -> rl_voice::Noise {
    use rl_voice::Noise as V;
    match n {
        Noise::Off => V::Off,
        Noise::Basic => V::Basic,
        Noise::Classic => V::With(Kind::Classic),
        Noise::Gate => V::With(Kind::Gate),
        Noise::Laughs => V::With(Kind::Laughs),
        Noise::Light => V::With(Kind::Light),
        Noise::Balanced => V::With(Kind::Balanced),
        Noise::Strong => V::With(Kind::Strong),
        Noise::Maximum => V::With(Kind::Maximum),
    }
}
