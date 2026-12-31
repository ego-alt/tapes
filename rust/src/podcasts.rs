//! Podcasts as the routes read them: shows, and episodes as the page gets them.

use rusqlite::{Connection, Row};
use serde_json::{Value, json};

use crate::clock::{iso_seconds, parse_db};
use crate::library::or_zero;

/// The columns `episode` reads, from `episodes e`.
pub const EPISODE_COLS: &str = "e.id, e.show_id, e.title, e.status, e.duration_s, e.position_s, e.played, \
     e.published_at, e.source_url, e.source_type";

/// An episode as the page gets it (Episode.to_dict), from a row of EPISODE_COLS.
pub fn episode(r: &Row) -> rusqlite::Result<Value> {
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
    }))
}

/// Your shows, as search lists them.
pub fn show_rows(conn: &Connection, uid: i64) -> rusqlite::Result<Vec<Value>> {
    let mut stmt = conn.prepare("SELECT id, title, has_image, source_type FROM shows WHERE user_id = ?1")?;
    stmt.query_map([uid], |r| {
        Ok(json!({"id": r.get::<_, i64>(0)?, "title": r.get::<_, String>(1)?,
                  "has_image": r.get::<_, Option<bool>>(2)?.unwrap_or(false), "source_type": r.get::<_, String>(3)?}))
    })?
    .collect()
}

/// Your episodes not hidden from their shows, each with its show's title.
pub fn visible_episodes(conn: &Connection, uid: i64) -> rusqlite::Result<Vec<Value>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {EPISODE_COLS}, s.title FROM episodes e LEFT OUTER JOIN shows s ON e.show_id = s.id \
         WHERE e.id IN (SELECT id FROM episodes WHERE user_id = ?1 AND hidden_at IS NULL)"
    ))?;
    stmt.query_map([uid], |r| {
        let mut e = episode(r)?;
        e["show"] = json!(r.get::<_, Option<String>>(10)?.unwrap_or_default());
        Ok(e)
    })?
    .collect()
}

/// Your episodes with these ids, in this order, each with its show's title; gone ones dropped.
pub fn by_ids(conn: &Connection, uid: i64, ids: &[i64]) -> rusqlite::Result<Vec<Value>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    let mut stmt = conn.prepare(&format!(
        "SELECT {EPISODE_COLS}, s.title FROM episodes e LEFT OUTER JOIN shows s ON s.id = e.show_id AND s.user_id = ?1 \
         WHERE e.id IN ({list}) AND e.user_id = ?1"
    ))?;
    let found: Vec<Value> = stmt
        .query_map([uid], |r| {
            let mut e = episode(r)?;
            e["show"] = json!(r.get::<_, Option<String>>(10)?.unwrap_or_default());
            Ok(e)
        })?
        .collect::<Result<_, _>>()?;
    Ok(ids
        .iter()
        .filter_map(|i| found.iter().find(|e| e["id"].as_i64() == Some(*i)).cloned())
        .collect())
}
