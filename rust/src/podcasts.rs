//! Podcasts: shows and their episodes as the routes read them, episodes catalogued from a
//! feed, followed shows kept current, and where an episode's audio is kept. Adding and
//! refreshing only catalogue metadata; the audio downloads when an episode is first played.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, Row, ToSql, params};
use serde_json::{Value, json};

use crate::clock::{db_stamp, iso_seconds, now, parse_db};
use crate::db::{Pool, id_list, in_order, one, rows, tuple};
use crate::feeds::{self, EpisodeMeta, FeedError};
use crate::library::or_zero;
use crate::{images, net};

const EPISODE_COLS: &str = "e.id, e.show_id, e.title, e.status, e.duration_s, e.position_s, e.played, \
     e.published_at, e.source_url, e.source_type, coalesce(s.title, ''), e.file_path";

/// An episode's file never changes once it's down, so its link's version doesn't either.
pub const EPISODE_VERSION: &str = "1";

/// An episode as the page gets it (Episode.to_dict, with its show's title).
fn episode(r: &Row) -> rusqlite::Result<Value> {
    let published: Option<String> = r.get(7)?;
    Ok(json!({
        "id": r.get::<_, i64>(0)?,
        "kind": "episode",
        "show_id": r.get::<_, Option<i64>>(1)?,
        "title": r.get::<_, String>(2)?,
        "status": r.get::<_, String>(3)?,
        "duration": or_zero(r.get(4)?),
        "position": or_zero(r.get(5)?),
        "played": r.get::<_, Option<bool>>(6)?.unwrap_or(false),
        "published_at": published.as_deref().and_then(parse_db).map(iso_seconds),
        "source_url": r.get::<_, Option<String>>(8)?.unwrap_or_default(),
        "source_type": r.get::<_, String>(9)?,
        "has_cover": true,
        "show": r.get::<_, String>(10)?,
        "src": r.get::<_, Option<String>>(11)?.map(|rel| crate::links::music(&rel, EPISODE_VERSION)),
    }))
}

/// Episodes matching `rest` (SQL over `e`, and `s` its show), as the page gets them.
pub fn episodes(conn: &Connection, rest: &str, params: &[&dyn ToSql]) -> rusqlite::Result<Vec<Value>> {
    rows(
        conn,
        &format!("SELECT {EPISODE_COLS} FROM episodes e LEFT OUTER JOIN shows s ON s.id = e.show_id {rest}"),
        params,
        episode,
    )
}

/// Your episodes not hidden from their shows.
pub fn visible(conn: &Connection, uid: i64) -> rusqlite::Result<Vec<Value>> {
    episodes(conn, "WHERE e.user_id = ?1 AND e.hidden_at IS NULL", &[&uid])
}

/// Your episodes with these ids, in this order, gone ones left out.
pub fn by_ids(conn: &Connection, uid: i64, ids: &[i64]) -> rusqlite::Result<Vec<Value>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(in_order(ids, episodes(conn, &format!("WHERE e.user_id = ?1 AND e.id IN ({})", id_list(ids)), &[&uid])?))
}

/// One show's episodes (or the loose ones'), newest first by date. YouTube's have none, so
/// they keep the order YouTube gave (id ascending).
pub fn listed(conn: &Connection, uid: i64, show_id: Option<i64>) -> rusqlite::Result<Vec<Value>> {
    episodes(
        conn,
        "WHERE e.user_id = ?1 AND e.hidden_at IS NULL AND e.show_id IS ?2 \
         ORDER BY e.published_at IS NULL, e.published_at DESC, e.id",
        &[&uid, &show_id],
    )
}

/// One of your episodes, if it is yours.
pub fn get(conn: &Connection, uid: i64, eid: i64) -> rusqlite::Result<Option<Value>> {
    Ok(episodes(conn, "WHERE e.user_id = ?1 AND e.id = ?2", &[&uid, &eid])?.pop())
}

/// Your shows, with their counts: `rest` (SQL over `s`) filters and orders them.
pub fn shows(conn: &Connection, uid: i64, rest: &str, params: &[&dyn ToSql]) -> rusqlite::Result<Vec<Value>> {
    let counted =
        "SELECT count(*) FROM episodes e WHERE e.user_id = s.user_id AND e.hidden_at IS NULL AND e.show_id = s.id";
    let mut all: Vec<&dyn ToSql> = vec![&uid];
    all.extend_from_slice(params);
    rows(
        conn,
        &format!(
            "SELECT s.id, s.title, s.source_type, s.has_image, s.source_url, ({counted}), ({counted} AND e.played = 0) \
             FROM shows s WHERE s.user_id = ?1 {rest}"
        ),
        all.as_slice(),
        |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?, "title": r.get::<_, String>(1)?, "source_type": r.get::<_, String>(2)?,
                "has_image": r.get::<_, Option<bool>>(3)?.unwrap_or(false), "count": r.get::<_, i64>(5)?,
                "unplayed": r.get::<_, i64>(6)?, "refreshable": !r.get::<_, String>(4)?.is_empty(),
            }))
        },
    )
}

/// One of your shows, with its counts.
pub fn show(conn: &Connection, uid: i64, sid: i64) -> rusqlite::Result<Option<Value>> {
    Ok(shows(conn, uid, "AND s.id = ?2", &[&sid])?.pop())
}

/// Add the episodes not already in this show (or among the loose ones), by guid. How many.
pub fn upsert_episodes(
    conn: &Connection,
    uid: i64,
    show_id: Option<i64>,
    metas: &[EpisodeMeta],
) -> rusqlite::Result<usize> {
    let mut seen: std::collections::HashSet<String> =
        rows(conn, "SELECT guid FROM episodes WHERE user_id = ?1 AND show_id IS ?2", params![uid, show_id], |r| {
            r.get::<_, Option<String>>(0)
        })?
        .into_iter()
        .flatten()
        .collect();
    let mut insert = conn.prepare_cached(
        "INSERT INTO episodes (user_id, show_id, guid, title, source_url, source_type, channel_id, duration_s, \
         description, published_at, status, position_s, played) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'new', 0, 0)",
    )?;
    let mut added = 0;
    for m in metas {
        if !seen.insert(m.guid.clone()) {
            continue;
        }
        insert.execute(params![
            uid,
            show_id,
            m.guid,
            m.title,
            m.source_url,
            m.source_type,
            m.channel_id,
            m.duration_s,
            m.description,
            m.published_at.map(db_stamp)
        ])?;
        added += 1;
    }
    Ok(added)
}

/// Cache a show's cover, a 500px JPEG at covers/shows/<id>.jpg. Best effort.
pub async fn download_show_image(image_url: &str, cover_dir: &Path, show_id: i64) -> bool {
    if image_url.is_empty() {
        return false;
    }
    match net::fetch(image_url, Duration::from_secs(20), 32 * 1024 * 1024).await {
        Ok((raw, _)) => images::write_thumbnail(&raw, &cover_dir.join("shows"), &show_id.to_string()),
        Err(_) => false,
    }
}

/// Read a followed show's feed again and add its new episodes. How many were new.
pub async fn refresh_show(pool: &std::sync::Arc<Pool>, sid: i64) -> Result<usize, FeedError> {
    let (uid, url, kind): (i64, String, String) =
        one(&*pool.get()?, "SELECT user_id, source_url, source_type FROM shows WHERE id = ?1", [sid], tuple)?
            .ok_or_else(|| FeedError::Unreadable("no such show".into()))?;
    let (_, metas) = feeds::parse_feed(&url, &kind).await?;
    let db = pool.get()?;
    let added = upsert_episodes(&db, uid, Some(sid), &metas)?;
    db.execute("UPDATE shows SET last_refreshed_at = ?1 WHERE id = ?2", params![db_stamp(now()), sid])?;
    Ok(added)
}

const REFRESH_EVERY_HOURS: i64 = 6;
const REFRESH_GAP: Duration = Duration::from_secs(60);
const REFRESH_IDLE: Duration = Duration::from_secs(600);

/// Keep followed shows' episode lists current: the one checked longest ago, when due, then
/// a minute's gap so a dozen channels aren't fetched at once. A feed that fails waits its turn.
pub async fn refresh_loop(pool: std::sync::Arc<Pool>) {
    loop {
        let cutoff = db_stamp(now() - chrono::Duration::hours(REFRESH_EVERY_HOURS));
        let due = pool.get().ok().and_then(|db| {
            one(
                &db,
                "SELECT id FROM shows WHERE source_type IN ('rss', 'youtube') AND source_url != '' \
                 AND (last_refreshed_at IS NULL OR last_refreshed_at < ?1) ORDER BY last_refreshed_at LIMIT 1",
                [&cutoff],
                |r| r.get::<_, i64>(0),
            )
            .ok()
            .flatten()
        });
        if let Some(sid) = due {
            match refresh_show(&pool, sid).await {
                Ok(added) if added > 0 => eprintln!("show {sid}: {added} new episode(s)"),
                Ok(_) => {}
                Err(_) => {
                    eprintln!("refresh of show {sid} failed");
                    if let Ok(db) = pool.get() {
                        let _ = db.execute(
                            "UPDATE shows SET last_refreshed_at = ?1 WHERE id = ?2",
                            params![db_stamp(now()), sid],
                        );
                    }
                }
            }
        }
        tokio::time::sleep(if due.is_some() { REFRESH_GAP } else { REFRESH_IDLE }).await;
    }
}

/// An episode's title as a file name: word characters, dashes and spaces (as underscores).
fn slug(text: &str) -> String {
    let kept: String = text.chars().filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-' || *c == ' ').collect();
    let s: String = kept.trim().replace(' ', "_").chars().take(60).collect();
    if s.is_empty() { "episode".into() } else { s }
}

/// Where an episode's audio goes: <podcasts>/<show or loose>/<id>-<title>.<ext>, the
/// extension from the enclosure's (mp3 for YouTube, whose audio is always made mp3).
pub fn episode_target(
    podcast_dir: &Path,
    eid: i64,
    show_id: Option<i64>,
    title: &str,
    source_url: &str,
    source_type: &str,
) -> PathBuf {
    let sub = show_id.map_or_else(|| "loose".to_string(), |s| s.to_string());
    let ext = if source_type == "youtube" {
        "mp3".to_string()
    } else {
        let path = reqwest::Url::parse(source_url).map(|u| u.path().to_string()).unwrap_or_default();
        Path::new(&path)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .filter(|e| ["mp3", "m4a", "aac", "ogg", "opus", "wav"].contains(&e.as_str()))
            .unwrap_or_else(|| "mp3".into())
    };
    podcast_dir.join(sub).join(format!("{eid}-{}.{ext}", slug(title)))
}
