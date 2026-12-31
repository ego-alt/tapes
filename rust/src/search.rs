//! Whole-library search: songs, albums, artists, shows and episodes, ranked by how well
//! every word of the query matches. A word counts when it is a field's word, starts one,
//! or is a typo or two away from one, after accents, case and punctuation are set aside.

use rusqlite::Connection;
use serde_json::{Value, json};

use crate::db::rows;
use crate::library::{LIBRARY_ORDER, LIVE, album_rows, artist_rows, by_ids};
use crate::podcasts;
use crate::text::{casefold, fold};

pub const KINDS: [&str; 5] = ["artists", "albums", "songs", "shows", "episodes"];
const PAGE: usize = 50;

fn first(kind: &str) -> usize {
    if kind == "songs" { 5 } else { 3 }
}

/// A field's words, folded: runs of ASCII letters and digits, and each other letter alone.
pub fn words(text: &str) -> Vec<String> {
    let folded = casefold(&fold(text));
    let mut out = Vec::new();
    let mut run = String::new();
    for c in folded.chars() {
        if c.is_ascii_digit() || c.is_ascii_lowercase() {
            run.push(c);
            continue;
        }
        if !run.is_empty() {
            out.push(std::mem::take(&mut run));
        }
        if !c.is_ascii() && c.is_alphanumeric() {
            out.push(c.to_string());
        }
    }
    if !run.is_empty() {
        out.push(run);
    }
    out
}

/// Edits (with swaps of neighbours) from a to b, or most + 1 once past most.
fn distance(a: &[char], b: &[char], most: usize) -> usize {
    if a.len().abs_diff(b.len()) > most {
        return most + 1;
    }
    let mut prev2: Option<Vec<usize>> = None;
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, &ca) in a.iter().enumerate().map(|(i, c)| (i + 1, c)) {
        let mut row = vec![i];
        for (j, &cb) in b.iter().enumerate().map(|(j, c)| (j + 1, c)) {
            let v = (prev[j] + 1)
                .min(row[j - 1] + 1)
                .min(prev[j - 1] + usize::from(ca != cb));
            row.push(v);
            if let Some(p2) = &prev2
                && i > 1
                && j > 1
                && ca == b[j - 2]
                && a[i - 2] == cb
            {
                row[j] = row[j].min(p2[j - 2] + 1);
            }
        }
        if row.iter().min().copied().unwrap_or(0) > most {
            return most + 1;
        }
        prev2 = Some(std::mem::replace(&mut prev, row));
    }
    prev[b.len()]
}

/// How a query word matches a field word: 1 itself, 0.8 its start, 0.5 a typo or two away.
fn matches(q: &str, w: &str) -> f64 {
    if w == q {
        return 1.0;
    }
    if w.starts_with(q) {
        return 0.8;
    }
    let (qc, wc): (Vec<char>, Vec<char>) = (q.chars().collect(), w.chars().collect());
    let most = if qc.len() < 4 {
        0
    } else if qc.len() < 7 {
        1
    } else {
        2
    };
    let head = &wc[..qc.len().min(wc.len())];
    if most > 0 && (distance(&qc, &wc, most) <= most || distance(&qc, head, most) <= most) {
        0.5
    } else {
        0.0
    }
}

/// How well every query word matches these fields, weighted to the first; 0 when one doesn't.
pub fn score(query: &[String], fields: &[&str]) -> f64 {
    let split: Vec<Vec<String>> = fields.iter().map(|f| words(f)).collect();
    let mut total = 0.0;
    for q in query {
        let best = split
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let s = f.iter().map(|w| matches(q, w)).fold(0.0, f64::max);
                s * if i == 0 { 1.0 } else { 0.9 }
            })
            .fold(0.0, f64::max);
        if best == 0.0 {
            return 0.0;
        }
        total += best;
    }
    if query.is_empty() {
        0.0
    } else {
        total / query.len() as f64
    }
}

/// The rows whose `fields` match every word, best first, ties in the order given.
fn rank(query: &[String], rows: Vec<Value>, fields: &[&str]) -> Vec<Value> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(f64, Value)> = rows
        .into_iter()
        .map(|r| {
            (
                score(
                    query,
                    &fields.iter().map(|f| r[*f].as_str().unwrap_or("")).collect::<Vec<_>>(),
                ),
                r,
            )
        })
        .filter(|(s, _)| *s != 0.0)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().map(|(_, r)| r).collect()
}

const SONG_FIELDS: &[&str] = &["title", "artist", "album"];

/// Every song's id and searched fields, in the library's order.
fn song_rows(conn: &Connection) -> rusqlite::Result<Vec<Value>> {
    rows(
        conn,
        &format!("SELECT t.id, t.title, t.artist, t.album FROM tracks t WHERE {LIVE} ORDER BY {LIBRARY_ORDER}"),
        [],
        |r| {
            Ok(json!({"id": r.get::<_, i64>(0)?, "title": r.get::<_, String>(1)?,
                  "artist": r.get::<_, Option<String>>(2)?, "album": r.get::<_, Option<String>>(3)?}))
        },
    )
}

/// Ids of the songs matching every word, best first, ties in library order.
pub fn song_ids(conn: &Connection, q: &str) -> rusqlite::Result<Vec<i64>> {
    Ok(rank(&words(q), song_rows(conn)?, SONG_FIELDS)
        .iter()
        .filter_map(|r| r["id"].as_i64())
        .collect())
}

/// A kind's rows, and the fields a query is matched against.
fn rows_of(conn: &Connection, uid: i64, kind: &str) -> rusqlite::Result<(Vec<Value>, &'static [&'static str])> {
    Ok(match kind {
        "artists" => (artist_rows(conn)?, &["name"]),
        "albums" => (album_rows(conn)?, &["name", "artist"]),
        "songs" => (song_rows(conn)?, SONG_FIELDS),
        "shows" => (podcasts::shows(conn, uid, "ORDER BY s.id", &[])?, &["title"]),
        _ => (podcasts::visible(conn, uid)?, &["title", "show"]),
    })
}

/// A page of a kind as it is sent: songs as the page gets them, shows as search lists them.
fn sent(conn: &Connection, kind: &str, page: Vec<Value>) -> rusqlite::Result<Vec<Value>> {
    Ok(match kind {
        "songs" => by_ids(conn, &page.iter().filter_map(|r| r["id"].as_i64()).collect::<Vec<_>>())?,
        "shows" => page
            .into_iter()
            .map(|s| json!({"id": s["id"], "title": s["title"], "has_image": s["has_image"], "source_type": s["source_type"]}))
            .collect(),
        _ => page,
    })
}

/// One kind's matches, ranked, and the page of them from `start`, `size` long.
fn kind_page(
    conn: &Connection,
    uid: i64,
    kind: &str,
    query: &[String],
    start: usize,
    size: usize,
) -> rusqlite::Result<Value> {
    let (all, fields) = rows_of(conn, uid, kind)?;
    let found = rank(query, all, fields);
    let total = found.len();
    let page = found.into_iter().skip(start).take(size).collect();
    Ok(json!({"items": sent(conn, kind, page)?, "total": total}))
}

/// The first few of each kind with their totals, or one kind's page from `offset`.
pub fn search(conn: &Connection, q: &str, uid: i64, kind: Option<&str>, offset: usize) -> rusqlite::Result<Value> {
    let query = words(q);
    let mut out = serde_json::Map::new();
    let kinds: Vec<&str> = kind.map_or_else(|| KINDS.to_vec(), |k| vec![k]);
    for k in kinds {
        let (start, size) = if kind.is_some() { (offset, PAGE) } else { (0, first(k)) };
        out.insert(k.to_string(), kind_page(conn, uid, k, &query, start, size)?);
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_scores() {
        assert_eq!(words("Bon Iver, Bon Iver"), vec!["bon", "iver", "bon", "iver"]);
        assert_eq!(words("陳奕迅 - 無條件"), vec!["陳", "奕", "迅", "無", "條", "件"]);
        assert_eq!(words("Re: Stacks"), vec!["re", "stacks"]);
        let q = words("bon");
        assert_eq!(score(&q, &["Holocene", "Bon Iver", "x"]), 0.9);
        assert_eq!(score(&words("tesselate"), &["Tessellate"]), 0.5);
        assert_eq!(score(&words("zzz"), &["Tessellate"]), 0.0);
    }
}
