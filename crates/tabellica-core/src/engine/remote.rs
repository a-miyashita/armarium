//! Remote runs: sessions, extracts, refresh, and cancel (10. Remote sources and extracts).
//!
//! A remote query can take minutes. It does not hold the lock of the engine, so the user can work with
//! local tables at the same time. Tabellica takes the lock only to check the names before the query and
//! to register the extract after it.

use super::{lock, Engine, Inner};
use crate::error::{CoreError, Result};
use crate::extract::{self, ExtractWriter, NewFile, RemoteColumn};
use crate::model::*;
use crate::naming;
use crate::remote::{limit, CancelHandle, Fetched, RowSink, Session};
use crate::secrets::Secret;
use crate::workbook::params::Positional;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Opens a session. Tests replace it.
pub type Connector =
    dyn Fn(&ConnectionSettings, Option<&Secret>) -> Result<Box<dyn Session>> + Send + Sync;

struct IdleSession {
    connection: ConnectionId,
    /// The settings of the session. After a change of the settings, Tabellica opens a new session.
    settings: ConnectionSettings,
    session: Box<dyn Session>,
    since: Instant,
}

#[derive(Default)]
struct Run {
    cancel: AtomicBool,
    /// Set while the session runs a query.
    handle: Mutex<Option<Box<dyn CancelHandle>>>,
    done: AtomicBool,
}

pub(crate) struct Remote {
    connector: Box<Connector>,
    idle: Mutex<Vec<IdleSession>>,
    runs: Mutex<HashMap<String, Arc<Run>>>,
    /// The remote schemas. Only in memory (open question 5).
    schemas: Mutex<HashMap<ConnectionId, Vec<RemoteSchema>>>,
}

impl Default for Remote {
    fn default() -> Self {
        Remote {
            connector: Box::new(crate::remote::connect),
            idle: Mutex::default(),
            runs: Mutex::default(),
            schemas: Mutex::default(),
        }
    }
}

/// Removes the run from the list, also after an error.
struct RunGuard<'a> {
    remote: &'a Remote,
    id: String,
    run: Arc<Run>,
}

impl Drop for RunGuard<'_> {
    fn drop(&mut self) {
        self.run.done.store(true, Ordering::SeqCst);
        // Waits for a cancel request that is on its way to the server.
        *lock(&self.run.handle) = None;
        lock(&self.remote.runs).remove(&self.id);
    }
}

impl Remote {
    fn start(&self, id: &str) -> Result<RunGuard<'_>> {
        let run = Arc::new(Run::default());
        let mut runs = lock(&self.runs);
        if runs.contains_key(id) {
            return Err(CoreError::InvalidArgument(format!("the run {id} exists")));
        }
        runs.insert(id.to_string(), run.clone());
        Ok(RunGuard {
            remote: self,
            id: id.to_string(),
            run,
        })
    }

    /// Takes an idle session of the connection, if there is one.
    fn take(&self, id: &str, settings: &ConnectionSettings) -> Option<Box<dyn Session>> {
        let mut idle = lock(&self.idle);
        idle.retain(|s| !s.session.is_closed() && (s.connection != id || &s.settings == settings));
        let i = idle.iter().position(|s| s.connection == id)?;
        Some(idle.swap_remove(i).session)
    }

    fn forget(&self, id: &str) {
        lock(&self.idle).retain(|s| s.connection != id);
        lock(&self.schemas).remove(id);
    }
}

/// Sends the rows to the extract file and reports the progress.
struct FileSink<'a> {
    open: &'a dyn Fn(&[RemoteColumn]) -> Result<ExtractWriter>,
    writer: Option<ExtractWriter>,
    rows: u64,
    progress: &'a dyn Fn(u64),
}

impl RowSink for FileSink<'_> {
    fn columns(&mut self, columns: &[RemoteColumn]) -> Result<()> {
        self.writer = Some((self.open)(columns)?);
        Ok(())
    }

    fn rows(&mut self, batch: extract::Batch) -> Result<()> {
        self.rows += batch.len() as u64;
        let w = self.writer.as_mut();
        w.ok_or_else(|| CoreError::Internal("rows before columns".into()))?
            .write(batch)?;
        (self.progress)(self.rows);
        Ok(())
    }
}

/// Keeps the number of a `SELECT count(*)`.
#[derive(Default)]
struct CountSink(Option<u64>);

impl RowSink for CountSink {
    fn columns(&mut self, _: &[RemoteColumn]) -> Result<()> {
        Ok(())
    }

    fn rows(&mut self, batch: extract::Batch) -> Result<()> {
        if let Some(CellValue::Integer(n)) = batch.first().and_then(|r| r.first()) {
            self.0 = u64::try_from(*n).ok();
        }
        Ok(())
    }
}

fn remove_limit(sql: &str) -> Result<String> {
    limit::without_limit(sql).ok_or_else(|| {
        CoreError::InvalidArgument(
            "Tabellica cannot remove the limit of this SQL. Change the SQL in the source console"
                .into(),
        )
    })
}

/// One query on a remote database.
#[derive(Clone, Copy)]
struct Query<'a> {
    connection: &'a str,
    settings: &'a ConnectionSettings,
    sql: &'a str,
    /// Only for a workbook cell (see [`RemoteRun::params`]).
    params: Option<&'a [ParamValue]>,
    row_limit: Option<u64>,
}

/// Where the new file of an extract goes.
struct Target {
    id: SourceId,
    name: String,
    dir: PathBuf,
    /// The generation of the current file, or 0.
    generation: u64,
}

impl Engine {
    /// Replaces the function that opens sessions (for tests).
    #[cfg(test)]
    pub(crate) fn set_connector(&mut self, c: Box<Connector>) {
        self.remote.connector = c;
    }

    fn connection_settings(&self, id: &str) -> Result<ConnectionSettings> {
        self.run(|i| Ok(i.ws.connection(id)?.settings.clone()))
    }

    fn open_session(&self, id: &str, settings: &ConnectionSettings) -> Result<Box<dyn Session>> {
        if let Some(s) = self.remote.take(id, settings) {
            return Ok(s);
        }
        let password = self.secrets.get(id)?;
        (self.remote.connector)(settings, password.as_ref())
    }

    fn keep_session(&self, id: &str, settings: ConnectionSettings, session: Box<dyn Session>) {
        if !session.is_closed() {
            lock(&self.remote.idle).push(IdleSession {
                connection: id.to_string(),
                settings,
                session,
                since: Instant::now(),
            });
        }
    }

    /// Connects with settings that are not saved yet. Returns the version of the server.
    /// `password: None` uses the stored password of `id`.
    pub fn test_connection(
        &self,
        id: Option<&str>,
        settings: &ConnectionSettings,
        password: Option<Secret>,
    ) -> Result<String> {
        let password = match (password, id) {
            (Some(p), _) => Some(p),
            (None, Some(id)) => self.secrets.get(id)?,
            (None, None) => None,
        };
        (self.remote.connector)(settings, password.as_ref())?.server_version()
    }

    /// The schemas of a connection. `refresh` reads them again from the server.
    pub fn remote_schemas(&self, id: &str, refresh: bool) -> Result<Vec<RemoteSchema>> {
        let settings = self.connection_settings(id)?;
        if !refresh {
            if let Some(s) = lock(&self.remote.schemas).get(id) {
                return Ok(s.clone());
            }
        }
        let mut session = self.open_session(id, &settings)?;
        let schemas = session.schemas()?;
        self.keep_session(id, settings, session);
        lock(&self.remote.schemas).insert(id.to_string(), schemas.clone());
        Ok(schemas)
    }

    /// Closes the sessions and forgets the schemas of a connection (after its settings changed).
    pub(super) fn forget_connection(&self, id: &str) {
        self.remote.forget(id);
    }

    /// Closes the sessions that nobody used for `max_idle`.
    pub fn close_idle_sessions(&self, max_idle: Duration) {
        let old: Vec<IdleSession> = {
            let mut idle = lock(&self.remote.idle);
            let (keep, old) = idle.drain(..).partition(|s| s.since.elapsed() < max_idle);
            *idle = keep;
            old
        };
        // The close uses the network, so it happens without the lock.
        drop(old);
    }

    /// Runs a query on a remote database and keeps the result as an extract.
    pub fn run_remote(&self, req: &RemoteRun) -> Result<ExtractResult> {
        let name = naming::validate_table_name(&req.extract_name)?;
        let target = self.run(|i| {
            i.ws.reload_if_changed()?;
            let old = i.ws.replaceable_extract(&name, &req.owner)?;
            let old = old.map(|s| (s.id.clone(), extract::generation(&s.path_buf())));
            let (id, generation) = old.unwrap_or_else(|| (uuid::Uuid::now_v7().to_string(), None));
            Ok(Target {
                id,
                name: name.clone(),
                dir: i.extract_dir()?,
                generation: generation.unwrap_or(0),
            })
        })?;
        self.fetch_extract(req, target, true)
    }

    /// Runs the SQL of an extract again and replaces its rows. `all_rows` ("Extract all rows") removes
    /// the limit of the SQL and the row limit. Otherwise the limit of the last run applies.
    pub fn refresh_extract(
        &self,
        source: &str,
        run_id: &str,
        all_rows: bool,
    ) -> Result<ExtractResult> {
        let (req, target) = self.run(|i| {
            i.ws.reload_if_changed()?;
            i.sync_tables();
            let s = i.ws.source(source)?.clone();
            let p = i.provenance(source)?;
            let name = s.sql_name.clone().unwrap_or_default();
            let (sql, row_limit) = if all_rows {
                (remove_limit(&p.sql)?, None)
            } else {
                (p.sql, p.row_limit)
            };
            let req = RemoteRun {
                run_id: run_id.to_string(),
                connection_id: p.connection_id,
                sql,
                extract_name: name.clone(),
                row_limit,
                owner: s
                    .owner
                    .clone()
                    .unwrap_or(ExtractOwner::Console { id: s.id.clone() }),
                params: p.params,
            };
            let target = Target {
                id: s.id.clone(),
                name,
                dir: i.extract_dir()?,
                generation: extract::generation(&s.path_buf()).unwrap_or(0),
            };
            Ok((req, target))
        })?;
        self.fetch_extract(&req, target, false)
    }

    /// Counts the rows that the SQL of an extract has on the server without its limit.
    pub fn count_remote_rows(&self, source: &str, run_id: &str) -> Result<u64> {
        let p = self.run(|i| {
            i.ws.reload_if_changed()?;
            i.sync_tables();
            i.provenance(source)
        })?;
        let sql = remove_limit(&p.sql)?;
        // A semicolon is not valid in a subquery. A comment at the end needs the line break.
        let inner = sql.trim_end().trim_end_matches(';');
        let sql = format!("SELECT count(*) FROM (\n{inner}\n) AS q");
        let guard = self.remote.start(run_id)?;
        let settings = self.connection_settings(&p.connection_id)?;
        let mut sink = CountSink::default();
        let q = Query {
            connection: &p.connection_id,
            settings: &settings,
            sql: &sql,
            params: p.params.as_deref(),
            row_limit: None,
        };
        self.query(&q, &guard.run, &mut sink)?;
        sink.0
            .ok_or_else(|| CoreError::Internal("the server gave no number".into()))
    }

    fn fetch_extract(&self, req: &RemoteRun, t: Target, create: bool) -> Result<ExtractResult> {
        let started = Instant::now();
        let guard = self.remote.start(&req.run_id)?;
        let settings = self.connection_settings(&req.connection_id)?;
        let task = format!("remote:{}", req.run_id);
        let sink = lock(&self.inner).sink.clone();
        let emit = |done, total| {
            sink.emit(CoreEvent::Progress {
                task: task.clone(),
                done,
                total,
            })
        };
        emit(0, None);
        let r = self.fetch_file(req, &t, &settings, &guard.run, &|n| emit(n, None));
        // The fetch ended (also after an error): the UI hides the progress.
        emit(1, Some(1));
        let (file, fetched) = r?;
        let info = self.run(|i| i.register_extract(&t, file, req, create))?;
        Ok(ExtractResult {
            source_id: t.id,
            table_id: info.id,
            sql_name: info.sql_name,
            rows: fetched.rows,
            truncated: fetched.truncated,
            elapsed_ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
            // The server sorted all rows, although Tabellica reads only the first rows.
            limit_hint: fetched.truncated && limit::sorts_without_limit(&req.sql),
        })
    }

    fn fetch_file(
        &self,
        req: &RemoteRun,
        t: &Target,
        settings: &ConnectionSettings,
        run: &Run,
        progress: &dyn Fn(u64),
    ) -> Result<(NewFile, Fetched)> {
        let mut sink = FileSink {
            open: &|columns| ExtractWriter::create(&t.dir, &t.id, t.generation, &t.name, columns),
            writer: None,
            rows: 0,
            progress,
        };
        let fetched_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let q = Query {
            connection: &req.connection_id,
            settings,
            sql: &req.sql,
            params: req.params.as_deref(),
            row_limit: req.row_limit,
        };
        let fetched = self.query(&q, run, &mut sink)?;
        let writer = sink
            .writer
            .ok_or_else(|| CoreError::Internal("the query gave no columns".into()))?;
        let file = writer.finish(&Provenance {
            connection_id: req.connection_id.clone(),
            connection_name: settings.name.clone(),
            sql: req.sql.clone(),
            row_limit: req.row_limit,
            fetched_at,
            rows: fetched.rows,
            truncated: fetched.truncated,
            params: req.params.clone(),
        })?;
        if run.cancel.load(Ordering::SeqCst) {
            return Err(CoreError::Cancelled);
        }
        Ok((file, fetched))
    }

    /// Runs a query on a session of the connection. `cancel_remote` can stop it.
    fn query(&self, q: &Query, run: &Run, sink: &mut dyn RowSink) -> Result<Fetched> {
        let Query {
            connection,
            settings,
            sql,
            ..
        } = *q;
        tracing::debug!(connection = %settings.name, %sql, "remote query");
        // The SQL of a console goes to the server as it is.
        let (text, plan) = match q.params {
            Some(p) => {
                let text = Positional::new(sql, p)?;
                let plan = limit::cell_plan(&text.sql, &text.values, q.row_limit);
                (text, plan)
            }
            None => (Positional::plain(sql), limit::plan(sql, q.row_limit)),
        };
        let mut session = self.open_session(connection, settings)?;
        *lock(&run.handle) = Some(session.cancel_handle());
        let r = session.query(&text.sql, &text.values, plan, &run.cancel, sink);
        *lock(&run.handle) = None;
        // A late cancel request could stop the next query of the session, so do not use it again.
        if !run.cancel.load(Ordering::SeqCst) {
            self.keep_session(connection, settings.clone(), session);
        }
        r.map_err(|e| match e {
            CoreError::Remote { message, position } => CoreError::Remote {
                message,
                position: position.map(|p| text.original_position(p)),
            },
            e => e,
        })
    }

    /// Cancels a remote run. The old extract stays. Does nothing if the run ended.
    pub fn cancel_remote(&self, run_id: &str) {
        let Some(run) = lock(&self.remote.runs).get(run_id).cloned() else {
            return;
        };
        run.cancel.store(true, Ordering::SeqCst);
        // The server ignores a request that arrives between two statements. The flag stops the run before
        // the next FETCH, but the run can be just after that check. So send the request again.
        for _ in 0..20 {
            if run.done.load(Ordering::SeqCst) {
                return;
            }
            if let Some(h) = lock(&run.handle).as_ref() {
                if let Err(e) = h.cancel() {
                    tracing::warn!("cannot send the cancel request: {e}");
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Cancels all remote runs (before exit).
    pub(super) fn cancel_all_remote(&self) {
        for run in lock(&self.remote.runs).values() {
            run.cancel.store(true, Ordering::SeqCst);
        }
    }
}

impl Inner {
    fn provenance(&self, source: &str) -> Result<Provenance> {
        let s = self.ws.source(source)?;
        let info = self
            .extract_info(s)
            .ok_or_else(|| CoreError::InvalidArgument("the source is not an extract".into()))?;
        info.provenance
            .ok_or_else(|| CoreError::FileNotFound(s.path.clone()))
    }

    /// Switches the source to the new file. The old file stays valid until `workspace.json` is written.
    fn register_extract(
        &mut self,
        t: &Target,
        file: NewFile,
        req: &RemoteRun,
        create: bool,
    ) -> Result<TableInfo> {
        // The workspace can be different now: the fetch took some time.
        self.ws.reload_if_changed()?;
        if self.ws.source(&t.id).is_err() {
            if !create || t.generation > 0 {
                return Err(CoreError::NotFound(format!(
                    "extract {} (it was deleted during the fetch)",
                    t.name
                )));
            }
            if self.ws.replaceable_extract(&t.name, &req.owner)?.is_some() {
                return Err(CoreError::InvalidArgument(format!(
                    "another run made the extract '{}' at the same time",
                    t.name
                )));
            }
        }
        let path = file.path().to_path_buf();
        let old = self
            .ws
            .put_extract(&t.id, &path, &t.name, req.owner.clone())?;
        if let Err(e) = self.ws.save() {
            // The file on the disk did not change, so the old extract stays.
            match &old {
                Some(p) => {
                    self.ws.put_extract(&t.id, p, &t.name, req.owner.clone())?;
                }
                None => {
                    self.ws.remove_source(&t.id)?;
                }
            }
            return Err(e);
        }
        file.keep();
        self.sync_tables();
        if let Some(old) = old {
            self.delete_extract_file(&old);
        }
        self.emit(CoreEvent::WorkspaceChanged);
        let table = self.tables.values().find(|x| x.source_id == t.id);
        let table = table.ok_or_else(|| CoreError::Internal("cannot find the extract".into()))?;
        self.table_info(table.id)
    }
}

#[cfg(test)]
pub(super) mod tests;
