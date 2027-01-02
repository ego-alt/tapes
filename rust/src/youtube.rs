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

/// The video id of a watch, Shorts or youtu.be link.
pub fn video_id(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url).ok()?;
    if u.host_str().unwrap_or("").contains("youtu.be") {
        return Some(u.path().trim_start_matches('/').to_string()).filter(|s| !s.is_empty());
    }
    if let Some(id) = u.path().strip_prefix("/shorts/") {
        return Some(id.trim_end_matches('/').to_string()).filter(|s| !s.is_empty());
    }
    u.query_pairs().find(|(k, v)| k == "v" && !v.is_empty()).map(|(_, v)| v.into_owned())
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
    let mut cmd = tokio::process::Command::new(ytdlp());
    cmd.args(["--flat-playlist", "--dump-single-json", "--no-warnings", "--playlist-end", &end.to_string()])
        .args(["--proxy", &proxy, url]);
    let out = crate::run::output(&mut cmd, timeout).await?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

/// One yt-dlp search entry as this app reads it: the id and thumbnail the rip
/// offers build on, and the channel for the follow-as-a-show link.
fn entry_json(e: &Value) -> Option<Value> {
    let id = e["id"].as_str().filter(|s| !s.is_empty())?;
    let text = |a: &str, b: &str| e[a].as_str().filter(|s| !s.is_empty()).or(e[b].as_str()).unwrap_or("").to_string();
    Some(json!({
        "id": id,
        "title": e["title"].as_str().filter(|s| !s.is_empty()).unwrap_or("(untitled)"),
        "url": format!("https://www.youtube.com/watch?v={id}"),
        "thumb": format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"),
        "channel": text("channel", "uploader"),
        "channel_url": text("channel_url", "uploader_url"),
        "duration": e["duration"],
    }))
}

/// Videos matching `query` (nothing downloaded), or None when YouTube couldn't be asked.
pub async fn search(query: &str, limit: usize) -> Option<Vec<Value>> {
    let data = flat_playlist_json(&format!("ytsearch{limit}:{query}"), limit, Duration::from_secs(60)).await?;
    Some(data["entries"].as_array().into_iter().flatten().filter_map(entry_json).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_carry_their_id_and_thumbnail() {
        let e = json!({"id": "abc123", "title": "Song", "uploader": "Chan", "duration": 214});
        let v = entry_json(&e).unwrap();
        assert_eq!(v["id"], "abc123");
        assert_eq!(v["url"], "https://www.youtube.com/watch?v=abc123");
        assert_eq!(v["thumb"], "https://i.ytimg.com/vi/abc123/mqdefault.jpg");
        assert_eq!(v["channel"], "Chan");
        assert_eq!(v["duration"], 214);
        assert!(entry_json(&json!({"title": "no id here"})).is_none());
    }

    #[test]
    fn links() {
        assert!(is_youtube("https://www.youtube.com/watch?v=abc"));
        assert!(is_youtube("https://music.youtube.com/playlist?list=x"));
        assert!(!is_youtube("https://notyoutube.com/x"));
        assert_eq!(canonical_watch_url("https://youtu.be/abc?t=3"), "https://www.youtube.com/watch?v=abc");
        assert_eq!(canonical_watch_url("https://youtube.com/shorts/abc?si=x"), "https://www.youtube.com/watch?v=abc");
        assert_eq!(
            canonical_watch_url("https://www.youtube.com/watch?v=abc&list=PL1"),
            "https://www.youtube.com/watch?v=abc"
        );
    }
}
