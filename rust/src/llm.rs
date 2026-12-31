//! The home stack's language model, over the Messages API: LLM_BASE_URL, LLM_API_KEY and
//! LLM_MODEL, read on every call. A model that's off or swamped mustn't hold anyone up:
//! each call waits at most its timeout and isn't retried, and after FAILURES calls in a row
//! that don't reach it, calls fail at once for COOL_OFF before it's tried again.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const FAILURES: u32 = 3;
const COOL_OFF: Duration = Duration::from_secs(300);

#[derive(Debug)]
pub enum LlmError {
    /// No answer: off, unreachable, too slow, failing (5xx) or being left alone. Worth asking again later.
    Unreachable(String),
    /// Not set up, or the request was refused.
    Refused(String),
}

impl std::fmt::Display for LlmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LlmError::Unreachable(why) | LlmError::Refused(why) => f.write_str(why),
        }
    }
}

struct Settings {
    url: String,
    key: String,
    model: String,
}

fn settings() -> Option<Settings> {
    let set = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    Some(Settings {
        url: set("LLM_BASE_URL")?,
        key: set("LLM_API_KEY")?,
        model: set("LLM_MODEL")?,
    })
}

/// (calls in a row that missed, left alone until)
static MISSES: Mutex<(u32, Option<Instant>)> = Mutex::new((0, None));

fn record(reached: bool) {
    if let Ok(mut m) = MISSES.lock() {
        m.0 = if reached { 0 } else { m.0 + 1 };
        if m.0 >= FAILURES {
            *m = (0, Some(Instant::now() + COOL_OFF));
        }
    }
}

fn resting() -> bool {
    MISSES
        .lock()
        .ok()
        .and_then(|m| m.1)
        .is_some_and(|until| Instant::now() < until)
}

/// Calls are set up.
pub fn enabled() -> bool {
    settings().is_some()
}

/// Calls are set up and the model isn't being left alone.
pub fn available() -> bool {
    enabled() && !resting()
}

fn client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .expect("the model client")
    })
}

/// What the model calls `tool` with, made to call it: its input, or None if it didn't.
pub async fn ask(
    system: &str,
    tool: &Value,
    text: &str,
    max_tokens: u32,
    timeout: Duration,
) -> Result<Option<Value>, LlmError> {
    let s = settings().ok_or_else(|| LlmError::Refused("LLM_BASE_URL, LLM_API_KEY or LLM_MODEL is not set".into()))?;
    if resting() {
        return Err(LlmError::Unreachable(format!(
            "{} isn't answering; trying it again later",
            s.url
        )));
    }
    let body = json!({
        "model": s.model, "max_tokens": max_tokens, "temperature": 0, "system": system,
        "tools": [tool], "tool_choice": {"type": "tool", "name": tool["name"]},
        "messages": [{"role": "user", "content": text}],
    });
    let app = std::env::var("APPLICATION_ROOT").unwrap_or_default();
    let mut request = client()
        .post(format!("{}/v1/messages", s.url.trim_end_matches('/')))
        .header("x-api-key", &s.key)
        .header("anthropic-version", "2023-06-01")
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .timeout(timeout)
        .body(body.to_string());
    if !app.trim_matches('/').is_empty() {
        request = request.header("x-home-app", app.trim_matches('/'));
    }
    let answer = match request.send().await {
        Err(e) => Err(LlmError::Unreachable(e.to_string())),
        Ok(r) if r.status().is_server_error() => Err(LlmError::Unreachable(format!("{}", r.status()))),
        Ok(r) if !r.status().is_success() => Err(LlmError::Refused(format!("{}", r.status()))),
        Ok(r) => match r.bytes().await {
            Ok(raw) => serde_json::from_slice::<Value>(&raw).map_err(|e| LlmError::Refused(e.to_string())),
            Err(e) => Err(LlmError::Unreachable(e.to_string())),
        },
    };
    record(!matches!(answer, Err(LlmError::Unreachable(_))));
    let answer = answer?;
    let blocks = answer["content"].as_array().cloned().unwrap_or_default();
    Ok(blocks
        .into_iter()
        .find(|b| b["type"] == "tool_use" && b["name"] == tool["name"])
        .map(|mut b| b["input"].take()))
}
