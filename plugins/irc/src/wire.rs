//! IRC lines: `@tags :source COMMAND params :last param`.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub tags: Vec<(String, String)>,
    pub nick: String,
    /// `user@host`, when the source is a person.
    pub host: String,
    pub cmd: String,
    pub args: Vec<String>,
}

impl Line {
    pub fn tag(&self, k: &str) -> Option<&str> { self.tags.iter().find(|t| t.0 == k).map(|t| t.1.as_str()) }
    pub fn arg(&self, i: usize) -> &str { self.args.get(i).map(String::as_str).unwrap_or_default() }
    /// Parameters from the `i`th on, however few there are.
    pub fn from(&self, i: usize) -> &[String] { self.args.get(i..).unwrap_or_default() }
    pub fn last(&self) -> &str { self.args.last().map(String::as_str).unwrap_or_default() }
}

/// Most networks send UTF-8. Old clients on them don't, and theirs is read as Western European.
pub fn text(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.into(),
        Err(_) => b.iter().map(|c| match c { 0x80 => '€', 0x91 => '‘', 0x92 => '’', 0x93 => '“', 0x94 => '”', 0x95 => '•', 0x96 => '–', 0x97 => '—', c => *c as char }).collect(),
    }
}

pub fn parse(s: &str) -> Option<Line> {
    let mut l = Line::default();
    let mut r = s.trim_end_matches(['\r', '\n']);
    if let Some(t) = r.strip_prefix('@') {
        let (tags, rest) = t.split_once(' ')?;
        l.tags = tags.split(';').filter(|t| !t.is_empty()).map(|t| { let (k, v) = t.split_once('=').unwrap_or((t, "")); (k.into(), unescape(v)) }).collect();
        r = rest.trim_start_matches(' ');
    }
    if let Some(t) = r.strip_prefix(':') {
        let (src, rest) = t.split_once(' ')?;
        let (n, h) = src.split_once('!').unwrap_or((src, ""));
        l.nick = n.into();
        l.host = h.into();
        r = rest.trim_start_matches(' ');
    }
    let (cmd, mut rest) = r.split_once(' ').unwrap_or((r, ""));
    if cmd.is_empty() { return None }
    l.cmd = cmd.to_ascii_uppercase();
    loop {
        rest = rest.trim_start_matches(' ');
        if rest.is_empty() { break }
        if let Some(t) = rest.strip_prefix(':') { l.args.push(t.into()); break }
        let (a, b) = rest.split_once(' ').unwrap_or((rest, ""));
        l.args.push(a.into());
        rest = b;
    }
    Some(l)
}

fn unescape(v: &str) -> String {
    let mut o = String::new();
    let mut c = v.chars();
    while let Some(x) = c.next() {
        if x != '\\' { o.push(x); continue }
        match c.next() { Some(':') => o.push(';'), Some('s') => o.push(' '), Some('r') => o.push('\r'), Some('n') => o.push('\n'), Some(y) => o.push(y), None => {} }
    }
    o
}
pub fn escape(v: &str) -> String {
    v.chars().map(|c| match c { ';' => "\\:".into(), ' ' => "\\s".into(), '\\' => "\\\\".into(), '\r' => "\\r".into(), '\n' => "\\n".into(), c => c.to_string() }).collect()
}

/// Upper and lower case are the same name, and which letters that covers differs between servers.
pub fn fold(s: &str, map: &str) -> String {
    s.chars().map(|c| match c {
        'A'..='Z' => c.to_ascii_lowercase(),
        '[' if map != "ascii" => '{', ']' if map != "ascii" => '}', '\\' if map != "ascii" => '|',
        '~' if map == "rfc1459" => '^',
        c if map.starts_with("rfc7613") || map == "precis" => c.to_lowercase().next().unwrap_or(c),
        c => c,
    }).collect()
}

/// Splits at spaces where it can, so each piece fits into `max` bytes.
pub fn split(s: &str, max: usize) -> Vec<String> {
    let max = max.max(40);
    let mut out = vec![];
    let mut r = s;
    while r.len() > max {
        let mut n = max;
        while !r.is_char_boundary(n) { n -= 1 }
        let cut = r[..n].rfind(' ').filter(|c| *c > max / 2).unwrap_or(n);
        out.push(r[..cut].to_string());
        r = r[cut..].trim_start_matches(' ');
    }
    if !r.is_empty() || out.is_empty() { out.push(r.into()) }
    out
}

/// `2026-12-27T18:16:00.123Z` to Unix milliseconds.
pub fn when(s: &str) -> Option<i64> {
    let n = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let ms = if s.get(19..20) == Some(".") { let f: String = s[20..].chars().take_while(char::is_ascii_digit).take(3).collect(); format!("{f:0<3}").parse().ok()? } else { 0 };
    let (yy, mm) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let days = 365 * yy + yy.div_euclid(4) - yy.div_euclid(100) + yy.div_euclid(400) + (153 * mm + 2) / 5 + d - 1 - 719_468;
    Some(((days * 24 + n(11, 13)?) * 60 + n(14, 16)?) * 60_000 + n(17, 19)? * 1000 + ms)
}
pub fn stamp(ms: i64) -> String { let (y, mo, d, h, m, s) = rl_plugin_kit::date(ms); format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}.{:03}Z", ms.rem_euclid(1000)) }
