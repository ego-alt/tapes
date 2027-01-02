//! The model's correction of a rip's title and artist, layered on the deterministic rules
//! (cleaning.rs), never replacing them: the rules run first and stand whenever the model
//! isn't set up, doesn't answer, refuses or isn't confident. Its tool and prompt are in
//! prompts.json.

use std::sync::LazyLock;
use std::time::Duration;

use serde_json::Value;

use crate::json::text;
use crate::llm::{self, LlmError};

const TIMEOUT: Duration = Duration::from_secs(30);

static PROMPTS: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("prompts.json")).expect("prompts.json"));

/// What's known of a song when the model is asked about it; empty fields aren't sent.
#[derive(Default)]
pub struct Clues<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub video: &'a str,
    pub channel: &'a str,
    pub yt_track: &'a str,
    pub yt_artist: &'a str,
}

impl Clues<'_> {
    fn text(&self) -> String {
        [
            ("Current title", self.title),
            ("Current artist", self.artist),
            ("Video title", self.video),
            ("Channel", self.channel),
            ("YouTube's track", self.yt_track),
            ("YouTube's artist", self.yt_artist),
        ]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(label, v)| format!("{label}: {v}"))
        .collect::<Vec<_>>()
        .join("\n")
    }
}

/// The song's (title, artist) as the model corrects them, each None unless it's confident.
/// Err only when it gave no answer (worth asking again later).
pub async fn names(clues: &Clues<'_>) -> Result<(Option<String>, Option<String>), LlmError> {
    let system = PROMPTS["track_system"].as_str().unwrap_or_default();
    let raw = match llm::ask(system, &PROMPTS["track_tool"], &clues.text(), 512, TIMEOUT).await {
        Err(LlmError::Refused(why)) => {
            eprintln!("the model refused a title question ({why})");
            return Ok((None, None));
        }
        other => other?.unwrap_or_default(),
    };
    if !matches!(raw["confidence"].as_str(), Some("high" | "medium")) {
        return Ok((None, None));
    }
    Ok((text(&raw, "title"), text(&raw, "artist")))
}
