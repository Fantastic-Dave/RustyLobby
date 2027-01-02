//! Sign-ins, encrypted. The key never sits next to the file: Android keeps it in the hardware-backed
//! Keystore, Windows in Credential Manager, Linux in the desktop's keyring. An app password can be
//! added on top, and then neither the file nor the system's copy is enough alone. With a fingerprint lock
//! the key is kept by a part of the phone's secure hardware that only works once the owner has shown up.

use crate::settings::Account;
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chacha20poly1305::{aead::{rand_core::RngCore, Aead, KeyInit, OsRng, Payload}, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::{Path, PathBuf}};
use zeroize::Zeroizing;

const AAD: &[u8] = b"rusty-lobby vault 1";
type Key = Zeroizing<[u8; 32]>;

/// The system's own protected storage for one small secret.
pub trait KeyStore {
    /// Protects `key` and returns what has to be kept to get it back. That value isn't secret.
    fn seal(&self, key: &[u8]) -> Result<Vec<u8>, String>;
    fn open(&self, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, String>;
    /// Drops a key that's no longer used.
    fn forget(&self, _sealed: &[u8]) {}
}

#[derive(Serialize, Deserialize)]
struct File {
    v: u8,
    /// Present when the system's key store takes part.
    sealed: Option<String>,
    /// Present when an app password takes part.
    salt: Option<String>,
    /// The key itself, readable only after a fingerprint or the phone's screen lock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    finger: Option<String>,
    nonce: String,
    data: String,
}

#[derive(Debug, PartialEq)]
pub enum Opened {
    Accounts(Vec<Account>),
    NeedsPassword,
    /// There's no password, only a fingerprint.
    NeedsFinger,
    /// Nothing can protect the key here, so sign-ins last until the app closes.
    Unprotected,
}

#[derive(Debug, PartialEq)]
pub enum Error {
    WrongPassword,
    Other(String),
}

pub struct Vault {
    path: PathBuf,
    key: Option<Key>,
    sealed: Option<String>,
    salt: Option<String>,
    finger: Option<String>,
    written: Option<(Vec<Account>, String, Drafts)>,
    /// The proxy's password.
    proxy: String,
    drafts: Drafts,
}

/// Unfinished messages by place.
pub type Drafts = BTreeMap<String, String>;

/// What's inside once there's more than accounts. Without it the older, plain list is written.
#[derive(Serialize, Deserialize)]
struct Inside {
    accounts: Vec<Account>,
    proxy: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    drafts: Drafts,
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    OsRng.fill_bytes(&mut b);
    b
}

fn stretch(password: &str, salt: &[u8]) -> Result<Key, Error> {
    let mut out = Key::default();
    // 64 MB and three passes: about a third of a second here, and dear to guess in bulk.
    let p = Params::new(64 * 1024, 3, 1, Some(32)).expect("fixed parameters");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, p).hash_password_into(password.as_bytes(), salt, out.as_mut()).map_err(|e| Error::Other(e.to_string()))?;
    Ok(out)
}

fn damaged() -> Error { Error::Other("The saved sign-ins are damaged".into()) }

/// Both halves are needed when both exist.
fn combine(system: Option<&[u8]>, password: Option<&Key>) -> Key {
    let mut h = Sha256::new();
    h.update(AAD);
    h.update([system.is_some() as u8, password.is_some() as u8]);
    if let Some(s) = system { h.update(s) }
    if let Some(p) = password { h.update(p.as_slice()) }
    let mut k = Key::default();
    k.copy_from_slice(&h.finalize());
    k
}

impl Vault {
    pub fn new(dir: &Path) -> Self {
        Vault { path: dir.join("vault.json"), key: None, sealed: None, salt: None, finger: None, written: None, proxy: String::new(), drafts: Drafts::new() }
    }

    pub fn proxy(&self) -> &str { &self.proxy }
    /// Goes to disk with the next [`Vault::save`].
    pub fn set_proxy(&mut self, p: &str) { self.proxy = p.into() }
    pub fn drafts(&self) -> &Drafts { &self.drafts }
    /// As with the proxy, [`Vault::save`] writes them.
    pub fn set_drafts(&mut self, d: Drafts) { self.drafts = d }

    fn file(&self) -> Option<File> {
        serde_json::from_slice(&fs::read(&self.path).ok()?).ok()
    }

    pub fn has_password(&self) -> bool {
        self.salt.is_some()
    }
    pub fn has_finger(&self) -> bool {
        self.finger.is_some()
    }
    /// How the file can be opened: whether a password works, and what to unwrap with a fingerprint.
    pub fn locks(&self) -> (bool, Option<Vec<u8>>) {
        self.file().map_or((false, None), |f| (f.salt.is_some(), f.finger.and_then(|s| B64.decode(s).ok())))
    }
    /// The open vault's key, for this app's own background process.
    pub fn key(&self) -> Option<Zeroizing<Vec<u8>>> {
        self.key.as_ref().map(|k| Zeroizing::new(k.to_vec()))
    }
    pub fn uses_system(&self) -> bool {
        self.sealed.is_some()
    }
    /// Whether sign-ins survive closing the app.
    pub fn keeps(&self) -> bool {
        self.key.is_some()
    }

    pub fn open(&mut self, store: &dyn KeyStore, password: Option<&str>) -> Result<Opened, Error> {
        let Some(f) = self.file() else {
            if self.path.exists() {
                let _ = fs::rename(&self.path, self.path.with_extension("broken"));
            }
            return Ok(if self.fresh(store, None).is_ok() { Opened::Accounts(vec![]) } else { Opened::Unprotected });
        };
        if f.salt.is_some() && password.is_none() { return Ok(Opened::NeedsPassword) }
        if f.salt.is_none() && f.finger.is_some() { return Ok(Opened::NeedsFinger) }
        let un = |s: &str| B64.decode(s).map_err(|_| damaged());
        let system = match &f.sealed { Some(s) => Some(store.open(&un(s)?).map_err(Error::Other)?), None => None };
        let pass = match (&f.salt, password) { (Some(s), Some(p)) => Some(stretch(p, &un(s)?)?), _ => None };
        let key = combine(system.as_ref().map(|s| s.as_slice()), pass.as_ref());
        self.read(f, key)
    }

    /// With the key a fingerprint gave back.
    pub fn open_with(&mut self, key: &[u8]) -> Result<Opened, Error> {
        let f = self.file().ok_or_else(damaged)?;
        let mut k = Key::default();
        if key.len() != k.len() { return Err(damaged()) }
        k.copy_from_slice(key);
        self.read(f, k)
    }

    fn read(&mut self, f: File, key: Key) -> Result<Opened, Error> {
        let bad = damaged;
        let un = |s: &str| B64.decode(s).map_err(|_| bad());
        let nonce = un(&f.nonce)?;
        if nonce.len() != 24 { return Err(bad()) }
        let plain = XChaCha20Poly1305::new(key.as_slice().into()).decrypt(XNonce::from_slice(&nonce), Payload { msg: &un(&f.data)?, aad: AAD });
        let plain = Zeroizing::new(plain.map_err(|_| if f.salt.is_some() { Error::WrongPassword } else { bad() })?);
        let (list, proxy, drafts) = match serde_json::from_slice::<Vec<Account>>(&plain) { Ok(l) => (l, String::new(), Drafts::new()), Err(_) => { let i: Inside = serde_json::from_slice(&plain).map_err(|_| bad())?; (i.accounts, i.proxy, i.drafts) } };
        self.key = Some(key);
        self.sealed = f.sealed;
        self.salt = f.salt;
        self.finger = f.finger;
        self.written = Some((list.clone(), proxy.clone(), drafts.clone()));
        self.proxy = proxy;
        self.drafts = drafts;
        Ok(Opened::Accounts(list))
    }

    /// New key material. Fails when there's neither a key store nor a password.
    fn fresh(&mut self, store: &dyn KeyStore, password: Option<&str>) -> Result<(), Error> {
        let raw = Zeroizing::new(random::<32>());
        // Read back at once: some systems accept a secret and then can't return it.
        let sealed = store.seal(raw.as_slice()).ok().filter(|s| store.open(s).is_ok_and(|b| b.as_slice() == raw.as_slice()));
        if sealed.is_none() && password.is_none() {
            self.key = None;
            return Err(Error::Other("This device has no protected storage".into()));
        }
        let salt = password.map(|_| random::<16>());
        let pass = match (password, &salt) { (Some(p), Some(s)) => Some(stretch(p, s)?), _ => None };
        self.key = Some(combine(sealed.as_ref().map(|_| raw.as_slice()), pass.as_ref()));
        self.sealed = sealed.map(|s| B64.encode(s));
        self.salt = salt.map(|s| B64.encode(s));
        self.finger = None;
        self.written = None;
        Ok(())
    }

    /// What to wrap for a fingerprint: the current key if a password goes on working too, and otherwise a new one
    /// that nothing else can open.
    pub fn finger_key(&self) -> Zeroizing<Vec<u8>> {
        match &self.key { Some(k) if self.salt.is_some() => Zeroizing::new(k.to_vec()), _ => Zeroizing::new(random::<32>().to_vec()) }
    }

    /// Turns the fingerprint on. `wrapped` is [`Vault::finger_key`]'s answer after the secure hardware wrapped it.
    pub fn set_finger(&mut self, store: &dyn KeyStore, key: &[u8], wrapped: &[u8], accounts: &[Account]) -> Result<(), Error> {
        let mut k = Key::default();
        if key.len() != k.len() { return Err(damaged()) }
        k.copy_from_slice(key);
        let old = (self.key.replace(k), self.sealed.clone(), self.finger.replace(B64.encode(wrapped)), self.written.take());
        // Without a password, the system's copy would open the file on its own.
        if self.salt.is_none() { self.sealed = None }
        if let Err(e) = self.save(accounts) {
            (self.key, self.sealed, self.finger, self.written) = old;
            return Err(e);
        }
        if self.sealed.is_none() { if let Some(s) = old.1.and_then(|s| B64.decode(s).ok()) { store.forget(&s) } }
        Ok(())
    }

    pub fn drop_finger(&mut self, store: &dyn KeyStore, accounts: &[Account]) -> Result<(), Error> {
        if self.salt.is_none() { return self.set_password(store, None, accounts) }
        let old = (self.finger.take(), self.written.take());
        self.save(accounts).inspect_err(|_| (self.finger, self.written) = old)
    }

    /// Sets, changes or removes the app password, with a new key each time. That also turns the fingerprint off.
    pub fn set_password(&mut self, store: &dyn KeyStore, password: Option<&str>, accounts: &[Account]) -> Result<(), Error> {
        let old = (self.key.take(), self.sealed.take(), self.salt.take(), self.written.take(), self.finger.take());
        let r = self.fresh(store, password).and_then(|_| self.save(accounts));
        if let Err(e) = r {
            (self.key, self.sealed, self.salt, self.written, self.finger) = old;
            return Err(e);
        }
        if let Some(s) = old.1.and_then(|s| B64.decode(s).ok()) { store.forget(&s) }
        Ok(())
    }

    /// Writes only when something in it changed.
    pub fn save(&mut self, accounts: &[Account]) -> Result<(), Error> {
        if self.written.as_ref().is_some_and(|w| w.0 == accounts && w.1 == self.proxy && w.2 == self.drafts) || (self.written.is_none() && accounts.is_empty() && self.proxy.is_empty() && self.drafts.is_empty() && !self.path.exists()) { return Ok(()) }
        let Some(key) = &self.key else { return Ok(()) };
        let nonce = random::<24>();
        let plain = Zeroizing::new(if self.proxy.is_empty() && self.drafts.is_empty() { serde_json::to_vec(accounts) } else { serde_json::to_vec(&Inside { accounts: accounts.to_vec(), proxy: self.proxy.clone(), drafts: self.drafts.clone() }) }.map_err(|e| Error::Other(e.to_string()))?);
        let data = XChaCha20Poly1305::new(key.as_slice().into()).encrypt(XNonce::from_slice(&nonce), Payload { msg: &plain, aad: AAD }).map_err(|_| Error::Other("Couldn't encrypt".into()))?;
        let f = File { v: 1, sealed: self.sealed.clone(), salt: self.salt.clone(), finger: self.finger.clone(), nonce: B64.encode(nonce), data: B64.encode(data) };
        crate::settings::write_private(&self.path, &serde_json::to_vec(&f).map_err(|e| Error::Other(e.to_string()))?).map_err(|e| Error::Other(e.to_string()))?;
        self.written = Some((accounts.to_vec(), self.proxy.clone(), self.drafts.clone()));
        Ok(())
    }

    /// For a forgotten password: the sign-ins are gone, the app works again.
    pub fn erase(&mut self, store: &dyn KeyStore) {
        if let Some(s) = self.file().and_then(|f| f.sealed).and_then(|s| B64.decode(s).ok()) { store.forget(&s) }
        let _ = fs::remove_file(&self.path);
        self.proxy.clear();
        self.drafts.clear();
        let _ = self.fresh(store, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Net;
    use std::cell::RefCell;

    struct Works(RefCell<Vec<u8>>);
    impl KeyStore for Works {
        fn seal(&self, k: &[u8]) -> Result<Vec<u8>, String> { *self.0.borrow_mut() = k.to_vec(); Ok(b"ref".to_vec()) }
        fn open(&self, _: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> { Ok(Zeroizing::new(self.0.borrow().clone())) }
    }
    struct Missing;
    impl KeyStore for Missing {
        fn seal(&self, _: &[u8]) -> Result<Vec<u8>, String> { Err("none".into()) }
        fn open(&self, _: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> { Err("none".into()) }
    }
    fn dir(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rl-vault-{n}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }
    fn acc() -> Vec<Account> {
        vec![Account { net: Net::FLUXER, origin: String::new(), token: "flx_supersecret".into(), name: "dave".into() }]
    }

    #[test]
    fn round_trip_hides_the_token_and_writes_once() {
        let (d, s) = (dir("a"), Works(RefCell::default()));
        let mut v = Vault::new(&d);
        assert_eq!(v.open(&s, None), Ok(Opened::Accounts(vec![])));
        assert!(!d.join("vault.json").exists(), "nothing to save yet");
        v.save(&acc()).unwrap();
        let raw = fs::read(d.join("vault.json")).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("supersecret") && !String::from_utf8_lossy(&raw).contains("dave"));
        v.save(&acc()).unwrap();
        assert_eq!(fs::read(d.join("vault.json")).unwrap(), raw, "unchanged accounts must not write");
        assert_eq!(Vault::new(&d).open(&s, None), Ok(Opened::Accounts(acc())));
        // The file alone is useless on another machine.
        assert!(Vault::new(&d).open(&Works(RefCell::new(vec![7; 32])), None).is_err());
        assert!(Vault::new(&d).open(&Missing, None).is_err());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn drafts_are_encrypted_too() {
        let (d, s) = (dir("g"), Works(RefCell::default()));
        let mut v = Vault::new(&d);
        v.open(&s, None).unwrap();
        v.set_drafts([("fluxer||601".to_string(), "meet me at nine".to_string())].into());
        v.save(&acc()).unwrap();
        let raw = fs::read(d.join("vault.json")).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("nine") && !String::from_utf8_lossy(&raw).contains("601"));
        v.save(&acc()).unwrap();
        assert_eq!(fs::read(d.join("vault.json")).unwrap(), raw, "unchanged drafts must not write");
        let mut n = Vault::new(&d);
        assert_eq!(n.open(&s, None), Ok(Opened::Accounts(acc())));
        assert_eq!(n.drafts()["fluxer||601"], "meet me at nine");
        n.erase(&s);
        assert!(n.drafts().is_empty());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn password_is_needed_even_with_the_system_key() {
        let (d, s) = (dir("b"), Works(RefCell::default()));
        let mut v = Vault::new(&d);
        v.open(&s, None).unwrap();
        v.save(&acc()).unwrap();
        v.set_password(&s, Some("correct horse"), &acc()).unwrap();
        let mut n = Vault::new(&d);
        assert_eq!(n.open(&s, None), Ok(Opened::NeedsPassword));
        assert_eq!(n.open(&s, Some("wrong")), Err(Error::WrongPassword));
        assert_eq!(n.open(&s, Some("correct horse")), Ok(Opened::Accounts(acc())));
        n.set_password(&s, None, &acc()).unwrap();
        assert_eq!(Vault::new(&d).open(&s, None), Ok(Opened::Accounts(acc())));
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn without_a_key_store_nothing_is_written_until_there_is_a_password() {
        let d = dir("c");
        let mut v = Vault::new(&d);
        assert_eq!(v.open(&Missing, None), Ok(Opened::Unprotected));
        v.save(&acc()).unwrap();
        assert!(!d.join("vault.json").exists());
        v.set_password(&Missing, Some("pw"), &acc()).unwrap();
        assert_eq!(Vault::new(&d).open(&Missing, Some("pw")), Ok(Opened::Accounts(acc())));
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn a_fingerprint_opens_it_and_the_system_alone_does_not() {
        let (d, s) = (dir("e"), Works(RefCell::default()));
        let mut v = Vault::new(&d);
        v.open(&s, None).unwrap();
        v.save(&acc()).unwrap();
        let before = v.key().unwrap();
        let k = v.finger_key();
        assert_ne!(before, k, "a new key, as the old one was open to the system");
        v.set_finger(&s, &k, b"wrapped", &acc()).unwrap();
        let mut n = Vault::new(&d);
        assert_eq!(n.open(&s, None), Ok(Opened::NeedsFinger));
        assert_eq!(n.locks(), (false, Some(b"wrapped".to_vec())));
        assert!(!n.keeps());
        assert!(n.open_with(&before).is_err() && n.open_with(b"short").is_err());
        assert_eq!(n.open_with(&k), Ok(Opened::Accounts(acc())));
        // Later changes keep the lock.
        n.save(&[]).unwrap();
        assert_eq!(Vault::new(&d).open(&s, None), Ok(Opened::NeedsFinger));
        n.drop_finger(&s, &acc()).unwrap();
        assert_eq!(Vault::new(&d).open(&s, None), Ok(Opened::Accounts(acc())));
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn a_fingerprint_next_to_a_password() {
        let (d, s) = (dir("f"), Works(RefCell::default()));
        let mut v = Vault::new(&d);
        v.open(&s, None).unwrap();
        v.set_password(&s, Some("correct horse"), &acc()).unwrap();
        let k = v.finger_key();
        v.set_finger(&s, &k, b"wrapped", &acc()).unwrap();
        for finger in [true, false] {
            let mut n = Vault::new(&d);
            assert_eq!(n.open(&s, None), Ok(Opened::NeedsPassword));
            assert_eq!(if finger { n.open_with(&k) } else { n.open(&s, Some("correct horse")) }, Ok(Opened::Accounts(acc())));
            assert!(n.has_finger() && n.has_password());
        }
        v.drop_finger(&s, &acc()).unwrap();
        assert_eq!(Vault::new(&d).locks(), (true, None));
        v.set_finger(&s, &k, b"wrapped", &acc()).unwrap();
        // A new password means a new key, so the wrapped one is useless.
        v.set_password(&s, Some("another one"), &acc()).unwrap();
        assert!(!v.has_finger() && Vault::new(&d).open_with(&k).is_err());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn tampering_is_noticed() {
        let (d, s) = (dir("d"), Works(RefCell::default()));
        let mut v = Vault::new(&d);
        v.open(&s, None).unwrap();
        v.save(&acc()).unwrap();
        let mut f: File = serde_json::from_slice(&fs::read(d.join("vault.json")).unwrap()).unwrap();
        let mut b = B64.decode(&f.data).unwrap();
        b[3] ^= 1;
        f.data = B64.encode(b);
        fs::write(d.join("vault.json"), serde_json::to_vec(&f).unwrap()).unwrap();
        assert!(Vault::new(&d).open(&s, None).is_err());
        let _ = fs::remove_dir_all(d);
    }
}
