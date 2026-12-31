//! Keep playing: songs to follow when a tape or album runs out.
//!
//! Picks from your own listening, nothing outside the library: songs you've played close in
//! time to the ones just heard (the same sitting, both ways), then the same artists and
//! albums, then your favourites, with a little chance so it isn't the same run each time.
//! Songs played in the last couple of hours and anything already queued are left out, and
//! no artist plays twice in a row when it can be helped.
//!
//! The same picks seed the shelf's "Because you played" rows: what you've played most
//! lately, an artist and an album, and what goes with each, the same all day.

use std::collections::{HashMap, HashSet};

use chrono::Duration;
use rusqlite::{Connection, params_from_iter};
use serde_json::Value;

use crate::clock::{db_stamp, now, parse_db, today};
use crate::library::{LIVE, TRACK_COLS, track};

const SESSION_MINUTES: i64 = 45;
const RECENT_HOURS: i64 = 2;
const LATELY_DAYS: i64 = 14;
const TOGETHER: f64 = 2.0;
const ARTIST: f64 = 3.0;
const ALBUM: f64 = 1.5;
const FAVOURITE: f64 = 0.6;
const CHANCE: f64 = 1.0;

/// A small, quick generator (xorshift64*): chance in the picks, seeded for the day's rows.
pub struct Chance(u64);

impl Chance {
    pub fn seeded(seed: &str) -> Chance {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in seed.bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x100000001b3);
        }
        Chance(h | 1)
    }

    pub fn fresh() -> Chance {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        Chance::seeded(&format!("{}{}", t.as_nanos(), std::process::id()))
    }

    /// A number in [0, 1).
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545F4914F6CDD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
}

struct Song {
    id: i64,
    artist: Option<String>,
    album: Option<String>,
    json: Value,
}

fn songs(conn: &Connection, filter: &str, ids: &[i64]) -> rusqlite::Result<Vec<Song>> {
    let sql = format!("SELECT {TRACK_COLS}, t.artist, t.album FROM tracks t WHERE {LIVE}{filter}");
    let mut stmt = conn.prepare(&sql)?;
    stmt.query_map(params_from_iter(ids), |r| {
        Ok(Song {
            id: r.get(0)?,
            artist: r.get(19)?,
            album: r.get(20)?,
            json: track(r)?,
        })
    })?
    .collect()
}

fn in_ids(ids: &[i64]) -> String {
    format!(" AND t.id IN ({})", vec!["?"; ids.len()].join(","))
}

/// How often each song was played within a sitting of a seed song.
fn together(conn: &Connection, uid: i64, seed_ids: &[i64]) -> rusqlite::Result<HashMap<i64, usize>> {
    let marks = vec!["?"; seed_ids.len()].join(",");
    let mut stmt = conn.prepare(&format!(
        "SELECT played_at FROM plays WHERE user_id = {uid} AND track_id IN ({marks}) ORDER BY played_at DESC LIMIT 200"
    ))?;
    let seed_plays: Vec<Option<String>> = stmt
        .query_map(params_from_iter(seed_ids), |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut near = HashMap::new();
    let mut around = conn.prepare("SELECT track_id FROM plays WHERE user_id = ?1 AND played_at BETWEEN ?2 AND ?3")?;
    for at in seed_plays.iter().flatten().filter_map(|s| parse_db(s)) {
        let span = Duration::minutes(SESSION_MINUTES);
        let rows = around.query_map(rusqlite::params![uid, db_stamp(at - span), db_stamp(at + span)], |r| {
            r.get::<_, i64>(0)
        })?;
        for id in rows {
            *near.entry(id?).or_insert(0) += 1;
        }
    }
    Ok(near)
}

/// Up to `limit` songs to follow these seeds, none of `exclude`.
pub fn pick(
    conn: &Connection,
    uid: i64,
    seed_ids: &[i64],
    exclude: &[i64],
    limit: usize,
    chance: &mut Chance,
) -> rusqlite::Result<Vec<Value>> {
    let seeds = if seed_ids.is_empty() {
        Vec::new()
    } else {
        songs(conn, &in_ids(seed_ids), seed_ids)?
    };
    let mut artists: HashMap<String, usize> = HashMap::new();
    for a in seeds
        .iter()
        .filter_map(|s| s.artist.as_deref())
        .filter(|a| !a.is_empty())
    {
        *artists.entry(a.to_lowercase()).or_insert(0) += 1;
    }
    let albums: HashSet<(String, String)> = seeds
        .iter()
        .filter_map(|s| {
            s.album
                .as_deref()
                .filter(|a| !a.is_empty())
                .map(|a| (a.to_lowercase(), s.artist.as_deref().unwrap_or("").to_lowercase()))
        })
        .collect();
    let near = if seed_ids.is_empty() {
        HashMap::new()
    } else {
        together(conn, uid, seed_ids)?
    };
    let mut stmt = conn.prepare("SELECT track_id, count(*) FROM plays WHERE user_id = ?1 GROUP BY track_id")?;
    let plays: HashMap<i64, i64> = stmt
        .query_map([uid], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let since = db_stamp(now() - Duration::hours(RECENT_HOURS));
    let mut stmt = conn.prepare("SELECT track_id FROM plays WHERE user_id = ?1 AND played_at >= ?2")?;
    let recent: HashSet<i64> = stmt
        .query_map(rusqlite::params![uid, since], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let skip: HashSet<i64> = exclude.iter().chain(seed_ids).copied().chain(recent).collect();

    let mut scored: Vec<(f64, Song)> = Vec::new();
    for t in songs(conn, "", &[])? {
        if skip.contains(&t.id) {
            continue;
        }
        let mut score = CHANCE * chance.next();
        score += TOGETHER * (*near.get(&t.id).unwrap_or(&0) as f64).ln_1p();
        if let Some(a) = t.artist.as_deref().filter(|a| !a.is_empty()).map(str::to_lowercase)
            && let Some(n) = artists.get(&a)
        {
            score += ARTIST * (*n as f64 / seeds.len().max(1) as f64 * 2.0).min(1.0);
        }
        if let Some(album) = t.album.as_deref().filter(|a| !a.is_empty())
            && albums.contains(&(album.to_lowercase(), t.artist.as_deref().unwrap_or("").to_lowercase()))
        {
            score += ALBUM;
        }
        score += FAVOURITE * (*plays.get(&t.id).unwrap_or(&0) as f64).ln_1p();
        scored.push((score, t));
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.truncate(limit * 2);
    Ok(spread(scored.into_iter().map(|(_, t)| t).collect(), limit))
}

/// Best first, but never the same artist twice running when another will do.
fn spread(mut pool: Vec<Song>, limit: usize) -> Vec<Value> {
    let mut out: Vec<Song> = Vec::new();
    while !pool.is_empty() && out.len() < limit {
        let last = out.last().map(|t| t.artist.as_deref().unwrap_or("").to_lowercase());
        let i = pool
            .iter()
            .position(|t| Some(t.artist.as_deref().unwrap_or("").to_lowercase()) != last)
            .unwrap_or(0);
        out.push(pool.remove(i));
    }
    out.into_iter().map(|t| t.json).collect()
}

/// The name played most, first seen first among equals.
fn most<'a>(names: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for n in names.filter(|n| !n.is_empty()) {
        match counts.iter_mut().find(|(m, _)| *m == n) {
            Some(c) => c.1 += 1,
            None => counts.push((n, 1)),
        }
    }
    let top = counts.iter().map(|c| c.1).max()?;
    counts.into_iter().find(|c| c.1 == top).map(|c| c.0.to_string())
}

/// Up to two rows: the artist played most in the last fortnight, and the album most
/// played by anyone else, each with songs that go with it but aren't its own.
pub fn because(conn: &Connection, uid: i64, limit: usize) -> rusqlite::Result<Vec<(String, Vec<Value>)>> {
    let since = db_stamp(now() - Duration::days(LATELY_DAYS));
    let mut stmt = conn.prepare(&format!(
        "SELECT t.id, t.artist, t.album FROM tracks t JOIN plays p ON p.track_id = t.id \
         WHERE {LIVE} AND p.user_id = ?1 AND p.played_at >= ?2"
    ))?;
    let plays: Vec<(i64, Option<String>, Option<String>)> = stmt
        .query_map(rusqlite::params![uid, since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let artist = most(plays.iter().filter_map(|p| p.1.as_deref()));
    let album = most(plays.iter().filter(|p| p.1 != artist).filter_map(|p| p.2.as_deref()));
    let mut chance = Chance::seeded(&format!("{uid}:{}", today()));
    let mut rows = Vec::new();
    for (column, seed) in [("artist", artist), ("album", album)] {
        let Some(seed) = seed else { continue };
        let mut stmt = conn.prepare(&format!("SELECT t.id FROM tracks t WHERE {LIVE} AND t.{column} = ?1"))?;
        let own: Vec<i64> = stmt.query_map([&seed], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let mut played: Vec<i64> = plays.iter().map(|p| p.0).filter(|id| own.contains(id)).collect();
        played.sort_unstable();
        played.dedup();
        played.truncate(5);
        let picks = pick(conn, uid, &played, &own, limit, &mut chance)?;
        if picks.len() >= 3 {
            rows.push((seed, picks));
        }
    }
    Ok(rows)
}
