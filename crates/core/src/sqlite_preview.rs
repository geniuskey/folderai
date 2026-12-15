//! Browse a database without creating journals, locks or shared-memory files.
//! Immutable mode sees only the main file, not changes still in a WAL.
use crate::{Code, Error, Result};
use rusqlite::{limits::Limit, types::ValueRef, Connection, OpenFlags};
use serde::Serialize;
use std::{
    io::Read,
    path::Path,
    time::{Duration, Instant},
};

#[derive(Debug, Serialize)]
pub struct Sample {
    tables: Vec<String>,
    columns: Vec<(String, String)>,
    rows: Vec<Vec<String>>,
    more: bool,
}

fn clipped(value: &str, length: usize) -> String {
    let mut chars = value.chars();
    let mut out: String = chars.by_ref().take(length).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

pub fn sample(path: &Path, table: Option<&str>, offset: u32) -> Result<Sample> {
    let mut header = [0; 16];
    let mut file = crate::platform::open_present(path)?;
    if !file.metadata()?.is_file()
        || file.read_exact(&mut header).is_err()
        || &header != b"SQLite format 3\0"
    {
        return Err(Code::Unsupported.into());
    }
    let mut uri = url::Url::from_file_path(path).map_err(|_| Code::InvalidPath)?;
    uri.set_query(Some("mode=ro&immutable=1"));
    read(&uri, table, offset).map_err(|err| Error::new(Code::Unsupported, err.to_string()))
}

fn read(uri: &url::Url, table: Option<&str>, offset: u32) -> rusqlite::Result<Sample> {
    let mut db = Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, 16 << 20)?;
    db.set_limit(Limit::SQLITE_LIMIT_SQL_LENGTH, 1 << 20)?;
    let start = Instant::now();
    db.progress_handler(1000, Some(move || start.elapsed() > Duration::from_secs(2)))?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY;")?;
    let mut query = db.prepare("SELECT name FROM pragma_table_list WHERE schema='main'
        AND type='table' AND name NOT GLOB 'sqlite_*' AND length(name)<=512 ORDER BY name LIMIT 1000")?;
    let tables = query
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    let mut out = Sample {
        tables,
        columns: vec![],
        rows: vec![],
        more: false,
    };
    let name = match table {
        Some(name) if out.tables.iter().any(|s| s == name) => name,
        Some(_) => return Err(rusqlite::Error::InvalidQuery),
        None => match out.tables.first() {
            Some(name) => name,
            None => return Ok(out),
        },
    };
    let mut schema = db
        .prepare("SELECT name,type FROM pragma_table_xinfo(?1,'main') WHERE hidden!=1 LIMIT 100")?;
    out.columns = schema
        .query_map([name], |row| {
            Ok((
                clipped(&row.get::<_, String>(0)?, 256),
                clipped(&row.get::<_, String>(1)?, 128),
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    // Only names from the schema are used as identifiers. Never accept SQL from the UI.
    let sql = format!(
        "SELECT * FROM main.\"{}\" LIMIT 51 OFFSET ?1",
        name.replace('"', "\"\"")
    );
    let mut statement = db.prepare(&sql)?;
    let mut rows = statement.query([offset])?;
    while let Some(row) = rows.next()? {
        if out.rows.len() == 50 {
            out.more = true;
            break;
        }
        let mut cells = Vec::new();
        for i in 0..out.columns.len() {
            cells.push(match row.get_ref(i)? {
                ValueRef::Null => "NULL".into(),
                ValueRef::Integer(n) => n.to_string(),
                ValueRef::Real(n) => n.to_string(),
                ValueRef::Text(s) => {
                    clipped(&String::from_utf8_lossy(&s[..s.len().min(1024)]), 200)
                }
                ValueRef::Blob(b) => format!("BLOB ({} B)", b.len()),
            });
        }
        out.rows.push(cells);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_quoted_names_pages_and_blobs_without_modifying_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("샘플 #1.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                r#"
            CREATE TABLE "a""b"(id INTEGER, memo TEXT, photo BLOB);
            WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<51)
            INSERT INTO "a""b" SELECT x, NULL, X'0102' FROM n;
            CREATE VIEW v AS SELECT 1;
        "#,
            )
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        let first = sample(&path, None, 0).unwrap();
        assert_eq!(first.tables, ["a\"b"]);
        assert_eq!(first.columns[0].1, "INTEGER");
        assert_eq!(first.rows.len(), 50);
        assert!(first.more);
        let next = sample(&path, Some("a\"b"), 50).unwrap();
        assert_eq!(next.rows[0], ["51", "NULL", "BLOB (2 B)"]);
        assert!(!next.more);
        assert!(sample(&path, Some("v"), 0).is_err());
        assert_eq!(before, std::fs::read(&path).unwrap());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
