//! Songs and episodes to play, their covers, and the cassette pictures the lock screen shows.

use std::path::{Path, PathBuf};

use axum::body::Bytes;
use axum::extract::Path as Address;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::files::send_file;
use super::{Abort, App, Found, Id, Session, id, no_content, with_header};
use crate::db::one;
use crate::library::{LIVE, file};

/// Python's `urllib.parse.quote` (with "/" kept).
fn quote(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// An audio file under the music folder, or 404 when it isn't there. nginx sends it when it
/// can (X-Accel), so seeking never goes through here; otherwise sent here, with ranges.
pub fn audio(app: &App, rel: &str, mimetype: &str, headers: &HeaderMap) -> Result<Response, Abort> {
    let path = app.config.music_dir.join(rel);
    if !path.exists() {
        return Err(Abort::new(StatusCode::NOT_FOUND));
    }
    if app.config.use_x_accel {
        let resp = ([(header::CONTENT_TYPE, mimetype), (header::ACCEPT_RANGES, "bytes")], "").into_response();
        return Ok(with_header(
            resp,
            header::HeaderName::from_static("x-accel-redirect"),
            &format!("/_audio/{}", quote(rel)),
        ));
    }
    Ok(send_file(&path, mimetype, Some("no-cache"), headers))
}

/// A JPEG kept a week (covers don't change for a file), or 404 when it isn't there.
pub fn cached_jpeg(path: &Path, headers: &HeaderMap) -> Result<Response, Abort> {
    if !path.exists() {
        return Err(Abort::new(StatusCode::NOT_FOUND));
    }
    Ok(send_file(path, "image/jpeg", Some("public, max-age=604800"), headers))
}

pub async fn stream(Id(track_id): Id, s: Session, headers: HeaderMap) -> Result<Response, Abort> {
    audio(&s.app, &file(&s.db, track_id)?.or_404()?, "audio/mpeg", &headers)
}

pub async fn cover(Id(track_id): Id, s: Session, headers: HeaderMap) -> Result<Response, Abort> {
    let hash: String = one(
        &s.db,
        &format!(
            "SELECT t.file_hash FROM tracks t WHERE {LIVE} AND t.id = ?1 AND t.has_cover AND t.file_hash IS NOT NULL"
        ),
        [track_id],
        |r| r.get(0),
    )?
    .or_404()?;
    cached_jpeg(&s.app.config.cover_dir().join(format!("{hash}.jpg")), &headers)
}

/// Where the lock screen's picture of a song's cassette is kept, for this label.
fn cassette_path(app: &App, track_id: i64, key: &str) -> Result<PathBuf, Abort> {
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
    Address((raw, key)): Address<(String, String)>,
    s: Session,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    cached_jpeg(&cassette_path(&s.app, id(&raw)?, &key)?, &headers)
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
