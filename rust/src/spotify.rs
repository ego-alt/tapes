//! Bringing in a Spotify export (Account data or Extended streaming history: the zip, or
//! one of its JSON files). Each song of its playlists and Liked Songs matches a library song
//! on artist and title, cleaned as a rip is, a near spelling of the title allowed for the
//! same artist. Each playlist fills a tape in Spotify's order with what matched; what didn't
//! is wanted, and a background pass rips a couple at a time from YouTube (an "Artist -
//! Topic" upload first), slotting each into its tapes at its Spotify place once it lands.
//! Listening history becomes plays. Importing again merges.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, NaiveDateTime, Utc};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use crate::cleaning::{feat, re, sub, title_split};
use crate::clock::{db_stamp, parse_db};
use crate::db::{Pool, id_list, one, rows};
use crate::library::{LIBRARY_ORDER, LIVE, tracks};
use crate::text::norm_artist;
use crate::{jobs, json, search, youtube};

const PART_LIMIT: u64 = 256 * 1024 * 1024;
const MIN_PLAY_MS: i64 = 30_000;
const RIPPING_AT_ONCE: i64 = 2;
const NEAR: f64 = 0.8;

fn artist_key(artist: &str) -> String {
    let n = norm_artist(artist);
    n.strip_prefix("official").unwrap_or(&n).to_string()
}

fn title_key(title: &str) -> String {
    let t = sub(feat(), &sub(re!(r"\s*[(\[].*?[)\]]"), title, ""), "");
    let split = crate::cleaning::caps(title_split(), &t).map(|m| crate::cleaning::group(&m, 1).to_string());
    let w = search::words(split.as_deref().unwrap_or(&t));
    if w.is_empty() { search::words(title) } else { w }.join(" ")
}

pub fn song_key(artist: &str, title: &str) -> String {
    format!("{}|{}", artist_key(artist), title_key(title))
}

#[derive(Clone)]
struct Song {
    artist: String,
    title: String,
    album: Option<String>,
}

/// A playlist's name and its songs.
type List = (String, Vec<Song>);

struct Played {
    song: Song,
    at: DateTime<Utc>,
}

fn song(d: &Value) -> Option<Song> {
    let pick = |keys: [&str; 3]| keys.iter().find_map(|k| d.get(*k).filter(|v| json::truthy(v)).cloned());
    let title = pick(["trackName", "track", "master_metadata_track_name"])?;
    let artist = pick(["artistName", "artist", "master_metadata_album_artist_name"])?;
    let album = pick(["albumName", "album", "master_metadata_album_album_name"]);
    let (title, artist) = (title.as_str()?.trim(), artist.as_str()?.trim());
    if title.is_empty() || artist.is_empty() {
        return None;
    }
    Some(Song {
        artist: artist.into(),
        title: title.into(),
        album: album.and_then(|a| a.as_str().map(|a| a.trim().to_string())),
    })
}

fn when(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .map(|t| t.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            [
                "%Y-%m-%d %H:%M",
                "%Y-%m-%d %H:%M:%S",
                "%Y-%m-%dT%H:%M:%S",
                "%Y-%m-%dT%H:%M",
            ]
            .iter()
            .find_map(|f| NaiveDateTime::parse_from_str(text, f).ok())
            .map(|n| n.and_utc())
        })
}

fn played(d: &Value) -> Option<Played> {
    let song = song(d)?;
    let at = d.get("ts").or(d.get("endTime")).and_then(Value::as_str)?;
    let ms = d.get("ms_played").or(d.get("msPlayed")).and_then(Value::as_i64)?;
    (ms >= MIN_PLAY_MS).then_some(())?;
    Some(Played { song, at: when(at)? })
}

/// The export's playlist, library and history files, parsed.
fn documents(upload: &[u8]) -> Result<Vec<Value>, String> {
    let unreadable = || "That file couldn't be read as a Spotify export.".to_string();
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(upload)) else {
        return serde_json::from_slice(upload)
            .map(|d| vec![d])
            .map_err(|_| unreadable());
    };
    let mut docs = Vec::new();
    for i in 0..zip.len() {
        let mut part = zip.by_index(i).map_err(|_| unreadable())?;
        if !re!(r"(?i)(^|/)(playlist\d*|yourlibrary|streaming_?history[^/]*)\.json$")
            .is_match(part.name())
            .unwrap_or(false)
        {
            continue;
        }
        if part.size() > PART_LIMIT {
            return Err(format!("{} is too large to read.", part.name()));
        }
        let mut raw = Vec::with_capacity(part.size() as usize);
        part.read_to_end(&mut raw).map_err(|_| unreadable())?;
        docs.push(serde_json::from_slice(&raw).map_err(|_| unreadable())?);
    }
    Ok(docs)
}

/// The playlists (Liked Songs among them) as (name, songs), and the plays.
fn parse(upload: &[u8]) -> Result<(Vec<List>, Vec<Played>), String> {
    let (mut lists, mut history) = (Vec::new(), Vec::new());
    for doc in documents(upload)? {
        if let Some(pls) = doc.get("playlists").and_then(Value::as_array) {
            for pl in pls {
                let name = match &pl["name"] {
                    v if !json::truthy(v) => "Spotify playlist".into(),
                    Value::String(s) => s.trim().to_string(),
                    other => other.to_string(),
                };
                let items = pl["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|i| i.is_object())
                    .filter_map(|i| song(&i["track"]))
                    .collect();
                lists.push((name, items));
            }
        } else if let Some(saved) = doc.get("tracks").and_then(Value::as_array) {
            lists.push(("Liked Songs".into(), saved.iter().filter_map(song).collect()));
        } else if let Some(plays) = doc.as_array() {
            history.extend(plays.iter().filter_map(played));
        }
    }
    Ok((lists, history))
}

/// The library's songs by artist, then title, near spellings of the title allowed.
struct Library {
    by_artist: HashMap<String, HashMap<String, i64>>,
    found: HashMap<(String, String), Option<i64>>,
}

impl Library {
    fn read(conn: &Connection) -> rusqlite::Result<Library> {
        let mut by_artist: HashMap<String, HashMap<String, i64>> = HashMap::new();
        let all = rows(
            conn,
            &format!(
                "SELECT t.id, t.artist, t.title FROM tracks t WHERE {LIVE} AND t.artist IS NOT NULL ORDER BY t.id"
            ),
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
        )?;
        for (id, artist, title) in all {
            by_artist
                .entry(artist_key(&artist))
                .or_default()
                .entry(title_key(&title))
                .or_insert(id);
        }
        Ok(Library {
            by_artist,
            found: HashMap::new(),
        })
    }

    fn find(&mut self, artist: &str, title: &str) -> Option<i64> {
        let key = (artist.to_string(), title.to_string());
        if let Some(known) = self.found.get(&key) {
            return *known;
        }
        let empty = HashMap::new();
        let songs = self.by_artist.get(&artist_key(artist)).unwrap_or(&empty);
        let base = title_key(title);
        let query: Vec<String> = base.split_whitespace().map(String::from).collect();
        let best =
            songs
                .iter()
                .map(|(t, id)| (search::score(&query, &[t]), *id))
                .fold((0.0, None::<i64>), |best, (s, id)| {
                    if (s, Some(id)) > (best.0, best.1) {
                        (s, Some(id))
                    } else {
                        best
                    }
                });
        let hit = songs.get(&base).copied().or(if best.0 >= NEAR { best.1 } else { None });
        self.found.insert(key, hit);
        hit
    }
}

/// The list's tape, made when it has none: its name, with "(Spotify)" when you have a tape by that name.
fn list_tape(conn: &Connection, list_id: i64) -> rusqlite::Result<i64> {
    let (uid, name, pid): (i64, String, Option<i64>) = conn.query_row(
        "SELECT user_id, name, playlist_id FROM spotify_lists WHERE id = ?1",
        [list_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if let Some(pid) = pid
        && one(
            conn,
            "SELECT id FROM playlists WHERE id = ?1 AND deleted_at IS NULL",
            [pid],
            |r| r.get::<_, i64>(0),
        )?
        .is_some()
    {
        return Ok(pid);
    }
    let taken = one(
        conn,
        "SELECT 1 FROM playlists WHERE user_id = ?1 AND lower(name) = lower(?2) AND deleted_at IS NULL",
        params![uid, name],
        |r| r.get::<_, i64>(0),
    )?
    .is_some();
    let tape_name = if taken { format!("{name} (Spotify)") } else { name };
    let pid: i64 = conn.query_row(
        "INSERT INTO playlists (user_id, name) VALUES (?1, ?2) RETURNING id",
        params![uid, tape_name],
        |r| r.get(0),
    )?;
    conn.execute(
        "UPDATE spotify_lists SET playlist_id = ?1 WHERE id = ?2",
        params![pid, list_id],
    )?;
    Ok(pid)
}

fn list_songs(text: &str) -> Vec<i64> {
    serde_json::from_str(text).unwrap_or_default()
}

/// The list's tape set to what of it has matched or been ripped, in Spotify's order.
fn fill(conn: &Connection, list_id: i64, ids: &[i64]) -> rusqlite::Result<()> {
    let tape = list_tape(conn, list_id)?;
    let matched: HashMap<i64, i64> = rows(
        conn,
        &format!(
            "SELECT id, track_id FROM spotify_songs WHERE id IN ({}) AND track_id IS NOT NULL",
            id_list(ids)
        ),
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?
    .into_iter()
    .collect();
    conn.execute("DELETE FROM playlist_tracks WHERE playlist_id = ?1", [tape])?;
    let mut seen = HashSet::new();
    let order: Vec<i64> = ids
        .iter()
        .filter_map(|i| matched.get(i).copied())
        .filter(|t| seen.insert(*t))
        .collect();
    let mut add =
        conn.prepare_cached("INSERT INTO playlist_tracks (playlist_id, track_id, position) VALUES (?1, ?2, ?3)")?;
    for (n, track) in order.iter().enumerate() {
        add.execute(params![tape, track, n as i64])?;
    }
    Ok(())
}

/// Bring in an export: songs, tapes and plays. A message for people when it isn't one.
pub fn import_export(conn: &Connection, uid: i64, upload: &[u8]) -> Result<(), String> {
    let (lists, history) = parse(upload)?;
    if lists.is_empty() && history.is_empty() {
        return Err("That isn't a Spotify export: give the zip Spotify sent, or the JSON files in it.".into());
    }
    let run = || -> rusqlite::Result<()> {
        let tx = conn.unchecked_transaction()?;
        let mut library = Library::read(&tx)?;
        let mut songs: HashMap<String, (i64, Option<i64>)> = rows(
            &tx,
            "SELECT key, id, track_id FROM spotify_songs WHERE user_id = ?1",
            [uid],
            |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))),
        )?
        .into_iter()
        .collect();
        for (name, items) in &lists {
            let mut mine = Vec::new();
            for item in items {
                let key = song_key(&item.artist, &item.title);
                let (id, track) = match songs.get(&key) {
                    Some(known) => *known,
                    None => {
                        let id = tx.query_row(
                            "INSERT INTO spotify_songs (user_id, key, artist, title, album, missing) VALUES (?1, ?2, ?3, ?4, ?5, 0) RETURNING id",
                            params![uid, key, item.artist, item.title, item.album],
                            |r| r.get(0),
                        )?;
                        (id, None)
                    }
                };
                let track = track.or_else(|| library.find(&item.artist, &item.title));
                tx.execute(
                    "UPDATE spotify_songs SET track_id = ?2 WHERE id = ?1",
                    params![id, track],
                )?;
                songs.insert(key, (id, track));
                mine.push(id);
            }
            let mut seen = HashSet::new();
            mine.retain(|id| seen.insert(*id));
            let list_json = json::dumps(&json!(mine));
            let list_id = match one(
                &tx,
                "SELECT id FROM spotify_lists WHERE user_id = ?1 AND name = ?2",
                params![uid, name],
                |r| r.get::<_, i64>(0),
            )? {
                Some(id) => {
                    tx.execute(
                        "UPDATE spotify_lists SET songs = ?2 WHERE id = ?1",
                        params![id, list_json],
                    )?;
                    id
                }
                None => tx.query_row(
                    "INSERT INTO spotify_lists (user_id, name, songs) VALUES (?1, ?2, ?3) RETURNING id",
                    params![uid, name, list_json],
                    |r| r.get(0),
                )?,
            };
            fill(&tx, list_id, &mine)?;
        }
        if let Some(first) = history.iter().map(|p| p.at).min() {
            let counted: HashSet<(i64, DateTime<Utc>)> = rows(
                &tx,
                "SELECT track_id, played_at FROM plays WHERE user_id = ?1 AND played_at >= ?2",
                params![uid, db_stamp(first)],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )?
            .into_iter()
            .filter_map(|(t, at)| Some((t, parse_db(&at)?)))
            .collect();
            let new: HashSet<(i64, DateTime<Utc>)> = history
                .iter()
                .filter_map(|p| Some((library.find(&p.song.artist, &p.song.title)?, p.at)))
                .filter(|k| !counted.contains(k))
                .collect();
            let mut add = tx.prepare_cached("INSERT INTO plays (user_id, track_id, played_at) VALUES (?1, ?2, ?3)")?;
            for (track, at) in new {
                add.execute(params![uid, track, db_stamp(at)])?;
            }
        }
        tx.commit()
    };
    run().map_err(|e| {
        eprintln!("spotify import failed: {e}");
        "That file couldn't be read.".to_string()
    })
}

/// A wanted song has landed: into each of its tapes, after the songs Spotify has before it.
fn place(conn: &Connection, uid: i64, song_id: i64, track_id: i64) -> rusqlite::Result<()> {
    let found: HashSet<i64> = rows(
        conn,
        "SELECT id FROM spotify_songs WHERE user_id = ?1 AND track_id IS NOT NULL",
        [uid],
        |r| r.get(0),
    )?
    .into_iter()
    .collect();
    let lists = rows(
        conn,
        "SELECT id, songs FROM spotify_lists WHERE user_id = ?1",
        [uid],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
    )?;
    for (list_id, text) in lists {
        let ids = list_songs(&text);
        let Some(at) = ids.iter().position(|i| *i == song_id) else {
            continue;
        };
        let tape = list_tape(conn, list_id)?;
        let at = ids[..at].iter().filter(|i| found.contains(i)).count() as i64;
        conn.execute(
            "UPDATE playlist_tracks SET position = position + 1 WHERE playlist_id = ?1 AND position >= ?2",
            params![tape, at],
        )?;
        conn.execute(
            "INSERT INTO playlist_tracks (playlist_id, track_id, position) VALUES (?1, ?2, ?3)",
            params![tape, track_id, at],
        )?;
    }
    Ok(())
}

/// Songs whose rips have landed join their tapes; then YouTube is searched for the next
/// wanted songs and their rips queued, RIPPING_AT_ONCE for each person.
pub async fn wanted_pass(pool: &Arc<Pool>, send: &UnboundedSender<i64>) -> anyhow::Result<()> {
    {
        let db = pool.get()?;
        let landed = rows(
            &db,
            "SELECT s.id, s.user_id, j.track_id FROM spotify_songs s JOIN download_jobs j ON s.job_id = j.id \
             WHERE s.track_id IS NULL AND j.track_id IS NOT NULL",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)),
        )?;
        let tx = db.unchecked_transaction()?;
        for (song, uid, track) in landed {
            tx.execute(
                "UPDATE spotify_songs SET track_id = ?2 WHERE id = ?1",
                params![song, track],
            )?;
            place(&tx, uid, song, track)?;
        }
        tx.commit()?;
    }
    let (mut ripping, wanted) = {
        let db = pool.get()?;
        let ripping: HashMap<i64, i64> = rows(
            &db,
            "SELECT s.user_id, count(*) FROM spotify_songs s JOIN download_jobs j ON s.job_id = j.id \
             WHERE j.status IN ('queued', 'running') GROUP BY s.user_id",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
        .into_iter()
        .collect();
        let wanted = rows(
            &db,
            "SELECT id, user_id, artist, title FROM spotify_songs WHERE track_id IS NULL AND job_id IS NULL AND missing = 0 ORDER BY id",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )?;
        (ripping, wanted)
    };
    for (id, uid, artist, title) in wanted {
        if ripping.get(&uid).copied().unwrap_or(0) >= RIPPING_AT_ONCE {
            continue;
        }
        let Some(hits) = youtube::search(&format!("{artist} {title}"), 5).await else {
            return Ok(());
        };
        let best = hits
            .iter()
            .find(|r| r["channel"].as_str().is_some_and(|c| c.ends_with(" - Topic")))
            .or(hits.first());
        let db = pool.get()?;
        match best.and_then(|b| b["url"].as_str()) {
            None => {
                db.execute("UPDATE spotify_songs SET missing = 1 WHERE id = ?1", [id])?;
            }
            Some(url) => {
                let job = jobs::add(
                    &db,
                    &jobs::NewJob {
                        user_id: uid,
                        url,
                        kind: "music",
                        ..Default::default()
                    },
                )?;
                db.execute(
                    "UPDATE spotify_songs SET job_id = ?2, missing = 0 WHERE id = ?1",
                    params![id, job],
                )?;
                *ripping.entry(uid).or_default() += 1;
                let _ = send.send(job);
            }
        }
    }
    Ok(())
}

/// A wanted pass every minute.
pub async fn wanted_loop(pool: Arc<Pool>, send: UnboundedSender<i64>) {
    loop {
        if let Err(e) = wanted_pass(&pool, &send).await {
            eprintln!("the Spotify wanted pass failed: {e:#}");
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

/// What the imports brought: each tape and how much of it was found, the songs still wanted
/// (ripping, or not found when YouTube had nothing good), and the songs found.
pub fn summary(conn: &Connection, uid: i64) -> rusqlite::Result<Value> {
    let songs = rows(
        conn,
        "SELECT s.id, s.artist, s.title, s.track_id, s.missing, j.status FROM spotify_songs s \
         LEFT JOIN download_jobs j ON s.job_id = j.id WHERE s.user_id = ?1 ORDER BY s.id",
        [uid],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, bool>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        },
    )?;
    let found: HashSet<i64> = songs
        .iter()
        .filter(|s| s.3.is_some_and(|t| t != 0))
        .map(|s| s.0)
        .collect();
    let tapes: Vec<Value> = rows(
        conn,
        "SELECT name, playlist_id, songs FROM spotify_lists WHERE user_id = ?1 ORDER BY name",
        [uid],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, String>(2)?,
            ))
        },
    )?
    .into_iter()
    .map(|(name, pid, text)| {
        let ids = list_songs(&text);
        let hits = ids
            .iter()
            .collect::<HashSet<_>>()
            .iter()
            .filter(|i| found.contains(i))
            .count();
        json!({"name": name, "playlist_id": pid, "total": ids.len(), "found": hits})
    })
    .collect();
    let wanted: Vec<Value> = songs
        .iter()
        .filter(|s| s.3.is_none_or(|t| t == 0))
        .map(|s| {
            let status = if s.4 || s.5.as_deref() == Some("error") {
                "not found"
            } else if s.5.is_some() {
                "ripping"
            } else {
                "wanted"
            };
            json!({"artist": s.1, "title": s.2, "status": status})
        })
        .collect();
    let matched: Vec<i64> = songs.iter().filter_map(|s| s.3).filter(|t| *t != 0).collect();
    let matched = tracks(
        conn,
        &format!(
            "WHERE {LIVE} AND t.id IN ({}) ORDER BY {LIBRARY_ORDER}",
            id_list(&matched)
        ),
        &[],
    )?;
    Ok(json!({"songs": songs.len(), "tapes": tapes, "wanted": wanted, "matched": matched}))
}
