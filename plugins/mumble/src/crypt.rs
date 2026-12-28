//! How voice packets are protected: OCB2 with AES-128, as every Mumble server expects it. Each packet
//! starts with the last byte of its number and three bytes that prove nobody changed it.
//!
//! OCB2 has a known weakness (Inoue and Minematsu, 2018). As in Mumble itself since version 1.3, packets
//! that could be used for it are neither made nor accepted.

use aes::{cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit}, Aes128};

type Block = [u8; 16];

pub struct Crypt {
    aes: Aes128,
    /// Numbers of the last packet each way, kept as the server does: little end first.
    out: u128,
    inn: u128,
    /// The second byte of the number of each packet seen lately, to turn away copies.
    seen: [Option<u8>; 256],
    pub good: u32,
    pub late: u32,
    pub lost: u32,
    pub resync: u32,
    /// Refused since the last good one.
    pub bad: u32,
}

fn double(b: &mut Block) {
    let n = u128::from_be_bytes(*b);
    *b = (n << 1 ^ if n >> 127 == 1 { 0x87 } else { 0 }).to_be_bytes();
}
fn triple(b: &mut Block) { let was = *b; double(b); *b = xor(b, &was) }
fn xor(a: &Block, b: &Block) -> Block { (u128::from_ne_bytes(*a) ^ u128::from_ne_bytes(*b)).to_ne_bytes() }
fn length(n: usize) -> Block { (n as u128 * 8).to_be_bytes() }

impl Crypt {
    /// `None` when the server's answer has the wrong sizes.
    pub fn new(key: &[u8], out: &[u8], inn: &[u8]) -> Option<Crypt> {
        let num = |b: &[u8]| Block::try_from(b).ok().map(u128::from_le_bytes);
        Some(Crypt { aes: Aes128::new_from_slice(key).ok()?, out: num(out)?, inn: num(inn)?, seen: [None; 256], good: 0, late: 0, lost: 0, resync: 0, bad: 0 })
    }
    /// The server says which number it's at.
    pub fn catch_up(&mut self, inn: &[u8]) { if let Ok(b) = Block::try_from(inn) { self.inn = u128::from_le_bytes(b); self.resync += 1; self.bad = 0; self.seen = [None; 256] } }
    pub fn number(&self) -> Block { self.out.to_le_bytes() }

    fn enc(&self, b: Block) -> Block { let mut g = GenericArray::from(b); self.aes.encrypt_block(&mut g); g.into() }
    fn dec(&self, b: Block) -> Block { let mut g = GenericArray::from(b); self.aes.decrypt_block(&mut g); g.into() }

    pub fn seal(&mut self, plain: &[u8]) -> Vec<u8> {
        self.out = self.out.wrapping_add(1);
        // Servers from 1.5 on take a packet that starts with a 1 for a question from someone who isn't connected,
        // and it's gone. Numbers may be skipped, so that one always is.
        if self.out as u8 == 1 { self.out = self.out.wrapping_add(1) }
        let nonce = self.number();
        let mut out = vec![nonce[0], 0, 0, 0];
        let tag = self.lock(nonce, plain, &mut out);
        out[1..4].copy_from_slice(&tag[..3]);
        out
    }

    fn lock(&self, nonce: Block, mut plain: &[u8], out: &mut Vec<u8>) -> Block {
        let mut delta = self.enc(nonce);
        let mut sum = [0; 16];
        while plain.len() > 16 {
            let mut x: Block = plain[..16].try_into().expect("16 bytes");
            // The kind of block the attack needs. One bit of silence changes instead.
            if plain.len() <= 32 && x[..15].iter().all(|b| *b == 0) { x[0] ^= 1 }
            double(&mut delta);
            out.extend(xor(&delta, &self.enc(xor(&delta, &x))));
            sum = xor(&sum, &x);
            plain = &plain[16..];
        }
        double(&mut delta);
        let pad = self.enc(xor(&length(plain.len()), &delta));
        let mut x = pad;
        x[..plain.len()].copy_from_slice(plain);
        sum = xor(&sum, &x);
        out.extend(&xor(&pad, &x)[..plain.len()]);
        triple(&mut delta);
        self.enc(xor(&delta, &sum))
    }

    fn unlock(&self, nonce: Block, mut data: &[u8]) -> (Vec<u8>, Block, bool) {
        let mut out = Vec::with_capacity(data.len());
        let mut delta = self.enc(nonce);
        let mut sum = [0; 16];
        while data.len() > 16 {
            double(&mut delta);
            let x = xor(&delta, &self.dec(xor(&delta, data[..16].try_into().expect("16 bytes"))));
            sum = xor(&sum, &x);
            out.extend(x);
            data = &data[16..];
        }
        double(&mut delta);
        let pad = self.enc(xor(&length(data.len()), &delta));
        let mut x = [0; 16];
        x[..data.len()].copy_from_slice(data);
        x = xor(&x, &pad);
        sum = xor(&sum, &x);
        out.extend(&x[..data.len()]);
        let forged = x[..15] == delta[..15];
        triple(&mut delta);
        (out, self.enc(xor(&delta, &sum)), !forged)
    }

    /// `None` for anything the server didn't send, sent before, or sent long ago.
    pub fn open(&mut self, b: &[u8]) -> Option<Vec<u8>> {
        if b.len() < 4 { return None }
        // Only the last byte of the number travels along. The rest follows from where we are.
        let step = b[0].wrapping_sub(self.inn as u8) as i8 as i32;
        let n = if step > 0 { self.inn.wrapping_add(step as u128) } else if step > -30 && step < 0 { self.inn.wrapping_sub(-step as u128) } else { self.bad += 1; return None };
        let nonce = n.to_le_bytes();
        if self.seen[nonce[0] as usize] == Some(nonce[1]) { return None }
        let (out, tag, honest) = self.unlock(nonce, &b[4..]);
        if !honest || tag[..3] != b[1..4] { self.bad += 1; return None }
        self.seen[nonce[0] as usize] = Some(nonce[1]);
        self.good += 1;
        self.bad = 0;
        if step > 0 { self.inn = n; self.lost += step as u32 - 1 } else { self.late += 1; self.lost = self.lost.saturating_sub(1) }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }

    /// From the OCB2 draft (Krovetz and Rogaway), so it's the real thing and not just its own mirror image.
    #[test]
    fn known_answers() {
        let k = hex("000102030405060708090a0b0c0d0e0f");
        let c = Crypt::new(&k, &k, &k).unwrap();
        let mut out = vec![];
        let tag = c.lock(k.clone().try_into().unwrap(), &[], &mut out);
        assert_eq!((out.len(), tag.to_vec()), (0, hex("BF3108130773AD5EC70EC69E7875A7B0")));
        let long: Vec<u8> = (0..40).collect();
        let mut out = vec![];
        let tag = c.lock(k.try_into().unwrap(), &long, &mut out);
        assert_eq!(out, hex("F75D6BC8B4DC8D66B836A2B08B32A6369F1CD3C5228D79FD6C267F5F6AA7B231C7DFB9D59951AE9C"));
        assert_eq!(tag.to_vec(), hex("9DB0CDF880F73E3E10D4EB3217766688"));
        let (back, t, ok) = c.unlock((0..16u8).collect::<Vec<_>>().try_into().unwrap(), &out);
        assert!(ok && back == long && t == tag);
    }

    fn pair() -> (Crypt, Crypt) {
        let (k, a, b) = ([7u8; 16], [0xfeu8; 16], [3u8; 16]);
        (Crypt::new(&k, &a, &b).unwrap(), Crypt::new(&k, &b, &a).unwrap())
    }

    #[test]
    fn every_length_survives() {
        let (mut a, mut b) = pair();
        for n in 0..200usize { let p: Vec<u8> = (0..n).map(|i| (i * 7) as u8).collect(); let s = a.seal(&p); assert_eq!(b.open(&s).as_ref(), Some(&p), "{n}") }
        // One number is left out on purpose.
        assert_eq!((b.good, b.late, b.lost), (200, 0, 1));
    }

    #[test]
    fn changes_copies_and_losses() {
        let (mut a, mut b) = pair();
        for _ in 0..10 { b.open(&a.seal(b"past the number left out")); }
        b.lost = 0;
        let s: Vec<Vec<u8>> = (0..600u32).map(|i| a.seal(&i.to_be_bytes())).collect();
        // Every bit counts.
        for i in 0..s[0].len() * 8 { let mut x = s[0].clone(); x[i / 8] ^= 1 << (i % 8); assert!(b.open(&x).is_none(), "{i}") }
        assert!(b.open(&s[0]).is_some());
        assert!(b.open(&s[0]).is_none(), "a copy");
        assert!(b.open(&s[3]).is_some());
        assert_eq!(b.lost, 2);
        assert!(b.open(&s[2]).is_some(), "late, but not too late");
        assert!(b.open(&s[2]).is_none());
        assert_eq!((b.lost, b.late), (1, 1));
        for i in 4..600 { if i % 5 != 0 { assert!(b.open(&s[i]).is_some(), "{i}") } }
        assert!(b.open(&s[300]).is_none(), "long gone");
        assert!(b.open(&[1, 2]).is_none() && b.open(&[]).is_none());
    }

    #[test]
    fn finds_its_way_back() {
        let (mut a, mut b) = pair();
        for _ in 0..400 { a.seal(b"missed"); }
        for _ in 0..5 { b.open(&a.seal(b"x")); }
        assert!(b.bad > 0);
        b.catch_up(&a.number());
        assert!(b.open(&a.seal(b"here")).is_some());
    }

    /// The forgery works on a next to last block that is zero but for its length byte.
    #[test]
    fn the_known_forgery_fails() {
        let (mut a, mut b) = pair();
        let mut p = vec![0u8; 32];
        p[15] = 128;
        let s = a.seal(&p);
        // The attacker shortens it, using what is known about the plain text.
        let mut f = s[..20].to_vec();
        f[4 + 15] ^= 128;
        for t in 0..16 { let mut x = f.clone(); for i in 0..3 { x[1 + i] = s[20 + i] ^ p[16 + i] ^ t } assert!(b.open(&x).is_none()) }
        let got = b.open(&s).unwrap();
        assert_eq!(got.len(), 32);
        assert!(got[0] == 1 && got[1..] == p[1..], "one bit gives way");
    }
}
