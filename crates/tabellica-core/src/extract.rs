//! Extract files (10. Remote sources and extracts, section 5.2).
//!
//! An extract is one SQLite file with the data table, the columns, and the provenance. Tabellica never
//! changes the rows of a file. Each fetch writes a new file with the next generation number.

use crate::error::{CoreError, Result};
use crate::model::{CellValue, ColumnSchema, LogicalType, Provenance, TypeSource};
use crate::naming::{self, quote_ident};
use rusqlite::{Connection, OpenFlags};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::thread::JoinHandle;

const INFO_TABLE: &str = "__arm_extract";
const COLUMN_TABLE: &str = "__arm_extract_columns";

/// The channel between the fetch and the writer holds this many batches.
const CHANNEL_BATCHES: usize = 2;

pub type Batch = Vec<Vec<CellValue>>;

/// A column of a remote result.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteColumn {
    /// The name from the server. It can be empty or a duplicate.
    pub name: String,
    /// The type name of the server, for example `timestamptz`.
    pub remote_type: String,
    pub logical_type: LogicalType,
}

/// The declared type of a column. It gives the same comparisons as the working table of a file
/// (`id = '5'`). A `numeric` column can have numbers and exact text, so it has no declared type.
fn declared_type(c: &RemoteColumn) -> &'static str {
    match c.logical_type {
        LogicalType::Real if !c.remote_type.starts_with("float") => "",
        t => t.sqlite_type(),
    }
}

/// The file name of one generation of an extract.
pub fn file_name(id: &str, generation: u64) -> String {
    format!("{id}-{generation}.db")
}

/// The generation in a file name of [`file_name`].
pub fn generation(path: &Path) -> Option<u64> {
    let stem = path.file_name()?.to_str()?.strip_suffix(".db")?;
    let (id, n) = stem.rsplit_once('-')?;
    uuid::Uuid::parse_str(id).ok()?;
    n.parse().ok()
}

fn lock_path(path: &Path) -> PathBuf {
    path.with_extension("db.lock")
}

/// Protects the file of a running fetch against [`cleanup`], also in other processes.
/// SQLite locks parts of its own file, so the lock is a separate file.
struct FileLock {
    path: PathBuf,
    file: Option<File>,
}

impl FileLock {
    /// `None` if another process or thread has the lock.
    fn try_new(db: &Path) -> Result<Option<FileLock>> {
        let path = lock_path(db);
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| CoreError::from_io(e, &path))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(FileLock {
                path,
                file: Some(file),
            })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => Err(CoreError::from_io(e, &path)),
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        // Windows cannot delete an open file.
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Deletes a file. Returns false if it still exists (for example, another process reads it).
pub fn delete_file(path: &Path) -> bool {
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Deletes the extract files in `dir` that no source uses. Returns the number of files.
///
/// `registered` must read the latest workspace. It runs after Tabellica has the lock of the file: a
/// fetch registers its file before it releases the lock, so a new extract is never deleted.
pub fn cleanup(dir: &Path, mut registered: impl FnMut(&Path) -> Result<bool>) -> Result<usize> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(0);
    };
    let mut n = 0;
    for path in entries.flatten().map(|e| e.path()) {
        if generation(&path).is_none() {
            continue;
        }
        let Some(_lock) = FileLock::try_new(&path)? else {
            continue;
        };
        if !registered(&path)? && delete_file(&path) {
            n += 1;
        }
    }
    Ok(n)
}

/// A complete file that is not registered yet. Drop it without [`NewFile::keep`] to delete the file.
pub struct NewFile {
    path: PathBuf,
    keep: bool,
    // Dropped after the file is deleted (see `Drop`).
    _lock: FileLock,
}

impl NewFile {
    /// Takes the first free generation after `after`.
    fn allocate(dir: &Path, id: &str, after: u64) -> Result<NewFile> {
        std::fs::create_dir_all(dir).map_err(|e| CoreError::from_io(e, dir))?;
        let mut n = after + 1;
        loop {
            let path = dir.join(file_name(id, n));
            if let Some(lock) = FileLock::try_new(&path)? {
                if !path.exists() {
                    return Ok(NewFile {
                        path,
                        keep: false,
                        _lock: lock,
                    });
                }
            }
            n += 1;
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The workspace refers to the file now.
    pub fn keep(mut self) {
        self.keep = true;
    }
}

impl Drop for NewFile {
    fn drop(&mut self) {
        if !self.keep {
            delete_file(&self.path);
        }
    }
}

/// Writes one extract file. A thread inserts the rows, so the fetch and SQLite run at the same time.
/// The channel is bounded, so the memory does not grow with the number of rows.
pub struct ExtractWriter {
    // The fields are dropped in this order: close the channel, then delete the file. `Drop` joins the
    // thread between the two steps.
    tx: Option<SyncSender<Batch>>,
    thread: Option<JoinHandle<Result<Connection>>>,
    file: Option<NewFile>,
}

impl ExtractWriter {
    /// `table` is the SQL name of the extract. `after` is the generation of the current file (or 0).
    pub fn create(
        dir: &Path,
        id: &str,
        after: u64,
        table: &str,
        columns: &[RemoteColumn],
    ) -> Result<ExtractWriter> {
        let file = NewFile::allocate(dir, id, after)?;
        let conn = create_database(file.path(), table, columns)?;
        let insert = format!(
            "INSERT INTO {} VALUES ({})",
            quote_ident(table),
            vec!["?"; columns.len()].join(", ")
        );
        let (tx, rx) = sync_channel(CHANNEL_BATCHES);
        let thread = std::thread::Builder::new()
            .name("tabellica-extract".into())
            .spawn(move || insert_rows(conn, &insert, rx))?;
        Ok(ExtractWriter {
            tx: Some(tx),
            thread: Some(thread),
            file: Some(file),
        })
    }

    pub fn write(&mut self, batch: Batch) -> Result<()> {
        let sent = match &self.tx {
            Some(tx) => tx.send(batch).is_ok(),
            None => false,
        };
        if sent {
            return Ok(());
        }
        // The thread stopped because of an error (for example, the disk is full).
        match self.join() {
            Err(e) => Err(e),
            Ok(_) => Err(CoreError::Internal("the extract writer stopped".into())),
        }
    }

    fn join(&mut self) -> Result<Connection> {
        self.tx = None;
        match self.thread.take().map(|t| t.join()) {
            Some(Ok(r)) => r,
            _ => Err(CoreError::Internal("the extract writer failed".into())),
        }
    }

    /// Waits for the last rows and writes the provenance.
    pub fn finish(mut self, p: &Provenance) -> Result<NewFile> {
        let conn = self.join()?;
        let json = serde_json::to_string(p).map_err(|e| CoreError::Internal(e.to_string()))?;
        conn.execute(
            &format!("INSERT INTO {INFO_TABLE} (provenance) VALUES (?1)"),
            [json],
        )?;
        conn.execute_batch("COMMIT")?;
        conn.close().map_err(|(_, e)| e)?;
        let file = self.file.take().expect("the file exists until `finish`");
        // The workspace will refer to this file, so its data must be on the disk before that.
        File::options()
            .write(true)
            .open(file.path())
            .and_then(|f| f.sync_all())
            .map_err(|e| CoreError::from_io(e, file.path()))?;
        Ok(file)
    }
}

impl Drop for ExtractWriter {
    fn drop(&mut self) {
        // After an error or a cancel: close the database, and then `file` deletes it.
        if self.thread.is_some() {
            let _ = self.join();
        }
    }
}

fn create_database(path: &Path, table: &str, columns: &[RemoteColumn]) -> Result<Connection> {
    let conn = Connection::open(path)?;
    // Nobody reads the file before it is complete, and an incomplete file is deleted. So a journal is
    // not necessary.
    conn.execute_batch(
        "PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF; PRAGMA cache_size = -65536; BEGIN;",
    )?;
    let headers: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
    let names = naming::column_names(&headers);
    let defs: Vec<String> = names
        .iter()
        .zip(columns)
        .map(|(n, c)| format!("{} {}", quote_ident(n), declared_type(c)))
        .collect();
    conn.execute_batch(&format!(
        "CREATE TABLE {} ({});
         CREATE TABLE {INFO_TABLE} (provenance TEXT NOT NULL);
         CREATE TABLE {COLUMN_TABLE} (
           position INTEGER PRIMARY KEY, sql_name TEXT NOT NULL, display_name TEXT NOT NULL,
           logical_type TEXT NOT NULL, remote_type TEXT NOT NULL);",
        quote_ident(table),
        defs.join(", ")
    ))?;
    {
        let mut st = conn.prepare(&format!(
            "INSERT INTO {COLUMN_TABLE} VALUES (?1, ?2, ?3, ?4, ?5)"
        ))?;
        for (i, (n, c)) in names.iter().zip(columns).enumerate() {
            let ty = c.logical_type.as_str();
            st.execute((i as i64, n, &c.name, ty, &c.remote_type))?;
        }
    }
    Ok(conn)
}

fn insert_rows(conn: Connection, sql: &str, rx: Receiver<Batch>) -> Result<Connection> {
    {
        let mut st = conn.prepare(sql)?;
        for batch in rx {
            for row in &batch {
                for (i, v) in row.iter().enumerate() {
                    match v {
                        CellValue::Null => st.raw_bind_parameter(i + 1, rusqlite::types::Null)?,
                        CellValue::Integer(n) => st.raw_bind_parameter(i + 1, n)?,
                        CellValue::Real(f) => st.raw_bind_parameter(i + 1, f)?,
                        CellValue::Text(s) => st.raw_bind_parameter(i + 1, s)?,
                    }
                }
                st.raw_execute()?;
            }
        }
    }
    Ok(conn)
}

/// The schema and the provenance of an extract file.
#[derive(Debug, Clone, PartialEq)]
pub struct FileInfo {
    pub columns: Vec<ColumnSchema>,
    /// The type names of the server, in the order of `columns`.
    pub remote_types: Vec<String>,
    pub provenance: Provenance,
}

/// Reads the information of an extract file. Does not read the rows.
pub fn read_info(path: &Path) -> Result<FileInfo> {
    if !path.is_file() {
        return Err(CoreError::FileNotFound(path.display().to_string()));
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let bad = |e: String| CoreError::Parse(format!("{}: {e}", path.display()));
    let json: String = conn
        .query_row(&format!("SELECT provenance FROM {INFO_TABLE}"), [], |r| {
            r.get(0)
        })
        .map_err(|e| bad(e.to_string()))?;
    let provenance = serde_json::from_str(&json).map_err(|e| bad(e.to_string()))?;
    let mut columns = Vec::new();
    let mut remote_types = Vec::new();
    let mut st = conn.prepare(&format!(
        "SELECT sql_name, display_name, logical_type, remote_type FROM {COLUMN_TABLE} ORDER BY position"
    ))?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        let ty: String = r.get(2)?;
        columns.push(ColumnSchema {
            sql_name: r.get(0)?,
            display_name: r.get(1)?,
            logical_type: LogicalType::parse(&ty)
                .ok_or_else(|| bad(format!("unknown type {ty}")))?,
            type_source: TypeSource::Inferred,
            always_quoted: false,
        });
        remote_types.push(r.get(3)?);
    }
    Ok(FileInfo {
        columns,
        remote_types,
        provenance,
    })
}

/// Gives the data table the SQL name of the workspace. Normally it has the name already.
///
/// The name is in two places. If Tabellica stopped between the two writes of a rename, or if another
/// process renamed the extract, this function makes them agree.
pub fn set_table_name(path: &Path, name: &str) -> Result<()> {
    if !path.is_file() {
        return Err(CoreError::FileNotFound(path.display().to_string()));
    }
    let find = |conn: &Connection| -> Result<String> {
        conn.query_row(
            "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE '\\_\\_arm\\_%' ESCAPE '\\'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| CoreError::Parse(format!("{}: {e}", path.display())))
    };
    let flags = OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    // SQLite names are not case-sensitive, and SQLite refuses a rename that changes only the case.
    if find(&conn)?.eq_ignore_ascii_case(name) {
        return Ok(());
    }
    drop(conn);
    let conn = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    // Another process can read the file at this time.
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    crate::db::in_transaction(&conn, || {
        let current = find(&conn)?;
        if !current.eq_ignore_ascii_case(name) {
            let (from, to) = (quote_ident(&current), quote_ident(name));
            conn.execute_batch(&format!("ALTER TABLE {from} RENAME TO {to}"))?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(name: &str, remote_type: &str, logical_type: LogicalType) -> RemoteColumn {
        RemoteColumn {
            name: name.into(),
            remote_type: remote_type.into(),
            logical_type,
        }
    }

    fn provenance(rows: u64) -> Provenance {
        Provenance {
            connection_id: "c1".into(),
            connection_name: "pg-prod".into(),
            sql: "SELECT 1".into(),
            row_limit: Some(1000),
            fetched_at: "2026-12-07T12:00:00Z".into(),
            rows,
            truncated: false,
            params: None,
        }
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    fn id() -> String {
        uuid::Uuid::now_v7().to_string()
    }

    #[test]
    fn writes_rows_types_and_provenance() {
        let dir = tempfile::tempdir().unwrap();
        let id = id();
        let columns = [
            col("id", "int4", LogicalType::Integer),
            col("total", "numeric", LogicalType::Real),
            col("total", "float8", LogicalType::Real),
            col("", "text", LogicalType::Text),
        ];
        let mut w = ExtractWriter::create(dir.path(), &id, 0, "売上 1", &columns).unwrap();
        let big = "12345678901234567890.5";
        let text = |s: &str| CellValue::Text(s.into());
        w.write(vec![
            vec![CellValue::Integer(5), text(big), text("NaN"), text("")],
            vec![
                CellValue::Integer(6),
                CellValue::Integer(7),
                CellValue::Real(2.0),
                CellValue::Null,
            ],
        ])
        .unwrap();
        let f = w.finish(&provenance(2)).unwrap();
        let path = f.path().to_path_buf();
        f.keep();
        assert_eq!(files(dir.path()), [file_name(&id, 1)]);

        let info = read_info(&path).unwrap();
        let names: Vec<&str> = info.columns.iter().map(|c| c.sql_name.as_str()).collect();
        assert_eq!(names, ["id", "total", "total_2", "column4"]);
        assert_eq!(info.remote_types, ["int4", "numeric", "float8", "text"]);
        assert_eq!(info.provenance, provenance(2));

        let conn = Connection::open(&path).unwrap();
        let get = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
        // `numeric` keeps the exact text and the integer. Empty text is not NULL.
        assert_eq!(
            get("SELECT group_concat(typeof(total) || ' ' || typeof(total_2) || ' ' || typeof(column4)) FROM \"売上 1\""),
            "text text text,integer real null"
        );
        assert_eq!(get("SELECT total FROM \"売上 1\" WHERE id = '5'"), big);
    }

    #[test]
    fn a_new_generation_does_not_touch_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let id = id();
        let columns = [col("a", "int4", LogicalType::Integer)];
        let write = |after, value| {
            let mut w = ExtractWriter::create(dir.path(), &id, after, "t", &columns).unwrap();
            w.write(vec![vec![CellValue::Integer(value)]]).unwrap();
            w.finish(&provenance(1)).unwrap()
        };
        let first = write(0, 1);
        let old = first.path().to_path_buf();
        first.keep();
        // A reader has the old file open while the new file is written (also on Windows).
        let reader = Connection::open_with_flags(&old, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let value = || {
            reader
                .query_row("SELECT a FROM t", [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        assert_eq!(value(), 1);
        let second = write(generation(&old).unwrap(), 2);
        assert_eq!(generation(second.path()), Some(2));
        assert_eq!(value(), 1);
        second.keep();
        drop(reader);
        assert!(delete_file(&old));
        assert_eq!(files(dir.path()), [file_name(&id, 2)]);
    }

    #[test]
    fn an_unfinished_file_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let columns = [col("a", "int4", LogicalType::Integer)];
        let mut w = ExtractWriter::create(dir.path(), &id(), 0, "t", &columns).unwrap();
        for _ in 0..10 {
            w.write(vec![vec![CellValue::Integer(1)]; 1000]).unwrap();
        }
        drop(w);
        assert!(files(dir.path()).is_empty());
        // A complete file that nobody registered.
        let w = ExtractWriter::create(dir.path(), &id(), 0, "t", &columns).unwrap();
        drop(w.finish(&provenance(0)).unwrap());
        assert!(files(dir.path()).is_empty());
        // An error in the writer thread: the row has too many values.
        let mut w = ExtractWriter::create(dir.path(), &id(), 0, "t", &columns).unwrap();
        let wide = vec![vec![CellValue::Null, CellValue::Null]];
        let r = (0..100).try_for_each(|_| w.write(wide.clone()));
        assert_eq!(r.unwrap_err().code(), "SQL_ERROR");
        drop(w);
        assert!(files(dir.path()).is_empty());
    }

    #[test]
    fn cleanup_keeps_registered_and_running_files() {
        let dir = tempfile::tempdir().unwrap();
        let columns = [col("a", "int4", LogicalType::Integer)];
        let kept = |id: &str| {
            let w = ExtractWriter::create(dir.path(), id, 0, "t", &columns).unwrap();
            let f = w.finish(&provenance(0)).unwrap();
            let p = f.path().to_path_buf();
            f.keep();
            p
        };
        let (registered, orphan) = (kept(&id()), kept(&id()));
        std::fs::write(dir.path().join("notes.db"), "x").unwrap();
        let running = ExtractWriter::create(dir.path(), &id(), 0, "t", &columns).unwrap();
        let n = cleanup(dir.path(), |p| Ok(p == registered)).unwrap();
        assert_eq!(n, 1);
        assert!(registered.exists() && !orphan.exists());
        assert!(dir.path().join("notes.db").exists());
        let f = running.finish(&provenance(0)).unwrap();
        assert!(f.path().exists());
    }

    #[test]
    fn renames_the_data_table() {
        let dir = tempfile::tempdir().unwrap();
        let columns = [col("a", "int4", LogicalType::Integer)];
        let w = ExtractWriter::create(dir.path(), &id(), 0, "old", &columns).unwrap();
        let f = w.finish(&provenance(0)).unwrap();
        for name in ["new \"名\"", "T", "t", "t"] {
            set_table_name(f.path(), name).unwrap();
            let conn = Connection::open(f.path()).unwrap();
            let sql = format!("SELECT count(*) FROM {}", quote_ident(name));
            assert_eq!(conn.query_row(&sql, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        }
        assert_eq!(read_info(f.path()).unwrap().columns.len(), 1);
    }

    #[test]
    fn refuses_a_file_that_is_not_an_extract() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.db");
        assert_eq!(read_info(&p).unwrap_err().code(), "FILE_NOT_FOUND");
        std::fs::write(&p, "not a database, only some text").unwrap();
        assert_eq!(read_info(&p).unwrap_err().code(), "PARSE_ERROR");
    }
}
