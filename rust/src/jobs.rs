//! The download queue: rips of links into the music library, and podcast episodes fetched
//! on demand, one at a time. Job state lives in the download_jobs table, which the panel
//! reads; the queue only carries ids.
//!
//! A rip: yt-dlp to mp3 in its own work folder; the same recording already in the library
//! is caught by fingerprint; the tags are cleaned (the rules, then the model), the album
//! decided from the playlist it came from, real cover art fetched; then it moves to
//! Artist/Album/NN Title.mp3, is indexed, measured, and put on its tape.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::albums::{self, Playlist};
use crate::cleaning::{clean_meta, clean_title};
use crate::clock::{db_stamp, now};
use crate::config::Config;
use crate::correct::{self, Correction, Meta, Source};
use crate::db::{Pool, one, rows, tuple};
use crate::json::text;
use crate::library::{LIVE, artist_albums, distinct_artists, place_on_tape};
use crate::llm;
use crate::tags::{self, Field, Tags};
use crate::text::{Shown, caps, filled, group, re, reconcile_artist, shown, stem, sub};
use crate::{art, audio, fingerprint, mp3, net, podcasts, run, scan, youtube};

/// Rips at a time: each keeps about one of the Pi's four cores busy.
const WORKERS: usize = 2;
const RIP_STALL: Duration = Duration::from_secs(600);
const PAUSE_RETRY: Duration = Duration::from_secs(60);
const RIP_GENERIC: &str = "Couldn't rip that link. It may be private, region-locked or not a video.";
const RIP_STALLED: &str = "That download stopped making progress, so it was cancelled. Try again later.";

const RIP_ERRORS: &[(&[&str], &str)] = &[
    (&["inside the home network"], "That link leads inside the home network, so Tapes won't fetch it."),
    (&["private video"], "This video is private."),
    (
        &["sign in to confirm your age", "age-restricted", "inappropriate for some users"],
        "This video is age-restricted, so it can't be ripped.",
    ),
    (&["available in your country", "geo restrict", "geo-restrict"], "This video isn't available in this region."),
    (&["unsupported url"], "That site or link isn't supported."),
    (
        &["video unavailable", "video is unavailable", "has been removed", "no longer available", "does not exist"],
        "This video is no longer available.",
    ),
    (
        &["confirm you're not a bot", "confirm you’re not a bot", "unable to download video data"],
        "YouTube refused the download. Try again later.",
    ),
    (&["http error 404", "http error 410"], "That page doesn't exist. Check the link."),
    (&["http error 401", "http error 403"], "That site wouldn't let the page be read."),
    (
        &[
            "unable to download webpage",
            "name or service not known",
            "timed out",
            "temporary failure in name resolution",
            "connection",
        ],
        "Couldn't reach that site. Check the connection and try again.",
    ),
];

/// yt-dlp's error output (or any failure) as a short message for people.
pub fn friendly_rip_error(text: &str) -> &'static str {
    let low = text.to_lowercase();
    if low.contains("no module named yt_dlp")
        || low.contains("no module named 'yt_dlp'")
        || low.contains("no such file or directory (os error 2)")
    {
        return "Ripping isn't set up on this server (yt-dlp is missing).";
    }
    RIP_ERRORS.iter().find(|(needles, _)| needles.iter().any(|n| low.contains(n))).map_or(RIP_GENERIC, |(_, m)| m)
}

/// Why queued jobs wait ("paused: the music disk has N GB free"), or None when there's room.
pub fn pause_message(config: &Config) -> Option<String> {
    let st = rustix::fs::statvfs(&config.music_dir).ok()?;
    let free = (st.f_bavail as f64) * (st.f_frsize as f64) / 1e9;
    (free < config.min_free_gb).then(|| format!("paused: the music disk has {free:.1} GB free"))
}

/// A job to queue.
#[derive(Default)]
pub struct NewJob<'a> {
    pub user_id: i64,
    pub url: &'a str,
    pub kind: &'a str,
    pub playlist_id: Option<i64>,
    pub episode_id: Option<i64>,
    pub source_playlist: Option<&'a Playlist>,
    pub playlist_index: Option<i64>,
}

/// Record a queued job; it runs once its id is sent to the worker. Its id.
pub fn add(conn: &Connection, job: &NewJob) -> rusqlite::Result<i64> {
    let source = job.source_playlist.and_then(|p| serde_json::to_value(p).ok()).map(|v| v.to_string());
    conn.prepare_cached(
        "INSERT INTO download_jobs (user_id, url, kind, playlist_id, episode_id, source_playlist, playlist_index, status, progress, dismissed) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'queued', 0, 0) RETURNING id",
    )?
    .query_row(params![job.user_id, job.url, job.kind, job.playlist_id, job.episode_id, source, job.playlist_index], |r| r.get(0))
}

/// Put back the jobs a restart cut off, and queue every waiting one.
pub fn start(
    config: Arc<Config>,
    pool: Arc<Pool>,
    send: &UnboundedSender<i64>,
    queued: UnboundedReceiver<i64>,
) -> Result<()> {
    let db = pool.get()?;
    db.execute("UPDATE download_jobs SET status = 'queued', message = '' WHERE status = 'running'", [])?;
    for id in rows(&db, "SELECT id FROM download_jobs WHERE status = 'queued' ORDER BY id", [], |r| r.get::<_, i64>(0))?
    {
        let _ = send.send(id);
    }
    let queued = Arc::new(tokio::sync::Mutex::new(queued));
    for _ in 0..WORKERS {
        tokio::spawn(work(Worker { config: config.clone(), pool: pool.clone() }, queued.clone()));
    }
    Ok(())
}

struct Worker {
    config: Arc<Config>,
    pool: Arc<Pool>,
}

struct Job {
    id: i64,
    kind: String,
    url: String,
    playlist_id: Option<i64>,
    episode_id: Option<i64>,
    source: Option<Playlist>,
    playlist_index: Option<i64>,
}

async fn work(w: Worker, queued: Arc<tokio::sync::Mutex<UnboundedReceiver<i64>>>) {
    loop {
        let Some(id) = queued.lock().await.recv().await else { break };
        if let Err(e) = w.process(id).await {
            eprintln!("job {id} failed: {e:#}");
            let message =
                e.downcast_ref::<Shown>().map_or_else(|| friendly_rip_error(&format!("{e:#}")).into(), |s| s.0.clone());
            if let Ok(db) = w.pool.get() {
                let _ = finish(&db, id, "error", &message, None);
                let _ = db.execute(
                    "UPDATE episodes SET status = 'new' WHERE status = 'downloading' \
                     AND id = (SELECT episode_id FROM download_jobs WHERE id = ?1)",
                    [id],
                );
            }
        }
    }
}

/// Close a job: what came of it (added, exists, duplicate, hidden or error), the message
/// for the panel, and the song it gave.
fn finish(conn: &Connection, id: i64, outcome: &str, message: &str, track_id: Option<i64>) -> rusqlite::Result<()> {
    let message: String = message.chars().take(300).collect();
    conn.execute(
        "UPDATE download_jobs SET status = CASE WHEN ?2 = 'error' THEN 'error' ELSE 'done' END, outcome = ?2, message = ?3, \
         finished_at = ?4, progress = CASE WHEN ?2 = 'error' THEN progress ELSE 100 END, track_id = coalesce(?5, track_id) \
         WHERE id = ?1",
        params![id, outcome, message, db_stamp(now()), track_id],
    )?;
    Ok(())
}

fn progress(pool: &Arc<Pool>, id: i64, pct: f64, message: Option<&str>) {
    let Ok(conn) = pool.get() else { return };
    let _ = conn.execute(
        "UPDATE download_jobs SET progress = ?2, message = coalesce(?3, message) WHERE id = ?1",
        params![id, pct, message],
    );
}

/// Put the job's song on the job's tape, if it has one.
/// A rip's step that has no percentage, after its title: "Holocene · tagging".
fn step(pool: &Arc<Pool>, id: i64, title: Option<&str>, what: &str) {
    progress(pool, id, 100.0, Some(&format!("{} · {what}", title.unwrap_or_default())));
}

/// Put a job's song on its tape: a playlist's songs in the playlist's order, however the
/// rips finish, just before the first later one already there.
fn link(conn: &Connection, job: &Job, track_id: i64) -> rusqlite::Result<()> {
    let Some(pid) = job.playlist_id else { return Ok(()) };
    let later: Option<i64> = match job.playlist_index {
        None => None,
        Some(index) => one(
            conn,
            "SELECT min(pt.position) FROM playlist_tracks pt JOIN download_jobs j \
             ON j.track_id = pt.track_id AND j.playlist_id = pt.playlist_id \
             WHERE pt.playlist_id = ?1 AND j.playlist_index > ?2 \
             AND j.source_playlist = (SELECT source_playlist FROM download_jobs WHERE id = ?3)",
            params![pid, index, job.id],
            |r| r.get(0),
        )?
        .flatten(),
    };
    place_on_tape(conn, pid, track_id, later)?;
    Ok(())
}

/// A song already ripped from this link (the same video, however the link is written).
pub(crate) fn find_existing(conn: &Connection, url: &str) -> rusqlite::Result<Option<(i64, String)>> {
    let exact = format!("SELECT t.id, t.title FROM tracks t WHERE {LIVE} AND t.source_url = ?1 ORDER BY t.id LIMIT 1");
    if let Some(song) = one(conn, &exact, [url], tuple)? {
        return Ok(Some(song));
    }
    let Some(vid) = youtube::video_id(url) else {
        return Ok(None);
    };
    let near = format!(
        "SELECT t.id, t.title, t.source_url FROM tracks t WHERE {LIVE} AND instr(t.source_url, ?1) > 0 ORDER BY t.id"
    );
    Ok(rows(conn, &near, [&vid], tuple::<(i64, String, String)>)?
        .into_iter()
        .find(|(_, _, source)| youtube::video_id(source).as_deref() == Some(vid.as_str()))
        .map(|(id, title, _)| (id, title)))
}

/// One path component from a tag: unsafe characters out, no leading dots (hidden files) or
/// trailing dots and spaces (Windows and SMB), at most 100 characters.
fn safe_part(text: &str) -> String {
    let part = sub(re!(r#"[\\/:*?"<>|\x00-\x1f]"#), text, "_");
    let part = part.trim().trim_start_matches('.').trim_end_matches(['.', ' ']);
    let part: String = part.chars().take(100).collect();
    let part = part.trim_end_matches(['.', ' ']);
    if part.is_empty() { "_".into() } else { part.to_string() }
}

/// Where a finished rip lives: Artist/Album/NN Title.mp3, or Artist/Title.mp3 without an album.
fn library_path(music_dir: &Path, mp3: &Path) -> PathBuf {
    let tags = Tags::read(mp3);
    let album = filled(tags.album);
    let mut name = safe_part(&filled(tags.title).unwrap_or_else(|| stem(mp3)));
    if let (Some(_), Some(n)) = (&album, tags.track_no.filter(|n| *n != 0)) {
        name = format!("{n:02} {name}");
    }
    let mut folder = music_dir.join(safe_part(&filled(tags.artist).unwrap_or_else(|| "Unknown artist".into())));
    if let Some(album) = album {
        folder = folder.join(safe_part(&album));
    }
    folder.join(format!("{name}.mp3"))
}

/// Move a rip to `dest`, as " (2)", " (3)"… when the name is taken; the name is claimed by
/// an exclusive create, so two rips finishing together never land on one file.
fn move_into_library(src: &Path, dest: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dest.parent().unwrap_or(Path::new(".")))?;
    let stem = stem(dest);
    for n in 1.. {
        let cand = if n == 1 { dest.to_path_buf() } else { dest.with_file_name(format!("{stem} ({n}).mp3")) };
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&cand) {
            Ok(_) => {
                std::fs::rename(src, &cand)?;
                return Ok(cand);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// The high-signal fields of the .info.json yt-dlp wrote beside the mp3 (then removed).
fn read_source(mp3: &Path, fallback_url: &str) -> Source {
    let mut source = Source { url: fallback_url.into(), ..Default::default() };
    let beside = mp3.with_extension("info.json");
    let info = if beside.exists() { Some(beside) } else { sibling(mp3, &stem(mp3), ".info.json") };
    let Some(info) = info else { return source };
    if let Some(data) = std::fs::read(&info).ok().and_then(|raw| serde_json::from_slice::<Value>(&raw).ok()) {
        let s = |key| text(&data, key);
        source.url = s("webpage_url").unwrap_or(source.url);
        source.channel = s("channel").or_else(|| s("uploader"));
        source.yt_track = s("track");
        source.yt_artist = s("artist");
        source.yt_album = s("album");
        source.year = data["release_year"].as_i64().filter(|y| *y != 0);
        source.playlist = s("playlist_title").or_else(|| s("playlist"));
    }
    let _ = std::fs::remove_file(info);
    source
}

/// The last file (by name) beside `path` named `prefix`…`suffix`.
fn sibling(path: &Path, prefix: &str, suffix: &str) -> Option<PathBuf> {
    let dir = std::fs::read_dir(path.parent().unwrap_or(Path::new("."))).ok()?;
    let fits = |n: &str| n.starts_with(prefix) && n.ends_with(suffix);
    dir.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| fits(&n.to_string_lossy()))).max()
}

fn discard(mp3: &Path) {
    let _ = std::fs::remove_file(mp3);
    let _ = std::fs::remove_file(mp3.with_extension("info.json"));
}

/// Album, track number, year, genre and disc for a rip. The album comes from YouTube's own
/// (Topic uploads), else the model (which weighs the playlist), else the playlist rules
/// (with MusicBrainz's word on a guess they can't settle); a spelling the library already
/// has wins, so one album doesn't split in two.
async fn album_tags(
    pool: &Arc<Pool>,
    album: Option<String>,
    artist: Option<&str>,
    source: &Source,
    model: Option<&Correction>,
    verify: bool,
) -> Result<Vec<(Field, String)>> {
    let who = artist.unwrap_or("");
    let mut track_no = None;
    let album = match (album, model) {
        (Some(a), _) => Some(a),
        (None, Some(m)) => {
            track_no = m.track_no;
            m.album.clone()
        }
        (None, None) => match source.ctx.as_ref().and_then(|ctx| albums::guess(ctx, who)) {
            None => None,
            Some(g) => {
                let confirmed = if verify {
                    art::confirm_album(who, &g.album).await.filter(|c| albums::same_album(c, &g.album))
                } else {
                    None
                };
                confirmed.or(g.trusted.then_some(g.album))
            }
        },
    };
    let mut out = Vec::new();
    if let Some(album) = album {
        let existing = artist_albums(&*pool.get()?, artist)?;
        let album = albums::reconcile_album(&album, &existing);
        let in_order = source.ctx.as_ref().is_some_and(|ctx| albums::is_album_order(ctx, who, Some(&album)));
        if track_no.is_none() && in_order {
            track_no = source.playlist_index;
        }
        out.push((Field::Album, album));
        if let Some(n) = track_no {
            out.push((Field::TrackNumber, n.to_string()));
        }
    }
    if let Some(year) = source.year.or(model.and_then(|m| m.year)) {
        out.push((Field::Date, year.to_string()));
    }
    if let Some(m) = model {
        if let Some(genre) = &m.genre {
            out.push((Field::Genre, genre.clone()));
        }
        if let Some(disc) = m.disc_no {
            out.push((Field::Disc, disc.to_string()));
        }
    }
    Ok(out)
}

/// Clean a file's tags: the rules, then the model's correction, then album, track number
/// and year. True when the model couldn't be asked (not set up, off or busy), so the song
/// is marked to ask again later.
pub async fn clean_tags(pool: &Arc<Pool>, path: &Path, source: &Source, verify_album: bool) -> bool {
    let mut missed = false;
    let attempt: Result<()> = async {
        let tags = Tags::read(path);
        let known = { distinct_artists(&*pool.get()?)? };
        let (mut title, mut artist) =
            clean_meta(tags.title.as_deref().unwrap_or(""), tags.artist.as_deref().unwrap_or(""), &known);
        let current_artist = filled(Some(artist.clone())).or(tags.artist.clone());
        let ctx = source.ctx.as_ref();
        let playlist_album = if tags.album.is_some() {
            None
        } else {
            ctx.and_then(|c| albums::album_from_playlist(c, current_artist.as_deref().unwrap_or("")))
        };
        let mut model = None;
        if !llm::available() {
            missed = true;
        } else {
            let meta = Meta {
                filename: Some(stem(path)),
                title: filled(Some(title.clone())).or(tags.title.clone()),
                artist: current_artist.clone(),
                album: tags.album.clone(),
                playlist_album,
                source,
            };
            match correct::correct_track(&meta).await {
                Err(e) => {
                    eprintln!("tag correction for {} missed ({e}); asked again later", path.display());
                    missed = true;
                }
                Ok(Some(c)) if c.confident() => {
                    title = c.title.clone().unwrap_or(title);
                    artist = c.artist.clone().unwrap_or(artist);
                    model = Some(c);
                }
                Ok(_) => {}
            }
        }
        if !artist.is_empty() {
            artist = reconcile_artist(&artist, &known);
        }
        let who = filled(Some(artist.clone())).or(tags.artist.clone());
        let extra = album_tags(pool, tags.album.clone(), who.as_deref(), source, model.as_ref(), verify_album).await?;
        let mut fields = vec![(Field::Title, title), (Field::Artist, artist)];
        fields.extend(extra);
        tags::update(path, &fields, false)?;
        Ok(())
    }
    .await;
    if let Err(e) = attempt {
        eprintln!("cleaning the tags of {} failed: {e:#}", path.display());
    }
    missed
}

/// MusicBrainz's cover for a file's album, when its tags name one it knows.
async fn cover_for(tags: &Tags) -> Option<Vec<u8>> {
    let (artist, album) = (filled(tags.artist.clone())?, filled(tags.album.clone())?);
    art::fetch_cover(&artist, &album).await
}

/// yt-dlp set to save a link's audio as V0 MP3, encoded at LAME's own default effort
/// (ffmpeg's is slower: 2.5 s more a song on the Pi for the same file).
fn ytdlp_audio(proxy: &str) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(youtube::ytdlp());
    cmd.args(["-x", "--audio-format", "mp3", "--audio-quality", "0", "--no-playlist", "--newline", "--proxy", proxy])
        .args(["--postprocessor-args", "ExtractAudio:-compression_level 5"]);
    cmd
}

fn percent(line: &str) -> Option<f64> {
    caps(re!(r"\[download\]\s+([\d.]+)%"), line).and_then(|m| group(&m, 1).parse().ok())
}

impl Worker {
    async fn process(&self, id: i64) -> Result<()> {
        while pause_message(&self.config).is_some() {
            tokio::time::sleep(PAUSE_RETRY).await;
        }
        let db = self.pool.get()?;
        let claimed = db.execute("UPDATE download_jobs SET status = 'running', progress = 0, message = '' WHERE id = ?1 AND status = 'queued'", [id])?;
        if claimed != 1 {
            return Ok(());
        }
        let job = db.query_row(
            "SELECT id, kind, url, playlist_id, episode_id, source_playlist, playlist_index FROM download_jobs WHERE id = ?1",
            [id],
            |r| {
                Ok(Job {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    url: r.get(2)?,
                    playlist_id: r.get(3)?,
                    episode_id: r.get(4)?,
                    source: r.get::<_, Option<String>>(5)?.and_then(|s| serde_json::from_str(&s).ok()),
                    playlist_index: r.get(6)?,
                })
            },
        )?;
        drop(db);
        if job.kind == "podcast" {
            return self.podcast(&job).await;
        }
        if let Some((tid, title)) = find_existing(&*self.pool.get()?, &job.url)? {
            let db = self.pool.get()?;
            link(&db, &job, tid)?;
            return Ok(finish(&db, id, "exists", &title, Some(tid))?);
        }
        let work = self.config.music_dir.join(".incoming").join(id.to_string());
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work)?;
        let ripped = self.rip(&job, &work).await;
        let _ = std::fs::remove_dir_all(&work);
        ripped
    }

    async fn rip(&self, job: &Job, work: &Path) -> Result<()> {
        let db = self.pool.get()?;
        let proxy = net::proxy_url().await?;
        let mut cmd = ytdlp_audio(&proxy);
        cmd.args(["--embed-thumbnail", "--embed-metadata", "--write-info-json", "-o"])
            .arg(work.join("%(title)s.%(ext)s"))
            .arg(&job.url);
        let (mut mp3, mut title, mut last) = (None::<PathBuf>, None::<String>, -1i64);
        let (mut errors, mut tail) = (Vec::new(), std::collections::VecDeque::new());
        let status = run::follow(&mut cmd, RIP_STALL, |line| {
            let line = line.trim();
            if line.starts_with("ERROR") {
                errors.push(line.to_string());
            }
            tail.push_back(line.to_string());
            if tail.len() > 5 {
                tail.pop_front();
            }
            if let Some(pct) = percent(line)
                && pct as i64 != last
            {
                last = pct as i64;
                progress(&self.pool, job.id, pct, title.is_none().then_some("downloading"));
            }
            if let Some(m) = caps(re!(r"\[(?:ExtractAudio|download)\] Destination: (.+)"), line) {
                let path = PathBuf::from(group(&m, 1).trim());
                if path.extension().is_some_and(|e| e == "mp3") {
                    mp3 = Some(path.clone());
                }
                if title.is_none() {
                    let name = clean_title(&stem(&path));
                    progress(&self.pool, job.id, last.max(0) as f64, Some(&name));
                    title = Some(name);
                }
                if line.starts_with("[ExtractAudio]") {
                    step(&self.pool, job.id, title.as_deref(), "converting to MP3");
                }
            }
        })
        .await
        .map_err(|e| anyhow::anyhow!("yt-dlp couldn't start: {e}"))?;
        match status {
            None => return Err(shown(RIP_STALLED)),
            Some(s) if !s.success() => {
                let detail = if errors.is_empty() { tail.into_iter().collect::<Vec<_>>() } else { errors };
                let detail = if detail.is_empty() { "no output".to_string() } else { detail.join(" | ") };
                eprintln!("yt-dlp failed for {}: {detail}", job.url);
                return Err(shown(friendly_rip_error(&detail)));
            }
            Some(_) => {}
        }
        step(&self.pool, job.id, title.as_deref(), "tagging");
        let mp3 = match mp3.filter(|p| p.exists()) {
            Some(p) => p,
            None => std::fs::read_dir(work)?
                .flatten()
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|e| e == "mp3"))
                .ok_or_else(|| shown(RIP_GENERIC))?,
        };
        let mut frames = None;
        if self.config.fingerprint_dedup
            && let Some((duration, fp)) = fingerprint::compute(&mp3).await
        {
            let pool = self.pool.clone();
            let probe = fp.clone();
            let dup = tokio::task::spawn_blocking(move || {
                fingerprint::find_dup(&*pool.get()?, duration, &probe).map_err(anyhow::Error::from)
            })
            .await??;
            if let Some((tid, title)) = dup {
                discard(&mp3);
                link(&db, job, tid)?;
                return Ok(finish(&db, job.id, "duplicate", &title, Some(tid))?);
            }
            frames = Some(fp);
        }
        let mut source = read_source(&mp3, &job.url);
        source.ctx = job.source.clone();
        source.playlist_index = job.playlist_index.filter(|_| job.source.is_some());
        if source.playlist.is_none() {
            source.playlist = source.ctx.as_ref().map(|c| c.title.clone()).filter(|t| !t.is_empty());
        }
        let missed = clean_tags(&self.pool, &mp3, &source, self.config.art_lookup).await;
        if self.config.art_lookup
            && let Some(jpeg) = cover_for(&Tags::read(&mp3)).await
        {
            let _ = tags::embed_cover(&mp3, &jpeg);
        }
        let dest = move_into_library(&mp3, &library_path(&self.config.music_dir, &mp3))?;
        let (music_dir, cover_dir, pool) = (self.config.music_dir.clone(), self.config.cover_dir(), self.pool.clone());
        let indexed = dest.clone();
        let tid =
            tokio::task::spawn_blocking(move || scan::index_file(&*pool.get()?, &music_dir, &cover_dir, &indexed))
                .await??;
        db.execute(
            "UPDATE tracks SET source_url = ?2, fingerprint = coalesce(?3, fingerprint), needs_llm = ?4 WHERE id = ?1",
            params![tid, source.url, frames.as_deref().map(fingerprint::encode), missed],
        )?;
        if self.config.audio_analysis {
            let rel = dest.strip_prefix(&self.config.music_dir)?.to_string_lossy().into_owned();
            let (pool, config) = (self.pool.clone(), self.config.clone());
            tokio::spawn(async move {
                if let Err(e) = audio::analyze_new(&pool, &config, tid, &rel).await {
                    eprintln!("measuring {rel} failed: {e:#}");
                }
            });
        }
        let title: String = db.query_row("SELECT title FROM tracks WHERE id = ?1", [tid], |r| r.get(0))?;
        link(&db, job, tid)?;
        crate::linking::relink(self.pool.clone()).await;
        Ok(finish(&db, job.id, "added", &title, Some(tid))?)
    }

    /// Fetch one episode's audio: an RSS enclosure over HTTP, or a YouTube video's by yt-dlp.
    /// Episodes skip the music treatment (cleaning, art, fingerprints, the library).
    async fn podcast(&self, job: &Job) -> Result<()> {
        let db = self.pool.get()?;
        let read = |db: &Connection| {
            db.query_row(
                "SELECT show_id, title, source_url, source_type, status, file_path, hidden_at IS NOT NULL FROM episodes WHERE id = ?1",
                [job.episode_id.unwrap_or(0)],
                tuple::<(Option<i64>, String, String, String, String, Option<String>, bool)>,
            )
            .optional()
        };
        let Some((show, title, url, kind, status, file, hidden)) = read(&db)? else {
            return Ok(finish(&db, job.id, "error", "That episode is no longer in your library.", None)?);
        };
        let eid = job.episode_id.unwrap_or(0);
        let drop_hidden = |db: &Connection| -> Result<()> {
            db.execute("UPDATE episodes SET status = 'new' WHERE id = ?1", [eid])?;
            finish(db, job.id, "hidden", &title, None)?;
            db.execute("UPDATE download_jobs SET dismissed = 1 WHERE id = ?1", [job.id])?;
            Ok(())
        };
        if hidden {
            return drop_hidden(&db);
        }
        if status == "ready" && file.as_ref().is_some_and(|f| self.config.music_dir.join(f).exists()) {
            return Ok(finish(&db, job.id, "added", &title, None)?);
        }
        db.execute("UPDATE episodes SET status = 'downloading' WHERE id = ?1", [eid])?;
        db.execute(
            "UPDATE download_jobs SET status = 'running', progress = 0, message = ?2 WHERE id = ?1",
            params![job.id, title],
        )?;
        let target = podcasts::episode_target(&self.config.podcast_dir, eid, show, &title, &url, &kind);
        std::fs::create_dir_all(target.parent().unwrap_or(Path::new(".")))?;
        let done = if kind == "youtube" {
            self.episode_video(job.id, &url, &target).await?
        } else {
            self.enclosure(job.id, &url, &target).await?
        };
        if read(&db)?.is_none_or(|e| e.6) {
            let _ = std::fs::remove_file(&done);
            return drop_hidden(&db);
        }
        let rel = done.strip_prefix(&self.config.music_dir)?.to_string_lossy().into_owned();
        let length = mp3::read(&done).map(|i| i.length).filter(|l| *l > 0.0);
        db.execute(
            "UPDATE episodes SET file_path = ?2, duration_s = coalesce(?3, duration_s), status = 'ready' WHERE id = ?1",
            params![eid, rel, length],
        )?;
        Ok(finish(&db, job.id, "added", &title, None)?)
    }

    /// Stream an enclosure to disk (through a .part file), the job's progress from its length.
    async fn enclosure(&self, id: i64, url: &str, target: &Path) -> Result<PathBuf> {
        let mut resp = net::client().get(net::check(url).await?).send().await?.error_for_status()?;
        let total = resp.content_length().unwrap_or(0);
        let part = PathBuf::from(format!("{}.part", target.display()));
        let mut file = tokio::fs::File::create(&part).await?;
        let (mut got, mut last) = (0u64, u64::MAX);
        while let Some(chunk) = tokio::time::timeout(Duration::from_secs(60), resp.chunk())
            .await
            .map_err(|_| anyhow::anyhow!("timed out"))??
        {
            tokio::io::AsyncWriteExt::write_all(&mut file, &chunk).await?;
            got += chunk.len() as u64;
            if total > 0 && got * 100 / total != last {
                last = got * 100 / total;
                progress(&self.pool, id, last as f64, None);
            }
        }
        tokio::io::AsyncWriteExt::flush(&mut file).await?;
        tokio::fs::rename(&part, target).await?;
        Ok(target.to_path_buf())
    }

    /// A YouTube video's audio as mp3 at `target`.
    async fn episode_video(&self, id: i64, url: &str, target: &Path) -> Result<PathBuf> {
        let proxy = net::proxy_url().await?;
        let mut cmd = ytdlp_audio(&proxy);
        cmd.arg("-o").arg(format!("{}.%(ext)s", target.with_extension("").display())).arg(url);
        let mut last = -1i64;
        let status = run::follow(&mut cmd, RIP_STALL, |line| {
            if let Some(pct) = percent(line)
                && pct as i64 != last
            {
                last = pct as i64;
                progress(&self.pool, id, last as f64, None);
            }
        })
        .await?;
        match status {
            None => return Err(shown(RIP_STALLED)),
            Some(s) if !s.success() => anyhow::bail!("yt-dlp failed"),
            Some(_) => {}
        }
        if target.exists() {
            return Ok(target.to_path_buf());
        }
        sibling(target, &format!("{}.", stem(target)), "").ok_or_else(|| shown("Couldn't download that episode."))
    }
}

/// A playlist link's videos, its title, and what the rips should know of it; any other link
/// is itself alone.
pub async fn expand_playlist(url: &str) -> (Vec<String>, Option<String>, Option<Playlist>) {
    let alone = (vec![url.to_string()], None, None);
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return alone;
    };
    let path = parsed.path().trim_end_matches('/');
    if path != "/playlist" && !path.starts_with("/browse/MPREb") {
        return alone;
    }
    let Some(data) = youtube::flat_playlist_json(url, 500, Duration::from_secs(60)).await else {
        return alone;
    };
    if data["_type"] != "playlist" {
        return alone;
    }
    let s = |key| text(&data, key);
    let title = s("title").unwrap_or_else(|| "Playlist".into());
    let urls: Vec<String> = data["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e["id"].as_str().filter(|v| !v.is_empty()))
        .map(|id| format!("https://www.youtube.com/watch?v={id}"))
        .collect();
    if urls.is_empty() {
        return (vec![url.to_string()], Some(title), None);
    }
    let source = Playlist {
        id: s("id").unwrap_or_default(),
        title: s("title").unwrap_or_default(),
        owner: s("uploader").or_else(|| s("channel")).unwrap_or_default(),
    };
    (urls, Some(title), Some(source))
}

/// The model's word, if it couldn't be had at rip time: rips marked needs_llm, oldest
/// first, while it answers, with a MusicBrainz cover once an album turns up.
pub async fn retry_missed(config: &Config, pool: &Arc<Pool>) -> Result<usize> {
    let sql = format!(
        "SELECT t.id, t.file_path, t.source_url, coalesce(t.has_cover, 0) FROM tracks t WHERE {LIVE} AND t.needs_llm = 1 ORDER BY t.id LIMIT 20"
    );
    let marked = rows(&*pool.get()?, &sql, [], tuple::<(i64, String, Option<String>, bool)>)?;
    let mut done = 0;
    for (id, file, url, has_cover) in marked {
        if !llm::available() {
            break;
        }
        let path = config.music_dir.join(&file);
        let source = Source { url: url.unwrap_or_default(), ..Default::default() };
        let missed = clean_tags(pool, &path, &source, false).await;
        let tags = Tags::read(&path);
        pool.get()?.execute(
            "UPDATE tracks SET title = coalesce(?2, title), artist = ?3, album = ?4, needs_llm = ?5 WHERE id = ?1",
            params![id, filled(tags.title.clone()), tags.artist, tags.album, missed],
        )?;
        if missed {
            break;
        }
        done += 1;
        if config.art_lookup
            && !has_cover
            && let Some(jpeg) = cover_for(&tags).await
        {
            crate::metadata::set_cover(&*pool.get()?, config, id, &file, &jpeg)?;
        }
    }
    Ok(done)
}

/// Ask the model again about missed rips every ten minutes, while it's set up.
pub async fn retry_loop(config: Arc<Config>, pool: Arc<Pool>) {
    loop {
        match retry_missed(&config, &pool).await {
            Ok(0) => {}
            Ok(n) => {
                eprintln!("asked the model again about {n} missed rip(s)");
                crate::linking::relink(pool.clone()).await;
            }
            Err(e) => eprintln!("retrying missed rips failed: {e:#}"),
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_playlist_keeps_its_order_however_its_rips_finish() {
        let conn = crate::db::open(Path::new(":memory:")).unwrap();
        conn.execute_batch(include_str!("schema.sql")).unwrap();
        conn.execute_batch(
            "INSERT INTO users (id, username) VALUES (1, 'you');
             INSERT INTO playlists (id, user_id, name) VALUES (1, 1, 'Mix');
             INSERT INTO tracks (id, file_path, title) VALUES (9, '/t/9.mp3', 'a'), (1, '/t/1.mp3', 'b'), (2, '/t/2.mp3', 'c'), (3, '/t/3.mp3', 'd');
             INSERT INTO playlist_tracks (playlist_id, track_id, position) VALUES (1, 9, 1);",
        )
        .unwrap();
        let source = Some(Playlist { id: "PL1".into(), ..Default::default() });
        for index in 1..=3 {
            let url = format!("https://www.youtube.com/watch?v={index}");
            let job = NewJob { user_id: 1, url: &url, kind: "music", playlist_id: Some(1), source_playlist: source.as_ref(), playlist_index: Some(index), ..Default::default() };
            add(&conn, &job).unwrap();
        }
        for (id, track) in [(3, 3), (1, 1), (2, 2)] {
            let job = Job { id, kind: "music".into(), url: String::new(), playlist_id: Some(1), episode_id: None, source: None, playlist_index: Some(id) };
            link(&conn, &job, track).unwrap();
            finish(&conn, id, "added", "", Some(track)).unwrap();
        }
        let order: Vec<i64> = rows(&conn, "SELECT track_id FROM playlist_tracks WHERE playlist_id = 1 ORDER BY position", [], |r| r.get(0)).unwrap();
        assert_eq!(order, [9, 1, 2, 3]);
    }
}
