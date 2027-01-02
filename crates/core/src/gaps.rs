//! Which stretches of a channel are here. Jumping to an old message leaves a hole between it and the newest ones,
//! and what's on either side must not look as if it belonged together.

use crate::OrdId;
use std::{collections::{BTreeMap, BTreeSet}, ops::Bound};

/// Each marks a hole right before this ID. It stays one when that message is deleted.
pub type Gaps = BTreeSet<OrdId>;

/// Everything from `lo` to `hi` has just been loaded. `None` for `lo` means from the very first message.
/// `known` is what was here before.
pub fn filled<T>(known: &BTreeMap<OrdId, T>, gaps: &mut Gaps, lo: Option<&OrdId>, hi: &OrdId) {
    let next = known.range((Bound::Excluded(hi.clone()), Bound::Unbounded)).next().map(|k| k.0.clone());
    let had = (lo.is_none_or(|l| known.contains_key(l)), known.contains_key(hi));
    gaps.retain(|g| g > hi || lo.is_some_and(|l| g <= l));
    if let Some(l) = lo.filter(|l| !had.0 && known.keys().next().is_some_and(|f| f < *l)) { gaps.insert(l.clone()); }
    if let Some(n) = next.filter(|_| !had.1) { gaps.insert(n); }
}

/// The stretch `at` is in, or the newest one.
pub fn stretch(gaps: &Gaps, at: Option<&OrdId>) -> (Bound<OrdId>, Bound<OrdId>) {
    let from = match at { Some(a) => gaps.range(..=a.clone()).next_back(), None => gaps.last() };
    let to = at.and_then(|a| gaps.range((Bound::Excluded(a.clone()), Bound::Unbounded)).next());
    (from.map_or(Bound::Unbounded, |g| Bound::Included(g.clone())), to.map_or(Bound::Unbounded, |g| Bound::Excluded(g.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn o(n: u32) -> OrdId { OrdId::from(format!("{n:04}").as_str()) }
    struct W { known: BTreeMap<OrdId, u32>, gaps: Gaps }
    impl W {
        fn load(&mut self, lo: u32, hi: u32, start: bool) {
            filled(&self.known, &mut self.gaps, (!start).then(|| o(lo)).as_ref(), &o(hi));
            for n in lo..=hi { self.known.insert(o(n), n); }
        }
        fn see(&self, at: Option<u32>) -> (u32, u32) { let v: Vec<u32> = self.known.range(stretch(&self.gaps, at.map(o).as_ref())).map(|x| *x.1).collect(); assert_eq!(v.len() as u32, v[v.len() - 1] - v[0] + 1, "a hole went unnoticed"); (v[0], v[v.len() - 1]) }
    }

    #[test]
    fn stretches_grow_and_join() {
        let mut w = W { known: BTreeMap::new(), gaps: Gaps::new() };
        w.load(900, 950, false);
        assert_eq!(w.see(None), (900, 950));
        w.load(400, 450, false);
        assert_eq!((w.see(None), w.see(Some(420))), ((900, 950), (400, 450)));
        // Further up and down from there.
        w.load(350, 400, false);
        w.load(430, 480, false);
        assert_eq!((w.see(Some(420)), w.see(None)), ((350, 480), (900, 950)));
        // A third one in between, which then meets its neighbours.
        w.load(600, 650, false);
        assert_eq!((w.see(Some(480)), w.see(Some(600))), ((350, 480), (600, 650)));
        w.load(470, 620, false);
        assert_eq!(w.see(Some(360)), (350, 650));
        w.load(640, 910, false);
        assert_eq!((w.see(Some(360)), w.see(None)), ((350, 950), (350, 950)));
        assert!(w.gaps.is_empty());
        // Older than everything, without reaching it, and then from the first message.
        w.load(100, 150, false);
        w.load(1, 120, true);
        assert_eq!((w.see(Some(1)), w.see(None)), ((1, 150), (350, 950)));
        // The message after a hole goes away, and the hole doesn't.
        w.known.remove(&o(350));
        assert_eq!((w.see(Some(1)), w.see(None)), ((1, 150), (351, 950)));
    }
}
