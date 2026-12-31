//! The one clock, and timestamps as the Python app stores and writes them: naive UTC text
//! with microseconds in the database, ISO with +00:00 in answers.

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};

/// Now. TAPES_NOW (an ISO time) freezes it, for the parity replay.
pub fn now() -> DateTime<Utc> {
    std::env::var("TAPES_NOW")
        .ok()
        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
        .map_or_else(Utc::now, |t| t.with_timezone(&Utc))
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
