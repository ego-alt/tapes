//! Songs and episodes to play, their covers, and the cassette pictures the lock screen shows.

use std::path::{Path, PathBuf};

use axum::body::Bytes;
use axum::extract::{Path as Address, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::files::{FOREVER, guess_type, send_file, under};
use super::library::Args;
use super::{Abort, App, Found, Id, Session, Shared, id, no_content, ok_json, with_header};
use crate::db::{one, tuple};
use crate::library::{LIVE, file};
use crate::{links, mp3};

/// An audio file under the music folder: a redirect to its signed link, which nginx sends
/// straight from disk (links.rs), or 404 when it isn't there.
pub fn audio(app: &App, rel: &str, version: &str) -> Result<Response, Abort> {
    if !app.config.music_dir.join(rel).exists() {
        return Err(Abort::new(StatusCode::NOT_FOUND));
    }
    let resp = (StatusCode::FOUND, [(header::LOCATION, links::music(rel, version))]).into_response();
    Ok(with_header(resp, header::CACHE_CONTROL, "no-cache"))
}

#[derive(serde::Deserialize)]
pub struct Signed {
    v: String,
    s: String,
}

/// A signed link answered here, when Tapes runs without nginx in front: the same file, kept
/// for good, and nothing on a signature that isn't ours.
pub async fn signed_file(
    State(app): State<Shared>,
    Address(rel): Address<String>,
    Query(q): Query<Signed>,
    headers: HeaderMap,
) -> Response {
    let Some(path) = under(&app.config.music_dir, &rel).filter(|_| links::valid(&rel, &q.v, &q.s)) else {
        return Abort::new(StatusCode::FORBIDDEN).into_response();
    };
    send_file(&path, guess_type(&path), Some(FOREVER), &headers)
}

/// A JPEG: kept for good when the link names its version (?v=), else for a week.
pub fn cached_jpeg(path: &Path, versioned: bool, headers: &HeaderMap) -> Result<Response, Abort> {
    if !path.exists() {
        return Err(Abort::new(StatusCode::NOT_FOUND));
    }
    Ok(send_file(path, "image/jpeg", Some(if versioned { FOREVER } else { "public, max-age=604800" }), headers))
}

pub async fn stream(Id(track_id): Id, s: Session) -> Result<Response, Abort> {
    let sql = format!("SELECT t.file_path, t.mtime FROM tracks t WHERE {LIVE} AND t.id = ?1");
    let (rel, mtime): (String, Option<f64>) = one(&s.db, &sql, [track_id], tuple)?.or_404()?;
    audio(&s.app, &rel, &links::version(mtime))
}

/// Where a song's file is read from to play from `t` seconds: `byte`, the frame to start
/// at, and `at`, when that frame starts, for the player to jump without waiting on
/// everything before it.
pub async fn seek(Id(track_id): Id, s: Session, Query(args): Args) -> Result<Response, Abort> {
    let t: f64 = args.get("t").and_then(|t| t.parse().ok()).filter(|t: &f64| t.is_finite()).or_404()?;
    let sql = format!("SELECT t.file_path FROM tracks t WHERE {LIVE} AND t.id = ?1");
    let rel: String = one(&s.db, &sql, [track_id], |r| r.get(0))?.or_404()?;
    let path = s.app.config.music_dir.join(rel);
    let found = tokio::task::spawn_blocking(move || mp3::frame_at(&path, t)).await.ok().flatten();
    let (byte, at) = found.or_404()?;
    Ok(ok_json(&serde_json::json!({"byte": byte, "at": at})))
}

pub async fn cover(Id(track_id): Id, s: Session, headers: HeaderMap) -> Result<Response, Abort> {
    let sql = format!(
        "SELECT t.file_hash FROM tracks t WHERE {LIVE} AND t.id = ?1 AND t.has_cover AND t.file_hash IS NOT NULL"
    );
    let hash: String = one(&s.db, &sql, [track_id], |r| r.get(0))?.or_404()?;
    cached_jpeg(&s.app.config.cover_dir().join(format!("{hash}.jpg")), false, &headers)
}

/// The side, in pixels, of the covers lists show.
const SMALL_COVER: u32 = 160;

/// A cover by its hash, kept for good: at its full size, or small for lists (made from the
/// full one the first time it's asked for).
pub async fn cover_by_hash(
    State(app): State<Shared>,
    Address(parts): Address<String>,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    let (hash, small) = parts.strip_suffix("/small").map_or((parts.as_str(), false), |h| (h, true));
    if hash.is_empty() || !hash.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Abort::new(StatusCode::NOT_FOUND));
    }
    let full = app.config.cover_dir().join(format!("{hash}.jpg"));
    if !small {
        return cached_jpeg(&full, true, &headers);
    }
    let path = app.config.cover_dir().join("small").join(format!("{hash}.jpg"));
    if !path.exists() {
        let (from, to) = (full.clone(), path.clone());
        let made = tokio::task::spawn_blocking(move || {
            let raw = std::fs::read(&from).ok()?;
            let jpeg = crate::images::shrink(&raw, SMALL_COVER)?;
            std::fs::create_dir_all(to.parent()?).ok()?;
            std::fs::write(&to, jpeg).ok()
        });
        made.await.ok().flatten().or_404()?;
    }
    cached_jpeg(&path, true, &headers)
}

/// Where the lock screen's picture of a song's cassette is kept, for this label.
fn cassette_path(app: &App, track_id: i64, key: &str) -> Result<PathBuf, Abort> {
    if key.is_empty() || key.chars().count() > 40 || !key.chars().all(char::is_alphanumeric) {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Bad cassette key."));
    }
    Ok(app.config.cover_dir().join("cassettes").join(format!("{track_id}-{key}.jpg")))
}

pub async fn cassette(
    Address((raw, key)): Address<(String, String)>,
    s: Session,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    cached_jpeg(&cassette_path(&s.app, id(&raw)?, &key)?, false, &headers)
}

const CASSETTE_SIZE: u32 = 512;
const UPLOAD_LIMIT: usize = 4 * 1024 * 1024;

/// Keep the page's drawing of the cassette, re-encoded as a square JPEG (anything that
/// isn't a picture is refused); an old label's picture for this song goes.
pub async fn save_cassette(
    Address((raw, key)): Address<(String, String)>,
    s: Session,
    body: Bytes,
) -> Result<Response, Abort> {
    let track_id = id(&raw)?;
    file(&s.db, track_id)?.or_404()?;
    let path = cassette_path(&s.app, track_id, &key)?;
    let jpeg = crate::images::square(&body[..body.len().min(UPLOAD_LIMIT)], CASSETTE_SIZE)
        .ok_or_else(|| Abort::says(StatusCode::BAD_REQUEST, "That isn't an image."))?;
    let dir = path.parent().expect("the cassettes folder");
    std::fs::create_dir_all(dir)?;
    let mine = format!("{track_id}-");
    for old in std::fs::read_dir(dir)?.flatten() {
        let name = old.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(&mine) && name.ends_with(".jpg") {
            let _ = std::fs::remove_file(old.path());
        }
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, jpeg)?;
    std::fs::rename(&tmp, &path)?;
    Ok(no_content())
}
