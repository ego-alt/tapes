//! Files from disk: static files, and anything sent the way Flask's `send_file` sends it
//! (with byte ranges, so songs can seek).

use std::path::{Component, Path, PathBuf};

use anyhow::Result;
use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

use super::{Abort, Shared, with_header};

/// A short hash of every file under `root`'s static and templates folders, in the order Python sorts their paths
/// (by their parts), each hashed with its relative path.
pub fn static_version(root: &Path) -> Result<String> {
    let mut files = Vec::new();
    for folder in ["static", "templates"] {
        walk(&root.join(folder), &mut files)?;
    }
    let mut parts: Vec<(Vec<String>, PathBuf)> = files
        .into_iter()
        .map(|p| {
            let rel = p.strip_prefix(root).unwrap_or(&p).to_path_buf();
            (rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect(), p)
        })
        .collect();
    parts.sort();
    let mut digest = Sha256::new();
    for (rel, path) in parts {
        digest.update(rel.join("/").as_bytes());
        digest.update(std::fs::read(&path)?);
    }
    Ok(hex::encode(digest.finalize())[..10].to_string())
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            walk(&path, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

/// The type Python's `mimetypes` gives a file's name.
pub fn guess_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref() {
        Some("css") => "text/css",
        Some("js") => "text/javascript",
        Some("html" | "htm") => "text/html",
        Some("txt") => "text/plain",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("mp3") => "audio/mpeg",
        Some("ogg" | "opus") => "audio/ogg",
        Some("m4a") => "audio/mp4a-latm",
        Some("webm") => "video/webm",
        _ => "application/octet-stream",
    }
}

/// A type with the charset Werkzeug adds to text.
pub fn with_charset(mimetype: &str) -> String {
    let texty = mimetype.starts_with("text/")
        || mimetype.ends_with("+xml")
        || matches!(
            mimetype,
            "application/javascript" | "application/ecmascript" | "application/xml" | "application/sql"
        );
    if texty { format!("{mimetype}; charset=utf-8") } else { mimetype.to_string() }
}

/// The cache rule for what never changes under its address.
pub const FOREVER: &str = "public, max-age=31536000, immutable";

/// A file as `send_file` sends it: its type, ranges honoured, and the cache rule given.
pub fn send_file(path: &Path, mimetype: &str, cache_control: Option<&str>, headers: &HeaderMap) -> Response {
    let opened = std::fs::File::open(path).and_then(|f| Ok((f.metadata()?.len(), f)));
    let Ok((total, file)) = opened else {
        return Abort::new(StatusCode::NOT_FOUND).into_response();
    };
    let ctype = with_charset(mimetype);
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).and_then(|r| parse_range(r, total));
    let (status, start, len, part) = match range {
        Some(Ok((start, end))) => {
            (StatusCode::PARTIAL_CONTENT, start, end - start + 1, Some(format!("bytes {start}-{end}/{total}")))
        }
        Some(Err(())) => {
            let resp = Abort::new(StatusCode::RANGE_NOT_SATISFIABLE).into_response();
            return with_header(resp, header::CONTENT_RANGE, &format!("bytes */{total}"));
        }
        None => (StatusCode::OK, 0, total, None),
    };
    let mut resp = (
        status,
        [(header::CONTENT_TYPE, ctype), (header::CONTENT_LENGTH, len.to_string())],
        read_from(file, start, len),
    )
        .into_response();
    if let Some(part) = part {
        resp = with_header(resp, header::CONTENT_RANGE, &part);
    }
    resp = with_header(resp, header::ACCEPT_RANGES, "bytes");
    if let Some(rule) = cache_control {
        resp = with_header(resp, header::CACHE_CONTROL, rule);
    }
    resp.extensions_mut().insert(Passthrough);
    resp
}

/// `len` bytes of a file from `start`, read as they're sent.
fn read_from(mut file: std::fs::File, start: u64, len: u64) -> Body {
    use std::io::{Seek, SeekFrom};
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Body::empty();
    }
    Body::from_stream(tokio_util::io::ReaderStream::with_capacity(
        tokio::io::AsyncReadExt::take(tokio::fs::File::from_std(file), len),
        256 * 1024,
    ))
}

/// Marks a file sent as it is on disk, which is never compressed (Flask's direct_passthrough).
#[derive(Clone, Copy)]
pub struct Passthrough;

/// One `bytes=` range of a file `total` long: Some(Ok(first, last)) to send, Some(Err) when
/// it's past the end, None when there's no single range to honour.
fn parse_range(spec: &str, total: u64) -> Option<Result<(u64, u64), ()>> {
    let spec = spec.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (start, end) = match (a.trim(), b.trim()) {
        ("", n) => {
            let n: u64 = n.parse().ok()?;
            (total.saturating_sub(n), total.checked_sub(1)?)
        }
        (s, "") => (s.parse().ok()?, total.saturating_sub(1)),
        (s, e) => (s.parse().ok()?, e.parse::<u64>().ok()?.min(total.saturating_sub(1))),
    };
    if start >= total || start > end {
        return Some(Err(()));
    }
    Some(Ok((start, end)))
}

/// A path under `base` from a URL, or None if it would leave it.
pub fn under(base: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel);
    rel.components().all(|c| matches!(c, Component::Normal(_))).then(|| base.join(rel))
}

#[derive(serde::Deserialize)]
pub struct Versioned {
    v: Option<String>,
}

/// /static/<path>: a file named with its version (?v=) is kept until it changes, fonts for
/// good; anything else is checked again after a minute.
pub async fn static_file(
    State(app): State<Shared>,
    UrlPath(rel): UrlPath<String>,
    Query(q): Query<Versioned>,
    headers: HeaderMap,
) -> Response {
    let Some(path) = under(&app.config.root.join("static"), &rel).filter(|p| p.is_file()) else {
        return Abort::new(StatusCode::NOT_FOUND).into_response();
    };
    let rule = if q.v.is_some() || rel.ends_with(".woff2") { FOREVER } else { "no-cache, max-age=60" };
    send_file(&path, guess_type(&path), Some(rule), &headers)
}
