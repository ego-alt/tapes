//! Small YouTube helpers: telling its links apart, and yt-dlp's flat-playlist metadata,
//! which downloads nothing.

use std::time::Duration;

use serde_json::{Value, json};

const HOSTS: [&str; 3] = ["youtube.com", "youtu.be", "music.youtube.com"];

pub fn is_youtube(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    let host = u.host_str().unwrap_or("").to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    HOSTS.iter().any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

/// The video id of a watch or youtu.be link.
pub fn video_id(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url).ok()?;
    if u.host_str().unwrap_or("").contains("youtu.be") {
        return Some(u.path().trim_start_matches('/').to_string()).filter(|s| !s.is_empty());
    }
    u.query_pairs()
        .find(|(k, v)| k == "v" && !v.is_empty())
        .map(|(_, v)| v.into_owned())
}

/// A single video's link reduced to its canonical watch link (list= and the rest dropped).
pub fn canonical_watch_url(url: &str) -> String {
    video_id(url).map_or_else(|| url.to_string(), |v| format!("https://www.youtube.com/watch?v={v}"))
}

/// The yt-dlp to run: YTDLP, else the one on PATH.
pub fn ytdlp() -> String {
    std::env::var("YTDLP").unwrap_or_else(|_| "yt-dlp".into())
}

/// yt-dlp's flat-playlist single-JSON dump, or None when it couldn't read the link.
pub async fn flat_playlist_json(url: &str, end: usize, timeout: Duration) -> Option<Value> {
    let proxy = crate::net::proxy_url().await.ok()?;
    let run = tokio::process::Command::new(ytdlp())
        .args([
            "--flat-playlist",
            "--dump-single-json",
            "--no-warnings",
            "--playlist-end",
            &end.to_string(),
        ])
        .args(["--proxy", &proxy, url])
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(timeout, run).await.ok()?.ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

/// Videos matching `query` (nothing downloaded), or None when YouTube couldn't be asked.
pub async fn search(query: &str, limit: usize) -> Option<Vec<Value>> {
    let data = flat_playlist_json(&format!("ytsearch{limit}:{query}"), limit, Duration::from_secs(60)).await?;
    let text = |e: &Value, a: &str, b: &str| {
        e[a].as_str()
            .filter(|s| !s.is_empty())
            .or(e[b].as_str())
            .unwrap_or("")
            .to_string()
    };
    Some(
        data["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let id = e["id"].as_str().filter(|s| !s.is_empty())?;
                Some(json!({
                    "title": e["title"].as_str().filter(|s| !s.is_empty()).unwrap_or("(untitled)"),
                    "url": format!("https://www.youtube.com/watch?v={id}"),
                    "channel": text(e, "channel", "uploader"),
                    "channel_url": text(e, "channel_url", "uploader_url"),
                    "duration": e["duration"],
                }))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        assert!(is_youtube("https://www.youtube.com/watch?v=abc"));
        assert!(is_youtube("https://music.youtube.com/playlist?list=x"));
        assert!(!is_youtube("https://notyoutube.com/x"));
        assert_eq!(
            canonical_watch_url("https://youtu.be/abc?t=3"),
            "https://www.youtube.com/watch?v=abc"
        );
        assert_eq!(
            canonical_watch_url("https://www.youtube.com/watch?v=abc&list=PL1"),
            "https://www.youtube.com/watch?v=abc"
        );
    }
}
