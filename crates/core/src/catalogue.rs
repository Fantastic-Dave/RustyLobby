//! Every endpoint both networks publish, for the API console.
//! Names and parameters only, generated from Fluxer's OpenAPI document and Stoat's routes.

use crate::model::Net;

#[derive(Clone, Debug, PartialEq)]
pub struct Endpoint {
    pub net: Net,
    pub method: &'static str,
    pub path: &'static str,
    pub group: &'static str,
    pub title: &'static str,
    /// Required names end in `*`.
    pub body: Vec<&'static str>,
    pub query: Vec<&'static str>,
}

impl Endpoint {
    /// Names inside `{}`, in order.
    pub fn params(&self) -> Vec<&'static str> {
        self.path.split('{').skip(1).filter_map(|p| p.split('}').next()).collect()
    }

    /// Fills the path. Every part is escaped, so a value can't change which endpoint is called.
    pub fn fill(&self, values: &[String]) -> Option<String> {
        let mut out = self.path.to_string();
        for (i, name) in self.params().into_iter().enumerate() {
            let v = values.get(i)?.trim();
            if v.is_empty() { return None }
            out = out.replacen(&format!("{{{name}}}"), &crate::rest::seg(v), 1);
        }
        Some(out)
    }
}

fn list(s: &'static str) -> Vec<&'static str> {
    s.split(',').filter(|x| !x.is_empty()).collect()
}

pub fn all() -> impl Iterator<Item = Endpoint> {
    include_str!("catalogue.tsv").lines().filter_map(|l| {
        let mut c = l.split('\t');
        Some(Endpoint {
            net: if c.next()? == "stoat" { Net::Stoat } else { Net::Fluxer },
            method: c.next()?,
            path: c.next()?,
            group: c.next()?,
            title: c.next()?,
            body: list(c.next()?),
            query: list(c.next()?),
        })
    })
}

pub fn search(net: Net, text: &str) -> Vec<Endpoint> {
    let words: Vec<String> = text.to_lowercase().split_whitespace().map(String::from).collect();
    all().filter(|e| e.net == net).filter(|e| {
        let hay = format!("{} {} {} {}", e.method, e.path, e.group, e.title).to_lowercase();
        words.iter().all(|w| hay.contains(w))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn whole_catalogue_parses() {
        let lines = include_str!("catalogue.tsv").lines().count();
        assert_eq!(all().count(), lines);
        assert!(all().filter(|e| e.net == Net::Fluxer).count() > 400);
        assert!(all().filter(|e| e.net == Net::Stoat).count() > 120);
        assert!(all().all(|e| e.path.starts_with('/')));
    }
    #[test]
    fn paths_fill_safely() {
        let e = search(Net::Stoat, "ban put").remove(0);
        assert!(e.fill(&["S".into()]).is_none());
        assert_eq!(e.fill(&["S".into(), "a/b".into()]).unwrap(), "/servers/S/bans/a%2Fb");
    }
}
