//! The library trash: deleting a song moves its file to MUSIC_DIR/.trash/ and stamps the
//! row, so the delete can be undone. After TRASH_DAYS the file, the row, its tape links and
//! its play history go for good. Deleted tapes wait the same way, their track lists intact.

use std::path::{Path, PathBuf};

use chrono::Duration;
use rusqlite::{Connection, params};

use crate::clock::{db_stamp, now};
use crate::config::Config;

pub const TRASH_DAYS: i64 = 30;

fn trash_path(config: &Config, id: i64, file_path: &str) -> PathBuf {
    let suffix = Path::new(file_path)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    config.music_dir.join(".trash").join(format!("{id}{suffix}"))
}

fn move_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Some(dir) = dst.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::rename(src, dst).is_err() {
        std::fs::copy(src, dst)?;
        std::fs::remove_file(src)?;
    }
    Ok(())
}

pub fn trash_track(conn: &Connection, config: &Config, id: i64, file_path: &str) -> anyhow::Result<()> {
    let src = config.music_dir.join(file_path);
    let dst = trash_path(config, id, file_path);
    std::fs::create_dir_all(dst.parent().expect("the trash folder"))?;
    if src.exists() {
        move_file(&src, &dst)?;
    }
    conn.execute(
        "UPDATE tracks SET deleted_at = ?1 WHERE id = ?2",
        params![db_stamp(now()), id],
    )?;
    Ok(())
}

pub fn restore_track(conn: &Connection, config: &Config, id: i64, file_path: &str) -> anyhow::Result<()> {
    let src = trash_path(config, id, file_path);
    if src.exists() {
        move_file(&src, &config.music_dir.join(file_path))?;
    }
    conn.execute("UPDATE tracks SET deleted_at = NULL WHERE id = ?1", [id])?;
    Ok(())
}

/// Remove for good the songs and tapes trashed more than TRASH_DAYS ago. How many songs went.
pub fn purge(conn: &Connection, config: &Config) -> anyhow::Result<usize> {
    let cutoff = db_stamp(now() - Duration::days(TRASH_DAYS));
    let mut stmt = conn.prepare("SELECT id, file_path FROM tracks WHERE deleted_at IS NOT NULL AND deleted_at < ?1")?;
    let old: Vec<(i64, String)> = stmt
        .query_map([&cutoff], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, file_path) in &old {
        let _ = std::fs::remove_file(trash_path(config, *id, file_path));
        conn.execute("DELETE FROM playlist_tracks WHERE track_id = ?1", [id])?;
        conn.execute("DELETE FROM plays WHERE track_id = ?1", [id])?;
        conn.execute("DELETE FROM tracks WHERE id = ?1", [id])?;
    }
    let mut stmt = conn.prepare("SELECT id FROM playlists WHERE deleted_at IS NOT NULL AND deleted_at < ?1")?;
    let tapes: Vec<i64> = stmt.query_map([&cutoff], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for id in tapes {
        conn.execute("DELETE FROM playlist_tracks WHERE playlist_id = ?1", [id])?;
        conn.execute("DELETE FROM playlists WHERE id = ?1", [id])?;
    }
    Ok(old.len())
}
