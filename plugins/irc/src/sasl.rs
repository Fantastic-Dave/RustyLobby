//! Signing in without showing the password where that can be helped: SCRAM-SHA-256, else PLAIN.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

type H = Hmac<Sha256>;
fn hmac(k: &[u8], m: &[u8]) -> [u8; 32] { let mut h = <H as Mac>::new_from_slice(k).expect("any length"); h.update(m); h.finalize().into_bytes().into() }

pub enum Sasl {
    Plain { user: String, pass: String },
    Scram { user: String, pass: String, nonce: String, step: u8, first: String, proof: Vec<u8> },
}

pub fn choose(offered: &str, user: &str, pass: &str, nonce: String) -> (Sasl, &'static str) {
    let has = |m: &str| offered.split(',').any(|o| o.eq_ignore_ascii_case(m));
    if has("SCRAM-SHA-256") { return (Sasl::Scram { user: user.into(), pass: pass.into(), nonce, step: 0, first: String::new(), proof: vec![] }, "SCRAM-SHA-256") }
    (Sasl::Plain { user: user.into(), pass: pass.into() }, "PLAIN")
}

impl Sasl {
    /// The answer to what the server just sent, before Base64.
    pub fn step(&mut self, server: &str) -> Result<Vec<u8>, String> {
        let server = if server == "+" { vec![] } else { B64.decode(server).map_err(|_| "The server's sign-in made no sense")? };
        match self {
            Sasl::Plain { user, pass } => Ok(format!("{user}\0{user}\0{pass}").into_bytes()),
            Sasl::Scram { user, pass, nonce, step, first, proof } => {
                *step += 1;
                let get = |s: &str, k: &str| s.split(',').find_map(|p| p.strip_prefix(k).map(str::to_string));
                match step {
                    1 => {
                        *first = format!("n={},r={nonce}", user.replace('=', "=3D").replace(',', "=2C"));
                        Ok(format!("n,,{first}").into_bytes())
                    }
                    2 => {
                        let s = String::from_utf8(server).map_err(|_| "The server's sign-in made no sense")?;
                        let (r, salt, n) = (get(&s, "r=").unwrap_or_default(), get(&s, "s=").and_then(|x| B64.decode(x).ok()).unwrap_or_default(), get(&s, "i=").and_then(|x| x.parse::<u32>().ok()).unwrap_or(0));
                        // A server that didn't take our number may be replaying someone else's sign-in.
                        if !r.starts_with(nonce.as_str()) || r.len() <= nonce.len() || salt.is_empty() { return Err("The server's sign-in made no sense".into()) }
                        if !(4096..=100_000).contains(&n) { return Err(format!("The server asks for {n} rounds of hashing, which isn't safe or takes too long")) }
                        let mut salted = [0u8; 32];
                        pbkdf2::pbkdf2::<H>(pass.as_bytes(), &salt, n, &mut salted).map_err(|_| "Hashing failed")?;
                        let key = hmac(&salted, b"Client Key");
                        let last = format!("c=biws,r={r}");
                        let auth = format!("{first},{s},{last}");
                        let sig = hmac(&Sha256::digest(key), auth.as_bytes());
                        let p: Vec<u8> = key.iter().zip(sig).map(|(a, b)| a ^ b).collect();
                        *proof = hmac(&hmac(&salted, b"Server Key"), auth.as_bytes()).to_vec();
                        Ok(format!("{last},p={}", B64.encode(p)).into_bytes())
                    }
                    3 => {
                        // Only a server that knows the password too can say this.
                        let s = String::from_utf8_lossy(&server).into_owned();
                        let v = get(&s, "v=").and_then(|x| B64.decode(x).ok()).unwrap_or_default();
                        if v.is_empty() || v != *proof { return Err("The server couldn't prove who it is".into()) }
                        Ok(vec![])
                    }
                    _ => Err("The server's sign-in made no sense".into()),
                }
            }
        }
    }
}

/// Base64 in pieces of 400, as `AUTHENTICATE` wants it.
pub fn pieces(b: &[u8]) -> Vec<String> {
    if b.is_empty() { return vec!["+".into()] }
    let s = B64.encode(b);
    let mut v: Vec<String> = s.as_bytes().chunks(400).map(|c| String::from_utf8_lossy(c).into_owned()).collect();
    if s.len() % 400 == 0 { v.push("+".into()) }
    v
}
