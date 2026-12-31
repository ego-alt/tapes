//! Library-side metadata care: covers set on songs, and the pass over the whole library for
//! what rips left missing (year, genre, album, disc). Each writes the file's tags and keeps
//! the row (and cover thumbnail) in step; the row stays the record when a file can't take them.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::config::Config;
use crate::correct::{self, Meta};
use crate::db::{Pool, rows};
use crate::library::{LIVE, artist_albums};
use crate::tags::{self, Field, Tags};
use crate::text::norm_artist;
use crate::{albums, art, images, llm, scan};

/// Embed a cover in the song's file and key its thumbnail by the file's new hash. Whether
/// the thumbnail could be made.
pub fn set_cover(
    conn: &Connection,
    config: &Config,
    track_id: i64,
    file_path: &str,
    jpeg: &[u8],
) -> anyhow::Result<bool> {
    let path = config.music_dir.join(file_path);
    tags::embed_cover(&path, jpeg)?;
    let (hash, size) = tags::file_hash(&path)?;
    let mtime = scan::mtime(&std::fs::metadata(&path)?);
    let has_cover = images::write_thumbnail(jpeg, &config.cover_dir(), &hash);
    conn.execute(
        "UPDATE tracks SET file_hash = ?1, size_bytes = ?2, mtime = ?3, has_cover = ?4 WHERE id = ?5",
        params![hash, size as i64, mtime, has_cover, track_id],
    )?;
    Ok(has_cover)
}

#[derive(Default)]
struct Progress {
    running: bool,
    done: usize,
    total: usize,
    unsure: usize,
}

static PASS: Mutex<Progress> = Mutex::new(Progress {
    running: false,
    done: 0,
    total: 0,
    unsure: 0,
});

fn note(f: impl FnOnce(&mut Progress)) {
    if let Ok(mut p) = PASS.lock() {
        f(&mut p);
    }
}

/// How the library pass is doing: songs done of those it took on, and how many still lack
/// a year or genre after it.
pub fn enrich_state() -> Value {
    let p = PASS
        .lock()
        .map(|p| (p.running, p.done, p.total, p.unsure))
        .unwrap_or_default();
    json!({"running": p.0, "done": p.1, "total": p.2, "unsure": p.3})
}

/// Start the library pass in the background unless it's running already.
pub fn start_enrich(config: Arc<Config>, pool: Arc<Pool>) -> bool {
    let Ok(mut p) = PASS.lock() else { return false };
    if p.running {
        return false;
    }
    *p = Progress {
        running: true,
        ..Default::default()
    };
    drop(p);
    tokio::spawn(async move {
        if let Err(e) = enrich(&config, &pool).await {
            eprintln!("the library metadata pass failed: {e:#}");
        }
        note(|p| p.running = false);
    });
    true
}

async fn enrich(config: &Config, pool: &Arc<Pool>) -> anyhow::Result<()> {
    reconcile_artists(&*pool.get()?, config)?;
    fill_missing(config, pool).await
}

/// Snap artist spellings onto the library's first-seen one when they normalise alike
/// (casing and punctuation, never fuzzy), in the rows and the files, so one act stops
/// splitting into two shelves.
fn reconcile_artists(conn: &Connection, config: &Config) -> anyhow::Result<usize> {
    let spellings = rows(
        conn,
        &format!(
            "SELECT t.artist FROM tracks t WHERE {LIVE} AND t.artist IS NOT NULL GROUP BY t.artist ORDER BY min(t.id)"
        ),
        [],
        |r| r.get::<_, String>(0),
    )?;
    let mut first: HashMap<String, String> = HashMap::new();
    let mut changed = 0;
    for artist in spellings {
        let target = first
            .entry(norm_artist(&artist))
            .or_insert_with(|| artist.clone())
            .clone();
        if target == artist {
            continue;
        }
        let files = rows(
            conn,
            &format!("SELECT t.file_path FROM tracks t WHERE {LIVE} AND t.artist = ?1"),
            [&artist],
            |r| r.get::<_, String>(0),
        )?;
        conn.execute(
            &format!(
                "UPDATE tracks SET artist = ?1 WHERE id IN (SELECT t.id FROM tracks t WHERE {LIVE} AND t.artist = ?2)"
            ),
            params![target, artist],
        )?;
        for file in &files {
            let _ = tags::update(&config.music_dir.join(file), &[(Field::Artist, target.clone())], false);
        }
        changed += files.len();
    }
    if changed > 0 {
        eprintln!("snapped {changed} song(s) onto one artist spelling");
    }
    Ok(changed)
}

struct Song {
    id: i64,
    file: String,
    title: String,
    artist: Option<String>,
    album: Option<String>,
    year: Option<i64>,
    disc_no: Option<i64>,
    genre: Option<String>,
}

/// Save what the pass found for these songs, in their rows and (where empty) their tags.
fn settle(conn: &Connection, config: &Config, songs: &[Song], which: &[usize]) -> rusqlite::Result<()> {
    for s in which.iter().map(|&i| &songs[i]) {
        conn.execute(
            "UPDATE tracks SET year = ?2, genre = ?3, disc_no = ?4, album = ?5 WHERE id = ?1",
            params![s.id, s.year, s.genre, s.disc_no, s.album],
        )?;
        let fields = [
            (Field::Date, s.year.map(|y| y.to_string()).unwrap_or_default()),
            (Field::Genre, s.genre.clone().unwrap_or_default()),
            (Field::Disc, s.disc_no.map(|d| d.to_string()).unwrap_or_default()),
            (Field::Album, s.album.clone().unwrap_or_default()),
        ];
        let _ = tags::update(&config.music_dir.join(&s.file), &fields, true);
    }
    note(|p| p.done += which.len());
    Ok(())
}

/// Year, genre, album and disc for every song missing one, never overwriting what's there:
/// each file's own tags, then per album what its other songs have, MusicBrainz's year and
/// one question to the model; a song without an album gets its own question. The model's
/// answers count only where it was certain.
async fn fill_missing(config: &Config, pool: &Arc<Pool>) -> anyhow::Result<()> {
    let filled = |v: &Option<String>| v.as_deref().is_some_and(|v| !v.is_empty());
    let mut songs = rows(
        &*pool.get()?,
        &format!(
            "SELECT t.id, t.file_path, t.title, t.artist, t.album, t.year, t.disc_no, t.genre FROM tracks t WHERE {LIVE} \
             AND (t.year IS NULL OR t.disc_no IS NULL OR t.genre IS NULL OR t.genre = '' OR t.album IS NULL OR t.album = '') ORDER BY t.id"
        ),
        [],
        |r| {
            Ok(Song {
                id: r.get(0)?,
                file: r.get(1)?,
                title: r.get(2)?,
                artist: r.get(3)?,
                album: r.get(4)?,
                year: r.get(5)?,
                disc_no: r.get(6)?,
                genre: r.get(7)?,
            })
        },
    )?;
    note(|p| p.total = songs.len());
    {
        let db = pool.get()?;
        for s in &mut songs {
            let tags = Tags::read(&config.music_dir.join(&s.file));
            s.year = s.year.or(tags.year);
            s.disc_no = s.disc_no.or(tags.disc_no);
            if !filled(&s.genre) {
                s.genre = tags.genre.filter(|g| !g.is_empty()).or(s.genre.take());
            }
            db.execute(
                "UPDATE tracks SET year = ?2, disc_no = ?3, genre = ?4 WHERE id = ?1",
                params![s.id, s.year, s.disc_no, s.genre],
            )?;
        }
    }
    let mut order: Vec<(String, String)> = Vec::new();
    let mut albums: HashMap<(String, String), Vec<usize>> = HashMap::new();
    let mut loose = Vec::new();
    for (i, s) in songs.iter().enumerate() {
        match s.album.clone().filter(|a| !a.is_empty()) {
            Some(album) => {
                let key = (s.artist.clone().unwrap_or_default(), album);
                if !albums.contains_key(&key) {
                    order.push(key.clone());
                }
                albums.entry(key).or_default().push(i);
            }
            None => loose.push(i),
        }
    }
    let mut model = llm::available();
    for key in order {
        let members = &albums[&key];
        let (artist, album) = (&key.0, &key.1);
        let mut year = members.iter().find_map(|&i| songs[i].year);
        let mut genre = members
            .iter()
            .find_map(|&i| songs[i].genre.clone().filter(|g| !g.is_empty()));
        if year.is_none() && !artist.is_empty() && config.art_lookup {
            year = art::year(artist, album).await;
        }
        if model && !artist.is_empty() && (year.is_none() || genre.is_none()) {
            match correct::album_facts(artist, album).await {
                Ok((y, g)) => {
                    year = year.or(y);
                    genre = genre.or(g);
                }
                Err(_) => model = false,
            }
        }
        for &i in members {
            let s = &mut songs[i];
            s.year = s.year.or(year);
            if !filled(&s.genre) {
                s.genre = genre.clone();
            }
        }
        settle(&*pool.get()?, config, &songs, members)?;
    }
    for i in loose {
        if model {
            let s = &songs[i];
            let meta = Meta {
                filename: Path::new(&s.file).file_stem().map(|f| f.to_string_lossy().into_owned()),
                title: Some(s.title.clone()),
                artist: s.artist.clone(),
                year: s.year,
                ..Default::default()
            };
            match correct::correct_track(&meta).await {
                Ok(Some(found)) => {
                    let existing = artist_albums(&*pool.get()?, s.artist.as_deref())?;
                    let s = &mut songs[i];
                    if let Some(album) = found.album {
                        s.album = Some(albums::reconcile_album(&album, &existing));
                    }
                    s.year = s.year.or(found.year);
                    if !filled(&s.genre) {
                        s.genre = found.genre.or(s.genre.take());
                    }
                    s.disc_no = s.disc_no.or(found.disc_no);
                }
                Ok(None) => {}
                Err(_) => model = false,
            }
        }
        settle(&*pool.get()?, config, &songs, &[i])?;
    }
    let unsure = songs.iter().filter(|s| s.year.is_none() || !filled(&s.genre)).count();
    note(|p| p.unsure = unsure);
    Ok(())
}
