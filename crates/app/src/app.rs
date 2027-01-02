//! App state and every action. All of it lives on the UI thread; network work runs on Tokio and
//! comes back through [`go`].

use crate::{pics::Pics, platform, App as Ui, *};
use rl_core::{notice::{Level, Notices}, plugin::{self, api::{Can, Field, Place, Req, SeenKind, Target}}, safety, settings::{Account, Store}, theme, vault::{self, Opened, Vault}, catalogue::{self, Endpoint}, Client, Event, FilePart, Id, Login, Message, Net, OutMessage, Presence, Relation, StageRole, State};
use rl_voice::{Feed, Source, Voice};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{cell::RefCell, collections::{HashMap, HashSet}, future::Future, rc::Rc, sync::OnceLock, time::{Duration, Instant}};

static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

pub fn rt() -> &'static tokio::runtime::Runtime {
    RT.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("threads"))
}

pub fn with(f: impl FnOnce(&mut App)) {
    APP.with(|a| match a.try_borrow_mut() {
        Ok(mut a) => if let Some(a) = a.as_mut() { f(a) },
        Err(_) => log::error!("an action ran inside another"),
    });
}

/// Runs on the UI thread, after whatever is happening now.
pub fn later(f: impl FnOnce(&mut App) + 'static) {
    slint::Timer::single_shot(Duration::ZERO, move || with(f));
}

pub fn post(f: impl FnOnce(&mut App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with(f));
}

/// Background work, then `done` on the UI thread.
pub fn go<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static, done: impl FnOnce(&mut App, T) + Send + 'static) {
    rt().spawn(async move {
        let v = work.await;
        post(move |a| done(a, v));
    });
}

const CONNECTING: &str = "Connecting…";

pub struct Acc {
    pub id: u32,
    pub cfg: Account,
    pub client: Option<Client>,
    pub state: State,
    pub note: String,
    pub presence: Presence,
    /// Goes up with every new connection, so news from an older one can be told apart.
    round: u32,
    /// Just signed in or changed: if it can't connect, the form comes back with the reason.
    pub fresh: bool,
}

pub struct Pending {
    pub channel: (u32, Id),
    pub msg: Message,
    pub files: Vec<FilePart>,
    pub failed: bool,
}

pub struct Call {
    pub acc: u32,
    pub channel: Id,
    pub voice: Option<Voice>,
    pub state: String,
    pub muted: bool,
    pub deaf: bool,
    pub sharing: bool,
    pub filming: bool,
    /// Fluxer's ID for this connection. We can be in one channel from two devices.
    pub connection: Option<String>,
    /// Connected straight to the others.
    pub direct: bool,
    /// The plugin carries the sound, and there are no pictures.
    pub packets: bool,
    /// Its connection went away, and we join again when it's back.
    pub lost: bool,
    pub role: StageRole,
    pub speaking: HashSet<Id>,
    pub feeds: HashSet<(Id, Feed)>,
    pub watching: HashSet<Id>,
    pub silenced: HashSet<Id>,
    pub frames: HashMap<(Id, Feed), slint::Image>,
    pub big: Option<(Id, Feed)>,
    /// What the call was told about each person, and about their screen.
    pub volumes: HashMap<(Id, bool), f32>,
    /// Tells a stale connection's events from the current one's.
    pub serial: u64,
}

pub enum Context {
    Reply(Id),
    Edit(Id),
}

pub const LOCK_AFTER: [(&str, u32); 5] = [("Right away", 0), ("After 1 minute", 60), ("After 5 minutes", 300), ("After 15 minutes", 900), ("Only when the app starts", u32::MAX)];

pub type MenuFn = Box<dyn FnOnce(&mut App)>;
pub type FormFn = Box<dyn FnOnce(&mut App, Vec<String>)>;

pub struct App {
    pub ui: Ui,
    pub store: Store,
    pub vault: Vault,
    pub accs: Vec<Acc>,
    next: u32,
    pub http: reqwest::Client,
    pub pics: Pics,
    pub server: Option<(u32, Id)>,
    pub channel: Option<(u32, Id)>,
    /// Where each server was last left.
    last_channel: HashMap<(u32, Id), Id>,
    pub closed: HashSet<Id>,
    pub loading: bool,
    /// Search or pin results shown in place of the channel.
    pub list: Option<(String, Vec<Message>)>,
    pub context: Option<Context>,
    pub files: Vec<crate::pictures::Attached>,
    pub pending: Vec<Pending>,
    pub reveal: HashSet<Id>,
    /// First unread message when the channel was opened.
    pub fresh: Option<Id>,
    pub call: Option<Call>,
    pub waiting_call: Option<(u32, Id)>,
    /// The noise filter comparison: its serial, and what's playing.
    pub check: Option<(rl_voice::Check, u64, Option<rl_core::settings::Noise>)>,
    pub serial: u64,
    menu: Vec<MenuFn>,
    form: Option<FormFn>,
    picker: Option<Option<Id>>,
    login: LoginFlow,
    host: String,
    typed_at: Option<Instant>,
    toast_serial: u64,
    api: Vec<Endpoint>,
    api_all: Vec<Endpoint>,
    api_net: Net,
    api_open: Option<Endpoint>,
    pub models: Models,
    pub cache: HashMap<Id, (u64, MsgItem)>,
    pic_timer: bool,
    save_soon: bool,
    pub video_on: bool,
    /// Covered until a fingerprint, while everything goes on underneath.
    locked: bool,
    asking: bool,
    /// Choosing a file opens another app, and coming back from that is no reason to lock.
    pub picking: bool,
    left: Option<(Instant, i64)>,
    pub known: Vec<crate::plugins::Known>,
    /// Plugins that watch messages.
    pub hooks: Vec<(String, plugin::Session)>,
    /// Messages those have been shown lately.
    pub passed: std::collections::VecDeque<(u32, Id, bool)>,
    pub plugin_open: String,
    pub add_fields: Vec<Field>,
    pub form_fields: Vec<Field>,
    /// What the last plugin menu was opened on, for lists it comes back with.
    pub last_target: Target,
    pub reading: String,
    /// The connection page as it's being filled in.
    pub conn: rl_core::settings::Connection,
    pub conn_pass: String,
    /// The next file picked is a plugin.
    pub want_plugin: bool,
    /// Unfinished messages by place, and what each answers.
    pub drafts: HashMap<String, (String, Option<Id>)>,
    pub drafts_soon: bool,
    /// Channels in the order they were opened, and where in that we are.
    pub past: Vec<(u32, Id)>,
    pub at: usize,
    /// What the switcher is showing.
    pub found: Vec<crate::everyday::Spot>,
    /// Holes in what's loaded of each channel.
    pub gaps: HashMap<(u32, Id), rl_core::gaps::Gaps>,
    /// A message in the stretch being read, when that isn't the newest.
    pub focus: Option<rl_core::OrdId>,
    /// The message just jumped to.
    pub target: Option<Id>,
    pub newer: bool,
    pub uploading: bool,
    /// The pictures the viewer goes through.
    pub view: Vec<crate::pictures::Shown>,
    pub view_at: usize,
    pub view_serial: u64,
    /// From a notification, for when its network is connected.
    pub want: Option<String>,
    /// Looks for the chosen keys during a call.
    pub keys: Option<crate::talk::Watch>,
    pub choosing: Option<crate::talk::Choosing>,
    /// The microphone, open for the level bar.
    pub ear: Option<(rl_voice::Check, u64)>,
    pub metering: bool,
    /// The button on screen is held to talk.
    pub held: bool,
    /// That page was opened from the call's menu.
    pub from_call: bool,
}

#[derive(Default)]
struct LoginFlow {
    ticket: String,
    /// Where the code is approved, with the code in it.
    page: String,
    serial: u64,
}

pub struct Models {
    pub servers: Rc<VecModel<ServerItem>>,
    pub channels: Rc<VecModel<ChannelItem>>,
    pub messages: Rc<VecModel<MsgItem>>,
    pub people: Rc<VecModel<PersonItem>>,
    pub tiles: Rc<VecModel<TileItem>>,
    pub filters: Rc<VecModel<crate::FilterRow>>,
}

pub fn key(acc: u32, id: &str) -> String {
    format!("{acc}|{id}")
}

pub fn run() -> Result<(), slint::PlatformError> {
    let ui = Ui::new()?;
    ui.global::<crate::Theme>().set_emoji(crate::fonts::setup().into());
    ui.global::<crate::Theme>().set_mono(crate::fonts::mono().into());
    let store = Store::open(&platform::data_dir());
    let vault = Vault::new(&platform::data_dir());
    rl_core::use_runtime(rt().handle().clone());
    rl_core::net::set_route(store.data.connection.route(""));
    let http = rl_core::rest::http_client("sign-in");
    let models = Models { servers: Default::default(), channels: Default::default(), messages: Default::default(), people: Default::default(), tiles: Default::default(), filters: Default::default() };
    ui.set_servers(ModelRc::from(models.servers.clone()));
    ui.set_channels(ModelRc::from(models.channels.clone()));
    ui.set_messages(ModelRc::from(models.messages.clone()));
    ui.set_people(ModelRc::from(models.people.clone()));
    ui.set_tiles(ModelRc::from(models.tiles.clone()));
    ui.set_compare_rows(ModelRc::from(models.filters.clone()));
    ui.set_desktop(!cfg!(target_os = "android"));
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    // Deferred, because an action can change the very list that raised it.
    ui.on_act(|v, a, b| later(move |app| app.act(&v, &a, &b)));
    let (weak, typing) = (ui.as_weak(), |u: &Ui| u.get_page() == "chat" && !u.get_composer_hint().is_empty() && !(u.get_menu_open() || u.get_form_open() || u.get_find_open() || u.get_picker_open() || u.get_view_open() || u.get_locked()));
    ui.on_hot(move |t, c, a, s| {
        // Text goes into the box as always. A picture or files are attached.
        if c && !a && t.eq_ignore_ascii_case("v") { return weak.upgrade().is_some_and(|u| typing(&u)) && platform::paste() }
        crate::everyday::shortcut(&t, c, a, s).map(|w| later(move |x| x.act("hot", w, ""))).is_some()
    });
    ui.on_seen_key(|t, down| later(move |a| a.seen_key(&t, down)));
    ui.on_message_menu(|m| later(move |app| app.message_menu(&m.id)));
    ui.on_pick_chip(|c| later(move |app| app.pick_chip(&c.insert)));
    let handle = ui.clone_strong();
    let mut app = App {
        ui, store, vault, accs: vec![], next: 1, pics: Pics::new(rl_core::rest::media_client()), http, server: None, channel: None, last_channel: HashMap::new(), closed: HashSet::new(), loading: false, list: None, context: None, files: vec![], pending: vec![],
        reveal: HashSet::new(), fresh: None, call: None, waiting_call: None, check: None, serial: 0, menu: vec![], form: None, picker: None, login: LoginFlow::default(), host: String::new(), typed_at: None, toast_serial: 0, api: vec![], api_all: vec![], api_net: Net::FLUXER, api_open: None, models, cache: HashMap::new(), pic_timer: false, save_soon: false, video_on: true, locked: false, asking: false, picking: false, left: None,
        known: vec![], hooks: vec![], passed: Default::default(), plugin_open: String::new(), add_fields: vec![], form_fields: vec![], last_target: Target::default(), reading: String::new(), conn: Default::default(), conn_pass: String::new(), want_plugin: false, drafts: HashMap::new(), drafts_soon: false, past: vec![], at: 0, found: vec![], gaps: HashMap::new(), focus: None, target: None, newer: false, uploading: false, view: vec![], view_at: 0, view_serial: 0, want: None, keys: None, choosing: None, ear: None, metering: false, held: false, from_call: false,
    };
    app.apply_theme(true);
    app.load_plugins();
    app.nets_ui();
    app.unlock(None);
    app.settings_ui();
    app.render();
    APP.with(|a| *a.borrow_mut() = Some(app));
    // The date can turn while the app stays open.
    let day = slint::Timer::default();
    day.start(slint::TimerMode::Repeated, Duration::from_secs(1800), || with(|a| a.apply_theme(false)));
    platform::ready(&handle);
    let r = platform::run(&handle);
    with(|a| {
        a.end_call();
        a.save_drafts();
        a.flush();
        a.hooks.clear();
        // Lets plugins say goodbye before their connections go.
        plugin::close_all();
        a.accs.clear();
    });
    APP.with(|a| a.borrow_mut().take());
    r
}

impl App {
    // ------------------------------------------------------------ accounts

    fn add_account(&mut self, cfg: Account) {
        let id = self.next;
        self.next += 1;
        self.accs.push(Acc { id, cfg, client: None, state: State::default(), note: CONNECTING.into(), presence: Presence::Online, round: 0, fresh: false });
        self.connect(id);
    }

    /// Drops the account's connection and makes a new one, as on the first day.
    pub fn reconnect(&mut self, id: u32) {
        if self.call.as_ref().is_some_and(|c| c.acc == id && c.packets) { self.end_call() }
        let Some(a) = self.acc_mut(id) else { return };
        a.client = None;
        a.state.online = false;
        a.state.can = None;
        a.note = CONNECTING.into();
        self.connect(id);
        self.render_side()
    }

    fn connect(&mut self, id: u32) {
        let Some(a) = self.acc_mut(id) else { return };
        a.round += 1;
        let (cfg, round) = (a.cfg.clone(), a.round);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        go(async move {
            let mut wait = 2;
            loop {
                match Client::connect(cfg.net, &cfg.origin, &cfg.token, tx.clone()) {
                    Ok(c) => return c,
                    // Replaced by a newer try.
                    Err(_) if !current(id, round).await => std::future::pending::<()>().await,
                    Err(e) => {
                        let m = e.to_string();
                        post(move |a| { if let Some(x) = a.acc_mut(id) { x.note = format!("Can't connect: {m}") } a.render_side(); if a.channel.is_none() { a.render_chat() } });
                        tokio::time::sleep(Duration::from_secs(wait)).await;
                        wait = (wait * 2).min(60);
                    }
                }
            }
        }, move |a, c| {
            // Signed out while still connecting: dropping the client closes its socket.
            if let Some(x) = a.acc_mut(id).filter(|x| x.round == round) { x.client = Some(c) }
        });
        rt().spawn(async move {
            while let Some(e) = rx.recv().await {
                // Busy servers send bursts; one repaint covers each.
                tokio::time::sleep(Duration::from_millis(12)).await;
                let mut batch = vec![e];
                while let Ok(e) = rx.try_recv() { batch.push(e) }
                post(move |a| if a.acc(id).is_some_and(|x| x.round == round) { a.on_events(id, batch) });
            }
        });
    }

    /// The first account that can't connect.
    pub fn troubled(&self) -> Option<&Acc> {
        self.accs.iter().find(|a| !a.note.is_empty() && !a.note.ends_with('…'))
    }
    pub fn acc(&self, id: u32) -> Option<&Acc> {
        self.accs.iter().find(|a| a.id == id)
    }
    pub fn acc_mut(&mut self, id: u32) -> Option<&mut Acc> {
        self.accs.iter_mut().find(|a| a.id == id)
    }
    pub fn client(&self, id: u32) -> Option<Client> {
        self.acc(id)?.client.clone()
    }
    /// Reads `account|id`, or an ID on the account of the open channel.
    fn split(&self, k: &str) -> Option<(u32, Id)> {
        match k.split_once('|') {
            Some((a, i)) => Some((a.parse().ok()?, i.into())),
            None => Some((self.channel.as_ref().or(self.server.as_ref())?.0, k.into())),
        }
    }

    fn on_events(&mut self, id: u32, batch: Vec<Event>) {
        let mut chat = false;
        let (mut side, mut people) = (false, false);
        for e in batch {
            let here = self.channel.as_ref().filter(|c| c.0 == id).map(|c| c.1.clone());
            match &e {
                Event::LoggedOut => {
                    let name = self.acc(id).map(|a| a.cfg.name.clone()).unwrap_or_default();
                    self.toast(&format!("{name} was signed out. Sign in again."));
                    self.forget(id);
                    return self.render();
                }
                Event::VoiceGrant(g) => { self.start_voice(id, g.clone()); continue }
                Event::VoiceDirectOnly => { self.ask_direct(id); continue }
                Event::VoiceSignal { from, user, data } => { if let Some(v) = self.call.as_ref().filter(|c| c.acc == id && c.direct).and_then(|c| c.voice.as_ref()) { v.signal(from.clone(), user.clone(), data.clone()) } continue }
                Event::Trust { fingerprint, changed } => { if let Some(a) = self.acc_mut(id) { a.fresh = false } self.ask_trust(id, fingerprint, *changed); continue }
                Event::VoiceRefused(m) => {
                    if self.waiting_call.as_ref().is_some_and(|c| c.0 == id) { self.end_call() }
                    self.toast(m);
                    continue;
                }
                Event::Show(x) => { let n = self.acc(id).and_then(|a| Some(a.cfg.net.id())).unwrap_or_default(); self.plugin_says(Some(id), n, x.clone()); continue }
                Event::Notify { title, text } => { self.tell(title, text); continue }
                Event::Account(t) => { if let Some(a) = self.acc_mut(id) { a.cfg.token = t.clone() } self.save_accounts(); continue }
                Event::Message { msg, .. } => {
                    chat |= here.as_ref() == Some(&msg.channel);
                    if let Some(n) = &msg.nonce { self.pending.retain(|p| p.msg.nonce.as_ref() != Some(n)) }
                    self.maybe_notify(id, msg);
                }
                Event::Reset(_) => { chat = true; people = true; self.gaps.retain(|k, _| k.0 != id); self.focus = None }
                Event::MessageEdit(m) => chat |= here.as_ref() == Some(&m.channel),
                Event::MessagePatch { channel, .. } | Event::Rewrite { channel, .. } | Event::MessageGone { channel, .. } | Event::React { channel, .. } | Event::ReactClear { channel, .. } | Event::PollVote { channel, .. } | Event::Typing { channel, .. } => chat |= here.as_ref() == Some(channel),
                Event::Presence { .. } | Event::Relation { .. } | Event::Seats { .. } | Event::SeatGone { .. } => people = true,
                Event::Can(_) => {}
                Event::Read { .. } | Event::Voice { .. } | Event::VoicePatch { .. } | Event::Ring { .. } => {}
                // The empty screen says how each connection is doing.
                Event::Connected | Event::Disconnected(_) => chat |= here.is_none(),
                // Names, roles, emoji and channels can show up inside messages.
                _ => { chat |= here.is_some(); people = true }
            }
            side |= !matches!(e, Event::Typing { .. } | Event::React { .. } | Event::ReactClear { .. } | Event::PollVote { .. } | Event::MessageEdit(_) | Event::MessagePatch { .. } | Event::Rewrite { .. } | Event::MessageGone { .. } | Event::Seats { .. } | Event::SeatGone { .. });
            let fresh_start = matches!(e, Event::Reset(_));
            let voice = matches!(e, Event::Voice { .. } | Event::VoicePatch { .. } | Event::Reset(_));
            self.show_change(id, &e);
            let line = match &e { Event::Disconnected(_) => Some(false), Event::Connected | Event::Reset(_) => Some(true), _ => None };
            let new = if let Event::Message { msg, .. } = &e { Some(msg.clone()) } else { None };
            let Some(a) = self.acc_mut(id) else { return };
            let mut wrong = None;
            if let Event::Disconnected(m) = &e { a.note = m.clone(); /* "Connecting to …" is progress. */ if !m.ends_with('…') && std::mem::take(&mut a.fresh) { wrong = Some(m.clone()) } }
            if matches!(e, Event::Reset(_) | Event::Connected) { a.note.clear(); a.fresh = false }
            a.state.apply(e);
            if let Some(m) = wrong { self.plugin_account(id, &m) }
            if let Some(m) = new { self.show_plugins(id, SeenKind::New, &m) }
            if voice { self.voice_changed(id) }
            if let Some(up) = line { self.line_changed(id, up) }
            let Some(a) = self.acc_mut(id) else { return };
            if fresh_start {
                let name = a.state.users.get(&a.state.me).map(|u| u.tag()).unwrap_or_default();
                let changed = !name.is_empty() && a.cfg.name != name;
                if changed { a.cfg.name = name }
                if changed { self.save_accounts() }
                // History was dropped with the old state, so the open channel is loaded again.
                if self.channel.as_ref().is_some_and(|c| c.0 == id) { self.load(None) }
                self.open_wanted();
            }
        }
        if side { self.render_side() }
        if chat {
            self.render_chat();
            self.mark_read();
        }
        if people && (self.ui.get_page() == "friends" || self.ui.get_page() == "people" || self.ui.get_show_people()) { self.render_people() }
        if side && self.call.is_some() { self.render_call() }
    }

    fn maybe_notify(&mut self, id: u32, m: &Message) {
        if !self.store.data.notifications { return }
        let Some(a) = self.acc(id) else { return };
        let seen = self.channel.as_ref() == Some(&(id, m.channel.clone())) && self.ui.window().is_visible() && self.ui.get_page() == "chat" && platform_focused(&self.ui);
        if seen { return }
        if let Some((title, text)) = note(&a.state, a.presence, m, &self.store.data.notices, &a.cfg) { platform::notify(&title, &text, &Self::address(&a.cfg, &m.channel, &m.id)) }
    }

    /// Opens the saved sign-ins and connects them.
    fn unlock(&mut self, password: Option<&str>) {
        match self.vault.open(&platform::Keys, password) {
            Ok(Opened::Accounts(list)) => {
                // Early builds kept sign-ins with the settings. They move into the vault once.
                self.load_drafts();
                self.use_route();
                let old = std::mem::take(&mut self.store.data.accounts);
                let moved = !old.is_empty();
                for cfg in list.into_iter().chain(old) { self.add_account(cfg) }
                if moved { self.save_accounts() }
                self.home();
                self.lock_ui();
            }
            Ok(Opened::NeedsPassword | Opened::NeedsFinger) => { self.ui.set_page("lock".into()); self.lock_ui(); self.ask_finger() }
            Ok(Opened::Unprotected) => {
                // Kept for this run only, and wiped from the old readable file.
                self.use_route();
                for cfg in std::mem::take(&mut self.store.data.accounts) { self.add_account(cfg) }
                self.home();
                self.flush()
            }
            Err(vault::Error::WrongPassword) => self.ui.set_lock_note("That's not the password".into()),
            Err(vault::Error::Other(m)) => { self.ui.set_lock_note(m.into()); self.ui.set_page("lock".into()) }
        }
    }

    // ------------------------------------------------------------ the lock

    /// What the lock page offers, and what follows from there being a lock at all.
    fn lock_ui(&mut self) {
        let (password, finger) = if self.vault.keeps() { (self.vault.has_password(), self.vault.has_finger()) } else { let l = self.vault.locks(); (l.0, l.1.is_some()) };
        self.ui.set_lock_password(password);
        self.ui.set_lock_finger(finger);
        platform::hide_recents(password || finger);
    }

    fn ask_finger(&mut self) {
        let Some(blob) = self.vault.locks().1 else { return };
        if std::mem::replace(&mut self.asking, true) { return }
        self.ui.set_lock_note("".into());
        platform::finger(&blob, false, |a, r| {
            a.asking = false;
            a.left = None;
            match r {
                Ok(k) if a.vault.keeps() => if a.vault.key().is_some_and(|now| *now == *k) { a.uncover() },
                Ok(k) => match a.vault.open_with(&k) {
                    Ok(Opened::Accounts(list)) => {
                        a.load_drafts();
                        a.use_route();
                        for cfg in list { a.add_account(cfg) }
                        a.home();
                        a.lock_ui();
                        a.apply_stay();
                        a.settings_ui();
                        a.render()
                    }
                    _ => a.ui.set_lock_note("The saved sign-ins are damaged".into()),
                },
                Err(m) => a.ui.set_lock_note(m.into()),
            }
        });
    }

    /// The window left the screen. It's covered now rather than on the way back, so nothing shows for a moment then.
    pub fn cover(&mut self) {
        if std::mem::take(&mut self.picking) || self.asking || self.locked || !self.vault.has_finger() || self.store.data.lock_after == u32::MAX { return }
        self.left = Some((Instant::now(), rl_core::now_ms()));
        self.locked = true;
        self.stop_check();
        // These would lie on top.
        self.menu.clear();
        self.form = None;
        self.ui.set_menu_open(false);
        self.ui.set_form_open(false);
        self.ui.set_compare_open(false);
        self.ui.set_picker_open(false);
        self.ui.set_reader_open(false);
        self.ui.set_find_open(false);
        self.ui.set_view_open(false);
        self.ui.set_mix_open(false);
        self.ear = None;
        self.pressed(false);
        self.ui.set_lock_note("".into());
        self.ui.set_locked(true);
        self.lock_ui();
    }

    pub fn locked(&self) -> bool { self.locked }
    /// Nothing can be given to the app now.
    pub fn covered(&self) -> bool { self.locked || self.ui.get_page() != "chat" }

    fn uncover(&mut self) {
        self.locked = false;
        self.ui.set_locked(false);
        self.came_back()
    }

    /// Gives the key to a fingerprint, after one.
    fn set_finger(&mut self) {
        if self.accs.is_empty() { return self.toast("Sign in first") }
        if std::mem::replace(&mut self.asking, true) { return }
        let k = self.vault.finger_key();
        platform::finger(&k.clone(), true, move |a, r| {
            a.asking = false;
            let done = r.and_then(|wrapped| a.vault.set_finger(&platform::Keys, &k, &wrapped, &a.accs.iter().map(|x| x.cfg.clone()).collect::<Vec<_>>()).map_err(|e| format!("{e:?}")));
            match done {
                Ok(()) => a.toast("Rusty Lobby now opens with your fingerprint"),
                Err(m) if m.is_empty() => {}
                Err(m) => a.toast(&m),
            }
            a.lock_ui();
            a.apply_stay();
            a.settings_ui()
        });
    }

    fn drop_finger(&mut self) {
        let list: Vec<Account> = self.accs.iter().map(|a| a.cfg.clone()).collect();
        if let Err(e) = self.vault.drop_finger(&platform::Keys, &list) { self.toast(&format!("Couldn't turn it off: {e:?}")) }
        self.lock_ui();
        self.apply_stay();
        self.settings_ui()
    }

    pub fn save_accounts(&mut self) {
        let list: Vec<Account> = self.accs.iter().map(|a| a.cfg.clone()).collect();
        if let Err(e) = self.vault.save(&list) { self.toast(&format!("Couldn't save your sign-ins: {e:?}")) }
        // A sign-in is worth writing straight away.
        self.flush();
    }

    /// Changes made close together share one write.
    pub fn save(&mut self) {
        if std::mem::replace(&mut self.save_soon, true) { return }
        slint::Timer::single_shot(Duration::from_secs(10), || with(App::flush));
    }

    pub fn flush(&mut self) {
        self.save_soon = false;
        if let Err(e) = self.store.save() { self.toast(&format!("Couldn't save settings: {e}")) }
    }

    pub fn forget(&mut self, id: u32) {
        if self.call.as_ref().is_some_and(|c| c.acc == id) { self.end_call() }
        self.accs.retain(|a| a.id != id);
        self.gaps.retain(|k, _| k.0 != id);
        if self.server.as_ref().is_some_and(|s| s.0 == id) { self.server = None }
        if self.channel.as_ref().is_some_and(|s| s.0 == id) { self.channel = None; self.list = None }
        self.cache.clear();
        self.save_accounts();
        self.settings_ui();
        if self.accs.is_empty() { self.act("add-reset", "", ""); self.ui.set_page("add".into()); self.ui.set_chat_open(true) }
    }

    // ------------------------------------------------------------ little helpers

    /// The messages, or signing in while there's no account. On a phone that page only shows with the chat side open.
    fn home(&mut self) {
        let new = self.accs.is_empty();
        self.ui.set_page(if new { "add" } else { "chat" }.into());
        if new { self.ui.set_chat_open(true) }
    }

    pub fn toast(&mut self, m: &str) {
        self.toast_serial += 1;
        let n = self.toast_serial;
        self.ui.set_toast(m.into());
        slint::Timer::single_shot(Duration::from_millis(3000 + m.len() as u64 * 40), move || with(|a| if a.toast_serial == n { a.ui.set_toast("".into()) }));
    }

    pub fn open_menu(&mut self, title: &str, items: Vec<(&str, bool, MenuFn)>) { self.open_menu_and(title, items, vec![]) }

    /// `more` are plugins' own entries.
    pub fn open_menu_and(&mut self, title: &str, items: Vec<(&str, bool, MenuFn)>, more: Vec<(String, bool, MenuFn)>) {
        let names: Vec<String> = more.iter().map(|m| m.0.clone()).collect();
        // Above what deletes and leaves.
        let at = items.iter().position(|i| i.1).unwrap_or(items.len());
        let (mut items, last) = { let mut i = items; let l = i.split_off(at); (i, l) };
        items.extend(more.into_iter().zip(&names).map(|((_, d, f), n)| (n.as_str(), d, f)));
        items.extend(last);
        let rows: Vec<MenuItem> = items.iter().enumerate().map(|(i, (l, d, _))| MenuItem { id: i.to_string().into(), label: (*l).into(), danger: *d, chosen: false }).collect();
        self.menu = items.into_iter().map(|(_, _, f)| f).collect();
        self.ui.set_menu_title(title.into());
        self.ui.set_menu_items(ModelRc::new(VecModel::from(rows)));
        self.ui.set_menu_open(true);
    }

    pub fn open_form(&mut self, title: &str, note: &str, button: &str, danger: bool, fields: &[(&str, &str)], f: FormFn) {
        let rows: Vec<FormField> = fields.iter().map(|(l, v)| FormField { label: (*l).into(), value: (*v).into(), secret: l.contains("password"), ..Default::default() }).collect();
        self.form = Some(f);
        self.form_fields.clear();
        self.ui.set_form_title(title.into());
        self.ui.set_form_note(note.into());
        self.ui.set_form_button(button.into());
        self.ui.set_form_danger(danger);
        self.ui.set_form_fields(ModelRc::new(VecModel::from(rows)));
        self.ui.set_form_open(true);
    }

    /// Runs an API call and shows its error, or `ok` when it isn't empty.
    pub fn run<F: Future<Output = rl_core::Result<()>> + Send + 'static>(&mut self, acc: u32, ok: &'static str, f: impl FnOnce(Client) -> F) {
        let Some(c) = self.client(acc) else { return self.toast("Not connected yet") };
        go(f(c), move |a, r| match r {
            Ok(()) if ok.is_empty() => {}
            Ok(()) => a.toast(ok),
            Err(e) => a.toast(&e.to_string()),
        });
    }

    pub fn touch_pics(&mut self) {
        // Avatars arrive in clumps; paint once per clump.
        if self.pic_timer { return }
        self.pic_timer = true;
        slint::Timer::single_shot(Duration::from_millis(60), || with(|a| { a.pic_timer = false; a.render() }));
    }

    pub fn apply_theme(&mut self, start: bool) {
        let s = &self.store.data;
        let season = s.season_preview.unwrap_or_else(|| theme::season_for(chrono::Local::now().date_naive()));
        let mut p = theme::by_id(&s.theme);
        if s.seasonal { p = theme::dress(p, season) }
        let t = self.ui.global::<Theme>();
        let c = render::rgb;
        t.set_rail(c(p.rail)); t.set_side(c(p.side)); t.set_chat(c(p.chat)); t.set_card(c(p.card)); t.set_input(c(p.input)); t.set_hover(c(p.hover)); t.set_active(c(p.active)); t.set_line(c(p.line));
        t.set_text(c(p.text)); t.set_muted(c(p.muted)); t.set_accent(c(p.accent)); t.set_on_accent(c(p.on_accent)); t.set_link(c(p.link)); t.set_dark(p.dark); t.set_scale(s.font_scale);
        let glyphs: Vec<slint::SharedString> = season.particles().iter().map(|g| (*g).into()).collect();
        t.set_glyphs(ModelRc::new(VecModel::from(glyphs)));
        if start && s.seasonal && s.seasonal_effects {
            t.set_particles(true);
            slint::Timer::single_shot(Duration::from_secs(12), || with(|a| a.ui.global::<Theme>().set_particles(false)));
        } else if !s.seasonal || !s.seasonal_effects {
            t.set_particles(false);
        }
        self.cache.clear();
    }

    pub fn palette(&self) -> theme::Palette {
        let s = &self.store.data;
        let p = theme::by_id(&s.theme);
        if s.seasonal { theme::dress(p, s.season_preview.unwrap_or_else(|| theme::season_for(chrono::Local::now().date_naive()))) } else { p }
    }

    // ------------------------------------------------------------ chat

    pub fn state(&self) -> Option<(&Acc, &str)> {
        let (a, c) = self.channel.as_ref()?;
        Some((self.acc(*a)?, c))
    }

    pub fn open_channel(&mut self, acc: u32, id: &str) {
        let Some(c) = self.acc(acc).and_then(|a| a.state.channels.get(id)).cloned() else { return self.toast("That channel isn't available") };
        match c.kind {
            rl_core::ChannelKind::Category => {
                if !self.closed.remove(id) { self.closed.insert(id.into()); }
                return self.render_side();
            }
            rl_core::ChannelKind::Link => { if let Some(u) = &c.url { self.link(u) } return }
            _ => {}
        }
        self.channel = Some((acc, id.into()));
        if let Some(s) = &c.server { self.last_channel.insert((acc, s.clone()), id.into()); self.server = Some((acc, s.clone())) }
        self.trail(acc, id);
        self.list = None;
        self.focus = None;
        self.target = None;
        self.files.clear();
        self.files_ui();
        self.cache.clear();
        self.restore_draft();
        self.ui.set_page("chat".into());
        self.ui.set_chat_open(true);
        let st = &self.acc(acc).expect("checked above").state;
        let fresh = st.unread(&c).then(|| st.reads.get(id).and_then(|r| r.last.clone())).flatten();
        let missing = !st.messages.contains_key(id);
        self.fresh = fresh;
        self.models.messages.set_vec(vec![]);
        if missing && c.kind != rl_core::ChannelKind::Forum { self.load(None) } else { self.mark_read() }
        if let (Some(s), Some(cl)) = (c.server, self.client(acc)) {
            let ch = id.to_string();
            go(async move { cl.focus(&s, &ch).await }, move |a, r| {
                if let Ok(Some(e)) = r { if let Some(x) = a.acc_mut(acc) { x.state.apply(e) } a.render_people(); a.render_chat() }
            });
        }
        self.render();
        self.ui.invoke_to_end();
    }

    fn load(&mut self, before: Option<Id>) {
        let Some((acc, ch)) = self.channel.clone() else { return };
        let Some(c) = self.client(acc) else { return };
        self.loading = true;
        self.render_chat();
        let old = before.is_some();
        go(async move { let r = c.history(&ch, before.as_deref(), 50).await; (ch, before, r) }, move |a, (ch, before, r)| {
            let here = a.channel.as_ref() == Some(&(acc, ch.clone()));
            match r {
                Ok((p, end)) => a.join(acc, &ch, p, before.as_ref(), end),
                Err(e) => a.toast(&e.to_string()),
            }
            if here {
                // `loading` still on while painting: the list uses it to keep the reader's place.
                a.render_chat();
                a.loading = false;
                a.ui.set_loading(false);
                if !old { a.ui.invoke_to_end(); a.mark_read() }
            }
        });
    }

    pub fn mark_read(&mut self) {
        // What's on screen isn't the newest then.
        if self.locked || self.in_past() { return }
        let Some((acc, ch)) = self.channel.clone() else { return };
        if !platform_focused(&self.ui) || self.ui.get_page() != "chat" { return }
        let Some(a) = self.acc_mut(acc) else { return };
        let Some(last) = a.state.messages.get(&ch).and_then(|m| m.keys().last()).map(|k| k.1.clone()) else { return };
        let unread = a.state.reads.get(&ch).is_none_or(|r| r.last.as_ref() != Some(&last) || r.mentions > 0);
        if !unread { return }
        a.state.apply(Event::Read { channel: ch.clone(), last: last.clone(), mentions: 0 });
        self.run(acc, "", |c| async move { c.ack(&ch, &last).await });
        self.render_side();
    }

    fn send(&mut self, text: &str) {
        let Some((acc, ch)) = self.channel.clone() else { return };
        let text = text.trim();
        if text.is_empty() && self.files.is_empty() { return }
        let content = self.encode(acc, &ch, text);
        let ctx = self.context.take();
        self.ui.set_draft("".into());
        self.ui.set_chips(Default::default());
        self.typed_at = None;
        if let Some(Context::Edit(id)) = ctx {
            if let Some(m) = self.acc_mut(acc).and_then(|a| a.state.msg_mut(&ch, &id)) { m.content = content.clone(); m.edited = true }
            self.restore_draft();
            self.run(acc, "", |c| async move { c.edit(&ch, &id, &content).await });
            return self.render_chat();
        }
        self.keep_draft();
        let files: Vec<FilePart> = std::mem::take(&mut self.files).into_iter().map(|f| f.part).collect();
        self.files_ui();
        self.focus = None;
        self.serial += 1;
        // Fluxer allows 25 characters at most.
        let nonce = format!("{}{:04}", rl_core::now_ms(), self.serial % 10_000);
        let reply = match ctx { Some(Context::Reply(id)) => vec![rl_core::Reply { id, ..Default::default() }], _ => vec![] };
        let me = self.acc(acc).map(|a| a.state.me.clone()).unwrap_or_default();
        let msg = Message { id: format!("pending-{nonce}"), channel: ch.clone(), author: me, content, time: rl_core::now_ms(), attachments: files.iter().map(|f| rl_core::Attachment { name: f.name.clone(), size: f.data.len() as u64, ..Default::default() }).collect(), replies: reply, nonce: Some(nonce), ..Default::default() };
        self.pending.push(Pending { channel: (acc, ch), msg, files, failed: false });
        self.dispatch(self.pending.len() - 1);
        self.render_chat();
        self.ui.invoke_to_end();
    }

    fn dispatch(&mut self, i: usize) {
        let p = &mut self.pending[i];
        p.failed = false;
        let (acc, ch) = p.channel.clone();
        let nonce = p.msg.nonce.clone().unwrap_or_default();
        let up = !p.files.is_empty();
        let out = OutMessage { content: p.msg.content.clone(), nonce: nonce.clone(), replies: p.msg.replies.iter().map(|r| r.id.clone()).collect(), ping_reply: true, files: p.files.clone() };
        let Some(c) = self.client(acc) else { self.pending[i].failed = true; return };
        if up { self.watch_upload() }
        go(async move { let r = c.send(&ch, out).await; (ch, r) }, move |a, (ch, r)| {
            match r {
                Ok((m, answer)) => {
                    a.pending.retain(|p| p.msg.nonce.as_ref() != Some(&nonce));
                    if let Some(x) = answer { let n = a.acc(acc).and_then(|a| Some(a.cfg.net.id())).unwrap_or_default(); a.plugin_says(Some(acc), n, x) }
                    let Some(mut m) = m else { return a.render_chat() };
                    m.nonce = None;
                    // The socket usually delivers it too; the map keeps one copy.
                    if let Some(x) = a.acc_mut(acc) { if x.state.msg(&ch, &m.id).is_none() { x.state.apply(Event::Message { msg: Box::new(m.clone()), author: None, member: None }) } }
                    a.show_plugins(acc, SeenKind::New, &m);
                }
                Err(e) => {
                    if let Some(p) = a.pending.iter_mut().find(|p| p.msg.nonce.as_ref() == Some(&nonce)) { p.failed = true }
                    a.toast(&e.to_string());
                }
            }
            a.render_chat();
        });
    }

    /// `@name`, `#channel` and `:emoji:` as typed, to what each network expects.
    fn encode(&self, acc: u32, ch: &str, text: &str) -> String {
        let Some(a) = self.acc(acc) else { return text.into() };
        // A plugin gets it as typed.
        if !a.cfg.net.full() { return text.into() }
        let st = &a.state;
        let server = st.channels.get(ch).and_then(|c| c.server.clone());
        let marks = a.cfg.net.about();
        let mut names: Vec<(String, String)> = vec![];
        if let Some(s) = server.as_ref().and_then(|s| st.servers.get(s)) {
            for id in s.members.keys() { if let Some(u) = st.users.get(id) { names.push((format!("@{}", u.username), format!("<@{id}>"))) } }
            for r in s.roles.values() { names.push((format!("@{}", r.name), marks.role_mark.replace("{id}", &r.id))) }
            for c in st.channels.values().filter(|c| c.server == server && !c.name.is_empty() && c.kind != rl_core::ChannelKind::Category) { names.push((format!("#{}", c.name), format!("<#{}>", c.id))) }
        } else if let Some(c) = st.channels.get(ch) {
            for id in &c.recipients { if let Some(u) = st.users.get(id) { names.push((format!("@{}", u.username), format!("<@{id}>"))) } }
        }
        for e in st.servers.values().flat_map(|s| &s.emojis) { names.push((format!(":{}:", e.name), marks.emoji_mark.replace("{a}", if e.animated { "a" } else { "" }).replace("{name}", &e.name).replace("{id}", &e.id))) }
        swap(text, names)
    }

    fn typed(&mut self, text: &str) {
        self.keep_draft();
        let Some((acc, ch)) = self.channel.clone() else { return };
        if !text.is_empty() && self.typed_at.is_none_or(|t| t.elapsed() > Duration::from_secs(6)) {
            self.typed_at = Some(Instant::now());
            if let Some(c) = self.client(acc).filter(|_| self.can(acc, Can::Typing) && !text.starts_with('/')) { rt().spawn(async move { let _ = c.typing(&ch).await; }); }
        }
        let word = text.rsplit(char::is_whitespace).next().unwrap_or_default().to_string();
        let mut chips = self.suggest(acc, &word, text.len() == word.len());
        if text.starts_with('/') && !text.contains(' ') { chips = self.commands(text).into_iter().map(|(l, i)| Chip { label: l.into(), insert: i.into(), ..Default::default() }).collect() }
        self.ui.set_chips(ModelRc::new(VecModel::from(chips)));
    }

    fn suggest(&mut self, acc: u32, word: &str, start: bool) -> Vec<Chip> {
        let Some(ch) = self.channel.as_ref().map(|c| c.1.clone()) else { return vec![] };
        let mut found: Vec<(String, String, Option<String>)> = vec![];
        let Some(st) = self.acc(acc).map(|a| &a.state) else { return vec![] };
        let server = st.channels.get(&ch).and_then(|c| c.server.clone());
        let q = word.get(1..).unwrap_or_default().to_lowercase();
        let plug = self.acc(acc).is_some_and(|a| !a.cfg.net.full());
        match word.chars().next() {
            Some('@') if plug => {
                // Names stand for themselves there, with a colon when someone is spoken to.
                let list: Vec<Id> = st.seats.get(&ch).map(|s| s.keys().cloned().collect()).unwrap_or_default();
                for u in list.iter().filter(|i| **i != st.me).filter_map(|i| st.users.get(i)).filter(|u| u.name().to_lowercase().starts_with(&q)) { found.push((u.name().into(), format!("{}{} ", u.name(), if start { ":" } else { "" }), None)) }
            }
            Some('@') => {
                let ids: Vec<&Id> = match server.as_ref().and_then(|s| st.servers.get(s)) { Some(s) => s.members.keys().collect(), None => st.channels.get(&ch).map(|c| c.recipients.iter().collect()).unwrap_or_default() };
                for id in ids {
                    let Some(u) = st.users.get(id) else { continue };
                    let name = st.display_name(server.as_deref(), id);
                    if u.username.to_lowercase().starts_with(&q) || name.to_lowercase().starts_with(&q) { found.push((name, format!("@{} ", u.username), st.avatar(server.as_deref(), id))) }
                }
                if let Some(s) = server.as_ref().and_then(|s| st.servers.get(s)) {
                    for r in s.roles.values().filter(|r| r.name.to_lowercase().starts_with(&q) && r.name != "@everyone") { found.push((format!("@{}", r.name), format!("@{} ", r.name), None)) }
                }
            }
            Some('#') if server.is_some() => for c in st.channels.values().filter(|c| c.server == server && c.name.to_lowercase().starts_with(&q) && c.kind != rl_core::ChannelKind::Category) { found.push((format!("#{}", c.name), format!("#{} ", c.name), None)) },
            Some(':') if q.len() >= 2 => {
                for e in st.servers.values().flat_map(|s| &s.emojis).filter(|e| e.name.to_lowercase().contains(&q)) { found.push((e.name.clone(), format!(":{}: ", e.name), Some(e.url.clone()))) }
                for e in emojis::iter().filter(|e| e.shortcodes().any(|s| s.starts_with(&q)) && crate::fonts::can_draw(e.as_str())).take(10) { found.push((format!("{} {}", e.as_str(), e.shortcode().unwrap_or(e.name())), format!("{} ", e.as_str()), None)) }
            }
            _ => {}
        }
        found.sort();
        found.truncate(12);
        found.into_iter().map(|(label, insert, pic)| {
            let pic = pic.and_then(|p| self.pics.get(&p, 96));
            Chip { label: label.into(), insert: insert.into(), has_pic: pic.is_some(), pic: pic.unwrap_or_default() }
        }).collect()
    }

    fn pick_chip(&mut self, insert: &str) {
        let t = self.ui.get_draft().to_string();
        let cut = t.rfind(char::is_whitespace).map_or(0, |i| i + t[i..].chars().next().map_or(1, char::len_utf8));
        self.ui.set_draft(format!("{}{insert}", &t[..cut]).into());
        self.keep_draft();
        self.ui.set_chips(Default::default());
        self.ui.invoke_focus_composer();
    }

    fn react(&mut self, id: &str, k: &str) {
        let Some((acc, ch)) = self.channel.clone() else { return };
        let Some(a) = self.acc_mut(acc) else { return };
        let me = a.state.me.clone();
        let known = a.state.msg(&ch, id).and_then(|m| m.reactions.iter().find(|r| r.key == k)).cloned();
        let add = !known.as_ref().is_some_and(|r| r.me);
        let reaction = known.unwrap_or_else(|| {
            let eid = k.rsplit(':').next().unwrap_or(k);
            let e = a.state.servers.values().flat_map(|s| &s.emojis).find(|e| e.id == eid);
            rl_core::Reaction { key: k.into(), text: if e.is_some() { String::new() } else { k.into() }, image: e.map(|e| e.url.clone()), ..Default::default() }
        });
        let ev = |add| Event::React { channel: ch.clone(), id: id.into(), user: me.clone(), reaction: reaction.clone(), add };
        a.state.apply(ev(add));
        let undo = ev(!add);
        let Some(c) = self.client(acc) else { return };
        let (id, k) = (id.to_string(), k.to_string());
        let ch2 = ch.clone();
        go(async move { c.react(&ch2, &id, &k, add).await }, move |a, r| if let Err(e) = r {
            if let Some(x) = a.acc_mut(acc) { x.state.apply(undo) }
            a.toast(&e.to_string());
            a.render_chat();
        });
        self.render_chat();
    }

    fn message_menu(&mut self, id: &str) {
        if let Some(i) = self.pending.iter().position(|p| p.msg.id == id) {
            let (a, b) = (id.to_string(), id.to_string());
            if !self.pending[i].failed { return }
            return self.open_menu("This message wasn't sent", vec![
                ("Try again", false, Box::new(move |x| if let Some(i) = x.pending.iter().position(|p| p.msg.id == a) { x.dispatch(i); x.render_chat() })),
                ("Delete", true, Box::new(move |x| { x.pending.retain(|p| p.msg.id != b); x.render_chat() })),
            ]);
        }
        let Some((acc, ch)) = self.channel.clone() else { return };
        let Some(a) = self.acc(acc) else { return };
        let Some(m) = a.state.msg(&ch, id).or_else(|| self.list.as_ref().and_then(|l| l.1.iter().find(|m| m.id == id))).cloned() else { return };
        let mine = m.author == a.state.me && m.author_name.is_none();
        let mut v: Vec<(&str, bool, MenuFn)> = vec![];
        let c = || (ch.clone(), m.id.clone());
        if self.list.is_some() { let i = m.id.clone(); v.push(("Go to this message", false, Box::new(move |x| x.jump(&i)))) }
        let builtin = a.cfg.net.full();
        let can = |c: Can| self.can(acc, c);
        let t = Target { message: m.id.clone(), channel: ch.clone(), ..self.target(acc, Some(&ch), Some(&m.author)) };
        let extra = self.plugin_entries(Place::Message, acc, &t);
        if m.system.is_none() && can(Can::React) {
            let i = m.id.clone();
            v.push(("Add a reaction", false, Box::new(move |x| x.open_picker(Some(i)))));
        }
        if m.system.is_none() && can(Can::Reply) {
            let i = m.id.clone();
            v.push(("Reply", false, Box::new(move |x| { x.context = Some(Context::Reply(i)); x.keep_draft(); x.render_chat(); x.ui.invoke_focus_composer() })));
        }
        if mine && m.system.is_none() && can(Can::Edit) {
            let m = m.clone();
            v.push(("Edit", false, Box::new(move |x| x.start_edit(acc, &m))));
        }
        if !m.content.is_empty() {
            let t = m.content.clone();
            v.push(("Copy text", false, Box::new(move |x| { platform::copy(&t); x.toast("Copied") })));
        }
        if m.content.contains("||") {
            let i = m.id.clone();
            v.push(("Show or hide spoilers", false, Box::new(move |x| { if !x.reveal.remove(&i) { x.reveal.insert(i); } x.render_chat() })));
        }
        let (h, i) = c();
        let on = !m.pinned;
        if builtin { v.push((if on { "Pin" } else { "Unpin" }, false, Box::new(move |x| x.run(acc, if on { "Pinned" } else { "Unpinned" }, |c| async move { c.pin(&h, &i, on).await })))) }
        if can(Can::Save) {
            let (h, i) = c();
            v.push(("Save for later", false, Box::new(move |x| x.run(acc, "Saved", |c| async move { c.keep(&h, &i).await }))));
            let (h, i) = c();
            v.push(("Start a thread", false, Box::new(move |x| x.open_form("Start a thread", "", "Start", false, &[("Name", "")], Box::new(move |x, f| x.run(acc, "Thread started", |c| async move { c.thread(&h, &i, &f[0]).await }))))));
        }
        let (h, i) = c();
        v.push(("Mark unread from here", false, Box::new(move |x| {
            let Some(a) = x.acc_mut(acc) else { return };
            let prev = a.state.messages.get(&h).and_then(|l| l.range(..rl_core::OrdId::from(i.as_str())).next_back().map(|(k, _)| k.1.clone()));
            let Some(prev) = prev else { return x.toast("That's the first message") };
            a.state.apply(Event::Read { channel: h.clone(), last: prev.clone(), mentions: 0 });
            x.run(acc, "", |c| async move { c.unread(&h, &prev).await });
            x.channel = None; x.models.messages.set_vec(vec![]); x.ui.set_chat_open(false); x.render();
        })));
        if !mine && builtin {
            let (h, i) = c();
            v.push(("Report", true, Box::new(move |x| x.report(acc, h, i))));
        }
        let (h, i) = c();
        if can(Can::Delete) && m.system.is_none() || builtin { v.push(("Delete", true, Box::new(move |x| x.open_form("Delete this message?", "It's removed for everyone and can't be brought back.", "Delete", true, &[], Box::new(move |x, _| x.run(acc, "", |c| async move { c.delete(&h, &i).await })))))) }
        self.open_menu_and("", v, extra);
    }

    fn report(&mut self, acc: u32, ch: Id, id: Id) {
        self.open_form("Report this message?", "The network's own moderators will look at it.", "Report", true, &[("What's wrong with it?", "")], Box::new(move |x, f| x.run(acc, "Reported. Thank you.", |c| async move {
            c.report(&ch, &id, &f[0]).await
        })));
    }

    /// Stored mentions back to names, for editing.
    pub fn decode(&self, acc: u32, text: &str) -> String {
        let Some(a) = self.acc(acc) else { return text.into() };
        if !a.cfg.net.full() { return text.into() }
        let st = &a.state;
        let mut n: Vec<(String, String)> = vec![];
        for u in st.users.values() { n.push((format!("<@{}>", u.id), format!("@{}", u.username))) }
        for c in st.channels.values() { n.push((format!("<#{}>", c.id), format!("#{}", c.name))) }
        for s in st.servers.values() {
            for r in s.roles.values() { n.push((format!("<@&{}>", r.id), format!("@{}", r.name))); n.push((format!("<%{}>", r.id), format!("@{}", r.name))) }
            for e in &s.emojis { for a in ["", "a"] { n.push((format!("<{a}:{}:{}>", e.name, e.id), format!(":{}:", e.name))) } n.push((format!(":{}:", e.id), format!(":{}:", e.name))) }
        }
        n.into_iter().filter(|(k, _)| text.contains(k.as_str())).fold(text.to_string(), |t, (k, v)| t.replace(&k, &v))
    }

    fn open_picker(&mut self, target: Option<Id>) {
        self.picker = Some(target);
        self.fill_picker("");
        self.ui.set_picker_open(true);
    }

    fn fill_picker(&mut self, q: &str) {
        let q = q.to_lowercase();
        let mut out = vec![];
        if let Some((acc, _)) = self.channel.clone() {
            let list: Vec<rl_core::Emoji> = self.acc(acc).map(|a| a.state.servers.values().flat_map(|s| s.emojis.clone()).filter(|e| e.name.to_lowercase().contains(&q)).take(120).collect()).unwrap_or_default();
            let key = self.acc(acc).map(|a| a.cfg.net.about().emoji_key).unwrap_or_default();
            for e in list {
                let pic = self.pics.get(&e.url, 96);
                out.push(EmojiItem { insert: key.replace("{name}", &e.name).replace("{id}", &e.id).into(), text: e.name.as_str().into(), has_pic: pic.is_some(), pic: pic.unwrap_or_default(), name: e.name.into() });
            }
        }
        let n = |e: &&emojis::Emoji| q.is_empty() || e.name().contains(&q) || e.shortcodes().any(|s| s.contains(&q));
        out.extend(emojis::iter().filter(n).filter(|e| crate::fonts::can_draw(e.as_str())).take(if q.is_empty() { 420 } else { 160 }).map(|e| EmojiItem { insert: e.as_str().into(), text: e.as_str().into(), name: e.name().into(), ..Default::default() }));
        self.ui.set_emojis(ModelRc::new(VecModel::from(out)));
    }

    /// Shows where a link really goes before leaving the app, unless the site is trusted.
    pub fn link(&mut self, url: &str) {
        let Some(c) = safety::link(url) else { return self.toast("That isn't a web link") };
        if c.warnings.is_empty() && self.store.data.trusted_sites.contains(&c.host) { return platform::open_url(url) }
        let u = url.to_string();
        if !c.warnings.is_empty() {
            let note = format!("{}\n\n{}", c.host, c.warnings.join(" "));
            return self.open_form("Be careful with this link", &note, "Open anyway", true, &[], Box::new(move |_, _| platform::open_url(&u)));
        }
        let (u2, h) = (u.clone(), c.host.clone());
        self.open_menu(&format!("This goes to {}", c.host), vec![
            ("Open it", false, Box::new(move |_| platform::open_url(&u))),
            ("Open, and stop asking for this site", false, Box::new(move |x| { x.store.data.trusted_sites.push(h); x.save(); platform::open_url(&u2) })),
        ]);
    }

    /// Files sit on the network's own server, so the name matters more than the address.
    fn file(&mut self, url: &str, name: &str) {
        match safety::file_warning(name) {
            Some(w) => { let u = url.to_string(); self.open_form(&format!("Be careful with {name}"), w, "Download anyway", true, &[], Box::new(move |_, _| platform::open_url(&u))) }
            None => platform::open_url(url),
        }
    }

    fn results(&mut self, title: String, acc: u32, r: rl_core::Result<rl_core::Page>) {
        match r {
            Ok((mut m, u, _)) => {
                if let Some(a) = self.acc_mut(acc) { u.into_iter().for_each(|u| a.state.put_user(u)) }
                m.sort_by_key(|m| std::cmp::Reverse(rl_core::OrdId::from(m.id.as_str())));
                self.list = Some((format!("{title}: {}", m.len()), m));
            }
            Err(e) => self.toast(&e.to_string()),
        }
        self.cache.clear();
        self.render_chat();
    }

    // ------------------------------------------------------------ menus

    fn channel_menu(&mut self, k: &str) {
        let Some((acc, id)) = (if k.is_empty() { self.channel.clone() } else { self.split(k) }) else { return };
        let Some(a) = self.acc(acc) else { return };
        let Some(c) = a.state.channels.get(&id).cloned() else { return };
        let name = a.state.channel_name(&c);
        let mut v: Vec<(&str, bool, MenuFn)> = vec![];
        let builtin = a.cfg.net.full();
        let extra = self.plugin_entries(Place::Channel, acc, &self.target(acc, Some(&id), None));
        let topic = self.can(acc, Can::Topic);
        let leave = self.can(acc, Can::LeaveChannel);
        let d = || id.clone();
        if k.is_empty() && builtin {
            v.push(("Pinned messages", false, Box::new(|x| x.act("pins", "", ""))));
            if self.can(acc, Can::Poll) {
                let i = d();
                v.push(("Create a poll", false, Box::new(move |x| x.open_form("Create a poll", "Separate the answers with commas. It stays open for a day.", "Post", false, &[("Question", ""), ("Answers", "")], Box::new(move |x, f| {
                    let ans: Vec<String> = f[1].split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                    if f[0].trim().is_empty() || ans.len() < 2 { return x.toast("A poll needs a question and at least two answers") }
                    x.run(acc, "", |c| async move { c.create_poll(&i, &f[0], &ans, 24, false).await })
                })))));
            }
        }
        if a.state.unread(&c) {
            let (i, last) = (d(), c.last_message.clone().unwrap_or_default());
            v.push(("Mark as read", false, Box::new(move |x| { if let Some(a) = x.acc_mut(acc) { a.state.apply(Event::Read { channel: i.clone(), last: last.clone(), mentions: 0 }) } x.render_side(); x.run(acc, "", |c| async move { c.ack(&i, &last).await }) })));
        }
        if c.kind != rl_core::ChannelKind::Link {
            let i = d();
            v.push((if self.hushed(acc, &id) { "Notifications (muted)" } else { "Notifications" }, false, Box::new(move |x| x.notice_menu(acc, i))));
        }
        if c.server.is_some() && !builtin && topic {
            let (i, t) = (d(), c.topic.clone());
            v.push(("Change the topic", false, Box::new(move |x| x.open_form("Change the topic", "", "Save", false, &[("Topic", &t)], Box::new(move |x, f| x.run(acc, "", |c| async move { c.edit_channel(&i, "", &f[0]).await }))))));
        }
        if c.server.is_some() && builtin {
            let i = d();
            v.push(("Create an invite", false, Box::new(move |x| {
                let Some(c) = x.client(acc) else { return };
                go(async move { c.invite(&i).await }, |a, r| match r { Ok(u) => { platform::copy(&u); a.toast(&format!("Invite copied: {u}")) } Err(e) => a.toast(&e.to_string()) });
            })));
            let (i, n, t) = (d(), c.name.clone(), c.topic.clone());
            v.push(("Edit channel", false, Box::new(move |x| x.open_form("Edit channel", "", "Save", false, &[("Name", &n), ("Topic", &t)], Box::new(move |x, f| x.run(acc, "Saved", |c| async move { c.edit_channel(&i, &f[0], &f[1]).await }))))));
        }
        if c.kind == rl_core::ChannelKind::Group {
            let (i, n) = (d(), c.name.clone());
            v.push(("Rename group", false, Box::new(move |x| x.open_form("Rename group", "", "Save", false, &[("Name", &n)], Box::new(move |x, f| x.run(acc, "Saved", |c| async move { c.edit_channel(&i, &f[0], "").await }))))));
        }
        let i = d();
        if builtin { v.push(("Copy channel ID", false, Box::new(move |x| { platform::copy(&i); x.toast("Copied") }))) }
        let i = d();
        let (label, title, note) = match c.kind {
            rl_core::ChannelKind::Dm if !builtin => ("Close conversation", "Close this conversation?", ""),
            _ if !builtin => if leave { ("Leave channel", "Leave this channel?", "You can join it again later.") } else { ("", "", "") },
            rl_core::ChannelKind::Dm => ("Close conversation", "Close this conversation?", "Messages stay. It opens again when either of you writes."),
            rl_core::ChannelKind::Group => ("Leave group", "Leave this group?", "Someone has to add you to come back."),
            rl_core::ChannelKind::Notes => ("", "", ""),
            _ => ("Delete channel", "Delete this channel?", "The channel and all its messages are removed for everyone. This can't be undone."),
        };
        if !label.is_empty() { v.push((label, true, Box::new(move |x| x.open_form(title, note, label, true, &[], Box::new(move |x, _| x.run(acc, "", |c| async move { c.close_channel(&i).await })))))) }
        self.open_menu_and(&name, v, extra);
    }

    fn server_menu(&mut self, k: &str) {
        let Some((acc, id)) = (if k.is_empty() { self.server.clone() } else { self.split(k) }) else { return };
        let Some(s) = self.acc(acc).and_then(|a| a.state.servers.get(&id)).cloned() else { return };
        let mine = self.acc(acc).is_some_and(|a| a.state.me == s.owner);
        let builtin = self.acc(acc).is_some_and(|a| a.cfg.net.full());
        let extra = self.plugin_entries(Place::Server, acc, &Target { server: id.clone(), server_name: s.name.clone(), ..self.target(acc, None, None) });
        let d = || id.clone();
        let mut v: Vec<(&str, bool, MenuFn)> = vec![];
        let i = d();
        v.push(("Mark everything as read", false, Box::new(move |x| {
            let Some(a) = x.acc_mut(acc) else { return };
            let list: Vec<(Id, Id)> = a.state.channels.values().filter(|c| c.server.as_ref() == Some(&i) && a.state.unread(c)).filter_map(|c| Some((c.id.clone(), c.last_message.clone()?))).collect();
            for (c, l) in &list { a.state.apply(Event::Read { channel: c.clone(), last: l.clone(), mentions: 0 }) }
            x.render_side();
            x.run(acc, "", |c| async move { for (ch, l) in list { c.ack(&ch, &l).await? } Ok(()) })
        })));
        let i = d();
        v.push((if self.hushed(acc, &id) { "Notifications (muted)" } else { "Notifications" }, false, Box::new(move |x| x.notice_menu(acc, i))));
        if builtin { for (label, voice) in [("Create a text channel", false), ("Create a voice channel", true)] {
            let i = d();
            v.push((label, false, Box::new(move |x| x.open_form(label, "", "Create", false, &[("Name", "")], Box::new(move |x, f| x.run(acc, "Channel created", |c| async move { c.create_channel(&i, f[0].trim(), voice).await }))))));
        }
        let i = d();
        v.push(("Create a role", false, Box::new(move |x| x.open_form("Create a role", "", "Create", false, &[("Name", "")], Box::new(move |x, f| x.run(acc, "Role created", |c| async move { c.create_role(&i, f[0].trim()).await }))))));
        let (i, n) = (d(), s.name.clone());
        v.push(("Rename server", false, Box::new(move |x| x.open_form("Rename server", "", "Save", false, &[("Name", &n)], Box::new(move |x, f| x.run(acc, "Saved", |c| async move { c.rename_server(&i, f[0].trim()).await }))))));
        let i = d();
        v.push(("Copy server ID", false, Box::new(move |x| { platform::copy(&i); x.toast("Copied") })));
        }
        // Stoat deletes a server when its owner leaves, so owners never get a plain "leave" here.
        if !mine && (builtin || self.can(acc, Can::Leave)) {
            let i = d();
            v.push(("Leave server", true, Box::new(move |x| x.open_form("Leave this server?", "You'll need a new invite to come back.", "Leave", true, &[], Box::new(move |x, _| x.run(acc, "", |c| async move { c.leave_server(&i).await }))))));
        }
        self.open_menu_and(&s.name, v, extra);
    }

    fn profile(&mut self, k: &str) {
        let Some((acc, id)) = self.split(k) else { return };
        let Some(a) = self.acc(acc) else { return };
        let Some(u) = a.state.users.get(&id).cloned() else { return };
        let me = a.state.me == id;
        let server = self.server.clone().filter(|s| s.0 == acc).map(|s| s.1);
        let member = server.as_ref().and_then(|s| a.state.servers.get(s)).and_then(|s| s.members.get(&id)).cloned();
        let title = if u.name() == u.tag() { u.tag() } else { format!("{}  ·  {}", u.name(), u.tag()) };
        let d = || id.clone();
        let builtin = a.cfg.net.full();
        let here = self.channel.clone().filter(|c| c.0 == acc).map(|c| c.1).unwrap_or_default();
        // From the call screen it's about the call's channel.
        let there = |c: &Id| a.state.seats.get(c).is_some_and(|s| s.contains_key(&id));
        let here = if there(&here) { here } else { self.call.as_ref().filter(|c| c.acc == acc && there(&c.channel)).map(|c| c.channel.clone()).unwrap_or(here) };
        let extra = self.plugin_entries(Place::User, acc, &self.target(acc, Some(&here), Some(&id)));
        let can = |c: Can| self.can(acc, c);
        let mut v: Vec<(&str, bool, MenuFn)> = vec![];
        let (i, s) = (d(), server.clone());
        if can(Can::Profile) { v.push(("About", false, Box::new(move |x| {
            let Some(c) = x.client(acc) else { return };
            go(async move { c.profile(&i, s.as_deref()).await }, move |a, r| match r {
                Ok(p) => { let t = [p.pronouns, p.bio].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n"); a.open_form("About", if t.is_empty() { "Nothing written yet." } else { &t }, "", false, &[], Box::new(|_, _| {})) }
                Err(e) => a.toast(&e.to_string()),
            });
        }))) }
        if !me {
            let i = d();
            v.push(("Message", false, Box::new(move |x| x.dm(acc, i))));
            let i = d();
            match u.relation {
                Relation::None if builtin || can(Can::Friend) => { let t = u.tag(); v.push(("Add friend", false, Box::new(move |x| x.run(acc, if builtin { "Friend request sent" } else { "Added" }, |c| async move { c.add_friend(&t).await })))) }
                Relation::Friend => v.push(("Remove friend", true, Box::new(move |x| x.open_form("Remove this friend?", "", "Remove", true, &[], Box::new(move |x, _| x.run(acc, "", |c| async move { c.drop_friend(&i).await })))))),
                _ => {}
            }
            let i = d();
            let on = u.relation != Relation::Blocked;
            if builtin || can(Can::Block) { v.push((if on { "Block" } else { "Unblock" }, on, Box::new(move |x| x.run(acc, if on { "Blocked" } else { "Unblocked" }, |c| async move { c.block(&i, on).await })))) }
            if let Some(c) = self.call.as_ref().filter(|c| c.acc == acc && a.state.voice_in(&c.channel).iter().any(|v| v.user == id)) {
                let i = d();
                let on = !c.silenced.contains(&id);
                v.push((if on { "Mute for me" } else { "Unmute for me" }, false, Box::new(move |x| if let Some(c) = &mut x.call { if on { c.silenced.insert(i.clone()); } else { c.silenced.remove(&i); } if let Some(v) = &c.voice { v.silence(&i, on) } })));
                v.extend(self.volume_entry(acc, &id));
            }
        }
        self.stage_menu(acc, &id, &mut v);
        if !builtin && !me && a.state.seats.get(&here).is_some_and(|s| s.contains_key(&id)) {
            let sv = server.clone().unwrap_or_default();
            for (label, ban) in [("Kick", false), ("Kick and ban", true)] {
                if !can(if ban { Can::Ban } else { Can::Kick }) { continue }
                let (i, sv, h) = (d(), sv.clone(), here.clone());
                v.push((label, true, Box::new(move |x| x.open_form(&format!("{label} this person?"), "", label, true, &[("Reason (optional)", "")], Box::new(move |x, f| x.run(acc, "", |c| async move { if ban { c.ban(&sv, &h, &i, &f[0]).await } else { c.kick(&sv, &h, &i, &f[0]).await } }))))));
            }
        }
        if let (Some(s), Some(m)) = (server, member) {
            let (i, sv) = (d(), s.clone());
            v.push(("Roles", false, Box::new(move |x| x.roles_menu(acc, sv, i, m.roles))));
            if !me {
                for (label, mins) in [("Time out for 10 minutes", 10), ("Time out for a day", 1440)] {
                    let (i, s) = (d(), s.clone());
                    v.push((label, true, Box::new(move |x| x.run(acc, "Timed out", |c| async move { c.timeout(&s, &i, mins).await }))));
                }
                let (i, sv) = (d(), s.clone());
                v.push(("Kick", true, Box::new(move |x| x.open_form("Kick this person?", "They can come back with an invite.", "Kick", true, &[], Box::new(move |x, _| x.run(acc, "Kicked", |c| async move { c.kick(&sv, "", &i, "").await }))))));
                let i = d();
                v.push(("Ban", true, Box::new(move |x| x.open_form("Ban this person?", "They're removed and can't come back until unbanned.", "Ban", true, &[("Reason (optional)", "")], Box::new(move |x, f| x.run(acc, "Banned", |c| async move { c.ban(&s, "", &i, &f[0]).await }))))));
            }
        }
        let i = d();
        if builtin { v.push(("Copy user ID", false, Box::new(move |x| { platform::copy(&i); x.toast("Copied") }))) }
        self.open_menu_and(&title, v, extra);
    }

    fn roles_menu(&mut self, acc: u32, server: Id, user: Id, has: Vec<Id>) {
        let Some(s) = self.acc(acc).and_then(|a| a.state.servers.get(&server)) else { return };
        // Fluxer's everyone role shares the server's ID and can't be given.
        let mut roles: Vec<_> = s.roles.values().filter(|r| r.id != server).cloned().collect();
        roles.sort_by_key(|r| -r.order);
        if roles.is_empty() { return self.toast("This server has no roles yet") }
        let labels: Vec<String> = roles.iter().map(|r| format!("{} {}", if has.contains(&r.id) { "✓" } else { "    " }, r.name)).collect();
        let items = roles.iter().zip(&labels).map(|(r, l)| {
            let (s, u, id, mut now) = (server.clone(), user.clone(), r.id.clone(), has.clone());
            let f: MenuFn = Box::new(move |x| {
                if now.contains(&id) { now.retain(|r| *r != id) } else { now.push(id) }
                x.run(acc, "Roles updated", |c| async move { c.set_roles(&s, &u, &now).await })
            });
            (l.as_str(), false, f)
        }).collect();
        self.open_menu("Tap a role to give or take it", items);
    }

    fn dm(&mut self, acc: u32, user: Id) {
        let have = self.acc(acc).and_then(|a| a.state.channels.values().find(|c| c.kind == rl_core::ChannelKind::Dm && c.recipients.contains(&user)).map(|c| c.id.clone()));
        if let Some(c) = have { self.server = None; return self.open_channel(acc, &c) }
        let Some(c) = self.client(acc) else { return };
        go(async move { c.open_dm(&[user]).await }, move |a, r| match r {
            Ok(c) if a.acc(acc).is_some_and(|x| !x.cfg.net.full()) => { a.server = None; a.open_soon(acc, c.id, 0) }
            Ok(c) => { let id = c.id.clone(); if let Some(x) = a.acc_mut(acc) { x.state.apply(Event::Channel(c)) } a.server = None; a.open_channel(acc, &id) }
            Err(e) => a.toast(&e.to_string()),
        });
    }

    /// The names and IDs a plugin's menu entry is told.
    fn target(&self, acc: u32, ch: Option<&str>, user: Option<&str>) -> Target {
        let Some(a) = self.acc(acc) else { return Target::default() };
        let c = ch.and_then(|c| a.state.channels.get(c));
        let s = c.and_then(|c| c.server.clone());
        let net = if !a.cfg.net.full() || a.cfg.origin.is_empty() { a.cfg.net.label().into() } else { format!("{} ({})", a.cfg.net.label(), a.cfg.origin.split("://").last().unwrap_or_default()) };
        Target {
            account: a.cfg.name.clone(), network: net, server_name: s.as_ref().and_then(|s| a.state.servers.get(s)).map(|s| s.name.clone()).unwrap_or_default(), channel: ch.unwrap_or_default().into(), channel_name: c.map(|c| a.state.channel_name(c)).unwrap_or_default(),
            user_name: user.map(|u| a.state.display_name(s.as_deref(), u)).unwrap_or_default(), user: user.unwrap_or_default().into(), server: s.unwrap_or_default(), message: String::new(),
        }
    }

    fn pick_account(&mut self, title: &str, f: impl Fn(&mut App, u32) + Clone + 'static) { self.pick_account_that(title, |_| true, f) }

    fn pick_account_that(&mut self, title: &str, ok: impl Fn(&Acc) -> bool, f: impl Fn(&mut App, u32) + Clone + 'static) {
        let list: Vec<(u32, String)> = self.accs.iter().filter(|a| ok(a)).map(|a| (a.id, format!("{} on {}", a.cfg.name, a.cfg.net.label()))).collect();
        match list.as_slice() {
            [] => self.toast("Sign in first"),
            [(id, _)] => f(self, *id),
            many => {
                let items = many.iter().map(|(id, n)| { let (id, f) = (*id, f.clone()); let b: MenuFn = Box::new(move |x| f(x, id)); (n.as_str(), false, b) }).collect();
                self.open_menu(title, items)
            }
        }
    }

    // ------------------------------------------------------------ voice

    pub fn end_call(&mut self) {
        self.waiting_call = None;
        let Some(c) = self.call.take() else { return };
        self.stop_talk();
        self.ui.set_mix_open(false);
        if let Some(v) = &c.voice { v.leave() }
        if let Some(cl) = self.client(c.acc) { cl.voice_leave() }
        platform::share_stopped();
        platform::call_ended();
        self.set_full(false);
        if self.ui.get_page() == "call" { self.act("back", "", "") }
        self.render_side();
        self.render_call();
    }

    pub fn set_full(&mut self, on: bool) {
        self.ui.window().set_fullscreen(on);
    }

    fn share(&mut self) {
        let Some(c) = &self.call else { return };
        if c.sharing { if let Some(v) = &c.voice { v.share(None) } return }
        if c.state != "Connected" { return self.toast("Wait until the call connects") }
        let list = rl_voice::sources();
        match list.len() {
            0 => self.toast("No screen or window can be shared here"),
            1 => self.share_this(list.into_iter().next().expect("one")),
            _ => {
                let items = list.iter().map(|s| { let t = s.clone(); let f: MenuFn = Box::new(move |x| x.share_this(t)); (s.title.as_str(), false, f) }).collect();
                self.open_menu("What do you want to share?", items);
            }
        }
    }

    fn share_this(&mut self, s: Source) {
        platform::before_share(move |a, ok| if ok { if let Some(v) = a.call.as_ref().and_then(|c| c.voice.as_ref()) { v.share(Some(s)) } });
    }

    // ------------------------------------------------------------ signing in

    fn finish_login(&mut self, serial: u64, net: Net, r: rl_core::Result<Login>) {
        if self.login.serial != serial { return }
        self.ui.set_busy(false);
        match r {
            Ok(Login::Done { token }) => {
                self.ui.set_add_step(0);
                self.ui.set_add_note("".into());
                self.signed_in(Account { net, origin: self.host.clone(), token, name: net.label().into() })
            }
            Ok(Login::NeedsCode { ticket }) => { self.login.ticket = ticket; self.ui.set_add_step(1) }
            Ok(Login::CheckEmail { ticket }) => {
                self.ui.set_add_step(2);
                let host = self.host.clone();
                go(async move {
                    let v = Client::visitor(net, &host)?;
                    for _ in 0..300 {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        if let Some(l) = v.logged(rl_core::Call::EmailPoll { ticket: ticket.clone() }).await? { return Ok(l) }
                    }
                    Err(rl_core::ApiError::local("The email link wasn't opened in time. Start again."))
                }, move |a, r| { if r.is_err() && a.login.serial == serial { a.ui.set_add_step(0) } a.finish_login(serial, net, r) });
            }
            Err(e) => self.ui.set_add_note(e.to_string().into()),
        }
    }

    /// Keeps and connects a new account.
    pub fn signed_in(&mut self, a: Account) {
        self.ui.set_add_note("".into());
        self.add_account(a);
        self.save_accounts();
        if !self.vault.keeps() { self.toast("This computer has no protected key storage, so you'd have to sign in again next time. Set an app password in Settings to stay signed in.") }
        self.settings_ui();
        self.ui.set_page("chat".into());
        self.ui.set_chat_open(false);
        self.render();
    }

    fn begin(&mut self) -> (u64, String, Net) {
        self.login.serial += 1;
        self.ui.set_busy(true);
        self.ui.set_add_note("".into());
        (self.login.serial, self.host.clone(), self.nets().get(self.ui.get_add_net() as usize).copied().unwrap_or(Net::FLUXER))
    }

    // ------------------------------------------------------------ console

    fn api_list(&mut self, q: &str) {
        let mut all = catalogue::search(&self.api_all, q);
        self.ui.set_api_count(self.api_all.len() as i32);
        all.sort_by(|a, b| (&a.group, &a.path).cmp(&(&b.group, &b.path)));
        let rows: Vec<ApiItem> = all.iter().enumerate().take(150).map(|(i, e)| ApiItem { index: i as i32, method: e.method.as_str().into(), path: e.path.as_str().into(), title: e.title.as_str().into(), group: e.group.as_str().into() }).collect();
        self.api = all;
        self.ui.set_apis(ModelRc::new(VecModel::from(rows)));
    }

    /// Networks with an API to look into.
    fn api_nets(&self) -> Vec<Net> { self.nets().into_iter().filter(|n| n.about().can.contains(&Can::Console)).collect() }

    /// Switches the console to another network, whose plugin has the list.
    fn api_open_net(&mut self, i: usize) {
        let l = self.api_nets();
        self.ui.set_api_nets(ModelRc::new(VecModel::from(l.iter().map(|n| n.label().into()).collect::<Vec<slint::SharedString>>())));
        self.api_all = vec![];
        self.api_list("");
        let Some(net) = l.get(i).copied() else { return };
        self.api_net = net;
        self.ui.set_api_net(i as i32);
        go(async move { Client::visitor(net, "")?.catalogue().await }, move |a, r| if a.api_net == net { match r { Ok(l) => { a.api_all = l; a.api_list("") } Err(e) => a.toast(&e.to_string()) } })
    }

    fn api_show(&mut self, e: Endpoint) {
        let secret = |n: &str| ["password", "token", "code", "secret"].iter().any(|s| n.contains(s));
        let mut f: Vec<FormField> = e.params().iter().map(|p| {
            // Fill in what's on screen; it's what people nearly always want.
            let v = if p.contains("channel") || (*p == "target" && e.path.starts_with("/channels")) { self.channel.as_ref().map(|c| c.1.clone()) } else if p.contains("guild") || *p == "server" || *p == "server_id" || (*p == "target" && e.path.starts_with("/servers")) { self.server.as_ref().map(|c| c.1.clone()) } else { None };
            FormField { label: (*p).into(), value: v.unwrap_or_default().into(), hint: "Required".into(), ..Default::default() }
        }).collect();
        f.extend(e.query.iter().map(|q| FormField { label: format!("?{q}").into(), ..Default::default() }));
        f.extend(e.body.iter().map(|b| FormField { label: b.trim_end_matches('*').into(), secret: secret(b), hint: if b.ends_with('*') { "Required" } else { "" }.into(), ..Default::default() }));
        if e.method != "GET" { f.push(FormField { label: "Whole body as JSON (replaces the fields above)".into(), ..Default::default() }) }
        self.ui.set_api_title(e.title.as_str().into());
        self.ui.set_api_method(e.method.as_str().into());
        self.ui.set_api_path(e.path.as_str().into());
        self.ui.set_api_result("".into());
        self.ui.set_api_fields(ModelRc::new(VecModel::from(f)));
        self.api_open = Some(e);
    }

    fn api_send(&mut self, acc: u32) {
        let Some(e) = self.api_open.clone() else { return };
        let vals: Vec<String> = self.ui.get_api_fields().iter().map(|f| f.value.to_string()).collect();
        let (np, nq) = (e.params().len(), e.query.len());
        let Some(mut path) = e.fill(&vals[..np]) else { return self.toast("Fill in the IDs first") };
        let q: Vec<String> = e.query.iter().zip(&vals[np..]).filter(|(_, v)| !v.is_empty()).map(|(k, v)| format!("{k}={}", rl_core::rest::seg(v))).collect();
        if !q.is_empty() { path = format!("{path}?{}", q.join("&")) }
        let body = match build_body(&e.body, &vals[np + nq..], &e.method) { Ok(b) => b, Err(m) => return self.toast(&m) };
        let Some(c) = self.client(acc) else { return self.toast("Not connected yet") };
        self.ui.set_busy(true);
        let m = e.method.clone();
        go(async move { c.raw(&m, &path, body).await }, |a, r| {
            a.ui.set_busy(false);
            let mut t = match r {
                Ok(serde_json::Value::Null) => "Done. The server sent no content.".to_string(),
                Ok(v) => serde_json::to_string_pretty(&v).unwrap_or_default(),
                Err(e) => e.to_string(),
            };
            if t.len() > 20_000 { let mut n = 20_000; while !t.is_char_boundary(n) { n -= 1 } t.truncate(n); t.push_str("\n…cut short") }
            a.ui.set_api_result(t.into());
        });
    }

    // ------------------------------------------------------------ every action by name

    pub fn act(&mut self, verb: &str, a: &str, b: &str) {
        // Nothing under the cover can be reached, by keyboard either.
        if self.locked && !matches!(verb, "unlock" | "finger-ask" | "lock-reset" | "form" | "form-close" | "go-back" | "toast-close") { return }
        match verb {
            "finger-ask" => self.ask_finger(),
            "home" => { self.server = None; if self.channel.as_ref().is_some_and(|(x, c)| self.acc(*x).and_then(|x| x.state.channels.get(c)).is_some_and(|c| c.server.is_some())) { self.channel = None } self.render() }
            "server" => {
                let Some(k) = self.split(a) else { return };
                self.server = Some(k.clone());
                let first = self.last_channel.get(&k).cloned().filter(|c| self.acc(k.0).is_some_and(|a| a.state.channels.contains_key(c))).or_else(|| self.acc(k.0).and_then(|a| a.state.channel_tree(&k.1).into_iter().flat_map(|(_, c)| c).find(|c| matches!(c.kind, rl_core::ChannelKind::Text | rl_core::ChannelKind::Announcement)).map(|c| c.id.clone())));
                // On a phone the channel list comes first; on a desktop there's room for both.
                let wide = self.ui.window().size().to_logical(self.ui.window().scale_factor()).width >= 760.0;
                match first { Some(c) if wide => self.open_channel(k.0, &c), _ => { self.channel = None; self.render() } }
            }
            "channel" => {
                let Some((x, c)) = self.split(a) else { return };
                if let Some(u) = c.strip_prefix("user:") { return self.profile(&key(x, u)) }
                // One tap shouldn't switch a microphone on, so voice channels ask first.
                let voice = self.acc(x).and_then(|a| a.state.channels.get(&c)).filter(|c| matches!(c.kind, rl_core::ChannelKind::Voice | rl_core::ChannelKind::Stage)).map(|c| c.name.clone());
                if let Some(n) = voice {
                    let (c1, c2) = (c.clone(), c);
                    return self.open_menu(&n, vec![("Join voice", false, Box::new(move |a| a.join_call(x, c1))), ("Open its chat", false, Box::new(move |a| a.open_channel(x, &c2)))]);
                }
                self.open_channel(x, &c)
            }
            "channel-menu" => { if !a.contains("|user:") { self.channel_menu(a) } }
            "server-menu" => self.server_menu(a),
            "server-add" => self.open_menu("", vec![
                ("Join a server or channel", false, Box::new(|_| later(|x| x.pick_account_that("Join on which account?", |a| a.cfg.net.full() || a.state.online, |x, acc| if x.acc(acc).is_some_and(|a| !a.cfg.net.full()) { x.open_form("Join a channel", "", "Join", false, &[("Channel", "")], Box::new(move |x, f| { let Some(c) = x.client(acc) else { return }; let n = f[0].clone(); go(async move { c.ask(Req::Join { name: n }).await }, move |a, r| match r { Ok(r) => a.plugin_says(Some(acc), "", r), Err(e) => a.toast(&e.to_string()) }) })) } else { x.open_form("Join a server", "", "Join", false, &[("Invite link or code", "")], Box::new(move |x, f| x.run(acc, "Joined", |c| async move { c.join(&f[0]).await }))) })))),
                ("Create a server", false, Box::new(|_| later(|x| x.pick_account_that("Create it on which account?", |a| a.cfg.net.full(), |x, acc| x.open_form("Create a server", "", "Create", false, &[("Name", "")], Box::new(move |x, f| x.run(acc, "Server created", |c| async move { c.create_server(f[0].trim()).await }))))))),
                ("Sign in to another account", false, Box::new(|x| { x.act("add-reset", "", ""); x.ui.set_page("add".into()); x.ui.set_chat_open(true) })),
            ]),
            "friends" => { self.ui.set_page("friends".into()); self.ui.set_chat_open(true); self.render_people() }
            "friend-add" => { let t = a.trim().to_string(); if !t.is_empty() { self.pick_account("Add them on which account?", move |x, acc| { let t = t.clone(); x.run(acc, "Friend request sent", |c| async move { c.add_friend(&t).await }) }) } }
            "friend-yes" => if let Some((x, u)) = self.split(a) { self.run(x, "You're now friends", |c| async move { c.accept_friend(&u).await }) },
            "friend-no" => if let Some((x, u)) = self.split(a) { self.run(x, "", |c| async move { c.drop_friend(&u).await }) },
            "dm" => if let Some((x, u)) = self.split(a) { self.dm(x, u) },
            "profile" => self.profile(a),
            "link" => match a.strip_prefix(rl_core::markup::SPOILER) { Some(n) => self.uncover_one(b, n), None => self.link(a) },
            "picture" => self.open_picture(a),
            "uncover" => self.uncover_one(a, b),
            "view-step" => self.view_step(if a == "-" { -1 } else { 1 }),
            "view-save" => self.view_save(),
            "view-web" => self.view_web(),
            "view-closed" => self.view_closed(),
            "jump" => self.jump(a),
            "newest" => self.newest(),
            "newer" => self.load_newer(),
            "cover-file" => if let Ok(i) = a.parse() { self.cover_file(i) },
            "file" if a.is_empty() => {}
            "file" => self.file(a, b),
            "react" => self.react(a, b),
            "vote" => {
                let (Some((acc, ch)), Ok(n)) = (self.channel.clone(), b.parse::<i64>()) else { return };
                let Some(p) = self.acc(acc).and_then(|x| x.state.msg(&ch, a)).and_then(|m| m.poll.clone()) else { return };
                if p.closed { return self.toast("This poll is closed") }
                let mut mine: Vec<i64> = p.answers.iter().filter(|x| x.me).map(|x| x.id).collect();
                if mine.contains(&n) { mine.retain(|x| *x != n) } else if p.multi { mine.push(n) } else { mine = vec![n] }
                let id = a.to_string();
                self.run(acc, "", |c| async move { c.vote(&ch, &id, &mine).await })
            }
            "older" => {
                if self.loading || self.list.is_some() { return }
                let Some((x, c)) = self.state() else { return };
                if x.state.complete.contains(c) && self.stretch(x.id, c).0 == std::ops::Bound::Unbounded { return }
                let first = self.on_screen().first().map(|m| m.id.clone());
                if first.is_some() { self.load(first) }
            }
            "send" => self.send(a),
            "trouble" => if let Some((id, plug)) = self.troubled().map(|a| (a.id, (!a.cfg.net.full()).then(|| a.note.clone()))) {
                match plug { Some(why) => self.plugin_account(id, &why), None => { self.settings_ui(); self.ui.set_page("settings".into()) } }
            },
            "attach" if self.channel.as_ref().and_then(|c| self.acc(c.0)).is_some_and(|a| !a.cfg.net.full()) => self.toast("This network can't take files"),
            "attach" => { self.picking = cfg!(target_os = "android"); platform::pick_files() }
            "drop-file" => { if let Ok(i) = a.parse::<usize>() { if i < self.files.len() { self.files.remove(i); } } self.files_ui(); self.render_chat() }
            "typed" => self.typed(a),
            "cancel-context" => { if matches!(self.context.take(), Some(Context::Edit(_))) { self.restore_draft() } else { self.keep_draft() } self.render_chat() }
            "emoji" => self.open_picker(None),
            "emoji-search" => self.fill_picker(a),
            "emoji-pick" => {
                self.ui.set_picker_open(false);
                match self.picker.take().flatten() {
                    Some(m) => self.react(&m, a),
                    None => {
                        // Custom emoji go in by name and are swapped for their ID when sent.
                        let id = a.rsplit(':').next().unwrap_or(a);
                        let name = self.state().and_then(|(x, _)| x.state.servers.values().flat_map(|s| &s.emojis).find(|e| e.id == id).map(|e| format!(":{}:", e.name)));
                        let t = format!("{}{} ", self.ui.get_draft(), name.unwrap_or_else(|| a.into()));
                        self.ui.set_draft(t.into());
                        self.keep_draft();
                        self.ui.invoke_focus_composer();
                    }
                }
            }
            "search" => self.open_form("Search this channel", "", "Search", false, &[("Words", "")], Box::new(|x, f| {
                let (Some((acc, ch)), t) = (x.channel.clone(), f[0].trim().to_string()) else { return };
                if t.is_empty() { return }
                let Some(c) = x.client(acc) else { return };
                go(async move { c.search(&ch, &t).await }, move |a, r| a.results("Found".into(), acc, r))
            })),
            "pins" => {
                let Some((acc, ch)) = self.channel.clone() else { return };
                let Some(c) = self.client(acc) else { return };
                go(async move { c.pins(&ch).await }, move |a, r| a.results("Pinned".into(), acc, r))
            }
            "close-list" => { self.list = None; self.cache.clear(); self.render_chat(); self.ui.invoke_to_end() }
            "status" => self.pick_account("Whose status?", |x, acc| {
                let items = [("Online", Presence::Online), ("Idle", Presence::Idle), ("Do not disturb", Presence::Dnd), ("Invisible", Presence::Offline)].into_iter().map(|(l, p)| { let f: MenuFn = Box::new(move |x| x.set_presence(acc, p)); (l, false, f) });
                let mut v: Vec<(&str, bool, MenuFn)> = items.collect();
                v.push(("Set a status message", false, Box::new(move |x| x.open_form("Status message", "Leave it empty to clear it.", "Save", false, &[("Message", "")], Box::new(move |x, f| { let p = x.acc(acc).map_or(Presence::Online, |a| a.presence); x.run(acc, "Saved", |c| async move { c.set_status(p, f[0].trim()).await }) })))));
                x.open_menu("Status", v)
            }),
            "call" => if let Some((x, c)) = self.channel.clone() { self.join_call(x, c) },
            "leave" => self.end_call(),
            "mute" | "deafen" => {
                let Some(c) = &mut self.call else { return };
                if verb == "mute" { c.muted = !c.muted; if !c.muted { c.deaf = false } } else { c.deaf = !c.deaf; if c.deaf { c.muted = true } }
                if let Some(v) = &c.voice { v.mute(c.muted); v.deaf(c.deaf) }
                self.tell_voice();
                self.render_side();
                self.render_call()
            }
            "share" => self.share(),
            "camera" => self.toggle_camera(),
            "hand" => self.hand(),
            "call-menu" => self.call_menu(),
            "talk" => self.pressed(!a.is_empty()),
            "talk-page" => { self.from_call = self.ui.get_page() == "call"; self.talk_ui(); self.ui.set_page("talk".into()) }
            "talk-set" => self.talk_set(a, b),
            "key-pick" => self.choose_key(a == "talk"),
            "form-gone" => self.form_gone(),
            "mix-open" => self.open_mix(),
            "mix" => self.mix(a, b.parse().unwrap_or(1.0)),
            "noise-menu" => self.noise_menu(),
            "noise" => self.pick_noise(a),
            "compare" => self.compare(),
            "compare-record" => self.compare_record(),
            "compare-play" => self.compare_play(a),
            "compare-close" => self.stop_check(),
            "camera-menu" => self.camera_menu(),
            "battery" => platform::allow_battery(),
            "watch" => {
                let u = a.to_string();
                if let Some(c) = &mut self.call { if let Some(v) = &c.voice { v.watch(&u, Feed::Screen, true) } c.watching.insert(u.clone()); c.big = Some((u, Feed::Screen)) }
                self.ui.set_big_pic(Default::default());
                self.render_call()
            }
            "unwatch" => {
                if let Some(c) = &mut self.call { if let Some((u, f)) = c.big.take() { if f == Feed::Screen { if let Some(v) = &c.voice { v.watch(&u, f, false) } c.watching.remove(&u); c.frames.remove(&(u, f)); } } }
                self.set_full(false);
                self.render_call()
            }
            "tile" => {
                let k = (a.to_string(), if b == "screen" { Feed::Screen } else { Feed::Camera });
                let shown = self.call.as_mut().is_some_and(|c| { let on = c.frames.contains_key(&k); if on { c.big = Some(k) } on });
                if shown { if let Some(c) = &self.call { if let Some(p) = c.big.as_ref().and_then(|k| c.frames.get(k)) { self.ui.set_big_pic(p.clone()) } } self.render_call() } else if let Some(c) = &self.call { let k = key(c.acc, a); self.profile(&k) }
            }
            "fullscreen" => { let on = self.ui.window().is_fullscreen(); self.set_full(!on) }
            "ring-yes" => if let Some((x, c)) = self.split(a) { self.server = None; self.join_call(x, c) },
            "ring-no" => if let Some((x, c)) = self.split(a) {
                let me = self.acc(x).map(|a| a.state.me.clone()).unwrap_or_default();
                if let Some(a) = self.acc_mut(x) { a.state.apply(Event::Ring { channel: c.clone(), from: String::new(), ringing: false }) }
                self.render_side();
                self.run(x, "", |cl| async move { cl.decline_call(&c, &me).await })
            },
            "back" => { self.home(); if !self.accs.is_empty() && (self.channel.is_none() || a == "nav") { self.ui.set_chat_open(false) } self.render() }
            "talk-back" => self.ui.set_page(if self.from_call && self.call.is_some() { "call" } else { "settings" }.into()),
            "back-settings" => self.ui.set_page("settings".into()),
            "add-reset" => { self.login.serial += 1; self.ui.set_add_step(0); self.ui.set_add_note("".into()); self.ui.set_busy(false) }
            "host" => self.host = a.trim().into(),
            "login" => {
                if a.trim().is_empty() || b.is_empty() { return self.ui.set_add_note("Enter both fields".into()) }
                let (user, pass) = (a.trim().to_string(), b.to_string());
                let (n, host, net) = self.begin();
                go(async move { Client::visitor(net, &host)?.login(&user, &pass).await }, move |a, r| a.finish_login(n, net, r))
            }
            "login-code" => {
                let (code, ticket) = (a.replace(' ', ""), self.login.ticket.clone());
                let (n, host, net) = self.begin();
                go(async move { Client::visitor(net, &host)?.login_code(&ticket, &code).await }, move |a, r| a.finish_login(n, net, r))
            }
            "handoff" => {
                let (n, host, net) = self.begin();
                go(async move {
                    let v = Client::visitor(net, &host)?;
                    let rl_core::Outcome::Handoff { code, secret, page, filled } = v.call(rl_core::Call::HandoffStart).await? else { return Err(rl_core::ApiError::local("This network has no codes to approve")) };
                    let c = code.replace('-', "");
                    let shown = if c.len() == 12 && c.is_ascii() { format!("{}-{}", &c[..6], &c[6..]) } else { code.clone() };
                    // Shown for typing on another device, so without the part before the name.
                    let page = page.trim_start_matches("https://").to_string();
                    post(move |a| if a.login.serial == n { a.login.page = filled; a.ui.set_add_code(shown.into()); a.ui.set_add_page(page.into()); a.ui.set_add_step(3) });
                    // Codes last five minutes.
                    for _ in 0..110 {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        if let Some(l) = v.logged(rl_core::Call::HandoffPoll { code: code.clone(), secret: secret.clone() }).await? { return Ok(l) }
                    }
                    Err(rl_core::ApiError::local("The code expired. Start again for a new one."))
                }, move |a, r| { if r.is_err() && a.login.serial == n { a.ui.set_add_step(0) } a.finish_login(n, net, r) })
            }
            "open-web" => {
                let u = self.login.page.clone();
                if u.starts_with("https://") || u.starts_with("http://") { platform::open_url(&u) }
            }
            "copy" => { platform::copy(a); self.toast("Copied") }
            "account-edit" => if let Ok(id) = a.parse() {
                if self.acc(id).is_some_and(|a| !a.cfg.net.full()) { return self.plugin_account(id, "") }
                let n = self.acc(id).and_then(|x| x.state.users.get(&x.state.me)).map(|u| u.name().to_string()).unwrap_or_default();
                self.open_form("Your display name", "Shown to everyone on this network.", "Save", false, &[("Name", &n)], Box::new(move |x, f| x.run(id, "Saved", |c| async move { c.set_display_name(f[0].trim()).await })))
            },
            "sign-out" => if let Ok(id) = a.parse::<u32>() {
                self.open_form("Sign out of this account?", "", "Sign out", true, &[], Box::new(move |x, _| {
                    if let Some(c) = x.client(id) { rt().spawn(async move { let _ = c.logout().await; }); }
                    x.forget_places(id);
                    x.forget(id);
                    x.render()
                }))
            },
            "theme" => { self.store.data.theme = a.into(); self.apply_theme(false); self.save(); self.settings_ui(); self.render() }
            "set" => self.set(a, b),
            "season-menu" => {
                let mut v: Vec<(&str, bool, MenuFn)> = vec![("Follow the calendar", false, Box::new(|x| x.season(None)))];
                for s in theme::SEASONS { v.push((s.name(), false, Box::new(move |x| x.season(Some(*s))))) }
                self.open_menu("Season", v)
            }
            "mic-menu" | "speaker-menu" => {
                let mic = verb == "mic-menu";
                // Asking the sound system can take a moment.
                go(async { tokio::task::spawn_blocking(rl_voice::devices).await.unwrap_or_default() }, move |x, (m, s)| {
                    let list = if mic { m } else { s };
                    let mut v: Vec<(&str, bool, MenuFn)> = vec![("System default", false, Box::new(move |x| x.device(mic, "")))];
                    for d in &list { let n = d.clone(); v.push((d, false, Box::new(move |x| x.device(mic, &n)))) }
                    x.open_menu(if mic { "Microphone" } else { "Speakers" }, v)
                })
            }
            "lock-menu" => {
                let v = LOCK_AFTER.iter().map(|(l, n)| { let b: MenuFn = Box::new(move |x| { x.store.data.lock_after = *n; x.save(); x.settings_ui() }); (*l, false, b) }).collect();
                self.open_menu("Ask for a fingerprint again", v)
            }
            "quality-menu" => {
                let v = [("720p, 15 fps", 720, 15), ("720p, 30 fps", 720, 30), ("1080p, 30 fps", 1080, 30), ("1080p, 60 fps", 1080, 60), ("1440p, 30 fps", 1440, 30)].into_iter().map(|(l, h, f)| { let b: MenuFn = Box::new(move |x| { x.store.data.share_height = h; x.store.data.share_fps = f; x.save(); x.settings_ui() }); (l, false, b) }).collect();
                self.open_menu("Your network may lower this", v)
            }
            "hot" => self.hot(a),
            "find" => self.open_find(),
            "find-search" => self.fill_find(a),
            "find-go" => if let Ok(i) = a.parse() { self.find_go(i) },
            "edit-last" => self.edit_last(),
            "keys" => self.show_keys(),
            "notices" => self.open_notices(),
            "notice" => self.notice_set(a, b),
            "notice-time" => self.notice_time(a),
            "notice-reset" => self.notice_reset(a),
            "plugins" => { self.ui.set_page("plugins".into()); self.plugins_ui() }
            "plugin-open" => self.plugin_page(a),
            "plugin-toggle" => self.plugin_toggle(a),
            "plugin-set" => self.plugin_set(a, b),
            "plugin-button" => self.plugin_button(a),
            "plugin-add" => { self.want_plugin = true; self.picking = cfg!(target_os = "android"); platform::pick_files() }
            "field-pick" => self.field_pick(a, b),
            "connection" => self.open_connection(),
            "conn-save" => self.conn_save(),
            "conn-test" => self.conn_test(),
            "add-net" => self.add_net(a.parse().unwrap_or(0)),
            "add-more" => { let now = Self::read_fields(&self.ui.get_add_fields()); self.fill_fields(now, true) }
            "plugin-login" => self.plugin_login(),
            "reader-copy" => { platform::copy(&self.reading); self.toast("Copied") }
            "console" => {
                self.ui.set_api_path("".into());
                let l = self.api_nets();
                let i = l.iter().position(|n| self.accs.iter().any(|a| a.cfg.net == *n)).unwrap_or(0);
                self.api_open_net(i);
                self.ui.set_page("console".into())
            }
            "api-net" => self.api_open_net(a.parse().unwrap_or(0)),
            "api-search" => self.api_list(a),
            "api-open" => if let Some(e) = a.parse::<usize>().ok().and_then(|i| self.api.get(i)).cloned() { self.api_show(e) },
            "api-close" => { self.ui.set_api_path("".into()); self.api_open = None }
            "api-send" => {
                let Some(e) = self.api_open.clone() else { return };
                let list: Vec<(u32, String)> = self.accs.iter().filter(|x| x.cfg.net == self.api_net).map(|x| (x.id, x.cfg.name.clone())).collect();
                let danger = e.method == "DELETE" || e.path.contains("delete") || e.path.contains("disable");
                let ask = move |x: &mut App, acc: u32| if danger { x.open_form("Send this request?", "It removes something and may not be reversible.", "Send", true, &[], Box::new(move |x, _| x.api_send(acc))) } else { x.api_send(acc) };
                match list.as_slice() {
                    [] => self.toast(&format!("Sign in to {} first", self.api_net.label())),
                    [(id, _)] => ask(self, *id),
                    many => { let v = many.iter().map(|(id, n)| { let id = *id; let f: MenuFn = Box::new(move |x| ask(x, id)); (n.as_str(), false, f) }).collect(); self.open_menu("As which account?", v) }
                }
            }
            "menu" => if let Ok(i) = a.parse::<usize>() {
                let mut m = std::mem::take(&mut self.menu);
                if i < m.len() { m.swap_remove(i)(self) }
            },
            "form" => {
                let v: Vec<String> = self.ui.get_form_fields().iter().map(|f| f.value.to_string()).collect();
                self.ui.set_form_open(false);
                if let Some(f) = self.form.take() { f(self, v) }
            }
            // Android's Back and the Escape key: undo one step at a time.
            "go-back" => {
                if self.locked || self.ui.get_page() == "lock" && !self.ui.get_form_open() { if a == "leave" { platform::background() } return }
                if self.ui.get_mix_open() { self.ui.set_mix_open(false) }
                else if self.ui.get_view_open() && !self.ui.get_form_open() && !self.ui.get_menu_open() { self.ui.set_view_open(false) }
                else if self.ui.get_find_open() { self.ui.set_find_open(false) }
                else if self.ui.get_picker_open() { self.ui.set_picker_open(false) }
                else if self.ui.get_reader_open() && !self.ui.get_menu_open() { self.ui.set_reader_open(false) }
                else if self.ui.get_compare_open() { self.ui.set_compare_open(false) }
                else if self.ui.get_menu_open() { self.ui.set_menu_open(false) }
                else if self.ui.get_form_open() { self.ui.set_form_open(false) }
                else if self.call.as_ref().is_some_and(|c| c.big.is_some()) && self.ui.get_page() == "call" { self.act("unwatch", "", "") }
                else if self.ui.get_page() == "lock" { if a == "leave" { platform::background() } }
                else if self.ui.get_page() == "console" { if self.api_open.is_some() { self.act("api-close", "", "") } else { self.act("back-settings", "", "") } }
                else if self.ui.get_page() == "talk" { self.act("talk-back", "", "") }
                else if matches!(self.ui.get_page().as_str(), "plugins" | "connection" | "notices") { self.act("back-settings", "", "") }
                else if self.ui.get_page() == "plugin" { self.act("plugins", "", "") }
                else if self.list.is_some() { self.act("close-list", "", "") }
                else if self.ui.get_page() == "chat" && self.ui.get_chat_open() && self.in_past() { self.newest() }
                else if self.ui.get_page() != "chat" && !self.accs.is_empty() { self.act("back", "", "") }
                else if self.ui.get_chat_open() && self.ui.get_page() == "chat" { self.ui.set_chat_open(false) }
                else if a == "leave" { platform::background() }
            }
            "unlock" if self.locked => {
                // Everything is still open underneath, so a second copy of the vault checks the password.
                let ok = Vault::new(&platform::data_dir()).open(&platform::Keys, Some(a)).is_ok_and(|r| matches!(r, Opened::Accounts(_)));
                if ok { self.left = None; self.uncover() } else { self.ui.set_lock_note("That's not the password".into()) }
            }
            "unlock" => { self.ui.set_lock_note("".into()); self.unlock(Some(a)); self.apply_stay(); self.settings_ui(); self.render() }
            "lock-reset" => self.open_form("Forget everything?", "This removes your saved sign-ins from this device, and you sign in again.", "Remove them", true, &[], Box::new(|x, _| {
                x.end_call();
                x.vault.erase(&platform::Keys);
                x.drafts.clear();
                x.accs.clear();
                (x.server, x.channel, x.list, x.left) = (None, None, None, None);
                x.cache.clear();
                x.locked = false;
                x.ui.set_locked(false);
                x.home();
                x.lock_ui();
                x.apply_stay();
                x.settings_ui();
                x.render()
            })),
            "app-password" => {
                let set = |x: &mut App, p: Option<String>| {
                    let list: Vec<Account> = x.accs.iter().map(|a| a.cfg.clone()).collect();
                    // The password changes the key, so the fingerprint has to be given the new one.
                    let again = x.vault.has_finger();
                    match x.vault.set_password(&platform::Keys, p.as_deref(), &list) {
                        Ok(()) => x.toast(if p.is_some() { "App password set. You'll need it each time the app starts." } else { "App password removed" }),
                        Err(vault::Error::Other(m)) => x.toast(&m),
                        Err(_) => {}
                    }
                    if again && !x.vault.has_finger() { x.set_finger() }
                    x.lock_ui();
                    x.apply_stay();
                    x.settings_ui()
                };
                if self.vault.has_password() {
                    return self.open_form("Remove the app password?", "Your sign-ins stay encrypted with this device's own key storage, where it has one.", "Remove", true, &[], Box::new(move |x, _| set(x, None)));
                }
                self.open_form("Set an app password", "Even someone with a copy of your files can't open your sign-ins without it. If you forget it, you sign in again.", "Set", false, &[("New password", ""), ("New password again", "")], Box::new(move |x, f| {
                    if f[0] != f[1] { return x.toast("The two didn't match") }
                    if f[0].chars().count() < 8 { return x.toast("Use at least 8 characters") }
                    set(x, Some(f[0].clone()))
                }))
            }
            "page" => { self.page_changed(); self.check_video(); self.meter() }
            "toast-close" => self.ui.set_toast("".into()),
            _ => log::warn!("no action called {verb}"),
        }
    }

    /// The window is in front again: what's on screen now counts as read.
    pub fn came_back(&mut self) {
        self.picking = false;
        if self.locked {
            let Some((t, ms)) = self.left.take() else { return };
            // The first clock stops while the phone sleeps, and the second can be changed.
            let away = t.elapsed().as_millis().max((rl_core::now_ms() - ms).unsigned_abs() as u128);
            if away >= self.store.data.lock_after as u128 * 1000 { return self.ask_finger() }
            self.locked = false;
            self.ui.set_locked(false);
        }
        self.check_video();
        self.meter();
        self.apply_theme(false);
        self.render();
        self.mark_read()
    }

    /// Video nobody can see isn't downloaded or decoded. Sound carries on.
    pub fn check_video(&mut self) {
        let on = self.ui.get_page() == "call" && platform::visible();
        if std::mem::replace(&mut self.video_on, on) == on { return }
        if let Some(v) = self.call.as_ref().and_then(|c| c.voice.as_ref()) { v.show_video(on) }
    }

    pub fn went_away(&mut self) {
        // Android closes the camera of an app that isn't on screen.
        if cfg!(target_os = "android") { if let Some(v) = self.call.as_ref().filter(|c| c.filming).and_then(|c| c.voice.as_ref()) { v.camera(None) } }
        self.check_video();
        self.meter();
        // A finger on the button doesn't come up once another app is in front.
        if cfg!(target_os = "android") { self.pressed(false) }
        plugin::flush_all();
        self.save_drafts();
        self.flush()
    }

    fn set_presence(&mut self, acc: u32, p: Presence) {
        let Some(a) = self.acc_mut(acc) else { return };
        a.presence = p;
        let (me, t) = (a.state.me.clone(), a.state.users.get(&a.state.me).map(|u| u.status_text.clone()).unwrap_or_default());
        a.state.apply(Event::Presence { user: me, presence: p, status: None });
        self.run(acc, "", |c| async move { c.set_status(p, &t).await });
        self.render_side();
    }

    /// On Android a separate process does this. With a lock on, it gets the key once the app has been unlocked.
    pub fn apply_stay(&mut self) {
        let lock = self.vault.locks();
        let locked = lock.0 || lock.1.is_some();
        if locked && !self.vault.keeps() { return }
        platform::stay_key(self.vault.key().filter(|_| locked && self.store.data.stay).as_ref().map_or(&[], |k| k.as_slice()));
        platform::stay(self.store.data.stay);
        self.hold()
    }

    fn season(&mut self, s: Option<theme::Season>) {
        self.store.data.season_preview = s;
        self.apply_theme(true);
        self.save();
        self.settings_ui();
        self.render()
    }

    fn device(&mut self, mic: bool, n: &str) {
        if mic { self.store.data.mic = n.into() } else { self.store.data.speaker = n.into() }
        self.save();
        self.settings_ui()
    }

    fn set(&mut self, k: &str, v: &str) {
        let on = !v.is_empty();
        if k == "finger" { return if on { self.set_finger() } else { self.drop_finger() } }
        let s = &mut self.store.data;
        match k {
            "seasonal" => s.seasonal = on,
            "effects" => s.seasonal_effects = on,
            "images" => s.load_images = on,
            "notify" => s.notifications = on,
            "stay" => s.stay = on,
            "drafts" => s.keep_drafts = on,
            "echo" => s.echo_cancellation = on,
            "gain" => s.auto_gain = on,
            "audio" => s.share_audio = on,
            "scale" => s.font_scale = (s.font_scale + if v == "+" { 0.1 } else { -0.1 }).clamp(0.8, 1.6),
            _ => return,
        }
        if k == "stay" { self.apply_stay() }
        // Turning it off also removes what was kept.
        if k == "drafts" { self.save_drafts() }
        self.save();
        self.apply_theme(on && matches!(k, "seasonal" | "effects"));
        self.settings_ui();
        self.render()
    }
}

/// Whether this try to connect is still the latest.
async fn current(id: u32, round: u32) -> bool {
    let (tx, rx) = tokio::sync::oneshot::channel();
    post(move |a| { let _ = tx.send(a.acc(id).is_some_and(|x| x.round == round)); });
    rx.await.unwrap_or(false)
}

/// What to show for a new message, or nothing when it isn't meant for us or we don't want to be disturbed.
pub fn note(state: &State, presence: Presence, m: &Message, n: &Notices, a: &Account) -> Option<(String, String)> {
    let c = state.channels.get(&m.channel);
    let private = c.is_some_and(|c| c.kind.is_private());
    let blocked = state.users.get(&m.author).is_some_and(|u| u.relation == Relation::Blocked);
    if m.author == state.me || blocked || matches!(presence, Presence::Dnd | Presence::Focus) || n.quiet_at(crate::everyday::minute()) || n.muted(a, state, &m.channel, rl_core::now_ms()) { return None }
    let wanted = match c.map_or(Level::Mentions, |c| n.level(a, state, c)) {
        Level::Nothing => false,
        // Who came and went isn't worth a sound.
        Level::All => private || m.system.is_none(),
        Level::Mentions => m.mentions.contains(&state.me) || m.mention_all && n.everyone || m.system.is_none() && n.has_word(&m.content),
    };
    if !wanted { return None }
    let who = m.author_name.clone().unwrap_or_else(|| state.display_name(c.and_then(|c| c.server.as_deref()), &m.author));
    let title = match c { Some(c) if !private => format!("{who} in #{}", c.name), _ => who };
    let text = if n.hide { "New message".into() } else if m.content.is_empty() { "Sent an attachment".into() } else { rl_core::markup::preview(&m.content, &render::Look { state, server: None, accent: 0 }) };
    Some((title, text))
}

/// Replaces the longest known name at each `@`, `#` or `:`, leaving code alone.
fn swap(text: &str, mut names: Vec<(String, String)>) -> String {
    names.sort_by_key(|n| std::cmp::Reverse(n.0.len()));
    let mut out = String::with_capacity(text.len());
    let mut code = false;
    let mut i = 0;
    while i < text.len() {
        let r = &text[i..];
        let c = r.chars().next().unwrap_or_default();
        if c == '`' { code = !code }
        if !code && matches!(c, '@' | '#' | ':') && !text[..i].ends_with(char::is_alphanumeric) {
            let hit = names.iter().find(|(n, _)| n.len() > 1 && r.starts_with(n.as_str()) && (c == ':' || !r[n.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')));
            if let Some((n, to)) = hit {
                out.push_str(to);
                i += n.len();
                continue;
            }
        }
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Console fields to JSON. Anything that reads as JSON is sent as that, the rest as text.
fn build_body(names: &[String], vals: &[String], method: &str) -> Result<Option<serde_json::Value>, String> {
    if method == "GET" { return Ok(None) }
    if let Some(raw) = vals.get(names.len()).map(|v| v.trim()).filter(|v| !v.is_empty()) {
        return serde_json::from_str(raw).map(Some).map_err(|e| format!("The JSON has a mistake: {e}"));
    }
    let mut o = serde_json::Map::new();
    for (n, v) in names.iter().zip(vals) {
        let need = n.ends_with('*');
        let n = n.trim_end_matches('*');
        if v.is_empty() { if need { return Err(format!("Fill in {n}")) } continue }
        // Long digit runs are IDs, which both networks send as text.
        let id = v.len() > 15 && v.bytes().all(|b| b.is_ascii_digit());
        let j = if id { None } else { serde_json::from_str(v).ok() };
        o.insert(n.into(), j.unwrap_or_else(|| v.clone().into()));
    }
    Ok(if o.is_empty() && method == "DELETE" { None } else { Some(o.into()) })
}

pub fn platform_focused(ui: &Ui) -> bool {
    #[cfg(target_os = "android")]
    { let _ = ui; platform::visible() }
    #[cfg(not(target_os = "android"))]
    {
        use slint::winit_030::WinitWindowAccessor;
        ui.window().with_winit_window(|w| w.has_focus()).unwrap_or(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_become_ids() {
        let n = || vec![("@dave".to_string(), "<@1>".to_string()), ("@dave jones".into(), "<@2>".into()), (":pog:".into(), "<:pog:9>".into())];
        assert_eq!(swap("hi @dave jones and @dave, :pog:", n()), "hi <@2> and <@1>, <:pog:9>");
        assert_eq!(swap("mail@dave `@dave` @davey", n()), "mail@dave `@dave` @davey");
    }
    #[test]
    fn console_bodies() {
        let b = |v: &[&str]| build_body(&["name*", "count", "id"].map(String::from), &v.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "POST");
        assert_eq!(b(&["x", "3", "1189375200000092608", ""]).unwrap().unwrap().to_string(), r#"{"count":3,"id":"1189375200000092608","name":"x"}"#);
        assert!(b(&["", "", "", ""]).is_err());
        assert_eq!(b(&["", "", "", "{\"a\":1}"]).unwrap().unwrap()["a"], 1);
        assert!(b(&["x", "", "", "{oops"]).is_err());
    }
}
