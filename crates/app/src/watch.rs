//! Notifications without a window. Signs in to every account and does nothing else, so it stays small.

use crate::app::{note, rt};
use rl_core::{settings::{Account, Store}, vault::{KeyStore, Opened, Vault}, Client, Event, Presence, State};
use std::{path::Path, sync::Mutex, time::Duration};
use tokio::{sync::mpsc::unbounded_channel, task::JoinHandle};

static RUNNING: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

/// False when there's nothing to watch: the setting is off, or no sign-in can be opened without the person.
pub fn start(dir: &Path, keys: &dyn KeyStore, show: fn(&str, &str)) -> bool {
    if !RUNNING.lock().unwrap().is_empty() { return true }
    let set = Store::open(dir).data;
    if !set.stay || !set.notifications { return false }
    let list = match Vault::new(dir).open(keys, None) {
        Ok(Opened::Accounts(l)) if !l.is_empty() => l,
        // With an app password the sign-ins stay closed until it's typed in.
        _ => return false,
    };
    log::info!("watching {} accounts", list.len());
    let http = rl_core::rest::http_client();
    *RUNNING.lock().unwrap() = list.into_iter().map(|a| rt().spawn(watch(http.clone(), a, show))).collect();
    true
}

pub fn stop() { RUNNING.lock().unwrap().drain(..).for_each(|t| t.abort()) }

async fn watch(http: reqwest::Client, a: Account, show: fn(&str, &str)) {
    let (tx, mut rx) = unbounded_channel();
    let origin = Some(a.origin.as_str()).filter(|o| !o.is_empty());
    let mut wait = 5;
    // Dropping the client closes its connection.
    let _client = loop {
        match Client::connect(a.net, http.clone(), origin, a.token.clone(), tx.clone()).await {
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
        assert!(!start(&dir, &Open, |_, _| {}), "nobody is signed in");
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
        assert!(start(&dir, &Open, |t, b| SEEN.lock().unwrap().push((t.into(), b.into()))));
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
