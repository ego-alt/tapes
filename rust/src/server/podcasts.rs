//! Podcast routes: following a feed or a channel, your shows and their episodes, playing
//! (the audio downloads on first play), progress, filing loose episodes, and their covers.

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::stream::{audio, cached_jpeg};
use super::{Abort, Found, Id, Session, json_body, loose_json, no_content, ok_json, reply_json, text_field, truthy};
use crate::clock::{db_stamp, now};
use crate::db::{one, value};
use crate::feeds::{self, FeedError};
use crate::{podcasts, youtube};

const NOT_A_FEED: &str = "That link isn't a podcast feed. Try the show's RSS link or a YouTube channel.";

/// The fields of one of your episodes the routes act on, if it is yours.
struct Episode {
    file_path: Option<String>,
    status: String,
    show_id: Option<i64>,
    channel_id: Option<String>,
    source_url: String,
}

fn episode(conn: &Connection, uid: i64, eid: i64) -> Result<Episode, Abort> {
    one(
        conn,
        "SELECT file_path, status, show_id, channel_id, source_url FROM episodes WHERE id = ?1 AND user_id = ?2",
        [eid, uid],
        |r| {
            Ok(Episode {
                file_path: r.get(0)?,
                status: r.get(1)?,
                show_id: r.get(2)?,
                channel_id: r.get::<_, Option<String>>(3)?.filter(|c| !c.is_empty()),
                source_url: r.get(4)?,
            })
        },
    )?
    .or_404()
}

/// Your show, with its counts, else 404.
fn show(conn: &Connection, uid: i64, sid: i64) -> Result<Value, Abort> {
    podcasts::show(conn, uid, sid)?.or_404()
}

fn created(value: &Value) -> Response {
    reply_json(StatusCode::CREATED, value)
}

/// Drop an episode's downloaded audio, if any.
fn delete_file(s: &Session, ep: &Episode) {
    if let Some(rel) = &ep.file_path {
        let _ = std::fs::remove_file(s.app.config.music_dir.join(rel));
    }
}

/// Follow a feed or channel (a show), or add one video (loose, or filed into the show its
/// channel is linked to).
pub async fn add(s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let url = text_field(&json_body(&headers, &body)?, "url").unwrap_or_default();
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(Abort::says(
            StatusCode::BAD_REQUEST,
            "Paste a full link starting with https://",
        ));
    }
    let kind = feeds::detect_source(&url);
    let (meta, mut eps) = match feeds::parse_feed(&url, kind).await {
        Ok(found) => found,
        Err(FeedError::Refused(why)) => return Err(Abort::says(StatusCode::BAD_REQUEST, why)),
        Err(FeedError::Unreadable(why)) => {
            eprintln!("feed add failed for {url}: {why}");
            return Err(Abort::says(StatusCode::BAD_REQUEST, NOT_A_FEED));
        }
    };
    let uid = s.user.id;
    let Some(meta) = meta else {
        if eps.is_empty() {
            return Err(Abort::says(
                StatusCode::BAD_REQUEST,
                "There's nothing to add from that link.",
            ));
        }
        for m in &mut eps {
            m.source_url = youtube::canonical_watch_url(&m.source_url);
        }
        let target: Option<i64> = match &eps[0].channel_id {
            Some(ch) => one(
                &s.db,
                "SELECT id FROM shows WHERE user_id = ?1 AND channel_id = ?2 ORDER BY id LIMIT 1",
                params![uid, ch],
                |r| r.get(0),
            )?,
            None => None,
        };
        let added = podcasts::upsert_episodes(&s.db, uid, target, &eps)?;
        return Ok(match target {
            Some(sid) => created(&json!({"assigned": show(&s.db, uid, sid)?, "added": added})),
            None => created(&json!({"loose": true, "added": added})),
        });
    };
    let existing: Option<i64> = one(
        &s.db,
        "SELECT id FROM shows WHERE user_id = ?1 AND source_url = ?2 ORDER BY id LIMIT 1",
        params![uid, url],
        |r| r.get(0),
    )?;
    let sid = match existing {
        Some(sid) => sid,
        None => {
            s.db.execute(
                "INSERT INTO shows (user_id, title, source_type, source_url, description, has_image) VALUES (?1, ?2, ?3, ?4, ?5, 0)",
                params![uid, meta.title, kind, url, meta.description],
            )?;
            s.db.last_insert_rowid()
        }
    };
    if existing.is_none() && podcasts::download_show_image(&meta.image_url, &s.app.config.cover_dir(), sid).await {
        s.db.execute("UPDATE shows SET has_image = 1 WHERE id = ?1", [sid])?;
    }
    let added = podcasts::upsert_episodes(&s.db, uid, Some(sid), &eps)?;
    s.db.execute(
        "UPDATE shows SET last_refreshed_at = ?1 WHERE id = ?2",
        params![db_stamp(now()), sid],
    )?;
    let mut out = show(&s.db, uid, sid)?;
    out["added"] = json!(added);
    out["created"] = json!(existing.is_none());
    Ok(created(&out))
}

/// An empty show to file loose episodes into, like making a tape. No feed, so it can't be
/// refreshed until an episode filed into it links a channel.
pub async fn create_show(s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let name = text_field(&json_body(&headers, &body)?, "name").unwrap_or_default();
    if name.is_empty() {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Give the show a name."));
    }
    let taken = one(
        &s.db,
        "SELECT id FROM shows WHERE user_id = ?1 AND lower(title) = ?2 LIMIT 1",
        params![s.user.id, name.to_lowercase()],
        |r| r.get::<_, i64>(0),
    )?;
    if taken.is_some() {
        return Err(Abort::says(StatusCode::CONFLICT, "That name's taken."));
    }
    s.db.execute(
        "INSERT INTO shows (user_id, title, source_type, source_url, has_image) VALUES (?1, ?2, 'manual', '', 0)",
        params![s.user.id, name],
    )?;
    Ok(created(&show(&s.db, s.user.id, s.db.last_insert_rowid())?))
}

pub async fn shows(s: Session) -> Result<Response, Abort> {
    let (loose, unplayed) = one(
        &s.db,
        "SELECT count(*), count(*) FILTER (WHERE played = 0) FROM episodes WHERE user_id = ?1 AND show_id IS NULL",
        [s.user.id],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
    )?
    .unwrap_or_default();
    Ok(ok_json(&json!({
        "shows": podcasts::shows(&s.db, s.user.id, "ORDER BY s.title", &[])?,
        "loose_count": loose,
        "loose_unplayed": unplayed,
    })))
}

pub async fn show_episodes(Id(sid): Id, s: Session) -> Result<Response, Abort> {
    let found = show(&s.db, s.user.id, sid)?;
    Ok(ok_json(
        &json!({"show": found, "episodes": podcasts::listed(&s.db, s.user.id, Some(sid))?}),
    ))
}

pub async fn loose_episodes(s: Session) -> Result<Response, Abort> {
    Ok(ok_json(&json!({"episodes": podcasts::listed(&s.db, s.user.id, None)?})))
}

pub async fn refresh(Id(sid): Id, s: Session) -> Result<Response, Abort> {
    show(&s.db, s.user.id, sid)?;
    match podcasts::refresh_show(&s.app.pool, sid).await {
        Ok(added) => Ok(ok_json(&json!({"added": added}))),
        Err(_) => Err(Abort::says(
            StatusCode::BAD_REQUEST,
            "Couldn't check for new episodes. Try again later.",
        )),
    }
}

/// A show, its episodes (files and jobs too), its folder and its cover.
pub async fn delete_show(Id(sid): Id, s: Session) -> Result<Response, Abort> {
    show(&s.db, s.user.id, sid)?;
    let files: Vec<Option<String>> = crate::db::rows(
        &s.db,
        "SELECT file_path FROM episodes WHERE user_id = ?1 AND show_id = ?2",
        [s.user.id, sid],
        |r| r.get(0),
    )?;
    for rel in files.iter().flatten() {
        let _ = std::fs::remove_file(s.app.config.music_dir.join(rel));
    }
    s.db.execute(
        "DELETE FROM download_jobs WHERE episode_id IN (SELECT id FROM episodes WHERE user_id = ?1 AND show_id = ?2)",
        [s.user.id, sid],
    )?;
    s.db.execute(
        "DELETE FROM episodes WHERE user_id = ?1 AND show_id = ?2",
        [s.user.id, sid],
    )?;
    let _ = std::fs::remove_dir_all(s.app.config.podcast_dir.join(sid.to_string()));
    let _ = std::fs::remove_file(s.app.config.cover_dir().join("shows").join(format!("{sid}.jpg")));
    s.db.execute("DELETE FROM shows WHERE id = ?1", [sid])?;
    Ok(no_content())
}

fn episode_json(s: &Session, eid: i64) -> Result<Value, Abort> {
    podcasts::get(&s.db, s.user.id, eid)?.or_404()
}

/// Ready to play, or the download fetching it (one already under way, else a new one).
pub async fn play(Id(eid): Id, s: Session) -> Result<Response, Abort> {
    let ep = episode(&s.db, s.user.id, eid)?;
    let on_disk = ep
        .file_path
        .as_ref()
        .is_some_and(|rel| s.app.config.music_dir.join(rel).exists());
    if ep.status == "ready" && on_disk {
        return Ok(ok_json(&json!({"ready": true, "episode": episode_json(&s, eid)?})));
    }
    let running: Option<i64> = one(
        &s.db,
        "SELECT id FROM download_jobs WHERE episode_id = ?1 AND status IN ('queued', 'running') ORDER BY id LIMIT 1",
        [eid],
        |r| r.get(0),
    )?;
    let job_id = match running {
        Some(id) => id,
        None => {
            let id = crate::jobs::add(
                &s.db,
                &crate::jobs::NewJob {
                    user_id: s.user.id,
                    url: &ep.source_url,
                    kind: "podcast",
                    episode_id: Some(eid),
                    ..Default::default()
                },
            )?;
            let _ = s.app.jobs.send(id);
            id
        }
    };
    Ok(ok_json(
        &json!({"ready": false, "job_id": job_id, "episode": episode_json(&s, eid)?}),
    ))
}

/// Where you are in an episode, and whether it's played. POST too, for the closing beacon.
pub async fn progress(Id(eid): Id, s: Session, body: Bytes) -> Result<Response, Abort> {
    episode(&s.db, s.user.id, eid)?;
    let data = loose_json(&body);
    if let Some(position) = data.get("position") {
        let position = if truthy(position) {
            value(position)
        } else {
            rusqlite::types::Value::Integer(0)
        };
        s.db.execute(
            "UPDATE episodes SET position_s = ?1 WHERE id = ?2",
            params![position, eid],
        )?;
    }
    if let Some(played) = data.get("played") {
        s.db.execute(
            "UPDATE episodes SET played = ?1 WHERE id = ?2",
            params![truthy(played), eid],
        )?;
    }
    Ok(no_content())
}

pub async fn set_played(Id(eid): Id, s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    episode(&s.db, s.user.id, eid)?;
    let played = json_body(&headers, &body)?.get("played").is_none_or(truthy);
    s.db.execute("UPDATE episodes SET played = ?1 WHERE id = ?2", params![played, eid])?;
    Ok(ok_json(&json!({"played": played})))
}

/// File a loose episode into a show: one of yours (show_id) or a new one (new_show_name). A
/// YouTube episode links the show to its channel, so the channel's next videos file there.
pub async fn assign(Id(eid): Id, s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let ep = episode(&s.db, s.user.id, eid)?;
    let data = json_body(&headers, &body)?;
    let channel_url = ep
        .channel_id
        .as_ref()
        .map(|c| format!("https://www.youtube.com/channel/{c}"));
    let sid = match data.get("show_id").filter(|v| !v.is_null()) {
        Some(sid) => one(
            &s.db,
            "SELECT id FROM shows WHERE id = ?1 AND user_id = ?2",
            params![value(sid), s.user.id],
            |r| r.get(0),
        )?
        .or_404()?,
        None => {
            let name = text_field(&data, "new_show_name").unwrap_or_default();
            if name.is_empty() {
                return Err(Abort::says(
                    StatusCode::BAD_REQUEST,
                    "Choose a show, or name a new one.",
                ));
            }
            s.db.execute(
                "INSERT INTO shows (user_id, title, source_type, source_url, has_image) VALUES (?1, ?2, 'youtube', ?3, 0)",
                params![s.user.id, name, channel_url.clone().unwrap_or_default()],
            )?;
            s.db.last_insert_rowid()
        }
    };
    s.db.execute("UPDATE episodes SET show_id = ?1 WHERE id = ?2", [sid, eid])?;
    if let (Some(channel), Some(url)) = (&ep.channel_id, &channel_url) {
        s.db.execute(
            "UPDATE shows SET source_url = CASE WHEN source_url = '' AND (channel_id IS NULL OR channel_id = '') THEN ?2 ELSE source_url END, \
             channel_id = CASE WHEN channel_id IS NULL OR channel_id = '' THEN ?1 ELSE channel_id END WHERE id = ?3",
            params![channel, url, sid],
        )?;
    }
    Ok(ok_json(&json!({"show": show(&s.db, s.user.id, sid)?})))
}

/// Drop the downloaded audio but keep the episode, to download again later.
pub async fn remove_download(Id(eid): Id, s: Session) -> Result<Response, Abort> {
    let ep = episode(&s.db, s.user.id, eid)?;
    delete_file(&s, &ep);
    s.db.execute(
        "UPDATE episodes SET file_path = NULL, status = 'new' WHERE id = ?1",
        [eid],
    )?;
    Ok(ok_json(&json!({"status": "new"})))
}

/// Hide an episode of a followed show: its download goes, its row stays so a refresh doesn't
/// add it again. Undone by unhide.
pub async fn hide(Id(eid): Id, s: Session) -> Result<Response, Abort> {
    let ep = episode(&s.db, s.user.id, eid)?;
    delete_file(&s, &ep);
    s.db.execute(
        "UPDATE episodes SET file_path = NULL, status = CASE WHEN status = 'ready' THEN 'new' ELSE status END, hidden_at = ?1 WHERE id = ?2",
        params![db_stamp(now()), eid],
    )?;
    Ok(ok_json(&json!({"hidden": true})))
}

pub async fn unhide(Id(eid): Id, s: Session) -> Result<Response, Abort> {
    episode(&s.db, s.user.id, eid)?;
    s.db.execute("UPDATE episodes SET hidden_at = NULL WHERE id = ?1", [eid])?;
    Ok(ok_json(&episode_json(&s, eid)?))
}

/// An episode, its file and its jobs, gone. A followed show's next refresh adds it back.
pub async fn delete_episode(Id(eid): Id, s: Session) -> Result<Response, Abort> {
    let ep = episode(&s.db, s.user.id, eid)?;
    delete_file(&s, &ep);
    s.db.execute("DELETE FROM download_jobs WHERE episode_id = ?1", [eid])?;
    s.db.execute("DELETE FROM episodes WHERE id = ?1", [eid])?;
    Ok(no_content())
}

fn audio_type(rel: &str) -> &'static str {
    match std::path::Path::new(rel)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .as_deref()
    {
        Some("m4a" | "aac") => "audio/mp4",
        Some("ogg" | "opus") => "audio/ogg",
        Some("wav") => "audio/wav",
        _ => "audio/mpeg",
    }
}

pub async fn stream(Id(eid): Id, s: Session, headers: HeaderMap) -> Result<Response, Abort> {
    let rel = episode(&s.db, s.user.id, eid)?.file_path.or_404()?;
    audio(&s.app, &rel, audio_type(&rel), &headers)
}

fn show_cover_file(s: &Session, sid: i64, headers: &HeaderMap) -> Result<Response, Abort> {
    cached_jpeg(
        &s.app.config.cover_dir().join("shows").join(format!("{sid}.jpg")),
        headers,
    )
}

pub async fn show_cover(Id(sid): Id, s: Session, headers: HeaderMap) -> Result<Response, Abort> {
    show(&s.db, s.user.id, sid)?;
    show_cover_file(&s, sid, &headers)
}

/// An episode's cover is its show's; loose episodes have none.
pub async fn episode_cover(Id(eid): Id, s: Session, headers: HeaderMap) -> Result<Response, Abort> {
    let sid = episode(&s.db, s.user.id, eid)?.show_id.or_404()?;
    show_cover_file(&s, sid, &headers)
}
