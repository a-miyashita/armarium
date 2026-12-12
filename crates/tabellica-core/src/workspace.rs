//! The workspace: registered sources, SQL names, and `workspace.json` (04. Workspace).

use crate::error::{CoreError, Result};
use crate::fsutil;
use crate::model::{
    ConnectionId, ConnectionSettings, ExtractOwner, LogicalType, ReadOptions, SourceId, SourceKind,
    WorkbookId,
};
use crate::naming;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Version 2 added connections and extracts. Version 1 files need no migration ([ADR-0012]).
pub const WORKSPACE_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFile {
    #[serde(default = "default_version")]
    pub version: u32,
    /// The ID of this workspace. It names the scratch directory (04. Workspace, section 6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// The next number for a scratch file. It only grows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_scratch_number: Option<u64>,
    #[serde(default)]
    pub sources: Vec<SourceEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connections: Vec<ConnectionEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workbooks: Vec<WorkbookEntry>,
    /// Unknown fields. Tabellica keeps them when it writes the file.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for WorkspaceFile {
    fn default() -> Self {
        WorkspaceFile {
            version: WORKSPACE_VERSION,
            workspace_id: None,
            next_scratch_number: None,
            sources: Vec::new(),
            connections: Vec::new(),
            workbooks: Vec::new(),
            extra: Map::new(),
        }
    }
}

fn default_version() -> u32 {
    WORKSPACE_VERSION
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

fn is_empty_object(v: &Value) -> bool {
    matches!(v, Value::Object(m) if m.is_empty()) || v.is_null()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SourceEntry {
    pub id: SourceId,
    pub path: String,
    pub kind: SourceKind,
    /// The SQL name of a CSV or TSV source, or of an extract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sql_name: Option<String>,
    #[serde(default)]
    pub added_at: String,
    /// True for a scratch source: Tabellica owns the file (04. Workspace, section 6).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scratch: bool,
    /// What made an extract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<ExtractOwner>,
    /// Read settings. Tabellica keeps the raw JSON so that unknown fields stay.
    #[serde(default = "empty_object")]
    pub options: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sheets: Vec<SheetEntry>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SheetEntry {
    pub name: String,
    pub sql_name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    #[serde(default = "empty_object", skip_serializing_if = "is_empty_object")]
    pub options: Value,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// A connection to a remote database. The password is not here (see [`crate::secrets`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionEntry {
    pub id: ConnectionId,
    #[serde(flatten)]
    pub settings: ConnectionSettings,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// A registered workbook: a `.tabsql` file (11. Workbooks, section 7).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorkbookEntry {
    pub id: WorkbookId,
    pub path: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// A sheet of an Excel file, as the reader gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetListing {
    pub name: String,
    pub hidden: bool,
}

impl SourceEntry {
    pub fn path_buf(&self) -> PathBuf {
        PathBuf::from(&self.path)
    }

    pub fn file_name(&self) -> String {
        Path::new(&self.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.clone())
    }

    /// True if the source cannot be written in its own format.
    pub fn is_read_only_format(&self) -> bool {
        let ext = extension(Path::new(&self.path));
        matches!(ext.as_str(), "xls" | "xlsb" | "ods")
    }

    /// The read settings for a table (a sheet overrides the source settings).
    pub fn read_options(&self, sheet: Option<&str>) -> ReadOptions {
        let mut merged = match &self.options {
            Value::Object(m) => m.clone(),
            _ => Map::new(),
        };
        if let Some(name) = sheet {
            if let Some(s) = self.sheets.iter().find(|s| s.name == name) {
                if let Value::Object(m) = &s.options {
                    for (k, v) in m {
                        merged.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        // `headerRow` (1-based) is a short form of `skipRows` and `hasHeader`.
        if let Some(row) = merged.get("headerRow").and_then(|v| v.as_u64()) {
            if row >= 1 {
                merged.insert("skipRows".into(), Value::from(row - 1));
                merged.insert("hasHeader".into(), Value::Bool(true));
            }
        }
        // Remove `null` values so that the defaults apply ("detect automatically").
        merged.retain(|_, v| !v.is_null());
        serde_json::from_value(Value::Object(merged)).unwrap_or_default()
    }
}

/// The kind of a file, from its extension.
pub fn kind_for_path(path: &Path) -> Result<SourceKind> {
    match extension(path).as_str() {
        "csv" | "tsv" | "tab" | "txt" => Ok(SourceKind::Csv),
        "xlsx" | "xlsm" | "xls" | "xlsb" | "ods" => Ok(SourceKind::Excel),
        other => Err(CoreError::UnsupportedFormat(if other.is_empty() {
            path.display().to_string()
        } else {
            format!(".{other}")
        })),
    }
}

/// The file name of a scratch file: `scratch_01.csv`, ..., `scratch_100.csv`.
pub fn scratch_file_name(n: u64) -> String {
    format!("scratch_{n:02}.csv")
}

/// True if a file name is the name of a scratch file (`scratch_NN.csv`).
pub fn is_scratch_file_name(name: &str) -> bool {
    name.strip_prefix("scratch_")
        .and_then(|r| r.strip_suffix(".csv"))
        .map(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or(false)
}

pub fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// The workspace in memory, with its file.
pub struct Workspace {
    path: PathBuf,
    file: WorkspaceFile,
    stamp: Option<(u64, std::time::SystemTime)>,
    changed: HashSet<SourceId>,
    removed: HashSet<SourceId>,
    changed_connections: HashSet<ConnectionId>,
    removed_connections: HashSet<ConnectionId>,
    added_workbooks: HashSet<WorkbookId>,
    removed_workbooks: HashSet<WorkbookId>,
}

impl Workspace {
    /// Opens the workspace file. If the file does not exist, the workspace is empty.
    pub fn open(path: impl Into<PathBuf>) -> Result<Workspace> {
        let path = path.into();
        let mut ws = Workspace {
            path,
            file: WorkspaceFile::default(),
            stamp: None,
            changed: HashSet::new(),
            removed: HashSet::new(),
            changed_connections: HashSet::new(),
            removed_connections: HashSet::new(),
            added_workbooks: HashSet::new(),
            removed_workbooks: HashSet::new(),
        };
        if let Some((file, stamp)) = ws.read_disk()? {
            ws.file = file;
            ws.stamp = Some(stamp);
        }
        Ok(ws)
    }

    /// The default location of `workspace.json`.
    pub fn default_path() -> PathBuf {
        fsutil::config_dir().join("workspace.json")
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn sources(&self) -> &[SourceEntry] {
        &self.file.sources
    }

    pub fn source(&self, id: &str) -> Result<&SourceEntry> {
        self.file
            .sources
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| CoreError::NotFound(format!("source {id}")))
    }

    fn source_mut(&mut self, id: &str) -> Result<&mut SourceEntry> {
        self.changed.insert(id.to_string());
        self.file
            .sources
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(|| CoreError::NotFound(format!("source {id}")))
    }

    pub fn connections(&self) -> &[ConnectionEntry] {
        &self.file.connections
    }

    pub fn connection(&self, id: &str) -> Result<&ConnectionEntry> {
        self.file
            .connections
            .iter()
            .find(|c| c.id == id)
            .ok_or_else(|| CoreError::NotFound(format!("connection {id}")))
    }

    pub fn add_connection(&mut self, settings: ConnectionSettings) -> Result<ConnectionId> {
        let settings = self.check_connection(settings, None)?;
        let id = uuid::Uuid::now_v7().to_string();
        self.changed_connections.insert(id.clone());
        self.file.connections.push(ConnectionEntry {
            id: id.clone(),
            settings,
            extra: Map::new(),
        });
        Ok(id)
    }

    pub fn update_connection(&mut self, id: &str, settings: ConnectionSettings) -> Result<()> {
        let settings = self.check_connection(settings, Some(id))?;
        let entry = self
            .file
            .connections
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or_else(|| CoreError::NotFound(format!("connection {id}")))?;
        entry.settings = settings;
        self.changed_connections.insert(id.to_string());
        Ok(())
    }

    /// Removes a connection. The caller deletes its password.
    pub fn remove_connection(&mut self, id: &str) -> Result<ConnectionEntry> {
        let pos = self
            .file
            .connections
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| CoreError::NotFound(format!("connection {id}")))?;
        self.changed_connections.remove(id);
        self.removed_connections.insert(id.to_string());
        Ok(self.file.connections.remove(pos))
    }

    pub fn workbooks(&self) -> &[WorkbookEntry] {
        &self.file.workbooks
    }

    pub fn workbook(&self, id: &str) -> Result<&WorkbookEntry> {
        self.file
            .workbooks
            .iter()
            .find(|w| w.id == id)
            .ok_or_else(|| CoreError::NotFound(format!("workbook {id}")))
    }

    /// Registers a workbook. Returns the ID of the existing entry if the file is registered already.
    pub fn add_workbook(&mut self, path: &Path) -> Result<WorkbookId> {
        let path = fsutil::absolute(path)?.to_string_lossy().into_owned();
        let same = |w: &&WorkbookEntry| fsutil::same_path(&w.path, &path);
        if let Some(w) = self.file.workbooks.iter().find(same) {
            return Ok(w.id.clone());
        }
        let id = uuid::Uuid::now_v7().to_string();
        self.added_workbooks.insert(id.clone());
        self.file.workbooks.push(WorkbookEntry {
            id: id.clone(),
            path,
            extra: Map::new(),
        });
        Ok(id)
    }

    /// Unregisters a workbook. The file does not change.
    pub fn remove_workbook(&mut self, id: &str) -> Result<()> {
        self.workbook(id)?;
        self.file.workbooks.retain(|w| w.id != id);
        self.added_workbooks.remove(id);
        self.removed_workbooks.insert(id.to_string());
        Ok(())
    }

    /// Checks the settings that the user entered. `own` is the connection that changes.
    fn check_connection(
        &self,
        mut s: ConnectionSettings,
        own: Option<&str>,
    ) -> Result<ConnectionSettings> {
        s.name = naming::validate_connection_name(&s.name)?;
        if self.file.connections.iter().any(|c| {
            Some(c.id.as_str()) != own && naming::fold(&c.settings.name) == naming::fold(&s.name)
        }) {
            return Err(CoreError::InvalidArgument(format!(
                "the connection name '{}' is already used",
                s.name
            )));
        }
        for (what, value) in [
            ("host", &mut s.host),
            ("database", &mut s.database),
            ("user", &mut s.user),
        ] {
            *value = value.trim().to_string();
            if value.is_empty() {
                return Err(CoreError::InvalidArgument(format!("the {what} is empty")));
            }
        }
        if s.port == 0 {
            return Err(CoreError::InvalidArgument("the port is 0".into()));
        }
        if s.row_limit == 0 {
            return Err(CoreError::InvalidArgument("the row limit is 0".into()));
        }
        for value in [&mut s.ca_file, &mut s.time_zone] {
            *value = value
                .take()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
        }
        if let Some(tz) = &s.time_zone {
            naming::validate_time_zone(tz)?;
        }
        Ok(s)
    }

    /// Finds a source by its path.
    pub fn find_by_path(&self, path: &str) -> Option<&SourceEntry> {
        self.file
            .sources
            .iter()
            .find(|s| fsutil::same_path(&s.path, path))
    }

    /// All table SQL names in the workspace (folded).
    pub fn has_sql_name(&self, name: &str) -> bool {
        self.sql_names().contains(&naming::fold(name))
    }

    fn sql_names(&self) -> HashSet<String> {
        let mut set = HashSet::new();
        for s in &self.file.sources {
            if let Some(n) = &s.sql_name {
                set.insert(naming::fold(n));
            }
            for sh in &s.sheets {
                set.insert(naming::fold(&sh.sql_name));
            }
        }
        set
    }

    fn unique_name(&self, base: &str, extra: &HashSet<String>) -> String {
        let used = self.sql_names();
        naming::make_unique(base, |c| {
            let f = naming::fold(c);
            used.contains(&f) || extra.contains(&f)
        })
    }

    /// Registers a file. Returns the ID of the source and `true` if the source is new.
    ///
    /// `sheets` is the list of sheets for an Excel workbook.
    pub fn add_source(
        &mut self,
        path: &Path,
        sheets: Option<Vec<SheetListing>>,
    ) -> Result<(SourceId, bool)> {
        let abs = fsutil::absolute(path)?;
        let path_str = abs.to_string_lossy().into_owned();
        if let Some(existing) = self.find_by_path(&path_str) {
            return Ok((existing.id.clone(), false));
        }
        if !abs.is_file() {
            return Err(CoreError::FileNotFound(path_str));
        }
        let kind = kind_for_path(&abs)?;
        let stem = abs
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let id = uuid::Uuid::now_v7().to_string();
        let mut entry = SourceEntry {
            id: id.clone(),
            path: path_str,
            kind,
            sql_name: None,
            added_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            scratch: false,
            owner: None,
            options: empty_object(),
            sheets: Vec::new(),
            extra: Map::new(),
        };
        match kind {
            SourceKind::Csv => {
                entry.sql_name = Some(self.unique_name(&naming::normalize(&stem), &HashSet::new()));
            }
            SourceKind::Excel => {
                let mut taken = HashSet::new();
                for sh in sheets.unwrap_or_default() {
                    let name = self
                        .unique_name(&naming::normalize(&format!("{stem}_{}", sh.name)), &taken);
                    taken.insert(naming::fold(&name));
                    entry.sheets.push(SheetEntry {
                        name: sh.name,
                        sql_name: name,
                        hidden: sh.hidden,
                        options: empty_object(),
                        extra: Map::new(),
                    });
                }
            }
            SourceKind::Extract => {
                return Err(CoreError::Internal("an extract is not a user file".into()))
            }
        }
        self.changed.insert(id.clone());
        self.file.sources.push(entry);
        Ok((id, true))
    }

    /// Finds the extract that `owner` can replace with the SQL name `name`. `None`: the name is free.
    pub fn replaceable_extract(
        &self,
        name: &str,
        owner: &ExtractOwner,
    ) -> Result<Option<&SourceEntry>> {
        let folded = naming::fold(name);
        if !self.sql_names().contains(&folded) {
            return Ok(None);
        }
        self.file
            .sources
            .iter()
            .find(|s| {
                s.kind == SourceKind::Extract
                    && s.owner.as_ref() == Some(owner)
                    && s.sql_name.as_deref().map(naming::fold) == Some(folded.clone())
            })
            .map(Some)
            .ok_or_else(|| {
                CoreError::InvalidArgument(format!("the SQL name '{name}' is already used"))
            })
    }

    /// Registers a complete extract file. If `id` exists, the new file replaces its old file.
    /// Returns the path of the old file.
    pub fn put_extract(
        &mut self,
        id: &str,
        path: &Path,
        name: &str,
        owner: ExtractOwner,
    ) -> Result<Option<PathBuf>> {
        let path = fsutil::absolute(path)?.to_string_lossy().into_owned();
        if self.source(id).is_ok() {
            let s = self.source_mut(id)?;
            let old = std::mem::replace(&mut s.path, path);
            return Ok(Some(PathBuf::from(old)));
        }
        self.changed.insert(id.to_string());
        self.file.sources.push(SourceEntry {
            id: id.to_string(),
            path,
            kind: SourceKind::Extract,
            sql_name: Some(naming::validate_table_name(name)?),
            added_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            scratch: false,
            owner: Some(owner),
            options: empty_object(),
            sheets: Vec::new(),
            extra: Map::new(),
        });
        Ok(None)
    }

    /// `None`: nothing can replace the extract any more.
    pub fn set_owner(&mut self, id: &str, owner: Option<ExtractOwner>) -> Result<()> {
        self.source_mut(id)?.owner = owner;
        Ok(())
    }

    /// The ID of this workspace. Tabellica makes it when it is first necessary.
    pub fn ensure_workspace_id(&mut self) -> Result<String> {
        if self.file.workspace_id.is_none() {
            self.file.workspace_id = Some(uuid::Uuid::now_v7().to_string());
            // If another process made an ID first, that ID wins.
            self.save()?;
        }
        self.file
            .workspace_id
            .clone()
            .ok_or_else(|| CoreError::Internal("the workspace has no ID".into()))
    }

    pub fn workspace_id(&self) -> Option<&str> {
        self.file.workspace_id.as_deref()
    }

    /// Unregisters a source. The file does not change.
    pub fn remove_source(&mut self, id: &str) -> Result<SourceEntry> {
        let pos = self
            .file
            .sources
            .iter()
            .position(|s| s.id == id)
            .ok_or_else(|| CoreError::NotFound(format!("source {id}")))?;
        self.changed.remove(id);
        self.removed.insert(id.to_string());
        Ok(self.file.sources.remove(pos))
    }

    /// Changes the SQL name of a table. Returns the name that Tabellica uses.
    pub fn rename_table(
        &mut self,
        id: &str,
        sheet: Option<&str>,
        new_name: &str,
    ) -> Result<String> {
        let name = naming::validate_table_name(new_name)?;
        let current = self.table_sql_name(id, sheet)?;
        let folded = naming::fold(&name);
        if folded != naming::fold(&current) && self.sql_names().contains(&folded) {
            return Err(CoreError::InvalidArgument(format!(
                "the SQL name '{name}' is already used"
            )));
        }
        let src = self.source_mut(id)?;
        match sheet {
            None => src.sql_name = Some(name.clone()),
            Some(sh) => {
                let e = src
                    .sheets
                    .iter_mut()
                    .find(|s| s.name == sh)
                    .ok_or_else(|| CoreError::NotFound(format!("sheet {sh}")))?;
                e.sql_name = name.clone();
            }
        }
        Ok(name)
    }

    pub fn table_sql_name(&self, id: &str, sheet: Option<&str>) -> Result<String> {
        let src = self.source(id)?;
        match sheet {
            None => src
                .sql_name
                .clone()
                .ok_or_else(|| CoreError::NotFound(format!("table of source {id}"))),
            Some(sh) => src
                .sheets
                .iter()
                .find(|s| s.name == sh)
                .map(|s| s.sql_name.clone())
                .ok_or_else(|| CoreError::NotFound(format!("sheet {sh}"))),
        }
    }

    /// Replaces the read settings of a source or a sheet.
    pub fn set_options(
        &mut self,
        id: &str,
        sheet: Option<&str>,
        options: &ReadOptions,
    ) -> Result<()> {
        let new_value =
            serde_json::to_value(options).map_err(|e| CoreError::Internal(e.to_string()))?;
        let src = self.source_mut(id)?;
        let target = match sheet {
            None => &mut src.options,
            Some(sh) => {
                &mut src
                    .sheets
                    .iter_mut()
                    .find(|s| s.name == sh)
                    .ok_or_else(|| CoreError::NotFound(format!("sheet {sh}")))?
                    .options
            }
        };
        // Keep unknown fields; replace the known fields.
        let mut obj = match target.take() {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        for key in [
            "encoding",
            "delimiter",
            "quote",
            "hasHeader",
            "skipRows",
            "typeInference",
            "columnTypes",
            "headerRow",
        ] {
            obj.remove(key);
        }
        if let Value::Object(m) = new_value {
            obj.extend(m);
        }
        *target = Value::Object(obj);
        Ok(())
    }

    /// Sets the type override of one column (by display name).
    pub fn set_column_type(
        &mut self,
        id: &str,
        sheet: Option<&str>,
        column: &str,
        ty: Option<LogicalType>,
    ) -> Result<()> {
        let mut opts = self.source(id)?.read_options(sheet);
        match ty {
            Some(t) => {
                opts.column_types.insert(column.to_string(), t);
            }
            None => {
                opts.column_types.remove(column);
            }
        }
        self.set_options(id, sheet, &opts)
    }

    /// Connects a source to a different path. The SQL names and the settings do not change.
    pub fn relocate(&mut self, id: &str, new_path: &Path) -> Result<()> {
        let abs = fsutil::absolute(new_path)?;
        let s = abs.to_string_lossy().into_owned();
        if let Some(other) = self.find_by_path(&s) {
            if other.id != id {
                return Err(CoreError::InvalidArgument(format!(
                    "the file is already registered: {s}"
                )));
            }
        }
        self.source_mut(id)?.path = s;
        Ok(())
    }

    /// Sets or clears the scratch flag of a source.
    pub fn set_scratch(&mut self, id: &str, scratch: bool) -> Result<()> {
        self.source_mut(id)?.scratch = scratch;
        Ok(())
    }

    /// The scratch directory of this workspace, if it has one yet.
    pub fn scratch_dir(&self, root: &Path) -> Option<PathBuf> {
        self.file.workspace_id.as_ref().map(|id| root.join(id))
    }

    /// Takes the next scratch number and returns the path of the new scratch file.
    ///
    /// Tabellica holds the workspace lock, reads the latest file, and writes the new counter before
    /// it returns. Thus, a number is not used again (04. Workspace, section 6.2).
    pub fn allocate_scratch(&mut self, root: &Path) -> Result<PathBuf> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let lock = self.lock()?;
        let disk = self.read_disk()?.map(|(f, _)| f).unwrap_or_default();
        let id = disk
            .workspace_id
            .clone()
            .or_else(|| self.file.workspace_id.clone())
            .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
        let dir = root.join(&id);
        std::fs::create_dir_all(&dir).map_err(|e| CoreError::from_io(e, &dir))?;
        let mut n = disk
            .next_scratch_number
            .unwrap_or(1)
            .max(self.file.next_scratch_number.unwrap_or(1))
            .max(1);
        let path = loop {
            let candidate = dir.join(scratch_file_name(n));
            n += 1;
            if !candidate.exists() {
                break candidate;
            }
        };
        self.file.workspace_id = Some(id);
        self.file.next_scratch_number = Some(n);
        self.save_locked()?;
        drop(lock);
        Ok(path)
    }

    /// Updates the list of sheets of a workbook. Keeps the entries of sheets that still exist.
    /// Returns true if the list changed.
    pub fn sync_sheets(&mut self, id: &str, sheets: &[SheetListing]) -> Result<bool> {
        let src = self.source(id)?.clone();
        let stem = Path::new(&src.path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut new_list = Vec::new();
        let mut taken: HashSet<String> = HashSet::new();
        for sh in sheets {
            if let Some(old) = src.sheets.iter().find(|s| s.name == sh.name) {
                let mut e = old.clone();
                e.hidden = sh.hidden;
                taken.insert(naming::fold(&e.sql_name));
                new_list.push(e);
            }
        }
        // Other sources' names must not collide with the new names.
        let mut others: HashSet<String> = HashSet::new();
        for s in self.file.sources.iter().filter(|s| s.id != id) {
            if let Some(n) = &s.sql_name {
                others.insert(naming::fold(n));
            }
            for sh in &s.sheets {
                others.insert(naming::fold(&sh.sql_name));
            }
        }
        for (i, sh) in sheets.iter().enumerate() {
            if src.sheets.iter().any(|s| s.name == sh.name) {
                continue;
            }
            let base = naming::normalize(&format!("{stem}_{}", sh.name));
            let name = naming::make_unique(&base, |c| {
                let f = naming::fold(c);
                taken.contains(&f) || others.contains(&f)
            });
            taken.insert(naming::fold(&name));
            let entry = SheetEntry {
                name: sh.name.clone(),
                sql_name: name,
                hidden: sh.hidden,
                options: empty_object(),
                extra: Map::new(),
            };
            new_list.insert(i.min(new_list.len()), entry);
        }
        // Keep the order of the workbook.
        new_list.sort_by_key(|e| {
            sheets
                .iter()
                .position(|s| s.name == e.name)
                .unwrap_or(usize::MAX)
        });
        if new_list == src.sheets {
            return Ok(false);
        }
        self.source_mut(id)?.sheets = new_list;
        Ok(true)
    }

    fn read_disk(&self) -> Result<Option<(WorkspaceFile, (u64, std::time::SystemTime))>> {
        let meta = match std::fs::metadata(&self.path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(CoreError::from_io(e, &self.path)),
        };
        let text =
            std::fs::read_to_string(&self.path).map_err(|e| CoreError::from_io(e, &self.path))?;
        let file: WorkspaceFile = if text.trim().is_empty() {
            WorkspaceFile::default()
        } else {
            serde_json::from_str(&text)
                .map_err(|e| CoreError::Parse(format!("{}: {e}", self.path.display())))?
        };
        if file.version > WORKSPACE_VERSION {
            return Err(CoreError::Parse(format!(
                "{}: workspace version {} is newer than this application supports",
                self.path.display(),
                file.version
            )));
        }
        let stamp = (meta.len(), meta.modified().unwrap_or(std::time::UNIX_EPOCH));
        Ok(Some((file, stamp)))
    }

    /// Reads the file again if another process changed it. Returns true if it changed.
    pub fn reload_if_changed(&mut self) -> Result<bool> {
        let meta = match std::fs::metadata(&self.path) {
            Ok(m) => Some((m.len(), m.modified().unwrap_or(std::time::UNIX_EPOCH))),
            Err(_) => None,
        };
        if meta == self.stamp {
            return Ok(false);
        }
        match self.read_disk()? {
            Some((file, stamp)) => {
                let changed = file != self.file;
                self.file = file;
                self.stamp = Some(stamp);
                Ok(changed)
            }
            None => {
                self.stamp = None;
                Ok(false)
            }
        }
    }

    /// Writes the changes. Reads the latest file first and merges for each source
    /// ([ADR-0012]). The last write wins for the same source.
    pub fn save(&mut self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let lock = self.lock()?;
        let result = self.save_locked();
        drop(lock);
        result
    }

    /// Takes the exclusive lock of `workspace.json`.
    fn lock(&self) -> Result<std::fs::File> {
        let lock_path = PathBuf::from(format!("{}.lock", self.path.display()));
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(|e| CoreError::from_io(e, &lock_path))?;
        lock.lock().map_err(|e| CoreError::from_io(e, &lock_path))?;
        Ok(lock)
    }

    /// `save`, for a caller that already holds the lock.
    fn save_locked(&mut self) -> Result<()> {
        let mut merged = match self.read_disk()? {
            Some((disk, _)) => disk,
            None => WorkspaceFile::default(),
        };
        merged.version = WORKSPACE_VERSION;
        // The first writer wins for the ID. The counter takes the larger value.
        if merged.workspace_id.is_none() {
            merged.workspace_id = self.file.workspace_id.clone();
        }
        merged.next_scratch_number = merged
            .next_scratch_number
            .max(self.file.next_scratch_number);
        merged.sources.retain(|s| !self.removed.contains(&s.id));
        for ours in self
            .file
            .sources
            .iter()
            .filter(|s| self.changed.contains(&s.id))
        {
            match merged.sources.iter_mut().find(|s| s.id == ours.id) {
                Some(slot) => *slot = ours.clone(),
                None => merged.sources.push(ours.clone()),
            }
        }
        merged
            .connections
            .retain(|c| !self.removed_connections.contains(&c.id));
        for ours in self
            .file
            .connections
            .iter()
            .filter(|c| self.changed_connections.contains(&c.id))
        {
            match merged.connections.iter_mut().find(|c| c.id == ours.id) {
                Some(slot) => *slot = ours.clone(),
                None => merged.connections.push(ours.clone()),
            }
        }
        merged
            .workbooks
            .retain(|w| !self.removed_workbooks.contains(&w.id));
        let added = self.file.workbooks.iter();
        for ours in added.filter(|w| self.added_workbooks.contains(&w.id)) {
            merged.workbooks.push(ours.clone());
        }
        let json = serde_json::to_string_pretty(&merged)
            .map_err(|e| CoreError::Internal(e.to_string()))?;
        fsutil::atomic_write(&self.path, |w| {
            use std::io::Write;
            w.write_all(json.as_bytes())?;
            w.write_all(b"\n")?;
            Ok(())
        })?;
        let meta = std::fs::metadata(&self.path)?;
        self.stamp = Some((meta.len(), meta.modified().unwrap_or(std::time::UNIX_EPOCH)));
        self.file = merged;
        self.changed.clear();
        self.removed.clear();
        self.changed_connections.clear();
        self.removed_connections.clear();
        self.added_workbooks.clear();
        self.removed_workbooks.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, "a,b\n1,2\n").unwrap();
        p
    }

    #[test]
    fn registers_and_names_sources() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::open(dir.path().join("workspace.json")).unwrap();
        let a = touch(dir.path(), "売上 2026.csv");
        let (id, new) = ws.add_source(&a, None).unwrap();
        assert!(new);
        assert_eq!(
            ws.source(&id).unwrap().sql_name.as_deref(),
            Some("売上_2026")
        );
        let (id2, new2) = ws.add_source(&a, None).unwrap();
        assert_eq!(id, id2);
        assert!(!new2);

        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let b = touch(&sub, "売上-2026.tsv");
        let (idb, _) = ws.add_source(&b, None).unwrap();
        assert_eq!(
            ws.source(&idb).unwrap().sql_name.as_deref(),
            Some("売上_2026_2")
        );

        let x = touch(dir.path(), "budget.xlsx");
        let (idx, _) = ws
            .add_source(
                &x,
                Some(vec![
                    SheetListing {
                        name: "2026".into(),
                        hidden: false,
                    },
                    SheetListing {
                        name: "Sheet 1".into(),
                        hidden: true,
                    },
                ]),
            )
            .unwrap();
        let src = ws.source(&idx).unwrap();
        assert_eq!(src.sheets[0].sql_name, "budget_2026");
        assert_eq!(src.sheets[1].sql_name, "budget_Sheet_1");
        assert!(src.sheets[1].hidden);

        assert!(ws.rename_table(&idb, None, "budget_2026").is_err());
        assert!(ws.rename_table(&idb, None, "__arm_x").is_err());
        ws.rename_table(&idb, None, "sales_tsv").unwrap();
        ws.save().unwrap();

        let ws2 = Workspace::open(dir.path().join("workspace.json")).unwrap();
        assert_eq!(ws2.sources().len(), 3);
        assert_eq!(
            ws2.source(&idb).unwrap().sql_name.as_deref(),
            Some("sales_tsv")
        );
    }

    #[test]
    fn merges_changes_of_two_processes_and_keeps_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let wp = dir.path().join("workspace.json");
        std::fs::write(&wp, r#"{"version":1,"future":{"x":1},"sources":[]}"#).unwrap();
        let mut a = Workspace::open(&wp).unwrap();
        let mut b = Workspace::open(&wp).unwrap();
        let fa = touch(dir.path(), "a.csv");
        let fb = touch(dir.path(), "b.csv");
        a.add_source(&fa, None).unwrap();
        a.save().unwrap();
        b.add_source(&fb, None).unwrap();
        b.save().unwrap();
        assert!(a.reload_if_changed().unwrap());
        assert_eq!(a.sources().len(), 2);
        let text = std::fs::read_to_string(&wp).unwrap();
        assert!(text.contains("\"future\""));
    }

    fn settings(name: &str) -> ConnectionSettings {
        serde_json::from_value(serde_json::json!({
            "name": name, "kind": "postgres", "host": "db.example.internal",
            "database": "shop", "user": "readonly"
        }))
        .unwrap()
    }

    #[test]
    fn connections_have_defaults_and_checks() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::open(dir.path().join("workspace.json")).unwrap();
        let id = ws.add_connection(settings(" pg-prod ")).unwrap();
        let s = &ws.connection(&id).unwrap().settings;
        assert_eq!(s.name, "pg-prod");
        assert_eq!((s.port, s.row_limit), (5432, 1000));
        assert_eq!(s.tls_mode, crate::model::TlsMode::Prefer);

        for bad in ["", "PG-PROD", "local", "Local", "pg prod", "本番"] {
            assert!(ws.add_connection(settings(bad)).is_err(), "{bad}");
        }
        let with = |f: fn(&mut ConnectionSettings)| {
            let mut s = settings("other");
            f(&mut s);
            s
        };
        assert!(ws.add_connection(with(|s| s.host = " ".into())).is_err());
        assert!(ws.add_connection(with(|s| s.port = 0)).is_err());
        assert!(ws.add_connection(with(|s| s.row_limit = 0)).is_err());
        let tz = |s: &mut ConnectionSettings| {
            s.time_zone = Some("UTC -c default_transaction_read_only=off".into())
        };
        assert!(ws.add_connection(with(tz)).is_err());

        // A connection can keep its own name.
        let mut s = settings("pg-prod");
        s.time_zone = Some("America/Argentina/Buenos_Aires".into());
        ws.update_connection(&id, s).unwrap();
        ws.remove_connection(&id).unwrap();
        assert!(ws.connection(&id).is_err());
    }

    #[test]
    fn merges_connections_and_upgrades_version_1() {
        let dir = tempfile::tempdir().unwrap();
        let wp = dir.path().join("workspace.json");
        std::fs::write(&wp, r#"{"version":1,"sources":[]}"#).unwrap();
        let mut a = Workspace::open(&wp).unwrap();
        let first = a.add_connection(settings("first")).unwrap();
        a.save().unwrap();

        // Another version of Tabellica added a field.
        let text = std::fs::read_to_string(&wp).unwrap();
        let mut json: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["version"], 2);
        json["connections"][0]["future"] = Value::from(7);
        std::fs::write(&wp, json.to_string()).unwrap();

        let mut b = Workspace::open(&wp).unwrap();
        a.reload_if_changed().unwrap();
        a.add_connection(settings("second")).unwrap();
        let mut s = settings("first");
        s.port = 5433;
        b.update_connection(&first, s).unwrap();
        a.save().unwrap();
        b.save().unwrap();
        // Open the file again: the two writes can have the same size and the same time stamp.
        let a = Workspace::open(&wp).unwrap();
        assert_eq!(a.connections().len(), 2);
        let c = a.connection(&first).unwrap();
        assert_eq!(c.settings.port, 5433);
        assert_eq!(c.extra.get("future"), Some(&Value::from(7)));
        assert_eq!(c.extra.len(), 1);

        b.remove_connection(&first).unwrap();
        b.save().unwrap();
        assert_eq!(Workspace::open(&wp).unwrap().connections().len(), 1);
    }

    #[test]
    fn reads_options_with_header_row() {
        let entry: SourceEntry = serde_json::from_value(serde_json::json!({
            "id": "x", "path": "C:\\a.xlsx", "kind": "excel",
            "options": { "hasHeader": true, "encoding": null, "unknown": 5 },
            "sheets": [{ "name": "2026", "sqlName": "a_2026", "options": { "headerRow": 3 } }]
        }))
        .unwrap();
        let o = entry.read_options(Some("2026"));
        assert_eq!(o.skip_rows, 2);
        assert_eq!(o.has_header, Some(true));
        assert!(o.type_inference);
        let back = serde_json::to_value(&entry).unwrap();
        assert_eq!(back["options"]["unknown"], 5);
    }
}
