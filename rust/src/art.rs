//! Album art and album names from MusicBrainz and the Cover Art Archive (no key). Their
//! etiquette is kept: a descriptive User-Agent and at most one lookup a second. A miss is
//! None, so callers keep what they had.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::{images, net};

const MIN_SCORE: i64 = 85;

static UA: LazyLock<String> = LazyLock::new(|| {
    std::env::var("MUSICBRAINZ_UA")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            let contact = std::env::var("MUSICBRAINZ_CONTACT").ok().filter(|v| !v.is_empty());
            format!(
                "tapes/0.1 ( {} )",
                contact.as_deref().unwrap_or("https://github.com/ego-alt/tapes")
            )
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

/// Releases by this artist with this title that MusicBrainz is sure of.
pub async fn releases(artist: &str, album: &str) -> anyhow::Result<Vec<Value>> {
    let query = format!(
        "artist:\"{}\" AND release:\"{}\"",
        artist.replace('"', ""),
        album.replace('"', "")
    );
    let mut url = reqwest::Url::parse("https://musicbrainz.org/ws/2/release/")?;
    url.query_pairs_mut()
        .append_pair("query", &query)
        .append_pair("fmt", "json")
        .append_pair("limit", "5");
    throttle().await;
    let data: Value = serde_json::from_slice(&get(url.as_str(), "application/json").await?)?;
    Ok(data["releases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["score"].as_i64().unwrap_or(0) >= MIN_SCORE)
        .cloned()
        .collect())
}

fn norm(s: &str) -> String {
    s.to_lowercase()
        .replace('’', "'")
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// Albums asked about, by (artist, album), and MusicBrainz's name for each.
type Confirmed = HashMap<(String, String), Option<String>>;

/// MusicBrainz's name for `album` by `artist` when it has a release by that name: the
/// check on an album read from a playlist title, and its proper spelling. Remembered.
pub async fn confirm_album(artist: &str, album: &str) -> Option<String> {
    static SEEN: LazyLock<Mutex<Confirmed>> = LazyLock::new(Default::default);
    if artist.is_empty() || album.is_empty() {
        return None;
    }
    let key = (artist.to_string(), album.to_string());
    if let Some(known) = SEEN.lock().ok()?.get(&key) {
        return known.clone();
    }
    let found = releases(artist, album).await.ok()?.iter().find_map(|r| {
        let title = r["title"].as_str().unwrap_or("");
        let credit: Vec<&str> = r["artist-credit"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c["name"].as_str())
            .collect();
        (norm(title) == norm(album) && norm(&credit.join(" ")).contains(&norm(artist))).then(|| title.to_string())
    });
    let mut seen = SEEN.lock().ok()?;
    if seen.len() >= 256 {
        seen.clear();
    }
    seen.insert(key, found.clone());
    found
}

/// The front cover, as JPEG, of the best release by this artist with this title that has one.
pub async fn fetch_cover(artist: &str, album: &str) -> Option<Vec<u8>> {
    if artist.is_empty() || album.is_empty() {
        return None;
    }
    for release in releases(artist, album).await.ok()? {
        let Some(mbid) = release["id"].as_str() else { continue };
        if let Ok(raw) = get(
            &format!("https://coverartarchive.org/release/{mbid}/front-500"),
            "image/*",
        )
        .await
            && !raw.is_empty()
        {
            return images::to_jpeg(&raw);
        }
    }
    None
}

/// The year MusicBrainz gives a release by this artist with this title.
pub async fn year(artist: &str, album: &str) -> Option<i64> {
    releases(artist, album).await.ok()?.iter().find_map(|r| {
        let head: String = r["date"].as_str().unwrap_or("").chars().take(4).collect();
        head.chars()
            .all(|c| c.is_ascii_digit())
            .then(|| head.parse().ok())
            .flatten()
    })
}
