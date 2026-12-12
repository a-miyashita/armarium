//! Read-only `ATTACH` of extract files on demand (10. Remote sources and extracts, section 5.2).

use crate::error::{CoreError, Result};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

/// The default `SQLITE_MAX_ATTACHED`. A build flag cannot raise it for `cargo install` ([ADR-0009]).
pub const MAX_ATTACHED: usize = 10;

struct Slot {
    alias: String,
    path: PathBuf,
    used: u64,
}

/// The extract files that one connection has attached.
#[derive(Default)]
pub struct Attachments {
    slots: Vec<Slot>,
    clock: u64,
}

impl Attachments {
    pub fn is_attached(&self, alias: &str) -> bool {
        self.slots.iter().any(|s| s.alias == alias)
    }

    pub fn aliases(&self) -> impl Iterator<Item = &str> {
        self.slots.iter().map(|s| s.alias.as_str())
    }

    /// Attaches a file as `alias`, or marks it as used. If all slots are full, Tabellica detaches the
    /// file that was not used for the longest time, but never a file in `pinned`.
    pub fn ensure(
        &mut self,
        conn: &Connection,
        alias: &str,
        path: &Path,
        pinned: &[String],
    ) -> Result<()> {
        self.clock += 1;
        if let Some(i) = self.slots.iter().position(|s| s.alias == alias) {
            if self.slots[i].path == path {
                self.slots[i].used = self.clock;
                return Ok(());
            }
            self.detach(conn, i)?;
        }
        if self.slots.len() >= MAX_ATTACHED {
            let oldest = (0..self.slots.len())
                .filter(|i| !pinned.contains(&self.slots[*i].alias))
                .min_by_key(|i| self.slots[*i].used)
                .ok_or_else(|| {
                    CoreError::Sql(format!(
                        "a statement can read at most {MAX_ATTACHED} extracts"
                    ))
                })?;
            self.detach(conn, oldest)?;
        }
        // Without this check, SQLite gives only "unable to open database".
        if !path.is_file() {
            return Err(CoreError::FileNotFound(path.display().to_string()));
        }
        conn.execute(
            &format!("ATTACH ?1 AS \"{alias}\""),
            [read_only_uri(&path.to_string_lossy())],
        )?;
        self.slots.push(Slot {
            alias: alias.to_string(),
            path: path.to_path_buf(),
            used: self.clock,
        });
        Ok(())
    }

    fn detach(&mut self, conn: &Connection, i: usize) -> Result<()> {
        conn.execute_batch(&format!("DETACH \"{}\"", self.slots[i].alias))?;
        self.slots.remove(i);
        Ok(())
    }

    /// Detaches a file, so that it can be deleted or changed.
    pub fn release(&mut self, conn: &Connection, path: &Path) -> Result<()> {
        match self.slots.iter().position(|s| s.path == path) {
            Some(i) => self.detach(conn, i),
            None => Ok(()),
        }
    }
}

/// The SQLite URI of a file. The connection must have `SQLITE_OPEN_URI`.
fn read_only_uri(path: &str) -> String {
    let path = if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.to_string()
    };
    let mut uri = String::from("file://");
    if !path.starts_with('/') {
        uri.push('/'); // `C:/…`
    }
    for c in path.chars() {
        match c {
            '%' => uri.push_str("%25"),
            '?' => uri.push_str("%3f"),
            '#' => uri.push_str("%23"),
            c => uri.push(c),
        }
    }
    uri.push_str("?mode=ro");
    uri
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{open_write, DbSettings};

    #[test]
    fn attaches_read_only_and_replaces_the_oldest() {
        let dir = tempfile::tempdir().unwrap();
        let odd = dir.path().join("a #1 100% 売上");
        std::fs::create_dir(&odd).unwrap();
        let file = |i: usize| odd.join(format!("{i}.db"));
        for i in 0..=MAX_ATTACHED {
            let c = Connection::open(file(i)).unwrap();
            c.execute_batch(&format!(
                "CREATE TABLE t{i} (a); INSERT INTO t{i} VALUES ({i})"
            ))
            .unwrap();
        }
        let conn = open_write(&dir.path().join("s.db"), &DbSettings::default()).unwrap();
        let mut at = Attachments::default();
        for i in 0..MAX_ATTACHED {
            at.ensure(&conn, &format!("x{i}"), &file(i), &[]).unwrap();
        }
        let get =
            |i: usize| conn.query_row(&format!("SELECT a FROM t{i}"), [], |r| r.get::<_, i64>(0));
        assert_eq!(get(0).unwrap(), 0);
        assert!(conn.execute_batch("DELETE FROM t0").is_err());

        // `x0` was used again, so `x1` is the oldest. `x1` is pinned, so `x2` goes.
        at.ensure(&conn, "x0", &file(0), &[]).unwrap();
        at.ensure(&conn, "new", &file(MAX_ATTACHED), &["x1".into()])
            .unwrap();
        assert!(get(0).is_ok() && get(1).is_ok() && get(MAX_ATTACHED).is_ok());
        assert!(get(2).is_err() && !at.is_attached("x2"));

        let all: Vec<String> = at.aliases().map(String::from).collect();
        let e = at.ensure(&conn, "x2", &file(2), &all).unwrap_err();
        assert!(e.to_string().contains("at most 10"), "{e}");

        // A released file can be deleted (also on Windows).
        at.release(&conn, &file(0)).unwrap();
        std::fs::remove_file(file(0)).unwrap();
        let e = at.ensure(&conn, "x0", &file(0), &[]).unwrap_err();
        assert_eq!(e.code(), "FILE_NOT_FOUND");
    }
}
