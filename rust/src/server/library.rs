//! The library's reads: the shelf, a list's songs, albums and artists, search, what you
//! played, the shelf's "Because you played", and the shortlist your listening history points
//! at.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{NaiveDate, TimeZone, Utc};
use serde_json::{Value, json};

use super::{Abort, Found, Session, json_body, ok_json, text_field};
use crate::clock::{db_stamp, parse_db};
use crate::db::{id_list, one, rows, tuple};
use crate::library::{self, LIVE, SINGLE, SORTS, by_ids, sorted, tracks};
use crate::{linking, radio, search, text};

pub type Args = Query<HashMap<String, String>>;

/// A query argument as Flask's `request.args.get(name, type=int)` reads it.
pub fn int_arg(args: &HashMap<String, String>, name: &str) -> Option<i64> {
    args.get(name).and_then(|v| v.trim().parse().ok())
}

pub async fn shelf(s: Session) -> Result<Response, Abort> {
    Ok(ok_json(&library::shelf(&s.db, s.user.id)?))
}

pub async fn list_tracks(s: Session, Path(key): Path<String>, Query(args): Args) -> Result<Response, Abort> {
    let sort = args.get("sort").map(String::as_str).filter(|s| SORTS.contains(s)).unwrap_or("default");
    let limit = int_arg(&args, "limit").filter(|n| *n != 0).map(|n| n.max(1));
    let found = match key.as_str() {
        "all" => sorted(&s.db, "1", sort, s.user.id, limit)?,
        "singles" => sorted(&s.db, SINGLE, sort, s.user.id, limit)?,
        other => {
            let pid: i64 = other.parse().map_err(|_| anyhow::anyhow!("not a tape: {other}"))?;
            library::tape(&s.db, s.user.id, pid, false)?.or_404()?;
            let cap = limit.map(|n| format!(" LIMIT {n}")).unwrap_or_default();
            tracks(
                &s.db,
                &format!(
                    "JOIN playlist_tracks pt ON pt.track_id = t.id WHERE {LIVE} AND pt.playlist_id = ?1 ORDER BY pt.position{cap}"
                ),
                &[&pid],
            )?
        }
    };
    Ok(ok_json(&found))
}

pub async fn albums(s: Session) -> Result<Response, Abort> {
    Ok(ok_json(&library::album_rows(&s.db)?))
}

pub async fn artists(s: Session) -> Result<Response, Abort> {
    Ok(ok_json(&library::artist_rows(&s.db)?))
}

pub async fn album_tracks(s: Session, Query(args): Args) -> Result<Response, Abort> {
    let album = args.get("album").cloned().unwrap_or_default();
    let found = tracks(&s.db, &format!("WHERE {LIVE} AND t.album = ?1 ORDER BY t.track_no, t.title"), &[&album])?;
    Ok(ok_json(&found))
}

pub async fn artist_tracks(s: Session, Query(args): Args) -> Result<Response, Abort> {
    let artist = args.get("artist").cloned().unwrap_or_default();
    let found =
        tracks(&s.db, &format!("WHERE {LIVE} AND t.artist = ?1 ORDER BY t.album, t.track_no, t.title"), &[&artist])?;
    Ok(ok_json(&found))
}

/// The name a rename will use: snapped onto an existing spelling, the old one aside.
pub fn resolve_artist(conn: &rusqlite::Connection, old: &str, new: &str) -> rusqlite::Result<String> {
    let others: Vec<String> = library::distinct_artists(conn)?.into_iter().filter(|a| a != old).collect();
    Ok(text::reconcile_artist(new, &others))
}

fn count_artist(conn: &rusqlite::Connection, name: &str) -> rusqlite::Result<i64> {
    Ok(one(conn, &format!("SELECT count(*) FROM tracks t WHERE {LIVE} AND t.artist = ?1"), [name], |r| r.get(0))?
        .unwrap_or(0))
}

/// What a rename would do, so the page can ask before merging two artists.
pub async fn rename_preview(s: Session, Query(args): Args) -> Result<Response, Abort> {
    let old = args.get("old").map(|s| s.trim()).unwrap_or_default();
    let new = args.get("new").map(|s| s.trim()).unwrap_or_default();
    if old.is_empty() || new.is_empty() {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Type the artist's new name."));
    }
    let name = resolve_artist(&s.db, old, new)?;
    let merges = if name != old { count_artist(&s.db, &name)? } else { 0 };
    Ok(ok_json(&json!({"name": name, "tracks": count_artist(&s.db, old)?, "merges_into": merges})))
}

const MAX_SEARCH_RESULTS: i64 = 100;

/// Songs matching every word of `q`, best first, or by `sort` (added, played, most), when
/// `q` may be empty. For programmatic clients (the MCP server).
pub async fn search_tracks(s: Session, Query(args): Args) -> Result<Response, Abort> {
    let q = args.get("q").map(|s| s.trim()).unwrap_or_default();
    let sort = args.get("sort").map(String::as_str).filter(|s| !s.is_empty()).unwrap_or("default");
    if !SORTS.contains(&sort) {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Sort by added, played or most."));
    }
    if q.is_empty() && sort == "default" {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Say what to search for."));
    }
    let limit = int_arg(&args, "limit").filter(|n| *n != 0).unwrap_or(25).clamp(1, MAX_SEARCH_RESULTS);
    if sort == "default" {
        let ids = search::song_ids(&s.db, q)?;
        return Ok(ok_json(&by_ids(&s.db, &ids[..ids.len().min(limit as usize)])?));
    }
    let filter = if q.is_empty() {
        "1".to_string()
    } else {
        let ids = search::song_ids(&s.db, q)?;
        format!("t.id IN ({})", id_list(&ids))
    };
    Ok(ok_json(&sorted(&s.db, &filter, sort, s.user.id, Some(limit))?))
}

pub async fn search_library(s: Session, Query(args): Args) -> Result<Response, Abort> {
    let kind = args.get("kind").map(String::as_str).filter(|k| !k.is_empty());
    if kind.is_some_and(|k| !search::KINDS.contains(&k)) {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Search songs, albums, artists, shows or episodes."));
    }
    let offset = int_arg(&args, "offset").unwrap_or(0).max(0) as usize;
    let q = args.get("q").cloned().unwrap_or_default();
    Ok(ok_json(&search::search(&s.db, &q, s.user.id, kind, offset)?))
}

/// `from` and `to` (ISO dates, both inclusive, days in `tz`, else UTC) as stored moments.
fn date_range(args: &HashMap<String, String>) -> Result<(String, String), Abort> {
    let day = |name: &str| args.get(name).and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
    let (Some(start), Some(end)) = (day("from"), day("to")) else {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Give from and to as YYYY-MM-DD."));
    };
    if end < start {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "The end is before the start."));
    }
    let zone: chrono_tz::Tz = match args.get("tz").filter(|z| !z.is_empty()) {
        Some(z) => z.parse().map_err(|_| Abort::says(StatusCode::BAD_REQUEST, "Unknown time zone."))?,
        None => chrono_tz::UTC,
    };
    let at = |d: NaiveDate| -> Result<String, Abort> {
        let local = zone.from_local_datetime(&d.and_hms_opt(0, 0, 0).expect("midnight")).earliest();
        Ok(db_stamp(local.ok_or(Abort::new(StatusCode::BAD_REQUEST))?.with_timezone(&Utc)))
    };
    Ok((at(start)?, at(end + chrono::Duration::days(1))?))
}

/// What you listened to between `from` and `to`: plays, time, and your top songs, artists
/// and albums. For the MCP server; songs since deleted don't count.
pub async fn plays_summary(s: Session, Query(args): Args) -> Result<Response, Abort> {
    let (start, end) = date_range(&args)?;
    let limit = int_arg(&args, "limit").filter(|n| *n != 0).unwrap_or(20).clamp(1, 100) as usize;
    let rows: Vec<(i64, i64, String)> = rows(
        &s.db,
        "SELECT track_id, count(*), max(played_at) FROM plays WHERE user_id = ?1 AND track_id IS NOT NULL \
         AND played_at >= ?2 AND played_at < ?3 GROUP BY track_id",
        rusqlite::params![s.user.id, start, end],
        tuple,
    )?;
    let ids: Vec<i64> = rows.iter().map(|r| r.0).collect();
    let songs = by_ids(&s.db, &ids)?;
    let by_id: HashMap<i64, Value> = songs.into_iter().map(|t| (t["id"].as_i64().unwrap_or_default(), t)).collect();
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
pub async fn because(s: Session) -> Result<Response, Abort> {
    let rows: Vec<Value> = radio::because(&s.db, s.user.id, 8)?
        .into_iter()
        .map(|(seed, tracks)| json!({"seed": seed, "tracks": tracks}))
        .collect();
    Ok(ok_json(&rows))
}

/// One shortlist as the history ranks it: artist, name, plays, recordings, the first play, owned.
type Ranked = Vec<(String, String, i64, i64, String, bool)>;

/// A user's ranked history for one tab, and how much of it they own, as of a linking pass.
struct Listening {
    rows: Ranked,
    coverage: Value,
    generation: u64,
    at: Instant,
}

type ByUserTab = HashMap<(i64, &'static str), Arc<Listening>>;

static LISTENING: LazyLock<Mutex<ByUserTab>> = LazyLock::new(Default::default);

/// The ranking reads every imported play, so it's kept until plays are linked again, or an hour
/// has passed (the import runs outside the app).
fn listening(db: &rusqlite::Connection, uid: i64, tab: &'static str) -> rusqlite::Result<Arc<Listening>> {
    let generation = linking::generation();
    let fresh = |l: &&Arc<Listening>| l.generation == generation && l.at.elapsed() < Duration::from_secs(3600);
    if let Some(l) = LISTENING.lock().unwrap().get(&(uid, tab)).filter(fresh) {
        return Ok(l.clone());
    }
    let (name, extra) = if tab == "albums" { ("album", " AND coalesce(p.album, '') != ''") } else { ("title", "") };
    let rows: Ranked = rows(
        db,
        &format!(
            "SELECT coalesce(p.artist, ''), coalesce(p.{name}, ''), count(*), count(DISTINCT p.source_id), \
             min(p.played_at), sum(p.track_id IS NOT NULL) > 0 FROM plays p WHERE p.user_id = ?1 \
             AND p.source = 'spotify' AND p.kind = 'song'{extra} GROUP BY 1, 2 ORDER BY 3 DESC"
        ),
        [uid],
        tuple,
    )?;
    let (plays, owned, songs, songs_owned): (i64, i64, i64, i64) = one(
        db,
        "SELECT count(*), coalesce(sum(track_id IS NOT NULL), 0), count(DISTINCT source_id), \
         count(DISTINCT CASE WHEN track_id IS NOT NULL THEN source_id END) FROM plays \
         WHERE user_id = ?1 AND source = 'spotify' AND kind = 'song'",
        [uid],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?
    .unwrap_or((0, 0, 0, 0));
    let coverage = json!({"pct": if plays > 0 { owned * 100 / plays } else { 0 }, "songs": songs, "owned_songs": songs_owned});
    let l = Arc::new(Listening { rows, coverage, generation, at: Instant::now() });
    LISTENING.lock().unwrap().insert((uid, tab), l.clone());
    Ok(l)
}

/// The shortlist: what your imported listening history says you play, ranked, with what you
/// own marked and what you've dismissed left out. `tab` is songs or albums, `owned=0` asks
/// for only what you don't have, `limit` how many rows, `coverage=1` how much you own in all.
pub async fn shortlist(s: Session, Query(args): Args) -> Result<Response, Abort> {
    let tab = match args.get("tab").map(String::as_str).unwrap_or("songs") {
        "songs" => "songs",
        "albums" => "albums",
        _ => return Err(Abort::says(StatusCode::BAD_REQUEST, "The tab is songs or albums.")),
    };
    let unowned = args.get("owned").map(String::as_str) == Some("0");
    let limit = int_arg(&args, "limit").unwrap_or(200).clamp(1, 1000) as usize;
    let dismissed: HashSet<String> = rows(
        &s.db,
        "SELECT key FROM dismissals WHERE user_id = ?1 AND kind = ?2",
        rusqlite::params![s.user.id, tab],
        |r| r.get(0),
    )?
    .into_iter()
    .collect();
    let l = listening(&s.db, s.user.id, tab)?;
    let out: Vec<Value> = l
        .rows
        .iter()
        .filter(|(artist, name, .., owned)| !(unowned && *owned) && !dismissed.contains(&linking::dismiss_key(artist, name)))
        .take(limit)
        .map(|(artist, name, plays, songs, first, owned)| {
            json!({"artist": artist, "name": name, "plays": plays, "songs": songs, "since": first.get(..4).unwrap_or(""), "owned": owned})
        })
        .collect();
    if args.get("coverage").map(String::as_str) == Some("1") {
        return Ok(ok_json(&json!({"coverage": l.coverage, "rows": out})));
    }
    Ok(ok_json(&json!({"rows": out})))
}

/// "Have it": a shortlist row you already have, out of the shortlist for good.
pub async fn dismiss(s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let data = json_body(&headers, &body)?;
    let kind = text_field(&data, "kind").unwrap_or_default();
    if !matches!(kind.as_str(), "songs" | "albums") {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Dismiss a song or an album."));
    }
    let name = text_field(&data, "name").unwrap_or_default();
    if name.is_empty() {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Which one?"));
    }
    let artist = text_field(&data, "artist").unwrap_or_default();
    s.db.execute(
        "INSERT OR IGNORE INTO dismissals (user_id, kind, key) VALUES (?1, ?2, ?3)",
        rusqlite::params![s.user.id, kind, linking::dismiss_key(&artist, &name)],
    )?;
    Ok(ok_json(&json!({"ok": true})))
}
