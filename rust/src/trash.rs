//! The library trash: deleting a song moves its file to MUSIC_DIR/.trash/ and stamps the
//! row, so the delete can be undone. After TRASH_DAYS the file, the row and its tape links go
//! for good; its plays stay, as history. Deleted tapes wait the same way, their track lists
//! intact.

use std::path::{Path, PathBuf};

use chrono::Duration;
use rusqlite::{Connection, params};

use crate::clock::{db_stamp, now};
use crate::config::Config;
use crate::db::{rows, tuple};

pub const TRASH_DAYS: i64 = 30;

fn trash_path(config: &Config, id: i64, file_path: &str) -> PathBuf {
    let suffix = Path::new(file_path).extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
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
    conn.execute("UPDATE tracks SET deleted_at = ?1 WHERE id = ?2", params![db_stamp(now()), id])?;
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

/// Remove for good the songs and tapes trashed more than `days` ago. How many songs went.
pub fn purge(conn: &Connection, config: &Config, days: i64) -> anyhow::Result<usize> {
    let cutoff = db_stamp(now() - Duration::days(days));
    const OLD_SONGS: &str = "SELECT id FROM tracks WHERE deleted_at IS NOT NULL AND deleted_at < ?1";
    const OLD_TAPES: &str = "SELECT id FROM playlists WHERE deleted_at IS NOT NULL AND deleted_at < ?1";
    let old = rows(
        conn,
        "SELECT id, file_path FROM tracks WHERE deleted_at IS NOT NULL AND deleted_at < ?1",
        [&cutoff],
        tuple::<(i64, String)>,
    )?;
    for (id, file_path) in &old {
        let _ = std::fs::remove_file(trash_path(config, *id, file_path));
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute(&format!("DELETE FROM playlist_tracks WHERE playlist_id IN ({OLD_TAPES})"), [&cutoff])?;
    forget_songs(&tx, OLD_SONGS, &[&cutoff])?;
    tx.execute(&format!("DELETE FROM playlists WHERE id IN ({OLD_TAPES})"), [&cutoff])?;
    tx.commit()?;
    Ok(old.len())
}

/// Remove the songs `which` selects (SQL giving their ids), with their places on tapes. Their
/// plays stay, naming the song themselves now it's gone. Run in a transaction.
pub fn forget_songs(conn: &Connection, which: &str, params: &[&dyn rusqlite::ToSql]) -> rusqlite::Result<()> {
    let freed = conn.execute(
        &format!(
            "UPDATE plays SET title = coalesce(plays.title, t.title), artist = coalesce(plays.artist, t.artist), \
             album = coalesce(plays.album, t.album), track_id = NULL FROM tracks t \
             WHERE t.id = plays.track_id AND plays.track_id IN ({which})"
        ),
        params,
    )?;
    for table in ["playlist_tracks WHERE track_id", "tracks WHERE id"] {
        conn.execute(&format!("DELETE FROM {table} IN ({which})"), params)?;
    }
    if freed > 0 {
        crate::linking::rank_history(conn)?;
    }
    Ok(())
}
