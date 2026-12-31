//! The library's reads: the shelf, a list's songs, albums and artists, search, what you
//! played, and the shelf's "Because you played".

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{NaiveDate, TimeZone, Utc};
use serde_json::{Value, json};

use super::{Abort, Shared, conn, ok_json, signed_in};
use crate::clock::{db_stamp, parse_db};
use crate::library::{self, LIVE, SINGLE, SORTS, by_ids, sorted, tracks};
use crate::{radio, search, text};

pub type Args = Query<HashMap<String, String>>;

/// A query argument as Flask's `request.args.get(name, type=int)` reads it.
pub fn int_arg(args: &HashMap<String, String>, name: &str) -> Option<i64> {
    args.get(name).and_then(|v| v.trim().parse().ok())
}

/// An id from the address, as Flask's `<int:…>` takes it (digits only), else 404.
pub fn id(raw: &str) -> Result<i64, Abort> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Abort::new(StatusCode::NOT_FOUND));
    }
    raw.parse().map_err(|_| Abort::new(StatusCode::NOT_FOUND))
}

pub async fn shelf(State(app): State<Shared>, headers: HeaderMap) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    Ok(ok_json(&json!(library::shelf(&conn, user.id)?)))
}

pub async fn list_tracks(
    State(app): State<Shared>,
    Path(key): Path<String>,
    Query(args): Args,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let sort = args
        .get("sort")
        .map(String::as_str)
        .filter(|s| SORTS.contains(s))
        .unwrap_or("default");
    let limit = int_arg(&args, "limit").filter(|n| *n != 0).map(|n| n.max(1));
    let found = match key.as_str() {
        "all" => sorted(&conn, "1", sort, user.id, limit)?,
        "singles" => sorted(&conn, SINGLE, sort, user.id, limit)?,
        other => {
            let pid: i64 = other.parse().map_err(|_| anyhow::anyhow!("not a tape: {other}"))?;
            let mine: Option<i64> = rusqlite::OptionalExtension::optional(conn.query_row(
                "SELECT id FROM playlists WHERE id = ?1 AND user_id = ?2 AND deleted_at IS NULL",
                [pid, user.id],
                |r| r.get(0),
            ))?;
            mine.ok_or(Abort::new(StatusCode::NOT_FOUND))?;
            let cap = limit.map(|n| format!(" LIMIT {n}")).unwrap_or_default();
            tracks(
                &conn,
                &format!(
                    "JOIN playlist_tracks pt ON pt.track_id = t.id WHERE {LIVE} AND pt.playlist_id = ?1 ORDER BY pt.position{cap}"
                ),
                &[&pid],
            )?
        }
    };
    Ok(ok_json(&json!(found)))
}

pub async fn albums(State(app): State<Shared>, headers: HeaderMap) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    signed_in(&app, &headers, &conn)?;
    Ok(ok_json(&json!(library::album_rows(&conn)?)))
}

pub async fn artists(State(app): State<Shared>, headers: HeaderMap) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    signed_in(&app, &headers, &conn)?;
    Ok(ok_json(&json!(library::artist_rows(&conn)?)))
}

pub async fn album_tracks(State(app): State<Shared>, Query(args): Args, headers: HeaderMap) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    signed_in(&app, &headers, &conn)?;
    let album = args.get("album").cloned().unwrap_or_default();
    let found = tracks(
        &conn,
        &format!("WHERE {LIVE} AND t.album = ?1 ORDER BY t.track_no, t.title"),
        &[&album],
    )?;
    Ok(ok_json(&json!(found)))
}

pub async fn artist_tracks(
    State(app): State<Shared>,
    Query(args): Args,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    signed_in(&app, &headers, &conn)?;
    let artist = args.get("artist").cloned().unwrap_or_default();
    let found = tracks(
        &conn,
        &format!("WHERE {LIVE} AND t.artist = ?1 ORDER BY t.album, t.track_no, t.title"),
        &[&artist],
    )?;
    Ok(ok_json(&json!(found)))
}

/// The name a rename will use: snapped onto an existing spelling, the old one aside.
pub fn resolve_artist(conn: &rusqlite::Connection, old: &str, new: &str) -> rusqlite::Result<String> {
    let others: Vec<String> = library::distinct_artists(conn)?
        .into_iter()
        .filter(|a| a != old)
        .collect();
    Ok(text::reconcile_artist(new, &others))
}

fn count_artist(conn: &rusqlite::Connection, name: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        &format!("SELECT count(*) FROM tracks t WHERE {LIVE} AND t.artist = ?1"),
        [name],
        |r| r.get(0),
    )
}

/// What a rename would do, so the page can ask before merging two artists.
pub async fn rename_preview(
    State(app): State<Shared>,
    Query(args): Args,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    signed_in(&app, &headers, &conn)?;
    let old = args.get("old").map(|s| s.trim()).unwrap_or_default();
    let new = args.get("new").map(|s| s.trim()).unwrap_or_default();
    if old.is_empty() || new.is_empty() {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Type the artist's new name."));
    }
    let name = resolve_artist(&conn, old, new)?;
    let merges = if name != old { count_artist(&conn, &name)? } else { 0 };
    Ok(ok_json(
        &json!({"name": name, "tracks": count_artist(&conn, old)?, "merges_into": merges}),
    ))
}

const MAX_SEARCH_RESULTS: i64 = 100;

/// Songs matching every word of `q`, best first, or by `sort` (added, played, most), when
/// `q` may be empty. For programmatic clients (the MCP server).
pub async fn search_tracks(
    State(app): State<Shared>,
    Query(args): Args,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let q = args.get("q").map(|s| s.trim()).unwrap_or_default();
    let sort = args
        .get("sort")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("default");
    if !SORTS.contains(&sort) {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Sort by added, played or most."));
    }
    if q.is_empty() && sort == "default" {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Say what to search for."));
    }
    let limit = int_arg(&args, "limit")
        .filter(|n| *n != 0)
        .unwrap_or(25)
        .clamp(1, MAX_SEARCH_RESULTS);
    if sort == "default" {
        let ids = search::song_ids(&conn, q)?;
        return Ok(ok_json(&json!(by_ids(&conn, &ids[..ids.len().min(limit as usize)])?)));
    }
    let filter = if q.is_empty() {
        "1".to_string()
    } else {
        let ids = search::song_ids(&conn, q)?;
        format!(
            "t.id IN ({})",
            ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
        )
    };
    Ok(ok_json(&json!(sorted(&conn, &filter, sort, user.id, Some(limit))?)))
}

pub async fn search_library(
    State(app): State<Shared>,
    Query(args): Args,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let kind = args.get("kind").map(String::as_str).filter(|k| !k.is_empty());
    if kind.is_some_and(|k| !search::KINDS.contains(&k)) {
        return Err(Abort::says(
            StatusCode::BAD_REQUEST,
            "Search songs, albums, artists, shows or episodes.",
        ));
    }
    let offset = int_arg(&args, "offset").unwrap_or(0).max(0) as usize;
    let q = args.get("q").cloned().unwrap_or_default();
    Ok(ok_json(&search::search(&conn, &q, user.id, kind, offset)?))
}

/// `from` and `to` (ISO dates, both inclusive, days in `tz`, else UTC) as stored moments.
fn date_range(args: &HashMap<String, String>) -> Result<(String, String), Abort> {
    let day = |name: &str| {
        args.get(name)
            .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
    };
    let (Some(start), Some(end)) = (day("from"), day("to")) else {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Give from and to as YYYY-MM-DD."));
    };
    if end < start {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "The end is before the start."));
    }
    let zone: chrono_tz::Tz = match args.get("tz").filter(|z| !z.is_empty()) {
        Some(z) => z
            .parse()
            .map_err(|_| Abort::says(StatusCode::BAD_REQUEST, "Unknown time zone."))?,
        None => chrono_tz::UTC,
    };
    let at = |d: NaiveDate| -> Result<String, Abort> {
        let local = zone
            .from_local_datetime(&d.and_hms_opt(0, 0, 0).expect("midnight"))
            .earliest();
        Ok(db_stamp(
            local.ok_or(Abort::new(StatusCode::BAD_REQUEST))?.with_timezone(&Utc),
        ))
    };
    Ok((at(start)?, at(end + chrono::Duration::days(1))?))
}

/// What you listened to between `from` and `to`: plays, time, and your top songs, artists
/// and albums. For the MCP server; songs since deleted don't count.
pub async fn plays_summary(
    State(app): State<Shared>,
    Query(args): Args,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let (start, end) = date_range(&args)?;
    let limit = int_arg(&args, "limit").filter(|n| *n != 0).unwrap_or(20).clamp(1, 100) as usize;
    let mut stmt = conn.prepare(
        "SELECT track_id, count(*), max(played_at) FROM plays WHERE user_id = ?1 AND played_at >= ?2 AND played_at < ?3 \
         GROUP BY track_id",
    )?;
    let rows: Vec<(i64, i64, String)> = stmt
        .query_map(rusqlite::params![user.id, start, end], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    let ids: Vec<i64> = rows.iter().map(|r| r.0).collect();
    let songs = by_ids(&conn, &ids)?;
    let by_id: HashMap<i64, Value> = songs
        .into_iter()
        .map(|t| (t["id"].as_i64().unwrap_or_default(), t))
        .collect();
    let mut rows: Vec<(i64, i64, f64)> = rows
        .into_iter()
        .filter(|r| by_id.contains_key(&r.0))
        .map(|(id, n, last)| (id, n, parse_db(&last).map_or(0.0, |t| t.timestamp_micros() as f64)))
        .collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.total_cmp(&a.2)));
    let mut artists: Vec<(String, i64, i64)> = Vec::new();
    let mut albums: Vec<(String, String, i64)> = Vec::new();
    let mut minutes = 0.0;
    for (id, n, _) in &rows {
        let t = &by_id[id];
        let (artist, album) = (t["artist"].as_str().unwrap_or(""), t["album"].as_str().unwrap_or(""));
        minutes += *n as f64 * t["duration"].as_f64().unwrap_or(0.0);
        if !artist.is_empty() {
            match artists.iter_mut().find(|a| a.0 == artist) {
                Some(a) => {
                    a.1 += n;
                    a.2 += 1;
                }
                None => artists.push((artist.to_string(), *n, 1)),
            }
        }
        if !album.is_empty() {
            match albums.iter_mut().find(|b| b.0 == album && b.1 == artist) {
                Some(b) => b.2 += n,
                None => albums.push((album.to_string(), artist.to_string(), *n)),
            }
        }
    }
    artists.sort_by_key(|a| std::cmp::Reverse(a.1));
    albums.sort_by_key(|b| std::cmp::Reverse(b.2));
    Ok(ok_json(&json!({
        "plays": rows.iter().map(|r| r.1).sum::<i64>(),
        "songs": rows.len(),
        "minutes": (minutes / 60.0).round_ties_even() as i64,
        "tracks": rows.iter().take(limit).map(|(id, n, _)| {
            let mut t = by_id[id].clone();
            t["plays"] = json!(n);
            t
        }).collect::<Vec<_>>(),
        "artists": artists.iter().take(limit).map(|(name, plays, songs)| json!({"name": name, "plays": plays, "songs": songs})).collect::<Vec<_>>(),
        "albums": albums.iter().take(limit).map(|(album, artist, plays)| json!({"album": album, "artist": artist, "plays": plays})).collect::<Vec<_>>(),
    })))
}

/// The shelf's "Because you played" rows.
pub async fn because(State(app): State<Shared>, headers: HeaderMap) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let rows: Vec<Value> = radio::because(&conn, user.id, 8)?
        .into_iter()
        .map(|(seed, tracks)| json!({"seed": seed, "tracks": tracks}))
        .collect();
    Ok(ok_json(&json!(rows)))
}
