//! Plugins in the app: turning them on, their page, their menu entries and what they send back.

use crate::{app::{go, post, rt, App, MenuFn}, platform, FormField, PluginItem, PluginButton};
use rl_core::{markup, plugin::{self, api::{Answer, Can, Field, FieldKind, Manifest, Place, Req, Seen, SeenKind, Target, Values}, Plugin, Session}, settings::{Account, PluginChoice}, Event, Message, Net};
use slint::{Model, ModelRc, VecModel};
use std::{borrow::Cow, path::PathBuf, sync::Arc};

/// Come with the app. The first two are on from the start, the others off until someone turns them on.
const INCLUDED: [(&str, &[u8]); 5] = [("fluxer", include_bytes!(concat!(env!("OUT_DIR"), "/fluxer.wasm"))), ("stoat", include_bytes!(concat!(env!("OUT_DIR"), "/stoat.wasm"))), ("irc", include_bytes!(concat!(env!("OUT_DIR"), "/irc.wasm"))), ("mumble", include_bytes!(concat!(env!("OUT_DIR"), "/mumble.wasm"))), ("chat-log", include_bytes!(concat!(env!("OUT_DIR"), "/logger.wasm")))];

fn from_the_start(id: &str) -> bool { matches!(id, "fluxer" | "stoat") }

fn dir() -> PathBuf { platform::data_dir().join("plugins") }

/// What the app keeps on each plugin it knows, running or not.
pub struct Known { pub manifest: Manifest, pub included: bool, hash: String, code: Cow<'static, [u8]> }

pub fn known(choices: &[PluginChoice]) -> Vec<Known> {
    let mut v: Vec<Known> = INCLUDED.iter().filter_map(|(_, c)| Some(Known { manifest: plugin::manifest(c).ok()?, included: true, hash: plugin::hash(c), code: Cow::Borrowed(*c) })).collect();
    for c in choices {
        if v.iter().any(|k| k.manifest.id == c.id) { continue }
        let Ok(code) = std::fs::read(dir().join(&c.id).join("plugin.wasm")) else { continue };
        if let Ok(m) = plugin::manifest(&code) { if m.id == c.id { v.push(Known { hash: plugin::hash(&code), manifest: m, included: false, code: Cow::Owned(code) }) } }
    }
    v
}

/// Whether it may run: turned on, and still what the person agreed to. What's on from the start is
/// part of what they installed.
fn agreed(k: &Known, c: &PluginChoice) -> bool { c.on && (k.included && from_the_start(&c.id) || c.granted == k.manifest.permissions && (k.included || c.hash == k.hash)) }

fn choice_of(l: &[PluginChoice], id: &str) -> PluginChoice { l.iter().find(|c| c.id == id).cloned().unwrap_or_else(|| PluginChoice { id: id.into(), on: from_the_start(id), ..Default::default() }) }

/// For Android's background service: loads the networks that can be signed in to twice.
#[cfg(any(target_os = "android", test))]
pub fn load_networks(dir: &std::path::Path, l: &[PluginChoice]) {
    for k in known(l) {
        let c = choice_of(l, &k.manifest.id);
        if !agreed(&k, &c) || !k.manifest.network.as_ref().is_some_and(|n| n.parallel) { continue }
        if let Err(e) = plugin::load(k.code, k.included, &dir.join("plugins"), c.settings) { log::warn!("{}: {e}", k.manifest.name) }
    }
}

fn row(f: &Field, value: &str) -> FormField {
    FormField { id: f.id.as_str().into(), label: f.label.as_str().into(), value: value.into(), secret: f.kind == FieldKind::Secret, hint: f.hint.as_str().into(), note: f.note.as_str().into(), kind: match f.kind { FieldKind::Text | FieldKind::Secret => 0, FieldKind::Toggle => 1, FieldKind::Choice => 2, FieldKind::Suggest => 3 } }
}

impl App {
    // ------------------------------------------------------------ on and off

    fn choice(&mut self, id: &str) -> &mut PluginChoice {
        let l = &mut self.store.data.plugins;
        let i = l.iter().position(|c| c.id == id).unwrap_or_else(|| { l.push(PluginChoice { id: id.into(), on: from_the_start(id), ..Default::default() }); l.len() - 1 });
        &mut l[i]
    }

    /// At the start: everything that was on and hasn't changed since.
    pub fn load_plugins(&mut self) {
        self.known = known(&self.store.data.plugins);
        for i in 0..self.known.len() {
            let k = &self.known[i];
            let c = choice_of(&self.store.data.plugins, &k.manifest.id);
            if agreed(k, &c) { self.run_plugin(i) } else if c.on { let n = k.manifest.name.clone(); self.choice(&c.id).on = false; self.toast(&format!("{n} changed since you allowed it, so it's off. Turn it on again in Settings, Plugins.")) }
        }
    }

    fn run_plugin(&mut self, i: usize) {
        let k = &self.known[i];
        let set = choice_of(&self.store.data.plugins, &k.manifest.id).settings;
        match plugin::load(k.code.clone(), k.included, &dir(), set) {
            Ok(p) => {
                if p.manifest.permissions.messages || p.manifest.network.is_none() { self.watch_with(&p) }
                let ids: Vec<u32> = self.accs.iter().filter(|a| a.cfg.net == Net::plugin(&p.manifest.id)).map(|a| a.id).collect();
                for id in ids { self.reconnect(id) }
            }
            Err(e) => self.toast(&e),
        }
        self.nets_ui();
        self.hold()
    }

    /// Starts the copy that isn't tied to an account.
    fn watch_with(&mut self, p: &Arc<Plugin>) {
        let id = p.manifest.id.clone();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        match Session::start(&id, None, tx) {
            Ok(s) => { self.hooks.retain(|h| h.0 != id); self.hooks.push((id.clone(), s)); }
            Err(e) => return self.toast(&e.to_string()),
        }
        rt().spawn(async move {
            while let Some(e) = rx.recv().await {
                let id = id.clone();
                post(move |a| match e { Event::Show(x) => a.plugin_says(None, &id, x), Event::Notify { title, text } => platform::notify(&title, &text), Event::Disconnected(m) => a.toast(&m), _ => {} })
            }
        });
    }

    fn stop_plugin(&mut self, id: &str) {
        self.hooks.retain(|h| h.0 != id);
        plugin::unload(id, "The plugin was turned off");
        let net = Net::plugin(id);
        let ids: Vec<u32> = self.accs.iter().filter(|a| a.cfg.net == net).map(|a| a.id).collect();
        for i in ids { self.reconnect(i) }
        self.nets_ui();
        self.hold()
    }

    pub fn plugin_toggle(&mut self, id: &str) {
        let Some(i) = self.known.iter().position(|k| k.manifest.id == id) else { return };
        if self.choice(id).on {
            self.choice(id).on = false;
            self.stop_plugin(id);
            self.save();
            return self.plugins_ui();
        }
        self.ask_plugin(i)
    }

    fn ask_plugin(&mut self, i: usize) {
        let k = &self.known[i];
        let (m, id) = (k.manifest.clone(), k.manifest.id.clone());
        let list = plugin::explain(&m);
        let worry = list.iter().any(|x| x.1);
        let mut t = format!("It will be able to:\n{}", list.iter().map(|x| format!("• {}", x.0)).collect::<Vec<_>>().join("\n"));
        t += "\n\nIt can never see your passwords or sign-ins for other networks, or open other files.";
        if !k.included { t += &format!("\n\nThis plugin was made by someone else ({}). Only go on if you trust where you got it.", if m.author.is_empty() { "no name given" } else { &m.author }) }
        self.open_form(&format!("Turn on {}?", m.name), &t, "Turn on", worry && !k.included, &[], Box::new(move |x, _| {
            let Some(i) = x.known.iter().position(|k| k.manifest.id == id) else { return };
            let (hash, granted) = (x.known[i].hash.clone(), x.known[i].manifest.permissions.clone());
            let c = x.choice(&id);
            (c.on, c.hash, c.granted) = (true, hash, granted);
            x.save();
            x.run_plugin(i);
            x.plugins_ui();
            if x.known[i].manifest.network.is_some() && !x.accs.iter().any(|a| a.cfg.net == Net::plugin(&id)) { let n = x.known[i].manifest.name.clone(); x.toast(&format!("{n} is on. Add an account to use it.")) }
        }))
    }

    /// A `.wasm` file the person picked.
    pub fn plugin_file(&mut self, data: Vec<u8>) {
        let m = match plugin::manifest(&data) { Ok(m) => m, Err(e) => return self.toast(&e) };
        // Taking over the name of one that comes with the app would hand it that one's accounts.
        if INCLUDED.iter().any(|i| i.0 == m.id) || m.name.trim().eq_ignore_ascii_case("irc") || self.known.iter().any(|k| k.included && k.manifest.name.eq_ignore_ascii_case(m.name.trim())) { return self.toast("This plugin uses the name of one that comes with the app") }
        let id = m.id.clone();
        let old = self.known.iter().find(|k| k.manifest.id == id);
        if let Some(o) = old {
            if o.hash == plugin::hash(&data) { return self.toast("That plugin is already here") }
            let has = self.accs.iter().any(|a| a.cfg.net == Net::plugin(&id));
            let t = format!("You have {} {} by {}. This file is {} by {}.{}", o.manifest.name, o.manifest.version, o.manifest.author, m.version, m.author, if has { "\n\nIt will get the sign-ins you gave the old one." } else { "" });
            return self.open_form("Replace the plugin?", &t, "Replace", true, &[], Box::new(move |x, _| x.keep_plugin(m, data)));
        }
        self.keep_plugin(m, data)
    }

    fn keep_plugin(&mut self, m: Manifest, data: Vec<u8>) {
        let id = m.id.clone();
        self.stop_plugin(&id);
        let to = dir().join(&id);
        let r = std::fs::create_dir_all(&to).and_then(|_| std::fs::write(to.join("plugin.wasm"), &data));
        if let Err(e) = r { return self.toast(&format!("Couldn't keep the plugin: {e}")) }
        let c = self.choice(&id);
        (c.on, c.hash) = (false, plugin::hash(&data));
        self.save();
        self.known = known(&self.store.data.plugins);
        self.plugins_ui();
        if let Some(i) = self.known.iter().position(|k| k.manifest.id == id) { self.ask_plugin(i) }
    }

    fn remove_plugin(&mut self, id: &str) {
        let net = Net::plugin(id);
        self.stop_plugin(id);
        let ids: Vec<u32> = self.accs.iter().filter(|a| a.cfg.net == net).map(|a| a.id).collect();
        for i in ids { self.forget(i) }
        self.store.data.plugins.retain(|c| c.id != id);
        self.known.retain(|k| k.manifest.id != id);
        // Made from an id that was checked to be nothing but letters, digits and dashes.
        let _ = std::fs::remove_dir_all(dir().join(id));
        self.save();
        self.ui.set_page("plugins".into());
        self.plugins_ui();
        self.toast("Plugin removed")
    }

    /// Whether anything needs the app itself to stay awake in the background.
    pub fn hold(&mut self) {
        let need = self.store.data.stay && (!self.hooks.is_empty() || self.accs.iter().any(|a| plugin::network(a.cfg.net.id()).is_some_and(|n| !n.parallel)));
        platform::hold(need)
    }

    // ------------------------------------------------------------ its pages

    pub fn plugins_on(&self) -> usize { self.known.iter().filter(|k| choice_of(&self.store.data.plugins, &k.manifest.id).on).count() }

    pub fn plugins_ui(&mut self) {
        let on = |id: &str| choice_of(&self.store.data.plugins, id).on;
        let v: Vec<PluginItem> = self.known.iter().map(|k| PluginItem { id: k.manifest.id.as_str().into(), name: k.manifest.name.as_str().into(), about: k.manifest.about.as_str().into(), note: format!("{}{}", k.manifest.version, if k.included { ", comes with the app".into() } else { format!(", by {}", k.manifest.author) }).into(), on: on(&k.manifest.id) }).collect();
        self.ui.set_plugins(ModelRc::new(VecModel::from(v)));
        if self.ui.get_page() == "plugin" { let id = self.plugin_open.clone(); self.plugin_page(&id) }
    }

    pub fn plugin_page(&mut self, id: &str) {
        let Some(k) = self.known.iter().find(|k| k.manifest.id == id) else { return };
        let on = choice_of(&self.store.data.plugins, &id).on;
        let m = k.manifest.clone();
        let included = k.included;
        self.plugin_open = id.into();
        let set = plugin::get(id).map(|p| p.settings()).unwrap_or_default();
        let ui = &self.ui;
        ui.set_plugin_name(m.name.as_str().into());
        ui.set_plugin_about(m.about.as_str().into());
        ui.set_plugin_can(plugin::explain(&m).iter().map(|x| format!("• {}", x.0)).collect::<Vec<_>>().join("\n").into());
        ui.set_plugin_on(on);
        ui.set_plugin_fields(ModelRc::new(VecModel::from(if on { m.settings.iter().map(|f| row(f, set.get(&f.id).map(String::as_str).unwrap_or_default())).collect() } else { vec![] })));
        let mut b: Vec<PluginButton> = vec![];
        if on {
            if m.network.is_some() { b.push(PluginButton { id: "account".into(), label: format!("Add {} {} account", if m.name.starts_with(['A', 'E', 'I', 'O', 'U']) { "an" } else { "a" }, m.name).into(), ..Default::default() }) }
            b.extend(m.menus.iter().filter(|x| x.at == Place::Plugin).map(|x| PluginButton { id: format!("menu:{}", x.id).into(), label: x.label.as_str().into(), danger: x.danger }));
            if m.permissions.files { b.push(PluginButton { id: "files".into(), label: if cfg!(target_os = "android") { "Save a copy of its files" } else { "Open its folder" }.into(), ..Default::default() }) }
        }
        b.push(PluginButton { id: "toggle".into(), label: if on { "Turn off" } else { "Turn on" }.into(), ..Default::default() });
        if !included { b.push(PluginButton { id: "remove".into(), label: "Remove this plugin".into(), danger: true }) }
        ui.set_plugin_buttons(ModelRc::new(VecModel::from(b)));
        ui.set_page("plugin".into())
    }

    pub fn plugin_set(&mut self, k: &str, v: &str) {
        let id = self.plugin_open.clone();
        self.choice(&id).settings.insert(k.into(), v.into());
        if let Some(p) = plugin::get(&id) { p.set(k, v) }
        self.save()
    }

    pub fn plugin_button(&mut self, b: &str) {
        let id = self.plugin_open.clone();
        if let Some(m) = b.strip_prefix("menu:") { return self.plugin_menu(None, &id, m, Target::default()) }
        match b {
            "toggle" => self.plugin_toggle(&id),
            "account" => { let i = self.nets().iter().position(|n| *n == Net::plugin(&id)).unwrap_or(0) as i32; self.add_net(i); self.ui.set_page("add".into()) }
            "files" => if let Some(p) = plugin::get(&id) { p.flush(); platform::show_files(&p.files(), &format!("{id}.zip")) },
            "remove" => self.open_form("Remove this plugin?", "Its settings, files and accounts are deleted from this device.", "Remove", true, &[], Box::new(move |x, _| x.remove_plugin(&id))),
            _ => {}
        }
    }

    /// The suggestions of a field in one of the lists on screen.
    pub fn field_pick(&mut self, list: &str, id: &str) {
        if list == "conn" { return self.conn_pick(id) }
        if list == "notice" { return self.notice_time(id) }
        let choices = match list {
            "plugin" => self.known.iter().find(|k| k.manifest.id == self.plugin_open).and_then(|k| k.manifest.settings.iter().find(|f| f.id == id)).map(|f| f.choices.clone()),
            _ => (if list == "add" { &self.add_fields } else { &self.form_fields }).iter().find(|f| f.id == id).map(|f| f.choices.clone()),
        }.unwrap_or_default();
        let (list, id) = (list.to_string(), id.to_string());
        let v = choices.iter().map(|c| { let (l, i, c2) = (list.clone(), id.clone(), c.clone()); let f: MenuFn = Box::new(move |x| x.field_set(&l, &i, &c2)); (c.as_str(), false, f) }).collect();
        self.open_menu("", v)
    }

    fn field_set(&mut self, list: &str, id: &str, v: &str) {
        let m = match list { "plugin" => self.ui.get_plugin_fields(), "add" => self.ui.get_add_fields(), _ => self.ui.get_form_fields() };
        for i in 0..m.row_count() { if let Some(mut f) = m.row_data(i).filter(|f| f.id == id) { f.value = v.into(); m.set_row_data(i, f) } }
        if list == "plugin" { self.plugin_set(id, v) }
    }

    // ------------------------------------------------------------ accounts

    /// Every network people can sign in to, in the order of the buttons.
    pub fn nets(&self) -> Vec<Net> {
        self.known.iter().filter(|k| k.manifest.network.is_some() && plugin::get(&k.manifest.id).is_some()).map(|k| Net::plugin(&k.manifest.id)).collect()
    }
    pub fn nets_ui(&mut self) {
        let v: Vec<slint::SharedString> = self.nets().iter().map(|n| n.label().into()).collect();
        let n = v.len() as i32;
        self.ui.set_add_nets(ModelRc::new(VecModel::from(v)));
        self.add_net(self.ui.get_add_net().clamp(0, (n - 1).max(0)))
    }

    pub fn add_net(&mut self, i: i32) {
        self.ui.set_add_net(i);
        self.act("add-reset", "", "");
        let n = self.nets().get(i as usize).copied();
        let net = n.and_then(|n| plugin::network(n.id()));
        let full = net.as_ref().filter(|n| n.full);
        self.ui.set_add_kind(full.map_or(if net.is_some() { 2 } else { 3 }, |n| !n.handoff as i32));
        self.ui.set_add_login(full.map(|n| n.login.clone()).unwrap_or_default().into());
        self.ui.set_add_name(n.map_or("", Net::label).into());
        self.add_fields = net.as_ref().map(|n| n.fields.clone()).unwrap_or_default();
        self.ui.set_add_about(net.map(|n| n.about).unwrap_or_default().into());
        self.fill_fields(Values::new(), false)
    }

    /// The main fields, then the rest once someone wants them.
    pub fn fill_fields(&mut self, now: Values, all: bool) {
        self.ui.set_add_more(!all && self.add_fields.iter().any(|f| f.advanced));
        let v: Vec<FormField> = self.add_fields.iter().filter(|f| all || !f.advanced).map(|f| row(f, now.get(&f.id).map_or(f.default.as_str(), String::as_str))).collect();
        self.ui.set_add_fields(ModelRc::new(VecModel::from(v)))
    }
    pub fn read_fields(m: &ModelRc<FormField>) -> Values { m.iter().map(|f| (f.id.to_string(), f.value.to_string())).collect() }

    /// Checks what was filled in. Whatever wasn't shown has its default.
    fn account_of(fields: &[Field], mut v: Values) -> Result<Values, String> {
        for f in fields {
            let x = v.entry(f.id.clone()).or_insert_with(|| f.default.clone());
            if f.kind != FieldKind::Secret { *x = x.trim().to_string() }
            if f.required && x.is_empty() { return Err(format!("Fill in \"{}\"", f.label)) }
        }
        // `irc://server:6697/` is how addresses get pasted.
        if let Some(s) = v.get("server").cloned() {
            let s = s.split_once("://").map_or(s.as_str(), |x| x.1).split('/').next().unwrap_or_default().to_string();
            let (host, port) = match s.rsplit_once(':') { Some((h, p)) if !h.contains(':') && p.parse::<u16>().is_ok() => (h.to_string(), Some(p.to_string())), _ => (s.trim_matches(['[', ']']).to_string(), None) };
            if host.is_empty() || host.contains(char::is_whitespace) { return Err("That doesn't look like a server address".into()) }
            v.insert("server".into(), host);
            if let (Some(p), Some(x)) = (port, v.get_mut("port")) { if x.is_empty() { *x = p } }
        }
        Ok(v)
    }

    pub fn plugin_login(&mut self) {
        let Some(net) = self.nets().get(self.ui.get_add_net() as usize).copied() else { return };
        let v = match Self::account_of(&self.add_fields.clone(), Self::read_fields(&self.ui.get_add_fields())) { Ok(v) => v, Err(e) => return self.ui.set_add_note(e.into()) };
        let get = |k: &str| v.get(k).cloned().unwrap_or_default();
        let (origin, name) = (get("server"), Some(get("nick")).filter(|n| !n.is_empty()).unwrap_or_else(|| net.label().into()));
        self.signed_in(Account { net, origin, token: serde_json::to_string(&v).unwrap_or_default(), name });
        if let Some(a) = self.accs.iter_mut().filter(|a| a.cfg.net == net).last() { a.fresh = true }
        self.hold()
    }

    /// Changes the sign-in of an account a plugin runs.
    pub fn plugin_account(&mut self, acc: u32, why: &str) {
        let Some(a) = self.acc(acc) else { return };
        let Some(n) = plugin::network(a.cfg.net.id()) else { return self.toast("Turn its plugin on first") };
        let now: Values = serde_json::from_str(&a.cfg.token).unwrap_or_default();
        let (fields, old) = (n.fields.clone(), now.clone());
        self.open_fields(&format!("{} on {}", a.cfg.name, a.cfg.net.label()), why, "Save and reconnect", false, fields.iter().map(|f| (f.clone(), now.get(&f.id).cloned().unwrap_or_default())).collect(), Box::new(move |x, v| {
            let mut all = old;
            all.extend(fields.iter().map(|f| f.id.clone()).zip(v));
            match Self::account_of(&fields, all) {
                Ok(v) => {
                    if let Some(a) = x.acc_mut(acc) { a.cfg.origin = v.get("server").cloned().unwrap_or_default(); a.cfg.token = serde_json::to_string(&v).unwrap_or_default(); a.fresh = true }
                    x.save_accounts(); x.reconnect(acc); x.settings_ui()
                }
                Err(e) => x.toast(&e),
            }
        }))
    }

    /// A server whose certificate nobody vouches for, or that shows another one than before.
    pub fn ask_trust(&mut self, acc: u32, print: &str, changed: bool) {
        let Some(a) = self.acc(acc) else { return };
        let now: Values = serde_json::from_str(&a.cfg.token).unwrap_or_default();
        let host = now.get("server").cloned().unwrap_or_default();
        let shown = print.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).to_uppercase()).collect::<Vec<_>>().join(" ");
        let (title, text) = if changed {
            (format!("{host} has changed"), format!("It shows another certificate than the one you trusted. Its owner may have made a new one, or someone is in between and could listen in and read your password. Ask the owner before you go on.

Its fingerprint is now:
{shown}"))
        } else {
            (format!("Trust {host}?"), format!("This server made its own certificate, as many do, so nobody can vouch for it. If the owner can tell you its fingerprint, compare it. After this the app accepts only this one.

{shown}"))
        };
        let print = print.to_string();
        self.open_form(&title, &text, if changed { "Trust the new one" } else { "Trust it" }, changed, &[], Box::new(move |x, _| {
            let Some(a) = x.acc_mut(acc) else { return };
            // Whatever changed meanwhile stays.
            let mut v: Values = serde_json::from_str(&a.cfg.token).unwrap_or_default();
            v.insert("pin".into(), print);
            a.cfg.token = serde_json::to_string(&v).unwrap_or_default();
            a.fresh = true;
            x.save_accounts();
            x.reconnect(acc)
        }))
    }

    pub fn open_fields(&mut self, title: &str, note: &str, button: &str, danger: bool, fields: Vec<(Field, String)>, f: crate::app::FormFn) {
        self.open_form(title, note, button, danger, &[], f);
        self.ui.set_form_fields(ModelRc::new(VecModel::from(fields.iter().map(|(f, v)| row(f, v)).collect::<Vec<_>>())));
        self.form_fields = fields.into_iter().map(|f| f.0).collect();
    }

    // ------------------------------------------------------------ menus

    /// Every plugin's entries for one kind of menu.
    pub fn plugin_entries(&self, at: Place, acc: u32, t: &Target) -> Vec<(String, bool, MenuFn)> {
        let mut v: Vec<(String, bool, MenuFn)> = vec![];
        let own = self.acc(acc).and_then(|a| plugin::get(a.cfg.net.id()));
        let from = own.into_iter().map(|p| (Some(acc), p)).chain(self.hooks.iter().map(|h| (None, h.1.plugin().clone())));
        for (acc, p) in from {
            for m in p.manifest.menus.iter().filter(|m| m.at == at) {
                let (id, menu, t) = (p.manifest.id.clone(), m.id.clone(), t.clone());
                v.push((m.label.clone(), m.danger, Box::new(move |x| x.plugin_menu(acc, &id, &menu, t))))
            }
        }
        v
    }

    /// Runs an entry, after its questions.
    fn plugin_menu(&mut self, acc: Option<u32>, plugin: &str, menu: &str, t: Target) {
        let Some(m) = plugin::get(plugin).and_then(|p| p.manifest.menus.iter().find(|m| m.id == menu).cloned()) else { return self.plugin_ask(acc, plugin, menu, t, Values::new()) };
        if m.form.is_empty() && !m.danger { return self.plugin_ask(acc, plugin, menu, t, Values::new()) }
        let (p, ids) = (plugin.to_string(), m.form.iter().map(|f| f.id.clone()).collect::<Vec<_>>());
        let need: Vec<bool> = m.form.iter().map(|f| f.required).collect();
        let id = m.id.clone();
        self.open_fields(&m.label, &m.note, if m.danger { &m.label } else { "OK" }, m.danger, m.form.iter().map(|f| (f.clone(), f.default.clone())).collect(), Box::new(move |x, v| {
            if v.iter().zip(&need).any(|(v, n)| *n && v.trim().is_empty()) { return }
            x.plugin_ask(acc, &p, &id, t, ids.into_iter().zip(v).collect())
        }))
    }

    pub fn plugin_ask(&mut self, acc: Option<u32>, plugin: &str, menu: &str, target: Target, values: Values) {
        let r = Req::Menu { id: menu.into(), target: target.clone(), values };
        let name = plugin.to_string();
        let done = move |a: &mut App, r: rl_core::Result<Answer>| match r { Ok(x) => { a.last_target = target; a.plugin_says(acc, &name, x) } Err(e) => a.toast(&e.to_string()) };
        match acc {
            Some(id) => { let Some(c) = self.client(id) else { return self.toast("Not connected yet") }; go(async move { c.ask(r).await }, done) }
            None => { let Some(s) = self.hooks.iter().find(|h| h.0 == plugin).map(|h| h.1.clone()) else { return self.toast("Turn the plugin on first") }; go(async move { s.ask(r).await }, done) }
        }
    }

    /// Shows what a plugin answered.
    pub fn plugin_says(&mut self, acc: Option<u32>, plugin: &str, a: Answer) {
        match a {
            Answer::Toast { text } => self.toast(&text.chars().take(400).collect::<String>()),
            Answer::Text { title, text } => self.read(&title, &text),
            Answer::Open { channel } => if let Some(acc) = acc { self.open_soon(acc, channel, 0) },
            Answer::Pick { title, items } => {
                let t = self.last_target.clone();
                let items: Vec<_> = items.into_iter().take(300).collect();
                let v = items.iter().map(|c| { let (p, m, v, t) = (plugin.to_string(), c.menu.clone(), c.values.clone(), t.clone()); let f: MenuFn = Box::new(move |x| x.plugin_ask(acc, &p, &m, t, v)); (c.label.as_str(), false, f) }).collect();
                self.open_menu(&title, v)
            }
            _ => {}
        }
    }

    /// The channel itself can be a moment behind the news that it's there.
    pub fn open_soon(&mut self, acc: u32, id: String, tries: u8) {
        if self.acc(acc).is_some_and(|a| a.state.channels.contains_key(&id)) { return self.open_channel(acc, &id) }
        if tries < 20 { slint::Timer::single_shot(std::time::Duration::from_millis(100), move || crate::app::with(move |a| a.open_soon(acc, id, tries + 1))) }
    }

    /// A page of text to read, search with the eyes and copy.
    pub fn read(&mut self, title: &str, text: &str) {
        let lines: Vec<slint::SharedString> = text.lines().map(|l| l.chars().filter(|c| !rl_core::safety::sneaky(*c)).take(2000).collect::<String>().into()).collect();
        self.reading = text.into();
        self.ui.set_reader_title(title.into());
        self.ui.set_reader_lines(ModelRc::new(VecModel::from(lines)));
        self.ui.set_reader_open(true)
    }

    pub fn can(&self, acc: u32, c: Can) -> bool { self.acc(acc).is_some_and(|a| match &a.client { Some(x) => x.can(&a.state, c), None => a.cfg.net.full() }) }

    // ------------------------------------------------------------ messages passing by

    /// Tells plugins that watch messages, once for each.
    pub fn show_plugins(&mut self, acc: u32, kind: SeenKind, m: &Message) {
        if self.hooks.iter().all(|h| !h.1.plugin().manifest.permissions.messages) { return }
        let once = (acc, m.id.clone(), kind == SeenKind::New);
        if kind == SeenKind::New { if self.passed.contains(&once) { return } self.passed.push_back(once); if self.passed.len() > 300 { self.passed.pop_front(); } }
        let Some(a) = self.acc(acc) else { return };
        let Some(c) = a.state.channels.get(&m.channel) else { return };
        let server = c.server.as_deref();
        let author = m.author_name.clone().unwrap_or_else(|| if m.author.is_empty() { String::new() } else { a.state.display_name(server, &m.author) });
        let s = Seen {
            kind, account: format!("{} on {}", a.cfg.name, a.cfg.net.label()), network: if !a.cfg.net.full() || a.cfg.origin.is_empty() { a.cfg.net.label().into() } else { format!("{} ({})", a.cfg.net.label(), a.cfg.origin.split("://").last().unwrap_or_default()) },
            server: server.and_then(|s| a.state.servers.get(s)).map(|s| s.name.clone()).unwrap_or_default(), channel: a.state.channel_name(c), channel_id: c.id.clone(), private: c.kind.is_private(), id: m.id.clone(), author,
            text: match &m.system { Some(t) => t.clone(), None if m.content.contains(['<', ':']) && a.cfg.net.full() => self.decode(acc, &m.content), None => m.content.clone() },
            time: m.time, mine: m.author == a.state.me, system: m.system.is_some(), files: m.attachments.iter().map(|f| (f.name.clone(), f.url.clone())).collect(),
        };
        for (_, h) in self.hooks.iter().filter(|h| h.1.plugin().manifest.permissions.messages) { h.seen(s.clone()) }
    }

    /// Edits and deletions, while the old text is still known.
    pub fn show_change(&mut self, acc: u32, e: &Event) {
        if self.hooks.is_empty() { return }
        let old = |a: &App, ch: &str, id: &str| a.acc(acc).and_then(|x| x.state.msg(ch, id)).cloned();
        match e {
            Event::MessageEdit(m) => if old(self, &m.channel, &m.id).is_some_and(|o| o.content != m.content) { self.show_plugins(acc, SeenKind::Edited, m) },
            Event::MessagePatch { channel, id, content: Some(c), edited: true, .. } | Event::Rewrite { channel, id, text: c, .. } => if let Some(mut o) = old(self, channel, id) { if o.content != *c { o.content = c.clone(); self.show_plugins(acc, SeenKind::Edited, &o) } },
            Event::MessageGone { channel, ids } => for id in ids { let m = old(self, channel, id).unwrap_or_else(|| Message { id: id.clone(), channel: channel.clone(), ..Default::default() }); self.show_plugins(acc, SeenKind::Deleted, &m) },
            _ => {}
        }
    }

    /// Chips for the `/` commands of the network the open channel is on.
    pub fn commands(&self, typed: &str) -> Vec<(String, String)> {
        let Some((acc, _)) = &self.channel else { return vec![] };
        let Some(id) = self.acc(*acc).map(|a| a.cfg.net.id()) else { return vec![] };
        let q = typed.trim_start_matches('/').to_lowercase();
        plugin::network(id).map(|n| n.commands).unwrap_or_default().into_iter().filter(|c| c.name.starts_with(&q)).take(10).map(|c| (format!("/{} {}", c.name, c.args), format!("/{} ", c.name))).collect()
    }
}

/// Coloured text from a plugin, made readable on the theme.
pub fn spans(l: &[rl_core::plugin::api::Span], back: u32, dark: bool) -> String {
    markup::spans(l, &|c| rl_core::theme::readable(c, back, dark).map(|c| format!("#{c:06x}")))
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_included_ones_are_sound_and_ask_first() {
        let k = known(&[]);
        assert_eq!(k.iter().map(|k| k.manifest.id.as_str()).collect::<Vec<_>>(), ["fluxer", "stoat", "irc", "mumble", "chat-log"]);
        // Fluxer and Stoat are there from the start, and nothing else is.
        assert_eq!(k.iter().map(|x| agreed(x, &choice_of(&[], &x.manifest.id))).collect::<Vec<_>>(), [true, true, false, false, false]);
        assert!(!agreed(&k[0], &choice_of(&[PluginChoice { id: "fluxer".into(), ..Default::default() }], "fluxer")), "off stays off");
        for x in &k[2..] {
            let c = PluginChoice { id: x.manifest.id.clone(), on: true, ..Default::default() };
            assert!(!agreed(x, &c), "nothing was agreed to yet");
            let mut yes = PluginChoice { granted: x.manifest.permissions.clone(), ..c };
            assert!(agreed(x, &yes));
            yes.granted.connect.push("other.example:1".into());
            assert!(!agreed(x, &yes), "different permissions ask again");
        }
        let other = Known { included: false, manifest: k[2].manifest.clone(), hash: "new".into(), code: Cow::Borrowed(&[]) };
        let c = PluginChoice { id: "x".into(), on: true, hash: "old".into(), granted: other.manifest.permissions.clone(), ..Default::default() };
        assert!(!agreed(&other, &c), "a changed file asks again");
        // Someone else's plugin can't be on from the start by calling itself Fluxer.
        let fake = Known { included: false, manifest: k[0].manifest.clone(), hash: "new".into(), code: Cow::Borrowed(&[]) };
        assert!(!agreed(&fake, &choice_of(&[], "fluxer")));
    }

    #[test]
    fn pasted_server_addresses() {
        let f = rl_core::plugin::manifest(INCLUDED[2].1).unwrap().network.unwrap().fields;
        let v = |s: &str| App::account_of(&f, [("server".to_string(), s.to_string()), ("nick".into(), " dave ".into())].into());
        let ok = v("ircs://irc.example.com:7000/#x").unwrap();
        assert_eq!((ok["server"].as_str(), ok["port"].as_str(), ok["nick"].as_str(), ok["tls"].as_str()), ("irc.example.com", "7000", "dave", "1"));
        assert!(v("").is_err() && v("two words").is_err());
        assert_eq!(v("2001:db8::1").unwrap()["server"], "2001:db8::1");
    }

    #[test]
    fn plugin_text_is_always_valid() {
        use rl_core::plugin::api::Span;
        let s = |t: &str| Span { text: t.into(), bold: true, italic: true, underline: true, strike: true, mono: false, colour: Some("#112233".into()) };
        // Marks that aren't understood would show up as they are.
        for t in ["Welcome!", "(x)", "a", "one <b>", "..."] {
            let plain = |t: &str| Span { text: t.into(), ..Default::default() };
            for one in [Span { bold: true, ..plain(t) }, Span { italic: true, ..plain(t) }, Span { bold: true, underline: true, strike: true, ..plain(t) }] {
                let m = spans(&[plain("left"), one.clone(), one, plain("right")], 0x313338, true);
                let d = format!("{:?}", slint::StyledText::from_markdown(&m).unwrap());
                assert!(!d.contains('*') && !d.contains("~~"), "{m}: {d}");
            }
        }
        for t in ["**x** _y_", "a", " lead", "    art  |  art", "see https://a.com/b_c?x=1&y=2 now", "`code`", "<font>", "1. x", "# x", "\\", "\u{200b}", "   "] {
            for l in [vec![s(t)], vec![s(t), s(t)], vec![Span { text: t.into(), ..Default::default() }, s(t), Span { text: t.into(), mono: true, ..Default::default() }]] {
                let m = spans(&l, 0x313338, true);
                assert!(slint::StyledText::from_markdown(&m).is_ok(), "{t:?} -> {m:?}: {:?}", slint::StyledText::from_markdown(&m).err());
            }
        }
    }
}
