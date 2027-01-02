//! How well a name fits what's being typed in the quick switcher.

/// Higher is better, `None` when it doesn't fit. Every word of `q` has to be in the name or in `around`, such as
/// its server's name. Both are compared without regard to case.
pub fn score(name: &str, around: &str, q: &str) -> Option<i32> {
    let (name, around) = (name.to_lowercase(), around.to_lowercase());
    let mut total = 0;
    for w in q.to_lowercase().split_whitespace() {
        total += if name == w { 120 }
            else if name.starts_with(w) { 100 }
            else if name.match_indices(w).any(|(i, _)| !name[..i].ends_with(char::is_alphanumeric)) { 80 }
            else if name.contains(w) { 60 }
            else if around.contains(w) { 15 }
            // Letters in order, such as "gnrl" for "general".
            else if w.chars().count() >= 3 && { let mut n = name.chars(); w.chars().all(|c| n.any(|x| x == c)) } { 20 }
            else { return None };
    }
    // Among equals, the shorter name is the closer one.
    Some(total - (name.chars().count() as i32 / 4).min(12))
}

#[cfg(test)]
mod tests {
    use super::score;
    #[test]
    fn closer_names_come_first() {
        let s = |n: &str| score(n, "Night Shift", "gen").unwrap();
        assert!(s("gen") > s("general") && s("general") > s("old-general") && s("old-general") > s("oxygen") && s("oxygen") > s("green-team"));
        assert!(score("General", "Night Shift", "night GEN").is_some());
        assert_eq!(score("general", "Night Shift", "gen day"), None);
        assert_eq!(score("general", "", "gx"), None);
        assert!(score("ÉCOLE", "", "éc").is_some());
        assert!(score("anything", "", "").is_some());
    }
}
