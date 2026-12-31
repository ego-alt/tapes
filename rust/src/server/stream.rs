//! Songs to play, their covers, and the cassette pictures the lock screen shows.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::OptionalExtension;

use super::files::send_file;
use super::library::id;
use super::{Abort, App, Shared, conn, signed_in, with_header};
use crate::library::LIVE;

/// The characters Python's `urllib.parse.quote` leaves as they are (with "/").
fn quote(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// An audio file under the music folder: nginx sends it when it can (X-Accel), so seeking
/// never goes through here; otherwise sent here, with ranges.
pub fn audio(app: &App, rel: &str, mimetype: &str, headers: &HeaderMap) -> Response {
    if app.config.use_x_accel {
        let resp = ([(header::CONTENT_TYPE, mimetype), (header::ACCEPT_RANGES, "bytes")], "").into_response();
        return with_header(
            resp,
            header::HeaderName::from_static("x-accel-redirect"),
            &format!("/_audio/{}", quote(rel)),
        );
    }
    send_file(&app.config.music_dir.join(rel), mimetype, Some("no-cache"), headers)
}

/// A JPEG kept for a week (covers don't change for a file).
pub fn cached_jpeg(path: &std::path::Path, headers: &HeaderMap) -> Response {
    send_file(path, "image/jpeg", Some("public, max-age=604800"), headers)
}

pub async fn stream(State(app): State<Shared>, Path(raw): Path<String>, headers: HeaderMap) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    signed_in(&app, &headers, &conn)?;
    let rel: Option<String> = conn
        .query_row(
            &format!("SELECT t.file_path FROM tracks t WHERE {LIVE} AND t.id = ?1"),
            [id(&raw)?],
            |r| r.get(0),
        )
        .optional()?;
    let rel = rel.ok_or(Abort::new(StatusCode::NOT_FOUND))?;
    if !app.config.music_dir.join(&rel).exists() {
        return Err(Abort::new(StatusCode::NOT_FOUND));
    }
    Ok(audio(&app, &rel, "audio/mpeg", &headers))
}

pub async fn cover(State(app): State<Shared>, Path(raw): Path<String>, headers: HeaderMap) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    signed_in(&app, &headers, &conn)?;
    let row: Option<(Option<bool>, Option<String>)> = conn
        .query_row(
            &format!("SELECT t.has_cover, t.file_hash FROM tracks t WHERE {LIVE} AND t.id = ?1"),
            [id(&raw)?],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (has, hash) = row.ok_or(Abort::new(StatusCode::NOT_FOUND))?;
    if let (Some(true), Some(hash)) = (has, hash) {
        let path = app.config.cover_dir().join(format!("{hash}.jpg"));
        if path.exists() {
            return Ok(cached_jpeg(&path, &headers));
        }
    }
    Err(Abort::new(StatusCode::NOT_FOUND))
}

/// Where the lock screen's picture of a song's cassette is kept, for this label.
pub fn cassette_path(app: &App, track_id: i64, key: &str) -> Result<std::path::PathBuf, Abort> {
    if key.is_empty() || key.chars().count() > 40 || !key.chars().all(char::is_alphanumeric) {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Bad cassette key."));
    }
    Ok(app
        .config
        .cover_dir()
        .join("cassettes")
        .join(format!("{track_id}-{key}.jpg")))
}

pub async fn cassette(
    State(app): State<Shared>,
    Path((raw, key)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    signed_in(&app, &headers, &conn(&app)?)?;
    let path = cassette_path(&app, id(&raw)?, &key)?;
    if !path.exists() {
        return Err(Abort::new(StatusCode::NOT_FOUND));
    }
    Ok(cached_jpeg(&path, &headers))
}
