//! Notifications without a window. Signs in to every account and does nothing else, so it stays small.

use crate::app::{note, rt};
use rl_core::{settings::{Account, Store}, vault::{KeyStore, Opened, Vault}, Client, Event, Presence, State};
use std::{path::Path, sync::Mutex, time::Duration};
use tokio::{sync::mpsc::unbounded_channel, task::JoinHandle};

static RUNNING: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

#[derive(Debug, PartialEq)]
pub enum Watch {
    /// The setting is off or nobody is signed in.
    Nothing,
    Running,
    /// Someone has to unlock the app first.
    Locked,
}

/// `key`: what the window handed over while it was unlocked. Needed when there's a fingerprint or password lock.
pub fn start(dir: &Path, keys: &dyn KeyStore, key: Option<&[u8]>, show: fn(&str, &str)) -> Watch {
    if !RUNNING.lock().unwrap().is_empty() { return Watch::Running }
    let set = Store::open(dir).data;
    if !set.stay || !set.notifications { return Watch::Nothing }
    let mut v = Vault::new(dir);
    let r = match (v.locks(), key) {
        ((false, None), _) => v.open(keys, None),
        (_, Some(k)) => v.open_with(k),
        _ => return Watch::Locked,
    };
    let list = match r {
        Ok(Opened::Accounts(l)) if !l.is_empty() => l,
        _ => return Watch::Nothing,
    };
    log::info!("watching {} accounts", list.len());
    crate::network::route_for(&set.connection, v.proxy());
    // Networks from plugins stay with the app itself, which is kept awake for them. Two connections
    // would throw each other out.
    let list: Vec<Account> = list.into_iter().filter(|a| !matches!(a.net, rl_core::Net::Plugin(_))).collect();
    if list.is_empty() { return Watch::Nothing }
    *RUNNING.lock().unwrap() = list.into_iter().map(|a| rt().spawn(watch(a, show))).collect();
    Watch::Running
}

pub fn stop() { RUNNING.lock().unwrap().drain(..).for_each(|t| t.abort()) }

async fn watch(a: Account, show: fn(&str, &str)) {
    let (tx, mut rx) = unbounded_channel();
    let origin = Some(a.origin.as_str()).filter(|o| !o.is_empty());
    let mut wait = 5;
    // Dropping the client closes its connection.
    let _client = loop {
        match Client::connect(a.net, origin, a.token.clone(), tx.clone()).await {
            Ok(c) => break c,
            Err(e) => log::warn!("{}: {e}", a.net.label()),
        }
        tokio::time::sleep(Duration::from_secs(wait)).await;
        wait = (wait * 2).min(300);
    };
    let mut st = State::default();
    while let Some(e) = rx.recv().await {
        match &e {
            Event::LoggedOut => return show(a.net.label(), "You were signed out. Open Rusty Lobby to sign in again."),
            Event::Ring { channel, from, ringing: true } => {
                let who = if from.is_empty() { st.channels.get(channel).map(|c| st.channel_name(c)).unwrap_or_default() } else { st.display_name(None, from) };
                show(&who, "is calling you")
            }
            _ => {}
        }
        let msg = if let Event::Message { msg, .. } = &e { Some(msg.clone()) } else { None };
        st.apply(e);
        // Someone who set themselves to Do Not Disturb elsewhere is left alone here too.
        let me = st.users.get(&st.me).map_or(Presence::Online, |u| u.presence);
        if let Some((t, b)) = msg.and_then(|m| note(&st, me, &m)) { show(&t, &b) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rl_core::Net;

    struct Open;
    impl KeyStore for Open {
        fn seal(&self, k: &[u8]) -> Result<Vec<u8>, String> { Ok(k.to_vec()) }
        fn open(&self, k: &[u8]) -> Result<zeroize::Zeroizing<Vec<u8>>, String> { Ok(k.to_vec().into()) }
    }

    static SEEN: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

    #[test]
    fn nothing_to_watch() {
        let dir = std::env::temp_dir().join(format!("rl-watch-{}", std::process::id()));
        assert_eq!(start(&dir, &Open, None, |_, _| {}), Watch::Nothing);
        let mut v = Vault::new(&dir);
        let _ = v.open(&Open, None);
        v.set_finger(&Open, &v.finger_key(), b"x", &[]).unwrap();
        v.save(&[Account { net: Net::Fluxer, origin: String::new(), token: "t".into(), name: "n".into() }]).unwrap();
        assert_eq!(start(&dir, &Open, None, |_, _| {}), Watch::Locked);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Needs `tests/mock/mock.py` running.
    #[test]
    #[ignore]
    fn notifies_without_a_window() {
        let dir = std::env::temp_dir().join(format!("rl-watch2-{}", std::process::id()));
        let acc = |net, origin: &str, token: &str| Account { net, origin: origin.into(), token: token.into(), name: "dave".into() };
        let mut v = Vault::new(&dir);
        let _ = v.open(&Open, None);
        v.save(&[acc(Net::Fluxer, "http://127.0.0.1:9100", "flx_good"), acc(Net::Stoat, "http://127.0.0.1:9200", "st_good")]).unwrap();
        assert_eq!(start(&dir, &Open, None, |t, b| SEEN.lock().unwrap().push((t.into(), b.into()))), Watch::Running);
        std::thread::sleep(Duration::from_secs(4));
        let say = |user: &str, channel: &str, text: &str| assert!(std::process::Command::new("curl").args(["-s", "-XPOST", "localhost:9100/say", "-d", &serde_json::json!({"user": user, "channel": channel, "text": text}).to_string()]).status().unwrap().success());
        say("102", "700", "private hello");
        say("102", "601", "not for you");
        std::thread::sleep(Duration::from_secs(2));
        stop();
        let seen = SEEN.lock().unwrap();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(seen[0].1, "private hello");
        let _ = std::fs::remove_dir_all(dir);
    }
}
