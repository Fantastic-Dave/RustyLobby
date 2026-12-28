//! Mumble's messages are HTML. The app gets plain text with its looks, and nothing that could load or run.

use rl_plugin_kit::Span;

pub fn read(s: &str) -> (String, Vec<Span>) {
    let mut out: Vec<Span> = vec![];
    // How many of each are open: bold, italic, underlined, struck, code.
    let mut on = [0u32; 5];
    let mut links: Vec<(String, usize)> = vec![];
    // Between `<style>` and its end there's nothing to read.
    let mut skip = 0u32;
    let mut r = s;
    let len = |o: &[Span]| o.iter().map(|x| x.text.len()).sum::<usize>();
    while !r.is_empty() {
        if let Some(t) = r.strip_prefix('<') {
            if let Some(c) = t.strip_prefix("!--") { r = c.find("-->").map_or("", |e| &c[e + 3..]); continue }
            let Some(end) = close(t) else { add(&mut out, "<", &on); r = t; continue };
            let (tag, rest) = (&t[..end], &t[end + 1..]);
            r = rest;
            let (tag, shut) = tag.strip_prefix('/').map_or((tag, false), |t| (t, true));
            let name: String = tag.chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
            let mut mark = |i: usize| on[i] = if shut { on[i].saturating_sub(1) } else { on[i] + 1 };
            match name.as_str() {
                "b" | "strong" | "h1" | "h2" | "h3" => mark(0),
                "i" | "em" => mark(1),
                "u" => mark(2),
                "s" | "strike" | "del" => mark(3),
                "code" | "pre" | "tt" => mark(4),
                "style" | "script" | "head" | "title" => skip = if shut { skip.saturating_sub(1) } else { skip + 1 },
                "br" => add(&mut out, "\n", &on),
                "p" | "div" | "tr" | "ul" | "ol" | "table" if len(&out) > 0 => { if !out.last().is_some_and(|x| x.text.ends_with('\n')) { add(&mut out, "\n", &on) } }
                "li" if !shut => { if len(&out) > 0 && !out.last().is_some_and(|x| x.text.ends_with('\n')) { add(&mut out, "\n", &on) } add(&mut out, "• ", &on) }
                "img" => add(&mut out, "[picture]", &on),
                "a" if !shut => links.push((attribute(tag, "href").unwrap_or_default(), len(&out))),
                // The address stays visible, so a link can't pretend to be another.
                "a" => if let Some((to, from)) = links.pop() {
                    let all: String = out.iter().map(|x| x.text.as_str()).collect();
                    let shown = all.get(from..).unwrap_or_default().trim().to_string();
                    if (to.starts_with("https://") || to.starts_with("http://")) && shown != to && shown != to.trim_end_matches('/') { add(&mut out, &if shown.is_empty() { to } else { format!(" ({to})") }, &on) }
                },
                _ => {}
            }
            continue;
        }
        let end = r.find('<').unwrap_or(r.len());
        if skip == 0 {
            let t = entities(&r[..end]);
            // Line breaks in the source are only spaces.
            let fresh = out.last().is_none_or(|x| x.text.ends_with('\n'));
            let t = if on[4] > 0 { t } else { let t = t.replace(['\n', '\r'], " "); if fresh { t.trim_start().to_string() } else { t } };
            add(&mut out, &t, &on);
        }
        r = &r[end..];
    }
    // Paragraphs leave space at the ends.
    while let Some(l) = out.last_mut() { let k = l.text.trim_end().len(); l.text.truncate(k); if k > 0 { break } out.pop(); }
    while let Some(f) = out.first_mut() { f.text = f.text.trim_start().to_string(); if !f.text.is_empty() { break } out.remove(0); }
    let plain: String = out.iter().map(|x| x.text.as_str()).collect();
    if out.iter().all(|x| *x == Span { text: x.text.clone(), ..Default::default() }) { out.clear() }
    (plain, out)
}

/// Where a tag ends. A `>` inside quotes isn't it.
fn close(t: &str) -> Option<usize> {
    if !t.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!') { return None }
    let mut q = None;
    for (i, c) in t.char_indices() {
        match (q, c) { (Some(x), c) if x == c => q = None, (None, '"' | '\'') => q = Some(c), (None, '>') => return Some(i), _ => {} }
    }
    None
}

fn add(out: &mut Vec<Span>, t: &str, on: &[u32; 5]) {
    if t.is_empty() { return }
    let s = Span { text: String::new(), bold: on[0] > 0, italic: on[1] > 0, underline: on[2] > 0, strike: on[3] > 0, mono: on[4] > 0, colour: None };
    match out.last_mut() { Some(l) if (Span { text: String::new(), ..l.clone() }) == s => l.text.push_str(t), _ => out.push(Span { text: t.into(), ..s }) }
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = low[from..].find(name).map(|i| i + from) {
        from = i + name.len();
        if !low[..i].ends_with(char::is_whitespace) { continue }
        let Some(r) = tag[from..].trim_start().strip_prefix('=') else { continue };
        let r = r.trim_start();
        let v = match r.chars().next()? { q @ ('"' | '\'') => r[1..].split(q).next()?, _ => r.split(char::is_whitespace).next()? };
        return Some(entities(v));
    }
    None
}

fn entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut r = s;
    while let Some(i) = r.find('&') {
        out.push_str(&r[..i]);
        r = &r[i..];
        let name = r[1..].char_indices().take(10).find(|(_, c)| *c == ';').map(|(e, _)| &r[1..1 + e]);
        let c = name.and_then(|n| match n {
            "amp" => Some('&'), "lt" => Some('<'), "gt" => Some('>'), "quot" => Some('"'), "apos" => Some('\''), "nbsp" => Some(' '),
            _ => { let n = n.strip_prefix('#')?; n.strip_prefix(['x', 'X']).map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32) }
        });
        match (c, name) { (Some(c), Some(n)) => { out.push(c); r = &r[n.len() + 2..] } _ => { out.push('&'); r = &r[1..] } }
    }
    out.push_str(r);
    out
}

pub fn escape(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;") }

/// What the person typed: `**bold**`, `*italic*`, `__underlined__`, `~~struck~~`, `` `code` ``, and links that can be clicked.
pub fn write(s: &str) -> String { marks(s).replace('\n', "<br/>") }

fn marks(s: &str) -> String {
    let mut out = String::new();
    let mut r = s;
    'next: while !r.is_empty() {
        for (m, tag) in [("`", "code"), ("**", "b"), ("__", "u"), ("~~", "s"), ("*", "i")] {
            let Some(rest) = r.strip_prefix(m) else { continue };
            let Some(end) = rest.find(m).filter(|e| *e > 0 && !rest.starts_with(' ')) else { continue };
            let inside = if m == "`" { escape(&rest[..end]) } else { marks(&rest[..end]) };
            out += &format!("<{tag}>{inside}</{tag}>");
            r = &rest[end + m.len()..];
            continue 'next;
        }
        if r.starts_with("https://") || r.starts_with("http://") {
            let end = r.find(|c: char| c.is_whitespace() || "<>\"".contains(c)).unwrap_or(r.len());
            let u = escape(r[..end].trim_end_matches(['.', ',', ')', '!', '?']));
            let n = r[..end].trim_end_matches(['.', ',', ')', '!', '?']).len();
            out += &format!("<a href=\"{u}\">{u}</a>");
            r = &r[n..];
            continue;
        }
        let c = r.chars().next().expect("not empty");
        out += &escape(c.encode_utf8(&mut [0; 4]));
        r = &r[c.len_utf8()..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_mumble_sends() {
        let (t, s) = read("<p>Hi <b>there</b> &amp; <i>you</i></p>\n<p>next<br/>line</p>");
        assert_eq!(t, "Hi there & you\nnext\nline");
        assert!(s.iter().any(|x| x.bold && x.text == "there") && s.iter().any(|x| x.italic && x.text == "you"));
        assert_eq!(read("plain"), ("plain".into(), vec![]));
        assert_eq!(read("1 < 2 & 3 > 2; a &lt;b&gt; &#65;&#x42; &unknown; &").0, "1 < 2 & 3 > 2; a <b> AB &unknown; &");
        assert_eq!(read("<img src=\"data:image/png;base64,AAAA>BBB\"/>").0, "[picture]");
        assert_eq!(read("<style>p { x }</style>a<!-- no -->b").0, "ab");
        assert_eq!(read("<ul><li>one</li><li>two</li></ul>").0, "• one\n• two");
    }

    #[test]
    fn links_show_where_they_go() {
        assert_eq!(read("<a href=\"https://a.example/x\">https://a.example/x</a>").0, "https://a.example/x");
        assert_eq!(read("<a href='https://evil.example/'>https://bank.example/</a>").0, "https://bank.example/ (https://evil.example/)");
        assert_eq!(read("<a href=\"javascript:x\">click</a>").0, "click");
        assert_eq!(read("<a href=\"https://a.example/?b=1&amp;c=2\"></a>").0, "https://a.example/?b=1&c=2");
    }

    #[test]
    fn nothing_typed_becomes_html() {
        assert_eq!(write("<b>x</b> & \"y\"\nz"), "&lt;b&gt;x&lt;/b&gt; &amp; &quot;y&quot;<br/>z");
        assert_eq!(write("**a *b* c** `<i>`"), "<b>a <i>b</i> c</b> <code>&lt;i&gt;</code>");
        assert_eq!(write("see https://a.example/?q=1&r=2."), "see <a href=\"https://a.example/?q=1&amp;r=2\">https://a.example/?q=1&amp;r=2</a>.");
        assert_eq!(write("2 * 3 * 4"), "2 * 3 * 4");
        for s in ["a **b** c", "é ü 漢字 *x*", "x & y < z"] { assert_eq!(read(&write(s)).0, s.replace('*', ""), "{s}") }
    }

    #[test]
    fn rubbish_ends() {
        for s in ["<", "<a", "<a href=\"", "&", "&#;", "&#x110000;", "</b></b>", "<!--", "<<<>>>", "<a href=>x</a>", "<é>"] { read(s); }
        let mut seed = 9u32;
        for _ in 0..3000 {
            let s: String = (0..40).map(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); ['<', '>', '/', 'a', 'b', '&', ';', '#', 'x', '"', '\'', ' ', '=', 'é', '!', '-'][(seed >> 20) as usize % 16] }).collect();
            read(&s);
            write(&s);
        }
    }
}
