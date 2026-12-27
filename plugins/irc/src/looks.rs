//! Bold, colours and the rest, which IRC marks with control characters.

use rl_plugin_kit::Span;

const COLOURS: [&str; 99] = [
    "ffffff", "000000", "00007f", "009300", "ff0000", "7f0000", "9c009c", "fc7f00", "ffff00", "00fc00", "009393", "00ffff", "0000fc", "ff00ff", "7f7f7f", "d2d2d2",
    "470000", "472100", "474700", "324700", "004700", "00472c", "004747", "002747", "000047", "2e0047", "470047", "47002a", "740000", "743a00", "747400", "517400", "007400", "007449", "007474", "004074", "000074", "4b0074", "740074", "740045",
    "b50000", "b56300", "b5b500", "7db500", "00b500", "00b571", "00b5b5", "0063b5", "0000b5", "7500b5", "b500b5", "b5006b", "ff0000", "ff8c00", "ffff00", "b2ff00", "00ff00", "00ffa0", "00ffff", "008cff", "0000ff", "a500ff", "ff00ff", "ff0098",
    "ff5959", "ffb459", "ffff71", "cfff60", "6fff6f", "65ffc9", "6dffff", "59b4ff", "5959ff", "c459ff", "ff66ff", "ff59bc", "ff9c9c", "ffd39c", "ffff9c", "e2ff9c", "9cff9c", "9cffdb", "9cffff", "9cd3ff", "9c9cff", "dc9cff", "ff9cff", "ff94d3",
    "000000", "131313", "282828", "363636", "4d4d4d", "656565", "818181", "9f9f9f", "bcbcbc", "e2e2e2", "ffffff",
];

/// The text without its marks, and the same in stretches with their looks.
pub fn read(s: &str) -> (String, Vec<Span>) {
    let mut out: Vec<Span> = vec![];
    let mut now = Span::default();
    let push = |now: &mut Span, out: &mut Vec<Span>| { if !now.text.is_empty() { let next = Span { text: String::new(), ..now.clone() }; out.push(std::mem::replace(now, next)) } };
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < c.len() {
        let x = c[i];
        i += 1;
        if !matches!(x, '\x02' | '\x1d' | '\x1f' | '\x1e' | '\x11' | '\x16' | '\x0f' | '\x03' | '\x04') { if !x.is_control() || x == '\t' || x == '\n' { now.text.push(x) } continue }
        push(&mut now, &mut out);
        match x {
            '\x02' => now.bold ^= true,
            '\x1d' => now.italic ^= true,
            '\x1f' => now.underline ^= true,
            '\x1e' => now.strike ^= true,
            '\x11' => now.mono ^= true,
            '\x0f' => now = Span::default(),
            '\x03' => {
                let digits = |i: usize| c[i..].iter().take(2).take_while(|d| d.is_ascii_digit()).collect::<String>();
                let f = digits(i);
                i += f.len();
                now.colour = f.parse::<usize>().ok().and_then(|n| COLOURS.get(n)).map(|h| format!("#{h}"));
                // The background is left out: chat bubbles have their own.
                if !f.is_empty() && c.get(i) == Some(&',') { let b = digits(i + 1); if !b.is_empty() { i += 1 + b.len() } }
            }
            '\x04' => {
                let hex = |i: usize| c.get(i..i + 6).filter(|h| h.iter().all(char::is_ascii_hexdigit)).map(|h| h.iter().collect::<String>().to_lowercase());
                match hex(i) { Some(h) => { i += 6; now.colour = Some(format!("#{h}")); if c.get(i) == Some(&',') && hex(i + 1).is_some() { i += 7 } } None => now.colour = None }
            }
            _ => {}
        }
    }
    push(&mut now, &mut out);
    let plain = out.iter().map(|s| s.text.as_str()).collect();
    (plain, out)
}

/// `**bold**`, `*italic*`, `__underlined__`, `~~struck~~` and `` `code` `` as typed, to IRC's marks.
pub fn write(s: &str) -> String {
    let marks = [("`", '\x11'), ("**", '\x02'), ("__", '\x1f'), ("~~", '\x1e'), ("*", '\x1d')];
    let mut out = String::new();
    let mut r = s;
    'next: while !r.is_empty() {
        for (m, code) in marks {
            let Some(rest) = r.strip_prefix(m) else { continue };
            let Some(end) = rest.find(m).filter(|e| *e > 0) else { continue };
            let inner = &rest[..end];
            if inner.starts_with(char::is_whitespace) || inner.ends_with(char::is_whitespace) || (m == "*" && inner.starts_with('*')) { continue }
            out.push(code);
            if m == "`" { out.push_str(inner) } else { out.push_str(&write(inner)) }
            out.push(code);
            r = &rest[end + m.len()..];
            continue 'next;
        }
        let c = r.chars().next().unwrap_or_default();
        out.push(c);
        r = &r[c.len_utf8()..];
    }
    out
}
