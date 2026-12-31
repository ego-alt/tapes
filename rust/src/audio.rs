//! What the player needs to know about each song to play it well: its loudness (EBU R128,
//! integrated LUFS and true peak, measured once by ffmpeg) for levelling, and its gapless
//! figures. Measuring never changes the audio; ReplayGain tags are added for other players.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rusqlite::{Connection, params};

use crate::cleaning::{group, re, sub};
use crate::clock::{db_stamp, now};
use crate::config::Config;
use crate::db::{Pool, one, rows};
use crate::library::{LIVE, refresh_album};
use crate::{mp3, run, tags};

/// (integrated loudness LUFS, true peak dBTP) of a file, or None when ffmpeg fails or it's silent.
pub async fn measure_loudness(path: &Path) -> Option<(f64, f64)> {
    let mut cmd = run::gently("ffmpeg");
    cmd.args(["-hide_banner", "-nostats", "-i"]).arg(path).args([
        "-map",
        "0:a:0",
        "-af",
        "ebur128=peak=true:framelog=quiet",
        "-f",
        "null",
        "-",
    ]);
    let out = run::output(&mut cmd, Duration::from_secs(600)).await?;
    let text = String::from_utf8_lossy(&out.stderr);
    let last = |r: &fancy_regex::Regex, s: &str| r.captures_iter(s).flatten().last().map(|c| group(&c, 1).to_string());
    let lufs = last(re!(r"I:\s+(-?[\d.]+|-inf)\s+LUFS"), &text)?;
    let peak = last(
        re!(r"True peak:\s+Peak:\s+(-?[\d.]+|-inf)\s+dBFS"),
        &sub(re!(r"\s+"), &text, " "),
    )?;
    if lufs.contains("inf") {
        return None;
    }
    let peak = if peak.contains("inf") {
        -70.0
    } else {
        peak.parse().ok()?
    };
    Some((lufs.parse().ok()?, peak))
}

/// Measure one song and store its loudness and gapless figures. Its album, if any.
pub async fn analyze(pool: &Arc<Pool>, config: &Config, id: i64, file_path: &str) -> anyhow::Result<Option<String>> {
    let path = config.music_dir.join(file_path);
    let loud = measure_loudness(&path).await;
    let gap = mp3::read(&path).and_then(|i| i.gapless);
    let db = pool.get()?;
    db.execute(
        "UPDATE tracks SET loudness_lufs = ?1, true_peak_db = ?2, sample_rate = ?3, enc_delay = ?4, enc_padding = ?5, \
         audio_samples = ?6, audio_analyzed_at = ?7 WHERE id = ?8",
        params![
            loud.map(|l| l.0),
            loud.map(|l| l.1),
            gap.map(|g| g.sample_rate),
            gap.map(|g| g.delay),
            gap.map(|g| g.padding),
            gap.map(|g| g.samples),
            db_stamp(now()),
            id
        ],
    )?;
    let album: Option<String> = one(&db, "SELECT album FROM tracks WHERE id = ?1", [id], |r| r.get(0))?.flatten();
    let album = album.filter(|a| !a.is_empty());
    if album.is_none()
        && let Some(loud) = loud
    {
        let _ = tags::replaygain(&path, loud, None);
    }
    Ok(album)
}

/// Recompute an album's loudness from its songs' figures (no ffmpeg), store it on each, and
/// rewrite their ReplayGain tags.
pub fn settle_album(conn: &Connection, config: &Config, album: &str) -> rusqlite::Result<()> {
    let agg = refresh_album(conn, Some(album))?;
    let songs = rows(
        conn,
        &format!(
            "SELECT t.file_path, t.loudness_lufs, t.true_peak_db FROM tracks t WHERE {LIVE} AND t.album = ?1 AND t.loudness_lufs IS NOT NULL"
        ),
        [album],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?, r.get::<_, Option<f64>>(2)?)),
    )?;
    for (file, lufs, peak) in songs {
        let _ = tags::replaygain(&config.music_dir.join(file), (lufs, peak.unwrap_or(f64::NAN)), agg);
    }
    Ok(())
}

/// A freshly ripped song: measure it, then settle its album.
pub async fn analyze_new(pool: &Arc<Pool>, config: &Config, id: i64, file_path: &str) -> anyhow::Result<()> {
    if let Some(album) = analyze(pool, config, id, file_path).await? {
        settle_album(&*pool.get()?, config, &album)?;
    }
    Ok(())
}

/// Claim one unmeasured song, so two workers never measure the same one.
fn claim_next(conn: &Connection) -> rusqlite::Result<Option<(i64, String)>> {
    loop {
        let Some((id, file)) = one(
            conn,
            "SELECT t.id, t.file_path FROM tracks t WHERE t.deleted_at IS NULL AND t.audio_analyzed_at IS NULL ORDER BY t.id LIMIT 1",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )?
        else {
            return Ok(None);
        };
        let claimed = conn.execute(
            "UPDATE tracks SET audio_analyzed_at = ?1 WHERE id = ?2 AND audio_analyzed_at IS NULL",
            params![db_stamp(now()), id],
        )?;
        if claimed == 1 {
            return Ok(Some((id, file)));
        }
    }
}

/// Measure every song that hasn't been, a few at a time, forever (hand-added files are
/// picked up on the next pass); albums are settled once a pass ends.
pub async fn backfill(pool: Arc<Pool>, config: Arc<Config>) {
    loop {
        let mut albums = std::collections::BTreeSet::new();
        loop {
            let next = pool.get().ok().and_then(|db| claim_next(&db).ok().flatten());
            let Some((id, file)) = next else { break };
            match analyze(&pool, &config, id, &file).await {
                Ok(Some(album)) => {
                    albums.insert(album);
                }
                Ok(None) => {}
                Err(e) => eprintln!("backfill: {file} failed: {e}"),
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if let Ok(db) = pool.get() {
            for album in &albums {
                if let Err(e) = settle_album(&db, &config, album) {
                    eprintln!("backfill: album {album:?} failed: {e}");
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}
