//! The library's writes: tapes made, filled, ordered, renamed and binned; songs, artists and
//! albums edited in the database and their files' tags; songs binned and brought back.

use axum::body::Bytes;
use axum::extract::{Multipart, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use super::library::{id, resolve_artist};
use super::{
    Abort, App, Shared, User, conn, json_body, no_content, ok_json, py_int, require_admin, signed_in, text_field,
};
use crate::clock::{db_stamp, now};
use crate::library::{LIVE, by_ids};
use crate::tags::{self, Field};
use crate::{images, trash};

const RENAME_ARTIST: &str = "Only an admin can rename an artist across the library.";
const EDIT_ALBUM: &str = "Only an admin can edit an album across the library.";
const DELETE_SONGS: &str = "Only an admin can delete songs from the library.";

/// Your tape's name, if it's yours and not in the trash, else 404.
fn tape(conn: &Connection, user: &User, pid: i64) -> Result<String, Abort> {
    conn.query_row(
        "SELECT name FROM playlists WHERE id = ?1 AND user_id = ?2 AND deleted_at IS NULL",
        [pid, user.id],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(Abort::new(StatusCode::NOT_FOUND))
}

/// The name asked for, checked: there, and not another of your tapes' (two tapes with one
/// name can't be told apart in "Add to…").
fn tape_name(conn: &Connection, user: &User, data: &Map<String, Value>, pid: Option<i64>) -> Result<String, Abort> {
    let name = text_field(data, "name").unwrap_or_default();
    if name.is_empty() {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Give the tape a name."));
    }
    let taken: Option<i64> = conn
        .query_row(
            "SELECT id FROM playlists WHERE user_id = ?1 AND deleted_at IS NULL AND lower(name) = ?2 \
             AND (?3 IS NULL OR id != ?3) LIMIT 1",
            params![user.id, name.to_lowercase(), pid],
            |r| r.get(0),
        )
        .optional()?;
    if taken.is_some() {
        return Err(Abort::says(StatusCode::CONFLICT, "That name's taken."));
    }
    Ok(name)
}

pub async fn create_tape(State(app): State<Shared>, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let name = tape_name(&conn, &user, &json_body(&headers, &body)?, None)?;
    conn.execute(
        "INSERT INTO playlists (user_id, name) VALUES (?1, ?2)",
        params![user.id, name],
    )?;
    Ok(ok_json(
        &json!({"key": conn.last_insert_rowid().to_string(), "name": name, "kind": "user", "count": 0}),
    ))
}

pub async fn rename_tape(
    State(app): State<Shared>,
    Path(raw): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let pid = id(&raw)?;
    tape(&conn, &user, pid)?;
    let name = tape_name(&conn, &user, &json_body(&headers, &body)?, Some(pid))?;
    conn.execute("UPDATE playlists SET name = ?1 WHERE id = ?2", params![name, pid])?;
    Ok(ok_json(&json!({"key": pid.to_string(), "name": name})))
}

/// Into the trash (undone by restore): its songs stay, its track list is kept until purged.
pub async fn delete_tape(
    State(app): State<Shared>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let pid = id(&raw)?;
    tape(&conn, &user, pid)?;
    conn.execute(
        "UPDATE playlists SET deleted_at = ?1 WHERE id = ?2",
        params![db_stamp(now()), pid],
    )?;
    trash::purge(&conn, &app.config)?;
    Ok(no_content())
}

pub async fn restore_tape(
    State(app): State<Shared>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let pid = id(&raw)?;
    let name: Option<String> = conn
        .query_row(
            "SELECT name FROM playlists WHERE id = ?1 AND user_id = ?2 AND deleted_at IS NOT NULL",
            [pid, user.id],
            |r| r.get(0),
        )
        .optional()?;
    let name = name.ok_or_else(|| Abort::says(StatusCode::NOT_FOUND, "That tape isn't in the trash any more."))?;
    conn.execute("UPDATE playlists SET deleted_at = NULL WHERE id = ?1", [pid])?;
    Ok(ok_json(&json!({"key": pid.to_string(), "name": name, "kind": "user"})))
}

fn live_track(conn: &Connection, track_id: Option<i64>) -> rusqlite::Result<Option<String>> {
    let Some(track_id) = track_id else { return Ok(None) };
    conn.query_row(
        &format!("SELECT t.file_path FROM tracks t WHERE {LIVE} AND t.id = ?1"),
        [track_id],
        |r| r.get(0),
    )
    .optional()
}

pub async fn add_to_tape(
    State(app): State<Shared>,
    Path(raw): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let pid = id(&raw)?;
    let name = tape(&conn, &user, pid)?;
    let track_id = json_body(&headers, &body)?.get("track_id").and_then(Value::as_i64);
    if live_track(&conn, track_id)?.is_none() {
        return Err(Abort::says(
            StatusCode::NOT_FOUND,
            "That song isn't in the library any more.",
        ));
    }
    let on: Option<i64> = conn
        .query_row(
            "SELECT id FROM playlist_tracks WHERE playlist_id = ?1 AND track_id = ?2",
            params![pid, track_id],
            |r| r.get(0),
        )
        .optional()?;
    if on.is_some() {
        return Ok(ok_json(&json!({"added": false, "tape": name})));
    }
    let last: Option<i64> = conn.query_row(
        "SELECT max(position) FROM playlist_tracks WHERE playlist_id = ?1",
        [pid],
        |r| r.get(0),
    )?;
    conn.execute(
        "INSERT INTO playlist_tracks (playlist_id, track_id, position) VALUES (?1, ?2, ?3)",
        params![pid, track_id, last.unwrap_or(0) + 1],
    )?;
    Ok(ok_json(&json!({"added": true, "tape": name})))
}

pub async fn remove_from_tape(
    State(app): State<Shared>,
    Path((raw, raw_track)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let (pid, track_id) = (id(&raw)?, id(&raw_track)?);
    tape(&conn, &user, pid)?;
    conn.execute(
        "DELETE FROM playlist_tracks WHERE playlist_id = ?1 AND track_id = ?2",
        [pid, track_id],
    )?;
    Ok(no_content())
}

pub async fn reorder_tape(
    State(app): State<Shared>,
    Path(raw): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    let pid = id(&raw)?;
    tape(&conn, &user, pid)?;
    let data = json_body(&headers, &body)?;
    let ids = data
        .get("track_ids")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for (pos, tid) in ids.iter().enumerate() {
        if let Some(tid) = tid.as_i64() {
            conn.execute(
                "UPDATE playlist_tracks SET position = ?1 WHERE playlist_id = ?2 AND track_id = ?3",
                params![pos as i64, pid, tid],
            )?;
        }
    }
    Ok(no_content())
}

/// Copy an album's combined loudness onto each of its songs (none when it has no figures).
fn refresh_album(conn: &Connection, album: Option<&str>) -> rusqlite::Result<()> {
    let Some(album) = album.filter(|a| !a.is_empty()) else {
        return Ok(());
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT t.loudness_lufs, t.true_peak_db, t.duration_s FROM tracks t WHERE {LIVE} AND t.album = ?1"
    ))?;
    let rows: Vec<(Option<f64>, Option<f64>, Option<f64>)> = stmt
        .query_map([album], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let measured: Vec<(f64, f64, f64)> = rows
        .into_iter()
        .filter_map(|(lufs, peak, dur)| Some((lufs?, peak.unwrap_or(f64::NAN), dur.filter(|d| *d != 0.0)?)))
        .collect();
    let (lufs, peak) = if measured.is_empty() {
        (None, None)
    } else {
        let total: f64 = measured.iter().map(|m| m.2).sum();
        let energy: f64 = measured.iter().map(|m| m.2 * 10f64.powf(m.0 / 10.0)).sum::<f64>() / total;
        (
            Some(10.0 * energy.log10()),
            Some(measured.iter().map(|m| m.1).fold(f64::NEG_INFINITY, f64::max)),
        )
    };
    conn.execute(
        &format!("UPDATE tracks SET album_loudness_lufs = ?1, album_peak_db = ?2 WHERE id IN (SELECT t.id FROM tracks t WHERE {LIVE} AND t.album = ?3)"),
        params![lufs, peak, album],
    )?;
    Ok(())
}

fn song(conn: &Connection, track_id: i64) -> Result<Value, Abort> {
    by_ids(conn, &[track_id])?
        .into_iter()
        .next()
        .ok_or(Abort::new(StatusCode::NOT_FOUND))
}

/// A whole number from the body as the edit takes it: none for null or "", else `int()`.
fn number(data: &Map<String, Value>, key: &str, bad: &str) -> Result<Option<i64>, Abort> {
    match data.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        Some(v) => py_int(v)
            .map(Some)
            .ok_or_else(|| Abort::says(StatusCode::BAD_REQUEST, bad)),
    }
}

/// Edit one song's title, artist, album, track number, year or genre, in the database and
/// the file's tag. Exactly what was typed: no snapping onto another artist's spelling.
pub async fn update_track(
    State(app): State<Shared>,
    Path(raw): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    signed_in(&app, &headers, &conn)?;
    let track_id = id(&raw)?;
    let file_path = live_track(&conn, Some(track_id))?.ok_or(Abort::new(StatusCode::NOT_FOUND))?;
    let data = json_body(&headers, &body)?;
    let has = |k: &str| data.contains_key(k);
    let title = text_field(&data, "title");
    if has("title") && title.as_deref().is_none_or(str::is_empty) {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "A song needs a title."));
    }
    let track_no = if has("track_no") {
        number(&data, "track_no", "Track number must be a number.")?
    } else {
        None
    };
    if track_no.is_some_and(|n| n < 1) {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Track number must be 1 or more."));
    }
    let year = if has("year") {
        number(&data, "year", "The year must be a number.")?
    } else {
        None
    };
    if year.is_some_and(|y| !(1901..=2099).contains(&y)) {
        return Err(Abort::says(
            StatusCode::BAD_REQUEST,
            "The year must be between 1901 and 2099.",
        ));
    }
    let blank = |k: &str| text_field(&data, k).filter(|s| !s.is_empty());
    let (artist, album, genre) = (blank("artist"), blank("album"), blank("genre"));

    let old_album: Option<String> =
        conn.query_row("SELECT album FROM tracks WHERE id = ?1", [track_id], |r| r.get(0))?;
    let mut sets: Vec<(&str, rusqlite::types::Value)> = Vec::new();
    if let Some(title) = &title {
        sets.push(("title", title.clone().into()));
    }
    if has("artist") {
        sets.push(("artist", artist.clone().into()));
    }
    if has("album") {
        sets.push(("album", album.clone().into()));
    }
    if has("track_no") {
        sets.push(("track_no", track_no.into()));
    }
    if has("year") {
        sets.push(("year", year.into()));
    }
    if has("genre") {
        sets.push(("genre", genre.clone().into()));
    }
    for (column, value) in sets {
        conn.execute(
            &format!("UPDATE tracks SET {column} = ?1 WHERE id = ?2"),
            params![value, track_id],
        )?;
    }
    let new_album = if has("album") { album.clone() } else { old_album.clone() };
    if new_album != old_album {
        refresh_album(&conn, old_album.as_deref())?;
        refresh_album(&conn, new_album.as_deref())?;
        if new_album.is_none() {
            conn.execute(
                "UPDATE tracks SET album_loudness_lufs = NULL, album_peak_db = NULL WHERE id = ?1",
                [track_id],
            )?;
        }
    }

    let (no, yr) = (
        track_no.map(|n| n.to_string()).unwrap_or_default(),
        year.map(|y| y.to_string()).unwrap_or_default(),
    );
    let mut fields: Vec<(Field, &str)> = Vec::new();
    if let Some(title) = &title {
        fields.push((Field::Title, title));
    }
    if has("artist") {
        fields.push((Field::Artist, artist.as_deref().unwrap_or("")));
    }
    if has("album") {
        fields.push((Field::Album, album.as_deref().unwrap_or("")));
    }
    if has("track_no") {
        fields.push((Field::TrackNumber, &no));
    }
    if has("year") {
        fields.push((Field::Date, &yr));
    }
    if has("genre") {
        fields.push((Field::Genre, genre.as_deref().unwrap_or("")));
    }
    if let Err(e) = tags::set(&app.config.music_dir.join(&file_path), &fields) {
        eprintln!("tag write failed for {file_path}: {e}");
    }
    Ok(ok_json(&song(&conn, track_id)?))
}

/// Set the artist on these songs, in the database and their tags; how many tags failed.
fn set_artist(app: &App, conn: &Connection, songs: &[(i64, String)], name: &str) -> rusqlite::Result<usize> {
    let mut failures = 0;
    for (track_id, file_path) in songs {
        conn.execute("UPDATE tracks SET artist = ?1 WHERE id = ?2", params![name, track_id])?;
        if let Err(e) = tags::set(&app.config.music_dir.join(file_path), &[(Field::Artist, name)]) {
            failures += 1;
            eprintln!("artist tag write failed for {file_path}: {e}");
        }
    }
    Ok(failures)
}

fn songs_where(
    conn: &Connection,
    filter: &str,
    values: &[&dyn rusqlite::ToSql],
) -> rusqlite::Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT t.id, t.file_path FROM tracks t WHERE {LIVE} AND {filter}"
    ))?;
    stmt.query_map(values, |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
}

/// Rename an artist across the library, merging onto a spelling that already exists.
/// Answers with the songs moved, so it can be undone.
pub async fn rename_artist(State(app): State<Shared>, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    require_admin(&app, &user, RENAME_ARTIST)?;
    let data = json_body(&headers, &body)?;
    let (old, new) = (
        text_field(&data, "old").unwrap_or_default(),
        text_field(&data, "new").unwrap_or_default(),
    );
    if old.is_empty() || new.is_empty() {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Type the artist's new name."));
    }
    let songs = songs_where(&conn, "t.artist = ?1", &[&old])?;
    if songs.is_empty() {
        return Err(Abort::says(
            StatusCode::NOT_FOUND,
            "That artist isn't in the library any more.",
        ));
    }
    let name = resolve_artist(&conn, &old, &new)?;
    if name == old {
        return Ok(ok_json(
            &json!({"name": old, "updated": 0, "track_ids": [], "tag_failures": 0}),
        ));
    }
    let failures = set_artist(&app, &conn, &songs, &name)?;
    let ids: Vec<i64> = songs.iter().map(|s| s.0).collect();
    Ok(ok_json(
        &json!({"name": name, "updated": songs.len(), "track_ids": ids, "tag_failures": failures}),
    ))
}

/// Set the artist on exactly these songs (undoing a rename or merge).
pub async fn set_tracks_artist(State(app): State<Shared>, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    require_admin(&app, &user, RENAME_ARTIST)?;
    let data = json_body(&headers, &body)?;
    let ids: Vec<i64> = data
        .get("track_ids")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default();
    let name = text_field(&data, "artist").unwrap_or_default();
    if ids.is_empty() || name.is_empty() {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Nothing to change."));
    }
    let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    let songs = songs_where(&conn, &format!("t.id IN ({list})"), &[])?;
    let failures = set_artist(&app, &conn, &songs, &name)?;
    Ok(ok_json(&json!({"updated": songs.len(), "tag_failures": failures})))
}

/// Rename an album and/or set one artist on all its songs, in the database and the tags.
pub async fn edit_album(State(app): State<Shared>, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    require_admin(&app, &user, EDIT_ALBUM)?;
    let data = json_body(&headers, &body)?;
    let album = text_field(&data, "album").unwrap_or_default();
    let name = text_field(&data, "name").filter(|s| !s.is_empty());
    let artist = text_field(&data, "artist").filter(|s| !s.is_empty());
    if album.is_empty() || (name.is_none() && artist.is_none()) {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Nothing to change."));
    }
    let songs = songs_where(&conn, "t.album = ?1", &[&album])?;
    for (track_id, file_path) in &songs {
        let mut fields = Vec::new();
        if let Some(name) = &name {
            conn.execute("UPDATE tracks SET album = ?1 WHERE id = ?2", params![name, track_id])?;
            fields.push((Field::Album, name.as_str()));
        }
        if let Some(artist) = &artist {
            conn.execute("UPDATE tracks SET artist = ?1 WHERE id = ?2", params![artist, track_id])?;
            fields.push((Field::Artist, artist.as_str()));
        }
        let _ = tags::set(&app.config.music_dir.join(file_path), &fields);
    }
    if songs.is_empty() {
        return Err(Abort::says(
            StatusCode::NOT_FOUND,
            "That album isn't in the library any more.",
        ));
    }
    Ok(ok_json(
        &json!({"album": name.unwrap_or(album), "updated": songs.len()}),
    ))
}

/// Python's `partial_hash`: the size, then the first and (past 128 KB) last 64 KB.
fn partial_hash(path: &std::path::Path) -> std::io::Result<(String, u64)> {
    use sha1::{Digest, Sha1};
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut h = Sha1::new();
    h.update(size.to_string());
    let mut chunk = Vec::with_capacity(65536);
    (&mut file).take(65536).read_to_end(&mut chunk)?;
    h.update(&chunk);
    if size > 131072 {
        file.seek(SeekFrom::End(-65536))?;
        chunk.clear();
        file.take(65536).read_to_end(&mut chunk)?;
        h.update(&chunk);
    }
    Ok((hex::encode(h.finalize()), size))
}

/// Embed a cover in the song's file and key its thumbnail by the file's new hash.
fn set_cover(app: &App, conn: &Connection, track_id: i64, file_path: &str, jpeg: &[u8]) -> anyhow::Result<()> {
    let path = app.config.music_dir.join(file_path);
    tags::embed_cover(&path, jpeg)?;
    let (hash, size) = partial_hash(&path)?;
    let mtime = std::fs::metadata(&path)?
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs_f64();
    let has_cover = images::write_thumbnail(jpeg, &app.config.cover_dir(), &hash);
    conn.execute(
        "UPDATE tracks SET file_hash = ?1, size_bytes = ?2, mtime = ?3, has_cover = ?4 WHERE id = ?5",
        params![hash, size as i64, mtime, has_cover, track_id],
    )?;
    Ok(())
}

/// One cover on every song of an album.
pub async fn album_cover(
    State(app): State<Shared>,
    headers: HeaderMap,
    mut form: Multipart,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    require_admin(&app, &user, EDIT_ALBUM)?;
    let (mut album, mut upload) = (String::new(), None);
    while let Some(field) = form
        .next_field()
        .await
        .map_err(|_| Abort::new(StatusCode::BAD_REQUEST))?
    {
        match field.name() {
            Some("album") if album.is_empty() => album = field.text().await.unwrap_or_default().trim().to_string(),
            Some("cover") if upload.is_none() && field.file_name().is_some_and(|f| !f.is_empty()) => {
                upload = Some(field.bytes().await.map_err(|_| Abort::new(StatusCode::BAD_REQUEST))?)
            }
            _ => {}
        }
    }
    let Some(upload) = upload.filter(|_| !album.is_empty()) else {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Choose an image for the cover."));
    };
    let jpeg = images::to_jpeg(&upload).ok_or_else(|| {
        Abort::says(
            StatusCode::BAD_REQUEST,
            "That file isn't an image tapes can read. Try a JPG or PNG.",
        )
    })?;
    let songs = songs_where(&conn, "t.album = ?1", &[&album])?;
    if songs.is_empty() {
        return Err(Abort::says(
            StatusCode::NOT_FOUND,
            "That album isn't in the library any more.",
        ));
    }
    for (track_id, file_path) in &songs {
        set_cover(&app, &conn, *track_id, file_path, &jpeg)?;
    }
    Ok(ok_json(
        &json!({"album": album, "updated": songs.len(), "cover_id": songs[0].0}),
    ))
}

/// Into the trash (undone by restore); its tape links and plays wait until the purge.
pub async fn delete_track(
    State(app): State<Shared>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    require_admin(&app, &user, DELETE_SONGS)?;
    let track_id = id(&raw)?;
    let file_path = live_track(&conn, Some(track_id))?.ok_or(Abort::new(StatusCode::NOT_FOUND))?;
    trash::trash_track(&conn, &app.config, track_id, &file_path)?;
    trash::purge(&conn, &app.config)?;
    Ok(no_content())
}

pub async fn restore_track(
    State(app): State<Shared>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Abort> {
    let conn = conn(&app)?;
    let user = signed_in(&app, &headers, &conn)?;
    require_admin(&app, &user, DELETE_SONGS)?;
    let track_id = id(&raw)?;
    let file_path: Option<String> = conn
        .query_row(
            "SELECT file_path FROM tracks WHERE id = ?1 AND deleted_at IS NOT NULL",
            [track_id],
            |r| r.get(0),
        )
        .optional()?;
    let file_path =
        file_path.ok_or_else(|| Abort::says(StatusCode::NOT_FOUND, "That song isn't in the trash any more."))?;
    trash::restore_track(&conn, &app.config, track_id, &file_path)?;
    Ok(ok_json(&song(&conn, track_id)?))
}
