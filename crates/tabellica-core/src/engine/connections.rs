//! Connections to remote databases (10. Remote sources and extracts, section 3).

use super::Inner;
use crate::error::Result;
use crate::model::*;
use crate::secrets::{Secret, SecretStore};

impl Inner {
    pub fn connection_infos(&self) -> Vec<ConnectionInfo> {
        self.ws
            .connections()
            .iter()
            .map(|c| ConnectionInfo {
                id: c.id.clone(),
                settings: c.settings.clone(),
            })
            .collect()
    }

    fn connection_info(&self, id: &str) -> Result<ConnectionInfo> {
        let c = self.ws.connection(id)?;
        Ok(ConnectionInfo {
            id: c.id.clone(),
            settings: c.settings.clone(),
        })
    }

    pub fn add_connection(
        &mut self,
        secrets: &dyn SecretStore,
        settings: ConnectionSettings,
        password: Option<Secret>,
    ) -> Result<ConnectionInfo> {
        self.ws.reload_if_changed()?;
        let id = self.ws.add_connection(settings)?;
        let stored = match &password {
            Some(p) => secrets.set(&id, p),
            None => Ok(()),
        };
        if let Err(e) = stored.and_then(|()| self.ws.save()) {
            let _ = self.ws.remove_connection(&id);
            let _ = secrets.delete(&id);
            return Err(e);
        }
        self.emit(CoreEvent::WorkspaceChanged);
        self.connection_info(&id)
    }

    pub fn update_connection(
        &mut self,
        secrets: &dyn SecretStore,
        id: &str,
        settings: ConnectionSettings,
        password: Option<Secret>,
    ) -> Result<ConnectionInfo> {
        self.ws.reload_if_changed()?;
        let old = self.ws.connection(id)?.settings.clone();
        self.ws.update_connection(id, settings)?;
        let stored = match &password {
            Some(p) => secrets.set(id, p),
            None => Ok(()),
        };
        if let Err(e) = stored.and_then(|()| self.ws.save()) {
            let _ = self.ws.update_connection(id, old);
            return Err(e);
        }
        self.emit(CoreEvent::WorkspaceChanged);
        self.connection_info(id)
    }

    pub fn remove_connection(&mut self, secrets: &dyn SecretStore, id: &str) -> Result<()> {
        // Delete the password first: after the connection is gone, nothing refers to the password.
        self.ws.connection(id)?;
        secrets.delete(id)?;
        self.ws.remove_connection(id)?;
        self.ws.save()?;
        self.emit(CoreEvent::WorkspaceChanged);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Engine, EngineConfig, NoEvents};
    use crate::secrets::MemoryStore;
    use crate::CoreError;
    use std::sync::Arc;

    fn settings(name: &str) -> ConnectionSettings {
        ConnectionSettings {
            name: name.into(),
            kind: ConnectionKind::Postgres,
            host: "localhost".into(),
            port: 5432,
            database: "shop".into(),
            user: "readonly".into(),
            tls_mode: TlsMode::Prefer,
            ca_file: None,
            time_zone: None,
            row_limit: 1000,
        }
    }

    fn engine(dir: &std::path::Path, secrets: Arc<dyn SecretStore>) -> Engine {
        let cfg = EngineConfig {
            workspace_path: dir.join("workspace.json"),
            temp_dir: dir.join("tmp"),
            scratch_root: dir.join("scratch"),
            ..Default::default()
        };
        Engine::with_secrets(cfg, Arc::new(NoEvents), secrets).unwrap()
    }

    #[test]
    fn the_password_is_only_in_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MemoryStore::default());
        let e = engine(dir.path(), store.clone());
        let c = e
            .add_connection(settings("pg"), Some(Secret::new("hunter2")))
            .unwrap();
        let file = || std::fs::read_to_string(dir.path().join("workspace.json")).unwrap();
        assert!(file().contains("\"pg\""));
        assert!(!file().contains("hunter2"));
        assert!(!format!("{:?}", e.list_connections().unwrap()).contains("hunter2"));

        // No new password: the stored password stays.
        e.update_connection(&c.id, settings("pg2"), None).unwrap();
        assert_eq!(store.get(&c.id).unwrap(), Some(Secret::new("hunter2")));
        e.update_connection(&c.id, settings("pg2"), Some(Secret::new("other")))
            .unwrap();
        assert_eq!(store.get(&c.id).unwrap(), Some(Secret::new("other")));

        e.remove_connection(&c.id).unwrap();
        assert_eq!(store.get(&c.id).unwrap(), None);
        assert!(e.list_connections().unwrap().is_empty());
        assert!(!file().contains("pg2"));
    }

    struct BrokenStore;

    impl SecretStore for BrokenStore {
        fn set(&self, _: &str, _: &Secret) -> Result<()> {
            Err(CoreError::CredentialStore("broken".into()))
        }
        fn get(&self, _: &str) -> Result<Option<Secret>> {
            Ok(None)
        }
        fn delete(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_store_error_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let e = engine(dir.path(), Arc::new(BrokenStore));
        let r = e.add_connection(settings("pg"), Some(Secret::new("x")));
        assert_eq!(r.unwrap_err().code(), "CREDENTIAL_STORE");
        assert!(e.list_connections().unwrap().is_empty());

        let c = e.add_connection(settings("pg"), None).unwrap();
        let r = e.update_connection(&c.id, settings("new"), Some(Secret::new("x")));
        assert!(r.is_err());
        assert_eq!(e.list_connections().unwrap()[0].settings.name, "pg");
    }
}
