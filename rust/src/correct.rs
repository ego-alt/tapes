//! The model's reading of a rip's title and artist, from what its site says. Its tool and
//! prompt are in prompts.json.

use std::sync::LazyLock;
use std::time::Duration;

use serde_json::Value;

use crate::json::text;
use crate::llm::{self, LlmError};

const TIMEOUT: Duration = Duration::from_secs(30);

static PROMPTS: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("prompts.json")).expect("prompts.json"));

/// What the site says of a song; empty fields aren't sent.
pub struct Clues<'a> {
    pub video: &'a str,
    pub channel: &'a str,
    pub track: &'a str,
    pub artist: &'a str,
}

impl Clues<'_> {
    fn text(&self) -> String {
        [
            ("Video title", self.video),
            ("Channel", self.channel),
            ("YouTube's track", self.track),
            ("YouTube's artist", self.artist),
        ]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(label, v)| format!("{label}: {v}"))
        .collect::<Vec<_>>()
        .join("\n")
    }
}

/// The song's (title, artist), each None when the model doesn't say. Err when it didn't
/// answer and is worth asking again.
pub async fn names(clues: &Clues<'_>) -> Result<(Option<String>, Option<String>), LlmError> {
    let system = PROMPTS["track_system"].as_str().unwrap_or_default();
    match llm::ask(system, &PROMPTS["track_tool"], &clues.text(), 512, TIMEOUT).await {
        Ok(said) => Ok(said.map_or((None, None), |said| (text(&said, "title"), text(&said, "artist")))),
        Err(LlmError::Refused(why)) => {
            eprintln!("the model refused a title question ({why})");
            Ok((None, None))
        }
        Err(e) => Err(e),
    }
}
