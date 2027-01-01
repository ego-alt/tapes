//! The library as the routes read it: a song's fields as the page gets them, the
//! library's order, the shelf, and lists sorted by when added or played. Songs and tapes
//! in the trash are left out of everything here.

use rusqlite::{Connection, Row, ToSql, params};
use serde_json::{Value, json};

use crate::db::{id_list, in_order, one, rows, tuple};

/// The columns `track` reads, from `tracks t`.
pub const TRACK_COLS: &str = "t.id, t.title, t.artist, t.album, t.track_no, t.year, t.disc_no, t.genre, t.duration_s, \
     t.has_cover, t.source_url, t.loudness_lufs, t.true_peak_db, t.album_loudness_lufs, t.album_peak_db, \
     t.sample_rate, t.enc_delay, t.enc_padding, t.audio_samples, t.file_path, t.mtime, t.file_hash";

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

/// Where a cover is kept for good: named by its hash, so it never changes under its link.
pub fn cover_link(has_cover: bool, hash: Option<String>) -> Value {
    hash.filter(|_| has_cover).map_or(Value::Null, |h| json!(format!("{}/covers/{h}", crate::links::root())))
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
        "src": crate::links::music(&r.get::<_, String>(19)?, &crate::links::version(r.get(20)?)),
        "cover": cover_link(r.get::<_, Option<bool>>(9)?.unwrap_or(false), r.get(21)?),
    }))
}

/// Songs from `SELECT TRACK_COLS FROM tracks t {rest}`, `rest` holding the trash filter.
pub fn tracks(conn: &Connection, rest: &str, params: &[&dyn ToSql]) -> rusqlite::Result<Vec<Value>> {
    rows(conn, &format!("SELECT {TRACK_COLS} FROM tracks t {rest}"), params, track)
}

/// These songs, in this order, any since deleted left out.
pub fn by_ids(conn: &Connection, ids: &[i64]) -> rusqlite::Result<Vec<Value>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(in_order(ids, tracks(conn, &format!("WHERE {LIVE} AND t.id IN ({})", id_list(ids)), &[])?))
}

/// One song, if it isn't in the trash.
pub fn song(conn: &Connection, id: i64) -> rusqlite::Result<Option<Value>> {
    Ok(tracks(conn, &format!("WHERE {LIVE} AND t.id = ?1"), &[&id])?.pop())
}

/// The songs matching `filter` (SQL over `t`), as (id, file path).
pub fn files(conn: &Connection, filter: &str, params: &[&dyn ToSql]) -> rusqlite::Result<Vec<(i64, String)>> {
    rows(conn, &format!("SELECT t.id, t.file_path FROM tracks t WHERE {LIVE} AND {filter}"), params, tuple)
}

/// A song's file, if the song isn't in the trash.
pub fn file(conn: &Connection, id: i64) -> rusqlite::Result<Option<String>> {
    Ok(files(conn, "t.id = ?1", &[&id])?.pop().map(|f| f.1))
}

/// An album's loudness from its songs' (lufs, peak, duration): the duration-weighted energy
/// mean, and the loudest peak. None when no song of it is measured.
pub fn album_loudness(songs: &[(Option<f64>, Option<f64>, Option<f64>)]) -> Option<(f64, f64)> {
    let measured: Vec<(f64, f64, f64)> =
        songs.iter().filter_map(|(l, p, d)| Some(((*l)?, p.unwrap_or(f64::NAN), d.filter(|d| *d != 0.0)?))).collect();
    if measured.is_empty() {
        return None;
    }
    let total: f64 = measured.iter().map(|m| m.2).sum();
    let energy = measured.iter().map(|m| m.2 * 10f64.powf(m.0 / 10.0)).sum::<f64>() / total;
    Some((10.0 * energy.log10(), measured.iter().map(|m| m.1).fold(f64::NEG_INFINITY, f64::max)))
}

/// Copy an album's combined loudness onto each of its songs. The combined figures.
pub fn refresh_album(conn: &Connection, album: Option<&str>) -> rusqlite::Result<Option<(f64, f64)>> {
    let Some(album) = album.filter(|a| !a.is_empty()) else {
        return Ok(None);
    };
    let songs = rows(
        conn,
        &format!("SELECT t.loudness_lufs, t.true_peak_db, t.duration_s FROM tracks t WHERE {LIVE} AND t.album = ?1"),
        [album],
        tuple,
    )?;
    let agg = album_loudness(&songs);
    conn.execute(
        &format!(
            "UPDATE tracks SET album_loudness_lufs = ?1, album_peak_db = ?2 \
             WHERE id IN (SELECT t.id FROM tracks t WHERE {LIVE} AND t.album = ?3)"
        ),
        params![agg.map(|a| a.0), agg.map(|a| a.1), album],
    )?;
    Ok(agg)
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
                 AND track_id IS NOT NULL GROUP BY track_id) last ON last.track_id = t.id"
            ),
            "last.lp DESC, t.title".to_string(),
        ),
        "most" => (
            format!(
                "LEFT OUTER JOIN (SELECT track_id, count(*) AS c FROM plays WHERE user_id = {uid} \
                 AND track_id IS NOT NULL GROUP BY track_id) cnt ON cnt.track_id = t.id"
            ),
            "coalesce(cnt.c, 0) DESC, t.added_at DESC".to_string(),
        ),
        _ => (String::new(), LIBRARY_ORDER.to_string()),
    };
    let limit = limit.map(|n| format!(" LIMIT {n}")).unwrap_or_default();
    tracks(conn, &format!("{join} WHERE {LIVE} AND {filter} ORDER BY {order}{limit}"), &[])
}

fn count(conn: &Connection, sql: &str) -> rusqlite::Result<i64> {
    Ok(one(conn, sql, [], |r| r.get(0))?.unwrap_or(0))
}

/// The shelf: All Tracks, Singles, Albums, Artists, then your tapes in the order made.
pub fn shelf(conn: &Connection, uid: i64) -> rusqlite::Result<Vec<Value>> {
    let all = count(conn, &format!("SELECT count(*) FROM tracks t WHERE {LIVE}"))?;
    let singles = count(conn, &format!("SELECT count(*) FROM tracks t WHERE {LIVE} AND {SINGLE}"))?;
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
    out.extend(rows(
        conn,
        &format!(
            "SELECT p.id, p.name, (SELECT count(*) FROM playlist_tracks pt JOIN tracks t ON t.id = pt.track_id \
             WHERE pt.playlist_id = p.id AND {LIVE}) FROM playlists p \
             WHERE p.user_id = ?1 AND p.deleted_at IS NULL ORDER BY p.created_at"
        ),
        [uid],
        |r| {
            Ok(json!({"key": r.get::<_, i64>(0)?.to_string(), "name": r.get::<_, String>(1)?, "kind": "user",
                      "count": r.get::<_, i64>(2)?}))
        },
    )?);
    Ok(out)
}

/// Every album: its artist (or Various Artists), songs, year, genre and a cover song.
pub fn album_rows(conn: &Connection) -> rusqlite::Result<Vec<Value>> {
    rows(
        conn,
        &format!(
            "SELECT a.*, c.file_hash FROM (SELECT t.album, count(t.id), count(DISTINCT t.artist), min(t.artist), \
         min(t.year), max(nullif(t.genre, '')), min(CASE WHEN t.has_cover IS 1 THEN t.id END) AS cover_id \
         FROM tracks t WHERE {LIVE} AND t.album IS NOT NULL AND t.album != '' GROUP BY t.album) a \
         LEFT JOIN tracks c ON c.id = a.cover_id ORDER BY a.album"
        ),
        [],
        |r| {
            let artists: i64 = r.get(2)?;
            let artist =
                if artists > 1 { "Various Artists".into() } else { r.get::<_, Option<String>>(3)?.unwrap_or_default() };
            Ok(json!({"name": r.get::<_, String>(0)?, "artist": artist, "count": r.get::<_, i64>(1)?,
                  "cover": cover_link(true, r.get(7)?), "year": r.get::<_, Option<i64>>(4)?,
                  "genre": r.get::<_, Option<String>>(5)?}))
        },
    )
}

/// Every artist, with how many songs and albums.
pub fn artist_rows(conn: &Connection) -> rusqlite::Result<Vec<Value>> {
    rows(
        conn,
        &format!(
            "SELECT t.artist, count(t.id), count(DISTINCT t.album) FROM tracks t \
         WHERE {LIVE} AND t.artist IS NOT NULL AND t.artist != '' GROUP BY t.artist ORDER BY t.artist"
        ),
        [],
        |r| Ok(json!({"name": r.get::<_, String>(0)?, "count": r.get::<_, i64>(1)?, "albums": r.get::<_, i64>(2)?})),
    )
}

/// Distinct artist spellings, earliest seen first: the candidates a new spelling snaps onto.
pub fn distinct_artists(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    rows(
        conn,
        &format!(
            "SELECT t.artist, min(t.id) AS seen FROM tracks t WHERE {LIVE} AND t.artist IS NOT NULL AND t.artist != '' \
         GROUP BY t.artist ORDER BY seen"
        ),
        [],
        |r| r.get(0),
    )
}

/// The albums this artist already has, to snap a new spelling onto.
pub fn artist_albums(conn: &Connection, artist: Option<&str>) -> rusqlite::Result<Vec<String>> {
    rows(
        conn,
        &format!("SELECT DISTINCT t.album FROM tracks t WHERE {LIVE} AND t.artist IS ?1 AND t.album IS NOT NULL"),
        [artist],
        |r| r.get(0),
    )
}

/// A new, empty tape. Its id.
pub fn new_tape(conn: &Connection, uid: i64, name: &str) -> rusqlite::Result<i64> {
    conn.prepare_cached("INSERT INTO playlists (user_id, name) VALUES (?1, ?2) RETURNING id")?
        .query_row(params![uid, name], |r| r.get(0))
}

/// Put a song on a tape, at `at` (the rest move down) or the end, unless it's on it already.
/// Whether it went on.
pub fn place_on_tape(conn: &Connection, pid: i64, track_id: i64, at: Option<i64>) -> rusqlite::Result<bool> {
    let (on, last) = one(
        conn,
        "SELECT count(*) FILTER (WHERE track_id = ?2), max(position) FROM playlist_tracks WHERE playlist_id = ?1",
        params![pid, track_id],
        tuple::<(i64, Option<i64>)>,
    )?
    .unwrap_or_default();
    if on > 0 {
        return Ok(false);
    }
    if let Some(at) = at {
        conn.execute("UPDATE playlist_tracks SET position = position + 1 WHERE playlist_id = ?1 AND position >= ?2", params![pid, at])?;
    }
    conn.execute(
        "INSERT INTO playlist_tracks (playlist_id, track_id, position) VALUES (?1, ?2, ?3)",
        params![pid, track_id, at.unwrap_or(last.unwrap_or(0) + 1)],
    )?;
    Ok(true)
}

/// Your tape's name: yours, and in the trash or not as asked.
pub fn tape(conn: &Connection, uid: i64, pid: i64, binned: bool) -> rusqlite::Result<Option<String>> {
    let state = if binned { "IS NOT NULL" } else { "IS NULL" };
    one(
        conn,
        &format!("SELECT name FROM playlists WHERE id = ?1 AND user_id = ?2 AND deleted_at {state}"),
        [pid, uid],
        |r| r.get(0),
    )
}
