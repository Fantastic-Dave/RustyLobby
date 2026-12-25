//! Discord-style palettes and the seasonal looks laid over them.

use chrono::{Datelike, Duration, NaiveDate};
use serde::{Deserialize, Serialize};

pub type Rgb = u32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub id: &'static str,
    pub name: &'static str,
    pub dark: bool,
    /// Server strip, channel list, chat, raised surfaces, text box.
    pub rail: Rgb,
    pub side: Rgb,
    pub chat: Rgb,
    pub card: Rgb,
    pub input: Rgb,
    pub hover: Rgb,
    pub active: Rgb,
    pub line: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub on_accent: Rgb,
    pub link: Rgb,
}

macro_rules! p {
    ($id:literal $name:literal $dark:literal $($c:literal)*) => {{
        let c = [$($c),*];
        Palette { id: $id, name: $name, dark: $dark, rail: c[0], side: c[1], chat: c[2], card: c[3], input: c[4], hover: c[5], active: c[6], line: c[7], text: c[8], muted: c[9], accent: c[10], on_accent: c[11], link: c[12] }
    }};
}

#[rustfmt::skip]
pub const THEMES: &[Palette] = &[
    //                            rail     side     chat     card     input    hover    active   line     text     muted    accent   on       link
    p!("dark" "Dark" true         0x1e1f22 0x2b2d31 0x313338 0x232428 0x383a40 0x35373c 0x404249 0x3f4147 0xdbdee1 0x9ca0a8 0x5865f2 0xffffff 0x3eb0f7),
    p!("ash" "Ash" true           0x202024 0x26262b 0x2f2f35 0x1f1f23 0x38383f 0x34343b 0x3f3f47 0x3d3d45 0xe0e0e5 0xa0a0aa 0x5865f2 0xffffff 0x6fb7f7),
    p!("darker" "Darker" true     0x111214 0x161719 0x1b1c1f 0x0f1011 0x232428 0x202124 0x2a2b30 0x2a2b2f 0xdcdee2 0x93969f 0x5865f2 0xffffff 0x5bb4f6),
    p!("midnight" "Midnight" true 0x000000 0x000000 0x000000 0x0c0c0f 0x141418 0x121216 0x1e1e25 0x1f1f25 0xe3e5e8 0x8f929b 0x6a76ff 0xffffff 0x5bb4f6),
    p!("light" "Light" false      0xe3e5e8 0xf2f3f5 0xffffff 0xebedef 0xebedef 0xe6e8eb 0xd7d9dc 0xdcdee1 0x2e3338 0x5c5e66 0x4752c4 0xffffff 0x0060c0),
    p!("classic" "Classic" true   0x202225 0x2f3136 0x36393f 0x292b2f 0x40444b 0x393c43 0x4a4d55 0x42454a 0xe6e7e9 0xadb1b7 0x7289da 0xffffff 0x3eb0f7),
    p!("forest" "Forest" true     0x0f1a15 0x15231c 0x1a2b23 0x101c16 0x223830 0x1f342a 0x2a4538 0x274034 0xdcebe2 0x92ad9f 0x2f9e68 0xffffff 0x6fd6a6),
    p!("sunset" "Sunset" true     0x231523 0x2e1b2b 0x382133 0x241522 0x472a40 0x402539 0x553149 0x4d2f44 0xf4e3e9 0xbf9fb0 0xd9547a 0xffffff 0xffa67a),
    p!("ocean" "Ocean" true       0x0b1722 0x10202f 0x14283b 0x0c1a27 0x1b354d 0x183045 0x224260 0x203c56 0xdbe8f4 0x8ea8c0 0x2a84d8 0xffffff 0x6cc0ff),
    p!("neon" "Neon" true         0x0c0a18 0x130f26 0x181331 0x0f0c1f 0x221b46 0x1e183d 0x2d2459 0x2a2252 0xe9e4ff 0xa197cc 0xb13cff 0xffffff 0x35e0e8),
    p!("mint" "Mint" false        0xd4e8df 0xe5f3ed 0xf6fcf9 0xdceee6 0xe1f1ea 0xdaece4 0xc6e0d5 0xcbe2d8 0x1e3a30 0x4b6a5e 0x12755a 0xffffff 0x0b6fa4),
];

pub fn by_id(id: &str) -> Palette {
    THEMES.iter().copied().find(|t| t.id == id).unwrap_or(THEMES[0])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Season {
    NewYear,
    Winter,
    Valentines,
    StPatricks,
    Spring,
    Easter,
    Pride,
    Summer,
    Autumn,
    Halloween,
    Bonfire,
    Christmas,
}

pub const SEASONS: &[Season] = &[Season::NewYear, Season::Winter, Season::Valentines, Season::StPatricks, Season::Spring, Season::Easter, Season::Pride, Season::Summer, Season::Autumn, Season::Halloween, Season::Bonfire, Season::Christmas];

impl Season {
    pub fn name(self) -> &'static str {
        match self {
            Self::NewYear => "New Year",
            Self::Winter => "Winter",
            Self::Valentines => "Valentine's",
            Self::StPatricks => "St Patrick's Day",
            Self::Spring => "Spring",
            Self::Easter => "Easter",
            Self::Pride => "Pride",
            Self::Summer => "Summer",
            Self::Autumn => "Autumn",
            Self::Halloween => "Halloween",
            Self::Bonfire => "Bonfire Night",
            Self::Christmas => "Christmas",
        }
    }

    /// Accent for dark palettes, accent for light ones, and the tint mixed into the backgrounds.
    fn colours(self) -> (Rgb, Rgb, Rgb) {
        match self {
            Self::NewYear => (0xc08a1e, 0x8a6100, 0xd8a83a),
            Self::Winter => (0x3f86c6, 0x2a6aa3, 0x6cb6f0),
            Self::Valentines => (0xd83f73, 0xb5265a, 0xe0467c),
            Self::StPatricks => (0x239455, 0x13703b, 0x2fb56a),
            Self::Spring => (0x4d9a4a, 0x2f7a30, 0x7cc36a),
            Self::Easter => (0x9268cf, 0x7347b3, 0xc79be8),
            Self::Pride => (0x9a4fd0, 0x7a2fb3, 0xd14f9a),
            Self::Summer => (0xd0741a, 0xa35200, 0xf0a03a),
            Self::Autumn => (0xc05a22, 0x9a4010, 0xd0702e),
            Self::Halloween => (0xd9640f, 0xa84600, 0x7a3fb0),
            Self::Bonfire => (0xd2481f, 0xa8320f, 0xe06a2a),
            Self::Christmas => (0xc8323c, 0xb01f2a, 0x1f8a4c),
        }
    }

    /// What drifts across the window.
    pub fn particles(self) -> &'static [&'static str] {
        match self {
            Self::NewYear | Self::Bonfire => &["✦", "✧", "•"],
            Self::Winter | Self::Christmas => &["❄", "❅", "•"],
            Self::Valentines => &["♥", "♡"],
            Self::StPatricks => &["♣"],
            Self::Spring | Self::Easter => &["✿", "❀"],
            Self::Pride => &["♥", "★"],
            Self::Summer => &["☀", "•"],
            Self::Autumn => &["❧", "❦"],
            Self::Halloween => &["✶", "☾", "•"],
        }
    }
}

/// Easter Sunday (Gregorian, anonymous algorithm).
pub fn easter(y: i32) -> NaiveDate {
    let (a, b, c) = (y % 19, y / 100, y % 100);
    let (d, e) = (b / 4, b % 4);
    let g = (8 * b + 13) / 25;
    let h = (19 * a + b - d - g + 15) % 30;
    let (i, k) = (c / 4, c % 4);
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 19 * l) / 433;
    let month = (h + l - 7 * m + 90) / 25;
    let day = (h + l - 7 * m + 33 * month + 19) % 32;
    NaiveDate::from_ymd_opt(y, month as u32, day as u32).expect("valid Easter")
}

/// The look for a date. Named days win over the plain season around them.
pub fn season_for(d: NaiveDate) -> Season {
    let (m, day) = (d.month(), d.day());
    let e = easter(d.year());
    match (m, day) {
        (12, 30..) | (1, 1..=2) => Season::NewYear,
        (12, _) => Season::Christmas,
        (2, 8..=14) => Season::Valentines,
        (3, 15..=17) => Season::StPatricks,
        _ if d >= e - Duration::days(7) && d <= e + Duration::days(1) => Season::Easter,
        (6, _) => Season::Pride,
        (10, 15..) => Season::Halloween,
        (11, 1..=5) => Season::Bonfire,
        (1..=2, _) => Season::Winter,
        (3..=5, _) => Season::Spring,
        (7..=8, _) => Season::Summer,
        _ => Season::Autumn,
    }
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        ((x + (y - x) * t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

/// Lays a season over a palette. Text colours are untouched so contrast holds.
pub fn dress(mut p: Palette, s: Season) -> Palette {
    let (dark, light, tint) = s.colours();
    p.accent = if p.dark { dark } else { light };
    let t = if p.dark { 0.07 } else { 0.05 };
    for c in [&mut p.rail, &mut p.side, &mut p.card] {
        *c = mix(*c, tint, t);
    }
    for c in [&mut p.chat, &mut p.input, &mut p.hover, &mut p.active, &mut p.line] {
        *c = mix(*c, tint, t * 0.6);
    }
    p
}

/// WCAG contrast ratio.
pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let lum = |c: Rgb| {
        let f = |s: u32| {
            let v = ((c >> s) & 255) as f32 / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(16) + 0.7152 * f(8) + 0.0722 * f(0)
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// A role colour nudged until it can be read on `bg`. Accepts `#rgb`, `#rrggbb` and `rgb()`; gradients use their first colour.
pub fn readable(css: &str, bg: Rgb, dark: bool) -> Option<Rgb> {
    let hex = css.find('#').map(|i| css[i + 1..].chars().take_while(char::is_ascii_hexdigit).collect::<String>());
    let mut c = match hex {
        Some(h) if h.len() == 3 => u32::from_str_radix(&h.chars().flat_map(|c| [c, c]).collect::<String>(), 16).ok()?,
        Some(h) if h.len() >= 6 => u32::from_str_radix(&h[..6], 16).ok()?,
        _ => {
            let n: Vec<u32> = css.split_once("rgb")?.1.split(|c: char| !c.is_ascii_digit()).filter_map(|x| x.parse().ok()).take(3).collect();
            if n.len() < 3 { return None }
            (n[0].min(255) << 16) | (n[1].min(255) << 8) | n[2].min(255)
        }
    };
    for _ in 0..12 {
        if contrast(c, bg) >= 3.5 { break }
        c = mix(c, if dark { 0xffffff } else { 0 }, 0.15);
    }
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn d(m: u32, day: u32) -> Season {
        season_for(NaiveDate::from_ymd_opt(2026, m, day).unwrap())
    }

    #[test]
    fn dates() {
        assert_eq!(easter(2026), NaiveDate::from_ymd_opt(2026, 4, 5).unwrap());
        assert_eq!(easter(2027), NaiveDate::from_ymd_opt(2027, 3, 28).unwrap());
        assert_eq!(d(12, 25), Season::Christmas);
        assert_eq!(d(12, 31), Season::NewYear);
        assert_eq!(d(1, 1), Season::NewYear);
        assert_eq!(d(1, 20), Season::Winter);
        assert_eq!(d(2, 14), Season::Valentines);
        assert_eq!(d(4, 4), Season::Easter);
        assert_eq!(d(10, 31), Season::Halloween);
        assert_eq!(d(11, 5), Season::Bonfire);
        assert_eq!(d(11, 20), Season::Autumn);
    }

    #[test]
    fn every_theme_stays_readable_in_every_season() {
        for t in THEMES {
            let looks = std::iter::once(*t).chain(SEASONS.iter().map(|s| dress(*t, *s)));
            for p in looks {
                for bg in [p.rail, p.side, p.chat, p.card, p.input, p.hover] {
                    assert!(contrast(p.text, bg) >= 7.0, "{} text on {bg:06x}: {}", p.name, contrast(p.text, bg));
                    assert!(contrast(p.muted, bg) >= 4.0, "{} muted on {bg:06x}: {}", p.name, contrast(p.muted, bg));
                }
                assert!(contrast(p.on_accent, p.accent) >= 3.0, "{} button {:06x}: {}", p.name, p.accent, contrast(p.on_accent, p.accent));
                assert!(contrast(p.link, p.chat) >= 4.0, "{} link: {}", p.name, contrast(p.link, p.chat));
            }
        }
    }

    #[test]
    fn role_colours_become_readable() {
        assert!(contrast(readable("#000", 0x313338, true).unwrap(), 0x313338) >= 3.0);
        assert_eq!(readable("rgb(255, 255, 255)", 0, true), Some(0xffffff));
        assert_eq!(readable("tomato", 0, true), None);
    }
}
