//! The requests a network's API has, for the API console. Its plugin brings the list.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Endpoint {
    pub method: String,
    pub path: String,
    pub group: String,
    pub title: String,
    /// Required names end in `*`.
    pub body: Vec<String>,
    pub query: Vec<String>,
}

impl Endpoint {
    /// Names inside `{}`, in order.
    pub fn params(&self) -> Vec<&str> {
        self.path.split('{').skip(1).filter_map(|p| p.split('}').next()).collect()
    }

    /// Fills the path. Every part is escaped, so a value can't change which request is made.
    pub fn fill(&self, values: &[String]) -> Option<String> {
        let mut out = self.path.clone();
        for (i, name) in self.params().into_iter().enumerate() {
            let v = values.get(i)?.trim();
            if v.is_empty() { return None }
            out = out.replacen(&format!("{{{name}}}"), &crate::rest::seg(v), 1);
        }
        Some(out)
    }
}

pub fn read(text: &str) -> Vec<Endpoint> {
    let list = |s: &str| s.split(',').filter(|x| !x.is_empty()).map(String::from).collect();
    text.lines().filter_map(|l| {
        let mut c = l.split('\t');
        Some(Endpoint { method: c.next()?.into(), path: c.next().filter(|p| p.starts_with('/'))?.into(), group: c.next()?.into(), title: c.next()?.into(), body: list(c.next()?), query: list(c.next()?) })
    }).collect()
}

pub fn search(all: &[Endpoint], text: &str) -> Vec<Endpoint> {
    let words: Vec<String> = text.to_lowercase().split_whitespace().map(String::from).collect();
    all.iter().filter(|e| {
        let hay = format!("{} {} {} {}", e.method, e.path, e.group, e.title).to_lowercase();
        words.iter().all(|w| hay.contains(w))
    }).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_lists_are_whole() {
        for (t, n) in [(include_str!("../../../plugins/fluxer/src/catalogue.tsv"), 400), (include_str!("../../../plugins/stoat/src/catalogue.tsv"), 120)] {
            assert_eq!(read(t).len(), t.lines().count());
            assert!(read(t).len() > n);
        }
    }
    #[test]
    fn paths_fill_safely() {
        let e = search(&read(include_str!("../../../plugins/stoat/src/catalogue.tsv")), "ban put").remove(0);
        assert!(e.fill(&["S".into()]).is_none());
        assert_eq!(e.fill(&["S".into(), "a/b".into()]).unwrap(), "/servers/S/bans/a%2Fb");
    }
}
