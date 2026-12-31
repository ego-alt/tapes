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
use rusqlite::{Connection, params};
use serde_json::Value;

use crate::clock::{db_stamp, now, today};
use crate::db::{id_list, rows};
use crate::library::{LIVE, by_ids};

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
    artist: String,
    album: String,
}

/// What the picks are made from, read once: the library, lightly, and how you've listened.
struct Listening {
    songs: Vec<Song>,
    plays: HashMap<i64, i64>,
    recent: HashSet<i64>,
}

impl Listening {
    fn read(conn: &Connection, uid: i64) -> rusqlite::Result<Listening> {
        let songs = rows(
            conn,
            &format!("SELECT t.id, t.artist, t.album FROM tracks t WHERE {LIVE}"),
            [],
            |r| {
                Ok(Song {
                    id: r.get(0)?,
                    artist: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    album: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                })
            },
        )?;
        let since = db_stamp(now() - Duration::hours(RECENT_HOURS));
        let counts = rows(
            conn,
            "SELECT track_id, count(*), max(played_at) >= ?2 FROM plays WHERE user_id = ?1 GROUP BY track_id",
            params![uid, since],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<bool>>(2)?.unwrap_or(false),
                ))
            },
        )?;
        Ok(Listening {
            songs,
            plays: counts.iter().map(|c| (c.0, c.1)).collect(),
            recent: counts.iter().filter(|c| c.2).map(|c| c.0).collect(),
        })
    }
}

/// How often each song was played within a sitting of a seed song (its last 200 plays).
fn together(conn: &Connection, uid: i64, seed_ids: &[i64]) -> rusqlite::Result<HashMap<i64, usize>> {
    let span = format!("{SESSION_MINUTES} minutes");
    let near = rows(
        conn,
        &format!(
            "WITH seeds AS (SELECT played_at FROM plays WHERE user_id = ?1 AND played_at IS NOT NULL \
             AND track_id IN ({}) ORDER BY played_at DESC LIMIT 200) \
             SELECT p.track_id, count(*) FROM seeds s JOIN plays p ON p.user_id = ?1 AND p.played_at \
             BETWEEN strftime('%Y-%m-%d %H:%M:%f', s.played_at, '-' || ?2) \
             AND strftime('%Y-%m-%d %H:%M:%f', s.played_at, '+' || ?2) GROUP BY p.track_id",
            id_list(seed_ids)
        ),
        params![uid, span],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? as usize)),
    )?;
    Ok(near.into_iter().collect())
}

/// Up to `limit` songs to follow these seeds, none of `exclude`, from what's read.
fn choose(
    conn: &Connection,
    uid: i64,
    heard: &Listening,
    seed_ids: &[i64],
    exclude: &[i64],
    limit: usize,
    chance: &mut Chance,
) -> rusqlite::Result<Vec<Value>> {
    let seeds: Vec<&Song> = heard.songs.iter().filter(|s| seed_ids.contains(&s.id)).collect();
    let mut artists: HashMap<String, usize> = HashMap::new();
    for s in seeds.iter().filter(|s| !s.artist.is_empty()) {
        *artists.entry(s.artist.to_lowercase()).or_insert(0) += 1;
    }
    let albums: HashSet<(String, String)> = seeds
        .iter()
        .filter(|s| !s.album.is_empty())
        .map(|s| (s.album.to_lowercase(), s.artist.to_lowercase()))
        .collect();
    let near = if seed_ids.is_empty() {
        HashMap::new()
    } else {
        together(conn, uid, seed_ids)?
    };
    let mut scored: Vec<(f64, &Song)> = heard
        .songs
        .iter()
        .filter(|t| !exclude.contains(&t.id) && !seed_ids.contains(&t.id) && !heard.recent.contains(&t.id))
        .map(|t| {
            let mut score = CHANCE * chance.next();
            score += TOGETHER * (*near.get(&t.id).unwrap_or(&0) as f64).ln_1p();
            if let Some(n) = artists.get(&t.artist.to_lowercase()).filter(|_| !t.artist.is_empty()) {
                score += ARTIST * (*n as f64 / seeds.len().max(1) as f64 * 2.0).min(1.0);
            }
            if !t.album.is_empty() && albums.contains(&(t.album.to_lowercase(), t.artist.to_lowercase())) {
                score += ALBUM;
            }
            (
                score + FAVOURITE * (*heard.plays.get(&t.id).unwrap_or(&0) as f64).ln_1p(),
                t,
            )
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.truncate(limit * 2);
    by_ids(conn, &spread(scored.into_iter().map(|(_, t)| t).collect(), limit))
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
    choose(
        conn,
        uid,
        &Listening::read(conn, uid)?,
        seed_ids,
        exclude,
        limit,
        chance,
    )
}

/// Best first, but never the same artist twice running when another will do.
fn spread(mut pool: Vec<&Song>, limit: usize) -> Vec<i64> {
    let mut out: Vec<&Song> = Vec::new();
    while !pool.is_empty() && out.len() < limit {
        let last = out.last().map(|t| t.artist.to_lowercase());
        let i = pool
            .iter()
            .position(|t| Some(t.artist.to_lowercase()) != last)
            .unwrap_or(0);
        out.push(pool.remove(i));
    }
    out.into_iter().map(|t| t.id).collect()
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
    let plays: Vec<i64> = rows(
        conn,
        "SELECT track_id FROM plays WHERE user_id = ?1 AND played_at >= ?2",
        params![uid, since],
        |r| r.get(0),
    )?;
    let heard = Listening::read(conn, uid)?;
    let by_id: HashMap<i64, &Song> = heard.songs.iter().map(|s| (s.id, s)).collect();
    let lately: Vec<&Song> = plays.iter().filter_map(|id| by_id.get(id).copied()).collect();
    let artist = most(lately.iter().map(|s| s.artist.as_str()));
    let album = most(
        lately
            .iter()
            .filter(|s| Some(&s.artist) != artist.as_ref())
            .map(|s| s.album.as_str()),
    );
    let mut chance = Chance::seeded(&format!("{uid}:{}", today()));
    let mut out = Vec::new();
    for (seed, of) in [(artist, true), (album, false)] {
        let Some(seed) = seed else { continue };
        let theirs = |s: &Song| if of { s.artist == seed } else { s.album == seed };
        let own: Vec<i64> = heard.songs.iter().filter(|s| theirs(s)).map(|s| s.id).collect();
        let mut played: Vec<i64> = lately.iter().filter(|s| theirs(s)).map(|s| s.id).collect();
        played.sort_unstable();
        played.dedup();
        played.truncate(5);
        let picks = choose(conn, uid, &heard, &played, &own, limit, &mut chance)?;
        if picks.len() >= 3 {
            out.push((seed, picks));
        }
    }
    Ok(out)
}
