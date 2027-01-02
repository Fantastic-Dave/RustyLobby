//! Pictures by address: fetched once, shrunk to what is drawn, oldest dropped past a memory limit.

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::Semaphore;

const LIMIT: usize = 48 << 20;
const MAX_DOWNLOAD: usize = 16 << 20;

enum Pic {
    Loading,
    Ready { image: Image, bytes: usize, used: u64 },
    Failed,
}

pub struct Pics {
    map: HashMap<String, Pic>,
    bytes: usize,
    clock: u64,
    slots: Arc<Semaphore>,
    http: reqwest::Client,
}

pub struct Decoded(SharedPixelBuffer<Rgba8Pixel>);
impl Decoded { pub fn image(self) -> Image { Image::from_rgba8(self.0) } }

/// Plain http only from a server at home.
fn allowed(url: &str) -> bool { url.starts_with("https://") || url.starts_with("http://192.168.") || url.starts_with("http://127.0.0.1") }

/// Whether an address looks like the picture itself, not a page about it.
pub fn picture_link(u: &str) -> bool {
    let p = u.split(['?', '#']).next().unwrap_or_default().to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp"].iter().any(|e| p.ends_with(e))
}

impl Pics {
    pub fn new(http: reqwest::Client) -> Self {
        Pics { map: HashMap::new(), bytes: 0, clock: 0, slots: Arc::new(Semaphore::new(6)), http }
    }

    /// For a new route. Pictures already here stay, and what was loading is asked for again.
    pub fn set_client(&mut self, http: reqwest::Client) { self.http = http; self.map.retain(|_, p| matches!(p, Pic::Ready { .. })) }

    pub fn client(&self) -> reqwest::Client { self.http.clone() }

    /// The picture if it's here. Otherwise starts fetching it, at most `max` pixels on its long side.
    pub fn get(&mut self, url: &str, max: u32) -> Option<Image> {
        self.clock += 1;
        match self.map.get_mut(url) {
            Some(Pic::Ready { image, used, .. }) => { *used = self.clock; return Some(image.clone()) }
            Some(_) => return None,
            None => {}
        }
        if !allowed(url) { return None }
        self.map.insert(url.into(), Pic::Loading);
        let (http, slots, url) = (self.http.clone(), self.slots.clone(), url.to_string());
        crate::app::go(async move {
            let _slot = slots.acquire_owned().await;
            let got = fetch(&http, &url, max).await;
            (url, got)
        }, |a, (url, got)| {
            a.pics.put(url, got);
            a.touch_pics();
        });
        None
    }

    pub fn put(&mut self, url: String, got: Option<Decoded>) {
        let pic = match got {
            Some(Decoded(b)) => {
                let bytes = b.as_bytes().len();
                self.bytes += bytes;
                Pic::Ready { image: Image::from_rgba8(b), bytes, used: self.clock }
            }
            None => Pic::Failed,
        };
        self.map.insert(url, pic);
        while self.bytes > LIMIT {
            let Some(old) = self.map.iter().filter_map(|(k, p)| match p { Pic::Ready { used, .. } => Some((*used, k.clone())), _ => None }).min() else { break };
            // Something in use right now would only be fetched again.
            if old.0 + 200 > self.clock { break }
            if let Some(Pic::Ready { bytes, .. }) = self.map.remove(&old.1) { self.bytes -= bytes }
        }
    }

    pub fn ready(&self, url: &str) -> bool {
        matches!(self.map.get(url), Some(Pic::Ready { .. }))
    }
}

pub async fn fetch(http: &reqwest::Client, url: &str, max: u32) -> Option<Decoded> {
    let (data, _) = get(http, url, MAX_DOWNLOAD).await?;
    tokio::task::spawn_blocking(move || decode(&data, max)).await.ok()?
}

/// The file as it is, with what its server says it is.
pub async fn download(http: &reqwest::Client, url: &str) -> Option<(Vec<u8>, String)> { get(http, url, 100 << 20).await }

async fn get(http: &reqwest::Client, url: &str, most: usize) -> Option<(Vec<u8>, String)> {
    if !allowed(url) { return None }
    let mut res = http.get(url).send().await.ok()?.error_for_status().ok()?;
    if res.content_length().is_some_and(|l| l as usize > most) { return None }
    let mime = res.headers().get("content-type").and_then(|v| v.to_str().ok()).map_or("application/octet-stream", |v| v.split(';').next().unwrap_or_default().trim()).to_string();
    let mut data = vec![];
    while let Some(c) = res.chunk().await.ok()? {
        data.extend_from_slice(&c);
        if data.len() > most { return None }
    }
    Some((data, mime))
}

pub fn decode(data: &[u8], max: u32) -> Option<Decoded> {
    let mut r = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format().ok()?;
    // A tiny file can claim a huge size; refuse before allocating for it.
    let mut l = image::Limits::default();
    l.max_image_width = Some(12_000);
    l.max_image_height = Some(12_000);
    l.max_alloc = Some(256 << 20);
    r.limits(l);
    let mut i = r.decode().ok()?;
    if i.width().max(i.height()) > max { i = i.thumbnail(max, max) }
    let i = i.into_rgba8();
    Some(Decoded(SharedPixelBuffer::clone_from_slice(i.as_raw(), i.width(), i.height())))
}

#[cfg(test)]
mod tests {
    #[test]
    fn shrinks_and_rejects_rubbish() {
        let mut png = vec![];
        image::RgbaImage::from_pixel(400, 200, image::Rgba([9, 8, 7, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let d = super::decode(&png, 100).unwrap();
        assert_eq!((d.0.width(), d.0.height()), (100, 50));
        assert!(super::decode(b"not a picture", 100).is_none());
    }
}
