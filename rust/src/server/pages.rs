//! The page, and what installs it and keeps it offline: the manifest, the service worker,
//! the favicon. Plus /healthz.

use std::path::Path;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use minijinja::value::Kwargs;
use minijinja::Environment;
use serde_json::{Value, json};

use super::files::send_file;
use super::{Abort, App, Session, Shared, reply_json, script_root, with_header};

pub fn templates(dir: &Path) -> anyhow::Result<Environment<'static>> {
    let mut env = Environment::new();
    env.add_template_owned("index.html", std::fs::read_to_string(dir.join("index.html"))?)?;
    Ok(env)
}

/// A route's address, as Flask's `url_for` makes it: under the app's root, a static file
/// with the static files' version (fonts without, as their stylesheets name them).
fn url_for(app: &App, root: &str, endpoint: &str, args: &Kwargs) -> Result<String, minijinja::Error> {
    let arg = |name: &str| -> Result<String, minijinja::Error> { Ok(args.get::<minijinja::Value>(name)?.to_string()) };
    let path = match endpoint {
        "static" => {
            let file = arg("filename")?;
            if file.ends_with(".woff2") {
                format!("/static/{file}")
            } else {
                format!("/static/{file}?v={}", app.static_version)
            }
        }
        "pwa.manifest" => "/manifest.webmanifest".into(),
        "stream.stream" => format!("/stream/{}", arg("track_id")?),
        "stream.cassette" => format!("/cassette/{}/{}", arg("track_id")?, arg("key")?),
        "podcasts.stream" => format!("/podcast/stream/{}", arg("eid")?),
        "podcasts.show_cover" => format!("/podcast/cover/show/{}", arg("sid")?),
        "podcasts.episode_cover" => format!("/podcast/cover/episode/{}", arg("eid")?),
        other => {
            return Err(minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, format!("no route {other}")));
        }
    };
    args.assert_all_used()?;
    Ok(format!("{root}{path}"))
}

pub async fn healthz(State(app): State<Shared>) -> Response {
    let html = [(header::CONTENT_TYPE, "text/html; charset=utf-8")];
    if let Some(marker) = &app.config.media_marker
        && !app.config.music_dir.join(marker).is_file()
    {
        return (StatusCode::SERVICE_UNAVAILABLE, html, "the music disk isn't there").into_response();
    }
    (StatusCode::OK, html, "").into_response()
}

/// What the page opens with: the first screen, what was playing, and the downloads.
fn opening(s: &Session) -> anyhow::Result<Value> {
    Ok(json!({
        "home": super::library::home(s)?,
        "playstate": super::plays::playstate(s)?,
        "downloads": super::imports::panel(&s.db, &s.app.config, s.user.id)?.0,
    }))
}

/// The same as it is now, for a page opened from the device's copy.
pub async fn start(s: Session) -> Result<Response, Abort> {
    Ok(reply_json(StatusCode::OK, &opening(&s)?))
}

pub async fn index(s: Session, headers: HeaderMap) -> Result<Response, Abort> {
    let app = &s.app;
    let start = opening(&s)?.to_string().replace('<', "\\u003c");
    let root = script_root(&headers);
    let mut env = app.templates.clone();
    let weak = std::sync::Arc::downgrade(app);
    env.add_function("url_for", move |endpoint: String, args: Kwargs| {
        let app = weak.upgrade().ok_or_else(|| minijinja::Error::from(minijinja::ErrorKind::InvalidOperation))?;
        url_for(&app, &root, &endpoint, &args).map(minijinja::Value::from_safe_string)
    });
    let page = env.get_template("index.html").and_then(|t| t.render(minijinja::context! { start => minijinja::Value::from_safe_string(start) }));
    Ok(Html(page.map_err(|e| anyhow::anyhow!("index.html: {e:#}"))?).into_response())
}

pub async fn manifest(State(app): State<Shared>, headers: HeaderMap) -> Response {
    let root = format!("{}/", script_root(&headers));
    let icon = |name: &str| format!("{}/static/icons/{name}?v={}", script_root(&headers), app.static_version);
    let body = json!({
        "name": "Tapes",
        "short_name": "Tapes",
        "description": "Your music and podcasts on a cassette deck.",
        "start_url": root,
        "scope": root,
        "display": "standalone",
        "background_color": "#0a0a0a",
        "theme_color": "#0a0a0a",
        "icons": [
            {"src": icon("icon-192.png"), "sizes": "192x192", "type": "image/png"},
            {"src": icon("icon-512.png"), "sizes": "512x512", "type": "image/png"},
            {"src": icon("icon-maskable-512.png"), "sizes": "512x512", "type": "image/png", "purpose": "maskable"},
        ],
    });
    with_header(reply_json(StatusCode::OK, &body), header::CONTENT_TYPE, "application/manifest+json")
}

/// The service worker, with the static files' version in it. Always checked again, so an
/// update rolls out at once.
pub async fn service_worker(State(app): State<Shared>) -> Result<Response, Abort> {
    let script = std::fs::read_to_string(app.config.root.join("static/js/sw.js")).map_err(anyhow::Error::from)?;
    Ok((
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")],
        script.replace("__VERSION__", &app.static_version),
    )
        .into_response())
}

pub async fn favicon(State(app): State<Shared>, headers: HeaderMap) -> Response {
    send_file(
        &app.config.root.join("static/favicon.ico"),
        "image/vnd.microsoft.icon",
        Some("public, max-age=86400"),
        &headers,
    )
}
