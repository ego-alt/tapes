//! The web server: the page and what installs it (pages.rs), files from disk (files.rs),
//! and here what every route shares: the app's state, who is asking, and errors the way
//! Flask writes them (JSON under /api/, Werkzeug's page elsewhere).

mod edits;
mod files;
mod imports;
mod library;
mod pages;
mod plays;
mod podcasts;
mod stream;

use std::sync::Arc;

use anyhow::Result;
use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use minijinja::Environment;
use rusqlite::{Connection, OptionalExtension};

use crate::config::Config;
use crate::db;

pub struct App {
    pub config: Arc<Config>,
    pub pool: Arc<db::Pool>,
    /// Download jobs to run (rips and podcast episodes), by id.
    pub jobs: tokio::sync::mpsc::UnboundedSender<i64>,
    pub templates: Environment<'static>,
    /// A short hash of every static file, which their addresses carry (?v=).
    pub static_version: String,
}

pub type Shared = Arc<App>;

/// The largest request body taken: an album's cover.
const UPLOAD_LIMIT: usize = 32 * 1024 * 1024;

/// The largest text reply compressed and tagged (the song list is well under it).
const REPLY_LIMIT: usize = 64 * 1024 * 1024;

pub async fn serve(config: Config, port: u16) -> Result<()> {
    std::fs::create_dir_all(config.cover_dir())?;
    std::fs::create_dir_all(&config.podcast_dir)?;
    let static_version = files::static_version(&config.root.join("static"))?;
    let templates = pages::templates(&config.root.join("templates"))?;
    let config = Arc::new(config);
    let (jobs, queued) = tokio::sync::mpsc::unbounded_channel();
    let pool = db::Pool::new(config.db_path())?;
    crate::jobs::start(config.clone(), pool.clone(), &jobs, queued)?;
    if config.podcast_auto_refresh {
        tokio::spawn(crate::podcasts::refresh_loop(pool.clone()));
    }
    if crate::llm::enabled() {
        tokio::spawn(crate::jobs::retry_loop(config.clone(), pool.clone()));
    }
    if config.audio_analysis {
        tokio::spawn(crate::audio::backfill(pool.clone(), config.clone()));
    }
    {
        let pool = pool.clone();
        tokio::spawn(async move {
            let Ok(conn) = pool.get() else { return };
            match tokio::task::spawn_blocking(move || crate::linking::link_spotify(&conn)).await {
                Ok(Ok(n)) if n > 0 => eprintln!("linked {n} spotify plays to library songs"),
                Ok(Ok(_)) => {}
                Ok(Err(e)) => eprintln!("spotify linking failed: {e}"),
                Err(e) => eprintln!("spotify linking failed: {e}"),
            }
        });
    }
    let app = Arc::new(App { pool, jobs, config, templates, static_version });
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    axum::serve(listener, router(app)).with_graceful_shutdown(shutdown()).await?;
    Ok(())
}

fn router(app: Shared) -> Router {
    Router::new()
        .route("/healthz", get(pages::healthz))
        .route("/", get(pages::index))
        .route("/manifest.webmanifest", get(pages::manifest))
        .route("/sw.js", get(pages::service_worker))
        .route("/favicon.ico", get(pages::favicon))
        .route("/static/{*path}", get(files::static_file))
        .route("/api/playlists", get(library::shelf).post(edits::create_tape))
        .route("/api/playlists/{key}/tracks", get(library::list_tracks).post(edits::add_to_tape))
        .route("/api/playlists/{key}", patch(edits::rename_tape).delete(edits::delete_tape))
        .route("/api/playlists/{key}/restore", post(edits::restore_tape))
        .route("/api/playlists/{key}/tracks/{track}", delete(edits::remove_from_tape))
        .route("/api/playlists/{key}/order", put(edits::reorder_tape))
        .route("/api/albums", get(library::albums).patch(edits::edit_album))
        .route("/api/albums/cover", post(edits::album_cover))
        .route("/api/albums/tracks", get(library::album_tracks))
        .route("/api/artists", get(library::artists).patch(edits::rename_artist))
        .route("/api/artists/tracks", get(library::artist_tracks))
        .route("/api/artists/rename-preview", get(library::rename_preview))
        .route("/api/tracks", get(library::search_tracks))
        .route("/api/tracks/artist", patch(edits::set_tracks_artist))
        .route("/api/tracks/{id}", patch(edits::update_track).delete(edits::delete_track))
        .route("/api/tracks/{id}/restore", post(edits::restore_track))
        .route("/api/plays", post(plays::record_play))
        .route("/api/playstate", get(plays::get_playstate).put(plays::save_playstate).post(plays::save_playstate))
        .route("/api/keep-playing", post(plays::keep_playing))
        .route("/api/search", get(library::search_library))
        .route("/api/plays/summary", get(library::plays_summary))
        .route("/api/because", get(library::because))
        .route("/api/shortlist", get(library::shortlist))
        .route("/api/dismiss", post(library::dismiss))
        .route("/api/podcast/add", post(podcasts::add))
        .route("/api/podcast/shows", get(podcasts::shows).post(podcasts::create_show))
        .route("/api/podcast/shows/{id}", delete(podcasts::delete_show))
        .route("/api/podcast/shows/{id}/episodes", get(podcasts::show_episodes))
        .route("/api/podcast/shows/{id}/refresh", post(podcasts::refresh))
        .route("/api/podcast/episodes/loose", get(podcasts::loose_episodes))
        .route("/api/podcast/episodes/{id}", delete(podcasts::delete_episode))
        .route("/api/podcast/episodes/{id}/play", post(podcasts::play))
        .route("/api/podcast/episodes/{id}/progress", put(podcasts::progress).post(podcasts::progress))
        .route("/api/podcast/episodes/{id}/played", post(podcasts::set_played))
        .route("/api/podcast/episodes/{id}/assign", post(podcasts::assign))
        .route("/api/podcast/episodes/{id}/remove-download", post(podcasts::remove_download))
        .route("/api/podcast/episodes/{id}/hide", post(podcasts::hide))
        .route("/api/podcast/episodes/{id}/unhide", post(podcasts::unhide))
        .route("/podcast/stream/{id}", get(podcasts::stream))
        .route("/podcast/cover/show/{id}", get(podcasts::show_cover))
        .route("/podcast/cover/episode/{id}", get(podcasts::episode_cover))
        .route("/api/youtube/search", get(imports::youtube_search))
        .route("/api/downloads", get(imports::list_jobs).post(imports::create_job))
        .route("/api/downloads/stream", get(imports::stream_jobs))
        .route("/api/downloads/{id}", delete(imports::dismiss_job))
        .route("/api/metadata/enrich", get(imports::enrich_progress).post(imports::start_enrich))
        .route("/stream/{id}", get(stream::stream))
        .route("/api/tracks/{id}/seek", get(stream::seek))
        .route("/covers/{*hash}", get(stream::cover_by_hash))
        .route("/files/music/{*path}", get(stream::signed_file))
        .route("/cassette/{id}/{key}", get(stream::cassette).put(stream::save_cassette))
        .fallback(|| async { Abort::new(StatusCode::NOT_FOUND) })
        .layer(axum::extract::DefaultBodyLimit::max(UPLOAD_LIMIT))
        .layer(middleware::from_fn(errors))
        .layer(middleware::from_fn(text_replies))
        .with_state(app)
}

async fn shutdown() {
    let _ = tokio::signal::ctrl_c().await;
}

/// Exit 0 when /healthz answers 200 on this machine.
pub fn healthcheck(port: u16) -> Result<()> {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    stream.write_all(b"GET /healthz HTTP/1.0\r\n\r\n")?;
    let mut head = [0u8; 12];
    stream.read_exact(&mut head)?;
    anyhow::ensure!(&head[9..12] == b"200", "the server answered {}", String::from_utf8_lossy(&head));
    Ok(())
}

// ---------- errors ----------

/// A request refused, as Flask's `abort(code, description)`. The response is finished by
/// `errors`, which knows whether the request wants JSON.
#[derive(Clone)]
pub struct Abort {
    pub code: StatusCode,
    pub description: Option<String>,
}

impl Abort {
    pub fn new(code: StatusCode) -> Abort {
        Abort { code, description: None }
    }

    pub fn says(code: StatusCode, description: impl Into<String>) -> Abort {
        Abort { code, description: Some(description.into()) }
    }
}

impl IntoResponse for Abort {
    fn into_response(self) -> Response {
        let mut resp = self.code.into_response();
        resp.extensions_mut().insert(self);
        resp
    }
}

impl From<anyhow::Error> for Abort {
    fn from(e: anyhow::Error) -> Abort {
        eprintln!("error: {e:#}");
        Abort::new(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

impl From<std::io::Error> for Abort {
    fn from(e: std::io::Error) -> Abort {
        anyhow::Error::from(e).into()
    }
}

impl From<rusqlite::Error> for Abort {
    fn from(e: rusqlite::Error) -> Abort {
        anyhow::Error::from(e).into()
    }
}

/// Werkzeug's title and default description for a status.
fn werkzeug(code: StatusCode) -> (&'static str, &'static str) {
    match code.as_u16() {
        400 => ("Bad Request", "The browser (or proxy) sent a request that this server could not understand."),
        401 => (
            "Unauthorized",
            "The server could not verify that you are authorized to access the URL requested. You either supplied the wrong credentials (e.g. a bad password), or your browser doesn't understand how to supply the credentials required.",
        ),
        403 => (
            "Forbidden",
            "You don't have the permission to access the requested resource. It is either read-protected or not readable by the server.",
        ),
        404 => (
            "Not Found",
            "The requested URL was not found on the server. If you entered the URL manually please check your spelling and try again.",
        ),
        405 => ("Method Not Allowed", "The method is not allowed for the requested URL."),
        409 => (
            "Conflict",
            "A conflict happened while processing the request. The resource might have been modified while the request was being processed.",
        ),
        413 => ("Request Entity Too Large", "The data value transmitted exceeds the capacity limit."),
        415 => ("Unsupported Media Type", "The server does not support the media type transmitted in the request."),
        416 => ("Range Not Satisfiable", "The server cannot provide the requested range."),
        503 => (
            "Service Unavailable",
            "The server is temporarily unable to service your request due to maintenance downtime or capacity problems. Please try again later.",
        ),
        _ => (
            "Internal Server Error",
            "The server encountered an internal error and was unable to complete your request. Either the server is overloaded or there is an error in the application.",
        ),
    }
}

/// HTML-escaped as markupsafe escapes.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Whether the best type the request accepts is JSON (Werkzeug's `accept_mimetypes.best`).
fn wants_json(headers: &HeaderMap) -> bool {
    let Some(accept) = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let mut best: Option<(f32, &str)> = None;
    for part in accept.split(',') {
        let mut bits = part.split(';').map(str::trim);
        let kind = bits.next().unwrap_or_default();
        let q = bits.find_map(|b| b.strip_prefix("q=")).and_then(|q| q.parse().ok()).unwrap_or(1.0);
        if !kind.is_empty() && best.is_none_or(|(bq, _)| q > bq) {
            best = Some((q, kind));
        }
    }
    best.is_some_and(|(_, kind)| kind == "application/json")
}

/// Text replies (the song lists above all): each GET's 200 carries an ETag, so a client
/// that has it already gets an empty 304, and those of 1 KiB or more are gzipped for
/// clients that take it. Never files or event streams.
async fn text_replies(req: Request, next: Next) -> Response {
    let (accepts, get, known) = {
        let h = |name| req.headers().get(name).and_then(|v: &header::HeaderValue| v.to_str().ok()).map(str::to_string);
        (
            h(header::ACCEPT_ENCODING).is_some_and(|v| v.contains("gzip")),
            req.method() == axum::http::Method::GET,
            h(header::IF_NONE_MATCH),
        )
    };
    let resp = next.run(req).await;
    let ctype = resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let text = !ctype.contains("event-stream")
        && (ctype.contains("application/json") || ctype.starts_with("text/") || ctype.contains("javascript"));
    if !text || resp.status() != StatusCode::OK || resp.extensions().get::<files::Passthrough>().is_some() {
        return resp;
    }
    let (mut parts, body) = resp.into_parts();
    let Ok(data) = axum::body::to_bytes(body, REPLY_LIMIT).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if get {
        let tag = format!("W/\"{}\"", &hex::encode(<sha1::Sha1 as sha1::Digest>::digest(&data))[..20]);
        parts.headers.entry(header::CACHE_CONTROL).or_insert(header::HeaderValue::from_static("no-cache"));
        if known.as_deref() == Some(tag.as_str()) {
            let mut unchanged = Response::new(axum::body::Body::empty());
            *unchanged.status_mut() = StatusCode::NOT_MODIFIED;
            unchanged.headers_mut().insert(header::ETAG, tag.parse().expect("an etag"));
            return unchanged;
        }
        parts.headers.insert(header::ETAG, tag.parse().expect("an etag"));
    }
    let Some(packed) = (accepts && data.len() >= 1024).then(|| compressed(&data)).flatten() else {
        return Response::from_parts(parts, axum::body::Body::from(data));
    };
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.insert(header::CONTENT_ENCODING, header::HeaderValue::from_static("gzip"));
    parts.headers.insert(header::VARY, header::HeaderValue::from_static("Accept-Encoding"));
    Response::from_parts(parts, axum::body::Body::from(packed))
}

fn compressed(data: &[u8]) -> Option<Vec<u8>> {
    use std::io::Write;
    let mut packed = flate2::write::GzEncoder::new(Vec::with_capacity(data.len() / 4), flate2::Compression::new(6));
    packed.write_all(data).ok()?;
    packed.finish().ok()
}

async fn errors(req: Request, next: Next) -> Response {
    let as_json = req.uri().path().starts_with("/api/") || wants_json(req.headers());
    let resp = next.run(req).await;
    let Some(abort) = resp.extensions().get::<Abort>().cloned() else {
        return resp;
    };
    let (title, default) = werkzeug(abort.code);
    let description = abort.description.as_deref().unwrap_or(default);
    if as_json {
        return reply_json(abort.code, &serde_json::json!({ "error": description }));
    }
    let code = abort.code.as_u16();
    let page = format!(
        "<!doctype html>\n<html lang=en>\n<title>{code} {title}</title>\n<h1>{title}</h1>\n<p>{}</p>\n",
        escape(description)
    );
    (abort.code, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], page).into_response()
}

// ---------- replies ----------

pub fn reply_json<T: serde::Serialize + ?Sized>(code: StatusCode, value: &T) -> Response {
    let body = serde_json::to_vec(value).expect("JSON values always serialize");
    (code, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

/// Flask's `return "", 204`.
pub fn no_content() -> Response {
    (StatusCode::NO_CONTENT, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], "").into_response()
}

pub fn ok_json<T: serde::Serialize + ?Sized>(value: &T) -> Response {
    reply_json(StatusCode::OK, value)
}

pub fn with_header(mut resp: Response, name: header::HeaderName, value: &str) -> Response {
    if let Ok(v) = HeaderValue::from_str(value) {
        resp.headers_mut().insert(name, v);
    }
    resp
}

// ---------- who is asking ----------

pub struct User {
    pub id: i64,
    pub username: String,
}

/// Where the app is mounted: nginx strips the prefix and says what it was.
pub fn script_root(headers: &HeaderMap) -> String {
    headers
        .get("X-Forwarded-Prefix")
        .and_then(|v| v.to_str().ok())
        .map(|p| p.trim_end_matches('/').to_string())
        .unwrap_or_default()
}

fn from_the_proxy(app: &App, headers: &HeaderMap) -> bool {
    let Some(secret) = &app.config.internal_secret else {
        return false;
    };
    let given = headers.get("X-Internal-Auth").map(|v| v.as_bytes()).unwrap_or_default();
    given.len() == secret.len() && given.iter().zip(secret.as_bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// The signed-in user: the proxy's user header (with its secret), or the local user when
/// there's no proxy. Made on first sight. 401 when there's no one.
pub fn signed_in(app: &App, headers: &HeaderMap, conn: &Connection) -> Result<User, Abort> {
    let username = match &app.config.auth_proxy_header {
        Some(name) => {
            let user = headers.get(name.as_str()).and_then(|v| v.to_str().ok()).unwrap_or_default();
            if user.is_empty() || !from_the_proxy(app, headers) {
                return Err(Abort::new(StatusCode::UNAUTHORIZED));
            }
            user.to_string()
        }
        None => app.config.local_user.clone(),
    };
    let find = |conn: &Connection| {
        conn.query_row("SELECT id FROM users WHERE username = ?1", [&username], |r| r.get::<_, i64>(0)).optional()
    };
    let id = match find(conn)? {
        Some(id) => id,
        None => {
            conn.execute("INSERT INTO users (username, password_hash) VALUES (?1, NULL)", [&username])?;
            conn.last_insert_rowid()
        }
    };
    Ok(User { id, username })
}

/// A connection to the database, for one request.
/// Who is asking, with a connection to answer from: what every route but the page's own
/// files starts with.
pub struct Session {
    pub app: Shared,
    pub db: db::Db,
    pub user: User,
}

impl axum::extract::FromRequestParts<Shared> for Session {
    type Rejection = Abort;

    async fn from_request_parts(parts: &mut axum::http::request::Parts, app: &Shared) -> Result<Session, Abort> {
        let db = app.pool.get()?;
        let user = signed_in(app, &parts.headers, &db)?;
        Ok(Session { app: app.clone(), db, user })
    }
}

/// The body as Flask's `request.json` reads it: JSON when the request says so (else 415),
/// a 400 when it doesn't parse, and an object's fields (anything else reads as none).
pub fn json_body(headers: &HeaderMap, body: &[u8]) -> Result<serde_json::Map<String, serde_json::Value>, Abort> {
    let kind = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let kind = kind.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if kind != "application/json" && !(kind.starts_with("application/") && kind.ends_with("+json")) {
        return Err(Abort::says(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Did not attempt to load JSON data because the request Content-Type was not 'application/json'.",
        ));
    }
    let value: serde_json::Value = serde_json::from_slice(body)
        .map_err(|e| Abort::says(StatusCode::BAD_REQUEST, format!("Failed to decode JSON object: {e}")))?;
    Ok(object(value))
}

/// The body as `get_json(force=True, silent=True) or {}` reads it.
pub fn loose_json(body: &[u8]) -> serde_json::Map<String, serde_json::Value> {
    serde_json::from_slice(body).map(object).unwrap_or_default()
}

fn object(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    match value {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    }
}

/// Library-wide changes are for TAPES_ADMINS, when it is set.
pub fn require_admin(app: &App, user: &User, message: &str) -> Result<(), Abort> {
    match &app.config.admins {
        Some(admins) if !admins.contains(&user.username) => Err(Abort::says(StatusCode::FORBIDDEN, message)),
        _ => Ok(()),
    }
}

/// A value as Python's `int()` takes it, or None where `int()` would raise.
pub fn py_int(v: &serde_json::Value) -> Option<i64> {
    match v {
        serde_json::Value::Bool(b) => Some(i64::from(*b)),
        serde_json::Value::Number(n) => {
            n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64))
        }
        serde_json::Value::String(s) => s.trim().replace('_', "").parse().ok().filter(|_| !s.trim().starts_with('_')),
        _ => None,
    }
}

/// A string field, trimmed, or None when it isn't a string.
pub fn text_field(data: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<String> {
    data.get(key).and_then(|v| v.as_str()).map(|s| s.trim().to_string())
}

/// A whole-number id from the address, as Flask's `<int:…>` takes it (digits only), else 404.
pub fn id(raw: &str) -> Result<i64, Abort> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Abort::new(StatusCode::NOT_FOUND));
    }
    raw.parse().map_err(|_| Abort::new(StatusCode::NOT_FOUND))
}

/// The address's one id. Taken before the Session, so a bad one is a 404 before sign-in,
/// as Flask's routing has it.
pub struct Id(pub i64);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Id {
    type Rejection = Abort;

    async fn from_request_parts(parts: &mut axum::http::request::Parts, state: &S) -> Result<Id, Abort> {
        let axum::extract::Path(raw) = axum::extract::Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(|_| Abort::new(StatusCode::NOT_FOUND))?;
        id(&raw).map(Id)
    }
}

/// What a lookup found, or the 404 to answer with.
pub trait Found<T> {
    fn or_404(self) -> Result<T, Abort>;
    fn or_404_says(self, message: &str) -> Result<T, Abort>;
}

impl<T> Found<T> for Option<T> {
    fn or_404(self) -> Result<T, Abort> {
        self.ok_or(Abort::new(StatusCode::NOT_FOUND))
    }
    fn or_404_says(self, message: &str) -> Result<T, Abort> {
        self.ok_or_else(|| Abort::says(StatusCode::NOT_FOUND, message))
    }
}

/// A list field's whole numbers, as `[i for i in data.get(key, []) if isinstance(i, int)]`.
pub fn int_list(data: &serde_json::Map<String, serde_json::Value>, key: &str) -> Vec<i64> {
    data.get(key)
        .and_then(serde_json::Value::as_array)
        .map(|a| a.iter().filter_map(serde_json::Value::as_i64).collect())
        .unwrap_or_default()
}

pub use crate::json::truthy;
