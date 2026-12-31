//! The model's correction of a rip's tags, layered on the deterministic rules (cleaning.rs),
//! never replacing them: the rules run first and stand whenever the model isn't set up,
//! doesn't answer, refuses or isn't confident. It corrects title and artist, and decides
//! the album (and track number, year, genre and disc) from the playlist the song came from,
//! counting each only when it says it's certain. The tools and prompts are in prompts.json.

use std::sync::LazyLock;
use std::time::Duration;

use serde_json::Value;

use crate::albums::Playlist;
use crate::llm::{self, LlmError};

const TIMEOUT: Duration = Duration::from_secs(30);

static PROMPTS: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("prompts.json")).expect("prompts.json"));

/// What yt-dlp's .info.json says of the video, and the playlist it came from.
#[derive(Default)]
pub struct Source {
    pub url: String,
    pub channel: Option<String>,
    pub yt_track: Option<String>,
    pub yt_artist: Option<String>,
    pub yt_album: Option<String>,
    pub year: Option<i64>,
    pub playlist: Option<String>,
    pub ctx: Option<Playlist>,
    pub playlist_index: Option<i64>,
}

/// What's known of a song when the model is asked about it; empty fields aren't sent.
pub struct Meta<'a> {
    pub filename: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub playlist_album: Option<String>,
    pub source: &'a Source,
}

impl Meta<'_> {
    fn text(&self) -> String {
        let s = |v: &Option<String>| v.clone().filter(|v| !v.is_empty());
        let n = |v: &Option<i64>| v.filter(|v| *v != 0).map(|v| v.to_string());
        let (src, ctx) = (self.source, self.source.ctx.as_ref());
        [
            ("Filename", s(&self.filename)),
            ("Source URL", s(&Some(src.url.clone()))),
            ("Source channel/uploader", s(&src.channel)),
            ("Source playlist", s(&src.playlist)),
            ("Playlist id", s(&ctx.map(|c| c.id.clone()))),
            ("Playlist owner", s(&ctx.map(|c| c.owner.clone()))),
            ("Position in playlist", n(&src.playlist_index)),
            ("Album parsed from the playlist", s(&self.playlist_album)),
            ("Current title", s(&self.title)),
            ("Current artist", s(&self.artist)),
            ("Current album", s(&self.album)),
            ("yt-dlp track", s(&src.yt_track)),
            ("yt-dlp artist", s(&src.yt_artist)),
            ("yt-dlp album", s(&src.yt_album)),
            ("yt-dlp release year", n(&src.year)),
        ]
        .into_iter()
        .filter_map(|(label, v)| Some(format!("{label}: {}", v?)))
        .collect::<Vec<_>>()
        .join("\n")
    }
}

/// The model's answer, with album, year, genre and disc only where it was certain.
#[derive(Clone, Debug, Default)]
pub struct Correction {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub confidence: String,
    pub album: Option<String>,
    pub track_no: Option<i64>,
    pub year: Option<i64>,
    pub genre: Option<String>,
    pub disc_no: Option<i64>,
}

impl Correction {
    /// Confident enough in its title and artist to use them.
    pub fn confident(&self) -> bool {
        self.confidence == "high" || self.confidence == "medium"
    }
}

fn text(raw: &Value, key: &str) -> Option<String> {
    raw[key].as_str().map(str::trim).filter(|v| !v.is_empty()).map(String::from)
}

fn int_in(raw: &Value, key: &str, low: i64, high: i64) -> Option<i64> {
    raw[key].as_i64().filter(|v| low < *v && *v < high)
}

fn year(raw: &Value) -> Option<i64> {
    int_in(raw, "year", 1900, 2100)
}

fn normalize(raw: &Value) -> Correction {
    let enriched: Vec<&str> = raw["enriched"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let flagged = |name: &str| enriched.contains(&name);
    let album = text(raw, "album").filter(|_| flagged("album"));
    Correction {
        title: text(raw, "title"),
        artist: text(raw, "artist"),
        confidence: raw["confidence"].as_str().filter(|c| !c.is_empty()).unwrap_or("low").to_string(),
        track_no: int_in(raw, "track_no", 0, 1000).filter(|_| album.is_some()),
        album,
        year: year(raw).filter(|_| flagged("year")),
        genre: text(raw, "genre").filter(|_| flagged("genre")),
        disc_no: int_in(raw, "disc_no", 0, 100).filter(|_| flagged("disc")),
    }
}

/// Ask about `meta` with the named tool; Err only when the model gave no answer (worth
/// asking again later). A refusal is logged and answers None.
async fn ask(tool: &str, system: &str, text: &str, max_tokens: u32) -> Result<Option<Value>, LlmError> {
    match llm::ask(PROMPTS[system].as_str().unwrap_or_default(), &PROMPTS[tool], text, max_tokens, TIMEOUT).await {
        Err(LlmError::Refused(why)) => {
            eprintln!("the model refused a {tool} question ({why})");
            Ok(None)
        }
        other => other,
    }
}

/// The model's correction of one song, or None when it answered with nothing usable.
pub async fn correct_track(meta: &Meta<'_>) -> Result<Option<Correction>, LlmError> {
    Ok(ask("track_tool", "track_system", &meta.text(), 512).await?.map(|raw| normalize(&raw)))
}

/// An album's (year, genre), each None unless the model is certain.
pub async fn album_facts(artist: &str, album: &str) -> Result<(Option<i64>, Option<String>), LlmError> {
    let raw =
        ask("album_tool", "album_system", &format!("Album: {album}\nArtist: {artist}"), 128).await?.unwrap_or_default();
    let genre = raw["genre"].as_str().map(|g| g.trim().chars().take(40).collect::<String>()).filter(|g| !g.is_empty());
    Ok((year(&raw), genre))
}
