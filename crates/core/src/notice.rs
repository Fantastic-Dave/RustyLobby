//! Which messages may interrupt: what was chosen for each server and channel, words to look out for, and quiet hours.

use crate::{settings::Account, Channel, Id, State};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Level { All, Mentions, Nothing }

/// What was chosen for one server, category or channel.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Rule {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
    /// Muted until then, in Unix milliseconds. [`FOREVER`] until it's turned back on.
    #[serde(skip_serializing_if = "is_zero")]
    pub until: i64,
}
fn is_zero(n: &i64) -> bool { *n == 0 }

pub const FOREVER: i64 = i64::MAX;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Notices {
    pub rules: BTreeMap<String, Rule>,
    /// Interrupt wherever they're written, unless that place is muted or set to nothing.
    pub words: Vec<String>,
    /// Count @everyone and the like as a mention.
    pub everyone: bool,
    /// Say who wrote, but not what.
    pub hide: bool,
    pub quiet: bool,
    /// Minutes after midnight, on this device's clock.
    pub from: u16,
    pub to: u16,
}

impl Default for Notices {
    fn default() -> Self { Notices { rules: BTreeMap::new(), words: vec![], everyone: true, hide: false, quiet: false, from: 22 * 60, to: 7 * 60 } }
}

/// One server or channel, the same for every account on that network. IRC has a `#rust` on many servers,
/// so the ID alone isn't enough.
pub fn place(a: &Account, id: &str) -> String { format!("{}|{}|{id}", a.net.id(), a.origin) }

impl Notices {
    /// The channel, whatever it's in, and the server, closest first.
    fn around<'a>(&'a self, a: &'a Account, st: &'a State, channel: &'a Id) -> impl Iterator<Item = &'a Rule> {
        let mut ids: Vec<&Id> = vec![channel];
        let mut c = st.channels.get(channel);
        // A server could say that two channels are inside each other.
        while let Some(p) = c.and_then(|c| c.parent.as_ref()).filter(|p| ids.len() < 6 && !ids.contains(p)) { ids.push(p); c = st.channels.get(p) }
        ids.extend(st.channels.get(channel).and_then(|c| c.server.as_ref()));
        ids.into_iter().filter_map(|i| self.rules.get(&place(a, i)))
    }

    pub fn muted(&self, a: &Account, st: &State, channel: &Id, now: i64) -> bool {
        !self.rules.is_empty() && self.around(a, st, channel).any(|r| r.until > now)
    }

    pub fn level(&self, a: &Account, st: &State, c: &Channel) -> Level {
        let usual = if c.kind.is_private() { Level::All } else { Level::Mentions };
        if self.rules.is_empty() { usual } else { self.around(a, st, &c.id).find_map(|r| r.level).unwrap_or(usual) }
    }

    /// Whole words only, so "art" doesn't go off at "party".
    pub fn has_word(&self, text: &str) -> bool {
        if self.words.is_empty() { return false }
        let text = text.to_lowercase();
        self.words.iter().map(|w| w.trim().to_lowercase()).filter(|w| !w.is_empty()).any(|w| text.match_indices(&w).any(|(i, _)| {
            let apart = |next: Option<char>, edge: Option<char>| !(next.is_some_and(char::is_alphanumeric) && edge.is_some_and(char::is_alphanumeric));
            apart(text[..i].chars().next_back(), w.chars().next()) && apart(text[i + w.len()..].chars().next(), w.chars().next_back())
        }))
    }

    /// Whether `minute` of the day is in the quiet hours, which can go past midnight.
    pub fn quiet_at(&self, minute: u32) -> bool {
        let (f, t) = (self.from as u32, self.to as u32);
        self.quiet && if f <= t { (f..t).contains(&minute) } else { minute >= f || minute < t }
    }

    /// Changes one rule, and forgets it once it says nothing.
    pub fn change(&mut self, place: String, f: impl FnOnce(&mut Rule)) {
        let mut r = self.rules.remove(&place).unwrap_or_default();
        f(&mut r);
        if r != Rule::default() { self.rules.insert(place, r); }
    }

    pub fn tidy(&mut self, now: i64) {
        self.rules.retain(|_, r| { if r.until <= now { r.until = 0 } *r != Rule::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChannelKind, Net};

    fn world() -> (Account, State) {
        let mut st = State::default();
        for (id, parent) in [("cat", None), ("chan", Some("cat")), ("thread", Some("chan")), ("loop", Some("loop"))] {
            st.channels.insert(id.into(), Channel { id: id.into(), server: Some("srv".into()), parent: parent.map(Into::into), ..Default::default() });
        }
        st.channels.insert("dm".into(), Channel { id: "dm".into(), kind: ChannelKind::Dm, ..Default::default() });
        (Account { net: Net::FLUXER, origin: String::new(), token: String::new(), name: String::new() }, st)
    }

    #[test]
    fn the_closest_choice_wins_and_any_mute_silences() {
        let (a, st) = world();
        let mut n = Notices::default();
        let level = |n: &Notices, c: &str| n.level(&a, &st, &st.channels[c]);
        assert_eq!((level(&n, "chan"), level(&n, "dm")), (Level::Mentions, Level::All));
        n.change(place(&a, "srv"), |r| r.level = Some(Level::All));
        assert_eq!((level(&n, "thread"), level(&n, "loop"), level(&n, "dm")), (Level::All, Level::All, Level::All));
        n.change(place(&a, "chan"), |r| r.level = Some(Level::Nothing));
        assert_eq!((level(&n, "thread"), level(&n, "cat")), (Level::Nothing, Level::All));
        let muted = |n: &Notices, c: &str, t| n.muted(&a, &st, &c.to_string(), t);
        n.change(place(&a, "cat"), |r| r.until = 100);
        assert!(muted(&n, "thread", 99) && !muted(&n, "thread", 100) && !muted(&n, "loop", 99) && !muted(&n, "dm", 99));
        n.change(place(&a, "srv"), |r| r.until = FOREVER);
        assert!(muted(&n, "loop", i64::MAX - 1));
        // The same ID somewhere else is another place.
        let other = Account { origin: "https://elsewhere".into(), ..a.clone() };
        assert!(!n.muted(&other, &st, &"loop".to_string(), 0));
        n.tidy(200);
        assert!(!n.rules.contains_key(&place(&a, "cat")) && n.rules.len() == 2);
        n.change(place(&a, "chan"), |r| r.level = None);
        assert_eq!(n.rules.len(), 1);
    }

    #[test]
    fn words_are_whole_and_hours_cross_midnight() {
        let mut n = Notices { words: vec!["Art".into(), " c++ ".into(), "".into(), "née".into()], ..Default::default() };
        for (t, yes) in [("any ART?", true), ("party", false), ("art", true), ("I like C++.", true), ("c++x", true), ("née!", true), ("ünée", false), ("", false)] { assert_eq!(n.has_word(t), yes, "{t}") }
        assert!(!n.quiet_at(23 * 60));
        n.quiet = true;
        assert!(n.quiet_at(22 * 60) && n.quiet_at(0) && n.quiet_at(6 * 60 + 59) && !n.quiet_at(7 * 60) && !n.quiet_at(12 * 60));
        (n.from, n.to) = (60, 120);
        assert!(n.quiet_at(60) && !n.quiet_at(120) && !n.quiet_at(0));
        (n.from, n.to) = (60, 60);
        assert!(!n.quiet_at(60));
    }
}
