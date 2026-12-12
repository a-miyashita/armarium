//! User SQL: sandbox, statement splitting, lazy loading, and results (07. SQL).

use crate::db::auth::Readable;
use crate::engine::{extract_alias, Inner};
use crate::error::{CoreError, Result};
use crate::model::*;
#[cfg(feature = "remote")]
use crate::naming;
use rusqlite::ffi;
use serde::Serialize;
use std::time::Instant;
use ts_rs::TS;

#[derive(Debug, Clone, Default)]
pub struct SqlOptions {
    /// Refuse DML (the MCP `query` tool and `--read-only`).
    pub read_only: bool,
    /// Commit a DML statement although its change is larger than the undo limit.
    pub allow_no_undo: bool,
    /// The largest number of rows in a result of a query without a top-level `LIMIT`. `None`: no limit.
    pub row_limit: Option<u64>,
    /// The values of `:name`. Only a workbook cell has parameters.
    pub params: Vec<(String, CellValue)>,
    /// The workbook results that the SQL can read: the name, and the result.
    pub results: Vec<(String, ViewId)>,
}

/// The row limit of the GUI for local SQL (07. SQL, section 4.1).
pub const LOCAL_ROW_LIMIT: u64 = 1_000_000;

/// The results of a run. Tabellica stops at the first error.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SqlRun {
    pub results: Vec<StatementResult>,
    pub error: Option<SqlError>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SqlError {
    pub code: String,
    pub message: String,
    /// The index of the statement that failed.
    pub statement_index: u32,
    /// The start of the statement in the text, in UTF-16 code units (for the editor).
    pub offset: u32,
    /// The start of the statement in the text, in bytes.
    pub byte_offset: u32,
}

/// Runs one or more statements, separated by `;`.
pub(crate) fn run(inner: &mut Inner, text: &str, opts: &SqlOptions) -> SqlRun {
    let mut results = Vec::new();
    if let Err(e) = preload(inner, text) {
        return SqlRun {
            results,
            error: Some(SqlError {
                code: e.code().into(),
                message: e.to_string(),
                statement_index: 0,
                offset: 0,
                byte_offset: 0,
            }),
        };
    }
    let mut pos = 0usize;
    let mut index = 0u32;
    while pos < text.len() {
        let started = Instant::now();
        match run_next(inner, text, pos, opts) {
            Ok(None) => break,
            Ok(Some((len, mut res))) => {
                let ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
                if let Some(r) = res.as_mut() {
                    match r {
                        StatementResult::Rows { elapsed_ms, .. }
                        | StatementResult::Changed { elapsed_ms, .. } => *elapsed_ms = ms,
                    }
                }
                results.extend(res);
                pos += len;
                index += 1;
            }
            Err(e) => {
                inner.sandbox.end();
                let start = pos + leading_trivia(&text[pos..]);
                return SqlRun {
                    results,
                    error: Some(SqlError {
                        code: e.code().into(),
                        message: e.to_string(),
                        statement_index: index,
                        offset: text[..start].encode_utf16().count() as u32,
                        byte_offset: start as u32,
                    }),
                };
            }
        }
    }
    inner.sandbox.end();
    SqlRun {
        results,
        error: None,
    }
}

/// The result of a local workbook cell.
#[cfg(feature = "remote")]
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CellRows {
    pub result: ViewId,
    pub rows: u64,
    pub truncated: bool,
    pub truncated_extracts: Vec<String>,
}

/// Runs the SQL of a local workbook cell: one query. It can read `opts.results` by their names.
#[cfg(feature = "remote")]
pub(crate) fn run_cell(inner: &mut Inner, text: &str, opts: &SqlOptions) -> Result<CellRows> {
    let opts = SqlOptions {
        read_only: true,
        ..opts.clone()
    };
    preload(inner, text)?;
    let r = create_result_views(inner, &opts.results).and_then(|()| {
        let one = || CoreError::InvalidArgument("a cell must have one query".into());
        let (len, result) = run_next(inner, text, 0, &opts)?.ok_or_else(one)?;
        let Some(StatementResult::Rows {
            result_id,
            row_count,
            truncated,
            truncated_extracts,
            ..
        }) = result
        else {
            return Err(one());
        };
        let rest = &text[len..];
        if leading_trivia(rest) < rest.len() {
            inner.close_view(result_id)?;
            return Err(CoreError::InvalidArgument(
                "a cell can have only one statement".into(),
            ));
        }
        Ok(CellRows {
            result: result_id,
            rows: row_count,
            truncated,
            truncated_extracts,
        })
    });
    inner.sandbox.end();
    drop_result_views(inner, &opts.results);
    r
}

/// Makes a temporary view for each workbook result, with the names of its columns.
#[cfg(feature = "remote")]
fn create_result_views(inner: &Inner, results: &[(String, ViewId)]) -> Result<()> {
    for (name, id) in results {
        let (columns, _) = inner.result_meta(*id)?;
        let headers: Vec<String> = columns.into_iter().map(|c| c.name).collect();
        let names: Vec<String> = naming::column_names(&headers)
            .iter()
            .map(|n| naming::quote_ident(n))
            .collect();
        let cells: Vec<String> = (0..names.len()).map(|i| format!("c{i}")).collect();
        inner.conn.execute_batch(&format!(
            "CREATE TEMP VIEW {} ({}) AS SELECT {} FROM main.\"{}\"",
            naming::quote_ident(name),
            names.join(", "),
            cells.join(", "),
            crate::engine::result_table_name(*id)
        ))?;
    }
    Ok(())
}

#[cfg(feature = "remote")]
fn drop_result_views(inner: &Inner, results: &[(String, ViewId)]) {
    for (name, _) in results {
        let sql = format!("DROP VIEW IF EXISTS temp.{}", naming::quote_ident(name));
        if let Err(e) = inner.conn.execute_batch(&sql) {
            tracing::warn!("cannot drop the view of a workbook result: {e}");
        }
    }
}

/// Binds the parameters of a workbook cell. An unknown name is an error: SQLite would use NULL.
fn bind(st: &mut rusqlite::Statement<'_>, opts: &SqlOptions) -> Result<()> {
    for i in 1..=st.parameter_count() {
        let name = st.parameter_name(i).map(str::to_string);
        // Without workbook parameters, SQLite uses NULL (a console, or MCP).
        if opts.params.is_empty() {
            return Ok(());
        }
        let value = name
            .as_deref()
            .and_then(|n| n.strip_prefix(':'))
            .and_then(|n| opts.params.iter().find(|(p, _)| p == n))
            .ok_or_else(|| {
                let name = name.clone().unwrap_or_else(|| "?".into());
                CoreError::InvalidArgument(format!("the parameter {name} is not declared"))
            })?;
        st.raw_bind_parameter(i, value.1.to_sql_value())?;
    }
    Ok(())
}

/// The length of whitespace and comments at the start of the text.
fn leading_trivia(s: &str) -> usize {
    let b = s.as_bytes();
    let mut i = 0;
    loop {
        while i < b.len() && (b[i] as char).is_ascii_whitespace() {
            i += 1;
        }
        if b[i..].starts_with(b"--") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if b[i..].starts_with(b"/*") {
            match s[i + 2..].find("*/") {
                Some(e) => i += e + 4,
                None => return b.len(),
            }
        } else {
            return i;
        }
    }
}

/// Loads the tables whose SQL names occur in the text ([07. SQL], section 3.2).
fn preload(inner: &mut Inner, text: &str) -> Result<()> {
    let tokens = identifiers(text);
    let ids: Vec<TableId> = inner
        .tables
        .values()
        .filter(|t| {
            t.data.is_none()
                && tokens
                    .iter()
                    .any(|tok| tok.eq_ignore_ascii_case(&t.sql_name))
        })
        .map(|t| t.id)
        .collect();
    for id in ids {
        inner.ensure_loaded(id)?;
    }
    Ok(())
}

/// An identifier or a keyword in SQL text.
struct Word {
    text: String,
    quoted: bool,
    /// The number of open parentheses before the word.
    depth: u32,
}

/// Identifiers in SQL text (plain and quoted), without strings and comments.
pub fn identifiers(text: &str) -> Vec<String> {
    words(text).into_iter().map(|w| w.text).collect()
}

/// True if the query has a `LIMIT` of its own. `LIMIT` is a reserved word in SQLite, and a `LIMIT`
/// outside of parentheses always belongs to the whole query.
fn has_top_level_limit(sql: &str) -> bool {
    words(sql)
        .iter()
        .any(|w| w.depth == 0 && !w.quoted && w.text.eq_ignore_ascii_case("limit"))
}

fn words(text: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut depth = 0u32;
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '-' && chars.get(i + 1) == Some(&'-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else if c == '\'' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i += 1;
        } else if c == '"' || c == '`' || c == '[' {
            let close = if c == '[' { ']' } else { c };
            let mut s = String::new();
            i += 1;
            while i < chars.len() {
                if chars[i] == close {
                    if close != ']' && chars.get(i + 1) == Some(&close) {
                        s.push(close);
                        i += 2;
                        continue;
                    }
                    break;
                }
                s.push(chars[i]);
                i += 1;
            }
            i += 1;
            out.push(Word {
                text: s,
                quoted: true,
                depth,
            });
        } else if c.is_alphabetic() || c == '_' {
            let mut s = String::new();
            while i < chars.len()
                && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$')
            {
                s.push(chars[i]);
                i += 1;
            }
            out.push(Word {
                text: s,
                quoted: false,
                depth,
            });
        } else {
            match c {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
            i += 1;
        }
    }
    out
}

/// Finds the length of the next statement with the SQLite parser (the authorizer is enabled).
/// Returns `None` if only whitespace and comments remain.
fn split_next(conn: &rusqlite::Connection, rest: &str) -> Result<Option<(usize, bool)>> {
    let db = unsafe { conn.handle() };
    let mut stmt: *mut ffi::sqlite3_stmt = std::ptr::null_mut();
    let mut tail: *const std::ffi::c_char = std::ptr::null();
    let ptr = rest.as_ptr() as *const std::ffi::c_char;
    let rc = unsafe { ffi::sqlite3_prepare_v2(db, ptr, rest.len() as i32, &mut stmt, &mut tail) };
    let len = if tail.is_null() {
        rest.len()
    } else {
        (tail as usize) - (ptr as usize)
    };
    if rc != ffi::SQLITE_OK {
        let msg = unsafe { std::ffi::CStr::from_ptr(ffi::sqlite3_errmsg(db)) }
            .to_string_lossy()
            .into_owned();
        if !stmt.is_null() {
            unsafe { ffi::sqlite3_finalize(stmt) };
        }
        return Err(
            if rc == ffi::SQLITE_AUTH || msg.contains("not authorized") {
                CoreError::SqlForbidden(msg)
            } else if rc == ffi::SQLITE_INTERRUPT {
                CoreError::Cancelled
            } else {
                CoreError::Sql(msg)
            },
        );
    }
    if stmt.is_null() {
        return Ok(None);
    }
    unsafe { ffi::sqlite3_finalize(stmt) };
    Ok(Some((len, true)))
}

/// The tables that user SQL can use now: the loaded tables and the attached extracts.
fn readable(inner: &Inner, opts: &SqlOptions) -> Readable {
    let mut out = Readable {
        results: opts
            .results
            .iter()
            .map(|(name, id)| (name.clone(), crate::engine::result_table_name(*id)))
            .collect(),
        ..Readable::default()
    };
    for t in inner.tables.values() {
        let Some(d) = &t.data else { continue };
        if d.extract.is_none() {
            out.working.push(t.sql_name.clone());
            continue;
        }
        let alias = extract_alias(t.id);
        if inner.attached.is_attached(&alias) {
            out.extracts.push((alias, t.sql_name.clone()));
        }
    }
    out
}

/// Makes a table available that SQLite did not find: loads a file, or attaches an extract.
/// `pinned` gets the extracts that the statement needs. Returns false if nothing can help.
fn provide_table(inner: &mut Inner, name: &str, pinned: &mut Vec<String>) -> Result<bool> {
    let Ok(id) = inner.find_table(name) else {
        return Ok(false);
    };
    if inner.table(id)?.data.is_none() {
        inner.ensure_loaded(id)?;
        if inner.data(id)?.extract.is_none() {
            return Ok(true);
        }
    }
    let alias = extract_alias(id);
    if inner.data(id)?.extract.is_none() || inner.attached.is_attached(&alias) {
        return Ok(false);
    }
    inner.attach_pinned(id, pinned)?;
    pinned.push(alias);
    Ok(true)
}

fn missing_table(msg: &str) -> Option<String> {
    let rest = msg.split("no such table: ").nth(1)?;
    let name = rest.trim();
    let name = name.strip_prefix("main.").unwrap_or(name);
    Some(name.to_string())
}

/// Prepares and runs the next statement. Returns the consumed length and the result.
fn run_next(
    inner: &mut Inner,
    text: &str,
    pos: usize,
    opts: &SqlOptions,
) -> Result<Option<(usize, Option<StatementResult>)>> {
    let rest = &text[pos..];
    // Prepare with the authorizer; load tables that are missing and try again.
    // Each attempt makes one more table available, so the loop ends.
    let mut pinned = Vec::new();
    let len = loop {
        inner.sandbox.begin(readable(inner, opts), opts.read_only);
        let r = split_next(&inner.conn, rest);
        let report = inner.sandbox.report();
        inner.sandbox.end();
        match r {
            Ok(None) => return Ok(None),
            Ok(Some((len, _))) => break len,
            Err(CoreError::Sql(msg)) => {
                let found = match missing_table(&msg) {
                    Some(name) => provide_table(inner, &name, &mut pinned)?,
                    None => false,
                };
                if !found {
                    return Err(CoreError::Sql(msg));
                }
            }
            Err(CoreError::SqlForbidden(msg)) => {
                return Err(CoreError::SqlForbidden(match report.denied {
                    Some(d) => format!("{d} is not allowed"),
                    None => msg,
                }))
            }
            Err(e) => return Err(e),
        }
    };
    let raw = &rest[..len];
    let stmt_text = raw[leading_trivia(raw)..]
        .trim_end()
        .trim_end_matches(';')
        .trim_end()
        .to_string();
    if stmt_text.is_empty() {
        return Ok(Some((len, None)));
    }
    let result = execute(inner, &stmt_text, opts)?;
    Ok(Some((len, Some(result))))
}

/// Information about a prepared statement.
struct Prepared {
    readonly: bool,
    explain: bool,
    names: Vec<String>,
    origin_types: Vec<Option<LogicalType>>,
    writes: Vec<String>,
    /// The truncated extracts that the statement reads (SQL names).
    truncated_extracts: Vec<String>,
}

fn inspect(inner: &Inner, sql: &str, opts: &SqlOptions) -> Result<Prepared> {
    inner.sandbox.begin(readable(inner, opts), opts.read_only);
    let r = (|| -> Result<Prepared> {
        let st = inner.conn.prepare(sql)?;
        let names: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
        let mut origin_types = Vec::with_capacity(names.len());
        for i in 0..names.len() {
            let ty = match st.column_metadata(i) {
                Ok(Some((_, table, column, ..))) => {
                    let (table, column) = (table.to_string_lossy(), column.to_string_lossy());
                    let result = opts
                        .results
                        .iter()
                        .find(|(_, id)| crate::engine::result_table_name(*id) == table);
                    if let Some((_, id)) = result {
                        let i = column
                            .strip_prefix('c')
                            .and_then(|n| n.parse::<usize>().ok());
                        let (columns, _) = inner.result_meta(*id)?;
                        origin_types.push(i.and_then(|i| columns.get(i)).map(|c| c.logical_type));
                        continue;
                    }
                    inner
                        .tables
                        .values()
                        .find(|t| t.sql_name.eq_ignore_ascii_case(&table))
                        .and_then(|t| t.data.as_ref())
                        .and_then(|d| {
                            d.columns
                                .iter()
                                .find(|c| c.sql_name.eq_ignore_ascii_case(&column))
                        })
                        .map(|c| c.logical_type)
                }
                _ => None,
            };
            origin_types.push(ty);
        }
        Ok(Prepared {
            readonly: st.readonly(),
            explain: st.is_explain() > 0,
            names,
            origin_types,
            writes: Vec::new(),
            truncated_extracts: Vec::new(),
        })
    })();
    let report = inner.sandbox.report();
    inner.sandbox.end();
    let mut p = r.map_err(|e| match (e, &report.denied) {
        (CoreError::SqlForbidden(_), Some(d)) => {
            CoreError::SqlForbidden(format!("{d} is not allowed"))
        }
        (e, _) => e,
    })?;
    p.writes = report.writes;
    p.truncated_extracts = inner
        .tables
        .values()
        .filter(|t| report.extract_reads.contains(&extract_alias(t.id)))
        .filter(|t| {
            let x = t.data.as_ref().and_then(|d| d.extract.as_ref());
            x.is_some_and(|x| x.meta.provenance.truncated)
        })
        .map(|t| t.sql_name.clone())
        .collect();
    Ok(p)
}

fn result_columns(names: &[String], types: &[LogicalType]) -> Vec<ResultColumn> {
    names
        .iter()
        .zip(types)
        .map(|(n, t)| ResultColumn {
            name: n.clone(),
            logical_type: *t,
        })
        .collect()
}

fn create_result_table(inner: &Inner, id: ViewId, ncols: usize) -> Result<String> {
    let name = crate::engine::result_table_name(id);
    let cols: Vec<String> = (0..ncols.max(1)).map(|i| format!("c{i}")).collect();
    inner
        .conn
        .execute_batch(&format!("CREATE TABLE \"{name}\" ({})", cols.join(", ")))?;
    Ok(name)
}

/// Decides the logical type of each result column: the type of the original column,
/// or the storage types of the values.
fn result_types(
    inner: &Inner,
    table: &str,
    origin: &[Option<LogicalType>],
) -> Result<Vec<LogicalType>> {
    if origin.iter().all(|o| o.is_some()) {
        return Ok(origin.iter().map(|o| o.unwrap()).collect());
    }
    let mut parts = Vec::new();
    for i in 0..origin.len() {
        parts.push(format!(
            "max(typeof(c{i}) IN ('text','blob')), max(typeof(c{i}) = 'real'), max(typeof(c{i}) = 'integer')"
        ));
    }
    if parts.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!("SELECT {} FROM \"{table}\"", parts.join(", "));
    inner
        .conn
        .query_row(&sql, [], |r| {
            let mut out = Vec::new();
            for (i, o) in origin.iter().enumerate() {
                if let Some(t) = o {
                    out.push(*t);
                    continue;
                }
                let text: Option<i64> = r.get(i * 3)?;
                let real: Option<i64> = r.get(i * 3 + 1)?;
                let int: Option<i64> = r.get(i * 3 + 2)?;
                out.push(if text == Some(1) {
                    LogicalType::Text
                } else if real == Some(1) {
                    LogicalType::Real
                } else if int == Some(1) {
                    LogicalType::Integer
                } else {
                    LogicalType::Text
                });
            }
            Ok(out)
        })
        .map_err(Into::into)
}

/// Steps a statement in Rust and stores its rows in a new result table.
fn materialize(
    inner: &Inner,
    sql: &str,
    opts: &SqlOptions,
    id: ViewId,
    ncols: usize,
) -> Result<(u64, u64)> {
    let table = create_result_table(inner, id, ncols)?;
    inner.sandbox.begin(readable(inner, opts), true);
    let r = (|| -> Result<(u64, u64)> {
        let mut st = inner.conn.prepare(sql)?;
        inner.sandbox.end();
        bind(&mut st, opts)?;
        let mut rows: Vec<Vec<rusqlite::types::Value>> = Vec::new();
        {
            let mut q = st.raw_query();
            while let Some(r) = q.next()? {
                let mut row = Vec::with_capacity(ncols);
                for i in 0..ncols {
                    row.push(r.get::<_, rusqlite::types::Value>(i)?);
                }
                rows.push(row);
            }
        }
        let changed = inner.conn.changes();
        let params: Vec<String> = (0..ncols.max(1)).map(|i| format!("?{}", i + 1)).collect();
        let mut ins = inner.conn.prepare(&format!(
            "INSERT INTO \"{table}\" VALUES ({})",
            params.join(",")
        ))?;
        for row in &rows {
            if ncols == 0 {
                ins.execute([rusqlite::types::Value::Null])?;
            } else {
                ins.execute(rusqlite::params_from_iter(row.iter()))?;
            }
        }
        Ok((rows.len() as u64, changed))
    })();
    inner.sandbox.end();
    if r.is_err() {
        let _ = inner
            .conn
            .execute_batch(&format!("DROP TABLE IF EXISTS \"{table}\""));
    }
    r
}

fn execute(inner: &mut Inner, sql: &str, opts: &SqlOptions) -> Result<StatementResult> {
    let p = inspect(inner, sql, opts)?;
    if p.readonly {
        if p.names.is_empty() {
            return Err(CoreError::SqlForbidden(
                "this statement is not allowed".into(),
            ));
        }
        let id = inner.alloc_view_id();
        // One more row than the limit shows that the result is not complete.
        let limit = opts
            .row_limit
            .filter(|_| !p.explain && !has_top_level_limit(sql));
        let mut total = if p.explain {
            materialize(inner, sql, opts, id, p.names.len())?.0
        } else {
            let table = create_result_table(inner, id, p.names.len())?;
            // The authorizer checks the statement when it is prepared. The session
            // extension runs its own SQL while statements run, so the authorizer is
            // disabled before the statement runs.
            inner.sandbox.begin(readable(inner, opts), true);
            inner.sandbox.allow_result_target(Some(table.clone()));
            let st = inner
                .conn
                .prepare(&format!(
                    "INSERT INTO \"{table}\" SELECT * FROM (\n{sql}\n){}",
                    limit.map_or(String::new(), |n| format!(" LIMIT {}", n + 1))
                ))
                .map_err(CoreError::from);
            inner.sandbox.end();
            let r = st.and_then(|mut st| {
                bind(&mut st, opts)?;
                st.raw_execute().map_err(CoreError::from)
            });
            match r {
                Ok(n) => n as u64,
                Err(e) => {
                    let _ = inner
                        .conn
                        .execute_batch(&format!("DROP TABLE IF EXISTS \"{table}\""));
                    return Err(e);
                }
            }
        };
        let table = crate::engine::result_table_name(id);
        let truncated = limit.is_some_and(|n| total > n);
        if truncated {
            total -= 1;
            inner.conn.execute(
                &format!("DELETE FROM \"{table}\" WHERE rowid > ?1"),
                [total as i64],
            )?;
        }
        let types = result_types(inner, &table, &p.origin_types)?;
        let columns = result_columns(&p.names, &types);
        inner.register_result(id, columns.clone(), total);
        return Ok(StatementResult::Rows {
            sql: sql.to_string(),
            result_id: id,
            columns,
            row_count: total,
            elapsed_ms: 0,
            truncated,
            truncated_extracts: p.truncated_extracts,
        });
    }

    // DML: exactly one working table must change.
    if p.writes.len() != 1 {
        return Err(CoreError::SqlForbidden(if p.writes.is_empty() {
            "this statement is not allowed".into()
        } else {
            "a statement can change only one table".into()
        }));
    }
    let target = inner.find_table(&p.writes[0])?;
    let names = p.names.clone();
    let ncols = names.len();
    let (changed, returning) = inner.record_rows(target, opts.allow_no_undo, |i| {
        i.sandbox.begin(readable(i, opts), opts.read_only);
        let r = (|| -> Result<(u64, Vec<Vec<rusqlite::types::Value>>)> {
            let st = i.conn.prepare(sql);
            i.sandbox.end();
            let mut st = st?;
            let mut rows = Vec::new();
            {
                let mut q = st.raw_query();
                while let Some(r) = q.next()? {
                    let mut row = Vec::with_capacity(ncols);
                    for k in 0..ncols {
                        row.push(r.get::<_, rusqlite::types::Value>(k)?);
                    }
                    rows.push(row);
                }
            }
            Ok((i.conn.changes(), rows))
        })();
        i.sandbox.end();
        r
    })?;
    inner.after_change(target, true)?;
    let mut result_id = None;
    let mut columns = Vec::new();
    let row_count = returning.len() as u64;
    if ncols > 0 {
        let id = inner.alloc_view_id();
        let table = create_result_table(inner, id, ncols)?;
        let params: Vec<String> = (0..ncols).map(|k| format!("?{}", k + 1)).collect();
        {
            let mut ins = inner.conn.prepare(&format!(
                "INSERT INTO \"{table}\" VALUES ({})",
                params.join(",")
            ))?;
            for row in &returning {
                ins.execute(rusqlite::params_from_iter(row.iter()))?;
            }
        }
        let types = result_types(inner, &table, &p.origin_types)?;
        columns = result_columns(&names, &types);
        inner.register_result(id, columns.clone(), row_count);
        result_id = Some(id);
    }
    let sql_name = inner.table(target)?.sql_name.clone();
    Ok(StatementResult::Changed {
        sql: sql.to_string(),
        table_id: target,
        sql_name,
        changed_rows: changed,
        result_id,
        columns,
        row_count,
        elapsed_ms: 0,
    })
}

/// SQLite keywords. A name that is a keyword needs double quotes in SQL.
const KEYWORDS: &[&str] = &[
    "abort",
    "action",
    "add",
    "after",
    "all",
    "alter",
    "always",
    "analyze",
    "and",
    "as",
    "asc",
    "attach",
    "autoincrement",
    "before",
    "begin",
    "between",
    "by",
    "cascade",
    "case",
    "cast",
    "check",
    "collate",
    "column",
    "commit",
    "conflict",
    "constraint",
    "create",
    "cross",
    "current",
    "current_date",
    "current_time",
    "current_timestamp",
    "database",
    "default",
    "deferrable",
    "deferred",
    "delete",
    "desc",
    "detach",
    "distinct",
    "do",
    "drop",
    "each",
    "else",
    "end",
    "escape",
    "except",
    "exclude",
    "exclusive",
    "exists",
    "explain",
    "fail",
    "filter",
    "first",
    "following",
    "for",
    "foreign",
    "from",
    "full",
    "generated",
    "glob",
    "group",
    "groups",
    "having",
    "if",
    "ignore",
    "immediate",
    "in",
    "index",
    "indexed",
    "initially",
    "inner",
    "insert",
    "instead",
    "intersect",
    "into",
    "is",
    "isnull",
    "join",
    "key",
    "last",
    "left",
    "like",
    "limit",
    "match",
    "materialized",
    "natural",
    "no",
    "not",
    "nothing",
    "notnull",
    "null",
    "nulls",
    "of",
    "offset",
    "on",
    "or",
    "order",
    "others",
    "outer",
    "over",
    "partition",
    "plan",
    "pragma",
    "preceding",
    "primary",
    "query",
    "raise",
    "range",
    "recursive",
    "references",
    "regexp",
    "reindex",
    "release",
    "rename",
    "replace",
    "restrict",
    "returning",
    "right",
    "rollback",
    "row",
    "rows",
    "savepoint",
    "select",
    "set",
    "table",
    "temp",
    "temporary",
    "then",
    "ties",
    "to",
    "transaction",
    "trigger",
    "unbounded",
    "union",
    "unique",
    "update",
    "using",
    "vacuum",
    "values",
    "view",
    "virtual",
    "when",
    "where",
    "window",
    "with",
    "without",
];

pub fn is_keyword(name: &str) -> bool {
    KEYWORDS
        .binary_search(&name.to_ascii_lowercase().as_str())
        .is_ok()
}

#[cfg(test)]
mod keyword_tests {
    #[test]
    fn keywords_are_sorted() {
        let mut v = super::KEYWORDS.to_vec();
        v.sort();
        assert_eq!(v, super::KEYWORDS);
    }
}
