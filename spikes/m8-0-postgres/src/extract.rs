//! Reads a remote result with a cursor and writes it to an SQLite file in batches
//! (spec 10, sections 5.2 and 6).

use crate::limit::Plan;
use crate::types::{self, Conv, Val};
use anyhow::{bail, Context, Result};
use postgres::types::{FromSql, ToSql, Type};
use postgres::Client;
use rusqlite::params_from_iter;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    /// `DECLARE CURSOR` + `FETCH n` with the simple protocol: all values arrive as PostgreSQL text.
    TextCursor,
    /// An unnamed portal (`Bind` + `Execute` with a row count): values arrive in binary.
    BinaryPortal,
}

pub struct Request<'a> {
    pub sql: &'a str,
    pub params: &'a [&'a (dyn ToSql + Sync)],
    pub param_types: &'a [Type],
    pub plan: Plan,
    pub batch: usize,
    pub mode: Mode,
}

#[derive(Debug)]
pub struct Stats {
    pub rows: u64,
    pub truncated: bool,
    pub columns: Vec<(String, String)>,
    pub elapsed: Duration,
    /// Time until the first batch arrived.
    pub first_batch: Duration,
    /// Time that the writer thread spent in SQLite.
    pub write_time: Duration,
    pub file_bytes: u64,
}

pub type Batch = Vec<Vec<Val>>;

pub fn extract(
    client: &mut Client,
    req: &Request,
    out: &Path,
    cancel: &AtomicBool,
    progress: &AtomicU64,
) -> Result<Stats> {
    let started = Instant::now();
    // 1. Describe: column names and types. The server also checks that there is one statement.
    let stmt = client.prepare_typed(req.sql, req.param_types)?;
    let cols: Vec<(String, Type)> = stmt.columns().iter().map(|c| (c.name().to_string(), c.type_().clone())).collect();
    if cols.is_empty() {
        bail!("the statement returns no rows");
    }
    let convs: Vec<Conv> = cols.iter().map(|(_, t)| types::conv_of(t)).collect();

    // 2. The writer thread. A bounded channel limits the memory to a few batches.
    let tmp = out.with_extension("db.tmp");
    let _ = std::fs::remove_file(&tmp);
    let (tx_batch, rx_batch) = sync_channel::<Batch>(2);
    let col_names: Vec<String> = cols.iter().map(|(n, _)| n.clone()).collect();
    let tmp2 = tmp.clone();
    let writer = std::thread::spawn(move || write_sqlite(&tmp2, &col_names, rx_batch));

    // 3. Read in batches. Read one row more than `keep` to detect truncation.
    let want: Option<u64> = match req.plan {
        Plan { keep: Some(k), sql_limit: false } => Some(k + 1),
        _ => None,
    };
    let mut tx = client.build_transaction().read_only(true).start()?;
    let mut read: u64 = 0;
    let mut first_batch = None;
    let mut over = false;
    let fetch = |tx: &mut postgres::Transaction, n: usize| -> Result<Batch> {
        Ok(match req.mode {
            Mode::TextCursor => {
                let msgs = tx.simple_query(&format!("FETCH FORWARD {n} FROM __arm_cursor"))?;
                msgs.into_iter()
                    .filter_map(|m| match m {
                        postgres::SimpleQueryMessage::Row(r) => Some(r),
                        _ => None,
                    })
                    .map(|r| convs.iter().enumerate().map(|(i, c)| types::convert(c, r.get(i))).collect())
                    .collect()
            }
            Mode::BinaryPortal => unreachable!(),
        })
    };
    let result: Result<()> = (|| {
        match req.mode {
            Mode::TextCursor => {
                let decl = tx.prepare_typed(
                    &format!("DECLARE __arm_cursor NO SCROLL CURSOR FOR {}", strip_trailing(req.sql)),
                    req.param_types,
                )?;
                tx.execute(&decl, req.params)?;
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        bail!("cancelled");
                    }
                    let n = match want {
                        Some(w) => (w - read).min(req.batch as u64) as usize,
                        None => req.batch,
                    };
                    if n == 0 {
                        break;
                    }
                    let batch = fetch(&mut tx, n)?;
                    first_batch.get_or_insert_with(|| started.elapsed());
                    let got = batch.len();
                    if !push(&tx_batch, batch, &mut read, req.plan, &mut over, progress)? || got < n {
                        break;
                    }
                }
            }
            Mode::BinaryPortal => {
                let portal = tx.bind(&stmt, req.params)?;
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        bail!("cancelled");
                    }
                    let n = match want {
                        Some(w) => (w - read).min(req.batch as u64) as usize,
                        None => req.batch,
                    };
                    if n == 0 {
                        break;
                    }
                    let rows = tx.query_portal(&portal, n as i32)?;
                    first_batch.get_or_insert_with(|| started.elapsed());
                    let got = rows.len();
                    let mut batch = Vec::with_capacity(got);
                    for r in &rows {
                        let mut v = Vec::with_capacity(cols.len());
                        for (i, (_, ty)) in cols.iter().enumerate() {
                            v.push(crate::binary::decode(ty, r.get::<_, Raw>(i).0)?);
                        }
                        batch.push(v);
                    }
                    if !push(&tx_batch, batch, &mut read, req.plan, &mut over, progress)? || got < n {
                        break;
                    }
                }
            }
        }
        Ok(())
    })();
    drop(tx_batch);
    // Close the cursor and the read-only transaction. A rollback is enough.
    let _ = tx.rollback();
    let write_time = writer.join().map_err(|_| anyhow::anyhow!("writer panicked"))?;
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let write_time = write_time?;
    let rows = read.min(req.plan.keep.unwrap_or(u64::MAX));
    let truncated = match req.plan {
        Plan { keep: Some(k), sql_limit: true } => rows == k && k > 0,
        Plan { keep: Some(_), sql_limit: false } => over,
        Plan { keep: None, .. } => false,
    };
    let columns: Vec<(String, String)> = cols.iter().map(|(n, t)| (n.clone(), t.name().to_string())).collect();
    write_meta(&tmp, req.sql, rows, truncated, &columns)?;
    // Atomic replacement: the old extract stays until here.
    std::fs::rename(&tmp, out).context("replace the extract file")?;
    Ok(Stats {
        rows,
        truncated,
        columns,
        elapsed: started.elapsed(),
        first_batch: first_batch.unwrap_or_default(),
        write_time,
        file_bytes: std::fs::metadata(out)?.len(),
    })
}

/// Sends a batch to the writer. Keeps at most `plan.keep` rows. Returns false when the limit is reached.
fn push(
    tx: &std::sync::mpsc::SyncSender<Batch>,
    mut batch: Batch,
    read: &mut u64,
    plan: Plan,
    over: &mut bool,
    progress: &AtomicU64,
) -> Result<bool> {
    let mut go_on = true;
    if let Some(k) = plan.keep {
        let room = k.saturating_sub(*read);
        if batch.len() as u64 > room {
            batch.truncate(room as usize);
            *over = true;
            go_on = false;
        }
    }
    *read += batch.len() as u64;
    progress.store(*read, Ordering::Relaxed);
    if !batch.is_empty() {
        tx.send(batch).context("the writer stopped")?;
    }
    if let Some(k) = plan.keep {
        if *read >= k && plan.sql_limit {
            go_on = false;
        }
    }
    Ok(go_on)
}

/// `DECLARE … FOR <sql>` cannot have a `;` in the middle. Removes trailing `;`, spaces, and line comments.
fn strip_trailing(sql: &str) -> &str {
    let mut s = sql.trim_end();
    loop {
        let before = s;
        s = s.trim_end_matches(';').trim_end();
        if let Some(last_line_start) = s.rfind('\n') {
            let last = s[last_line_start + 1..].trim_start();
            if last.starts_with("--") {
                s = s[..last_line_start].trim_end();
            }
        }
        if s == before {
            return s;
        }
    }
}

fn write_sqlite(path: &Path, cols: &[String], rx: std::sync::mpsc::Receiver<Batch>) -> Result<Duration> {
    let mut busy = Duration::ZERO;
    let conn = rusqlite::Connection::open(path)?;
    // A new file that nobody reads yet: no journal is needed. The rename makes it visible.
    conn.execute_batch("PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF; PRAGMA cache_size = -65536;")?;
    let defs: Vec<String> = cols.iter().map(|c| format!("\"{}\"", c.replace('"', "\"\""))).collect();
    conn.execute_batch(&format!("CREATE TABLE data ({});", defs.join(", ")))?;
    let placeholders = vec!["?"; cols.len()].join(", ");
    conn.execute_batch("BEGIN")?;
    {
        let mut ins = conn.prepare(&format!("INSERT INTO data VALUES ({placeholders})"))?;
        for batch in rx {
            let t = Instant::now();
            for row in &batch {
                ins.execute(params_from_iter(row.iter().map(to_sql_value)))?;
            }
            busy += t.elapsed();
        }
    }
    let t = Instant::now();
    conn.execute_batch("COMMIT")?;
    busy += t.elapsed();
    Ok(busy)
}

fn write_meta(path: &Path, sql: &str, rows: u64, truncated: bool, cols: &[(String, String)]) -> Result<()> {
    let conn = rusqlite::Connection::open(path)?;
    conn.execute_batch(
        "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);
         CREATE TABLE meta_columns (position INTEGER, name TEXT, pg_type TEXT);",
    )?;
    let now = chrono::Local::now().to_rfc3339();
    for (k, v) in [
        ("sql", sql.to_string()),
        ("fetched_at", now),
        ("rows", rows.to_string()),
        ("truncated", truncated.to_string()),
    ] {
        conn.execute("INSERT INTO meta VALUES (?1, ?2)", (k, v))?;
    }
    for (i, (n, t)) in cols.iter().enumerate() {
        conn.execute("INSERT INTO meta_columns VALUES (?1, ?2, ?3)", (i as i64, n, t))?;
    }
    Ok(())
}

fn to_sql_value(v: &Val) -> rusqlite::types::ToSqlOutput<'_> {
    use rusqlite::types::{ToSqlOutput, ValueRef};
    ToSqlOutput::Borrowed(match v {
        Val::Null => ValueRef::Null,
        Val::Int(i) => ValueRef::Integer(*i),
        Val::Real(f) => ValueRef::Real(*f),
        Val::Text(s) => ValueRef::Text(s.as_bytes()),
    })
}

/// The binary bytes of any value.
pub struct Raw<'a>(pub Option<&'a [u8]>);

impl<'a> FromSql<'a> for Raw<'a> {
    fn from_sql(_: &Type, raw: &'a [u8]) -> std::result::Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Raw(Some(raw)))
    }
    fn from_sql_null(_: &Type) -> std::result::Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Raw(None))
    }
    fn accepts(_: &Type) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn strip_trailing() {
        assert_eq!(super::strip_trailing("SELECT 1;"), "SELECT 1");
        assert_eq!(super::strip_trailing("SELECT 1 ;  \n-- done\n"), "SELECT 1");
        assert_eq!(super::strip_trailing("SELECT ';'"), "SELECT ';'");
    }
}
