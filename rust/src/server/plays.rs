//! What you listen to: plays counted, where the deck was left, and songs to keep going.

use axum::body::Bytes;
use axum::http::HeaderMap;
use axum::response::Response;
use rusqlite::params;
use serde_json::{Value, json};

use super::{Abort, Session, int_list, json_body, loose_json, no_content, ok_json, truthy};
use crate::clock::{db_stamp, iso_seconds, now, parse_db};
use crate::db::{one, value};
use crate::library::{by_ids, or_zero};
use crate::radio::{Chance, pick};
use crate::{json, podcasts};

pub async fn record_play(s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    if let Some(track_id) = json_body(&headers, &body)?.get("track_id").filter(|v| truthy(v)) {
        s.db.execute(
            "INSERT INTO plays (user_id, track_id) VALUES (?1, ?2)",
            params![s.user.id, value(track_id)],
        )?;
    }
    Ok(no_content())
}

/// The deck you were last at (music or podcast): its queue, where in it, and the playhead.
pub async fn get_playstate(s: Session) -> Result<Response, Abort> {
    let row = one(
        &s.db,
        "SELECT context, queue_json, cursor, position_s, updated_at FROM playback_sessions WHERE user_id = ?1 \
         ORDER BY updated_at DESC LIMIT 1",
        [s.user.id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<f64>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        },
    )?;
    let Some((context, queue_json, cursor, position_s, updated_at)) = row else {
        return Ok(ok_json(&json!({"queue": [], "index": 0, "position": 0})));
    };
    let ids: Vec<i64> = serde_json::from_str::<Vec<Value>>(queue_json.as_deref().unwrap_or("[]"))
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_i64)
        .collect();
    let index = cursor.unwrap_or(0);
    let (queue, position) = if context == "podcast" {
        let queue = podcasts::by_ids(&s.db, s.user.id, &ids)?;
        let position = usize::try_from(index)
            .ok()
            .and_then(|i| queue.get(i))
            .map_or(json!(0), |e| e["position"].clone());
        (queue, position)
    } else {
        (by_ids(&s.db, &ids)?, or_zero(position_s))
    };
    Ok(ok_json(&json!({
        "queue": queue, "index": index, "position": position, "context": context,
        "updated_at": updated_at.as_deref().and_then(parse_db).map(iso_seconds),
    })))
}

/// Keep where the deck is. POST too, for the beacon the page sends as it closes.
pub async fn save_playstate(s: Session, body: Bytes) -> Result<Response, Abort> {
    let data = loose_json(&body);
    let context = if data.get("context").and_then(Value::as_str) == Some("podcast") {
        "podcast"
    } else {
        "music"
    };
    let field = |k: &str| data.get(k).cloned().unwrap_or(json!(0));
    s.db.execute(
        "INSERT INTO playback_sessions (user_id, context, queue_json, cursor, position_s, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (user_id, context) DO UPDATE SET \
         queue_json = excluded.queue_json, cursor = excluded.cursor, position_s = excluded.position_s, \
         updated_at = excluded.updated_at",
        params![
            s.user.id,
            context,
            json::dumps(&data.get("queue").cloned().unwrap_or(json!([]))),
            value(&field("index")),
            value(&field("position")),
            db_stamp(now())
        ],
    )?;
    Ok(no_content())
}

/// Songs to follow when the queue runs out, from the last few heard.
pub async fn keep_playing(s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let data = json_body(&headers, &body)?;
    let take = |k: &str| int_list(&data, k).into_iter().take(500).collect::<Vec<_>>();
    let (seed, exclude) = (take("seed"), take("exclude"));
    let seed = &seed[seed.len().saturating_sub(5)..];
    Ok(ok_json(&pick(
        &s.db,
        s.user.id,
        seed,
        &exclude,
        15,
        &mut Chance::fresh(),
    )?))
}
