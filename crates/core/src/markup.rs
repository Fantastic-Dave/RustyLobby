//! Chat formatting to blocks the UI can draw. Inline text comes out as the strict markdown Slint
//! accepts: everything a person typed is escaped, so a message can only ever become text.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Text,
    Quote,
    Code,
    /// Largest first, 1 to 3.
    Heading(u8),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub kind: Kind,
    /// Markdown, or the raw text for `Code`.
    pub text: String,
}

/// Turns IDs into names. Implemented by the app over its state.
pub trait Names {
    fn user(&self, id: &str) -> Option<String>;
    fn channel(&self, id: &str) -> Option<String>;
    fn role(&self, id: &str) -> Option<String>;
    fn emoji(&self, id: &str) -> Option<String>;
    /// Hex colour for mentions, like `#5865f2`.
    fn mention_colour(&self) -> String;
}

pub fn escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            // Slint marks its own substitutions with a private-use character.
            '\u{e000}'..='\u{f8ff}' => {}
            c if crate::safety::sneaky(c) => {}
            c if c.is_ascii_punctuation() => { out.push('\\'); out.push(c) }
            '\n' => out.push_str("  \n"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
}

/// Which spoilers are open, by their place in the message. Counts them on the way.
struct Open<'a>(&'a dyn Fn(usize) -> bool, std::cell::Cell<usize>);

/// What a covered spoiler links to, followed by its place.
pub const SPOILER: &str = "spoiler:";

/// `open` is asked about each spoiler by its place, starting with 0.
pub fn blocks(src: &str, names: &dyn Names, open: &dyn Fn(usize) -> bool) -> Vec<Block> {
    let reveal = &Open(open, Default::default());
    let mut out: Vec<Block> = vec![];
    let mut rest = src;
    while let Some(i) = rest.find("```") {
        let Some(len) = rest[i + 3..].find("```") else { break };
        lines(&rest[..i], names, reveal, &mut out);
        let code = &rest[i + 3..i + 3 + len];
        // A lone first word is the language.
        let body = match code.split_once('\n') {
            Some((lang, body)) if !lang.contains(' ') => body,
            _ => code,
        };
        out.push(Block { kind: Kind::Code, text: body.trim_end_matches('\n').replace('\t', "    ") });
        rest = rest[i + 3 + len + 3..].strip_prefix('\n').unwrap_or(&rest[i + 3 + len + 3..]);
    }
    lines(rest, names, reveal, &mut out);
    out
}

fn lines(src: &str, names: &dyn Names, reveal: &Open, out: &mut Vec<Block>) {
    let src = src.trim_end_matches('\n');
    if src.is_empty() { return }
    let mut quote_rest = false;
    let mut pending: Option<(Kind, String)> = None;
    for line in src.split('\n') {
        if line.starts_with(">>> ") { quote_rest = true }
        let (kind, body) = if quote_rest {
            (Kind::Quote, line.strip_prefix(">>> ").unwrap_or(line).to_string())
        } else if let Some(b) = line.strip_prefix("> ") {
            (Kind::Quote, b.to_string())
        } else if let Some(b) = line.strip_prefix("### ") {
            (Kind::Heading(3), b.to_string())
        } else if let Some(b) = line.strip_prefix("## ") {
            (Kind::Heading(2), b.to_string())
        } else if let Some(b) = line.strip_prefix("# ") {
            (Kind::Heading(1), b.to_string())
        } else if let Some(b) = line.trim_start().strip_prefix("- ").or(line.trim_start().strip_prefix("* ")) {
            (Kind::Text, format!("{}• {b}", "\u{a0}".repeat(line.len() - line.trim_start().len())))
        } else {
            (Kind::Text, line.to_string())
        };
        match &mut pending {
            Some((k, t)) if *k == kind && !matches!(kind, Kind::Heading(_)) => { t.push('\n'); t.push_str(&body) }
            _ => {
                if let Some((k, t)) = pending.take() { push(k, &t, names, reveal, out) }
                pending = Some((kind, body));
            }
        }
    }
    if let Some((k, t)) = pending { push(k, &t, names, reveal, out) }
}

fn push(kind: Kind, text: &str, names: &dyn Names, reveal: &Open, out: &mut Vec<Block>) {
    if text.trim().is_empty() { return }
    // Four leading spaces would turn a line into a markdown code block.
    let text: Vec<String> = text.trim_matches('\n').split('\n').map(|l| { let t = l.trim_start(); format!("{}{t}", "\u{a0}".repeat(l.chars().count() - t.chars().count())) }).collect();
    let mut md = String::new();
    inline(&text.join("\n"), names, reveal, &mut md, 0);
    out.push(Block { kind, text: md });
}

/// Text whose looks came apart from it. Nothing in it is read as formatting, apart from links.
/// `colour` changes one that couldn't be read on the theme.
pub fn spans(l: &[crate::plugin::api::Span], colour: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    // Markdown would fold runs of spaces, which drawings made of letters live on.
    let mut first = true;
    for s in l {
        let mut t = String::with_capacity(s.text.len());
        for c in s.text.chars() { t.push(if c == ' ' && (first || t.ends_with([' ', '\u{a0}', '\n'])) { '\u{a0}' } else if c == '\t' { '\u{a0}' } else { c }); first = false }
        if s.mono && s.colour.is_none() {
            // Line by line with its spaces, so that drawings keep their shape.
            for (i, l) in t.split('\n').enumerate() { if i > 0 { out.push_str("  \n") } if !l.trim_matches([' ', '\u{a0}']).is_empty() { code(l, &mut out) } }
            continue;
        }
        // A mark next to a space isn't one, so spaces go outside.
        let body = t.trim_matches([' ', '\u{a0}']);
        if body.is_empty() { escape(&t, &mut out); continue }
        let at = t.find(body).unwrap_or(0);
        escape(&t[..at], &mut out);
        let c = s.colour.as_deref().and_then(colour);
        if let Some(c) = &c { out.push_str(&format!("<font color=\"{c}\">")) }
        let marks: Vec<(&str, &str)> = [(s.bold, "**", "**"), (s.italic, "*", "*"), (s.strike, "~~", "~~"), (s.underline, "<u>", "</u>")].into_iter().filter(|m| m.0).map(|m| (m.1, m.2)).collect();
        // Next to a sign, such as a full stop, a mark only counts beside a space or another sign.
        let sign = |c: Option<char>| marks.len() > 1 || c.is_some_and(|c| !c.is_alphanumeric());
        if !marks.is_empty() && sign(body.chars().next()) { out.push_str("<u></u>") }
        for m in &marks { out.push_str(m.0) }
        if s.mono { code(body, &mut out) } else { plain_links(body, &mut out) }
        for m in marks.iter().rev() { out.push_str(m.1) }
        if c.is_some() { out.push_str("</font>") }
        escape(&t[at + body.len()..], &mut out);
        // Two marked stretches side by side would run into each other.
        if !marks.is_empty() { out.push_str(if sign(body.chars().last()) { "<u></u>" } else { "\u{200b}" }) }
    }
    out
}

fn plain_links(t: &str, out: &mut String) {
    let mut from = 0;
    let mut i = 0;
    while i < t.len() {
        let r = &t[i..];
        if r.starts_with("http") { if let Some((shown, url, used)) = link(r, t[..i].chars().next_back()) {
            escape(&t[from..i], out);
            link_md(shown, url, out);
            i += used; from = i;
            continue;
        } }
        i += r.chars().next().map_or(1, char::len_utf8);
    }
    escape(&t[from..], out);
}

const PAIRS: [(&str, &str, &str); 7] = [("***", "***", "***"), ("**", "**", "**"), ("__", "<u>", "</u>"), ("~~", "~~", "~~"), ("||", "", ""), ("*", "*", "*"), ("_", "*", "*")];

fn inline(src: &str, names: &dyn Names, reveal: &Open, out: &mut String, depth: u8) {
    let mut plain = String::new();
    let mut i = 0;
    let flush = |plain: &mut String, out: &mut String| { escape(plain, out); plain.clear() };
    while i < src.len() {
        let r = &src[i..];
        if let Some(c) = r.strip_prefix('\\').and_then(|x| x.chars().next()).filter(char::is_ascii_punctuation) {
            plain.push(c);
            i += 2;
            continue;
        }
        if r.starts_with('`') {
            let n = r.bytes().take_while(|b| *b == b'`').count();
            if let Some(end) = r[n..].find(&"`".repeat(n)).filter(|e| *e > 0) {
                flush(&mut plain, out);
                code(&r[n..n + end], out);
                i += n + end + n;
                continue;
            }
        }
        if let Some((md, used)) = token(r, names) {
            flush(&mut plain, out);
            out.push_str(&md);
            i += used;
            continue;
        }
        if let Some((text, url, used)) = link(r, plain.chars().last()) {
            flush(&mut plain, out);
            link_md(text, url, out);
            i += used;
            continue;
        }
        if depth < 6 {
            let prev_word = src[..i].chars().last().is_some_and(char::is_alphanumeric);
            let hit = PAIRS.iter().find_map(|(m, open, close)| {
                let body = r.strip_prefix(m)?;
                let end = body.find(m).filter(|e| *e > 0)?;
                let text = &body[..end];
                // snake_case and "2 * 3 * 4" are not emphasis.
                if m.starts_with('_') && (prev_word || body[end + m.len()..].starts_with(char::is_alphanumeric)) { return None }
                if text.starts_with(char::is_whitespace) || text.ends_with(char::is_whitespace) { return None }
                Some((*m, *open, *close, text))
            });
            if let Some((m, open, close, text)) = hit {
                flush(&mut plain, out);
                if m == "||" {
                    let n = reveal.1.replace(reveal.1.get() + 1);
                    // No spaces, as the cover would then show how long each word is.
                    if reveal.0(n) { inline(text, names, reveal, out, depth + 1) } else { out.push_str(&format!("[{}](<{SPOILER}{n}>)", "█".repeat(text.chars().count().clamp(3, 24)))) }
                } else {
                    // Markdown needs a gap between a closing marker and a letter; a zero-width one does.
                    out.push_str(open);
                    inline(text, names, reveal, out, depth + 1);
                    out.push_str(close);
                }
                i += m.len() * 2 + text.len();
                continue;
            }
        }
        let c = r.chars().next().unwrap_or_default();
        plain.push(c);
        i += c.len_utf8();
    }
    flush(&mut plain, out);
}

fn link_md(text: &str, url: &str, out: &mut String) {
    out.push('[');
    escape(text, out);
    out.push_str("](<");
    out.extend(url.chars().filter(|c| !matches!(c, '<' | '>' | '\\') && !c.is_whitespace() && !c.is_control()));
    out.push_str(">)");
}

fn code(text: &str, out: &mut String) {
    let text: String = text.chars().filter(|c| !('\u{e000}'..='\u{f8ff}').contains(c)).map(|c| if c == '\n' { ' ' } else { c }).collect();
    // The fence has to be longer than any run of backticks inside.
    let run = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let f = "`".repeat(run + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') { " " } else { "" };
    out.push_str(&format!("{f}{pad}{text}{pad}{f}"));
}

/// Mentions, custom emoji and timestamps, in either network's spelling.
fn token(r: &str, names: &dyn Names) -> Option<(String, usize)> {
    let mention = |text: String| {
        let mut s = format!("<font color=\"{}\">**", names.mention_colour());
        escape(&text, &mut s);
        s.push_str("**</font>");
        s
    };
    if let Some(body) = r.strip_prefix('<') {
        let end = body.find('>').filter(|e| *e <= 90)?;
        let t = &body[..end];
        let used = end + 2;
        let id = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric());
        if let Some(x) = t.strip_prefix("@&").or(t.strip_prefix('%')).filter(|x| id(x)) {
            return Some((mention(format!("@{}", names.role(x).unwrap_or_else(|| "deleted role".into()))), used));
        }
        if let Some(x) = t.strip_prefix('@').map(|x| x.trim_start_matches('!')).filter(|x| id(x)) {
            return Some((mention(format!("@{}", names.user(x).unwrap_or_else(|| "unknown user".into()))), used));
        }
        if let Some(x) = t.strip_prefix('#').filter(|x| id(x)) {
            return Some((mention(format!("#{}", names.channel(x).unwrap_or_else(|| "unknown channel".into()))), used));
        }
        if let Some((n, e)) = t.strip_prefix("a:").or(t.strip_prefix(':')).and_then(|x| x.split_once(':')).filter(|(_, e)| id(e)) {
            let mut s = String::new();
            escape(&format!(":{}:", names.emoji(e).unwrap_or_else(|| n.into())), &mut s);
            return Some((s, used));
        }
        if let Some(x) = t.strip_prefix("t:") {
            let (secs, style) = x.split_once(':').unwrap_or((x, "f"));
            let at = chrono::DateTime::from_timestamp(secs.parse().ok()?, 0)?.with_timezone(&chrono::Local);
            let f = match style { "t" => "%H:%M", "T" => "%H:%M:%S", "d" => "%d/%m/%Y", "D" => "%-d %B %Y", "F" => "%A, %-d %B %Y %H:%M", "R" => return Some((plain(&ago(at.timestamp())), used)), _ => "%-d %B %Y %H:%M" };
            return Some((plain(&at.format(f).to_string()), used));
        }
        return None;
    }
    if let Some(body) = r.strip_prefix(':') {
        let id = body.get(..26)?;
        if body.as_bytes().get(26) == Some(&b':') && id.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
            return Some((plain(&format!(":{}:", names.emoji(id).unwrap_or_else(|| "emoji".into()))), 28));
        }
    }
    for w in ["@everyone", "@here", "@online"] {
        if r.starts_with(w) { return Some((mention(w.into()), w.len())) }
    }
    None
}

fn plain(s: &str) -> String {
    let mut o = String::new();
    escape(s, &mut o);
    o
}

fn ago(t: i64) -> String {
    let d = t - chrono::Utc::now().timestamp();
    let a = d.abs();
    let (n, u) = match a { 0..=59 => (a, "second"), 60..=3599 => (a / 60, "minute"), 3600..=86_399 => (a / 3600, "hour"), 86_400..=2_591_999 => (a / 86_400, "day"), 2_592_000..=31_535_999 => (a / 2_592_000, "month"), _ => (a / 31_536_000, "year") };
    let s = if n == 1 { "" } else { "s" };
    if d >= 0 { format!("in {n} {u}{s}") } else { format!("{n} {u}{s} ago") }
}

/// `[text](url)`, `<url>` or a bare address. Only web links: a message can't open files or other apps.
fn link(r: &str, prev: Option<char>) -> Option<(&str, &str, usize)> {
    let web = |u: &str| u.starts_with("https://") || u.starts_with("http://");
    if let Some(b) = r.strip_prefix('[') {
        let m = b.find("](")?;
        let e = b[m + 2..].find(')')?;
        let url = b[m + 2..m + 2 + e].trim_matches(['<', '>']);
        let text = &b[..m];
        if !web(url) || text.is_empty() || text.contains('\n') { return None }
        // Text that itself claims to be an address must match, or it could disguise the target.
        let shown = if web(text) && text != url { url } else { text };
        return Some((shown, url, m + e + 4));
    }
    if let Some(b) = r.strip_prefix('<').filter(|b| web(b)) {
        let e = b.find(['>', ' ', '\n']).filter(|e| b.as_bytes()[*e] == b'>')?;
        return Some((&b[..e], &b[..e], e + 2));
    }
    if !web(r) || prev.is_some_and(char::is_alphanumeric) { return None }
    let mut e = r.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`' | '|')).unwrap_or(r.len());
    loop {
        let u = &r[..e];
        let cut = u.ends_with(['.', ',', ';', ':', '!', '?', '\'', '*', '_', '~']) || (u.ends_with(')') && u.matches(')').count() > u.matches('(').count());
        if !cut { break }
        e -= 1;
    }
    (e > 8).then(|| (&r[..e], &r[..e], e))
}

/// IDs when a message is nothing but custom emoji, which are then drawn large.
pub fn only_emoji(src: &str) -> Vec<String> {
    let mut out = vec![];
    for w in src.replace("><", "> <").replace("::", ": :").split_whitespace() {
        let fl = w.strip_prefix('<').and_then(|x| x.strip_suffix('>')).and_then(|x| x.strip_prefix("a:").or(x.strip_prefix(':'))).and_then(|x| x.split_once(':')).map(|x| x.1);
        let st = w.strip_prefix(':').and_then(|x| x.strip_suffix(':')).filter(|x| x.len() == 26);
        match fl.or(st) { Some(id) if id.bytes().all(|b| b.is_ascii_alphanumeric()) => out.push(id.to_string()), _ => return vec![] }
    }
    if out.len() > 12 { vec![] } else { out }
}

/// One line of plain text for replies and notifications.
pub fn preview(src: &str, names: &dyn Names) -> String {
    let md: String = blocks(src, names, &|_| false).into_iter().map(|b| b.text).collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    let mut tag = false;
    let mut it = md.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' => if let Some(n) = it.next() { if !tag { out.push(n) } },
            '<' => tag = true,
            '>' if tag => tag = false,
            _ if tag => {}
            '*' | '~' | '`' | '[' => {}
            ']' => { it.next(); }
            ')' => {}
            '\n' => out.push(' '),
            c => out.push(c),
        }
        if out.len() > 200 { out.push('…'); break }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    struct N;
    impl Names for N {
        fn user(&self, id: &str) -> Option<String> { (id == "1").then(|| "dave*".into()) }
        fn channel(&self, _: &str) -> Option<String> { Some("general".into()) }
        fn role(&self, _: &str) -> Option<String> { None }
        fn emoji(&self, _: &str) -> Option<String> { None }
        fn mention_colour(&self) -> String { "#5865f2".into() }
    }
    fn one(s: &str) -> String { blocks(s, &N, &|_| false).into_iter().map(|b| b.text).collect::<Vec<_>>().join("|") }

    #[test]
    fn formatting() {
        assert_eq!(one("**bold** and *it*"), "**bold** and *it*");
        assert_eq!(one("__u__ ~~s~~ `a*b`"), "<u>u</u> ~~s~~ `a*b`");
        assert_eq!(one("snake_case_name 2 * 3 * 4"), "snake\\_case\\_name 2 \\* 3 \\* 4");
        assert_eq!(one("<b>hi</b>"), "\\<b\\>hi\\<\\/b\\>");
    }
    #[test]
    fn mentions_escape_names() {
        assert_eq!(one("hi <@1>"), "hi <font color=\"#5865f2\">**\\@dave\\***</font>");
    }
    #[test]
    fn links() {
        assert_eq!(one("see https://a.com/x_(y)."), "see [https\\:\\/\\/a\\.com\\/x\\_\\(y\\)](<https://a.com/x_(y)>)\\.");
        assert!(!one("[x](javascript:alert(1))").contains("](<"));
        assert!(one("[https://bank.com](https://evil.com)").starts_with("[https\\:\\/\\/evil"));
    }
    #[test]
    fn blocks_split() {
        let b = blocks("# Title\n> q1\n> q2\ntext\n```rust\nfn x() {}\n```\nafter", &N, &|_| false);
        let k: Vec<Kind> = b.iter().map(|b| b.kind).collect();
        assert_eq!(k, [Kind::Heading(1), Kind::Quote, Kind::Text, Kind::Code, Kind::Text]);
        assert_eq!(b[3].text, "fn x() {}");
    }
    #[test]
    fn spoilers_hide_until_opened() {
        assert!(!one("||secret||").contains("secret"));
        assert!(blocks("||secret||", &N, &|_| true)[0].text.contains("secret"));
        // One at a time, counted across lines and quotes.
        let t: String = blocks("||one|| x\n> ||two||\n# ||three **b**||", &N, &|n| n == 1).into_iter().map(|b| b.text).collect();
        assert!(t.contains("two") && !t.contains("one") && !t.contains("three") && t.contains("(<spoiler:0>)") && t.contains("(<spoiler:2>)"), "{t}");
        assert_eq!(preview("it was ||the butler||", &N), "it was ██████████");
    }
    #[test]
    fn emoji_only() {
        assert_eq!(only_emoji("<:a:12> <a:b:34>"), ["12", "34"]);
        assert!(only_emoji("hi <:a:12>").is_empty() && only_emoji("").is_empty());
    }
    #[test]
    fn previews_are_plain() {
        assert_eq!(preview("**hi** <@1> see https://a.com", &N), "hi @dave* see https://a.com");
    }
    #[test]
    fn odd_input_never_panics() {
        for s in ["```", "**", "||||", "<@", "[](", "\\", "é**é", "<:x:>", ":::::", "https://", "`` ` ``", "***a", "> ", ">>> "] { blocks(s, &N, &|_| true); preview(s, &N); only_emoji(s); }
    }
}
