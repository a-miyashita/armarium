//! Open workbooks: edits, automatic save, and runs (11. Workbooks).
//!
//! The lock of `books` protects only the state in memory and the small workbook files. Tabellica never
//! takes the lock of the engine while it has this lock, so the user can edit a workbook while SQL runs.

use super::{lock, Engine};
use crate::error::{CoreError, Result};
use crate::fsutil;
use crate::model::*;
use crate::naming;
use crate::sql::{self, SqlOptions, LOCAL_ROW_LIMIT};
use crate::workbook::{self, params, Document, ParamEdit};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Books {
    open: HashMap<WorkbookId, Book>,
    /// Results that no cell uses any more. The next save drops their tables.
    unused_results: Vec<ViewId>,
}

struct Book {
    path: PathBuf,
    doc: Document,
    /// The text that Tabellica read from the file or wrote to it.
    disk: String,
    version: u64,
    /// The version that came from another program.
    reloaded: u64,
    /// The time of the last change that is not in the file.
    changed: Option<Instant>,
    save_error: Option<String>,
    conflict: bool,
    /// One state for each cell of `doc`.
    cells: Vec<CellState>,
    next_cell: u32,
    /// Counts the cells that ran. It gives their order.
    runs: u64,
    run: Option<BookRun>,
}

#[derive(Clone)]
struct CellState {
    id: u32,
    status: CellStatus,
    /// The cell and its parameters at the last run that had no error.
    ran: Option<Ran>,
    result: Option<CellResult>,
    last_file: Option<String>,
}

#[derive(Clone)]
struct Ran {
    input: Input,
    order: u64,
}

/// Everything that a cell reads from the workbook file.
#[derive(Clone, PartialEq)]
struct Input {
    spec: CellSpec,
    sql: String,
    /// Only the parameters that the cell uses.
    params: Vec<ParamValue>,
}

struct BookRun {
    shared: Arc<RunShared>,
    started: Instant,
    current: u32,
    total: u32,
}

/// What the thread of a run shares with "Stop".
#[derive(Default)]
struct RunShared {
    stop: AtomicBool,
    done: AtomicBool,
    /// The ID of the remote run of the current cell.
    remote: Mutex<Option<String>>,
    /// A cell uses the write connection now, so an interrupt stops this cell.
    local: AtomicBool,
}

/// One cell of a run. The run uses a copy, so an edit during the run makes the cell stale.
struct Step {
    id: u32,
    index: usize,
    input: Input,
}

/// The end of a cell.
struct Finished {
    rows: u64,
    truncated: bool,
    truncated_extracts: Vec<String>,
    result: Option<CellResult>,
    file: Option<String>,
}

fn invalid(msg: impl Into<String>) -> CoreError {
    CoreError::InvalidArgument(msg.into())
}

fn read_text(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).map_err(|e| CoreError::from_io(e, path))?;
    String::from_utf8(bytes)
        .map_err(|_| CoreError::Parse(format!("{}: the file is not UTF-8", path.display())))
}

fn target(spec: &CellSpec) -> Option<&str> {
    match spec {
        CellSpec::Remote { target, .. } | CellSpec::Local { target } => Some(target),
        _ => None,
    }
}

/// True if two directives are the same step of the job, so that the state of the cell stays.
fn same_cell(a: &CellSpec, b: &CellSpec) -> bool {
    match (target(a), target(b)) {
        (Some(x), Some(y)) => {
            std::mem::discriminant(a) == std::mem::discriminant(b)
                && naming::fold(x) == naming::fold(y)
        }
        _ => a == b,
    }
}

/// The parameters that a cell uses. An unknown name is not in the list.
fn used_params(spec: &CellSpec, sql: &str, all: &[ParamValue]) -> Vec<ParamValue> {
    let names = match spec {
        CellSpec::Remote { .. } => params::used(sql, params::Dialect::Postgres).unwrap_or_default(),
        CellSpec::Local { .. } => params::used(sql, params::Dialect::Sqlite).unwrap_or_default(),
        CellSpec::Output { path, .. } => params::used_in_path(path),
        CellSpec::Invalid { .. } => Vec::new(),
    };
    all.iter()
        .filter(|p| names.contains(&p.name))
        .cloned()
        .collect()
}

impl Book {
    fn open(path: PathBuf) -> Result<Book> {
        let disk = read_text(&path)?;
        let mut book = Book {
            path,
            doc: Document::parse(disk.clone()),
            disk,
            version: 1,
            reloaded: 1,
            changed: None,
            save_error: None,
            conflict: false,
            cells: Vec::new(),
            next_cell: 1,
            runs: 0,
            run: None,
        };
        book.match_cells(&[]);
        Ok(book)
    }

    fn index(&self, cell: u32) -> Result<usize> {
        self.cells
            .iter()
            .position(|c| c.id == cell)
            .ok_or_else(|| CoreError::NotFound(format!("workbook cell {cell}")))
    }

    fn input(&self, i: usize) -> Input {
        let spec = self.doc.cells[i].spec.clone();
        let sql = self.doc.sql(i);
        let params = used_params(&spec, &sql, &self.doc.values());
        Input { spec, sql, params }
    }

    /// Replaces the document. Returns the results that no cell uses any more.
    fn set_doc(&mut self, doc: Document) -> Vec<ViewId> {
        let old = std::mem::replace(&mut self.doc, doc);
        self.version += 1;
        let specs: Vec<CellSpec> = old.cells.into_iter().map(|c| c.spec).collect();
        self.match_cells(&specs)
    }

    /// Gives each cell of the document its old state: the cell with the same name, or the cell at the
    /// same place if only a name changed.
    fn match_cells(&mut self, old: &[CellSpec]) -> Vec<ViewId> {
        let mut states: Vec<Option<CellState>> = std::mem::take(&mut self.cells)
            .into_iter()
            .map(Some)
            .collect();
        let n = self.doc.cells.len();
        let mut new: Vec<Option<CellState>> = vec![None; n];
        for (i, slot) in new.iter_mut().enumerate() {
            let spec = &self.doc.cells[i].spec;
            let same = (0..old.len()).find(|j| states[*j].is_some() && same_cell(&old[*j], spec));
            *slot = same.and_then(|j| states[j].take());
        }
        if n == states.len() {
            for (slot, state) in new.iter_mut().zip(&mut states) {
                if slot.is_none() {
                    *slot = state.take();
                }
            }
        }
        for slot in new {
            let state = slot.unwrap_or_else(|| {
                self.next_cell += 1;
                CellState {
                    id: self.next_cell,
                    status: CellStatus::Waiting,
                    ran: None,
                    result: None,
                    last_file: None,
                }
            });
            self.cells.push(state);
        }
        let mut unused: Vec<ViewId> = states
            .into_iter()
            .flatten()
            .filter_map(|s| s.result.map(|r| r.result_id))
            .collect();
        // A cell that is not local any more has no result.
        for (s, c) in self.cells.iter_mut().zip(&self.doc.cells) {
            if !matches!(c.spec, CellSpec::Local { .. }) {
                unused.extend(s.result.take().map(|r| r.result_id));
            }
        }
        unused
    }

    /// True if the last run of the cell is still valid. A remote cell does not read other cells.
    fn is_fresh(&self, i: usize) -> bool {
        let s = &self.cells[i];
        let Some(ran) = s.ran.as_ref() else {
            return false;
        };
        let above = self.cells[..i].iter().filter_map(|c| c.ran.as_ref());
        matches!(s.status, CellStatus::Done { .. })
            && ran.input == self.input(i)
            && (matches!(ran.input.spec, CellSpec::Remote { .. })
                || above.map(|r| r.order).max() < Some(ran.order))
    }

    /// The indexes of the cells to run.
    fn plan(&self, what: WorkbookRun) -> Result<Vec<usize>> {
        Ok(match what {
            WorkbookRun::All => (0..self.cells.len()).collect(),
            WorkbookRun::Cell { cell } => vec![self.index(cell)?],
            WorkbookRun::Stale => {
                let mut out = Vec::new();
                for i in 0..self.cells.len() {
                    // After a cell runs, the local cells and the outputs below it are stale too.
                    let remote = matches!(self.doc.cells[i].spec, CellSpec::Remote { .. });
                    if !self.is_fresh(i) || (!out.is_empty() && !remote) {
                        out.push(i);
                    }
                }
                out
            }
        })
    }

    fn view(&self, id: &str) -> WorkbookView {
        let text = self.doc.text().trim_start_matches('\u{feff}');
        let cells = self.cells.iter().enumerate().map(|(i, s)| WorkbookCell {
            id: s.id,
            spec: self.doc.cells[i].spec.clone(),
            line: self.doc.cells[i].line,
            sql: self.doc.sql(i),
            status: s.status.clone(),
            stale: matches!(s.status, CellStatus::Done { .. }) && !self.is_fresh(i),
            result: s.result.clone(),
            last_file: s.last_file.clone(),
        });
        WorkbookView {
            id: id.to_string(),
            path: self.path.display().to_string(),
            text: text.replace("\r\n", "\n"),
            version: self.version,
            params: self.doc.values(),
            cells: cells.collect(),
            problems: self.doc.problems.clone(),
            dirty: self.changed.is_some(),
            save_error: self.save_error.clone(),
            conflict: self.conflict,
            running: self.run.as_ref().map(|r| WorkbookProgress {
                current: r.current,
                total: r.total,
                elapsed_ms: r.started.elapsed().as_millis().min(u32::MAX as u128) as u32,
            }),
        }
    }

    /// Applies an edit. Returns the results that no cell uses any more.
    fn edit(&mut self, op: WorkbookEdit) -> Result<Vec<ViewId>> {
        let mut conflict = false;
        let doc = match op {
            WorkbookEdit::SetText { text, base_version } => {
                // The file changed while the user was typing. Do not lose either text.
                conflict = base_version < self.reloaded;
                self.doc.set_text(&text)
            }
            WorkbookEdit::SetSql { cell, sql } => self.doc.set_sql(self.index(cell)?, &sql)?,
            WorkbookEdit::SetCell { cell, spec } => self.doc.set_spec(self.index(cell)?, &spec)?,
            WorkbookEdit::InsertCell { before, spec, sql } => {
                let at = match before {
                    Some(c) => self.index(c)?,
                    None => self.cells.len(),
                };
                self.doc.insert_cell(at, &spec, &sql)?
            }
            WorkbookEdit::RemoveCell { cell } => self.doc.remove_cell(self.index(cell)?),
            WorkbookEdit::MoveCell { cell, to } => {
                self.doc.move_cell(self.index(cell)?, to as usize)
            }
            WorkbookEdit::SetValue { name, value } => self.doc.set_value(&name, &value)?,
            WorkbookEdit::SetParams { params } => {
                let edits: Vec<ParamEdit> = params
                    .into_iter()
                    .map(|e| ParamEdit {
                        old_name: e.old_name,
                        param: e.param,
                    })
                    .collect();
                self.doc.set_params(&edits)?
            }
        };
        if doc.text() == self.doc.text() {
            return Ok(Vec::new());
        }
        self.conflict |= conflict;
        self.changed = Some(Instant::now());
        Ok(self.set_doc(doc))
    }

    /// Writes the changes to the file. With `force`, also over the changes of another program.
    fn save(&mut self, force: bool) -> Result<()> {
        if self.changed.is_none() && !force {
            return Ok(());
        }
        let r = self.write(force);
        match &r {
            Ok(()) => {
                self.changed = None;
                self.save_error = None;
                self.conflict = false;
            }
            Err(CoreError::ExternalModification(_)) => self.conflict = true,
            Err(e) => self.save_error = Some(e.to_string()),
        }
        r
    }

    fn write(&mut self, force: bool) -> Result<()> {
        let text = self.doc.text();
        if !force {
            let other = match read_text(&self.path) {
                Ok(t) => t != self.disk && t != text,
                Err(CoreError::FileNotFound(_)) => false,
                Err(CoreError::Parse(_)) => true,
                Err(e) => return Err(e),
            };
            if other || self.conflict {
                return Err(CoreError::ExternalModification(
                    self.path.display().to_string(),
                ));
            }
        }
        fsutil::atomic_write(&self.path, |w| Ok(w.write_all(text.as_bytes())?))?;
        self.disk = text.to_string();
        Ok(())
    }

    /// Takes the text of the file and forgets the changes in Tabellica.
    fn reload(&mut self, text: String) -> Vec<ViewId> {
        let unused = self.set_doc(Document::parse(text.clone()));
        self.disk = text;
        self.reloaded = self.version;
        self.changed = None;
        self.save_error = None;
        self.conflict = false;
        unused
    }
}

impl Books {
    fn get(&mut self, id: &str) -> Result<&mut Book> {
        self.open
            .get_mut(id)
            .ok_or_else(|| CoreError::NotFound(format!("open workbook {id}")))
    }
}

/// Ends the run of a workbook, also after a panic.
struct RunEnd<'a> {
    engine: &'a Engine,
    id: &'a str,
    shared: Arc<RunShared>,
}

impl Drop for RunEnd<'_> {
    fn drop(&mut self) {
        if let Ok(b) = lock(&self.engine.books).get(self.id) {
            b.run = None;
            for c in &mut b.cells {
                if matches!(c.status, CellStatus::Running { .. }) {
                    c.status = CellStatus::Waiting;
                }
            }
        }
        self.shared.done.store(true, Ordering::SeqCst);
        self.engine.emit_workbook(self.id);
    }
}

impl Engine {
    fn emit_workbook(&self, id: &str) {
        let sink = lock(&self.books)
            .open
            .contains_key(id)
            .then_some(&self.sink);
        if let Some(sink) = sink {
            sink.emit(CoreEvent::WorkbookChanged {
                workbook_id: id.to_string(),
            });
        }
    }

    pub fn list_workbooks(&self) -> Result<Vec<WorkbookInfo>> {
        self.run(|i| {
            let info = |w: &crate::workspace::WorkbookEntry| {
                let path = Path::new(&w.path);
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
                WorkbookInfo {
                    id: w.id.clone(),
                    path: w.path.clone(),
                    file_name: name.unwrap_or_else(|| w.path.clone()),
                    exists: path.is_file(),
                }
            };
            Ok(i.ws.workbooks().iter().map(info).collect())
        })
    }

    /// Registers a workbook file. `create` writes a new empty workbook first.
    pub fn add_workbook(&self, path: &Path, create: bool) -> Result<WorkbookId> {
        let path = fsutil::absolute(path)?;
        if !workbook::is_extension(&crate::workspace::extension(&path)) {
            return Err(CoreError::UnsupportedFormat(path.display().to_string()));
        }
        self.run(|i| {
            i.ws.reload_if_changed()?;
            if create {
                let name = path.to_string_lossy();
                let registered = |w: &crate::workspace::WorkbookEntry| {
                    fsutil::same_path(&w.path, &name) && path.is_file()
                };
                if i.ws.workbooks().iter().any(registered) {
                    return Err(invalid("this workbook is registered already"));
                }
                let text = workbook::new_text();
                fsutil::atomic_write(&path, |w| Ok(w.write_all(text.as_bytes())?))?;
            } else {
                read_text(&path)?;
            }
            let id = i.ws.add_workbook(&path)?;
            i.ws.save()?;
            i.emit(CoreEvent::WorkspaceChanged);
            Ok(id)
        })
    }

    /// Unregisters a workbook. The file stays. Its extracts are deleted, or they stay without an owner.
    pub fn remove_workbook(&self, id: &str, delete_extracts: bool) -> Result<()> {
        if lock(&self.books).open.contains_key(id) {
            self.close_workbook(id, false)?;
        }
        self.run(|i| {
            i.ws.reload_if_changed()?;
            i.ws.remove_workbook(id)?;
            let owner = ExtractOwner::Workbook { id: id.to_string() };
            let own: Vec<SourceId> =
                i.ws.sources()
                    .iter()
                    .filter(|s| s.owner.as_ref() == Some(&owner))
                    .map(|s| s.id.clone())
                    .collect();
            for s in &own {
                i.ws.set_owner(s, None)?;
            }
            i.ws.save()?;
            for s in own.iter().filter(|_| delete_extracts) {
                i.remove_source(s)?;
            }
            i.emit(CoreEvent::WorkspaceChanged);
            Ok(())
        })
    }

    /// Opens a workbook, or returns the state of an open one.
    pub fn open_workbook(&self, id: &str) -> Result<WorkbookView> {
        if let Ok(b) = lock(&self.books).get(id) {
            return Ok(b.view(id));
        }
        let path = self.run(|i| {
            i.ws.reload_if_changed()?;
            Ok(PathBuf::from(&i.ws.workbook(id)?.path))
        })?;
        let book = Book::open(path)?;
        let mut books = lock(&self.books);
        Ok(books.open.entry(id.to_string()).or_insert(book).view(id))
    }

    /// The state of an open workbook.
    pub fn workbook(&self, id: &str) -> Result<WorkbookView> {
        Ok(lock(&self.books).get(id)?.view(id))
    }

    /// Saves and closes a workbook, and drops its results. `discard` closes it also if the save fails.
    pub fn close_workbook(&self, id: &str, discard: bool) -> Result<()> {
        {
            let mut books = lock(&self.books);
            let Ok(book) = books.get(id) else {
                return Ok(());
            };
            if book.run.is_some() {
                return Err(invalid("the workbook is running. Stop it first"));
            }
            if !discard {
                book.save(false)?;
            }
            if let Some(b) = books.open.remove(id) {
                let results = b.cells.into_iter().filter_map(|c| c.result);
                books.unused_results.extend(results.map(|r| r.result_id));
            }
        }
        self.drop_unused_results()
    }

    fn drop_unused_results(&self) -> Result<()> {
        let unused = std::mem::take(&mut lock(&self.books).unused_results);
        if unused.is_empty() {
            return Ok(());
        }
        self.run(|i| unused.into_iter().try_for_each(|v| i.close_view(v)))
    }

    pub fn edit_workbook(&self, id: &str, op: WorkbookEdit) -> Result<WorkbookView> {
        let mut books = lock(&self.books);
        let unused = books.get(id)?.edit(op)?;
        books.unused_results.extend(unused);
        Ok(books.get(id)?.view(id))
    }

    /// Decides a conflict with another program: `keep` writes the text of Tabellica, otherwise Tabellica
    /// takes the text of the file.
    pub fn resolve_workbook(&self, id: &str, keep: bool) -> Result<WorkbookView> {
        let mut books = lock(&self.books);
        let book = books.get(id)?;
        if keep {
            book.save(true)?;
        } else {
            let text = read_text(&book.path)?;
            let unused = book.reload(text);
            books.unused_results.extend(unused);
        }
        Ok(books.get(id)?.view(id))
    }

    /// Saves the workbooks that have had no change for `scratch_idle`.
    pub fn autosave_workbooks(&self) -> Result<()> {
        self.save_workbooks(self.scratch_idle);
        self.drop_unused_results()
    }

    /// Saves all workbooks now (before exit). Returns the workbooks that could not be saved.
    pub fn flush_workbooks(&self) -> Vec<WorkbookId> {
        self.save_workbooks(Duration::ZERO)
    }

    fn save_workbooks(&self, idle: Duration) -> Vec<WorkbookId> {
        let (mut failed, mut events) = (Vec::new(), Vec::new());
        for (id, b) in &mut lock(&self.books).open {
            if b.changed.is_none_or(|t| t.elapsed() < idle) {
                continue;
            }
            let before = (b.conflict, b.save_error.clone());
            let r = b.save(false);
            if let Err(e) = &r {
                tracing::debug!("cannot save {}: {e}", b.path.display());
                failed.push(id.clone());
            }
            if r.is_ok() || before != (b.conflict, b.save_error.clone()) {
                events.push(id.clone());
            }
        }
        events.iter().for_each(|id| self.emit_workbook(id));
        failed
    }

    /// Reads the files that another program changed.
    pub(super) fn check_workbooks(&self) {
        let mut events = Vec::new();
        let mut unused = Vec::new();
        {
            let mut books = lock(&self.books);
            for (id, b) in &mut books.open {
                // A deleted file comes back with the next save.
                let Ok(text) = read_text(&b.path) else {
                    continue;
                };
                if text == b.disk {
                    continue;
                }
                if b.changed.is_none() || text == b.doc.text() {
                    unused.extend(b.reload(text));
                } else {
                    b.conflict = true;
                }
                events.push(id.clone());
            }
            books.unused_results.extend(unused);
        }
        events.iter().for_each(|id| self.emit_workbook(id));
    }

    /// The literals in `sql` that are equal to parameter values of the workbook.
    pub fn workbook_literals(&self, id: &str, sql: &str) -> Result<Vec<WorkbookLiteral>> {
        let values = lock(&self.books).get(id)?.doc.values();
        let mut out: Vec<WorkbookLiteral> = Vec::new();
        for m in params::matching_literals(sql, &values) {
            let l = WorkbookLiteral {
                text: sql[m.range].to_string(),
                param: m.param,
            };
            if !out.contains(&l) {
                out.push(l);
            }
        }
        Ok(out)
    }

    /// Adds the query of a console as a new cell. The extract of the console moves to the workbook.
    pub fn add_to_workbook(&self, req: &AddToWorkbook) -> Result<WorkbookView> {
        let id = &req.workbook_id;
        self.open_workbook(id)?;
        let name = naming::validate_table_name(&req.name)?;
        let connection =
            self.run(|i| Ok(i.ws.connection(&req.connection_id)?.settings.name.clone()))?;
        let spec = CellSpec::Remote {
            connection,
            target: name.clone(),
            limit: None,
        };
        let sql = {
            let mut books = lock(&self.books);
            let book = books.get(id)?;
            let values = book.doc.values();
            let mut sql = req.sql.clone();
            for m in params::matching_literals(&req.sql, &values).iter().rev() {
                let text = &req.sql[m.range.clone()];
                let selected = |l: &WorkbookLiteral| l.text == text && l.param == m.param;
                if req.literals.iter().any(selected) {
                    sql.replace_range(m.range.clone(), &format!(":{}", m.param));
                }
            }
            let specs = book.doc.cells.iter().filter_map(|c| target(&c.spec));
            if specs.map(naming::fold).any(|n| n == naming::fold(&name)) {
                return Err(invalid(format!("the workbook has a cell '{name}' already")));
            }
            // Check the cell before the extract moves.
            book.doc.insert_cell(0, &spec, &sql)?;
            sql
        };
        let owner = ExtractOwner::Workbook { id: id.clone() };
        self.run(|i| {
            i.ws.reload_if_changed()?;
            let Some(source) = &req.source_id else {
                i.ws.replaceable_extract(&name, &owner)?;
                return Ok(());
            };
            if i.ws.source(source)?.kind != SourceKind::Extract {
                return Err(invalid("the source is not an extract"));
            }
            i.ws.rename_table(source, None, &name)?;
            i.ws.set_owner(source, Some(owner.clone()))?;
            i.ws.save()?;
            i.sync_tables();
            i.emit(CoreEvent::WorkspaceChanged);
            Ok(())
        })?;
        let op = WorkbookEdit::InsertCell {
            before: req.before,
            spec,
            sql,
        };
        let view = self.edit_workbook(id, op)?;
        self.emit_workbook(id);
        Ok(view)
    }

    /// Changes the name in the workbook that owns an extract, so that the next run replaces this extract.
    pub(super) fn rename_in_workbook(&self, table: TableId, old: &str, new: &str) {
        let owner = self.run(|i| Ok(i.ws.source(&i.table(table)?.source_id)?.owner.clone()));
        let Ok(Some(ExtractOwner::Workbook { id })) = owner else {
            return;
        };
        let rename = || {
            let view = self.open_workbook(&id)?;
            for c in view.cells {
                let CellSpec::Remote {
                    connection,
                    target,
                    limit,
                } = c.spec
                else {
                    continue;
                };
                if naming::fold(&target) == naming::fold(old) {
                    let spec = CellSpec::Remote {
                        connection,
                        target: new.to_string(),
                        limit,
                    };
                    self.edit_workbook(&id, WorkbookEdit::SetCell { cell: c.id, spec })?;
                }
            }
            Ok::<_, CoreError>(())
        };
        // The extract has its new name already. Without the workbook file, there is nothing more to do.
        if let Err(e) = rename() {
            tracing::warn!("cannot change the extract name in the workbook: {e}");
        }
        self.emit_workbook(&id);
    }

    // ----- Runs -----

    /// Runs cells from top to bottom. Stops at the first error. The errors are in the cells.
    pub fn run_workbook(&self, id: &str, what: WorkbookRun) -> Result<WorkbookView> {
        let shared = Arc::new(RunShared::default());
        let (steps, specs, values) = {
            let mut books = lock(&self.books);
            let b = books.get(id)?;
            if b.run.is_some() {
                return Err(invalid("the workbook is running already"));
            }
            if let Some(p) = b.doc.problems.first() {
                return Err(invalid(format!("line {}: {}", p.line, p.message)));
            }
            let plan = b.plan(what)?;
            let steps: Vec<Step> = plan
                .iter()
                .map(|&index| Step {
                    id: b.cells[index].id,
                    index,
                    input: b.input(index),
                })
                .collect();
            for &i in &plan {
                b.cells[i].status = CellStatus::Waiting;
            }
            b.run = Some(BookRun {
                shared: shared.clone(),
                started: Instant::now(),
                current: 1,
                total: steps.len() as u32,
            });
            let specs: Vec<(u32, CellSpec)> = b
                .cells
                .iter()
                .zip(&b.doc.cells)
                .map(|(s, c)| (s.id, c.spec.clone()))
                .collect();
            (steps, specs, b.doc.values())
        };
        let end = RunEnd {
            engine: self,
            id,
            shared: shared.clone(),
        };
        self.emit_workbook(id);
        // Check all cells before the first one runs.
        let mut ok = true;
        for s in &steps {
            if let Err(e) = self.check_step(id, s, &specs, &values) {
                self.finish_step(id, s, Instant::now(), Err(e));
                ok = false;
            }
        }
        for (n, step) in steps.iter().enumerate().filter(|_| ok) {
            if shared.stop.load(Ordering::SeqCst) {
                break;
            }
            let remote = matches!(step.input.spec, CellSpec::Remote { .. });
            let run_id = remote.then(|| uuid::Uuid::now_v7().to_string());
            *lock(&shared.remote) = run_id.clone();
            if let Ok(b) = lock(&self.books).get(id) {
                if let Some(r) = &mut b.run {
                    r.current = n as u32 + 1;
                }
                if let Ok(i) = b.index(step.id) {
                    b.cells[i].status = CellStatus::Running {
                        run_id: run_id.clone(),
                    };
                }
            }
            self.emit_workbook(id);
            let started = Instant::now();
            let r = self.run_step(id, step, &specs, run_id, &shared);
            *lock(&shared.remote) = None;
            let failed = r.is_err();
            self.finish_step(id, step, started, r);
            if failed {
                break;
            }
        }
        drop(end);
        let view = self.workbook(id);
        self.drop_unused_results()?;
        view
    }

    /// Finds errors without running the cell.
    fn check_step(
        &self,
        id: &str,
        step: &Step,
        specs: &[(u32, CellSpec)],
        values: &[ParamValue],
    ) -> Result<()> {
        let Input { spec, sql, params } = &step.input;
        let names = match spec {
            CellSpec::Remote { .. } => params::used(sql, params::Dialect::Postgres)?,
            CellSpec::Local { .. } => params::used(sql, params::Dialect::Sqlite)?,
            CellSpec::Output { path, .. } => {
                params::fill_path(path, values)?;
                Vec::new()
            }
            CellSpec::Invalid { .. } => return Err(invalid("the cell is not valid")),
        };
        if let Some(n) = names.iter().find(|n| !values.iter().any(|v| v.name == **n)) {
            return Err(params::not_declared(n));
        }
        params.iter().try_for_each(params::check)?;
        if let Some(t) = target(spec) {
            let t = naming::fold(t);
            let same = |(_, s): &&(u32, CellSpec)| target(s).map(naming::fold) == Some(t.clone());
            if specs.iter().filter(same).count() > 1 {
                return Err(invalid(format!("two cells have the name '{t}'")));
            }
            if sql.trim().is_empty() {
                return Err(invalid("the cell has no SQL"));
            }
        }
        self.run(|i| match spec {
            CellSpec::Remote {
                connection, target, ..
            } => {
                connection_id(i, connection)?;
                let owner = ExtractOwner::Workbook { id: id.to_string() };
                i.ws.replaceable_extract(target, &owner).map(|_| ())
            }
            CellSpec::Local { target } if i.ws.has_sql_name(target) => {
                Err(invalid(format!("the SQL name '{target}' is already used")))
            }
            CellSpec::Output { name, .. } => {
                let above = specs[..step.index].iter().filter_map(|(_, s)| target(s));
                let known = above.map(naming::fold).any(|t| t == naming::fold(name));
                if known || extract_table(i, name).is_some() {
                    return Ok(());
                }
                Err(invalid(format!(
                    "no cell above and no extract has the name '{name}'"
                )))
            }
            _ => Ok(()),
        })
    }

    fn run_step(
        &self,
        id: &str,
        step: &Step,
        specs: &[(u32, CellSpec)],
        run_id: Option<String>,
        shared: &RunShared,
    ) -> Result<Finished> {
        let Input { spec, sql, params } = &step.input;
        // The results of the local cells above.
        let mut results: Vec<(String, CellResult, bool)> = Vec::new();
        let path = {
            let mut books = lock(&self.books);
            let b = books.get(id)?;
            for (cell, spec) in &specs[..step.index] {
                let state = b.cells.iter().find(|c| c.id == *cell);
                if let (Some(s), CellSpec::Local { target }) = (state, spec) {
                    let truncated = matches!(
                        &s.status,
                        CellStatus::Done { truncated, truncated_extracts, .. }
                            if *truncated || !truncated_extracts.is_empty()
                    );
                    if let Some(r) = &s.result {
                        results.push((target.clone(), r.clone(), truncated));
                    }
                }
            }
            b.path.clone()
        };
        match spec {
            CellSpec::Remote {
                connection,
                target,
                limit,
            } => {
                let r = self.run_remote(&RemoteRun {
                    run_id: run_id.unwrap_or_default(),
                    connection_id: self.run(|i| connection_id(i, connection))?,
                    sql: sql.clone(),
                    extract_name: target.clone(),
                    row_limit: *limit,
                    owner: ExtractOwner::Workbook { id: id.to_string() },
                    params: Some(params.clone()),
                })?;
                Ok(Finished {
                    rows: r.rows,
                    truncated: r.truncated,
                    truncated_extracts: Vec::new(),
                    result: None,
                    file: None,
                })
            }
            CellSpec::Local { .. } => {
                let mut opts = SqlOptions {
                    row_limit: Some(LOCAL_ROW_LIMIT),
                    ..SqlOptions::default()
                };
                for p in params {
                    opts.params.push((p.name.clone(), params::sqlite_value(p)?));
                }
                for (name, r, _) in &results {
                    opts.results.push((name.clone(), r.result_id));
                }
                tracing::debug!(%sql, "workbook cell");
                self.run_local(shared, |i| {
                    // A source can have got the name of a result after the check.
                    if let Some((n, _)) = opts.results.iter().find(|(n, _)| i.ws.has_sql_name(n)) {
                        return Err(invalid(format!("the SQL name '{n}' is already used")));
                    }
                    let r = sql::run_cell(i, sql, &opts).map_err(|e| missing_result(e, specs))?;
                    let (columns, row_count) = i.result_meta(r.result)?;
                    // A result above can be incomplete: then this one can be wrong too.
                    let words = sql::identifiers(sql);
                    let cut = results.iter().filter(|(n, _, truncated)| {
                        *truncated && words.iter().any(|w| naming::fold(w) == naming::fold(n))
                    });
                    let mut truncated_extracts = r.truncated_extracts;
                    truncated_extracts.extend(cut.map(|(n, ..)| n.clone()));
                    Ok(Finished {
                        rows: r.rows,
                        truncated: r.truncated,
                        truncated_extracts,
                        result: Some(CellResult {
                            result_id: r.result,
                            columns,
                            row_count,
                        }),
                        file: None,
                    })
                })
            }
            CellSpec::Output { name, path: file } => {
                let file = params::fill_path(file, params)?;
                let file = path.parent().unwrap_or(Path::new("")).join(file);
                if let Some(dir) = file.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| CoreError::from_io(e, dir))?;
                }
                let mut format = ExportFormat::for_path(&file);
                if let ExportFormat::Xlsx { sheet_name } = &mut format {
                    let bad = |c: char| c.is_control() || "[]:*?/\\'".contains(c);
                    let ok = name.encode_utf16().count() <= 31 && !name.contains(bad);
                    *sheet_name = ok.then(|| name.clone());
                }
                let own = results
                    .iter()
                    .find(|(n, ..)| naming::fold(n) == naming::fold(name));
                self.run_local(shared, |i| {
                    let (rows, truncated) = match own {
                        Some((_, r, truncated)) => {
                            i.export_result(r.result_id, &file, &format)?;
                            (r.row_count, *truncated)
                        }
                        None => {
                            let t = extract_table(i, name).ok_or_else(|| run_first(name))?;
                            i.export_table(t, &file, &format)?;
                            let d = i.data(t)?;
                            let x = d.extract.as_ref();
                            let cut = x.is_some_and(|x| x.meta.provenance.truncated);
                            (d.row_count, cut)
                        }
                    };
                    Ok(Finished {
                        rows,
                        truncated,
                        truncated_extracts: Vec::new(),
                        result: None,
                        file: Some(file.display().to_string()),
                    })
                })
            }
            CellSpec::Invalid { .. } => Err(invalid("the cell is not valid")),
        }
    }

    /// Runs a cell on the write connection. "Stop" can interrupt it.
    fn run_local<T>(
        &self,
        shared: &RunShared,
        f: impl FnOnce(&mut super::Inner) -> Result<T>,
    ) -> Result<T> {
        self.run(|i| {
            shared.local.store(true, Ordering::SeqCst);
            let r = match shared.stop.load(Ordering::SeqCst) {
                true => Err(CoreError::Cancelled),
                false => f(i),
            };
            shared.local.store(false, Ordering::SeqCst);
            r
        })
    }

    fn finish_step(&self, id: &str, step: &Step, started: Instant, r: Result<Finished>) {
        {
            let mut books = lock(&self.books);
            let new = r.as_ref().ok().and_then(|f| f.result.as_ref());
            let new = new.map(|r| r.result_id);
            let state = books
                .open
                .get_mut(id)
                .and_then(|b| Some((b.index(step.id).ok()?, b)));
            let Some((index, b)) = state else {
                // The user removed the cell.
                books.unused_results.extend(new);
                return;
            };
            let order = b.runs + 1;
            b.runs = order;
            let c = &mut b.cells[index];
            let mut old = None;
            match r {
                Ok(f) => {
                    c.status = CellStatus::Done {
                        rows: f.rows,
                        elapsed_ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
                        truncated: f.truncated,
                        truncated_extracts: f.truncated_extracts,
                    };
                    c.ran = Some(Ran {
                        input: step.input.clone(),
                        order,
                    });
                    old = std::mem::replace(&mut c.result, f.result).map(|r| r.result_id);
                    if f.file.is_some() {
                        c.last_file = f.file;
                    }
                }
                // "Stop" is not an error of the cell.
                Err(CoreError::Cancelled) => c.status = CellStatus::Waiting,
                // The old extract or result stays.
                Err(e) => {
                    c.status = CellStatus::Error {
                        error: e.to_payload(),
                    }
                }
            }
            books.unused_results.extend(old);
        }
        self.emit_workbook(id);
    }

    /// Stops the run of a workbook. Waits until the current cell ends (at most 10 seconds).
    pub fn stop_workbook(&self, id: &str) {
        let shared = match lock(&self.books).open.get(id).and_then(|b| b.run.as_ref()) {
            Some(r) => r.shared.clone(),
            None => return,
        };
        shared.stop.store(true, Ordering::SeqCst);
        let started = Instant::now();
        // A request can arrive just before the cell starts its statement. So send it again.
        while !shared.done.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(10) {
            let remote = lock(&shared.remote).clone();
            if let Some(run) = remote {
                self.cancel_remote(&run);
            } else if shared.local.load(Ordering::SeqCst) {
                self.interrupt();
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Asks all workbooks to stop (before exit).
    pub(super) fn stop_all_workbooks(&self) {
        for run in lock(&self.books)
            .open
            .values()
            .filter_map(|b| b.run.as_ref())
        {
            run.shared.stop.store(true, Ordering::SeqCst);
        }
    }
}

fn connection_id(i: &super::Inner, name: &str) -> Result<ConnectionId> {
    i.ws.connections()
        .iter()
        .find(|c| naming::fold(&c.settings.name) == naming::fold(name))
        .map(|c| c.id.clone())
        .ok_or_else(|| invalid(format!("there is no connection with the name '{name}'")))
}

fn extract_table(i: &super::Inner, name: &str) -> Option<TableId> {
    let id = i.find_table(name).ok()?;
    let source = i.ws.source(&i.table(id).ok()?.source_id).ok()?;
    (source.kind == SourceKind::Extract).then_some(id)
}

fn run_first(name: &str) -> CoreError {
    invalid(format!("'{name}' has no rows yet. Run its cell first"))
}

/// A better message for SQL that reads a cell without a result.
fn missing_result(e: CoreError, specs: &[(u32, CellSpec)]) -> CoreError {
    let CoreError::Sql(msg) = &e else {
        return e;
    };
    let name = msg.split("no such table: ").nth(1).map(|n| n.trim());
    let is_cell = |n: &&str| {
        let mut names = specs.iter().filter_map(|(_, s)| target(s));
        names.any(|t| naming::fold(t) == naming::fold(n))
    };
    match name.filter(is_cell) {
        Some(n) => invalid(format!(
            "'{n}' has no rows yet. Run its cell first. It must be above this cell"
        )),
        None => e,
    }
}

#[cfg(test)]
mod tests;
