//! Sign-ins, encrypted. The key never sits next to the file: Android keeps it in the hardware-backed
//! Keystore, Windows in Credential Manager, Linux in the desktop's keyring. An app password can be
//! added on top, and then neither the file nor the system's copy is enough alone.

use crate::settings::Account;
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chacha20poly1305::{aead::{rand_core::RngCore, Aead, KeyInit, OsRng, Payload}, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, path::{Path, PathBuf}};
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
    nonce: String,
    data: String,
}

#[derive(Debug, PartialEq)]
pub enum Opened {
    Accounts(Vec<Account>),
    NeedsPassword,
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
    written: Option<Vec<Account>>,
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
        Vault { path: dir.join("vault.json"), key: None, sealed: None, salt: None, written: None }
    }

    fn file(&self) -> Option<File> {
        serde_json::from_slice(&fs::read(&self.path).ok()?).ok()
    }

    pub fn has_password(&self) -> bool {
        self.salt.is_some()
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
        let bad = || Error::Other("The saved sign-ins are damaged".into());
        let un = |s: &str| B64.decode(s).map_err(|_| bad());
        let system = match &f.sealed { Some(s) => Some(store.open(&un(s)?).map_err(Error::Other)?), None => None };
        let pass = match (&f.salt, password) { (Some(s), Some(p)) => Some(stretch(p, &un(s)?)?), _ => None };
        let key = combine(system.as_ref().map(|s| s.as_slice()), pass.as_ref());
        let nonce = un(&f.nonce)?;
        if nonce.len() != 24 { return Err(bad()) }
        let plain = XChaCha20Poly1305::new(key.as_slice().into()).decrypt(XNonce::from_slice(&nonce), Payload { msg: &un(&f.data)?, aad: AAD });
        let plain = Zeroizing::new(plain.map_err(|_| if f.salt.is_some() { Error::WrongPassword } else { bad() })?);
        let list: Vec<Account> = serde_json::from_slice(&plain).map_err(|_| bad())?;
        self.key = Some(key);
        self.sealed = f.sealed;
        self.salt = f.salt;
        self.written = Some(list.clone());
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
        self.written = None;
        Ok(())
    }

    /// Sets, changes or removes the app password, with a new key each time.
    pub fn set_password(&mut self, store: &dyn KeyStore, password: Option<&str>, accounts: &[Account]) -> Result<(), Error> {
        let old = (self.key.take(), self.sealed.take(), self.salt.take(), self.written.take());
        let r = self.fresh(store, password).and_then(|_| self.save(accounts));
        if let Err(e) = r {
            (self.key, self.sealed, self.salt, self.written) = old;
            return Err(e);
        }
        if let Some(s) = old.1.and_then(|s| B64.decode(s).ok()) { store.forget(&s) }
        Ok(())
    }

    /// Writes only when the accounts changed.
    pub fn save(&mut self, accounts: &[Account]) -> Result<(), Error> {
        if self.written.as_deref() == Some(accounts) || (self.written.is_none() && accounts.is_empty() && !self.path.exists()) { return Ok(()) }
        let Some(key) = &self.key else { return Ok(()) };
        let nonce = random::<24>();
        let plain = Zeroizing::new(serde_json::to_vec(accounts).map_err(|e| Error::Other(e.to_string()))?);
        let data = XChaCha20Poly1305::new(key.as_slice().into()).encrypt(XNonce::from_slice(&nonce), Payload { msg: &plain, aad: AAD }).map_err(|_| Error::Other("Couldn't encrypt".into()))?;
        let f = File { v: 1, sealed: self.sealed.clone(), salt: self.salt.clone(), nonce: B64.encode(nonce), data: B64.encode(data) };
        crate::settings::write_private(&self.path, &serde_json::to_vec(&f).map_err(|e| Error::Other(e.to_string()))?).map_err(|e| Error::Other(e.to_string()))?;
        self.written = Some(accounts.to_vec());
        Ok(())
    }

    /// For a forgotten password: the sign-ins are gone, the app works again.
    pub fn erase(&mut self, store: &dyn KeyStore) {
        if let Some(s) = self.file().and_then(|f| f.sealed).and_then(|s| B64.decode(s).ok()) { store.forget(&s) }
        let _ = fs::remove_file(&self.path);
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
        vec![Account { net: Net::Fluxer, origin: String::new(), token: "flx_supersecret".into(), name: "dave".into() }]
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
