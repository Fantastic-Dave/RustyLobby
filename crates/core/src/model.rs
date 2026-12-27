//! One data model for every network, shared with the plugins that speak to them.

pub use rl_plugin_api::full::*;
use serde::{Deserialize, Serialize};

/// A network, by the id of the plugin that speaks to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Net(&'static str);

/// There are only ever a handful of these, and they live as long as the app.
fn keep(s: &str) -> &'static str {
    static KEPT: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(vec![]);
    let mut k = KEPT.lock().unwrap();
    if let Some(x) = k.iter().find(|x| **x == s) { return x }
    let n: &'static str = Box::leak(s.to_string().into_boxed_str());
    k.push(n);
    n
}

impl Net {
    pub const FLUXER: Net = Net("fluxer");
    pub const STOAT: Net = Net("stoat");

    pub fn plugin(id: &str) -> Net { Net(keep(id)) }
    pub fn id(self) -> &'static str { self.0 }
    pub fn about(self) -> crate::plugin::api::Network { crate::plugin::network(self.0).unwrap_or_default() }
    /// Has everything the app can do. These were part of the app itself once, and still count as
    /// that while their plugin is off.
    pub fn full(self) -> bool { self == Net::FLUXER || self == Net::STOAT || crate::plugin::network(self.0).is_some_and(|n| n.full) }

    pub fn label(self) -> &'static str {
        crate::plugin::get(self.0).map_or_else(|| match self { Net::FLUXER => "Fluxer", Net::STOAT => "Stoat", Net(id) => id }, |p| keep(&p.manifest.name))
    }
    /// The letters and colour of the badge on its servers.
    pub fn badge(self) -> (String, u32) {
        let n = self.about();
        (if n.tag.is_empty() { "?".into() } else { n.tag }, u32::from_str_radix(n.colour.trim_start_matches('#'), 16).ok().filter(|c| *c <= 0xff_ffff).unwrap_or(0x5a6072))
    }
    /// When a message with this ID was written, in Unix milliseconds.
    pub fn time_of(self, id: &str) -> i64 {
        const A: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        let kind = self.about().ids;
        if let Some(from) = kind.strip_prefix("snowflake:") { return id.parse::<u64>().map_or(0, |n| (n >> 22) as i64 + from.parse::<i64>().unwrap_or(0)) }
        if kind == "ulid" { return if id.len() == 26 { id.bytes().take(10).try_fold(0i64, |t, b| A.iter().position(|a| *a == b.to_ascii_uppercase()).map(|p| t * 32 + p as i64)).unwrap_or(0) } else { 0 } }
        id.get(..13).and_then(|t| t.parse().ok()).unwrap_or(0)
    }
}

// The first two keep the names they had before there were plugins, so sign-ins carry over.
impl Serialize for Net {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if matches!(*self, Net::FLUXER | Net::STOAT) { s.serialize_str(self.0) } else { s.serialize_str(&format!("plugin:{}", self.0)) }
    }
}
impl<'de> Deserialize<'de> for Net {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        match s.as_str() { "fluxer" => Ok(Net::FLUXER), "stoat" => Ok(Net::STOAT), x => x.strip_prefix("plugin:").map(Net::plugin).ok_or_else(|| serde::de::Error::custom("unknown network")) }
    }
}
