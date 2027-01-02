//! Bringing music in: rips of links (the download panel and its live stream), YouTube
//! searches, and the library metadata pass.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::Query;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tokio::task::AbortHandle;

use super::library::int_arg;
use super::{Abort, Found, Id, Session, json_body, no_content, ok_json, reply_json, require_admin};
use crate::clock::{db_stamp, now};
use crate::db::{rows, tuple};
use crate::library::{by_ids, new_tape, tape};
use crate::{jobs, metadata, net, youtube};

/// How long a finished job stays in the panel (unless dismissed).
const RECENT_MINUTES: i64 = 30;

/// The panel's jobs: active ones newest first, then those finished lately and not
/// dismissed. While the music disk is low, queued jobs say why they wait.
pub fn panel(conn: &Connection, config: &crate::config::Config, uid: i64) -> rusqlite::Result<(Vec<Value>, bool)> {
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
        tuple::<(
            i64,
            String,
            String,
            Option<f64>,
            Option<String>,
            String,
            Option<i64>,
            Option<i64>,
            Option<i64>,
            Option<String>,
        )>,
    )?;
    let paused = jobs::pause_message(config);
    let active = found.iter().any(|j| j.2 == "queued" || j.2 == "running");
    let ids: Vec<i64> = found.iter().filter_map(|j| j.6).collect();
    let songs: HashMap<i64, Value> =
        by_ids(conn, &ids)?.into_iter().filter_map(|v| Some((v["id"].as_i64()?, v))).collect();
    let out = found
        .into_iter()
        .map(|(id, url, status, progress, message, kind, track_id, playlist_id, episode_id, outcome)| {
            let message = paused.clone().filter(|_| status == "queued").or(message).unwrap_or_default();
            json!({
                "id": id, "url": url, "status": status, "progress": (progress.unwrap_or(0.0) * 10.0).round_ties_even() / 10.0,
                "message": message, "kind": kind, "track_id": track_id, "playlist_id": playlist_id,
                "episode_id": episode_id, "outcome": outcome, "track": track_id.and_then(|t| songs.get(&t)),
            })
        })
        .collect();
    Ok((out, active))
}

/// Whether a video is already a song in the library (the rip's own check), or queued or
/// running as a rip for this user.
fn rip_marks(conn: &Connection, music_dir: &Path, uid: i64, url: &str) -> rusqlite::Result<(bool, bool)> {
    let owned = jobs::find_existing(conn, music_dir, url)?.is_some();
    let vid = youtube::video_id(url);
    let queued = rows(
        conn,
        "SELECT url FROM download_jobs WHERE user_id = ?1 AND status IN ('queued', 'running')",
        [uid],
        |r| r.get::<_, String>(0),
    )?
    .iter()
    .any(|u| vid.is_some() && youtube::video_id(u) == vid);
    Ok((owned, queued))
}

/// Each user's YouTube search in flight: a newer one stops it, yt-dlp and all, so searches
/// typed over each other don't run side by side on the Pi.
static SEARCHING: LazyLock<Mutex<HashMap<i64, AbortHandle>>> = LazyLock::new(Default::default);

/// Videos on YouTube matching `q` (nothing downloaded): links to rip, and the channel each
/// came from, to follow as a show. Each result also says whether that video is already
/// owned or already queued to rip, so a search can offer the right thing to do.
pub async fn youtube_search(s: Session, Query(args): Query<HashMap<String, String>>) -> Result<Response, Abort> {
    let query = args.get("q").map(|q| q.trim().to_string()).unwrap_or_default();
    if query.is_empty() {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Say what to search for."));
    }
    let limit = int_arg(&args, "limit").unwrap_or(10).clamp(1, 20) as usize;
    let (app, uid) = (s.app.clone(), s.user.id);
    drop(s);
    let task = tokio::spawn(async move { youtube::search(&query, limit).await });
    if let Some(older) = SEARCHING.lock().unwrap().insert(uid, task.abort_handle()) {
        older.abort();
    }
    let mut results = match task.await {
        Ok(Some(found)) => found,
        Err(e) if e.is_cancelled() => return Err(Abort::says(StatusCode::CONFLICT, "A newer search took its place.")),
        _ => return Err(Abort::says(StatusCode::BAD_GATEWAY, "Couldn't search YouTube. Try again later.")),
    };
    let db = app.pool.get()?;
    for v in &mut results {
        if let Some(url) = v["url"].as_str() {
            let (owned, queued) = rip_marks(&db, &app.config.music_dir, uid, url)?;
            v["owned"] = json!(owned);
            v["queued"] = json!(queued);
        }
    }
    Ok(ok_json(&results))
}

pub async fn list_jobs(s: Session) -> Result<Response, Abort> {
    Ok(ok_json(&panel(&s.db, &s.app.config, s.user.id)?.0))
}

/// Take a finished job off the panel.
pub async fn dismiss_job(Id(id): Id, s: Session) -> Result<Response, Abort> {
    let hidden =
        s.db.execute("UPDATE download_jobs SET dismissed = 1 WHERE id = ?1 AND user_id = ?2", params![id, s.user.id])?;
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
            let payload = Value::Array(jobs).to_string();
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
    let headers = [
        (header::CONTENT_TYPE, "text/event-stream; charset=utf-8"),
        (header::CACHE_CONTROL, "no-cache"),
        (header::HeaderName::from_static("x-accel-buffering"), "no"),
    ];
    Ok((headers, Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx))).into_response())
}

/// Rip a link. A playlist link queues every song and collects them on a new tape named
/// after it, unless `playlist_id` names one of yours to put them on.
pub async fn create_job(s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let data = json_body(&headers, &body)?;
    let url = data.get("url").and_then(Value::as_str).unwrap_or("").trim().to_string();
    net::check(&url).await.map_err(|e| Abort::says(StatusCode::BAD_REQUEST, e.0))?;
    let mut target = None;
    if let Some(pid) = data.get("playlist_id").filter(|v| !v.is_null()) {
        let pid = pid.as_i64().or_else(|| pid.as_str().and_then(|p| p.parse().ok()));
        let name = match pid {
            Some(pid) => tape(&s.db, s.user.id, pid, false)?,
            None => None,
        };
        target = Some((pid.unwrap_or_default(), name.or_404_says("That playlist isn't one of yours.")?));
    }
    let (urls, title, source) = jobs::expand_playlist(&url).await;
    let tx = s.db.unchecked_transaction()?;
    if let (None, Some(title)) = (&target, &title) {
        let pid = new_tape(&tx, s.user.id, title)?;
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

/// Start the library metadata pass in the background (admin only).
pub async fn start_enrich(s: Session) -> Result<Response, Abort> {
    require_admin(&s.app, &s.user, "Only an admin can run a metadata pass over the library.")?;
    metadata::start_enrich(s.app.config.clone(), s.app.pool.clone());
    Ok(ok_json(&metadata::enrich_state()))
}

/// How the library metadata pass is doing.
pub async fn enrich_progress(_s: Session) -> Result<Response, Abort> {
    Ok(ok_json(&metadata::enrich_state()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_db() -> Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!("../schema.sql")).unwrap();
        conn.execute("INSERT INTO users (id, username) VALUES (7, 'one')", ()).unwrap();
        conn
    }

    #[test]
    fn a_search_says_which_videos_you_already_have_or_queued() {
        let conn = mem_db();
        let music = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures"));
        conn.execute(
            "INSERT INTO tracks (id, file_path, title, source_url) VALUES (1, 'tone-1s.mp3', 'Song', 'https://www.youtube.com/watch?v=abc123')",
            (),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO download_jobs (id, user_id, url, status) VALUES (1, 7, 'https://youtu.be/def456', 'running')",
            (),
        )
        .unwrap();
        assert_eq!(rip_marks(&conn, music, 7, "https://www.youtube.com/watch?v=abc123").unwrap(), (true, false));
        assert_eq!(rip_marks(&conn, music, 7, "https://www.youtube.com/watch?v=def456").unwrap(), (false, true));
        // Someone else's queue isn't yours, and an id you have neither is clean.
        assert_eq!(rip_marks(&conn, music, 8, "https://www.youtube.com/watch?v=def456").unwrap(), (false, false));
        assert_eq!(rip_marks(&conn, music, 7, "https://www.youtube.com/watch?v=zzz999").unwrap(), (false, false));
        // A deleted track is not owned.
        conn.execute("UPDATE tracks SET deleted_at = CURRENT_TIMESTAMP WHERE id = 1", ()).unwrap();
        assert_eq!(rip_marks(&conn, music, 7, "https://www.youtube.com/watch?v=abc123").unwrap(), (false, false));
    }
}
