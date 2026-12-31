//! Acoustic fingerprints by Chromaprint's `fpcalc`: one 32-bit frame per ~0.12s of the
//! music's harmonic content, robust to re-encoding and loudness but different for another
//! performance. New rips are compared against the library's to catch the same recording
//! ripped twice. Random frames agreeing within 3 bits is a ~1e-6 event, so unrelated audio
//! scores near 0 and the same recording high: a wide margin around DUP_THRESHOLD.

use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;

use crate::db::rows;
use crate::library::LIVE;

const BIT_THRESH: u32 = 3;
const MAX_OFFSET: isize = 80;
const MIN_OVERLAP: usize = 50;
pub const DUP_THRESHOLD: f64 = 0.30;

/// (duration in seconds, frames) of the file, or None when fpcalc can't read it.
pub async fn compute(path: &Path) -> Option<(i64, Vec<u32>)> {
    let mut cmd = tokio::process::Command::new("fpcalc");
    cmd.arg("-raw").arg(path);
    let out = crate::run::output(&mut cmd, Duration::from_secs(30)).await?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut duration = 0;
    let mut frames = None;
    for line in text.lines() {
        if let Some(d) = line.strip_prefix("DURATION=") {
            duration = d.trim().parse().unwrap_or(0);
        } else if let Some(f) = line.strip_prefix("FINGERPRINT=") {
            frames = decode(f);
        }
    }
    Some((duration, frames.filter(|f| !f.is_empty())?))
}

pub fn encode(frames: &[u32]) -> String {
    frames.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
}

pub fn decode(text: &str) -> Option<Vec<u32>> {
    text.split(',')
        .filter(|x| !x.is_empty())
        .map(|x| x.trim().parse::<i64>().ok().map(|n| n as u32))
        .collect()
}

/// The best-offset fraction of frames that agree within BIT_THRESH bits (0 to 1).
pub fn similarity(a: &[u32], b: &[u32]) -> f64 {
    (-MAX_OFFSET..=MAX_OFFSET)
        .filter_map(|off| {
            let (aa, bb) = if off >= 0 {
                (a.get(off as usize..)?, b)
            } else {
                (a, b.get((-off) as usize..)?)
            };
            let n = aa.len().min(bb.len());
            (n >= MIN_OVERLAP).then(|| {
                aa.iter()
                    .zip(bb)
                    .filter(|(x, y)| (*x ^ *y).count_ones() <= BIT_THRESH)
                    .count() as f64
                    / n as f64
            })
        })
        .fold(0.0, f64::max)
}

/// A library song of about this length whose stored fingerprint matches, by id and title.
pub fn find_dup(conn: &Connection, duration: i64, frames: &[u32]) -> rusqlite::Result<Option<(i64, String)>> {
    let near = if duration > 0 {
        "AND t.duration_s BETWEEN ?1 - 15 AND ?1 + 15"
    } else {
        "AND ?1 = ?1"
    };
    let songs = rows(
        conn,
        &format!("SELECT t.id, t.title, t.fingerprint FROM tracks t WHERE {LIVE} AND t.fingerprint IS NOT NULL {near}"),
        [duration],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
    )?;
    Ok(songs
        .into_iter()
        .find(|(_, _, fp)| decode(fp).is_some_and(|other| similarity(frames, &other) >= DUP_THRESHOLD))
        .map(|(id, title, _)| (id, title)))
}
