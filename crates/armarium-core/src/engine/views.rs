//! Page fetches, grid views (sort and filter), and result tables ([ADR-0014]).

use super::{lock, FetchMeta, Inner, ViewMeta};
use crate::error::{CoreError, Result};
use crate::ingest::ord_table;
use crate::model::*;
use crate::naming::quote_ident;
use rusqlite::types::Value;
use rusqlite::Connection;

pub fn view_table(id: ViewId) -> String {
    format!("__arm_view_{id}")
}

pub fn result_table(id: ViewId) -> String {
    format!("__arm_res_{id}")
}

/// The display text of a column in a SELECT list.
pub fn display_expr(col: &str, ty: LogicalType) -> String {
    let c = quote_ident(col);
    match ty {
        LogicalType::Boolean => format!(
            "CASE t.{c} WHEN 1 THEN 'TRUE' WHEN 0 THEN 'FALSE' ELSE CAST(t.{c} AS TEXT) END"
        ),
        _ => format!("CAST(t.{c} AS TEXT)"),
    }
}

/// The value of a column when it is a REAL, else NULL. The grid uses it for [`real_display`].
fn real_expr(col: &str) -> String {
    let c = quote_ident(col);
    format!("CASE WHEN typeof(t.{c}) = 'real' THEN t.{c} END")
}

/// Whether a page query can add the [`real_expr`] columns: SQLite limits the number of result
/// columns (`SQLITE_LIMIT_COLUMN`, 2000 by default). A wider page shows the full REAL text.
fn fits_real_exprs(conn: &Connection, fixed: usize, ncols: usize) -> Result<bool> {
    let max = conn.limit(rusqlite::limits::Limit::SQLITE_LIMIT_COLUMN)?;
    Ok(fixed + 2 * ncols <= max as usize)
}

/// Reads the REAL value at `idx` and adds a grid text when 15 significant digits change it.
fn push_display(
    r: &rusqlite::Row<'_>,
    idx: usize,
    row: usize,
    col: usize,
    display: &mut Vec<CellDisplay>,
) -> rusqlite::Result<()> {
    if let Some(f) = r.get::<_, Option<f64>>(idx)? {
        if let Some(text) = crate::format::real_display(f) {
            display.push(CellDisplay {
                row: row as u32,
                col: col as u32,
                text,
            });
        }
    }
    Ok(())
}

/// The name of the attached database of an extract.
pub fn extract_alias(id: TableId) -> String {
    format!("__arm_ext_{id}")
}

/// The table name for internal SQL. The table of an extract is in its attached database.
pub fn table_ref(id: TableId, sql_name: &str, extract: bool) -> String {
    let t = quote_ident(sql_name);
    if extract {
        format!("\"{}\".{t}", extract_alias(id))
    } else {
        t
    }
}

/// The end of a SELECT statement on all rows (`t`) in file order.
///
/// The rows of an extract never change, so their `rowid` values are 1, 2, 3, … in the fetch order. Thus
/// an extract needs no order table.
pub fn ordered_rows(id: TableId, sql_name: &str, extract: bool) -> String {
    let t = table_ref(id, sql_name, extract);
    if extract {
        format!("FROM {t} t ORDER BY t.rowid")
    } else {
        let ord = ord_table(id);
        format!("FROM \"{ord}\" o JOIN {t} t ON t.rowid = o.rid ORDER BY o.ord")
    }
}

/// `ordered_rows` for one page: `?1` is the limit, `?2` is the offset.
fn ordered_page(meta: &FetchMeta) -> String {
    if meta.extract.is_some() {
        let t = table_ref(meta.id, &meta.sql_name, true);
        format!("FROM {t} t WHERE t.rowid > ?2 AND t.rowid <= ?2 + ?1 ORDER BY t.rowid")
    } else {
        let rows = ordered_rows(meta.id, &meta.sql_name, false);
        format!("{rows} LIMIT ?1 OFFSET ?2")
    }
}

pub fn fetch_table_page(
    conn: &Connection,
    meta: &FetchMeta,
    view: Option<(ViewId, ViewMeta)>,
    offset: u64,
    limit: u32,
) -> Result<RowPage> {
    let t = table_ref(meta.id, &meta.sql_name, meta.extract.is_some());
    let mut cols: Vec<String> = meta
        .columns
        .iter()
        .map(|c| display_expr(&c.sql_name, c.logical_type))
        .collect();
    let ncols = cols.len();
    let reals = fits_real_exprs(conn, 2, ncols)?;
    if reals {
        cols.extend(meta.columns.iter().map(|c| real_expr(&c.sql_name)));
    }
    let select_cols = if cols.is_empty() {
        "NULL".to_string()
    } else {
        cols.join(", ")
    };
    let (sql, total, numbered) = match &view {
        None => (
            format!("SELECT t.rowid, 0, {select_cols} {}", ordered_page(meta)),
            meta.row_count,
            false,
        ),
        Some((vid, ViewMeta::Grid { total, .. })) => (
            format!(
                "SELECT v.rid, v.rn, {select_cols} FROM \"{}\" v JOIN {t} t ON t.rowid = v.rid \
                 WHERE v.pos > ?2 AND v.pos <= ?2 + ?1 ORDER BY v.pos",
                view_table(*vid)
            ),
            *total,
            true,
        ),
        Some((_, ViewMeta::Result { .. })) => {
            return Err(CoreError::InvalidArgument("not a table view".into()))
        }
    };
    let mut st = conn.prepare_cached(&sql)?;
    let mut rows = st.query(rusqlite::params![limit as i64, offset as i64])?;
    let mut rids = Vec::new();
    let mut row_numbers = Vec::new();
    let mut data: Vec<Vec<Option<String>>> = vec![Vec::new(); ncols];
    let mut display = Vec::new();
    while let Some(r) = rows.next()? {
        let rid: i64 = r.get(0)?;
        rids.push(rid);
        row_numbers.push(if numbered {
            r.get::<_, i64>(1)? as u64
        } else {
            offset + rids.len() as u64
        });
        for (c, col) in data.iter_mut().enumerate() {
            col.push(r.get(c + 2)?);
            if reals {
                push_display(r, 2 + ncols + c, rids.len() - 1, c, &mut display)?;
            }
        }
    }
    let mut notes = Vec::new();
    if !meta.notes.is_empty() {
        for (ri, rid) in rids.iter().enumerate() {
            for (ci, c) in meta.columns.iter().enumerate() {
                if let Some((kind, text)) = meta.notes.get(&(*rid, c.sql_name.clone())) {
                    notes.push(CellNote {
                        row: ri as u32,
                        col: ci as u32,
                        kind: *kind,
                        text: text.clone(),
                    });
                }
            }
        }
    }
    Ok(RowPage {
        offset,
        total,
        rids,
        row_numbers,
        data,
        notes,
        display,
    })
}

pub fn fetch_result_page(
    conn: &Connection,
    id: ViewId,
    meta: &ViewMeta,
    offset: u64,
    limit: u32,
) -> Result<RowPage> {
    let ViewMeta::Result { columns, total } = meta else {
        return Err(CoreError::InvalidArgument("not a query result".into()));
    };
    let ncols = columns.len();
    let mut cols: Vec<String> = (0..ncols)
        .map(|i| display_expr(&format!("c{i}"), columns[i].logical_type))
        .collect();
    let reals = fits_real_exprs(conn, 0, ncols)?;
    if reals {
        cols.extend((0..ncols).map(|i| real_expr(&format!("c{i}"))));
    }
    let select_cols = if cols.is_empty() {
        "NULL".to_string()
    } else {
        cols.join(", ")
    };
    let sql = format!(
        "SELECT {select_cols} FROM \"{}\" t WHERE t.rowid > ?2 AND t.rowid <= ?2 + ?1 ORDER BY t.rowid",
        result_table(id)
    );
    let mut st = conn.prepare_cached(&sql)?;
    let mut rows = st.query(rusqlite::params![limit as i64, offset as i64])?;
    let mut data: Vec<Vec<Option<String>>> = vec![Vec::new(); ncols];
    let mut row_numbers = Vec::new();
    let mut display = Vec::new();
    while let Some(r) = rows.next()? {
        row_numbers.push(offset + row_numbers.len() as u64 + 1);
        for (c, col) in data.iter_mut().enumerate() {
            col.push(r.get(c)?);
            if reals {
                push_display(r, ncols + c, row_numbers.len() - 1, c, &mut display)?;
            }
        }
    }
    Ok(RowPage {
        offset,
        total: *total,
        rids: Vec::new(),
        row_numbers,
        data,
        notes: Vec::new(),
        display,
    })
}

fn typed_cell(v: rusqlite::types::ValueRef<'_>, ty: LogicalType) -> CellValue {
    match (ty, v) {
        (LogicalType::Boolean, rusqlite::types::ValueRef::Integer(i)) => {
            CellValue::Text(if i != 0 {
                "true".into()
            } else {
                "false".into()
            })
        }
        _ => CellValue::from_ref(v),
    }
}

pub fn result_values(
    conn: &Connection,
    id: ViewId,
    meta: &ViewMeta,
    offset: u64,
    limit: u32,
) -> Result<(Vec<ResultColumn>, Vec<Vec<CellValue>>, u64)> {
    let ViewMeta::Result { columns, total } = meta else {
        return Err(CoreError::InvalidArgument("not a query result".into()));
    };
    let mut st = conn.prepare(&format!(
        "SELECT * FROM \"{}\" WHERE rowid > ?2 AND rowid <= ?2 + ?1 ORDER BY rowid",
        result_table(id)
    ))?;
    let mut rows = st.query(rusqlite::params![limit as i64, offset as i64])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let mut row = Vec::with_capacity(columns.len());
        for (i, c) in columns.iter().enumerate() {
            row.push(typed_cell(r.get_ref(i)?, c.logical_type));
        }
        out.push(row);
    }
    Ok((columns.clone(), out, *total))
}

pub fn table_values(
    conn: &Connection,
    meta: &FetchMeta,
    offset: u64,
    limit: u32,
) -> Result<(Vec<ColumnSchema>, Vec<Vec<CellValue>>, u64)> {
    let cols: Vec<String> = meta
        .columns
        .iter()
        .map(|c| format!("t.{}", quote_ident(&c.sql_name)))
        .collect();
    let sql = format!("SELECT {} {}", cols.join(", "), ordered_page(meta));
    let mut st = conn.prepare(&sql)?;
    let mut rows = st.query(rusqlite::params![limit as i64, offset as i64])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let mut row = Vec::with_capacity(cols.len());
        for (i, c) in meta.columns.iter().enumerate() {
            row.push(typed_cell(r.get_ref(i)?, c.logical_type));
        }
        out.push(row);
    }
    Ok((meta.columns.clone(), out, meta.row_count))
}

impl Inner {
    pub fn create_view(&mut self, table: TableId, spec: ViewSpec) -> Result<(ViewId, u64)> {
        self.ensure_loaded(table)?;
        let id = self.next_view;
        self.next_view += 1;
        self.conn.execute_batch(&format!(
            "CREATE TABLE \"{}\" (pos INTEGER PRIMARY KEY, rid INTEGER NOT NULL, rn INTEGER NOT NULL)",
            view_table(id)
        ))?;
        lock(&self.views).insert(
            id,
            ViewMeta::Grid {
                table,
                spec,
                total: 0,
            },
        );
        let total = self.rebuild_view(id)?;
        Ok((id, total))
    }

    /// Fills a view again from the current data of its table.
    pub fn rebuild_view(&mut self, id: ViewId) -> Result<u64> {
        let Some(ViewMeta::Grid { table, spec, .. }) = lock(&self.views).get(&id).cloned() else {
            return Err(CoreError::NotFound(format!("view {id}")));
        };
        self.attach_table(table)?;
        let t = self.table(table)?;
        let d = self.data(table)?;
        let extract = d.extract.is_some();
        let tname = table_ref(table, &t.sql_name, extract);
        let find = |name: &str| {
            d.columns
                .iter()
                .find(|c| c.sql_name.eq_ignore_ascii_case(name))
        };
        let mut conds: Vec<String> = Vec::new();
        let mut params: Vec<Value> = Vec::new();
        for f in &spec.filters {
            let value = f.value.clone().unwrap_or_default();
            let cols: Vec<&ColumnSchema> = match &f.column {
                Some(c) => match find(c) {
                    Some(col) => vec![col],
                    None => continue,
                },
                None => d.columns.iter().collect(),
            };
            let mut parts = Vec::new();
            for col in cols {
                let c = format!("t.{}", quote_ident(&col.sql_name));
                let p = params.len() + 1;
                let part = match f.op {
                    FilterOp::Contains => {
                        format!("instr(lower(CAST({c} AS TEXT)), lower(?{p})) > 0")
                    }
                    FilterOp::Equals => format!("{c} = ?{p}"),
                    FilterOp::NotEquals => format!("({c} IS NULL OR {c} <> ?{p})"),
                    FilterOp::Greater => format!("{c} > ?{p}"),
                    FilterOp::Less => format!("{c} < ?{p}"),
                    FilterOp::IsEmpty => format!("({c} IS NULL OR {c} = '')"),
                    FilterOp::IsNotEmpty => format!("({c} IS NOT NULL AND {c} <> '')"),
                };
                if !matches!(f.op, FilterOp::IsEmpty | FilterOp::IsNotEmpty) {
                    let v = if col.logical_type.is_numeric() && f.op != FilterOp::Contains {
                        crate::format::parse_input(Some(&value), col.logical_type)
                            .unwrap_or(Value::Text(value.clone()))
                    } else {
                        Value::Text(value.clone())
                    };
                    params.push(v);
                }
                parts.push(part);
            }
            if !parts.is_empty() {
                conds.push(format!("({})", parts.join(" OR ")));
            }
        }
        let mut order: Vec<String> = Vec::new();
        for s in &spec.sort {
            if let Some(col) = find(&s.column) {
                let dir = match s.direction {
                    SortDirection::Asc => "ASC",
                    SortDirection::Desc => "DESC",
                };
                order.push(format!("t.{} {dir}", quote_ident(&col.sql_name)));
            }
        }
        // The original row number of each row.
        let (rn, join) = if extract {
            ("t.rowid", String::new())
        } else {
            let join = format!(
                "JOIN (SELECT rid, row_number() OVER (ORDER BY ord) AS rn FROM \"{}\") r ON r.rid = t.rowid",
                ord_table(table)
            );
            ("r.rn", join)
        };
        order.push(rn.into());
        let where_clause = if conds.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conds.join(" AND "))
        };
        let v = view_table(id);
        let sql = format!(
            "INSERT INTO \"{v}\"(rid, rn) SELECT t.rowid, {rn} FROM {tname} t {join} \
             {where_clause} ORDER BY {}",
            order.join(", ")
        );
        crate::db::in_transaction(&self.conn, || {
            self.conn.execute_batch(&format!("DELETE FROM \"{v}\""))?;
            self.conn
                .execute(&sql, rusqlite::params_from_iter(params.iter()))?;
            Ok(())
        })?;
        let total: i64 =
            self.conn
                .query_row(&format!("SELECT count(*) FROM \"{v}\""), [], |r| r.get(0))?;
        if let Some(ViewMeta::Grid { total: tt, .. }) = lock(&self.views).get_mut(&id) {
            *tt = total as u64;
        }
        Ok(total as u64)
    }

    /// Fills all views of a table again (after rows are inserted or deleted).
    pub fn rebuild_views_of(&mut self, table: TableId) {
        let ids: Vec<ViewId> = lock(&self.views)
            .iter()
            .filter(|(_, v)| matches!(v, ViewMeta::Grid { table: t, .. } if *t == table))
            .map(|(k, _)| *k)
            .collect();
        for v in ids {
            if let Err(e) = self.rebuild_view(v) {
                tracing::warn!("cannot rebuild view {v}: {e}");
            }
        }
    }

    pub fn close_view(&mut self, id: ViewId) -> Result<()> {
        let removed = lock(&self.views).remove(&id);
        let name = match removed {
            Some(ViewMeta::Grid { .. }) => view_table(id),
            Some(ViewMeta::Result { .. }) => result_table(id),
            None => return Ok(()),
        };
        self.conn
            .execute_batch(&format!("DROP TABLE IF EXISTS \"{name}\""))?;
        Ok(())
    }

    /// Registers a result table that the SQL module created.
    pub fn register_result(&mut self, id: ViewId, columns: Vec<ResultColumn>, total: u64) {
        lock(&self.views).insert(id, ViewMeta::Result { columns, total });
    }

    pub fn alloc_view_id(&mut self) -> ViewId {
        let id = self.next_view;
        self.next_view += 1;
        id
    }

    pub fn result_meta(&self, id: ViewId) -> Result<(Vec<ResultColumn>, u64)> {
        match lock(&self.views).get(&id) {
            Some(ViewMeta::Result { columns, total }) => Ok((columns.clone(), *total)),
            _ => Err(CoreError::NotFound(format!("result {id}"))),
        }
    }
}
