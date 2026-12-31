//! The library's writes: tapes made, filled, ordered, renamed and binned; songs, artists and
//! albums edited in the database and their files' tags; songs binned and brought back.

use axum::body::Bytes;
use axum::extract::{Multipart, Path};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, params, params_from_iter};
use serde_json::{Map, Value, json};

use super::library::resolve_artist;
use super::{
    Abort, App, Found, Id, Session, User, id, int_list, json_body, no_content, ok_json, py_int, require_admin,
    text_field,
};
use crate::clock::{db_stamp, now};
use crate::db::{id_list, one};
use crate::library::{file, files, refresh_album, song, tape};
use crate::tags::{self, Field};
use crate::{images, trash};

const RENAME_ARTIST: &str = "Only an admin can rename an artist across the library.";
const EDIT_ALBUM: &str = "Only an admin can edit an album across the library.";
const DELETE_SONGS: &str = "Only an admin can delete songs from the library.";

/// The name asked for, checked: there, and not another of your tapes' (two tapes with one
/// name can't be told apart in "Add to…").
fn tape_name(conn: &Connection, user: &User, data: &Map<String, Value>, pid: Option<i64>) -> Result<String, Abort> {
    let name = text_field(data, "name").unwrap_or_default();
    if name.is_empty() {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Give the tape a name."));
    }
    let taken = one(
        conn,
        "SELECT id FROM playlists WHERE user_id = ?1 AND deleted_at IS NULL AND lower(name) = ?2 \
         AND (?3 IS NULL OR id != ?3) LIMIT 1",
        params![user.id, name.to_lowercase(), pid],
        |r| r.get::<_, i64>(0),
    )?;
    if taken.is_some() {
        return Err(Abort::says(StatusCode::CONFLICT, "That name's taken."));
    }
    Ok(name)
}

pub async fn create_tape(s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let name = tape_name(&s.db, &s.user, &json_body(&headers, &body)?, None)?;
    s.db.execute(
        "INSERT INTO playlists (user_id, name) VALUES (?1, ?2)",
        params![s.user.id, name],
    )?;
    Ok(ok_json(
        &json!({"key": s.db.last_insert_rowid().to_string(), "name": name, "kind": "user", "count": 0}),
    ))
}

pub async fn rename_tape(Id(pid): Id, s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    tape(&s.db, s.user.id, pid, false)?.or_404()?;
    let name = tape_name(&s.db, &s.user, &json_body(&headers, &body)?, Some(pid))?;
    s.db.execute("UPDATE playlists SET name = ?1 WHERE id = ?2", params![name, pid])?;
    Ok(ok_json(&json!({"key": pid.to_string(), "name": name})))
}

/// Into the trash (undone by restore): its songs stay, its track list is kept until purged.
pub async fn delete_tape(Id(pid): Id, s: Session) -> Result<Response, Abort> {
    tape(&s.db, s.user.id, pid, false)?.or_404()?;
    s.db.execute(
        "UPDATE playlists SET deleted_at = ?1 WHERE id = ?2",
        params![db_stamp(now()), pid],
    )?;
    trash::purge(&s.db, &s.app.config)?;
    Ok(no_content())
}

pub async fn restore_tape(Id(pid): Id, s: Session) -> Result<Response, Abort> {
    let name = tape(&s.db, s.user.id, pid, true)?.or_404_says("That tape isn't in the trash any more.")?;
    s.db.execute("UPDATE playlists SET deleted_at = NULL WHERE id = ?1", [pid])?;
    Ok(ok_json(&json!({"key": pid.to_string(), "name": name, "kind": "user"})))
}

pub async fn add_to_tape(Id(pid): Id, s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let name = tape(&s.db, s.user.id, pid, false)?.or_404()?;
    let track_id = json_body(&headers, &body)?.get("track_id").and_then(Value::as_i64);
    match track_id {
        Some(t) => file(&s.db, t)?,
        None => None,
    }
    .or_404_says("That song isn't in the library any more.")?;
    let (on, last) = one(
        &s.db,
        "SELECT count(*) FILTER (WHERE track_id = ?2), max(position) FROM playlist_tracks WHERE playlist_id = ?1",
        params![pid, track_id],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?)),
    )?
    .unwrap_or_default();
    if on > 0 {
        return Ok(ok_json(&json!({"added": false, "tape": name})));
    }
    s.db.execute(
        "INSERT INTO playlist_tracks (playlist_id, track_id, position) VALUES (?1, ?2, ?3)",
        params![pid, track_id, last.unwrap_or(0) + 1],
    )?;
    Ok(ok_json(&json!({"added": true, "tape": name})))
}

pub async fn remove_from_tape(Path((raw, raw_track)): Path<(String, String)>, s: Session) -> Result<Response, Abort> {
    let (pid, track_id) = (id(&raw)?, id(&raw_track)?);
    tape(&s.db, s.user.id, pid, false)?.or_404()?;
    s.db.execute(
        "DELETE FROM playlist_tracks WHERE playlist_id = ?1 AND track_id = ?2",
        [pid, track_id],
    )?;
    Ok(no_content())
}

pub async fn reorder_tape(Id(pid): Id, s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    tape(&s.db, s.user.id, pid, false)?.or_404()?;
    let ids = int_list(&json_body(&headers, &body)?, "track_ids");
    let mut stmt =
        s.db.prepare_cached("UPDATE playlist_tracks SET position = ?1 WHERE playlist_id = ?2 AND track_id = ?3")?;
    for (pos, tid) in ids.iter().enumerate() {
        stmt.execute(params![pos as i64, pid, tid])?;
    }
    Ok(no_content())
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

/// Write these fields to the songs' rows (one UPDATE) and their files' tags; how many tag
/// writes failed. The database is what counts either way.
fn apply(
    app: &App,
    conn: &Connection,
    songs: &[(i64, String)],
    changes: &[(Field, Sql, String)],
) -> rusqlite::Result<usize> {
    if songs.is_empty() || changes.is_empty() {
        return Ok(0);
    }
    let sets: Vec<String> = changes
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{} = ?{}", c.0.column(), i + 1))
        .collect();
    let ids: Vec<i64> = songs.iter().map(|s| s.0).collect();
    conn.execute(
        &format!("UPDATE tracks SET {} WHERE id IN ({})", sets.join(", "), id_list(&ids)),
        params_from_iter(changes.iter().map(|c| &c.1)),
    )?;
    let fields: Vec<(Field, &str)> = changes.iter().map(|c| (c.0, c.2.as_str())).collect();
    let mut failures = 0;
    for (_, file_path) in songs {
        if let Err(e) = tags::set(&app.config.music_dir.join(file_path), &fields) {
            failures += 1;
            eprintln!("tag write failed for {file_path}: {e}");
        }
    }
    Ok(failures)
}

/// A text change: the column takes the text or NULL when it's blank, the tag the text.
fn text_change(field: Field, value: Option<String>) -> (Field, Sql, String) {
    let value = value.filter(|v| !v.is_empty());
    (
        field,
        value.clone().map_or(Sql::Null, Sql::Text),
        value.unwrap_or_default(),
    )
}

fn number_change(field: Field, value: Option<i64>) -> (Field, Sql, String) {
    (
        field,
        value.map_or(Sql::Null, Sql::Integer),
        value.map(|v| v.to_string()).unwrap_or_default(),
    )
}

/// Edit one song's title, artist, album, track number, year or genre, in the database and
/// the file's tag. Exactly what was typed: no snapping onto another artist's spelling.
pub async fn update_track(Id(track_id): Id, s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    let file_path = file(&s.db, track_id)?.or_404()?;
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
    let mut changes = Vec::new();
    if title.is_some() {
        changes.push(text_change(Field::Title, title));
    }
    for (key, field) in [
        ("artist", Field::Artist),
        ("album", Field::Album),
        ("genre", Field::Genre),
    ] {
        if has(key) {
            changes.push(text_change(field, text_field(&data, key)));
        }
    }
    if has("track_no") {
        changes.push(number_change(Field::TrackNumber, track_no));
    }
    if has("year") {
        changes.push(number_change(Field::Date, year));
    }
    let old_album: Option<String> = one(&s.db, "SELECT album FROM tracks WHERE id = ?1", [track_id], |r| {
        r.get(0)
    })?
    .flatten();
    apply(&s.app, &s.db, &[(track_id, file_path)], &changes)?;
    let new_album: Option<String> = one(&s.db, "SELECT album FROM tracks WHERE id = ?1", [track_id], |r| {
        r.get(0)
    })?
    .flatten();
    if new_album != old_album {
        refresh_album(&s.db, old_album.as_deref())?;
        refresh_album(&s.db, new_album.as_deref())?;
        if new_album.is_none() {
            s.db.execute(
                "UPDATE tracks SET album_loudness_lufs = NULL, album_peak_db = NULL WHERE id = ?1",
                [track_id],
            )?;
        }
    }
    Ok(ok_json(&song(&s.db, track_id)?.or_404()?))
}

/// Rename an artist across the library, merging onto a spelling that already exists.
/// Answers with the songs moved, so it can be undone.
pub async fn rename_artist(s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    require_admin(&s.app, &s.user, RENAME_ARTIST)?;
    let data = json_body(&headers, &body)?;
    let (old, new) = (
        text_field(&data, "old").unwrap_or_default(),
        text_field(&data, "new").unwrap_or_default(),
    );
    if old.is_empty() || new.is_empty() {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Type the artist's new name."));
    }
    let songs = files(&s.db, "t.artist = ?1", &[&old])?;
    if songs.is_empty() {
        return Err(Abort::says(
            StatusCode::NOT_FOUND,
            "That artist isn't in the library any more.",
        ));
    }
    let name = resolve_artist(&s.db, &old, &new)?;
    if name == old {
        return Ok(ok_json(
            &json!({"name": old, "updated": 0, "track_ids": [], "tag_failures": 0}),
        ));
    }
    let failures = apply(&s.app, &s.db, &songs, &[text_change(Field::Artist, Some(name.clone()))])?;
    let ids: Vec<i64> = songs.iter().map(|s| s.0).collect();
    Ok(ok_json(
        &json!({"name": name, "updated": songs.len(), "track_ids": ids, "tag_failures": failures}),
    ))
}

/// Set the artist on exactly these songs (undoing a rename or merge).
pub async fn set_tracks_artist(s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    require_admin(&s.app, &s.user, RENAME_ARTIST)?;
    let data = json_body(&headers, &body)?;
    let (ids, name) = (
        int_list(&data, "track_ids"),
        text_field(&data, "artist").unwrap_or_default(),
    );
    if ids.is_empty() || name.is_empty() {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Nothing to change."));
    }
    let songs = files(&s.db, &format!("t.id IN ({})", id_list(&ids)), &[])?;
    let failures = apply(&s.app, &s.db, &songs, &[text_change(Field::Artist, Some(name))])?;
    Ok(ok_json(&json!({"updated": songs.len(), "tag_failures": failures})))
}

/// Rename an album and/or set one artist on all its songs, in the database and the tags.
pub async fn edit_album(s: Session, headers: HeaderMap, body: Bytes) -> Result<Response, Abort> {
    require_admin(&s.app, &s.user, EDIT_ALBUM)?;
    let data = json_body(&headers, &body)?;
    let album = text_field(&data, "album").unwrap_or_default();
    let (name, artist) = (
        text_field(&data, "name").filter(|s| !s.is_empty()),
        text_field(&data, "artist").filter(|s| !s.is_empty()),
    );
    if album.is_empty() || (name.is_none() && artist.is_none()) {
        return Err(Abort::says(StatusCode::BAD_REQUEST, "Nothing to change."));
    }
    let songs = files(&s.db, "t.album = ?1", &[&album])?;
    if songs.is_empty() {
        return Err(Abort::says(
            StatusCode::NOT_FOUND,
            "That album isn't in the library any more.",
        ));
    }
    let mut changes = Vec::new();
    if name.is_some() {
        changes.push(text_change(Field::Album, name.clone()));
    }
    if artist.is_some() {
        changes.push(text_change(Field::Artist, artist));
    }
    apply(&s.app, &s.db, &songs, &changes)?;
    Ok(ok_json(
        &json!({"album": name.unwrap_or(album), "updated": songs.len()}),
    ))
}

/// Embed a cover in the song's file and key its thumbnail by the file's new hash.
fn set_cover(app: &App, conn: &Connection, track_id: i64, file_path: &str, jpeg: &[u8]) -> anyhow::Result<()> {
    let path = app.config.music_dir.join(file_path);
    tags::embed_cover(&path, jpeg)?;
    let (hash, size) = tags::file_hash(&path)?;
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
pub async fn album_cover(s: Session, mut form: Multipart) -> Result<Response, Abort> {
    require_admin(&s.app, &s.user, EDIT_ALBUM)?;
    let bad = || Abort::new(StatusCode::BAD_REQUEST);
    let (mut album, mut upload) = (String::new(), None);
    while let Some(field) = form.next_field().await.map_err(|_| bad())? {
        match field.name() {
            Some("album") if album.is_empty() => album = field.text().await.unwrap_or_default().trim().to_string(),
            Some("cover") if upload.is_none() && field.file_name().is_some_and(|f| !f.is_empty()) => {
                upload = Some(field.bytes().await.map_err(|_| bad())?)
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
    let songs = files(&s.db, "t.album = ?1", &[&album])?;
    if songs.is_empty() {
        return Err(Abort::says(
            StatusCode::NOT_FOUND,
            "That album isn't in the library any more.",
        ));
    }
    for (track_id, file_path) in &songs {
        set_cover(&s.app, &s.db, *track_id, file_path, &jpeg)?;
    }
    Ok(ok_json(
        &json!({"album": album, "updated": songs.len(), "cover_id": songs[0].0}),
    ))
}

/// Into the trash (undone by restore); its tape links and plays wait until the purge.
pub async fn delete_track(Id(track_id): Id, s: Session) -> Result<Response, Abort> {
    require_admin(&s.app, &s.user, DELETE_SONGS)?;
    let file_path = file(&s.db, track_id)?.or_404()?;
    trash::trash_track(&s.db, &s.app.config, track_id, &file_path)?;
    trash::purge(&s.db, &s.app.config)?;
    Ok(no_content())
}

pub async fn restore_track(Id(track_id): Id, s: Session) -> Result<Response, Abort> {
    require_admin(&s.app, &s.user, DELETE_SONGS)?;
    let file_path: String = one(
        &s.db,
        "SELECT file_path FROM tracks WHERE id = ?1 AND deleted_at IS NOT NULL",
        [track_id],
        |r| r.get(0),
    )?
    .or_404_says("That song isn't in the trash any more.")?;
    trash::restore_track(&s.db, &s.app.config, track_id, &file_path)?;
    Ok(ok_json(&song(&s.db, track_id)?.or_404()?))
}
