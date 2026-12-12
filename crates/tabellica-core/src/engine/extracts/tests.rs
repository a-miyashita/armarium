use super::*;
use crate::engine::{Engine, EngineConfig, NoEvents};
use crate::extract::{ExtractWriter, RemoteColumn};
use crate::sql::{SqlOptions, SqlRun};
use std::sync::Arc;

struct Env {
    dir: tempfile::TempDir,
    engine: Engine,
}

fn open(dir: &Path) -> Engine {
    let cfg = EngineConfig {
        workspace_path: dir.join("workspace.json"),
        temp_dir: dir.join("tmp"),
        scratch_root: dir.join("scratch"),
        ..EngineConfig::default()
    };
    Engine::new(cfg, Arc::new(NoEvents)).unwrap()
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let engine = open(dir.path());
    Env { dir, engine }
}

fn owner() -> ExtractOwner {
    ExtractOwner::Console { id: "k1".into() }
}

impl Env {
    /// Writes and registers an extract with the columns `id` and `total` and the rows 1 to `rows`.
    fn put(&self, name: &str, rows: i64, truncated: bool) -> TableId {
        let columns = [
            ("id", "int4", LogicalType::Integer),
            ("total", "numeric", LogicalType::Real),
        ]
        .map(|(n, t, l)| RemoteColumn {
            name: n.into(),
            remote_type: t.into(),
            logical_type: l,
        });
        self.engine
            .run(|i| {
                let old = i.ws.replaceable_extract(name, &owner())?.cloned();
                let id = match &old {
                    Some(s) => s.id.clone(),
                    None => uuid::Uuid::now_v7().to_string(),
                };
                let after = old.and_then(|s| extract::generation(&s.path_buf()));
                let dir = self.dir.path().join("extracts");
                let mut w = ExtractWriter::create(&dir, &id, after.unwrap_or(0), name, &columns)?;
                w.write(
                    (1..=rows)
                        .map(|n| vec![CellValue::Integer(n), CellValue::Real(n as f64 + 0.5)])
                        .collect(),
                )?;
                let f = w.finish(&Provenance {
                    connection_id: "c".into(),
                    connection_name: "pg-prod".into(),
                    sql: "SELECT …".into(),
                    row_limit: None,
                    fetched_at: "2026-12-07T00:00:00Z".into(),
                    rows: rows as u64,
                    truncated,
                    params: None,
                })?;
                let old = i.ws.put_extract(&id, f.path(), name, owner())?;
                i.ws.save()?;
                f.keep();
                i.sync_tables();
                if let Some(old) = old {
                    i.delete_extract_file(&old);
                }
                i.find_table(name)
            })
            .unwrap()
    }

    fn sql(&self, text: &str) -> SqlRun {
        self.engine.run_sql(text, &SqlOptions::default())
    }

    /// The values of the last result, and the truncated extracts.
    fn query(&self, text: &str) -> (Vec<Vec<CellValue>>, Vec<String>) {
        let run = self.sql(text);
        assert!(run.error.is_none(), "{text}: {:?}", run.error);
        match run.results.last().unwrap() {
            StatementResult::Rows {
                result_id,
                truncated_extracts,
                ..
            } => (
                self.engine.result_values(*result_id, 0, 100).unwrap().1,
                truncated_extracts.clone(),
            ),
            r => panic!("{r:?}"),
        }
    }

    fn one(&self, text: &str) -> CellValue {
        self.query(text).0[0][0].clone()
    }

    fn files(&self) -> usize {
        std::fs::read_dir(self.dir.path().join("extracts"))
            .unwrap()
            .count()
    }
}

#[test]
fn local_sql_reads_extracts_and_files() {
    let e = env();
    e.put("orders", 3, false);
    e.put("cut", 2, true);
    let p = e.dir.path().join("names.csv");
    std::fs::write(&p, "id,name\n1,a\n2,b\n").unwrap();
    e.engine.add_sources(&[p]).unwrap();

    let (rows, cut) =
        e.query("SELECT name, total FROM orders JOIN names USING (id) ORDER BY id DESC");
    assert_eq!(rows[0], [CellValue::Text("b".into()), CellValue::Real(2.5)]);
    assert!(cut.is_empty());
    // Only the extracts that the statement reads count.
    assert_eq!(e.query("SELECT 'cut' FROM orders").1, Vec::<String>::new());
    assert_eq!(e.query("SELECT count(*) FROM CUT, orders").1, ["cut"]);
    // A DML statement on a file can read an extract.
    let run = e.sql("UPDATE names SET name = (SELECT total FROM orders o WHERE o.id = names.id)");
    assert!(run.error.is_none(), "{:?}", run.error);
    assert_eq!(
        e.one("SELECT name FROM names"),
        CellValue::Text("1.5".into())
    );
    assert!(e.sql("SELECT * FROM main.orders").error.is_some());
    assert!(e.sql("SELECT * FROM nothing").error.is_some());
}

#[test]
fn extracts_are_read_only() {
    let e = env();
    let t = e.put("orders", 3, false);
    for sql in ["DELETE FROM orders", "UPDATE orders SET id = 1"] {
        let err = e.sql(sql).error.unwrap();
        assert_eq!(err.code, "SQL_FORBIDDEN");
        assert!(
            err.message.contains("Duplicate as scratch"),
            "{}",
            err.message
        );
    }
    let meta = e.engine.open_table(t).unwrap();
    assert!(meta.read_only && meta.extract.is_some());
    let code = |r: Result<()>| assert_eq!(r.unwrap_err().code(), "READ_ONLY");
    let edit = EditOp::DeleteRows { rids: vec![1] };
    let out = e.dir.path().join("x.csv");
    code(e.engine.apply_edit(t, edit).map(|_| ()));
    code(e.engine.save_table(t, true).map(|_| ()));
    code(e.engine.save_table_as(t, &out, None).map(|_| ()));
    code(e.engine.diff_table(t, 5).map(|_| ()));
    let options = ReadOptions::default();
    code(e.engine.set_read_options(t, options).map(|_| ()));
    assert_eq!(e.one("SELECT count(*) FROM orders"), CellValue::Integer(3));
}

#[test]
fn grid_views_and_export_read_the_file() {
    let e = env();
    let t = e.put("orders", 2500, false);
    let page = e.engine.fetch_rows(t, None, 2400, 200).unwrap();
    assert_eq!((page.total, page.rids.len()), (2500, 100));
    assert_eq!(page.row_numbers[0], 2401);
    assert_eq!(page.data[1][0].as_deref(), Some("2401.5"));
    assert_eq!(
        e.engine.table_values(t, 1, 1).unwrap().1[0][0],
        CellValue::Integer(2)
    );

    let spec = ViewSpec {
        sort: vec![SortKey {
            column: "id".into(),
            direction: SortDirection::Desc,
        }],
        filters: vec![FilterCond {
            column: Some("id".into()),
            op: FilterOp::Less,
            value: Some("11".into()),
        }],
    };
    let (v, total) = e.engine.create_view(t, spec).unwrap();
    assert_eq!(total, 10);
    let page = e.engine.fetch_rows(t, Some(v), 0, 3).unwrap();
    assert_eq!(page.row_numbers, [10, 9, 8]);

    let out = e.dir.path().join("out.csv");
    let format = ExportFormat::for_path(&out);
    e.engine.export_table(t, &out, format).unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    assert_eq!(text.lines().count(), 2501);
    assert_eq!(text.lines().nth(1), Some("1,1.5"));

    // A refresh: the open view and the open grid read the new file. The old file is gone.
    assert_eq!(e.put("orders", 5, false), t);
    assert_eq!(e.engine.fetch_rows(t, Some(v), 0, 3).unwrap().total, 5);
    assert_eq!(e.engine.fetch_rows(t, None, 0, 100).unwrap().rids.len(), 5);
    assert_eq!(e.files(), 1);
}

#[test]
fn attaches_more_than_ten_extracts_on_demand() {
    let e = env();
    for i in 0..12 {
        e.put(&format!("x{i}"), i + 1, false);
    }
    // One run can use all extracts, because each statement attaches its own.
    let text: Vec<String> = (0..12)
        .map(|i| format!("SELECT count(*) FROM x{i};"))
        .collect();
    let run = e.sql(&text.concat());
    assert!(run.error.is_none(), "{:?}", run.error);
    assert_eq!(run.results.len(), 12);

    let sum = |from: usize, n: usize| {
        let parts: Vec<String> = (from..from + n)
            .map(|i| format!("(SELECT count(*) FROM x{i})"))
            .collect();
        format!("SELECT {}", parts.join(" + "))
    };
    // The attached files of the run before are in the way: 0 and 1 are not attached, 2 to 9 are.
    assert_eq!(e.one(&sum(0, 10)), CellValue::Integer((1..=10).sum()));
    assert_eq!(e.one(&sum(2, 10)), CellValue::Integer((3..=12).sum()));
    let err = e.sql(&sum(0, 11)).error.unwrap();
    assert!(
        err.message.contains("at most 10 extracts"),
        "{}",
        err.message
    );
    assert_eq!(e.one(&sum(0, 1)), CellValue::Integer(1));
}

#[test]
fn another_process_refreshes_renames_and_deletes() {
    let gui = env();
    let t = gui.put("orders", 3, false);
    let mcp = Env {
        engine: open(gui.dir.path()),
        dir: tempfile::tempdir().unwrap(),
    };
    let count = |e: &Env, n: &str| e.one(&format!("SELECT count(*) FROM {n}"));
    assert_eq!(count(&mcp, "orders"), CellValue::Integer(3));

    // `mcp` still has the old file attached. The refresh works, also on Windows.
    gui.put("orders", 44, false);
    assert_eq!(count(&gui, "orders"), CellValue::Integer(44));
    mcp.engine.check_external_changes().unwrap();
    assert_eq!(count(&mcp, "orders"), CellValue::Integer(44));

    gui.engine.rename_table(t, "orders_2026").unwrap();
    assert_eq!(count(&gui, "orders_2026"), CellValue::Integer(44));
    assert_eq!(
        gui.engine.fetch_rows(t, None, 0, 10).unwrap().rids.len(),
        10
    );
    mcp.engine.check_external_changes().unwrap();
    assert_eq!(count(&mcp, "orders_2026"), CellValue::Integer(44));
    assert!(mcp.sql("SELECT * FROM orders").error.is_some());

    let sid = gui.engine.table_info(t).unwrap().source_id;
    gui.engine.remove_source(&sid).unwrap();
    mcp.engine.check_external_changes().unwrap();
    assert!(mcp.engine.list_sources().unwrap().is_empty());
    assert!(mcp.sql("SELECT * FROM orders_2026").error.is_some());
}

#[test]
fn a_missing_file_gives_an_error_and_names_are_shared() {
    let e = env();
    let t = e.put("orders", 1, false);
    let csv = e.dir.path().join("orders.csv");
    std::fs::write(&csv, "a\n1\n").unwrap();
    e.engine.add_sources(&[csv]).unwrap();
    assert!(e.engine.find_table("orders_2").is_ok());
    e.engine
        .run(|i| {
            let other = ExtractOwner::Console { id: "k2".into() };
            assert!(i.ws.replaceable_extract("ORDERS", &owner())?.is_some());
            assert!(i.ws.replaceable_extract("orders", &other).is_err());
            assert!(i.ws.replaceable_extract("orders_2", &owner()).is_err());
            assert!(i.ws.replaceable_extract("free", &owner())?.is_none());
            Ok(())
        })
        .unwrap();

    let path = e.engine.list_sources().unwrap()[0].path.clone();
    let Env { dir, engine } = e;
    drop(engine);
    std::fs::remove_file(path).unwrap();
    let engine = open(dir.path());
    let info = engine.table_info(t).unwrap();
    assert!(matches!(info.load, LoadState::Error { ref code, .. } if code == "FILE_NOT_FOUND"));
    let run = engine.run_sql("SELECT * FROM orders", &SqlOptions::default());
    assert_eq!(run.error.unwrap().code, "FILE_NOT_FOUND");
}
