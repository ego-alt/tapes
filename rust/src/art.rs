//! MusicBrainz and the Cover Art Archive (no key): which album a song is on, and album art.
//! Their etiquette is kept: a descriptive User-Agent and at most one lookup a second.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::json::text;
use crate::linking::full_title;
use crate::text::{re, sub};
use crate::{images, net};

const MIN_SCORE: i64 = 85;
const TRIES: u64 = 5;

static UA: LazyLock<String> = LazyLock::new(|| {
    std::env::var("MUSICBRAINZ_UA").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| {
        let contact = std::env::var("MUSICBRAINZ_CONTACT").ok().filter(|v| !v.is_empty());
        format!("tapes/0.1 ( {} )", contact.as_deref().unwrap_or("https://github.com/ego-alt/tapes"))
    })
});

async fn get(url: &str, accept: &str) -> anyhow::Result<Vec<u8>> {
    let resp = net::client()
        .get(url)
        .header(reqwest::header::USER_AGENT, UA.as_str())
        .header(reqwest::header::ACCEPT, accept)
        .timeout(Duration::from_secs(15))
        .send()
        .await?
        .error_for_status()?;
    Ok(resp.bytes().await?.to_vec())
}

/// Wait our turn: MusicBrainz lookups at most once a second, across the whole server.
async fn throttle() {
    static LAST: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);
    let mut last = LAST.lock().await;
    if let Some(at) = *last {
        tokio::time::sleep(Duration::from_secs(1).saturating_sub(at.elapsed())).await;
    }
    *last = Some(Instant::now());
}

/// Whether the answer was to come back later.
fn busy(e: &anyhow::Error) -> bool {
    let status = e.downcast_ref::<reqwest::Error>().and_then(reqwest::Error::status);
    status.is_some_and(|s| s.is_server_error() || s == reqwest::StatusCode::TOO_MANY_REQUESTS)
}

/// A MusicBrainz search, asked again a few times while it says it's busy.
async fn search(what: &str, query: &str, limit: &str) -> anyhow::Result<Value> {
    let mut url = reqwest::Url::parse("https://musicbrainz.org/ws/2/")?.join(what)?;
    url.query_pairs_mut().append_pair("query", query).append_pair("fmt", "json").append_pair("limit", limit);
    let mut tries = 1;
    loop {
        throttle().await;
        match get(url.as_str(), "application/json").await {
            Ok(raw) => return Ok(serde_json::from_slice(&raw)?),
            Err(e) if tries == TRIES || !busy(&e) => return Err(e),
            Err(_) => tokio::time::sleep(Duration::from_secs(2 * tries)).await,
        }
        tries += 1;
    }
}

/// A title without its featured artist.
fn unfeatured(title: &str) -> String {
    sub(re!(r"(?i)\s*[\(\[]?\b(?:ft|feat|featuring)\b\.?\s+([^()\[\]]+?)[\)\]]?\s*$"), title, "")
}

fn phrase(s: &str) -> String {
    format!("\"{}\"", s.replace(['"', '\\'], ""))
}

/// Releases by this artist with this title that MusicBrainz is sure of.
async fn releases(artist: &str, album: &str) -> anyhow::Result<Vec<Value>> {
    let data = search("release", &format!("artist:{} AND release:{}", phrase(artist), phrase(album)), "5").await?;
    Ok(data["releases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["score"].as_i64().unwrap_or(0) >= MIN_SCORE)
        .cloned()
        .collect())
}

/// A song's place on an album.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    pub album: String,
    pub track_no: Option<i64>,
    pub disc_no: Option<i64>,
    pub year: Option<i64>,
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn bare(title: &str) -> String {
    full_title(&unfeatured(title))
}

fn credit(v: &Value) -> String {
    let names = v["artist-credit"].as_array().into_iter().flatten().filter_map(|c| c["name"].as_str());
    full_title(&names.collect::<Vec<_>>().join(" "))
}

/// The places in a recording search's answer: the artist's own albums, then EPs, then
/// soundtracks, each earliest first. Compilations, live records, remixes and videos don't count.
fn read_places(found: &Value, artist: &str, title: &str) -> Vec<Place> {
    let (who, song) = (full_title(artist), bare(title));
    let mut places = Vec::new();
    for r in list(&found["recordings"]) {
        let same = bare(r["title"].as_str().unwrap_or("")) == song && credit(r).contains(&who);
        let live = r["disambiguation"].as_str().is_some_and(|d| d.to_lowercase().starts_with("live"));
        if !same || live || r["video"] == true {
            continue;
        }
        for release in list(&r["releases"]) {
            let group = &release["release-group"];
            let rank = match (group["primary-type"].as_str(), list(&group["secondary-types"])) {
                (Some("Album"), []) => 0,
                (Some("EP"), []) => 1,
                (Some("Album" | "EP"), [kind]) if kind == "Soundtrack" => 2,
                _ => continue,
            };
            let theirs = rank == 2 || credit(release) != "variousartists";
            let Some(album) = group["title"].as_str().filter(|_| theirs && release["status"] == "Official") else {
                continue;
            };
            let date = text(release, "date");
            let disc = &release["media"][0];
            let place = Place {
                album: album.replace('’', "'"),
                track_no: disc["track-offset"].as_i64().map(|n| n + 1),
                disc_no: disc["position"].as_i64(),
                year: date.as_deref().and_then(|d| d.get(..4)?.parse().ok()),
            };
            places.push((rank, date.is_none(), date, place));
        }
    }
    places.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
    places.into_iter().map(|p| p.3).collect()
}

/// Every album MusicBrainz has this song on, best first. Err when it couldn't be asked.
pub async fn places(artist: &str, title: &str) -> anyhow::Result<Vec<Place>> {
    let song = unfeatured(title);
    let query = format!(
        "recording:{} AND artist:{} AND status:official AND (primarytype:album OR primarytype:ep)",
        phrase(song.trim()),
        phrase(artist)
    );
    Ok(read_places(&search("recording", &query, "25").await?, artist, title))
}

/// The front cover, as JPEG, of the best release by this artist with this title that has one.
pub async fn fetch_cover(artist: &str, album: &str) -> Option<Vec<u8>> {
    if artist.is_empty() || album.is_empty() {
        return None;
    }
    for release in releases(artist, album).await.ok()? {
        let Some(mbid) = release["id"].as_str() else { continue };
        if let Ok(raw) = get(&format!("https://coverartarchive.org/release/{mbid}/front-500"), "image/*").await
            && !raw.is_empty()
        {
            return images::to_jpeg(&raw);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn recording(title: &str, releases: Value) -> Value {
        json!({"title": title, "artist-credit": [{"name": "Glass Animals"}], "releases": releases})
    }

    fn release(title: &str, kind: &str, secondary: Value, date: &str, offset: i64) -> Value {
        json!({"title": title, "status": "Official", "date": date, "media": [{"position": 1, "track-offset": offset}],
               "release-group": {"title": title.trim_end_matches(" (Tour Edition)"), "primary-type": kind, "secondary-types": secondary}})
    }

    #[test]
    fn the_first_proper_album_comes_first() {
        let mut promo = release("Alternative Energy", "Album", json!([]), "2013", 16);
        promo["artist-credit"] = json!([{"name": "Various Artists"}]);
        let found = json!({"recordings": [
            recording("Pools", json!([
                release("Summer Hits", "Album", json!(["Compilation"]), "2013", 4),
                release("Pools EP", "EP", json!([]), "2014-01-01", 0),
                release("ZABA", "Album", json!([]), "", 2),
                release("ZABA (Tour Edition)", "Album", json!([]), "2014-06-09", 2),
                promo,
            ])),
            recording("Pools (live at SXSW)", json!([release("Sessions", "Album", json!([]), "2012", 0)])),
        ]});
        let places = read_places(&found, "Glass Animals", "Pools (feat. Someone)");
        let albums: Vec<&str> = places.iter().map(|p| p.album.as_str()).collect();
        assert_eq!(albums, ["ZABA", "ZABA", "Pools EP"]);
        assert_eq!(places[0], Place { album: "ZABA".into(), track_no: Some(3), disc_no: Some(1), year: Some(2014) });
        assert!(read_places(&found, "Someone Else", "Pools").is_empty());
    }
}
