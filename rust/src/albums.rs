//! Album context from the playlist a song was ripped from. A video carries an album only
//! when YouTube generated it ("Artist - Topic" uploads); most album playlists are the
//! artist's own channel or a fan's "Artist - Album (Full Album)". This reads the playlist's
//! title and owner, and the song's artist, to decide whether the playlist is an album and
//! which one. tests/fixtures/albums.json holds the expected answers.

use fancy_regex::Regex;

use crate::art::Place;
use crate::cleaning::{find_artist, same_artist};
use crate::text::{after_prefix, caps, group, hit, norm_artist, re, strip, sub, sub_with};

/// What the rip knew of the playlist when it was queued.
#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
pub struct Playlist {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub owner: String,
}

fn ytm_album() -> &'static Regex {
    re!(r"^OLAK5uy_")
}

const DECOR_WORDS: &str = concat!(
    r"full\s+album(?:\s+(?:stream|lyrics|hq|in\s+order|clean|explicit|topic))*|full\s+lp|",
    r"album\s+completo|álbum\s+completo|album|álbum|clean|explicit|",
    r"lyrics?|with\s+lyrics|letra|sub\s+español|tradução|legendado|türkçe\s+altyazılı|",
    r"audio|official\s+audio|official\s+videos|(?:lyric|music)\s+videos(?:\s+in\s+order)?|lyrics\s+playlist|",
    r"remaster(?:ed)?(?:\s+(?:19|20)\d{2})?|sub|432\s*hz|hq|hd|topic|playlist|stream|in\s+order|vinyl\s+rip|",
    r"new\s+album\s+(?:19|20)\d{2}|(?:19|20)\d{2}(?:\s+(?:19|20)\d{2})?|disc\s+1\s*(?:&|and)\s*2",
);

/// One or more decorations at the end of a title, each maybe after a separator.
fn decor_tail() -> String {
    format!(r"(?:\s*[-–—/|•·:]?\s*\b(?:{DECOR_WORDS})\b\.?)+\s*$")
}

const GENERIC: &str = concat!(
    r"(?i)^(?:music\s+videos?|videos?|uploads|popular(?:\s+uploads)?|singles?|live|songs|playlist|mix|",
    r"albums?|eps?|official\s+music\s+videos?|lyric\s+videos?|shorts|new|latest|releases|my\s+music)$",
);

fn generic(s: &str) -> bool {
    hit(re!(GENERIC), s)
}

/// The title with its album-ness decorations off, and whether any said "album".
fn strip_decor(title: &str) -> (String, bool) {
    let marked = hit(
        re!(
            r"(?i)\b(?:full\s+album|album\s+completo|álbum\s+completo|album\s+complet|full\s+lp|álbum|album|lp|ep|mixtape|deluxe)\b"
        ),
        title,
    );
    let mut t = sub(re!(r"[\x{1F000}-\x{1FAFF}\x{2600}-\x{27BF}\x{fe0f}\x{200d}]+"), title, "").trim().to_string();
    if let Some(m) = caps(re!(r#"^['‘"“](.+?)['’"”]\s*(?:by\s+.+)?$"#), &t) {
        t = group(&m, 1).to_string();
    }
    t = sub(re!(r#"(?i)\s*["“']\s*(?:full\s+album|(?:19|20)\d{2})\s*["”']"#), &t, "");
    t = sub(
        re!(r"(?i)^\s*(?:(?:album|álbum|full\s+album)\s*[-–—:]\s+|\d{1,2}\s*[-.]\s*(?=\D)|\[[\d.\s-]+\]\s*)"),
        &t,
        "",
    );
    let decor = |inner: &str| {
        inner.is_empty()
            || hit(re!(&format!("(?i)^(?:{})$", decor_tail())), &format!(" {inner}"))
            || hit(re!(&format!("(?i)^(?:{DECOR_WORDS})$")), inner)
            || hit(re!(r"(?i)^(?:full\s+album|album)\s*[-–—]\s*(?:clean|explicit|(?:19|20)\d{2})$"), inner)
            || hit(re!(r"(?i)^full\s+album\b"), inner)
    };
    loop {
        let next = sub_with(re!(r"(?i)\s*[\(\[]\s*(?:[^()\[\]]*?)\s*[\)\]]"), &t, |c| {
            let whole = group(c, 0);
            if decor(strip(whole, " ()[]")) { String::new() } else { whole.to_string() }
        });
        let next = sub(re!(&format!("(?i){}", decor_tail())), next.trim(), "").trim().to_string();
        if next == t {
            break;
        }
        t = next;
    }
    let t = sub(re!(r"\s*@\S+"), &t, "");
    let t = sub(re!(r"\s*\*[\d/\s]*$"), &t, "");
    let t = sub(
        re!(r"(?i)\b(?:\d+(?:st|nd|rd|th)\s+(?:mini\s+|full\s+|studio\s+)?(?:album|ep|lp)|vol\.?\s*\d+)\b"),
        &t,
        "",
    );
    let t = sub(re!(r"\s{2,}"), &t, " ");
    (strip(&t, " -–—|•·:/,").to_string(), marked)
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    caps(re!(r#"^["“”'‘’「『]\s*(.+?)\s*["“”'‘’」』]$"#), s).map_or_else(|| s.to_string(), |m| group(&m, 1).to_string())
}

/// Separators between an artist and an album, strongest first, so "Don't Forget About Me,
/// Demos - Dominic Fike" splits at the dash and never the comma in the album's name.
fn separators() -> [&'static Regex; 6] {
    [
        re!(r"\s+[-–—•·|｜]\s+|\s*[|｜]\s*"),
        re!(r"(?<=\w)[-–—]\s+|\s+[-–—](?=\w)"),
        re!(r"\s*:\s+"),
        re!(r"\s+/\s+"),
        re!(r",\s+"),
        re!(r"(?<=\w)[-–—](?=\w)"),
    ]
}

/// (album, named_artist, marked) from a playlist title, given the song's artist: the album
/// the title gives (None when it isn't one), whether the title itself names the artist,
/// and whether it said "album" anywhere.
pub fn parse_playlist_title(title: &str, artist: &str) -> (Option<String>, bool, bool) {
    let raw = title.trim();
    let not_album = re!(concat!(
        r"(?i)\b(?:slowed|reverb|sped\s*up|speed\s*up|nightcore|8d|3d\s+spatial|instrumentals?|karaoke|",
        r"covers?|remixes|megamix|dj\s+mix|best\s+of|greatest\s+hits|hits|top\s+\d+|",
        r"essentials|this\s+is|radio|favou?rites|reactions?|color\s+coded|",
        r"liked|songs|playlist\s+of|mood|vibes|chill|workout|study|sleep|1\s*hour|loop|",
        r"for\s+you|on\s+repeat|discover|all\s+tracks|complete\s+discography|discography|",
        r"live\s+at\s+\w+\s+\d{4}\s+full\s+concert|concert|tour|set\s+list|setlist)\b",
    ));
    if raw.is_empty() || hit(not_album, raw) {
        return (None, false, false);
    }
    let (t, marked) = strip_decor(raw);
    if t.is_empty() || generic(&t) {
        return (None, false, marked);
    }
    if artist.is_empty() {
        return (Some(unquote(&t)), false, marked);
    }
    let hints = [artist.to_string()];
    let named = |side: &str| find_artist(side, &hints).is_some();
    let quotes = [
        re!(r#"^(?P<pre>.*?)\s*[「『](?P<album>[^」』]+)[」』]\s*(?P<post>.*)$"#),
        re!(r#"^(?P<pre>.*?)\s*["“](?P<album>[^"“”]+)["”]\s*(?P<post>.*)$"#),
        re!(r#"^(?P<pre>.*?)\s*(?:^|(?<=\s))[‘'](?P<album>[^'’]+)['’](?=\s|$)\s*(?P<post>.*)$"#),
    ];
    for quote in quotes {
        let Some(q) = caps(quote, &t) else { continue };
        let part = |name: &str| q.name(name).map_or("", |m| m.as_str());
        let rest = [part("pre"), part("post")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
        let rest = sub(re!(r"['’]s$"), strip(rest.trim(), " -–—:|"), "").trim().to_string();
        if rest.is_empty() || named(&rest) || marked {
            return (Some(part("album").trim().to_string()), !rest.is_empty(), marked);
        }
    }
    let shapes: [(&Regex, usize, usize); 3] = [
        (re!(r"^(.+?)['’]s\s+(.+)$"), 1, 2),
        (re!(r"^(.+?)\s*\(([^()]+)\)\s*$"), 2, 1),
        (re!(r"(?i)^(.+?)\s+by\s+(.+)$"), 2, 1),
    ];
    for (shape, who, what) in shapes {
        if let Some(m) = caps(shape, &t)
            && named(group(&m, who))
        {
            return (Some(unquote(group(&m, what))), true, marked);
        }
    }
    for sep in separators() {
        for at in sep.find_iter(&t).flatten() {
            let (left, right) = (t[..at.start()].trim(), t[at.end()..].trim());
            if left.is_empty() || right.is_empty() {
                continue;
            }
            let album = match (named(left), named(right)) {
                (true, false) => right,
                (false, true) => left,
                _ => continue,
            };
            let bare = strip_decor(album).0;
            return (Some(unquote(if bare.is_empty() { album } else { &bare })), true, marked);
        }
    }
    if let Some(rest) = after_prefix(&t, artist) {
        let rest = sub(re!(r"(?i)^(?:album\s+completo|álbum\s+completo|full\s+album|album)\s+"), rest, "");
        return (Some(unquote(&rest)), true, marked);
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    let key = norm_artist(artist);
    if let Some(i) = (1..words.len()).find(|&i| norm_artist(&words[..i].join(" ")) == key) {
        return (Some(unquote(&words[i..].join(" "))), true, marked);
    }
    (Some(unquote(&t)), false, marked)
}

/// The same album, spelled or punctuated differently.
pub fn same_album(a: &str, b: &str) -> bool {
    let n = |s: &str| sub(re!(r"[\W_]+"), &s.to_lowercase().replace('’', "'"), "");
    let na = n(a);
    !na.is_empty() && na == n(b)
}

/// The album a song's source names, and whether that alone settles it.
pub struct Guess {
    pub album: String,
    pub trusted: bool,
}

/// What the playlist says of this song's album. Trust, strongest first: a YouTube Music
/// album playlist; a title naming this song's artist; an owner who is the artist; a title
/// saying it's an album. A guess not trusted counts only once MusicBrainz confirms it.
pub fn guess(ctx: &Playlist, artist: &str) -> Option<Guess> {
    if ctx.title.is_empty() {
        return None;
    }
    if hit(ytm_album(), &ctx.id) {
        let album = sub(re!(r"(?i)^(?:album|single|ep)\s*[-–—:]\s*"), &ctx.title, "").trim().to_string();
        return (!album.is_empty()).then_some(Guess { album, trusted: true });
    }
    if hit(re!(r"^(?:UU|RD|LL|FL|UL)"), &ctx.id) {
        return None;
    }
    let (album, named, marked) = parse_playlist_title(&ctx.title, artist);
    let album = album.filter(|a| !generic(a) && !(!artist.is_empty() && same_artist(a, artist)))?;
    let owner_is_artist = !artist.is_empty()
        && !ctx.owner.is_empty()
        && (same_artist(&ctx.owner, artist) || find_artist(&ctx.owner, &[artist.to_string()]).is_some());
    Some(Guess { album, trusted: named || owner_is_artist || marked })
}

/// The album this rip belongs to, from its playlist alone, or None.
pub fn album_from_playlist(ctx: &Playlist, artist: &str) -> Option<String> {
    guess(ctx, artist).filter(|g| g.trusted).map(|g| g.album)
}

/// Whether the playlist's order is the album's track order: true when the playlist is
/// that album, so its index can be the track number.
pub fn is_album_order(ctx: &Playlist, artist: &str, album: Option<&str>) -> bool {
    let Some(album) = album.filter(|a| !a.is_empty()) else {
        return false;
    };
    hit(ytm_album(), &ctx.id) || album_from_playlist(ctx, artist).is_some_and(|g| same_album(&g, album))
}

/// `album` snapped onto a spelling the library already has, so one album doesn't split.
pub fn reconcile_album(album: &str, existing: &[String]) -> String {
    existing
        .iter()
        .find(|e| !e.is_empty() && *e != album && same_album(e, album))
        .cloned()
        .unwrap_or_else(|| album.to_string())
}

/// The song's place, from every album it's on (best first): on the one its source names,
/// else one of yours, else the best. A trusted name stands even when it isn't among them.
pub fn choose(places: &[Place], named: Option<Guess>, yours: &[String]) -> Option<Place> {
    let on = |album: &str| places.iter().find(|p| same_album(&p.album, album)).cloned();
    let trusted = |g: Guess| g.trusted.then_some(Place { album: g.album, ..Default::default() });
    let place = named
        .and_then(|g| on(&g.album).or_else(|| trusted(g)))
        .or_else(|| yours.iter().find_map(|a| on(a)))
        .or_else(|| places.first().cloned())?;
    Some(Place { album: reconcile_album(&place.album, yours), ..place })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_named_album_wins_then_yours_then_the_best() {
        let on = |album: &str, n| Place { album: album.into(), track_no: Some(n), ..Default::default() };
        let places = [on("First", 1), on("Don't Forget About Me, Demos", 6)];
        let named = |album: &str, trusted| Some(Guess { album: album.into(), trusted });
        let yours = ["Don’t Forget About Me, Demos".to_string()];
        assert_eq!(choose(&places, named("FIRST", false), &yours), Some(on("First", 1)));
        assert_eq!(choose(&places, None, &yours), Some(on("Don’t Forget About Me, Demos", 6)));
        assert_eq!(choose(&places, None, &[]), Some(on("First", 1)));
        assert_eq!(choose(&places, named("Mixtape", false), &[]), Some(on("First", 1)));
        assert_eq!(
            choose(&[], named("Mixtape", true), &[]),
            Some(Place { album: "Mixtape".into(), ..Default::default() })
        );
        assert_eq!(choose(&[], named("Mixtape", false), &[]), None);
    }

    #[test]
    fn reads_every_known_playlist_as_expected() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/albums.json");
        let cases: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut wrong = Vec::new();
        for c in &cases {
            let ctx: Playlist = serde_json::from_value(c["playlist"].clone()).unwrap();
            let artist = c["artist"].as_str().unwrap_or("");
            let album = album_from_playlist(&ctx, artist);
            let (parsed, named, marked) = parse_playlist_title(&ctx.title, artist);
            let got = serde_json::json!({
                "album": album, "parsed": [parsed, named, marked], "in_order": is_album_order(&ctx, artist, album.as_deref()),
            });
            let want = serde_json::json!({"album": c["album"], "parsed": c["parsed"], "in_order": c["in_order"]});
            if got != want {
                wrong.push(format!("{:?} / {artist:?}\n    want {want}\n    got  {got}", ctx.title));
            }
        }
        assert!(wrong.is_empty(), "{} of {} differ:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
    }
}
