//! The database: one SQLite file, its schema in schema.sql. Connections are pooled, so each
//! keeps its prepared statements between requests, and every query goes through `rows` or
//! `one`, which prepare through that cache.

use std::collections::HashMap;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use rusqlite::{Connection, Params, Row};
use serde_json::Value;

const IDLE: usize = 8;

pub fn open(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA busy_timeout=5000;")?;
    conn.set_prepared_statement_cache_capacity(64);
    Ok(conn)
}

pub struct Pool {
    path: PathBuf,
    idle: Mutex<Vec<Connection>>,
}

impl Pool {
    /// The pool for the database at `path`, made (folder, tables and indexes) where it isn't yet.
    pub fn new(path: PathBuf) -> Result<Arc<Pool>> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let first = open(&path)?;
        first.execute_batch(include_str!("schema.sql"))?;
        Ok(Arc::new(Pool { path, idle: Mutex::new(vec![first]) }))
    }

    /// A connection: an idle one, or a new one when all are busy.
    pub fn get(self: &Arc<Pool>) -> Result<Db> {
        let idle = self.idle.lock().expect("the pool").pop();
        let conn = match idle {
            Some(c) => c,
            None => open(&self.path)?,
        };
        Ok(Db { conn: Some(conn), pool: self.clone() })
    }
}

/// A pooled connection, back in the pool when dropped.
pub struct Db {
    conn: Option<Connection>,
    pool: Arc<Pool>,
}

impl Deref for Db {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.conn.as_ref().expect("a connection until dropped")
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        let mut idle = self.pool.idle.lock().expect("the pool");
        if idle.len() < IDLE
            && let Some(conn) = self.conn.take()
        {
            idle.push(conn);
        }
    }
}

/// Every row of a query, mapped.
pub fn rows<T, P: Params>(
    conn: &Connection,
    sql: &str,
    params: P,
    f: impl FnMut(&Row) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    conn.prepare_cached(sql)?.query_map(params, f)?.collect()
}

/// The first row of a query, mapped, if there is one.
pub fn one<T, P: Params>(
    conn: &Connection,
    sql: &str,
    params: P,
    f: impl FnOnce(&Row) -> rusqlite::Result<T>,
) -> rusqlite::Result<Option<T>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let mut found = stmt.query(params)?;
    found.next()?.map(f).transpose()
}

/// Ids written into SQL: "1,2,3" (they are numbers, so nothing to escape).
pub fn id_list(ids: &[i64]) -> String {
    ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
}

/// A row as a tuple of its columns.
pub fn tuple<T: for<'a> TryFrom<&'a Row<'a>, Error = rusqlite::Error>>(r: &Row) -> rusqlite::Result<T> {
    T::try_from(r)
}

/// Rows put in the order of `ids` (by their "id"), any not found left out.
pub fn in_order(ids: &[i64], found: Vec<Value>) -> Vec<Value> {
    let by_id: HashMap<i64, Value> = found.into_iter().filter_map(|v| Some((v["id"].as_i64()?, v))).collect();
    ids.iter().filter_map(|i| by_id.get(i).cloned()).collect()
}

/// A JSON value as SQLAlchemy would hand it to SQLite.
pub fn value(v: &Value) -> rusqlite::types::Value {
    use rusqlite::types::Value as Sql;
    match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(i64::from(*b)),
        Value::Number(n) => n.as_i64().map_or_else(|| Sql::Real(n.as_f64().unwrap_or_default()), Sql::Integer),
        Value::String(s) => Sql::Text(s.clone()),
        other => Sql::Text(other.to_string()),
    }
}
