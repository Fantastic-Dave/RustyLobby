//! Emoji and symbols the text engine wouldn't find by itself. It only knows one emoji font by
//! name, but Android keeps country flags in a second one, and it never falls back to the symbol
//! fonts or, for a plain ❤, to the emoji.
use slint::fontique_012::{fontique::{Collection, FallbackKey, GenericFamily, QueryFamily, QueryStatus, Script, SourceCache}, shared_collection};
use std::{cell::RefCell, collections::HashSet};

thread_local! { static MISSING: RefCell<Option<HashSet<&'static str>>> = const { RefCell::new(None) }; }

/// Where to look, best first: fonts with emoji in their name, then symbols.
fn pick<'a>(names: impl Iterator<Item = &'a str>) -> (Vec<String>, Vec<String>) {
    let (mut emoji, mut symbols) = (vec![], vec![]);
    for n in names {
        let l = n.to_lowercase();
        if l.contains("emoji") { emoji.push(n.to_string()) }
        else if l.starts_with("noto sans symbols") || l == "noto sans math" { symbols.push(n.to_string()) }
    }
    // Flags come before the full set, whose England, Scotland and Wales would be plain black flags.
    emoji.sort_by_key(|n| { let l = n.to_lowercase(); (l.contains("legacy"), !l.contains("flag"), !l.contains("color"), l) });
    symbols.sort();
    (emoji, symbols)
}

pub fn improve(c: &mut Collection) {
    let names: Vec<String> = c.family_names().map(String::from).collect();
    let (emoji, symbols) = pick(names.iter().map(String::as_str));
    let ids = |c: &mut Collection, l: &[String]| l.iter().filter_map(|n| c.family_id(n)).collect::<Vec<_>>();
    let (emoji, symbols) = (ids(c, &emoji), ids(c, &symbols));
    if emoji.is_empty() && symbols.is_empty() { return }
    if !emoji.is_empty() {
        c.set_generic_families(GenericFamily::Emoji, emoji.iter().copied());
        // Linux lists many fonts for plain text, and the first with a black and white emoji would win.
        for g in [GenericFamily::SystemUi, GenericFamily::SansSerif] {
            // It gives back what was set here and the system's own list, so a second time round has repeats.
            let mut seen = HashSet::new();
            let own: Vec<_> = c.generic_families(g).filter(|f| !emoji.contains(f) && seen.insert(*f)).collect();
            let Some((first, rest)) = own.split_first() else { continue };
            c.set_generic_families(g, [*first].into_iter().chain(emoji.iter().copied()).chain(rest.iter().copied()));
        }
    }
    // Characters that belong to no alphabet.
    for script in [b"Zyyy", b"Zinh", b"Zzzz"] {
        let key = FallbackKey::new(Script::from_bytes(*script), None);
        let own: Vec<_> = c.fallback_families(key).filter(|f| !symbols.contains(f) && !emoji.contains(f)).collect();
        c.set_fallbacks(key, own.into_iter().chain(symbols.iter().copied()).chain(emoji.iter().copied()));
    }
}

/// Gives back the emoji font's name, for text that is nothing but an emoji.
pub fn setup() -> String {
    let c = &mut shared_collection();
    improve(c);
    let first = c.generic_families(GenericFamily::Emoji).next();
    first.and_then(|f| c.family_name(f).map(String::from)).unwrap_or_default()
}

/// The fixed-width font's name. Asking for "monospace" would look for a font called that.
pub fn mono() -> String {
    let c = &mut shared_collection();
    let known = c.generic_families(GenericFamily::Monospace).next();
    let set = known.or_else(|| ["Droid Sans Mono", "Roboto Mono", "Noto Sans Mono", "Cutive Mono", "Consolas", "DejaVu Sans Mono", "Menlo"].iter().find_map(|n| c.family_id(n)));
    set.and_then(|f| c.family_name(f).map(String::from)).unwrap_or_default()
}

/// Emoji newer than this device's fonts, which would come out as empty boxes.
fn missing(c: &mut Collection) -> HashSet<&'static str> {
    let (mut cache, mut have, mut any) = (SourceCache::default(), HashSet::new(), false);
    let names: Vec<String> = c.family_names().map(String::from).collect();
    let fonts: Vec<_> = pick(names.iter().map(String::as_str)).0.iter().filter_map(|n| c.family_id(n)).collect();
    let mut q = c.query(&mut cache);
    q.set_families(fonts.into_iter().map(QueryFamily::Id));
    q.matches_with(|f| {
        if let Some(map) = f.charmap() {
            any = true;
            have.extend(emojis::iter().flat_map(|e| e.as_str().chars()).filter(|c| map.map(*c).is_some_and(|g| g != 0)));
        }
        QueryStatus::Continue
    });
    if !any { return HashSet::new() }
    // Joiners, variation marks and the letters inside a flag of England never show by themselves.
    let hidden = |c: char| matches!(c, '\u{200d}' | '\u{fe0f}' | '\u{20e3}' | '\u{e0020}'..='\u{e007f}');
    emojis::iter().map(|e| e.as_str()).filter(|e| e.chars().any(|c| !hidden(c) && !have.contains(&c))).collect()
}

pub fn can_draw(emoji: &str) -> bool {
    MISSING.with_borrow_mut(|m| !m.get_or_insert_with(|| missing(&mut shared_collection())).contains(emoji))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn androids_flags_are_found_and_come_first() {
        let (e, s) = pick(["Roboto", "Noto Color Emoji", "Noto Sans Symbols2", "Noto Color Emoji Flags", "Noto Sans Symbols", "Noto Color Emoji Legacy"].into_iter());
        assert_eq!(e, ["Noto Color Emoji Flags", "Noto Color Emoji", "Noto Color Emoji Legacy"]);
        assert_eq!(s, ["Noto Sans Symbols", "Noto Sans Symbols2"]);
    }

    #[test]
    fn setting_up_twice_changes_nothing_more() {
        let mut c = Collection::new(Default::default());
        let key = FallbackKey::new(Script::from_bytes(*b"Zyyy"), None);
        let mut all = || { improve(&mut c); (c.fallback_families(key).collect::<Vec<_>>(), c.generic_families(GenericFamily::SansSerif).collect::<Vec<_>>()) };
        assert_eq!(all(), all());
    }
}
