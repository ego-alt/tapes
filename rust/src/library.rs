//! The library as the routes read it: a song's fields as the page gets them, the
//! library's order, the shelf, and lists sorted by when added or played. Songs and tapes
//! in the trash are left out of everything here, as the Python app's ORM leaves them out.

use rusqlite::{Connection, Row, params_from_iter};
use serde_json::{Value, json};

/// The columns `track` reads, from `tracks t`.
pub const TRACK_COLS: &str = "t.id, t.title, t.artist, t.album, t.track_no, t.year, t.disc_no, t.genre, t.duration_s, \
     t.has_cover, t.source_url, t.loudness_lufs, t.true_peak_db, t.album_loudness_lufs, t.album_peak_db, \
     t.sample_rate, t.enc_delay, t.enc_padding, t.audio_samples";

/// The library's own order: by artist (none last), album, track number, title.
pub const LIBRARY_ORDER: &str = "t.artist IS NULL, t.artist, t.album, t.track_no, t.title";

/// A song that isn't in the trash.
pub const LIVE: &str = "t.deleted_at IS NULL";

/// A single: no album, but a known artist.
pub const SINGLE: &str = "(t.album IS NULL OR t.album = '') AND t.artist IS NOT NULL AND t.artist != ''";

/// A number as Python's `x or 0` leaves it: 0 (an int) when it's missing or zero.
pub fn or_zero(v: Option<f64>) -> Value {
    match v {
        Some(x) if x != 0.0 => json!(x),
        _ => json!(0),
    }
}

/// A song as the page gets it (Track.to_dict), from a row of TRACK_COLS.
pub fn track(r: &Row) -> rusqlite::Result<Value> {
    let text = |i: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default()) };
    let samples: Option<i64> = r.get(18)?;
    let gapless = match samples {
        Some(n) if n != 0 => json!({
            "rate": r.get::<_, Option<i64>>(15)?, "delay": r.get::<_, Option<i64>>(16)?,
            "padding": r.get::<_, Option<i64>>(17)?, "samples": n,
        }),
        _ => Value::Null,
    };
    Ok(json!({
        "id": r.get::<_, i64>(0)?,
        "title": r.get::<_, String>(1)?,
        "artist": text(2)?,
        "album": text(3)?,
        "track_no": r.get::<_, Option<i64>>(4)?,
        "year": r.get::<_, Option<i64>>(5)?,
        "disc": r.get::<_, Option<i64>>(6)?,
        "genre": text(7)?,
        "duration": or_zero(r.get(8)?),
        "has_cover": r.get::<_, Option<bool>>(9)?.unwrap_or(false),
        "source_url": text(10)?,
        "lufs": r.get::<_, Option<f64>>(11)?,
        "peak": r.get::<_, Option<f64>>(12)?,
        "album_lufs": r.get::<_, Option<f64>>(13)?,
        "album_peak": r.get::<_, Option<f64>>(14)?,
        "gapless": gapless,
    }))
}

/// Songs from `SELECT TRACK_COLS FROM tracks t {rest}`, `rest` holding the trash filter.
pub fn tracks(conn: &Connection, rest: &str, params: &[&dyn rusqlite::ToSql]) -> rusqlite::Result<Vec<Value>> {
    let sql = format!("SELECT {TRACK_COLS} FROM tracks t {rest}");
    let mut stmt = conn.prepare(&sql)?;
    stmt.query_map(params, track)?.collect()
}

/// These songs, in this order, any since deleted left out.
pub fn by_ids(conn: &Connection, ids: &[i64]) -> rusqlite::Result<Vec<Value>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let marks = vec!["?"; ids.len()].join(",");
    let sql = format!("SELECT {TRACK_COLS} FROM tracks t WHERE {LIVE} AND t.id IN ({marks})");
    let mut stmt = conn.prepare(&sql)?;
    let found: Vec<Value> = stmt
        .query_map(params_from_iter(ids), track)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids
        .iter()
        .filter_map(|i| found.iter().find(|t| t["id"] == json!(i)).cloned())
        .collect())
}

pub const SORTS: [&str; 4] = ["default", "added", "played", "most"];

/// Songs matching `filter` (SQL over `t`, with no parameters), sorted: by when added,
/// when you last played them, how often, or the library's order.
pub fn sorted(
    conn: &Connection,
    filter: &str,
    sort: &str,
    uid: i64,
    limit: Option<i64>,
) -> rusqlite::Result<Vec<Value>> {
    let (join, order) = match sort {
        "added" => (String::new(), "t.added_at DESC, t.id DESC".to_string()),
        "played" => (
            format!(
                "LEFT OUTER JOIN (SELECT track_id, max(played_at) AS lp FROM plays WHERE user_id = {uid} \
                 GROUP BY track_id) last ON last.track_id = t.id"
            ),
            "last.lp DESC, t.title".to_string(),
        ),
        "most" => (
            format!(
                "LEFT OUTER JOIN (SELECT track_id, count(*) AS c FROM plays WHERE user_id = {uid} \
                 GROUP BY track_id) cnt ON cnt.track_id = t.id"
            ),
            "coalesce(cnt.c, 0) DESC, t.added_at DESC".to_string(),
        ),
        _ => (String::new(), LIBRARY_ORDER.to_string()),
    };
    let limit = limit.map(|n| format!(" LIMIT {n}")).unwrap_or_default();
    tracks(
        conn,
        &format!("{join} WHERE {LIVE} AND {filter} ORDER BY {order}{limit}"),
        &[],
    )
}

fn count(conn: &Connection, sql: &str) -> rusqlite::Result<i64> {
    conn.query_row(sql, [], |r| r.get(0))
}

/// The shelf: All Tracks, Singles, Albums, Artists, then your tapes in the order made.
pub fn shelf(conn: &Connection, uid: i64) -> rusqlite::Result<Vec<Value>> {
    let all = count(conn, &format!("SELECT count(*) FROM tracks t WHERE {LIVE}"))?;
    let singles = count(
        conn,
        &format!("SELECT count(*) FROM tracks t WHERE {LIVE} AND {SINGLE}"),
    )?;
    let albums = count(
        conn,
        &format!("SELECT count(DISTINCT t.album) FROM tracks t WHERE {LIVE} AND t.album IS NOT NULL AND t.album != ''"),
    )?;
    let artists = count(
        conn,
        &format!(
            "SELECT count(DISTINCT t.artist) FROM tracks t WHERE {LIVE} AND t.artist IS NOT NULL AND t.artist != ''"
        ),
    )?;
    let mut out = vec![
        json!({"key": "all", "name": "All Tracks", "kind": "builtin", "count": all}),
        json!({"key": "singles", "name": "Singles", "kind": "builtin", "count": singles}),
        json!({"key": "albums", "name": "Albums", "kind": "browse", "count": albums}),
        json!({"key": "artists", "name": "Artists", "kind": "browse", "count": artists}),
    ];
    let mut stmt = conn.prepare(&format!(
        "SELECT p.id, p.name, (SELECT count(*) FROM playlist_tracks pt JOIN tracks t ON t.id = pt.track_id \
         WHERE pt.playlist_id = p.id AND {LIVE}) FROM playlists p \
         WHERE p.user_id = ?1 AND p.deleted_at IS NULL ORDER BY p.created_at"
    ))?;
    let tapes = stmt.query_map([uid], |r| {
        Ok(
            json!({"key": r.get::<_, i64>(0)?.to_string(), "name": r.get::<_, String>(1)?, "kind": "user",
                  "count": r.get::<_, i64>(2)?}),
        )
    })?;
    for tape in tapes {
        out.push(tape?);
    }
    Ok(out)
}

/// Every album: its artist (or Various Artists), songs, year, genre and a cover song.
pub fn album_rows(conn: &Connection) -> rusqlite::Result<Vec<Value>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT t.album, count(t.id), count(DISTINCT t.artist), min(t.artist), min(t.year), \
         max(nullif(t.genre, '')), min(CASE WHEN t.has_cover IS 1 THEN t.id END) \
         FROM tracks t WHERE {LIVE} AND t.album IS NOT NULL AND t.album != '' GROUP BY t.album ORDER BY t.album"
    ))?;
    stmt.query_map([], |r| {
        let artists: i64 = r.get(2)?;
        let artist = if artists > 1 {
            "Various Artists".into()
        } else {
            r.get::<_, Option<String>>(3)?.unwrap_or_default()
        };
        Ok(
            json!({"name": r.get::<_, String>(0)?, "artist": artist, "count": r.get::<_, i64>(1)?,
                  "cover_id": r.get::<_, Option<i64>>(6)?, "year": r.get::<_, Option<i64>>(4)?,
                  "genre": r.get::<_, Option<String>>(5)?}),
        )
    })?
    .collect()
}

/// Every artist, with how many songs and albums.
pub fn artist_rows(conn: &Connection) -> rusqlite::Result<Vec<Value>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT t.artist, count(t.id), count(DISTINCT t.album) FROM tracks t \
         WHERE {LIVE} AND t.artist IS NOT NULL AND t.artist != '' GROUP BY t.artist ORDER BY t.artist"
    ))?;
    stmt.query_map([], |r| {
        Ok(json!({"name": r.get::<_, String>(0)?, "count": r.get::<_, i64>(1)?, "albums": r.get::<_, i64>(2)?}))
    })?
    .collect()
}

/// Distinct artist spellings, earliest seen first: the candidates a new spelling snaps onto.
pub fn distinct_artists(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT t.artist, min(t.id) AS seen FROM tracks t WHERE {LIVE} AND t.artist IS NOT NULL AND t.artist != '' \
         GROUP BY t.artist ORDER BY seen"
    ))?;
    stmt.query_map([], |r| r.get(0))?.collect()
}
