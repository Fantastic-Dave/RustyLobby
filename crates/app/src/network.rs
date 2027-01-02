//! Settings for how the app connects: proxies, Tor and one chosen network interface.

use crate::{app::{go, App, MenuFn}, FormField};
use rl_core::{net::{self, Kind}, rest, settings::Connection};
use slint::{Model, ModelRc, VecModel};
use std::time::Duration;

const SYSTEM: &str = "Same as this device";
const NONE: &str = "None";
const ANY: &str = "Any";

/// Ports Tor listens on: the service or Orbot, and Tor Browser.
const TOR: [u16; 2] = [9050, 9150];

fn kind_name(id: &str) -> &'static str { match id { "" => SYSTEM, "none" => NONE, x => Kind::ALL.iter().find(|k| k.1 == x).map_or(SYSTEM, |k| k.2) } }

impl App {
    /// Uses what the settings say from now on, before anything connects.
    pub fn use_route(&mut self) {
        remember(&self.store.data.connection);
        net::set_route(self.store.data.connection.route(self.vault.proxy()));
        self.http = rest::http_client("sign-in");
        self.pics.set_client(rest::media_client());
    }

    /// Drops every connection and makes it again the new way.
    pub fn reroute(&mut self) {
        self.end_call();
        self.use_route();
        let ids: Vec<u32> = self.accs.iter().map(|a| a.id).collect();
        for id in ids { self.reconnect(id) }
        self.render()
    }

    pub fn open_connection(&mut self) {
        self.conn = self.store.data.connection.clone();
        self.conn_pass = self.vault.proxy().to_string();
        self.ui.set_conn_result("".into());
        self.conn_ui();
        self.ui.set_page("connection".into());
    }

    fn conn_ui(&mut self) {
        let c = &self.conn;
        let f = |id: &str, label: &str, value: String, hint: &str, kind: i32, note: &str| FormField { id: id.into(), label: label.into(), value: value.into(), hint: hint.into(), kind, note: note.into(), ..Default::default() };
        let mut v = vec![f("proxy", "Proxy", kind_name(&c.proxy).into(), "", 2, match c.proxy.as_str() {
            "" => "Uses the proxy this device is set up with, if any.",
            "none" => "Connects directly, even if this device is set up with a proxy.",
            "tor" => "Hides where you are from the servers, and gives each account a route of its own. It needs Tor running: Orbot on a phone, or the Tor service or Tor Browser on a computer.",
            "socks5" | "socks4" => "With this kind, the names of the servers you use can be seen on your own network. SOCKS5 or SOCKS4a hides them.",
            "http" => "The proxy sees which servers you use, but not what's said.",
            _ => "",
        })];
        let own = !matches!(c.proxy.as_str(), "" | "none");
        if own {
            let k = Kind::from_id(&c.proxy).unwrap_or_default();
            v.push(f("host", "Proxy's address", c.host.clone(), "127.0.0.1", 0, ""));
            v.push(f("port", "Port", if c.port == 0 { String::new() } else { c.port.to_string() }, &k.port().to_string(), 0, ""));
            if k != Kind::Tor {
                v.push(f("user", "Username (if it needs one)", c.user.clone(), "", 0, ""));
                if !matches!(k, Kind::Socks4 | Kind::Socks4a) { v.push(FormField { secret: true, ..f("pass", "Password", self.conn_pass.clone(), "", 0, "Stored encrypted with your sign-ins.") }) }
            }
        }
        if c.proxy != "none" {
            v.push(f("local", "Reach addresses at home without it", if c.local_direct { "1" } else { "" }.into(), "", 1, "For a server of your own on the same network."));
            v.push(f("calls", "Let calls go without the proxy", if c.calls_outside { "1" } else { "" }.into(), "", 1, "Calls can't go through a proxy, so they're off while one is in use. Turning this on shows your real IP address to the call's server."));
        }
        v.push(f("interface", "Network interface", if c.interface.is_empty() { ANY.into() } else { c.interface.clone() }, "", 2, "Pick your VPN and nothing is ever sent any other way. If it goes down, everything stops until it's back, calls included."));
        self.ui.set_conn_fields(ModelRc::new(VecModel::from(v)));
        self.ui.invoke_focus_keys();
    }

    fn conn_read(&mut self) {
        for f in self.ui.get_conn_fields().iter() {
            let v = f.value.trim().to_string();
            match f.id.as_str() {
                "host" => self.conn.host = v, "port" => self.conn.port = v.parse().unwrap_or(0), "user" => self.conn.user = v, "pass" => self.conn_pass = f.value.to_string(),
                "local" => self.conn.local_direct = !v.is_empty(), "calls" => self.conn.calls_outside = !v.is_empty(),
                _ => {}
            }
        }
    }

    pub fn conn_pick(&mut self, id: &str) {
        self.conn_read();
        if id == "proxy" {
            let mut l = vec![("", SYSTEM), ("none", NONE)];
            l.extend(Kind::ALL.iter().map(|k| (k.1, k.2)));
            let v = l.into_iter().map(|(id, n)| { let f: MenuFn = Box::new(move |x| { if x.conn.proxy != id { x.conn.port = 0 } x.conn.proxy = id.into(); if id == "tor" { x.find_tor() } x.conn_ui() }); (n, false, f) }).collect();
            return self.open_menu("Proxy", v);
        }
        let list = net::interfaces();
        let names: Vec<(String, String)> = list.iter().map(|i| (i.name.clone(), format!("{}  ·  {}", i.name, i.ips.iter().filter(|a| a.is_ipv4()).chain(i.ips.iter()).next().map(|a| a.to_string()).unwrap_or_default()))).collect();
        let mut v: Vec<(&str, bool, MenuFn)> = vec![(ANY, false, Box::new(|x| { x.conn.interface.clear(); x.conn_ui() }))];
        for (n, label) in &names { let n = n.clone(); v.push((label, false, Box::new(move |x| { x.conn.interface = n; x.conn_ui() }))) }
        // One that's down right now can stay chosen.
        let gone = format!("{}  ·  not connected", self.conn.interface);
        if !self.conn.interface.is_empty() && !names.iter().any(|n| n.0 == self.conn.interface) { v.push((&gone, false, Box::new(|x| x.conn_ui()))) }
        self.open_menu("Only use this network interface", v)
    }

    /// Fills in the port Tor answers on, when the usual one doesn't.
    fn find_tor(&mut self) {
        if !self.conn.host.is_empty() { return }
        go(async {
            for p in TOR { if tokio::time::timeout(Duration::from_millis(400), tokio::net::TcpStream::connect(("127.0.0.1", p))).await.is_ok_and(|r| r.is_ok()) { return Some(p) } }
            None
        }, |a, p| {
            if a.conn.proxy != "tor" { return }
            match p { Some(p) => a.conn.port = if p == TOR[0] { 0 } else { p }, None => a.toast(if cfg!(target_os = "android") { "Tor isn't running yet. Install and start Orbot first." } else { "Tor isn't running yet. Start the Tor service or Tor Browser first." }) }
            a.conn_ui()
        })
    }

    pub fn conn_save(&mut self) {
        self.conn_read();
        let c = self.conn.clone();
        let own = !matches!(c.proxy.as_str(), "" | "none");
        if own && c.proxy != "tor" && c.host.is_empty() { return self.toast("Enter the proxy's address") }
        let pass = if own && !c.user.is_empty() { self.conn_pass.clone() } else { String::new() };
        if c == self.store.data.connection && pass == self.vault.proxy() { return self.toast("Nothing changed") }
        self.store.data.connection = c;
        self.vault.set_proxy(&pass);
        self.save_accounts();
        self.reroute();
        self.settings_ui();
        self.conn_test()
    }

    /// Asks a public service which address it sees. Only when the person wants to know.
    pub fn conn_test(&mut self) {
        self.ui.set_conn_result("Checking…".into());
        let http = rest::media_client();
        go(async move {
            let r = http.get("https://check.torproject.org/api/ip").send().await.map_err(|e| rl_core::ApiError::from(e).to_string())?;
            serde_json::from_str::<serde_json::Value>(&r.text().await.map_err(|_| "No answer".to_string())?).map_err(|_| "The checking service gave no answer. Your own connections may still be fine.".to_string())
        }, |a, r: Result<serde_json::Value, String>| {
            let t = match r {
                Ok(v) => format!("Working. Servers see the address {}{}", v["IP"].as_str().unwrap_or("?"), if v["IsTor"].as_bool() == Some(true) { ", which is Tor's." } else if net::route().proxy.as_ref().is_some_and(|p| p.kind == Kind::Tor) { ", which is NOT Tor's. Check your setup." } else { "." }),
                Err(e) => format!("Not working: {e}"),
            };
            a.ui.set_conn_result(t.into());
        })
    }

    pub fn conn_label(&self) -> String {
        let c: &Connection = &self.store.data.connection;
        let p = match c.proxy.as_str() { "" | "none" => String::new(), x => kind_name(x).to_string() };
        match (p.is_empty(), c.interface.is_empty()) { (true, true) => "Direct".into(), (false, true) => p, (true, false) => format!("Only {}", c.interface), _ => format!("{p}, only {}", c.interface) }
    }
}

/// The settings in use, while they say to do as the device does. Android's proxy changes with the Wi-Fi network.
static SYSTEMS: std::sync::Mutex<Option<Connection>> = std::sync::Mutex::new(None);
fn remember(c: &Connection) { *SYSTEMS.lock().unwrap() = Some(c.clone()).filter(|c| c.proxy.is_empty()) }
#[cfg(target_os = "android")]
pub fn proxy_changed() {
    let Some(c) = SYSTEMS.lock().unwrap().clone() else { return };
    let new = c.route("");
    if new.proxy != net::route().proxy { net::set_route(new) }
}

/// Before any window: what the background service needs.
#[cfg(any(target_os = "android", test))]
pub fn route_for(c: &Connection, pass: &str) { rl_core::use_runtime(crate::app::rt().handle().clone()); remember(c); net::set_route(c.route(pass)) }

