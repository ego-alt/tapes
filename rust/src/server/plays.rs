//! What you listen to: plays counted, where the deck was left, and songs to keep going.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::{Abort, Shared, conn, json_body, loose_json, no_content, ok_json, signed_in};
use crate::clock::{db_stamp, iso_seconds, now, parse_db};
use crate::library::{by_ids, or_zero};
use crate::radio::{Chance, pick};
use crate::{json, podcasts};

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

pub async fn record_play(State(app): State<Shared>, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    if let Some(track_id) = json_body(&headers, &body)?.get("track_id").filter(|v| truthy(v)) {
        conn.execute(
            "INSERT INTO plays (user_id, track_id) VALUES (?1, ?2)",
            params![user.id, sql(track_id)],
        )?;
    }
    Ok(no_content())
}

/// A JSON value as SQLite would be handed it by SQLAlchemy.
fn sql(v: &Value) -> rusqlite::types::Value {
    use rusqlite::types::Value as Sql;
    match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(i64::from(*b)),
        Value::Number(n) => n
            .as_i64()
            .map_or_else(|| Sql::Real(n.as_f64().unwrap_or_default()), Sql::Integer),
        Value::String(s) => Sql::Text(s.clone()),
        other => Sql::Text(other.to_string()),
    }
}

/// The deck you were last at (music or podcast): its queue, where in it, and the playhead.
pub async fn get_playstate(State(app): State<Shared>, headers: HeaderMap) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let row: Option<(String, Option<String>, Option<i64>, Option<f64>, Option<String>)> = conn
        .query_row(
            "SELECT context, queue_json, cursor, position_s, updated_at FROM playback_sessions WHERE user_id = ?1 \
             ORDER BY updated_at DESC LIMIT 1",
            [user.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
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
        let queue = podcasts::by_ids(&conn, user.id, &ids)?;
        let position = usize::try_from(index)
            .ok()
            .and_then(|i| queue.get(i))
            .map_or(json!(0), |e| e["position"].clone());
        (queue, position)
    } else {
        (by_ids(&conn, &ids)?, or_zero(position_s))
    };
    Ok(ok_json(&json!({
        "queue": queue, "index": index, "position": position, "context": context,
        "updated_at": updated_at.as_deref().and_then(parse_db).map(iso_seconds),
    })))
}

/// Keep where the deck is. POST too, for the beacon the page sends as it closes.
pub async fn save_playstate(State(app): State<Shared>, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let data = loose_json(&body);
    let context = if data.get("context").and_then(Value::as_str) == Some("podcast") {
        "podcast"
    } else {
        "music"
    };
    let field = |k: &str| data.get(k).cloned().unwrap_or(json!(0));
    conn.execute(
        "INSERT INTO playback_sessions (user_id, context, queue_json, cursor, position_s, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (user_id, context) DO UPDATE SET \
         queue_json = excluded.queue_json, cursor = excluded.cursor, position_s = excluded.position_s, \
         updated_at = excluded.updated_at",
        params![
            user.id,
            context,
            json::dumps(&data.get("queue").cloned().unwrap_or(json!([]))),
            sql(&field("index")),
            sql(&field("position")),
            db_stamp(now())
        ],
    )?;
    Ok(no_content())
}

/// Songs to follow when the queue runs out, from the last few heard.
pub async fn keep_playing(State(app): State<Shared>, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let data = json_body(&headers, &body)?;
    let ids = |k: &str| -> Vec<i64> {
        data.get(k)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_i64).take(500).collect())
            .unwrap_or_default()
    };
    let (seed, exclude) = (ids("seed"), ids("exclude"));
    let seed = &seed[seed.len().saturating_sub(5)..];
    Ok(ok_json(&json!(pick(
        &conn,
        user.id,
        seed,
        &exclude,
        15,
        &mut Chance::fresh()
    )?)))
}
