//! What a song is called and where it belongs:
//!
//! 1. `name`: the model reads the title and artist from what the site says, and the artist
//!    takes the spelling the library has.
//! 2. `place`: one MusicBrainz lookup gives the album, track number, disc and year.
//!
//! A rip takes both (`tidy`); the library pass only places, filling what's empty. Also here:
//! covers set on songs.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::albums;
use crate::art::{self, Place};
use crate::config::Config;
use crate::correct::{self, Clues};
use crate::db::{Pool, rows, tuple};
use crate::json::text;
use crate::library::{LIVE, artist_albums, distinct_artists, refresh_album};
use crate::tags::{self, Field, Tags};
use crate::text::{filled, norm_artist, reconcile_artist};
use crate::{images, scan};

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

/// What a rip's site says of it, and the title of the playlist it was in.
#[derive(Default)]
pub struct Source {
    pub url: Option<String>,
    pub video: Option<String>,
    pub channel: Option<String>,
    pub track: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub year: Option<i64>,
    pub playlist: String,
}

impl Source {
    /// What the .info.json yt-dlp wrote says.
    pub fn read(info: &Path) -> Source {
        let data: Value =
            std::fs::read(info).ok().and_then(|raw| serde_json::from_slice(&raw).ok()).unwrap_or_default();
        let s = |key| text(&data, key);
        Source {
            url: s("webpage_url"),
            video: s("title"),
            channel: s("channel").or_else(|| s("uploader")),
            track: s("track"),
            artist: s("artist").or_else(|| s("creator")),
            album: s("album"),
            year: data["release_year"].as_i64().filter(|y| *y != 0),
            ..Default::default()
        }
    }
}

/// A song's title and artist, and whether the model still has to be asked.
async fn name(pool: &Arc<Pool>, source: &Source) -> anyhow::Result<(String, String, bool)> {
    let or_blank = |s: &Option<String>| s.clone().unwrap_or_default();
    let (video, channel) = (or_blank(&source.video), or_blank(&source.channel));
    let clues = Clues {
        video: &video,
        channel: &channel,
        track: source.track.as_deref().unwrap_or(""),
        artist: source.artist.as_deref().unwrap_or(""),
    };
    let asked = correct::names(&clues).await;
    let missed = asked.is_err();
    let (title, artist) = asked.unwrap_or_else(|e| {
        eprintln!("the model couldn't be asked about {video} ({e})");
        (None, None)
    });
    let title = title.or_else(|| source.track.clone()).unwrap_or(video);
    let artist = artist.or_else(|| source.artist.clone()).unwrap_or(channel);
    Ok((title, reconcile_artist(&artist, &distinct_artists(&*pool.get()?)?), missed))
}

/// The song's place, if it has one. Err when MusicBrainz couldn't be asked.
async fn place(
    config: &Config,
    pool: &Arc<Pool>,
    title: &str,
    artist: &str,
    album: Option<&str>,
    playlist: &str,
) -> anyhow::Result<Option<Place>> {
    let places = if config.art_lookup && !artist.is_empty() { art::places(artist, title).await? } else { Vec::new() };
    Ok(albums::choose(&places, album, playlist, &artist_albums(&*pool.get()?, artist)?))
}

fn place_tags(place: Place) -> [(Field, String); 4] {
    let number = |n: Option<i64>| n.map(|n| n.to_string()).unwrap_or_default();
    [
        (Field::Album, place.album),
        (Field::TrackNumber, number(place.track_no)),
        (Field::Disc, number(place.disc_no)),
        (Field::Date, number(place.year)),
    ]
}

/// Name and place a rip, in its file's tags, with its album's cover. True when the model or
/// MusicBrainz didn't answer: the song is asked about again later, and has no place till then.
pub async fn tidy(config: &Config, pool: &Arc<Pool>, path: &Path, source: &Source) -> anyhow::Result<bool> {
    let (title, artist, mut missed) = name(pool, source).await?;
    let said = Place { album: source.album.clone().unwrap_or_default(), year: source.year, ..Default::default() };
    let mut fields = vec![(Field::Title, title.clone()), (Field::Artist, artist.clone())];
    fields.extend(place_tags(said));
    if !missed {
        match place(config, pool, &title, &artist, source.album.as_deref(), &source.playlist).await {
            Ok(place) => fields.extend(place_tags(place.unwrap_or_default())),
            Err(e) => {
                eprintln!("{title} couldn't be placed: {e:#}");
                missed = true;
            }
        }
    }
    tags::update(path, &fields, false)?;
    if !missed
        && config.art_lookup
        && let Some(jpeg) = cover_for(path).await
    {
        let _ = tags::embed_cover(path, &jpeg);
    }
    Ok(missed)
}

/// The cover MusicBrainz has for a file's album, when its tags name one it knows.
async fn cover_for(path: &Path) -> Option<Vec<u8>> {
    let tags = Tags::read(path);
    art::fetch_cover(&filled(tags.artist)?, &filled(tags.album)?).await
}

#[derive(Default)]
struct Progress {
    running: bool,
    done: usize,
    total: usize,
    unplaced: usize,
}

static PASS: Mutex<Progress> = Mutex::new(Progress { running: false, done: 0, total: 0, unplaced: 0 });

fn note(f: impl FnOnce(&mut Progress)) {
    if let Ok(mut p) = PASS.lock() {
        f(&mut p);
    }
}

/// How the library pass is doing: songs done of those it took on, and how many are still
/// on no album after it.
pub fn enrich_state() -> Value {
    let p = PASS.lock().map(|p| (p.running, p.done, p.total, p.unplaced)).unwrap_or_default();
    json!({"running": p.0, "done": p.1, "total": p.2, "unplaced": p.3})
}

/// Start the library pass in the background unless it's running already.
pub fn start_enrich(config: Arc<Config>, pool: Arc<Pool>) {
    let Ok(mut p) = PASS.lock() else { return };
    if p.running {
        return;
    }
    *p = Progress { running: true, ..Default::default() };
    drop(p);
    tokio::spawn(async move {
        let pass = async {
            reconcile_artists(&*pool.get()?, &config)?;
            fill_missing(&config, &pool).await
        };
        if let Err(e) = pass.await {
            eprintln!("the library metadata pass failed: {e:#}");
        }
        note(|p| p.running = false);
    });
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
        let target = first.entry(norm_artist(&artist)).or_insert_with(|| artist.clone()).clone();
        if target == artist {
            continue;
        }
        let files =
            rows(conn, &format!("SELECT t.file_path FROM tracks t WHERE {LIVE} AND t.artist = ?1"), [&artist], |r| {
                r.get::<_, String>(0)
            })?;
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

/// Album, track number, disc and year for every song missing one, never overwriting what's
/// there.
async fn fill_missing(config: &Config, pool: &Arc<Pool>) -> anyhow::Result<()> {
    let songs = rows(
        &*pool.get()?,
        &format!(
            "SELECT t.id, t.file_path, t.title, coalesce(t.artist, ''), nullif(t.album, '') FROM tracks t WHERE {LIVE} \
             AND (t.album IS NULL OR t.album = '' OR t.track_no IS NULL OR t.disc_no IS NULL OR t.year IS NULL) ORDER BY t.id"
        ),
        [],
        tuple::<(i64, String, String, String, Option<String>)>,
    )?;
    note(|p| p.total = songs.len());
    for (id, file, title, artist, album) in songs {
        match place(config, pool, &title, &artist, album.as_deref(), "").await {
            Ok(Some(place)) => fill(&*pool.get()?, config, id, &file, place)?,
            Ok(None) => note(|p| p.unplaced += 1),
            Err(e) => eprintln!("{title} couldn't be placed: {e:#}"),
        }
        note(|p| p.done += 1);
    }
    Ok(())
}

/// Put a song in its place, in its row and its tags, wherever they're empty.
fn fill(conn: &Connection, config: &Config, id: i64, file: &str, place: Place) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE tracks SET album = coalesce(nullif(album, ''), ?2), track_no = coalesce(track_no, ?3), \
         disc_no = coalesce(disc_no, ?4), year = coalesce(year, ?5) WHERE id = ?1",
        params![id, place.album, place.track_no, place.disc_no, place.year],
    )?;
    refresh_album(conn, Some(&place.album))?;
    if let Err(e) = tags::update(&config.music_dir.join(file), &place_tags(place), true) {
        eprintln!("the tags of {file} couldn't be written: {e:#}");
    }
    Ok(())
}
