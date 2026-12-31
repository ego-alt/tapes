//! Bringing music in: rips of links (the download panel and its live stream), YouTube
//! searches, Spotify exports, and the library metadata pass.

use std::collections::HashMap;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Multipart, Query};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::library::int_arg;
use super::{Abort, Found, Id, Session, json_body, no_content, ok_json, reply_json, require_admin};
use crate::clock::{db_stamp, now};
use crate::db::rows;
use crate::library::{song, tape};
use crate::{jobs, json, metadata, net, spotify, youtube};

/// How long a finished job stays in the panel (unless dismissed).
const RECENT_MINUTES: i64 = 30;

/// The panel's jobs: active ones newest first, then those finished lately and not
/// dismissed. While the music disk is low, queued jobs say why they wait.
fn panel(conn: &Connection, config: &crate::config::Config, uid: i64) -> rusqlite::Result<(Vec<Value>, bool)> {
    let recent = db_stamp(now() - chrono::Duration::minutes(RECENT_MINUTES));
    let found = rows(
        conn,
        "SELECT id, url, status, progress, message, kind, track_id, playlist_id, episode_id, outcome FROM ( \
           SELECT *, 0 AS part, created_at AS at FROM download_jobs WHERE user_id = ?1 AND status IN ('queued', 'running') \
           UNION ALL \
           SELECT *, 1 AS part, finished_at AS at FROM download_jobs WHERE user_id = ?1 AND status IN ('done', 'error') \
             AND finished_at >= ?2 AND dismissed IS NOT 1 \
         ) ORDER BY part, at DESC, id",
        params![uid, recent],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<f64>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<i64>>(6)?,
                r.get::<_, Option<i64>>(7)?,
                r.get::<_, Option<i64>>(8)?,
                r.get::<_, Option<String>>(9)?,
            ))
        },
    )?;
    let paused = jobs::pause_message(config);
    let active = found.iter().any(|j| j.2 == "queued" || j.2 == "running");
    let mut out = Vec::with_capacity(found.len());
    for (id, url, status, progress, message, kind, track_id, playlist_id, episode_id, outcome) in found {
        let track = match track_id {
            Some(t) => song(conn, t)?,
            None => None,
        };
        let message = match &paused {
            Some(p) if status == "queued" => p.clone(),
            _ => message.unwrap_or_default(),
        };
        out.push(json!({
            "id": id, "url": url, "status": status, "progress": (progress.unwrap_or(0.0) * 10.0).round_ties_even() / 10.0,
            "message": message, "kind": kind, "track_id": track_id, "playlist_id": playlist_id,
            "episode_id": episode_id, "outcome": outcome, "track": track,
        }));
    }
    Ok((out, active))
}

/// Videos on YouTube matching `q` (nothing downloaded): links to rip, and the channel each
/// came from, to follow as a show.
pub async fn youtube_search(s: Session, Query(args): Query<HashMap<String, String>>) -> Result<Response, Abort> {
    let query = args.get("q").map(|q| q.trim().to_string()).unwrap_or_default();
    if query.is_empty() {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Say what to search for."));
    }
    drop(s);
    let limit = int_arg(&args, "limit").unwrap_or(10).clamp(1, 20) as usize;
    let results = youtube::search(&query, limit)
        .await
        .ok_or_else(|| Abort::says(StatusCode::BAD_GATEWAY, "Couldn't search YouTube. Try again later."))?;
    Ok(ok_json(&results))
}

pub async fn list_jobs(s: Session) -> Result<Response, Abort> {
    Ok(ok_json(&panel(&s.db, &s.app.config, s.user.id)?.0))
}

/// Take a finished job off the panel.
pub async fn dismiss_job(Id(id): Id, s: Session) -> Result<Response, Abort> {
    let hidden = s.db.execute(
        "UPDATE download_jobs SET dismissed = 1 WHERE id = ?1 AND user_id = ?2",
        params![id, s.user.id],
    )?;
    (hidden == 1).then_some(()).or_404()?;
    Ok(no_content())
}

/// Server-sent events of the panel: pushed when it changes (a ping every 15s keeps proxies
/// from closing it), ending a few seconds after the queue drains; the page reopens it on
/// the next rip.
pub async fn stream_jobs(s: Session) -> Result<Response, Abort> {
    let (app, uid) = (s.app.clone(), s.user.id);
    drop(s);
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
    tokio::spawn(async move {
        let (mut last, mut idle) = (String::new(), 0);
        for tick in 0u64.. {
            let read = app.pool.get().and_then(|db| Ok(panel(&db, &app.config, uid)?));
            let Ok((jobs, active)) = read else { break };
            let payload = json::dumps(&Value::Array(jobs));
            let event = if payload != last {
                last = payload.clone();
                Some(format!("data: {payload}\n\n"))
            } else {
                (tick % 15 == 0).then(|| ": ping\n\n".to_string())
            };
            if let Some(event) = event
                && tx.send(Ok(Bytes::from(event))).await.is_err()
            {
                return;
            }
            idle = if active { 0 } else { idle + 1 };
            if idle >= 3 {
                let _ = tx.send(Ok(Bytes::from_static(b"event: done\ndata: {}\n\n"))).await;
                return;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    let mut resp = Response::new(Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx)));
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        "text/event-stream; charset=utf-8".parse().expect("a header"),
    );
    h.insert(header::CACHE_CONTROL, "no-cache".parse().expect("a header"));
    h.insert("x-accel-buffering", "no".parse().expect("a header"));
    Ok(resp)
}

/// Rip a link. A playlist link queues every song and collects them on a new tape named
/// after it, unless `playlist_id` names one of yours to put them on.
pub async fn create_job(s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let data = json_body(&headers, &body)?;
    let url = data.get("url").and_then(Value::as_str).unwrap_or("").trim().to_string();
    net::check(&url)
        .await
        .map_err(|e| Abort::says(StatusCode::BAD_REQUEST, e.0))?;
    let mut target = None;
    if let Some(pid) = data.get("playlist_id").filter(|v| !v.is_null()) {
        let pid = pid.as_i64().or_else(|| pid.as_str().and_then(|p| p.parse().ok()));
        let name = match pid {
            Some(pid) => tape(&s.db, s.user.id, pid, false)?,
            None => None,
        };
        target = Some((
            pid.unwrap_or_default(),
            name.or_404_says("That playlist isn't one of yours.")?,
        ));
    }
    let (urls, title, source) = jobs::expand_playlist(&url).await;
    let tx = s.db.unchecked_transaction()?;
    if let (None, Some(title)) = (&target, &title) {
        let pid: i64 = tx.query_row(
            "INSERT INTO playlists (user_id, name) VALUES (?1, ?2) RETURNING id",
            params![s.user.id, title],
            |r| r.get(0),
        )?;
        target = Some((pid, title.clone()));
    }
    let playlist_id = target.as_ref().map(|t| t.0);
    let mut ids = Vec::with_capacity(urls.len());
    for (i, u) in urls.iter().enumerate() {
        ids.push(jobs::add(
            &tx,
            &jobs::NewJob {
                user_id: s.user.id,
                url: u,
                kind: "music",
                playlist_id,
                source_playlist: source.as_ref(),
                playlist_index: source.as_ref().map(|_| i as i64 + 1),
                ..Default::default()
            },
        )?);
    }
    tx.commit()?;
    for id in &ids {
        let _ = s.app.jobs.send(*id);
    }
    let mut reply =
        json!({"queued": ids.len(), "playlist": target.map(|t| t.1), "playlist_id": playlist_id, "job_ids": ids});
    if let Some(paused) = jobs::pause_message(&s.app.config) {
        reply["paused"] = json!(paused);
    }
    Ok(reply_json(StatusCode::CREATED, &reply))
}

pub async fn spotify_summary(s: Session) -> Result<Response, Abort> {
    Ok(ok_json(&spotify::summary(&s.db, s.user.id)?))
}

/// Bring in the export: the zip Spotify sends, or one of its JSON files, as `file`.
pub async fn spotify_import(
    s: Session,
    form: Result<Multipart, axum::extract::multipart::MultipartRejection>,
) -> Result<Response, Abort> {
    let choose = || Abort::says(StatusCode::BAD_REQUEST, "Choose the export to bring in.");
    let mut form = form.map_err(|_| choose())?;
    let mut upload = None;
    while let Some(field) = form
        .next_field()
        .await
        .map_err(|_| Abort::says(StatusCode::BAD_REQUEST, "That file couldn't be read."))?
    {
        if field.name() == Some("file") && field.file_name().is_some() {
            upload = Some(
                field
                    .bytes()
                    .await
                    .map_err(|_| Abort::says(StatusCode::BAD_REQUEST, "That file couldn't be read."))?,
            );
            break;
        }
    }
    let upload = upload.ok_or_else(choose)?;
    spotify::import_export(&s.db, s.user.id, &upload).map_err(|why| Abort::says(StatusCode::BAD_REQUEST, why))?;
    Ok(ok_json(&spotify::summary(&s.db, s.user.id)?))
}

/// Start the library metadata pass in the background (admin only).
pub async fn start_enrich(s: Session) -> Result<Response, Abort> {
    require_admin(
        &s.app,
        &s.user,
        "Only an admin can run a metadata pass over the library.",
    )?;
    metadata::start_enrich(s.app.config.clone(), s.app.pool.clone());
    Ok(ok_json(&metadata::enrich_state()))
}

/// How the library metadata pass is doing.
pub async fn enrich_progress(_s: Session) -> Result<Response, Abort> {
    Ok(ok_json(&metadata::enrich_state()))
}
