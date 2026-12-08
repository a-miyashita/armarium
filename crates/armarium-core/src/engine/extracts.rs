//! Extracts as local tables (10. Remote sources and extracts, section 5).
//!
//! The rows stay in the extract file. The connections attach the file when they need it.

use super::views::extract_alias;
use super::{lock, ExtractData, Inner, Reader, TableData};
use crate::error::{CoreError, Result};
use crate::extract;
use crate::fsutil::Fingerprint;
use crate::model::*;
use crate::workspace::SourceEntry;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

impl Inner {
    /// Refuses an operation that changes the rows or the file of an extract.
    pub fn refuse_extract(&self, table: TableId) -> Result<()> {
        let t = self.table(table)?;
        if self.ws.source(&t.source_id)?.kind == SourceKind::Extract {
            return Err(CoreError::ReadOnly(
                "an extract is read-only. Use \"Duplicate as scratch\" to edit the data.".into(),
            ));
        }
        Ok(())
    }

    /// Attaches the file of an extract to the write connection. Does nothing for other tables.
    pub fn attach_table(&mut self, table: TableId) -> Result<()> {
        self.attach_pinned(table, &[])
    }

    /// `attach_table`, but keeps the attached databases in `pinned`.
    pub fn attach_pinned(&mut self, table: TableId, pinned: &[String]) -> Result<()> {
        let Some(x) = &self.data(table)?.extract else {
            return Ok(());
        };
        let path = x.path.clone();
        self.attached
            .ensure(&self.conn, &extract_alias(table), &path, pinned)
    }

    /// Detaches an extract file from all connections of this process.
    pub fn release_extract(&mut self, path: &Path) {
        let mut reader = lock(&self.reader);
        let Reader { conn, attached } = &mut *reader;
        for r in [
            self.attached.release(&self.conn, path),
            attached.release(conn, path),
        ] {
            if let Err(e) = r {
                tracing::warn!("cannot detach {}: {e}", path.display());
            }
        }
    }

    /// Deletes an extract file. If another process reads it, the cleanup at the next start deletes it.
    pub fn delete_extract_file(&mut self, path: &Path) {
        self.release_extract(path);
        if !extract::delete_file(path) {
            tracing::info!("{} is in use and will be deleted later", path.display());
        }
    }

    /// The directory for the extract files of this workspace.
    #[cfg(feature = "remote")]
    pub(super) fn extract_dir(&mut self) -> Result<PathBuf> {
        let id = self.ws.ensure_workspace_id()?;
        Ok(self.cfg.extract_root.join(id))
    }

    pub fn cleanup_extracts(&mut self) -> Result<usize> {
        let Some(id) = self.ws.workspace_id() else {
            return Ok(0);
        };
        let dir = self.cfg.extract_root.join(id);
        let ws = &mut self.ws;
        extract::cleanup(&dir, |p| {
            ws.reload_if_changed()?;
            Ok(ws.find_by_path(&p.to_string_lossy()).is_some())
        })
    }

    pub fn keep_extract(&mut self, source: &str, name: &str, console: &str) -> Result<()> {
        if self.ws.source(source)?.kind != SourceKind::Extract {
            return Err(CoreError::InvalidArgument(
                "the source is not an extract".into(),
            ));
        }
        self.ws.rename_table(source, None, name)?;
        self.ws.set_owner(
            source,
            Some(ExtractOwner::Console {
                id: console.to_string(),
            }),
        )?;
        self.ws.save()?;
        self.sync_tables();
        self.emit(CoreEvent::WorkspaceChanged);
        Ok(())
    }

    pub(super) fn extract_info(&self, s: &SourceEntry) -> Option<ExtractInfo> {
        (s.kind == SourceKind::Extract).then(|| ExtractInfo {
            owner: s.owner.clone(),
            provenance: self
                .tables
                .values()
                .find(|t| t.source_id == s.id)
                .and_then(|t| t.data.as_ref())
                .and_then(|d| d.extract.as_ref())
                .map(|x| x.meta.provenance.clone()),
        })
    }

    /// Reads the information of extracts that are new or have a new file or name (also from another
    /// process). This is fast, because it does not read the rows.
    pub(super) fn sync_extracts(&mut self) {
        let changed: Vec<(TableId, PathBuf)> = self
            .tables
            .values()
            .filter_map(|t| {
                let s = self.ws.source(&t.source_id).ok()?;
                if s.kind != SourceKind::Extract {
                    return None;
                }
                let path = s.path_buf();
                let same = t
                    .data
                    .as_ref()
                    .and_then(|d| d.extract.as_ref())
                    .is_some_and(|x| x.path == path && x.table == t.sql_name);
                (!same).then_some((t.id, path))
            })
            .collect();
        for (id, path) in changed {
            if let Err(e) = self.load_extract(id, &path) {
                tracing::warn!("cannot read the extract {}: {e}", path.display());
            }
        }
    }

    /// Reads the schema and the provenance of an extract file. Open views read the new rows.
    pub(super) fn load_extract(&mut self, id: TableId, path: &Path) -> Result<()> {
        let name = self.table(id)?.sql_name.clone();
        let old = self
            .table(id)?
            .data
            .as_ref()
            .and_then(|d| d.extract.as_ref())
            .map(|x| x.path.clone());
        if let Some(old) = old {
            self.release_extract(&old);
        }
        let read = (|| {
            extract::set_table_name(path, &name)?;
            Ok((extract::read_info(path)?, Fingerprint::of(path)?))
        })();
        let (info, fingerprint) = match read {
            Ok(x) => x,
            Err(e) => {
                let e: CoreError = e;
                let t = self.table_mut(id)?;
                t.error = Some(e.to_payload());
                t.data = None;
                self.publish_fetch(id);
                return Err(e);
            }
        };
        let state = self.new_state();
        let t = self.table_mut(id)?;
        let version = t.data.as_ref().map(|d| d.version + 1).unwrap_or(1);
        t.error = None;
        t.data = Some(TableData {
            row_count: info.provenance.rows,
            columns: info.columns,
            dialect: None,
            fingerprint,
            warnings: Vec::new(),
            notes: HashMap::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            state,
            saved_state: state,
            version,
            save_as_only: true,
            extract: Some(ExtractData {
                path: path.to_path_buf(),
                table: name,
                meta: ExtractMeta {
                    provenance: info.provenance,
                    remote_types: info.remote_types,
                },
            }),
        });
        self.publish_fetch(id);
        self.rebuild_views_of(id);
        self.emit_changed(id);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
