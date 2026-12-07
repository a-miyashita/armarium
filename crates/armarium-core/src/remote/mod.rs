//! Remote databases (10. Remote sources and extracts, and [ADR-0017]).
//!
//! A remote type implements [`Session`]. The API is synchronous, as the rest of the core ([ADR-0004]).

pub mod limit;
pub mod postgres;

use crate::error::Result;
use crate::model::{CellValue, ConnectionKind, ConnectionSettings, LogicalType, RemoteSchema};
use crate::secrets::Secret;
use limit::Plan;
use std::sync::atomic::AtomicBool;

/// The number of rows in one batch (M8-0 measured 1,000, 10,000, and 50,000).
pub const BATCH_ROWS: u64 = 10_000;

/// A column of a remote result.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteColumn {
    /// The name from the server. It can be empty or a duplicate.
    pub name: String,
    /// The type name of the server, for example `timestamptz`.
    pub remote_type: String,
    pub logical_type: LogicalType,
}

/// Receives the rows of a remote query.
pub trait RowSink {
    /// Called one time, before the first batch.
    fn columns(&mut self, columns: &[RemoteColumn]) -> Result<()>;
    fn rows(&mut self, batch: Vec<Vec<CellValue>>) -> Result<()>;
}

/// The end of a remote query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fetched {
    pub rows: u64,
    /// The query stopped at a row limit. More rows can exist.
    pub truncated: bool,
}

/// Cancels the statement that runs in a session, from another thread.
pub trait CancelHandle: Send + Sync {
    /// Asks the server to stop the statement. The caller also sets the cancel flag of the query.
    fn cancel(&self) -> Result<()>;
}

/// An open session with a remote database. It is read-only.
pub trait Session: Send {
    /// The version of the server, for "Test connection".
    fn server_version(&mut self) -> Result<String>;

    /// The schemas with their tables and views, in name order. System schemas are not in the list.
    fn schemas(&mut self) -> Result<Vec<RemoteSchema>>;

    /// Runs one query and sends its rows to `sink` in batches. Stops at the limit of `plan`.
    /// If `cancel` becomes true, the query stops with `Cancelled`.
    fn query(
        &mut self,
        sql: &str,
        plan: Plan,
        cancel: &AtomicBool,
        sink: &mut dyn RowSink,
    ) -> Result<Fetched>;

    fn cancel_handle(&self) -> Box<dyn CancelHandle>;

    /// The connection to the server is lost. The caller opens a new session.
    fn is_closed(&self) -> bool;
}

/// Opens a session.
pub fn connect(
    settings: &ConnectionSettings,
    password: Option<&Secret>,
) -> Result<Box<dyn Session>> {
    match settings.kind {
        ConnectionKind::Postgres => Ok(Box::new(postgres::PgSession::connect(settings, password)?)),
    }
}
