//! Solves the ALTCHA proof-of-work Fluxer asks of every client on some requests.
//! The format is documented at docs.fluxer.com/topics/captcha.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};

pub fn solve(challenge: &Value) -> Option<String> {
    let p = &challenge["parameters"];
    if p["algorithm"].as_str()? != "PBKDF2/SHA-256" {
        return None;
    }
    let nonce = hex::decode(p["nonce"].as_str()?).ok()?;
    let salt = hex::decode(p["salt"].as_str()?).ok()?;
    let cost = u32::try_from(p["cost"].as_u64()?).ok()?;
    let len = p["keyLength"].as_u64().unwrap_or(32) as usize;
    let prefix = p["keyPrefix"].as_str()?.to_lowercase();
    if prefix.is_empty() || prefix.len() > len * 2 || len > 64 {
        return None;
    }
    let stop = std::time::Instant::now() + std::time::Duration::from_secs(90);
    let mut key = vec![0u8; len];
    for counter in 0..=u32::MAX {
        let mut pass = nonce.clone();
        pass.extend(counter.to_be_bytes());
        pbkdf2::pbkdf2_hmac::<sha2::Sha256>(&pass, &salt, cost, &mut key);
        let hex = hex::encode(&key);
        if hex.starts_with(&prefix) {
            let token = json!({"challenge": {"parameters": p, "signature": challenge["signature"]}, "solution": {"counter": counter, "derivedKey": hex}});
            return Some(STANDARD.encode(token.to_string()));
        }
        if std::time::Instant::now() > stop {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_a_matching_key() {
        let c = json!({"parameters": {"algorithm": "PBKDF2/SHA-256", "nonce": "00112233445566778899aabbccddeeff", "salt": "ffeeddccbbaa99887766554433221100", "cost": 10, "keyLength": 32, "keyPrefix": "0a"}, "signature": "sig"});
        let t: Value = serde_json::from_slice(&STANDARD.decode(solve(&c).unwrap()).unwrap()).unwrap();
        assert!(t["solution"]["derivedKey"].as_str().unwrap().starts_with("0a"));
        assert_eq!(t["challenge"], c);
    }
    #[test]
    fn refuses_unknown_algorithms() {
        assert!(solve(&json!({"parameters": {"algorithm": "SCRYPT"}})).is_none());
    }
}
