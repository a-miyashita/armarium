//! Remote runs with a session in memory. They run on every system, also without PostgreSQL.

use super::*;
use crate::engine::{EngineConfig, NoEvents};
use crate::remote::limit::Plan;
use crate::secrets::MemoryStore;
use crate::sql::SqlOptions;
use std::path::Path;
use std::sync::atomic::AtomicUsize;

/// `rows N` returns the rows 1 to N. `fail N` returns N rows and then an error. `block` waits for a cancel.
struct Fake {
    stop: Arc<AtomicBool>,
    closed: bool,
}

struct FakeCancel(Arc<AtomicBool>);

impl CancelHandle for FakeCancel {
    fn cancel(&self) -> Result<()> {
        self.0.store(true, Ordering::SeqCst);
        Ok(())
    }
}

impl Session for Fake {
    fn server_version(&mut self) -> Result<String> {
        Ok("Fake 1".into())
    }
    fn schemas(&mut self) -> Result<Vec<RemoteSchema>> {
        Ok(vec![RemoteSchema {
            name: "public".into(),
            tables: Vec::new(),
        }])
    }
    fn query(
        &mut self,
        sql: &str,
        params: &[ParamValue],
        plan: Plan,
        cancel: &AtomicBool,
        sink: &mut dyn RowSink,
    ) -> Result<Fetched> {
        let filled = params
            .iter()
            .enumerate()
            .fold(sql.to_string(), |s, (i, p)| {
                s.replace(&format!("${}", i + 1), &p.value)
            });
        let sql = filled.as_str();
        // `SELECT 1 AS rows_N` gives N rows: SQL that the limit code understands.
        let limit = sql.contains("LIMIT");
        let short;
        let mut sql = sql;
        if let Some((_, n)) = sql.split_once("rows_") {
            let n: String = n.chars().take_while(|c| c.is_ascii_digit()).collect();
            short = format!("rows {n}");
            if sql.starts_with("SELECT count(*)") {
                assert!(!limit && !sql.contains(';'));
                sink.columns(&[])?;
                sink.rows(vec![vec![CellValue::Integer(n.parse().unwrap())]])?;
                return Ok(Fetched {
                    rows: 1,
                    truncated: false,
                });
            }
            sql = &short;
        }
        let (verb, n) = sql.split_once(' ').unwrap_or((sql, "0"));
        let n: u64 = n.parse().unwrap();
        sink.columns(&[RemoteColumn {
            name: "id".into(),
            remote_type: "int8".into(),
            logical_type: LogicalType::Integer,
        }])?;
        if verb == "block" {
            while !self.stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(cancel.load(Ordering::SeqCst));
            return Err(CoreError::Cancelled);
        }
        let keep = n.min(plan.room(0));
        sink.rows(
            (1..=keep)
                .map(|i| vec![CellValue::Integer(i as i64)])
                .collect(),
        )?;
        if verb == "fail" {
            self.closed = true;
            return Err(CoreError::Remote {
                message: "connection lost".into(),
                position: None,
            });
        }
        Ok(Fetched {
            rows: keep,
            truncated: keep < n,
        })
    }
    fn cancel_handle(&self) -> Box<dyn CancelHandle> {
        Box::new(FakeCancel(self.stop.clone()))
    }
    fn is_closed(&self) -> bool {
        self.closed
    }
}

pub(in crate::engine) struct Env {
    pub dir: tempfile::TempDir,
    pub engine: Arc<Engine>,
    pub connection: String,
    opened: Arc<AtomicUsize>,
}

fn settings(name: &str) -> ConnectionSettings {
    serde_json::from_value(serde_json::json!({
        "name": name, "kind": "postgres", "host": "h", "database": "d", "user": "u"
    }))
    .unwrap()
}

fn config(dir: &Path) -> EngineConfig {
    EngineConfig {
        workspace_path: dir.join("workspace.json"),
        temp_dir: dir.join("tmp"),
        scratch_root: dir.join("scratch"),
        extract_root: dir.join("extracts"),
        scratch_idle: Duration::ZERO,
        ..EngineConfig::default()
    }
}

pub(in crate::engine) fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryStore::default());
    let mut engine = Engine::with_secrets(config(dir.path()), Arc::new(NoEvents), store).unwrap();
    let opened = Arc::new(AtomicUsize::new(0));
    let n = opened.clone();
    engine.set_connector(Box::new(move |_, password| {
        if password.map(|p| p.expose()) != Some("secret") {
            return Err(CoreError::RemoteConnect("wrong password".into()));
        }
        n.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Fake {
            stop: Arc::default(),
            closed: false,
        }))
    }));
    let c = engine
        .add_connection(settings("pg"), Some(Secret::new("secret")))
        .unwrap();
    Env {
        dir,
        engine: Arc::new(engine),
        connection: c.id,
        opened,
    }
}

impl Env {
    fn request(&self, sql: &str, name: &str, console: &str) -> RemoteRun {
        RemoteRun {
            run_id: uuid::Uuid::now_v7().to_string(),
            connection_id: self.connection.clone(),
            sql: sql.into(),
            extract_name: name.into(),
            row_limit: Some(1000),
            owner: ExtractOwner::Console { id: console.into() },
            params: None,
        }
    }

    pub fn run(&self, sql: &str, name: &str, console: &str) -> Result<ExtractResult> {
        self.engine.run_remote(&self.request(sql, name, console))
    }

    pub fn count(&self, name: &str) -> String {
        let sql = format!("SELECT count(*) FROM {name}");
        let run = self.engine.run_sql(&sql, &SqlOptions::default());
        match run.results.first() {
            Some(StatementResult::Rows { result_id, .. }) => {
                let page = self.engine.fetch_result(*result_id, 0, 1).unwrap();
                page.data[0][0].clone().unwrap()
            }
            _ => run.error.unwrap().code,
        }
    }

    /// The names of all files in the extract directories.
    pub fn files(&self) -> Vec<String> {
        let mut out = Vec::new();
        for d in std::fs::read_dir(self.dir.path().join("extracts")).unwrap() {
            for f in std::fs::read_dir(d.unwrap().path()).unwrap() {
                out.push(f.unwrap().file_name().to_string_lossy().into_owned());
            }
        }
        out
    }
}

#[test]
fn a_run_makes_an_extract_and_the_next_run_replaces_it() {
    let e = env();
    let a = e.run("rows 5", "orders", "k1").unwrap();
    assert_eq!((a.rows, a.truncated), (5, false));
    assert_eq!(e.count("orders"), "5");
    let b = e.run("rows 2000", "Orders", "k1").unwrap();
    assert_eq!((b.rows, b.truncated), (1000, true));
    assert_eq!((b.source_id, b.table_id), (a.source_id.clone(), a.table_id));
    assert_eq!(e.count("orders"), "1000");
    assert_eq!(e.files(), [extract::file_name(&a.source_id, 2)]);
    // Both runs used the same session.
    assert_eq!(e.opened.load(Ordering::SeqCst), 1);

    // Another console cannot replace it, and a name of a source is not free.
    assert_eq!(
        e.run("rows 1", "orders", "k2").unwrap_err().code(),
        "INVALID_ARGUMENT"
    );
    assert!(e.run("rows 1", "__arm_x", "k1").is_err());
    e.run("rows 7", "other", "k2").unwrap();
    assert_eq!(
        (e.count("orders"), e.count("other")),
        ("1000".into(), "7".into())
    );

    let sources = e.engine.list_sources().unwrap();
    let p = sources[0]
        .extract
        .as_ref()
        .unwrap()
        .provenance
        .clone()
        .unwrap();
    assert_eq!(
        (p.connection_name.as_str(), p.sql.as_str()),
        ("pg", "rows 2000")
    );
    let text = std::fs::read_to_string(e.dir.path().join("workspace.json")).unwrap();
    assert!(!text.contains("secret") && !text.contains("rows 2000"));
}

#[test]
fn refresh_uses_the_sql_and_the_limit_again() {
    let e = env();
    let a = e.run("SELECT 1 AS rows_3000", "orders", "k1").unwrap();
    e.engine.rename_table(a.table_id, "renamed").unwrap();
    let r = e.engine.refresh_extract(&a.source_id, "r1", false).unwrap();
    assert_eq!(
        (r.rows, r.truncated, r.sql_name.as_str()),
        (1000, true, "renamed")
    );
    // "Extract all rows"
    let r = e.engine.refresh_extract(&a.source_id, "r2", true).unwrap();
    assert_eq!((r.rows, r.truncated), (3000, false));
    assert_eq!(e.count("renamed"), "3000");
    assert_eq!(e.files().len(), 1);
    assert_eq!(e.engine.count_remote_rows(&a.source_id, "c").unwrap(), 3000);
    // SQL that Tabellica does not understand: it does not guess.
    let x = e.run("rows 5", "x", "k1").unwrap();
    let r = e.engine.refresh_extract(&x.source_id, "r3", true);
    assert_eq!(r.unwrap_err().code(), "INVALID_ARGUMENT");
}

#[test]
fn an_error_or_a_cancel_keeps_the_old_extract() {
    let e = env();
    let a = e.run("rows 5", "orders", "k1").unwrap();
    assert_eq!(
        e.run("fail 3", "orders", "k1").unwrap_err().code(),
        "REMOTE_ERROR"
    );
    assert_eq!((e.count("orders"), e.files().len()), ("5".into(), 1));
    // The lost session is not used again.
    e.run("rows 6", "orders", "k1").unwrap();
    assert_eq!(e.opened.load(Ordering::SeqCst), 2);

    let req = e.request("block", "orders", "k1");
    let id = req.run_id.clone();
    let engine = e.engine.clone();
    let t = std::thread::spawn(move || engine.run_remote(&req));
    while lock(&e.engine.remote.runs)
        .get(&id)
        .is_none_or(|r| lock(&r.handle).is_none())
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    // Local work continues during a remote run.
    assert_eq!(e.count("orders"), "6");
    e.engine.cancel_remote(&id);
    assert!(matches!(t.join().unwrap(), Err(CoreError::Cancelled)));
    assert_eq!((e.count("orders"), e.files().len()), ("6".into(), 1));
    assert_eq!(e.engine.find_table("orders").unwrap(), a.table_id);
    assert!(lock(&e.engine.remote.runs).is_empty());
    e.engine.cancel_remote("unknown");
}

#[test]
fn an_extract_that_is_deleted_during_a_refresh_stays_deleted() {
    let e = env();
    let a = e.run("rows 5", "orders", "k1").unwrap();
    let (req, t) = (
        e.request("rows 9", "orders", "k1"),
        Target {
            id: a.source_id.clone(),
            name: "orders".into(),
            dir: e.engine.run(|i| i.extract_dir()).unwrap(),
            generation: 1,
        },
    );
    e.engine.remove_source(&a.source_id).unwrap();
    assert_eq!(
        e.engine.fetch_extract(&req, t, true).unwrap_err().code(),
        "NOT_FOUND"
    );
    assert!(e.files().is_empty());
}

#[test]
fn duplicate_rename_to_keep_and_cleanup() {
    let e = env();
    let a = e.run("rows 5", "orders", "k1").unwrap();
    let s = e.engine.duplicate_as_scratch(a.table_id).unwrap();
    assert_eq!(e.count(&s.sql_name), "5");
    let run = e.engine.run_sql(
        &format!("DELETE FROM {} WHERE id > 2", s.sql_name),
        &SqlOptions::default(),
    );
    assert!(run.error.is_none());
    assert_eq!(
        (e.count(&s.sql_name), e.count("orders")),
        ("2".into(), "5".into())
    );

    // A peek replaces the last peek of the same table, until the user keeps it.
    let peek = |sql: &str| {
        e.engine.run_remote(&RemoteRun {
            owner: ExtractOwner::Peek {
                connection_id: e.connection.clone(),
            },
            ..e.request(sql, "pg__t", "")
        })
    };
    let first = peek("rows 1").unwrap();
    assert_eq!(peek("rows 2").unwrap().source_id, first.source_id);
    e.engine
        .keep_extract(&first.source_id, "kept", "k9")
        .unwrap();
    assert_ne!(peek("rows 3").unwrap().source_id, first.source_id);
    assert_eq!(
        (e.count("kept"), e.count("pg__t")),
        ("2".into(), "3".into())
    );
    assert!(e.run("rows 4", "kept", "k9").is_ok());

    let dir = e.engine.run(|i| i.extract_dir()).unwrap();
    let orphan = dir.join(extract::file_name(&uuid::Uuid::now_v7().to_string(), 1));
    std::fs::write(&orphan, "x").unwrap();
    assert_eq!(e.engine.cleanup_extracts().unwrap(), 1);
    assert!(!orphan.exists());
    assert_eq!(e.files().len(), 3);
}

#[test]
fn sessions_follow_the_settings() {
    let e = env();
    let opened = || e.opened.load(Ordering::SeqCst);
    assert_eq!(
        e.engine.remote_schemas(&e.connection, false).unwrap().len(),
        1
    );
    e.engine.remote_schemas(&e.connection, false).unwrap();
    e.engine.remote_schemas(&e.connection, true).unwrap();
    assert_eq!(opened(), 1);
    e.engine.close_idle_sessions(Duration::from_secs(60));
    e.engine.remote_schemas(&e.connection, true).unwrap();
    assert_eq!(opened(), 1);
    e.engine.close_idle_sessions(Duration::ZERO);
    e.engine.remote_schemas(&e.connection, true).unwrap();
    assert_eq!(opened(), 2);

    // New settings or a new password: the next use opens a new session.
    let id = Some(e.connection.as_str());
    e.engine
        .update_connection(&e.connection, settings("pg2"), None)
        .unwrap();
    e.engine.remote_schemas(&e.connection, false).unwrap();
    assert_eq!(opened(), 3);
    assert_eq!(
        e.engine.test_connection(id, &settings("x"), None).unwrap(),
        "Fake 1"
    );
    let wrong = || Some(Secret::new("wrong"));
    assert!(e
        .engine
        .test_connection(id, &settings("x"), wrong())
        .is_err());
    assert!(e
        .engine
        .test_connection(None, &settings("x"), None)
        .is_err());
    e.engine
        .update_connection(&e.connection, settings("pg2"), wrong())
        .unwrap();
    assert!(e.engine.remote_schemas(&e.connection, false).is_err());

    // An extract stays when its connection is removed, but a refresh is not possible.
    e.engine
        .update_connection(&e.connection, settings("pg2"), Some(Secret::new("secret")))
        .unwrap();
    let a = e.run("rows 5", "orders", "k1").unwrap();
    e.engine.remove_connection(&e.connection).unwrap();
    assert_eq!(e.count("orders"), "5");
    let r = e.engine.refresh_extract(&a.source_id, "r", false);
    assert_eq!(r.unwrap_err().code(), "NOT_FOUND");
}

#[test]
#[ignore = "needs PostgreSQL"]
fn extracts_from_a_real_server() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryStore::default());
    let engine = Engine::with_secrets(config(dir.path()), Arc::new(NoEvents), store).unwrap();
    let env = |n: &str| std::env::var(n).unwrap();
    let mut s = settings("pg");
    s.host = "localhost".into();
    s.port = env("TABELLICA_TEST_PG_PORT").parse().unwrap();
    s.user = "postgres".into();
    s.database = "postgres".into();
    let password = Secret::new(env("TABELLICA_TEST_PG_PASSWORD"));
    let connection = engine.add_connection(s, Some(password)).unwrap().id;
    let engine = Arc::new(engine);
    let run = |sql: &str, limit| {
        engine.run_remote(&RemoteRun {
            run_id: "r".into(),
            connection_id: connection.clone(),
            sql: sql.into(),
            extract_name: "big".into(),
            row_limit: limit,
            owner: ExtractOwner::Console { id: "k".into() },
            params: None,
        })
    };
    let sql =
        "SELECT g AS id, g / 4.0 AS q, 'x' || g AS t FROM generate_series(1, 123456) g ORDER BY 1";
    let r = run(sql, Some(1000)).unwrap();
    assert_eq!((r.rows, r.truncated, r.limit_hint), (1000, true, true));
    let r = run(sql, None).unwrap();
    assert_eq!((r.rows, r.truncated, r.limit_hint), (123456, false, false));
    let q = "SELECT count(*), sum(id), sum(q), max(typeof(q)) FROM big";
    let local = engine.run_sql(q, &SqlOptions::default());
    let Some(StatementResult::Rows { result_id, .. }) = local.results.first() else {
        panic!("{:?}", local.error);
    };
    let sum = 123456i64 * 123457 / 2;
    assert_eq!(
        engine.result_values(*result_id, 0, 1).unwrap().1[0],
        [
            CellValue::Integer(123456),
            CellValue::Integer(sum),
            CellValue::Real(sum as f64 / 4.0),
            CellValue::Text("real".into())
        ]
    );

    let e2 = engine.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        e2.cancel_remote("r");
    });
    let started = Instant::now();
    assert!(matches!(
        run("SELECT pg_sleep(30)", None),
        Err(CoreError::Cancelled)
    ));
    assert!(started.elapsed() < Duration::from_secs(5));
    t.join().unwrap();
    assert_eq!(engine.list_sources().unwrap()[0].tables[0].sql_name, "big");
    assert!(run("SELECT 1 AS a", None).is_ok());

    // "Count rows" and "Extract all rows" remove the LIMIT of a peek.
    let r = run(
        "SELECT * FROM generate_series(1, 2500) g LIMIT 1000;",
        Some(1000),
    )
    .unwrap();
    assert_eq!((r.rows, r.truncated), (1000, true));
    assert_eq!(engine.count_remote_rows(&r.source_id, "c").unwrap(), 2500);
    let r = engine.refresh_extract(&r.source_id, "r", true).unwrap();
    assert_eq!((r.rows, r.truncated), (2500, false));
}
