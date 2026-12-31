//! Deterministic metadata cleanup for ripped songs: pure string work, no network and no
//! fuzzy matching against a music database, so it can never mistag the way an autotagger can.
//!
//! A video title arrives in many shapes. `clean_meta` peels it in order:
//!   1. upload cruft in brackets ("(Official Audio)", "[가사해석]", "(2018)") and trailing
//!      "| Lyrics" or "| Channel" bits;
//!   2. leading noise ("【和訳】", "[가사 번역]", a translated tagline ending ":");
//!   3. structure: "Artist - Song" or "Song - Artist" (by which side names a known artist),
//!      "Artist | Song", "Artist "Song"", "Artist: Song";
//!   4. tidying: "feat." spelled one way, an alias in another script dropped from the artist,
//!      channel suffixes off the artist.
//!
//! The rules are the Python app's, line for line; parity/reference/cleaning.json holds its
//! answers on every title the tests know, and the tests here check against them.

use std::sync::LazyLock;

use fancy_regex::{Captures, Regex};

use crate::text::norm_artist;

/// A regex compiled once.
macro_rules! re {
    ($p:expr) => {{
        static R: std::sync::LazyLock<fancy_regex::Regex> =
            std::sync::LazyLock::new(|| fancy_regex::Regex::new($p).expect("a valid pattern"));
        &*R
    }};
}
pub(crate) use re;

pub(crate) fn hit(r: &Regex, s: &str) -> bool {
    r.is_match(s).unwrap_or(false)
}

pub(crate) fn caps<'t>(r: &Regex, s: &'t str) -> Option<Captures<'t, str>> {
    r.captures(s).ok().flatten()
}

pub(crate) fn group<'t>(c: &Captures<'t, str>, i: usize) -> &'t str {
    c.get(i).map_or("", |m| m.as_str())
}

pub(crate) fn sub(r: &Regex, s: &str, with: &str) -> String {
    r.replace_all(s, with).into_owned()
}

pub(crate) fn sub_with(r: &Regex, s: &str, f: impl Fn(&Captures<str>) -> String) -> String {
    r.replace_all(s, |c: &Captures<str>| f(c)).into_owned()
}

/// Python's `str.strip(chars)`.
pub(crate) fn strip<'a>(s: &'a str, chars: &str) -> &'a str {
    s.trim_matches(|c| chars.contains(c))
}

/// Python's `str.rstrip(chars)`.
fn rstrip<'a>(s: &'a str, chars: &str) -> &'a str {
    s.trim_end_matches(|c| chars.contains(c))
}

/// Words that, on their own, are just YouTube noise.
const CRUFT_WORDS: &[&str] = &[
    "official",
    "offical",
    "music",
    "video",
    "videos",
    "audio",
    "lyric",
    "lyrics",
    "lyrical",
    "visualizer",
    "visualiser",
    "hd",
    "hq",
    "uhd",
    "fhd",
    "4k",
    "8k",
    "mv",
    "explicit",
    "clean",
    "stereo",
    "mono",
    "pcm",
    "remaster",
    "remastered",
    "only",
    "full",
    "album",
    "version",
    "vevo",
    "oficial",
    "officiel",
    "vídeo",
    "clip",
    "clipe",
    "animated",
    "vinyl",
    "reimagined",
    "performance",
    "m/v",
];

/// Single words safe to strip from the end of a title without brackets (not "music" or
/// "video", which can be real titles).
const TRAIL_SOLO: &[&str] = &[
    "lyric",
    "lyrics",
    "lyrical",
    "vevo",
    "hd",
    "hq",
    "uhd",
    "fhd",
    "4k",
    "8k",
    "mv",
    "visualizer",
    "visualiser",
    "remaster",
    "remastered",
];

fn topic() -> &'static Regex {
    re!(r"(?i)\s*-\s*topic$")
}

fn lead_num() -> &'static Regex {
    re!(r"^\s*\d+\s*[.)]\s+")
}

pub(crate) fn title_split() -> &'static Regex {
    re!(r"^(.{1,60}?)(?:\s+[-–—_]\s+|(?<=\w)[-–—]\s+|\s+[-–—](?=\w))(.+)$")
}

fn quoted() -> &'static Regex {
    re!(r#"^(?P<pre>.*?)\s*["“”'‘’「『«]\s*(?P<song>[^"“”‘’」』»]+?)\s*["“”'‘’」』»]\s*(?P<post>.*)$"#)
}

const FEAT: &str = r"(?i)\s*[\(\[]?\b(?:ft|feat|featuring)\b\.?\s+([^()\[\]]+?)[\)\]]?\s*$";

pub(crate) fn feat() -> &'static Regex {
    re!(FEAT)
}

fn feat_at_start() -> &'static Regex {
    re!(&format!("^{FEAT}"))
}

fn cjk() -> &'static Regex {
    re!(r"[\x{3040}-\x{30ff}\x{3400}-\x{9fff}\x{ac00}-\x{d7af}\x{3131}-\x{318e}]")
}

fn latin() -> &'static Regex {
    re!(r"[A-Za-z]")
}

fn word() -> &'static Regex {
    re!(r"\w")
}

fn tokens(s: &str) -> Vec<String> {
    s.trim()
        .to_lowercase()
        .split(|c: char| c.is_whitespace() || "-–—_/|,.".contains(c))
        .filter(|t| !t.is_empty())
        .map(String::from)
        .collect()
}

fn is_all_cruft(inner: &str) -> bool {
    let toks = tokens(inner);
    !toks.is_empty() && toks.iter().all(|t| CRUFT_WORDS.contains(&t.as_str()))
}

fn is_trailing_cruft(seg: &str) -> bool {
    let toks = tokens(seg);
    match toks.len() {
        0 => false,
        1 => TRAIL_SOLO.contains(&toks[0].as_str()),
        _ => toks.iter().all(|t| CRUFT_WORDS.contains(&t.as_str())),
    }
}

fn strip_bracket_cruft(s: &str) -> String {
    sub_with(re!(r"\s*[\(\[]([^()\[\]]*)[\)\]]"), s, |c| {
        if is_all_cruft(group(c, 1)) {
            String::new()
        } else {
            group(c, 0).to_string()
        }
    })
}

fn strip_trailing_cruft(s: &str) -> String {
    let mut s = s.to_string();
    loop {
        let cut = caps(re!(r"\s*[-–—+|]\s*([^-–—+|]+?)\s*$"), &s).and_then(|m| {
            let seg = group(&m, 1);
            (is_trailing_cruft(seg) || !hit(word(), seg)).then(|| m.get(0).map_or(0, |g| g.start()))
        });
        match cut {
            Some(at) => s = s[..at].trim_end().to_string(),
            None => return s,
        }
    }
}

fn unwrap_quotes(s: &str) -> String {
    match caps(re!(r#"^(['"])(.*)\1$"#), s) {
        Some(m) => group(&m, 2).trim().to_string(),
        None => s.to_string(),
    }
}

/// A video title with its upload cruft taken off: the rip's first guess at the song.
pub fn clean_title(title: &str) -> String {
    if title.is_empty() {
        return String::new();
    }
    let out = strip_trailing_cruft(&strip_bracket_cruft(title));
    let out = sub(re!(r"\s{2,}"), &sub(topic(), &out, ""), " ");
    unwrap_quotes(strip(&out, " -–—"))
}

/// Same act, allowing channel spellings ("EminemMusic", "AdeleVEVO", "Official Arctic
/// Monkeys"). Exact after normalising.
pub(crate) fn same_artist(a: &str, b: &str) -> bool {
    let (na, nb) = (norm_artist(a), norm_artist(b));
    let (na, nb) = (
        na.strip_prefix("official").unwrap_or(&na),
        nb.strip_prefix("official").unwrap_or(&nb),
    );
    !na.is_empty() && na == nb
}

/// A bracketed group that isn't part of the song's name.
fn is_note(inner: &str) -> bool {
    let note = is_all_cruft(inner)
        || hit(re!(r"^\s*(19|20)\d{2}\s*$"), inner)
        || hit(
            re!(r"(?i)^\s*((19|20)\d{2}\s*)?(digital(ly)?\s*)?remaster(ed)?(\s*version)?(\s*(19|20)\d{2})?\s*$"),
            inner,
        )
        || hit(
            re!(
                r"(?i)^\s*(\d{3,4}p|hd|hq|4k|8k|high\s*quality|best\s*quality|audio(\s*only)?|official|explicit|clean|uncensored|dirty)(\s*(hd|hq|\d{3,4}p))?\s*$"
            ),
            inner,
        )
        || hit(
            re!(r"(?i)^\s*(deluxe|expanded|anniversary|bonus)(\s+(edition|version|track))?\s*$"),
            inner,
        )
        || hit(re!(r"(?i)^\s*(prod\.?|produced)\s+(by\s+)?\S"), inner)
        || hit(
            re!(
                r"(?i)(lyric|letra|legend|tradu|subt|sub\b|vietsub|thaisub|engsub|indo\s?sub|terjemah|lirik|가사|해석|번역|자막|한글|中字|中文|翻譯|翻译|歌詞|歌词|和訳|日本語|แปล|перевод|текст)"
            ),
            inner,
        )
        || hit(re!(r"(?i)^\s*(?:by|directed by|dir\.?)\s"), inner);
    if note {
        return true;
    }
    const VIDEOISH: &[&str] = &[
        "official",
        "oficial",
        "officiel",
        "video",
        "vídeo",
        "visualizer",
        "visualiser",
        "audio",
        "mv",
        "m/v",
        "clip",
        "clipe",
        "lyric",
        "lyrics",
    ];
    const SONGISH: &[&str] = &[
        "live", "remix", "edit", "mix", "version", "ver", "acoustic", "demo", "cover",
    ];
    let toks = tokens(&inner.replace('°', ""));
    if !toks.is_empty()
        && toks.len() <= 6
        && toks.iter().any(|t| VIDEOISH.contains(&t.as_str()))
        && !toks.iter().any(|t| SONGISH.contains(&t.as_str()))
    {
        return true;
    }
    let toks = tokens(inner);
    !toks.is_empty()
        && toks.iter().all(|t| {
            CRUFT_WORDS.contains(&t.as_str()) || ["lyric", "lyrics", "m/v", "m", "v", "official"].contains(&t.as_str())
        })
}

/// "Digital Love video oficial HD", "Vampire 🧛‍♂️" → just the song: only words that never
/// end a real title, and only with something left in front.
fn strip_tail_words(s: &str) -> String {
    let out = sub(
        re!(r"[\s\x{200d}\x{fe0f}\x{1F000}-\x{1FAFF}\x{2600}-\x{27BF}]+$"),
        s,
        "",
    );
    let out = sub(
        re!(
            r"(?i)(?:\s+(?:official|oficial|original|music|lyrics?|video|vídeo|clip|audio|hd|hq|4k|1080p|remastered|full\s+song))+\s*$"
        ),
        &out,
        "",
    );
    if hit(word(), &out) { out } else { s.to_string() }
}

fn strip_notes(s: &str) -> String {
    let mut s = s.to_string();
    loop {
        let next = sub_with(
            re!(r"\s*([\(\[【〔（{])([^()\[\]【】〔〕（）{}]*)([\)\]】〕）}])"),
            &s,
            |c| {
                if is_note(group(c, 2)) {
                    String::new()
                } else {
                    group(c, 0).to_string()
                }
            },
        );
        if next == s {
            break;
        }
        s = next;
    }
    let s = sub(re!(r"(?i)\.(mp3|mp4|m4a|webm|wav|flac)\s*$"), &s, "");
    let s = sub(re!(r"\s+@\S.*$"), &s, "");
    let s = sub(re!(r"(?i)^(?:แปลเพลง|가사해석|가사|中字|和訳|lyrics?:?)\s+"), &s, "");
    let mut s = sub(re!(r#"(\s[-–—]\s.*?\S)\s+["“][^"“”]{18,}["”]\s*$"#), &s, "$1");
    let tail = re!(
        r"(?i)(?:\s+|(?<=[」』】]))(?:lyrics?|letras?|legendado|traducción|tradução|lirik|가사|해석|번역|자막|한글|中字|中文|中英|翻譯|翻译|歌詞|歌词|和訳|แปล)\S*[^|]*$"
    );
    if let Some(at) = tail.find(&s).ok().flatten().map(|m| m.start()).filter(|at| *at > 0) {
        s.truncate(at);
        if hit(latin(), &s) {
            s = sub(
                re!(r"[\s\x{3040}-\x{30ff}\x{3400}-\x{9fff}\x{ac00}-\x{d7af}]+$"),
                &s,
                "",
            );
        }
    }
    s
}

fn matches(name: &str, hints: &[String]) -> bool {
    !name.is_empty() && hints.iter().any(|h| !h.is_empty() && same_artist(name, h))
}

/// "NewJeans (뉴진스)" → "NewJeans": a name given twice in two scripts keeps the Latin one.
pub(crate) fn strip_alias(name: &str) -> String {
    let Some(m) = caps(re!(r"^\s*(.+?)\s*[\(（]([^()（）]+)[\)）]\s*$"), name) else {
        return name.trim().to_string();
    };
    let (outer, inner) = (group(&m, 1).trim(), group(&m, 2).trim());
    if hit(cjk(), outer) != hit(cjk(), inner) {
        return if hit(latin(), outer) { outer } else { inner }.to_string();
    }
    name.trim().to_string()
}

/// The hinted artist `side` names, allowing noise around it (a tagline, the name in two
/// scripts, a trailing year), as written in `side`.
pub(crate) fn find_artist(side: &str, hints: &[String]) -> Option<String> {
    if side.is_empty() {
        return None;
    }
    let side = sub(re!(r"\s*[\[【][^\]】]*[\]】]\s*$"), side, "").trim().to_string();
    let side = sub(
        re!(r"(?i)\s*\((?:speed|sped|slowed|lyrics?|audio)[^)]*\)\s*$"),
        &side,
        "",
    )
    .trim()
    .to_string();
    let alias = strip_alias(&side);
    let latin_words: Vec<&str> = alias
        .split_whitespace()
        .filter(|w| !hit(cjk(), w) && !hit(re!(r"^\W+$"), w))
        .collect();
    let latin_name = latin_words.join(" ");
    if !latin_name.is_empty() && latin_name != alias && hit(latin(), &latin_name) && matches(&latin_name, hints) {
        return Some(latin_name);
    }
    if !(hit(cjk(), &alias) && hit(latin(), &alias)) && matches(&alias, hints) {
        return Some(alias);
    }
    let words: Vec<&str> = side.split_whitespace().collect();
    for h in hints {
        let nh = norm_artist(h);
        if nh.is_empty() {
            continue;
        }
        for i in 1..words.len() {
            let joined = sub(re!(r"\s+(19|20)\d{2}$"), &words[i..].join(" "), "");
            let tail = strip(joined.trim(), " ,:");
            if !hit(re!(r"^\w"), tail) || (hit(cjk(), tail) && !hit(cjk(), h) && strip_alias(tail) == tail) {
                continue;
            }
            if norm_artist(tail) == nh || norm_artist(&strip_alias(tail)) == nh {
                let before = words[..i].join(" ").to_lowercase();
                if hit(re!(r"(&|\bx|\band|\bwith|,|\+|/|\by|\bft\.?|\bfeat\.?)$"), &before) {
                    return Some(side);
                }
                return Some(strip_alias(tail));
            }
        }
    }
    matches(&alias, hints).then_some(alias)
}

fn tidy_artist(a: &str) -> String {
    let a = sub(topic(), a, "");
    let a = sub(lead_num(), a.trim(), "");
    let a = sub(re!(r"^@"), &a, "");
    let a = if hit(re!(r"(?i)^vevo$"), &a) {
        a
    } else {
        sub(re!(r"(?i)\s*vevo$"), &a, "")
    };
    let a = sub(re!(r"(?i)^(official)\s+|\s+(official)$"), &a, "");
    strip(&strip_alias(&a), " -–—|:").to_string()
}

fn tidy_title(t: &str) -> String {
    let t = sub(re!(r"\s{2,}"), t, " ");
    let mut t = strip(&t, " -–—|:·•/").to_string();
    if let Some(m) = caps(feat(), &t) {
        let at = m.get(0).map_or(0, |g| g.start());
        if at > 0 {
            t = format!("{} (feat. {})", rstrip(&t[..at], " -–—"), group(&m, 1).trim());
        }
    }
    unwrap_quotes(t.trim())
}

/// (title, artist) from the two halves around a separator: the half naming a known artist
/// is the artist; otherwise the usual "Artist - Song".
fn orient(left: &str, right: &str, hints: &[String]) -> (String, String) {
    let (la, ra) = (find_artist(left, hints), find_artist(right, hints));
    if let (Some(ra), None) = (&ra, &la) {
        return (left.to_string(), ra.clone());
    }
    (right.to_string(), la.unwrap_or_else(|| left.to_string()))
}

/// Separators that only count after a known artist: "Peso Pluma: Ella Baila Sola",
/// "Mac Miller-Good News", "Burial, Archangel", "Burial   Archangel", "Lemon/ Kenshi
/// Yonezu", "Coffee by Beabadoobee".
const LOOSE_SPLITS: [&str; 6] = [
    r"^(.{1,60}?)[:：]\s+(.+)$",
    r"^(.{1,60}?)[-–—](.+)$",
    r"^(.{1,60}?),\s+(.+)$",
    r"^(.{1,60}?)\s{2,}(.+)$",
    r"^(.{1,60}?)\s*[/／_]\s*(.+)$",
    r"^(.+?)\s+by\s+(.+)$",
];

fn loose_splits() -> &'static [Regex] {
    static R: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        LOOSE_SPLITS
            .iter()
            .map(|p| Regex::new(p).expect("a valid pattern"))
            .collect()
    });
    &R
}

/// Cleaned (title, artist). `artist` is the uploader-derived tag (often the channel);
/// `known` are trusted names (the library's artists, the playlist's) that tell "Song -
/// Artist" from "Artist - Song" and see past leading noise.
pub fn clean_meta(title: &str, artist: &str, known: &[String]) -> (String, String) {
    let mut channel = tidy_artist(artist);
    let mut hints: Vec<String> = std::iter::once(channel.clone())
        .chain(known.iter().cloned())
        .filter(|h| !h.is_empty())
        .collect();

    let mut t = title.replace('\u{a0}', " ").trim().to_string();
    if let Some(m) = caps(re!(r"^[「『【]\s*(.+?)\s*[」』】]$"), &t) {
        t = group(&m, 1).to_string();
    }
    t = strip_notes(&t);
    t = sub(re!(r"\s+[-–—]\s+(?:[-–—]\s+)+"), &t, " - ");
    t = strip_tail_words(&t);
    t = strip_trailing_cruft(&t);
    t = sub(topic(), &t, "");
    if let Some(m) = caps(re!(r"^(.+?)\s+[-–—|]\s+([^-–—|]+?)(?:\s+(?:19|20)\d{2})?$"), &t)
        && !channel.is_empty()
        && same_artist(group(&m, 2), &channel)
        && hit(title_split(), group(&m, 1))
    {
        t = group(&m, 1).to_string();
    }
    t = sub(lead_num(), &t, "");
    while let Some(end) = caps(re!(r"^\s*[\(\[【〔（]([^()\[\]【】〔〕（）]*)[\)\]】〕）]\s*"), &t)
        .and_then(|m| m.get(0))
        .map(|m| m.end())
    {
        if t[end..].trim().is_empty() {
            break;
        }
        t = t[end..].to_string();
    }
    if let Some(m) = caps(re!(r"^(.{1,80}?)[:：,]\s+(.+?\s[-–—]\s.+)$"), &t)
        && !matches(group(&m, 1), &hints)
    {
        t = group(&m, 2).to_string();
    }

    let parts: Vec<String> = split(re!(r"\s+(?:\||//|•|·)\s+"), &t);
    if parts.len() > 1 {
        let keep: Vec<&String> = parts
            .iter()
            .filter(|p| {
                !(is_note(p)
                    || is_trailing_cruft(p)
                    || matches(p, std::slice::from_ref(&channel))
                    || ["verified", "lyrics", "official"].contains(&p.trim().to_lowercase().as_str()))
            })
            .collect();
        let artist_parts: Vec<&&String> = keep.iter().filter(|p| matches(p, &hints)).collect();
        let others: Vec<&&String> = keep.iter().filter(|p| !matches(p, &hints)).collect();
        if let (Some(a), Some(o)) = (artist_parts.first(), others.first()) {
            channel = tidy_artist(a);
            t = o.to_string();
            hints.insert(0, channel.clone());
        } else if !keep.is_empty() {
            let shaped: Vec<&&String> = keep
                .iter()
                .filter(|p| hit(title_split(), p.trim()) || hit(quoted(), p.trim()))
                .collect();
            t = shaped.first().map_or_else(|| keep[0].to_string(), |p| p.to_string());
        }
    }

    let mut new_artist = channel.clone();
    let m = caps(title_split(), &t).map(|m| {
        (
            group(&m, 1).to_string(),
            group(&m, 2).to_string(),
            m.get(1).map_or(0, |g| g.end()),
        )
    });
    let q = caps(quoted(), &t).map(|q| {
        let at = q.name("song").map_or(0, |g| g.start());
        (
            q.name("pre").map_or("", |g| g.as_str()).to_string(),
            q.name("song").map_or("", |g| g.as_str()).to_string(),
            q.name("post").map_or("", |g| g.as_str()).to_string(),
            at,
        )
    });
    let quote_after_split = matches!((&m, &q), (Some(m), Some(q)) if q.3 > m.2);
    if let Some((pre, song, post, _)) = q.as_ref().filter(|q| !q.1.trim().is_empty() && !quote_after_split) {
        let pre = strip(pre, " -–—|:");
        if !pre.is_empty() {
            let pre = sub(re!(r"(?i)\s+(performs|presents|sings)$"), pre, "");
            new_artist = tidy_artist(&find_artist(&pre, &hints).unwrap_or(pre));
        }
        let with_feat = !post.is_empty() && hit(feat_at_start(), &format!(" {post}"));
        t = if with_feat {
            format!("{song} {post}")
        } else {
            song.clone()
        };
    } else if let Some((left, right, _)) = &m {
        let (left, right) = (left.trim(), right.trim());
        let balanced = left.matches('(').count() == left.matches(')').count()
            && left.matches('[').count() == left.matches(']').count();
        if !right.is_empty() && balanced {
            if hit(re!(r"^\d+[.)]?$"), left) {
                t = right.to_string();
            } else if hit(re!(r"[^\W\d_]"), left) {
                let (song, a) = orient(left, right, &hints);
                t = song;
                new_artist = tidy_artist(&a);
            }
        }
    } else {
        let base = if known.is_empty() { &hints } else { known };
        let loose: Vec<String> = base
            .iter()
            .filter(|h| norm_artist(h).chars().count() >= 4)
            .cloned()
            .collect();
        let long: Vec<String> = loose
            .iter()
            .filter(|h| norm_artist(h).chars().count() >= 6)
            .cloned()
            .collect();
        let mut split_found = false;
        for (i, pat) in loose_splits().iter().enumerate() {
            let Some(m) = caps(pat, &t) else { continue };
            let (left, right) = (group(&m, 1).trim().to_string(), group(&m, 2).trim().to_string());
            if left.is_empty() || right.is_empty() {
                continue;
            }
            let names = if i < 2 { &loose } else { &long };
            let (la, ra) = (find_artist(&left, names), find_artist(&right, names));
            if i >= 4 {
                if let (Some(ra), None) = (&ra, &la) {
                    new_artist = tidy_artist(ra);
                    t = left;
                    split_found = true;
                    break;
                }
                if i == 5 {
                    continue;
                }
            }
            if let Some(la) = la {
                new_artist = tidy_artist(&la);
                t = right;
                split_found = true;
                break;
            }
        }
        if !split_found {
            for h in &long {
                let pattern = format!(r"(?i)^{}\s+(.+)$", fancy_regex::escape(h));
                if let Some(rest) = Regex::new(&pattern)
                    .ok()
                    .and_then(|r| caps(&r, &t).map(|m| group(&m, 1).to_string()))
                {
                    new_artist = h.clone();
                    t = rest;
                    break;
                }
            }
        }
    }

    let t = tidy_title(&strip_tail_words(&strip_trailing_cruft(&strip_notes(&t))));
    let t = if hit(word(), &t) { t } else { tidy_title(title) };
    (t, new_artist.trim().to_string())
}

/// Python's `re.split`: the pieces between the matches.
fn split(r: &Regex, s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = 0;
    for m in r.find_iter(s).flatten() {
        out.push(s[at..m.start()].to_string());
        at = m.end();
    }
    out.push(s[at..].to_string());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_python_rules_on_every_known_title() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../parity/reference/cleaning.json");
        let cases: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut wrong = Vec::new();
        for c in &cases {
            let s = |k: &str| c[k].as_str().unwrap_or("").to_string();
            let known: Vec<String> = c["known"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| k.as_str().unwrap().to_string())
                .collect();
            let got = clean_meta(&s("title"), &s("channel"), &known);
            let want = (
                c["meta"][0].as_str().unwrap().to_string(),
                c["meta"][1].as_str().unwrap().to_string(),
            );
            if got != want {
                wrong.push(format!("{:?}\n    want {want:?}\n    got  {got:?}", s("title")));
            }
            if clean_title(&s("title")) != s("clean") {
                wrong.push(format!(
                    "clean_title {:?}: want {:?} got {:?}",
                    s("title"),
                    s("clean"),
                    clean_title(&s("title"))
                ));
            }
        }
        assert!(
            wrong.is_empty(),
            "{} of {} differ:\n{}",
            wrong.len(),
            cases.len(),
            wrong.join("\n")
        );
    }
}
