//! Index the music folder into the library: each MP3's tags, length and cover, skipping
//! files unchanged since the last look (same size and modified time).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Result, bail};
use rusqlite::{Connection, params};

use crate::db::{id_list, rows};
use crate::images::write_thumbnail;
use crate::mp3;
use crate::tags::{Tags, file_hash};
use crate::trash::forget_songs;

/// The reserved folder of podcast episodes, which aren't music.
pub const PODCAST_DIRNAME: &str = "_podcasts";
const COVER_NAMES: [&str; 4] = ["cover.jpg", "cover.png", "folder.jpg", "folder.png"];

#[derive(Debug, Default)]
pub struct Scan {
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
    pub pruned: usize,
}

/// A file's modified time as Python's `st_mtime` gives it, so the two agree on "unchanged".
pub fn mtime(meta: &std::fs::Metadata) -> f64 {
    let at = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .unwrap_or_default();
    at.as_secs() as f64 + f64::from(at.subsec_nanos()) * 1e-9
}

/// Every MP3 under `dir`, leaving out the podcasts and hidden folders (the trash).
fn mp3s(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        match entry.file_type() {
            Ok(t) if t.is_dir() => {
                if name != PODCAST_DIRNAME && !name.starts_with('.') {
                    mp3s(&path, out);
                }
            }
            Ok(_) if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp3")) => out.push(path),
            _ => {}
        }
    }
}

/// The song's cover as a thumbnail named by its hash: its own art, else a cover image in
/// its folder. Whether it has one.
pub fn write_cover(raw: Option<&[u8]>, path: &Path, cover_dir: &Path, hash: &str) -> bool {
    let folder = || {
        let dir = path.parent()?;
        COVER_NAMES.iter().find_map(|name| std::fs::read(dir.join(name)).ok())
    };
    match raw.map(<[u8]>::to_vec).or_else(folder) {
        Some(raw) => write_thumbnail(&raw, cover_dir, hash),
        None => false,
    }
}

/// Read one file under `music_dir` into the library (added, or its row refreshed). Its id.
pub fn index_file(conn: &Connection, music_dir: &Path, cover_dir: &Path, path: &Path) -> Result<i64> {
    let rel = path.strip_prefix(music_dir)?.to_string_lossy().into_owned();
    let meta = std::fs::metadata(path)?;
    let tags = Tags::read(path);
    let info = mp3::read(path);
    let hash = file_hash(path)?.0;
    let has_cover = write_cover(tags.cover.as_deref(), path, cover_dir, &hash);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let id = conn
        .prepare_cached(
            "INSERT INTO tracks (file_path, file_hash, title, artist, album, track_no, year, disc_no, genre, duration_s, \
             bitrate, size_bytes, mtime, has_cover, needs_llm) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 0) \
             ON CONFLICT(file_path) DO UPDATE SET file_hash = excluded.file_hash, title = excluded.title, \
             artist = excluded.artist, album = excluded.album, track_no = excluded.track_no, year = excluded.year, \
             disc_no = excluded.disc_no, genre = excluded.genre, duration_s = excluded.duration_s, \
             bitrate = excluded.bitrate, size_bytes = excluded.size_bytes, mtime = excluded.mtime, \
             has_cover = excluded.has_cover RETURNING id",
        )?
        .query_row(
            params![
                rel,
                hash,
                tags.title.filter(|t| !t.is_empty()).unwrap_or(stem),
                tags.artist,
                tags.album,
                tags.track_no,
                tags.year,
                tags.disc_no,
                tags.genre,
                info.map(|i| i.length),
                info.map(|i| i.bitrate),
                meta.len() as i64,
                mtime(&meta),
                has_cover,
            ],
            |r| r.get(0),
        )?;
    Ok(id)
}

/// Index `music_dir`: new files added, changed ones (or all, with `full`) re-read, and with
/// `prune` the songs whose files are gone removed.
pub fn scan_library(conn: &Connection, music_dir: &Path, cover_dir: &Path, full: bool, prune: bool) -> Result<Scan> {
    std::fs::create_dir_all(cover_dir)?;
    if !music_dir.is_dir() {
        bail!("MUSIC_DIR not found: {}", music_dir.display());
    }
    let known: HashMap<String, (i64, Option<f64>, Option<i64>, bool)> = rows(
        conn,
        "SELECT file_path, id, mtime, size_bytes, deleted_at IS NULL FROM tracks",
        [],
        |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))),
    )?
    .into_iter()
    .collect();
    let mut files = Vec::new();
    mp3s(music_dir, &mut files);
    let tx = conn.unchecked_transaction()?;
    let mut scan = Scan::default();
    let mut seen = HashSet::new();
    for path in files {
        let rel = path.strip_prefix(music_dir)?.to_string_lossy().into_owned();
        let meta = std::fs::metadata(&path)?;
        let (size, modified) = (meta.len() as i64, mtime(&meta));
        let existing = known.get(&rel);
        seen.insert(rel.clone());
        if !full && existing.is_some_and(|k| k.1 == Some(modified) && k.2 == Some(size)) {
            scan.skipped += 1;
            continue;
        }
        index_file(&tx, music_dir, cover_dir, &path)?;
        if existing.is_some() {
            scan.updated += 1;
        } else {
            scan.added += 1;
        }
    }
    if prune {
        let gone: Vec<i64> = known
            .iter()
            .filter(|(rel, k)| k.3 && !seen.contains(*rel))
            .map(|(_, k)| k.0)
            .collect();
        if !gone.is_empty() {
            forget_songs(
                &tx,
                &format!("SELECT id FROM tracks WHERE id IN ({})", id_list(&gone)),
                &[],
            )?;
        }
        scan.pruned = gone.len();
    }
    tx.commit()?;
    Ok(scan)
}
