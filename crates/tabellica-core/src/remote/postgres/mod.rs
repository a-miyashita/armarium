//! PostgreSQL sessions (10. Remote sources and extracts, section 3.3).
//!
//! User SQL runs only through a cursor in a read-only transaction. It never runs directly in the
//! session, because `SET default_transaction_read_only = off` would then work.

mod tls;
pub mod types;

use super::limit::Plan;
use super::{CancelHandle, Fetched, RemoteColumn, RowSink, Session, BATCH_ROWS};
use crate::error::{CoreError, Result};
use crate::model::{
    CellValue, ConnectionSettings, ParamType, ParamValue, RemoteSchema, RemoteTable,
    RemoteTableKind, TlsMode,
};
use crate::naming;
use crate::secrets::Secret;
use crate::workbook::params;
use ::postgres::config::SslMode;
use ::postgres::error::{ErrorPosition, SqlState};
use ::postgres::types::{to_sql_checked, IsNull, ToSql, Type};
use ::postgres::{CancelToken, Client, SimpleQueryMessage};
use bytes::BytesMut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio_postgres_rustls::MakeRustlsConnect;

const DECLARE: &str = "DECLARE __arm_cursor NO SCROLL CURSOR FOR ";

pub struct PgSession {
    client: Client,
    tls: MakeRustlsConnect,
}

impl PgSession {
    pub fn connect(s: &ConnectionSettings, password: Option<&Secret>) -> Result<PgSession> {
        let time_zone = match &s.time_zone {
            Some(z) => z.clone(),
            None => local_time_zone(),
        };
        // `workspace.json` can be edited by hand, so check the name again.
        naming::validate_time_zone(&time_zone)?;
        let tls = tls::connector(s.tls_mode, s.ca_file.as_deref())?;
        let mut cfg = ::postgres::Config::new();
        cfg.host(&s.host)
            .port(s.port)
            .user(&s.user)
            .dbname(&s.database)
            .application_name("Tabellica")
            .connect_timeout(Duration::from_secs(10))
            .keepalives_idle(Duration::from_secs(60))
            .ssl_mode(match s.tls_mode {
                TlsMode::Disable => SslMode::Disable,
                TlsMode::Prefer => SslMode::Prefer,
                TlsMode::Require | TlsMode::VerifyFull => SslMode::Require,
            })
            .options(&format!(
                "-c default_transaction_read_only=on -c DateStyle=ISO -c IntervalStyle=postgres \
                 -c bytea_output=hex -c extra_float_digits=3 -c TimeZone={time_zone}"
            ));
        if let Some(p) = password {
            cfg.password(p.expose());
        }
        let client = cfg
            .connect(tls.clone())
            .map_err(|e| CoreError::RemoteConnect(error_text(&e)))?;
        Ok(PgSession { client, tls })
    }
}

/// The time zone of the PC as an IANA name (also on Windows).
fn local_time_zone() -> String {
    iana_time_zone::get_timezone().unwrap_or_else(|e| {
        tracing::warn!("cannot find the time zone of the PC, so the sessions use UTC: {e}");
        "UTC".into()
    })
}

/// The message of the server with its detail and hint, or the chain of client errors.
fn error_text(e: &::postgres::Error) -> String {
    if let Some(db) = e.as_db_error() {
        let mut text = format!("{}: {}", db.severity(), db.message());
        if let Some(d) = db.detail() {
            text.push_str(&format!("\nDETAIL: {d}"));
        }
        if let Some(h) = db.hint() {
            text.push_str(&format!("\nHINT: {h}"));
        }
        return text;
    }
    let mut text = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        let part = s.to_string();
        if !text.contains(&part) {
            text.push_str(&format!(": {part}"));
        }
        source = s.source();
    }
    text
}

/// Converts an error. `prefix` is the number of characters that Tabellica put before the user SQL.
fn convert_error(e: ::postgres::Error, cancel: Option<&AtomicBool>, prefix: usize) -> CoreError {
    let cancelled = cancel.is_some_and(|c| c.load(Ordering::SeqCst));
    if cancelled && e.code() == Some(&SqlState::QUERY_CANCELED) {
        return CoreError::Cancelled;
    }
    let position = match e.as_db_error().and_then(|d| d.position()) {
        Some(ErrorPosition::Original(p)) => (*p as usize).checked_sub(prefix).filter(|p| *p > 0),
        _ => None,
    };
    CoreError::Remote {
        message: error_text(&e),
        position: position.map(|p| p as u32),
    }
}

/// The value of a workbook parameter. Its type is the declared type (11. Workbooks, section 4).
#[derive(Debug)]
enum Bound {
    Text(String),
    Integer(i64),
    /// The days since 2000-01-01.
    Date(i32),
}

impl Bound {
    fn new(p: &ParamValue) -> Result<Bound> {
        params::check(p)?;
        Ok(match p.param_type {
            ParamType::Text => Bound::Text(p.value.clone()),
            ParamType::Integer => Bound::Integer(p.value.parse().unwrap_or_default()),
            ParamType::Date => {
                let epoch = chrono::NaiveDate::from_ymd_opt(2000, 1, 1);
                let days = params::parse_date(&p.value)
                    .zip(epoch)
                    .map(|(d, e)| d.signed_duration_since(e).num_days() as i32);
                Bound::Date(days.unwrap_or_default())
            }
        })
    }

    fn sql_type(&self) -> Type {
        match self {
            Bound::Text(_) => Type::TEXT,
            Bound::Integer(_) => Type::INT8,
            Bound::Date(_) => Type::DATE,
        }
    }
}

impl ToSql for Bound {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut BytesMut,
    ) -> std::result::Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        match self {
            Bound::Text(s) => s.as_str().to_sql(ty, out),
            Bound::Integer(n) => n.to_sql(ty, out),
            Bound::Date(days) => {
                out.extend_from_slice(&days.to_be_bytes());
                Ok(IsNull::No)
            }
        }
    }

    fn accepts(ty: &Type) -> bool {
        [Type::TEXT, Type::INT8, Type::DATE].contains(ty)
    }

    to_sql_checked!();
}

struct PgCancel {
    token: CancelToken,
    tls: MakeRustlsConnect,
}

impl CancelHandle for PgCancel {
    fn cancel(&self) -> Result<()> {
        self.token
            .cancel_query(self.tls.clone())
            .map_err(|e| convert_error(e, None, 0))
    }
}

impl Session for PgSession {
    fn server_version(&mut self) -> Result<String> {
        let row = self
            .client
            .query_one("SELECT current_setting('server_version')", &[])
            .map_err(|e| convert_error(e, None, 0))?;
        Ok(format!("PostgreSQL {}", row.get::<_, String>(0)))
    }

    fn schemas(&mut self) -> Result<Vec<RemoteSchema>> {
        let rows = self
            .client
            .query(
                "SELECT n.nspname::text, c.relname::text, c.relkind::text
                 FROM pg_catalog.pg_namespace n
                 LEFT JOIN pg_catalog.pg_class c
                   ON c.relnamespace = n.oid AND c.relkind IN ('r', 'p', 'f', 'v', 'm') AND NOT c.relispartition
                 WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'
                   AND pg_catalog.has_schema_privilege(n.oid, 'USAGE')
                 ORDER BY 1, 2",
                &[],
            )
            .map_err(|e| convert_error(e, None, 0))?;
        let mut out: Vec<RemoteSchema> = Vec::new();
        for r in rows {
            let schema: String = r.get(0);
            if out.last().map(|s| &s.name) != Some(&schema) {
                out.push(RemoteSchema {
                    name: schema,
                    tables: Vec::new(),
                });
            }
            if let (Some(s), Some(name)) = (out.last_mut(), r.get::<_, Option<String>>(1)) {
                let kind = match r.get::<_, Option<String>>(2).as_deref() {
                    Some("v" | "m") => RemoteTableKind::View,
                    _ => RemoteTableKind::Table,
                };
                s.tables.push(RemoteTable { name, kind });
            }
        }
        Ok(out)
    }

    fn query(
        &mut self,
        sql: &str,
        params: &[ParamValue],
        plan: Plan,
        cancel: &AtomicBool,
        sink: &mut dyn RowSink,
    ) -> Result<Fetched> {
        let check = || match cancel.load(Ordering::SeqCst) {
            true => Err(CoreError::Cancelled),
            false => Ok(()),
        };
        check()?;
        let bound = params.iter().map(Bound::new).collect::<Result<Vec<_>>>()?;
        let types: Vec<Type> = bound.iter().map(Bound::sql_type).collect();
        // A drop of the transaction (every `?` below) rolls it back.
        let mut tx = self
            .client
            .build_transaction()
            .read_only(true)
            .start()
            .map_err(|e| convert_error(e, Some(cancel), 0))?;

        // The server describes the columns. It refuses more than one statement here and in DECLARE,
        // because both use the extended protocol. Never send user SQL with the simple protocol.
        let st = tx
            .prepare_typed(sql, &types)
            .map_err(|e| convert_error(e, Some(cancel), 0))?;
        if st.params().len() != bound.len() {
            return Err(CoreError::InvalidArgument(
                "a remote query cannot have parameters ($1)".into(),
            ));
        }
        if st.columns().is_empty() {
            return Err(CoreError::InvalidArgument(
                "only a query (SELECT, VALUES, WITH … SELECT) can run on a remote database".into(),
            ));
        }
        let convs: Vec<types::Conv> = st
            .columns()
            .iter()
            .map(|c| types::conv_of(c.type_()))
            .collect();
        let columns: Vec<RemoteColumn> = st
            .columns()
            .iter()
            .map(|c| RemoteColumn {
                name: c.name().to_string(),
                remote_type: c.type_().name().to_string(),
                logical_type: types::logical_type(c.type_()),
            })
            .collect();
        let values: Vec<&(dyn ToSql + Sync)> = bound.iter().map(|b| b as _).collect();
        tx.prepare_typed(&format!("{DECLARE}{sql}"), &types)
            .and_then(|st| tx.execute(&st, &values))
            .map_err(|e| convert_error(e, Some(cancel), DECLARE.len()))?;
        sink.columns(&columns)?;

        let mut rows = 0u64;
        let mut truncated = false;
        loop {
            check()?;
            let want = plan.next_fetch(rows, BATCH_ROWS);
            if want == 0 {
                break;
            }
            // The simple protocol returns every value as text. This SQL has no user text.
            let messages = tx
                .simple_query(&format!("FETCH FORWARD {want} FROM __arm_cursor"))
                .map_err(|e| convert_error(e, Some(cancel), 0))?;
            let mut batch: Vec<Vec<CellValue>> = messages
                .into_iter()
                .filter_map(|m| match m {
                    SimpleQueryMessage::Row(r) => Some(r),
                    _ => None,
                })
                .map(|r| {
                    convs
                        .iter()
                        .enumerate()
                        .map(|(i, c)| types::convert(c, r.get(i)))
                        .collect()
                })
                .collect();
            let got = batch.len() as u64;
            let keep = plan.room(rows).min(got);
            if keep < got {
                batch.truncate(keep as usize);
                truncated = true;
            }
            rows += keep;
            if keep > 0 {
                sink.rows(batch)?;
            }
            // The limit is reached, or the result has no more rows.
            if truncated || got < want {
                break;
            }
        }
        // Nothing to commit. An error here does not change the rows that Tabellica has.
        let _ = tx.rollback();
        Ok(Fetched {
            rows,
            truncated: truncated || plan.reached_sql_limit(rows),
        })
    }

    fn cancel_handle(&self) -> Box<dyn CancelHandle> {
        Box::new(PgCancel {
            token: self.client.cancel_token(),
            tls: self.tls.clone(),
        })
    }

    fn is_closed(&self) -> bool {
        self.client.is_closed()
    }
}

#[cfg(test)]
mod tests;
