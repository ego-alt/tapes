//! Podcast feeds: RSS (and Atom) read the way feedparser reads them, and YouTube channels,
//! playlists and videos through yt-dlp. Only metadata: the audio is fetched when played.

use std::time::Duration;

use chrono::{DateTime, NaiveDate, Utc};
use quick_xml::Reader;
use quick_xml::events::Event;
use serde_json::Value;

use crate::{net, youtube};

const FEED_LIMIT: usize = 20 * 1024 * 1024;

pub struct ShowMeta {
    pub title: String,
    pub description: String,
    pub image_url: String,
}

pub struct EpisodeMeta {
    pub guid: String,
    pub title: String,
    pub source_url: String,
    pub source_type: &'static str,
    pub duration_s: Option<f64>,
    pub description: String,
    pub published_at: Option<DateTime<Utc>>,
    pub channel_id: Option<String>,
}

/// Why a feed couldn't be read: a link Tapes won't fetch (said as it is), or anything else.
pub enum FeedError {
    Refused(String),
    Unreadable(String),
}

impl<E: std::fmt::Display> From<E> for FeedError {
    fn from(e: E) -> FeedError {
        FeedError::Unreadable(e.to_string())
    }
}

pub fn detect_source(url: &str) -> &'static str {
    if youtube::is_youtube(url) { "youtube" } else { "rss" }
}

pub async fn parse_feed(url: &str, source_type: &str) -> Result<(Option<ShowMeta>, Vec<EpisodeMeta>), FeedError> {
    if source_type == "youtube" {
        parse_youtube(url).await
    } else {
        parse_rss(url).await.map(|(s, e)| (Some(s), e))
    }
}

#[derive(Default)]
struct Node {
    name: String,
    attrs: Vec<(String, String)>,
    text: String,
    kids: Vec<Node>,
}

impl Node {
    fn kid(&self, name: &str) -> Option<&Node> {
        self.kids.iter().find(|k| k.name == name)
    }
    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.kids.iter().filter(move |k| k.name == name)
    }
    fn text_of(&self, name: &str) -> Option<String> {
        self.kid(name)
            .map(|k| k.text.trim().to_string())
            .filter(|s| !s.is_empty())
    }
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

/// The document as a tree, or as much of it as read before it stopped making sense.
fn tree(raw: &[u8]) -> Node {
    let mut reader = Reader::from_reader(raw);
    reader.config_mut().check_end_names = false;
    let mut stack = vec![Node::default()];
    let mut buf = Vec::new();
    loop {
        let event = match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) | Err(_) => break,
            Ok(e) => e,
        };
        let open = |e: &quick_xml::events::BytesStart| Node {
            name: e.name().as_ref().to_lowercase(),
            attrs: e
                .attributes()
                .flatten()
                .map(|a| {
                    let key = a.key.as_ref().to_lowercase();
                    let value = a
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                    (key, value)
                })
                .collect(),
            ..Node::default()
        };
        match event {
            Event::Start(e) => stack.push(open(&e)),
            Event::Empty(e) => {
                let node = open(&e);
                stack.last_mut().expect("the root").kids.push(node);
            }
            Event::End(_) if stack.len() > 1 => {
                let node = stack.pop().expect("an open element");
                stack.last_mut().expect("the root").kids.push(node);
            }
            Event::Text(t) => stack.last_mut().expect("the root").text.push_str(&t.xml10_content()),
            Event::CData(t) => stack.last_mut().expect("the root").text.push_str(&t.xml10_content()),
            Event::GeneralRef(r) => {
                let name = r.xml10_content().into_owned();
                let ch = match r.resolve_char_ref() {
                    Ok(Some(c)) => c.to_string(),
                    _ => match name.as_str() {
                        "amp" => "&".into(),
                        "lt" => "<".into(),
                        "gt" => ">".into(),
                        "quot" => "\"".into(),
                        "apos" => "'".into(),
                        "nbsp" => "\u{a0}".into(),
                        other => format!("&{other};"),
                    },
                };
                stack.last_mut().expect("the root").text.push_str(&ch);
            }
            _ => {}
        }
        buf.clear();
    }
    while stack.len() > 1 {
        let node = stack.pop().expect("an open element");
        stack.last_mut().expect("the root").kids.push(node);
    }
    stack.pop().expect("the root")
}

fn find<'a>(node: &'a Node, names: &[&str]) -> Option<&'a Node> {
    if names.contains(&node.name.as_str()) {
        return Some(node);
    }
    node.kids.iter().find_map(|k| find(k, names))
}

/// itunes:duration: seconds ("3600"), or "HH:MM:SS" / "MM:SS".
pub fn parse_duration(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if s.contains(':') {
        return s
            .split(':')
            .try_fold(0.0, |acc, p| p.trim().parse::<f64>().ok().map(|n| acc * 60.0 + n));
    }
    s.parse().ok()
}

/// A feed's date: RFC 822 (RSS) or ISO 8601 (Atom), as UTC.
pub fn parse_date(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    DateTime::parse_from_rfc2822(s)
        .or_else(|_| DateTime::parse_from_rfc3339(s))
        .map(|t| t.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            Some(
                NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d")
                    .ok()?
                    .and_hms_opt(0, 0, 0)?
                    .and_utc(),
            )
        })
}

/// The show and its episodes from an RSS or Atom document.
pub fn read_rss(raw: &[u8], url: &str) -> Option<(ShowMeta, Vec<EpisodeMeta>)> {
    let root = tree(raw);
    let chan = find(&root, &["channel", "feed"])?;
    let mut entries: Vec<&Node> = chan.all("item").chain(chan.all("entry")).collect();
    if let Some(rdf) = find(&root, &["rdf:rdf"]) {
        entries.extend(rdf.all("item"));
    }
    let title = chan.text_of("title");
    if title.is_none() && entries.is_empty() {
        return None;
    }
    let image = chan
        .kids
        .iter()
        .find_map(|k| match k.name.as_str() {
            "image" => k.text_of("url"),
            "itunes:image" => k.attr("href").map(str::to_string),
            "logo" => Some(k.text.trim().to_string()),
            _ => None,
        })
        .unwrap_or_default();
    let show = ShowMeta {
        title: title.unwrap_or_else(|| url.to_string()),
        description: ["description", "itunes:subtitle", "subtitle", "itunes:summary"]
            .iter()
            .find_map(|n| chan.text_of(n))
            .unwrap_or_default(),
        image_url: image,
    };
    let episodes = entries
        .into_iter()
        .filter_map(|e| {
            let enclosures: Vec<(&str, &str)> = e
                .kids
                .iter()
                .filter_map(|k| match k.name.as_str() {
                    "enclosure" => Some((k.attr("url")?, k.attr("type").unwrap_or(""))),
                    "link" if k.attr("rel") == Some("enclosure") => {
                        Some((k.attr("href")?, k.attr("type").unwrap_or("")))
                    }
                    _ => None,
                })
                .collect();
            let enclosure = enclosures
                .iter()
                .find(|(_, kind)| kind.starts_with("audio"))
                .or(enclosures.first())
                .map(|(href, _)| href.to_string())
                .filter(|h| !h.is_empty())?;
            Some(EpisodeMeta {
                guid: e
                    .text_of("guid")
                    .or_else(|| e.text_of("id"))
                    .unwrap_or_else(|| enclosure.clone()),
                title: e.text_of("title").unwrap_or_else(|| "(untitled)".into()),
                duration_s: e.text_of("itunes:duration").and_then(|d| parse_duration(&d)),
                description: ["description", "itunes:summary", "summary", "content"]
                    .iter()
                    .find_map(|n| e.text_of(n))
                    .unwrap_or_default(),
                published_at: ["pubdate", "published", "issued"]
                    .iter()
                    .find_map(|n| e.text_of(n))
                    .and_then(|d| parse_date(&d)),
                source_url: enclosure,
                source_type: "rss",
                channel_id: None,
            })
        })
        .collect();
    Some((show, episodes))
}

async fn parse_rss(url: &str) -> Result<(ShowMeta, Vec<EpisodeMeta>), FeedError> {
    if let Err(e) = net::check(url).await {
        return Err(FeedError::Refused(e.0));
    }
    let (raw, _) = net::fetch(url, Duration::from_secs(30), FEED_LIMIT).await?;
    read_rss(&raw, url).ok_or_else(|| FeedError::Unreadable("not a readable RSS feed".into()))
}

fn youtube_episode(entry: &Value) -> Option<EpisodeMeta> {
    let id = entry["id"].as_str().filter(|s| !s.is_empty())?;
    Some(EpisodeMeta {
        guid: id.to_string(),
        title: entry["title"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("(untitled)")
            .to_string(),
        source_url: format!("https://www.youtube.com/watch?v={id}"),
        source_type: "youtube",
        duration_s: entry["duration"].as_f64(),
        description: entry["description"].as_str().unwrap_or("").to_string(),
        published_at: None,
        channel_id: entry["channel_id"].as_str().map(str::to_string),
    })
}

/// A channel or playlist is a show and its videos; a single video is a loose episode.
async fn parse_youtube(url: &str) -> Result<(Option<ShowMeta>, Vec<EpisodeMeta>), FeedError> {
    let data = youtube::flat_playlist_json(url, 300, Duration::from_secs(90))
        .await
        .ok_or_else(|| FeedError::Unreadable("yt-dlp could not read that URL".into()))?;
    if data["_type"] != "playlist" {
        return Ok((None, youtube_episode(&data).into_iter().collect()));
    }
    let mut eps = Vec::new();
    for entry in data["entries"].as_array().into_iter().flatten() {
        if entry["_type"] == "playlist" {
            eps.extend(
                entry["entries"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(youtube_episode),
            );
        } else {
            eps.extend(youtube_episode(entry));
        }
    }
    let text = |k: &str, or: &str| data[k].as_str().filter(|s| !s.is_empty()).unwrap_or(or).to_string();
    let show = ShowMeta {
        title: text("title", "YouTube"),
        description: text("description", ""),
        image_url: data["thumbnails"]
            .as_array()
            .and_then(|t| t.last())
            .and_then(|t| t["url"].as_str())
            .unwrap_or("")
            .to_string(),
    };
    Ok((Some(show), eps))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_podcast_feed() {
        let raw = br#"<?xml version="1.0"?><rss xmlns:itunes="x"><channel><title>The Daily &amp; Tape</title>
            <description><![CDATA[About <b>it</b>]]></description><itunes:image href="https://a/i.jpg"/>
            <item><title>One</title><guid>g1</guid><enclosure url="https://a/1.mp3" type="audio/mpeg"/>
            <itunes:duration>1:02:03</itunes:duration><pubDate>Tue, 01 Dec 2026 12:00:00 GMT</pubDate></item>
            <item><title>No guid</title><enclosure url="https://a/2.mp3"/></item>
            <item><title>No audio</title></item></channel></rss>"#;
        let (show, eps) = read_rss(raw, "https://a/feed").unwrap();
        assert_eq!(show.title, "The Daily & Tape");
        assert_eq!(show.description, "About <b>it</b>");
        assert_eq!(show.image_url, "https://a/i.jpg");
        assert_eq!(eps.len(), 2);
        assert_eq!(eps[0].guid, "g1");
        assert_eq!(eps[0].duration_s, Some(3723.0));
        assert_eq!(eps[0].published_at.unwrap().to_rfc3339(), "2026-12-01T12:00:00+00:00");
        assert_eq!(eps[1].guid, "https://a/2.mp3");
        assert!(read_rss(b"<html><body>hi</body></html>", "u").is_none());
    }
}
