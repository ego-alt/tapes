//! Text as the Python app compares it: accents set aside, artist spellings normalised.

use std::path::Path;

use fancy_regex::{Captures, Regex};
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

/// A regex compiled once.
macro_rules! re {
    ($p:expr) => {{
        static R: std::sync::LazyLock<fancy_regex::Regex> =
            std::sync::LazyLock::new(|| fancy_regex::Regex::new($p).expect("a valid pattern"));
        &*R
    }};
}
pub(crate) use re;

pub fn hit(r: &Regex, s: &str) -> bool {
    r.is_match(s).unwrap_or(false)
}

pub fn caps<'t>(r: &Regex, s: &'t str) -> Option<Captures<'t, str>> {
    r.captures(s).ok().flatten()
}

pub fn group<'t>(c: &Captures<'t, str>, i: usize) -> &'t str {
    c.get(i).map_or("", |m| m.as_str())
}

pub fn sub(r: &Regex, s: &str, with: &str) -> String {
    r.replace_all(s, with).into_owned()
}

pub fn sub_with(r: &Regex, s: &str, f: impl Fn(&Captures<str>) -> String) -> String {
    r.replace_all(s, |c: &Captures<str>| f(c)).into_owned()
}

/// Python's `str.strip(chars)`.
pub fn strip<'a>(s: &'a str, chars: &str) -> &'a str {
    s.trim_matches(|c| chars.contains(c))
}

/// Python's `str.rstrip(chars)`.
pub fn rstrip<'a>(s: &'a str, chars: &str) -> &'a str {
    s.trim_end_matches(|c| chars.contains(c))
}

/// Python's `re.split`: the pieces between the matches.
pub fn split(r: &Regex, s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = 0;
    for m in r.find_iter(s).flatten() {
        out.push(s[at..m.start()].to_string());
        at = m.end();
    }
    out.push(s[at..].to_string());
    out
}

/// The text, unless it's empty.
pub fn filled(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.is_empty())
}

/// What follows `prefix` (in any case) and the whitespace after it, as `(?i)^{prefix}\s+(.+)$` finds it.
pub fn after_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let mut chars = text.char_indices();
    for p in prefix.chars() {
        let (_, c) = chars.next()?;
        if !c.to_lowercase().eq(p.to_lowercase()) {
            return None;
        }
    }
    let rest = &text[chars.next().map_or(text.len(), |(i, _)| i)..];
    let body = rest.trim_start();
    (rest.starts_with(char::is_whitespace) && !body.is_empty()).then_some(body)
}

/// A failure whose message is already fit to show people.
#[derive(Debug)]
pub struct Shown(pub String);

impl std::fmt::Display for Shown {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Shown {}

/// A failure whose message is already fit to show.
pub fn shown(message: &str) -> anyhow::Error {
    Shown(message.into()).into()
}

/// A file's name without its extension.
pub fn stem(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}
