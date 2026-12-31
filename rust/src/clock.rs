//! The one clock, and timestamps as the Python app stores and writes them: naive UTC text
//! with microseconds in the database, ISO with +00:00 in answers.

use std::sync::OnceLock;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};

/// Now. TAPES_NOW (an ISO time) sets where the clock starts, for the parity replay.
pub fn now() -> DateTime<Utc> {
    static START: OnceLock<(DateTime<Utc>, Option<DateTime<Utc>>)> = OnceLock::new();
    let (real, set) = START.get_or_init(|| {
        let set = std::env::var("TAPES_NOW")
            .ok()
            .and_then(|s| DateTime::parse_from_rfc3339(&s).ok());
        (Utc::now(), set.map(|t| t.with_timezone(&Utc)))
    });
    set.map_or_else(Utc::now, |t| t + (Utc::now() - *real))
}

pub fn today() -> NaiveDate {
    now().date_naive()
}

/// A moment as SQLAlchemy writes it to SQLite.
pub fn db_stamp(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

/// A stored moment, with or without microseconds (CURRENT_TIMESTAMP has none).
pub fn parse_db(s: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S"))
        .ok()
        .map(|t| t.and_utc())
}

/// Python's `isoformat(timespec="seconds")` of an aware UTC moment.
pub fn iso_seconds(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
}
