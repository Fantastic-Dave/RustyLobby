//! `clean strong|light|... in.wav out.wav`: 48 kHz mono 16-bit. Prints how long each 10 ms took.
use rl_denoise::*;
use std::time::Instant;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let f = std::fs::read(&a[2]).unwrap();
    let t = Instant::now();
    let mut d = Denoiser::new(*Kind::ALL.iter().find(|k| format!("{k:?}").eq_ignore_ascii_case(&a[1])).expect("no such filter"), 48_000).unwrap();
    let load = t.elapsed();
    let mut x: Vec<f32> = f[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32).collect();
    let (t, mut worst) = (Instant::now(), 0.0f64);
    let n = x.len() / FRAME;
    for c in x.chunks_exact_mut(FRAME) { let t = Instant::now(); d.process(c); worst = worst.max(t.elapsed().as_secs_f64()) }
    let rss = std::fs::read_to_string("/proc/self/status").unwrap_or_default().lines().find(|l| l.starts_with("VmRSS")).unwrap_or("").to_string();
    println!("{} loaded in {load:?}, {:.3} ms per frame, worst {:.2} ms, {rss}", a[1], t.elapsed().as_secs_f64() * 1000.0 / n as f64, worst * 1000.0);
    let mut o = f[..44].to_vec();
    o.extend(x.iter().flat_map(|v| (v.clamp(-32768.0, 32767.0) as i16).to_le_bytes()));
    std::fs::write(&a[3], o).unwrap();
}
