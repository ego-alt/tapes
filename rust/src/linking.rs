//! Linking imported Spotify plays to library songs. The import script (on the Pi) brings the
//! history in with every play naming what was played; this pass, run at startup and after each
//! rip, gives the plays of songs you own their track_id, so the app can count them as what
//! you listen to and show what you're missing. The matcher is the script's, ported as it is.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rusqlite::{Connection, params};

use crate::db::{Pool, rows, tuple};
use crate::text::{casefold, fold, hit, re, split, sub};

const LENGTH_SLACK_S: f64 = 5.0;
const TITLE_ONLY_SLACK_S: f64 = 15.0;

/// The fold the matcher compares with: the script's `fold`, accents set aside and case folded.
fn folded(s: &str) -> String {
    casefold(&fold(s))
}

/// A song or an artist with everything that isn't a letter or a digit set aside.
fn bare(s: &str) -> String {
    sub(re!(r"[\W_]+"), s, "")
}

pub(crate) fn full_title(t: &str) -> String {
    bare(&folded(t))
}

/// A title with its extras set aside: what's in brackets, a dash's tail, a "feat." and all
/// that follow.
fn loose_title(t: &str) -> String {
    let t = folded(t);
    let t = sub(re!(r"\s*[(\[（【].*?[)\]）】]"), &t, "");
    let t = sub(re!(r"\s+[-–—]\s+.*$"), &t, "");
    let t = sub(re!(r"\b(feat|ft)\b\.?.*$"), &t, "");
    let bare = bare(&t);
    if bare.is_empty() { full_title(&t) } else { bare }
}

/// An artist as the set of names it could be written as: each part on its own, and the whole.
fn artist_parts(a: &str) -> HashSet<String> {
    let folded = folded(a);
    let mut keys: HashSet<String> =
        split(re!(r"\s*(?:&|,|;|；|、|/|\bx\b|×|\band\b|\bfeat\b\.?|\bft\b\.?|\bwith\b)\s*"), &folded)
            .iter()
            .map(|p| bare(p))
            .filter(|p| !p.is_empty())
            .collect();
    let whole = bare(&folded);
    if !whole.is_empty() {
        keys.insert(whole);
    }
    keys
}

/// One name in Chinese, Japanese or Korean and the other in Latin letters: the same artist
/// spelled two ways (陳奕迅 / Eason Chan), never two Latin names (a cover).
fn other_script(a: &str, b: &str) -> bool {
    let cjk = re!(r"[\x{1100}-\x{11ff}\x{3040}-\x{30ff}\x{3400}-\x{9fff}\x{ac00}-\x{d7af}\x{f900}-\x{faff}]");
    hit(cjk, a) != hit(cjk, b)
}

/// The key a dismissal is stored under, so "Bon Iver" and "bon iver" are the same row.
pub fn dismiss_key(artist: &str, name: &str) -> String {
    format!("{}|{}", folded(artist), folded(name))
}

struct Song {
    id: i64,
    artist: String,
    duration: Option<f64>,
    full: String,
    loose: String,
    parts: HashSet<String>,
    /// With the full title, what tells a recording apart from its twins.
    bare_artist: String,
}

fn near(duration: Option<f64>, length_ms: Option<i64>, slack: f64) -> bool {
    length_ms.is_some_and(|ms| duration.is_some_and(|d| (d - ms as f64 / 1000.0).abs() <= slack))
}

/// Which of the candidates is the played song.
fn closest(found: &[usize], library: &[Song], length_ms: Option<i64>) -> Option<usize> {
    if found.len() == 1 {
        return Some(found[0]);
    }
    let same: HashSet<(&str, &str)> = found.iter().map(|&i| (library[i].bare_artist.as_str(), library[i].full.as_str())).collect();
    let known: Vec<f64> = found.iter().filter_map(|&i| library[i].duration).collect();
    if same.len() == 1 && !known.is_empty() {
        let spread = known.iter().copied().fold(f64::MIN, f64::max) - known.iter().copied().fold(f64::MAX, f64::min);
        if spread <= 2.0 {
            return found.iter().copied().min_by_key(|&i| library[i].id); // one song ripped twice: the first copy
        }
    }
    let fits: Vec<usize> =
        found.iter().copied().filter(|&i| near(library[i].duration, length_ms, LENGTH_SLACK_S)).collect();
    (fits.len() == 1).then(|| fits[0])
}

/// Link the Spotify plays of songs now in the library, rank the history again, and say so
/// in the log.
pub async fn relink(pool: Arc<Pool>) {
    let linked = tokio::task::spawn_blocking(move || -> anyhow::Result<usize> {
        let conn = pool.get()?;
        let linked = link_spotify(&conn)?;
        let tx = conn.unchecked_transaction()?;
        rank_history(&tx)?;
        tx.commit()?;
        Ok(linked)
    })
    .await;
    match linked.unwrap_or_else(|e| Err(e.into())) {
        Ok(0) => {}
        Ok(n) => eprintln!("linked {n} spotify plays to library songs"),
        Err(e) => eprintln!("spotify linking failed: {e}"),
    }
}

/// Add up the Spotify plays per song and per album into `history`. Run in a transaction,
/// whenever plays gain or lose their songs.
pub fn rank_history(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM history", [])?;
    for (kind, name) in [("songs", "title"), ("albums", "album")] {
        conn.execute(
            &format!(
                "INSERT INTO history (user_id, kind, artist, name, plays, plays_owned, songs, since) \
                 SELECT user_id, ?1, coalesce(artist, ''), coalesce({name}, ''), count(*), count(track_id), \
                 count(DISTINCT source_id), substr(min(played_at), 1, 4) FROM plays \
                 WHERE source = 'spotify' AND kind = 'song' AND (?1 = 'songs' OR coalesce({name}, '') != '') \
                 GROUP BY 1, 3, 4"
            ),
            [kind],
        )?;
    }
    Ok(())
}

/// Link every unlinked Spotify play whose song is in the library. Idempotent: plays already
/// linked are left alone, so a rip only ever adds. Returns how many plays were linked.
pub fn link_spotify(conn: &Connection) -> rusqlite::Result<usize> {
    let library: Vec<Song> = rows(
        conn,
        "SELECT id, coalesce(title, ''), coalesce(artist, ''), duration_s FROM tracks WHERE deleted_at IS NULL",
        (),
        tuple,
    )?
    .into_iter()
    .map(|(id, title, artist, duration): (i64, String, String, Option<f64>)| Song {
        id,
        duration,
        full: full_title(&title),
        loose: loose_title(&title),
        parts: artist_parts(&artist),
        bare_artist: bare(&folded(&artist)),
        artist,
    })
    .collect();
    let mut by_full: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_loose: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, song) in library.iter().enumerate() {
        by_full.entry(&song.full).or_default().push(i);
        by_loose.entry(&song.loose).or_default().push(i);
    }
    // Each unlinked play's longest play: the song's length, when one ran to the end.
    let songs: Vec<(i64, String, String, String, Option<i64>)> = rows(
        conn,
        "SELECT user_id, source_id, coalesce(artist, ''), coalesce(title, ''), max(ms_played) FROM plays \
         WHERE source = 'spotify' AND kind = 'song' AND track_id IS NULL GROUP BY user_id, source_id",
        (),
        tuple,
    )?;
    let tx = conn.unchecked_transaction()?;
    let mut linked = 0;
    for (user_id, source_id, artist, title, length_ms) in &songs {
        let parts = artist_parts(artist);
        let (full, loose) = (full_title(title), loose_title(title));
        let owns = |i: &usize| !library[*i].parts.is_disjoint(&parts);
        let respelled = |i: &usize| {
            other_script(&library[*i].artist, artist) && near(library[*i].duration, *length_ms, TITLE_ONLY_SLACK_S)
        };
        let pick = |index: &HashMap<&str, Vec<usize>>, key: &str, keep: &dyn Fn(&usize) -> bool| -> Vec<usize> {
            index.get(key).into_iter().flatten().copied().filter(|i| keep(i)).collect()
        };
        let tries = [(&by_full, &full, &owns as &dyn Fn(&usize) -> bool), (&by_loose, &loose, &owns), (&by_loose, &loose, &respelled)];
        let found = tries.into_iter().map(|(index, key, keep)| pick(index, key, keep)).find(|f| !f.is_empty()).unwrap_or_default();
        let Some(idx) = closest(&found, &library, *length_ms) else {
            continue;
        };
        linked += tx.execute(
            "UPDATE plays SET track_id = ?1 WHERE user_id = ?2 AND source = 'spotify' AND source_id = ?3 \
             AND track_id IS NULL",
            params![library[idx].id, user_id, source_id],
        )?;
    }
    tx.commit()?;
    Ok(linked)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;

    use crate::db;

    fn test_db() -> Connection {
        let conn = db::open(Path::new(":memory:")).unwrap();
        conn.execute_batch(include_str!("schema.sql")).unwrap();
        conn.execute("INSERT INTO users (id, username) VALUES (1, 'you')", ()).unwrap();
        conn
    }

    fn add_track(conn: &Connection, id: i64, title: &str, artist: &str, duration: Option<f64>) {
        conn.execute(
            "INSERT INTO tracks (id, file_path, title, artist, duration_s) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, format!("/t/{id}.mp3"), title, artist, duration],
        )
        .unwrap();
    }

    fn add_play(conn: &Connection, source_id: &str, artist: &str, title: &str, ms: Option<i64>) {
        conn.execute(
            "INSERT INTO plays (user_id, source, source_id, kind, title, artist, ms_played) \
             VALUES (1, 'spotify', ?1, 'song', ?2, ?3, ?4)",
            params![source_id, title, artist, ms],
        )
        .unwrap();
    }

    fn linked(conn: &Connection, source_id: &str) -> Option<i64> {
        conn.query_row("SELECT track_id FROM plays WHERE source_id = ?1", [source_id], |r| r.get(0)).unwrap()
    }

    #[test]
    fn links_a_played_song_you_own() {
        let conn = test_db();
        add_track(&conn, 1, "Holocene", "Bon Iver", Some(304.0));
        add_play(&conn, "sp1", "Bon Iver", "Holocene", Some(304_000));
        assert_eq!(link_spotify(&conn).unwrap(), 1);
        assert_eq!(linked(&conn, "sp1"), Some(1));
        assert_eq!(link_spotify(&conn).unwrap(), 0);
    }

    #[test]
    fn links_through_extras_and_scripts() {
        let conn = test_db();
        add_track(&conn, 1, "Don't Forget About Me", "Dominic Fike", Some(180.0));
        add_track(&conn, 2, "無條件", "陳奕迅", Some(265.0));
        add_play(&conn, "sp1", "Dominic Fike", "Don't Forget About Me (Demos)", Some(180_000));
        add_play(&conn, "sp2", "Eason Chan", "無條件", Some(265_000));
        add_track(&conn, 3, "白月光与朱砂痣 (中英文版)", "大籽; 嘿人李逵Noisemakers", Some(240.0));
        add_play(&conn, "sp3", "Nobody", "Nothing At All", None);
        add_play(&conn, "sp4", "大籽", "白月光与朱砂痣 - 中英文版", Some(240_000));
        assert_eq!(link_spotify(&conn).unwrap(), 3);
        assert_eq!(linked(&conn, "sp1"), Some(1));
        assert_eq!(linked(&conn, "sp2"), Some(2));
        assert_eq!(linked(&conn, "sp3"), None);
        assert_eq!(linked(&conn, "sp4"), Some(3));
    }

    #[test]
    fn a_song_ripped_twice_gets_the_first_copy() {
        let conn = test_db();
        add_track(&conn, 7, "Holocene", "Bon Iver", Some(304.0));
        add_track(&conn, 3, "Holocene", "Bon Iver", Some(305.0));
        add_play(&conn, "sp1", "Bon Iver", "Holocene", Some(304_000));
        assert_eq!(link_spotify(&conn).unwrap(), 1);
        assert_eq!(linked(&conn, "sp1"), Some(3));
    }

    #[test]
    fn names_are_read_the_way_the_script_reads_them() {
        assert_eq!(bare(&folded("Don't Forget!")), "dontforget");
        assert_eq!(bare(&folded("陳奕迅")), "陳奕迅");
        assert_eq!(loose_title("Song [Live] feat. Someone"), "song");
        let parts = artist_parts("The National / Big Thief");
        assert!(parts.contains("thenational"));
        assert!(parts.contains("bigthief"));
    }
}
