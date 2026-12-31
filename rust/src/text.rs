//! Text as the Python app compares it: accents set aside, artist spellings normalised.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::canonical_combining_class;

/// Accents set aside: "ROSALÍA" → "ROSALIA" (NFKD, combining marks dropped).
pub fn fold(s: &str) -> String {
    s.nfkd().filter(|c| canonical_combining_class(*c) == 0).collect()
}

/// Python's `str.casefold`.
pub fn casefold(s: &str) -> String {
    caseless::default_case_fold_str(s)
}

/// An artist's name reduced to what tells it apart: folded, lowercased, a channel's
/// trailing "VEVO", "Official", "Music"… taken off, then only letters, digits and CJK.
pub fn norm_artist(s: &str) -> String {
    let mut s = fold(s).to_lowercase().trim().to_string();
    for tail in ["vevo", "official", "music", "tv", "records", "hq", "hd"] {
        if let Some(cut) = s.strip_suffix(tail) {
            s = cut.to_string();
            break;
        }
    }
    s.chars()
        .filter(|c| c.is_ascii_digit() || c.is_ascii_lowercase() || ('\u{4e00}'..='\u{9fff}').contains(c))
        .collect()
}

/// `name` snapped onto an existing spelling it normalises to (the first seen wins), or as it is.
pub fn reconcile_artist(name: &str, existing: &[String]) -> String {
    let key = norm_artist(name);
    if name.is_empty() || key.is_empty() {
        return name.to_string();
    }
    existing
        .iter()
        .find(|o| !o.is_empty() && *o != name && norm_artist(o) == key)
        .cloned()
        .unwrap_or_else(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_and_artists() {
        assert_eq!(fold("ROSALÍA"), "ROSALIA");
        assert_eq!(casefold("Straße"), "strasse");
        assert_eq!(norm_artist("AdeleVEVO"), "adele");
        assert_eq!(norm_artist("Fred again . ."), "fredagain");
        assert_eq!(norm_artist("陳奕迅"), "陳奕迅");
        let seen = vec!["My Little Airport".to_string()];
        assert_eq!(reconcile_artist("my little airport", &seen), "My Little Airport");
        assert_eq!(reconcile_artist("Mitski", &seen), "Mitski");
    }
}
