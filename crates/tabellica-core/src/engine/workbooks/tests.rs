//! Workbooks with the remote session in memory of `engine::remote::tests`.

use super::*;
use crate::engine::remote::tests::{env, Env};

const JOB: &str = "\
-- tabellica workbook 1
-- @param n integer = 3
-- @param month text = 2026-11
-- @param d date = 2026-11-01

-- @cell pg -> orders
SELECT 1 AS rows_:n;

-- @cell local -> doubled
SELECT id * 2 AS x, :d AS d FROM orders WHERE id < 100;

-- @cell local -> report
SELECT count(*) AS n, sum(x) AS total, max(d) AS d FROM doubled -- the end

-- @output report -> out/report_{:month}.csv
-- @output orders -> orders.tsv
";

struct Wb {
    e: Env,
    id: String,
}

fn wb(text: &str) -> Wb {
    let e = env();
    let path = e.dir.path().join("job.tabsql");
    std::fs::write(&path, text).unwrap();
    let id = e.engine.add_workbook(&path, false).unwrap();
    e.engine.open_workbook(&id).unwrap();
    Wb { e, id }
}

impl Wb {
    fn view(&self) -> WorkbookView {
        self.e.engine.workbook(&self.id).unwrap()
    }
    fn run(&self, what: WorkbookRun) -> WorkbookView {
        self.e.engine.run_workbook(&self.id, what).unwrap()
    }
    fn edit(&self, op: WorkbookEdit) -> WorkbookView {
        self.e.engine.edit_workbook(&self.id, op).unwrap()
    }
    fn set(&self, name: &str, value: &str) -> WorkbookView {
        self.edit(WorkbookEdit::SetValue {
            name: name.into(),
            value: value.into(),
        })
    }
    fn set_sql(&self, index: usize, sql: &str) -> WorkbookView {
        self.edit(WorkbookEdit::SetSql {
            cell: self.view().cells[index].id,
            sql: sql.into(),
        })
    }
    fn file(&self) -> PathBuf {
        self.e.dir.path().join("job.tabsql")
    }
    fn read(&self, name: &str) -> String {
        let text = std::fs::read_to_string(self.e.dir.path().join(name)).unwrap();
        text.trim_start_matches('\u{feff}').replace("\r\n", "|")
    }
}

/// `3` (rows), `e:<message>`, `-` (waiting), with `*` for a stale cell.
fn states(v: &WorkbookView) -> Vec<String> {
    let state = |c: &WorkbookCell| match &c.status {
        CellStatus::Waiting => "-".to_string(),
        CellStatus::Running { .. } => "running".into(),
        CellStatus::Done { rows, .. } => format!("{rows}{}", if c.stale { "*" } else { "" }),
        CellStatus::Error { error } => format!("e:{}", error.message),
    };
    v.cells.iter().map(state).collect()
}

#[test]
fn run_all_makes_extracts_results_and_files() {
    let w = wb(JOB);
    let v = w.run(WorkbookRun::All);
    assert_eq!(states(&v), ["3", "3", "1", "1", "3"]);
    assert!(v.running.is_none());
    assert_eq!(
        w.read("out/report_2026-11.csv"),
        "n,total,d|3,12,2026-11-01|"
    );
    assert_eq!(w.read("orders.tsv"), "id|1|2|3|");
    let file = v.cells[3].last_file.clone().unwrap();
    assert!(file.ends_with("report_2026-11.csv"), "{file}");
    let r = v.cells[2].result.as_ref().unwrap();
    let page = w.e.engine.fetch_result(r.result_id, 0, 10).unwrap();
    assert_eq!(page.data[1][0].as_deref(), Some("12"));

    // Again with other values. The old results are gone.
    w.set("n", "5");
    w.set("month", "2026-12");
    let v2 = w.run(WorkbookRun::All);
    assert_eq!(states(&v2), ["5", "5", "1", "1", "5"]);
    assert_eq!(
        w.read("out/report_2026-12.csv"),
        "n,total,d|5,30,2026-11-01|"
    );
    assert!(w.e.engine.fetch_result(r.result_id, 0, 10).is_err());

    // Extracts are in the workspace. Results are only in the workbook.
    assert_eq!(w.e.count("orders"), "5");
    assert_eq!(w.e.count("report"), "SQL_ERROR");
    let id = v2.cells[2].result.as_ref().unwrap().result_id;
    w.e.engine.close_workbook(&w.id, false).unwrap();
    assert!(w.e.engine.fetch_result(id, 0, 10).is_err());
}

#[test]
fn a_refresh_uses_the_values_of_the_last_run() {
    let w = wb(JOB);
    w.run(WorkbookRun::All);
    let s = &w.e.engine.list_sources().unwrap()[0];
    let x = s.extract.as_ref().unwrap();
    let p = x.provenance.as_ref().unwrap();
    assert_eq!(p.sql, "SELECT 1 AS rows_:n;");
    assert_eq!(p.params.as_ref().unwrap()[0].value, "3");
    assert_eq!(x.owner, Some(ExtractOwner::Workbook { id: w.id.clone() }));
    w.set("n", "9");
    let r = w.e.engine.refresh_extract(&s.id, "r", false).unwrap();
    assert_eq!(r.rows, 3);
    // "Count rows" and "Extract all rows" need SQL that the parser understands.
    w.set_sql(0, "SELECT 1 AS rows_7 FROM t WHERE a = :n LIMIT :n");
    w.run(WorkbookRun::All);
    assert_eq!(w.e.engine.count_remote_rows(&s.id, "c").unwrap(), 7);
    let r = w.e.engine.refresh_extract(&s.id, "r", true).unwrap();
    assert_eq!((r.rows, r.truncated), (7, false));
}

#[test]
fn a_run_stops_at_the_first_error() {
    let w = wb(JOB);
    w.set_sql(1, "SELECT nope FROM orders");
    let v = w.run(WorkbookRun::All);
    let s = states(&v);
    assert_eq!(s[0], "3");
    assert!(s[1].contains("nope"), "{s:?}");
    assert_eq!(s[2..], ["-", "-", "-"]);
    assert!(!w.e.dir.path().join("out").exists());

    // A failed cell keeps its old extract.
    w.set_sql(1, "SELECT id AS x, 1 AS d FROM orders");
    assert_eq!(states(&w.run(WorkbookRun::All))[2], "1");
    w.set_sql(0, "fail 2");
    assert!(states(&w.run(WorkbookRun::All))[0].contains("connection lost"));
    assert_eq!(w.e.count("orders"), "3");
}

#[test]
fn finds_errors_before_the_first_cell() {
    let check = |from: &str, to: &str, cell: usize, message: &str| {
        let w = wb(&JOB.replace(from, to));
        let s = states(&w.run(WorkbookRun::All));
        assert!(s[cell].contains(message), "{to}: {s:?}");
        assert!(s[0] == "-" || cell == 0);
        assert!(w.e.engine.list_sources().unwrap().is_empty(), "{to}");
    };
    check(":d AS d", ":x AS d", 1, ":x is not declared");
    check("= 2026-11-01", "= 2026-11-31", 1, "is not a date");
    check(
        "cell pg",
        "cell other",
        0,
        "no connection with the name 'other'",
    );
    check("local -> report", "local -> Doubled", 2, "two cells");
    check("output report", "output other", 3, "'other'");
    check("{:month}", "{:year}", 3, ":year is not declared");
    check("= 2026-11\n", "= ../11\n", 3, "file name");
    check("id * 2 AS x", "?1 AS x", 1, ":name");

    let w = wb(&JOB.replace("@output orders", "@output orders ->"));
    let r = w.e.engine.run_workbook(&w.id, WorkbookRun::All);
    assert!(r.is_ok(), "only a strange path");
    let w = wb(&JOB.replace("orders.tsv", "orders.txt"));
    let r = w.e.engine.run_workbook(&w.id, WorkbookRun::All);
    assert!(r.unwrap_err().to_string().starts_with("line 16:"));
}

#[test]
fn names_belong_to_one_owner() {
    let w = wb(JOB);
    let csv = w.e.dir.path().join("report.csv");
    std::fs::write(&csv, "a\n1\n").unwrap();
    w.e.engine.add_sources(&[csv]).unwrap();
    let s = states(&w.run(WorkbookRun::All));
    assert!(s[2].contains("'report' is already used"), "{s:?}");

    let w = wb(JOB);
    w.e.run("rows 1", "orders", "console").unwrap();
    let s = states(&w.run(WorkbookRun::All));
    assert!(s[0].contains("'orders' is already used"), "{s:?}");
    assert_eq!(w.e.count("orders"), "1");
}

#[test]
fn a_local_cell_is_one_query() {
    let w = wb(JOB);
    let cell = w.view().cells[1].id;
    w.run(WorkbookRun::All);
    for (sql, message) in [
        ("SELECT 1; SELECT 2", "only one statement"),
        ("-- nothing", "one query"),
        ("DELETE FROM orders", "not allowed"),
        ("SELECT * FROM doubled", "above this cell"),
        ("SELECT * FROM report", "above this cell"),
        ("SELECT * FROM __arm_res_1", "not allowed"),
    ] {
        w.set_sql(1, sql);
        let s = states(&w.run(WorkbookRun::Cell { cell }));
        assert!(
            s[1].starts_with("e:") && s[1].contains(message),
            "{sql}: {s:?}"
        );
    }
    w.set_sql(1, "SELECT 1 AS x, 2 AS x, date(:d, '+1 day') AS d; -- ok\n");
    w.run(WorkbookRun::Cell { cell });
    w.set_sql(2, "SELECT x, x_2, d FROM doubled WHERE d = '2026-11-02'");
    let cell = w.view().cells[2].id;
    assert_eq!(states(&w.run(WorkbookRun::Cell { cell }))[2], "1");
}

#[test]
fn stale_cells() {
    let w = wb(JOB);
    w.run(WorkbookRun::All);
    // Only the cells that use the parameter, until a cell runs.
    assert_eq!(states(&w.set("month", "x")), ["3", "3", "1", "1*", "3"]);
    assert_eq!(
        states(&w.set("month", "2026-11")),
        ["3", "3", "1", "1", "3"]
    );
    assert_eq!(
        states(&w.set("d", "2026-11-02")),
        ["3", "3*", "1", "1", "3"]
    );

    let cell = w.view().cells[1].id;
    let v = w.run(WorkbookRun::Cell { cell });
    assert_eq!(states(&v), ["3", "3", "1*", "1*", "3*"]);
    std::fs::remove_file(w.e.dir.path().join("orders.tsv")).unwrap();
    let source = |w: &Wb| w.e.engine.list_sources().unwrap()[0].path.clone();
    let before = source(&w);
    let v = w.run(WorkbookRun::Stale);
    assert_eq!(states(&v), ["3", "3", "1", "1", "3"]);
    assert_eq!(source(&w), before, "the remote cell did not run again");
    assert!(w.read("out/report_2026-11.csv").contains("2026-11-02"));

    // A remote cell below another cell does not read it.
    let id = |i: usize| w.view().cells[i].id;
    w.edit(WorkbookEdit::InsertCell {
        before: Some(id(1)),
        spec: CellSpec::Remote {
            connection: "pg".into(),
            target: "more".into(),
            limit: Some(2),
        },
        sql: "SELECT 1 AS rows_4".into(),
    });
    let v = w.run(WorkbookRun::Cell { cell: id(1) });
    assert_eq!(states(&v), ["3", "2", "3*", "1*", "1*", "3*"]);
    assert!(matches!(
        v.cells[1].status,
        CellStatus::Done {
            truncated: true,
            ..
        }
    ));
    let v = w.run(WorkbookRun::Cell { cell: id(0) });
    assert_eq!(states(&v)[..3], ["3", "2", "3*"]);
    // Nothing to do after a complete run.
    w.run(WorkbookRun::Stale);
    assert!(w.view().cells.iter().all(|c| !c.stale));
}

#[test]
fn edits_keep_the_state_of_the_cells() {
    let w = wb(JOB);
    let v = w.run(WorkbookRun::All);
    let ids: Vec<u32> = v.cells.iter().map(|c| c.id).collect();
    let now = |v: &WorkbookView| v.cells.iter().map(|c| c.id).collect::<Vec<_>>();
    let v = w.edit(WorkbookEdit::MoveCell {
        cell: ids[4],
        to: 1,
    });
    assert_eq!(now(&v), [ids[0], ids[4], ids[1], ids[2], ids[3]]);
    let v = w.edit(WorkbookEdit::SetCell {
        cell: ids[1],
        spec: CellSpec::Local {
            target: "twice".into(),
        },
    });
    assert_eq!(now(&v)[2], ids[1]);
    assert!(v.cells[2].stale && v.cells[2].result.is_some());
    let gone = v.cells[2].result.as_ref().unwrap().result_id;
    let v = w.edit(WorkbookEdit::RemoveCell { cell: ids[1] });
    assert_eq!(now(&v), [ids[0], ids[4], ids[2], ids[3]]);
    w.e.engine.autosave_workbooks().unwrap();
    assert!(w.e.engine.fetch_result(gone, 0, 1).is_err());
    assert!(w
        .e
        .engine
        .edit_workbook(&w.id, WorkbookEdit::RemoveCell { cell: ids[1] })
        .is_err());
}

#[test]
fn saves_and_reloads_the_file() {
    let w = wb(&JOB.replace('\n', "\r\n"));
    let e = &w.e.engine;
    assert!(!w.view().dirty);
    assert!(w.set("n", "4").dirty);
    e.autosave_workbooks().unwrap();
    assert!(!w.view().dirty);
    let text = std::fs::read_to_string(w.file()).unwrap();
    assert_eq!(text, JOB.replace("= 3\n", "= 4\n").replace('\n', "\r\n"));

    // Another program changes the file.
    w.run(WorkbookRun::All);
    let ids: Vec<u32> = w.view().cells.iter().map(|c| c.id).collect();
    std::fs::write(w.file(), text.replace("2026-11-01", "2026-11-09")).unwrap();
    e.check_external_changes().unwrap();
    let v = w.view();
    assert_eq!(v.params[2].value, "2026-11-09");
    assert_eq!(ids, v.cells.iter().map(|c| c.id).collect::<Vec<_>>());
    assert_eq!(states(&v), ["4", "4*", "1", "1", "4"]);

    // Both changed: the user decides.
    w.set("n", "5");
    std::fs::write(w.file(), &text).unwrap();
    e.check_external_changes().unwrap();
    assert!(w.view().conflict);
    assert_eq!(e.flush_workbooks(), std::slice::from_ref(&w.id));
    assert_eq!(std::fs::read_to_string(w.file()).unwrap(), text);
    assert_eq!(
        e.close_workbook(&w.id, false).unwrap_err().code(),
        "EXTERNAL_MODIFICATION"
    );
    let v = e.resolve_workbook(&w.id, true).unwrap();
    assert!(!v.conflict && !v.dirty);
    assert!(std::fs::read_to_string(w.file())
        .unwrap()
        .contains("= 5\r\n"));

    // The save finds a change that the file monitoring did not report yet.
    w.set("n", "6");
    std::fs::write(w.file(), &text).unwrap();
    assert!(!e.flush_workbooks().is_empty());
    let v = e.resolve_workbook(&w.id, false).unwrap();
    assert_eq!((v.params[0].value.as_str(), v.dirty), ("4", false));

    // The user typed in an old text.
    let old = v.version;
    std::fs::write(w.file(), format!("{text}-- x\r\n")).unwrap();
    e.check_external_changes().unwrap();
    let v = w.edit(WorkbookEdit::SetText {
        text: "-- tabellica workbook 1\n".into(),
        base_version: old,
    });
    assert!(v.conflict && v.cells.is_empty());
    e.close_workbook(&w.id, true).unwrap();
    assert!(std::fs::read_to_string(w.file())
        .unwrap()
        .ends_with("-- x\r\n"));
}

#[test]
fn registers_creates_and_removes_workbooks() {
    let e = env();
    let path = e.dir.path().join("new.tabsql");
    assert!(e.engine.add_workbook(&path, false).is_err());
    let id = e.engine.add_workbook(&path, true).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        workbook::new_text()
    );
    assert_eq!(e.engine.add_workbook(&path, false).unwrap(), id);
    assert!(e.engine.add_workbook(&path, true).is_err());
    let txt = e.dir.path().join("a.sql");
    assert!(e.engine.add_workbook(&txt, true).is_err());
    let list = e.engine.list_workbooks().unwrap();
    assert_eq!((list.len(), list[0].file_name.as_str()), (1, "new.tabsql"));

    for delete in [false, true] {
        let w = wb(JOB);
        w.run(WorkbookRun::All);
        w.e.engine.remove_workbook(&w.id, delete).unwrap();
        assert!(w.e.engine.list_workbooks().unwrap().is_empty());
        assert!(w.file().exists());
        let sources = w.e.engine.list_sources().unwrap();
        assert_eq!(sources.len(), usize::from(!delete));
        assert_eq!(w.e.files().len(), usize::from(!delete));
        if let Some(s) = sources.first() {
            assert_eq!(s.extract.as_ref().unwrap().owner, None);
            w.e.engine.refresh_extract(&s.id, "r", false).unwrap();
        }
    }
}

#[test]
fn adds_a_console_query() {
    let w = wb(JOB);
    let e = &w.e.engine;
    let x = w.e.run("rows 2", "items_tmp", "console").unwrap();
    let sql = "SELECT * FROM items WHERE d >= '2026-11-01' AND m = '2026-11' AND n = 3";
    let found = e.workbook_literals(&w.id, sql).unwrap();
    let texts: Vec<String> = found
        .iter()
        .map(|l| format!("{} {}", l.text, l.param))
        .collect();
    assert_eq!(texts, ["'2026-11-01' d", "'2026-11' month", "3 n"]);
    let mut req = AddToWorkbook {
        workbook_id: w.id.clone(),
        before: Some(w.view().cells[1].id),
        connection_id: w.e.connection.clone(),
        sql: sql.into(),
        name: "orders".into(),
        literals: found[..2].to_vec(),
        source_id: Some(x.source_id.clone()),
    };
    assert!(e.add_to_workbook(&req).is_err());
    assert_eq!(w.e.count("items_tmp"), "2", "nothing changed");
    req.name = "items".into();
    let v = e.add_to_workbook(&req).unwrap();
    assert_eq!(
        v.cells[1].sql,
        "SELECT * FROM items WHERE d >= :d AND m = :month AND n = 3"
    );
    assert_eq!((v.cells.len(), w.e.count("items").as_str()), (6, "2"));
    let s = &e.list_sources().unwrap()[0];
    assert_eq!(
        s.extract.as_ref().unwrap().owner,
        Some(ExtractOwner::Workbook { id: w.id.clone() })
    );
}

#[test]
fn stop_ends_the_current_cell() {
    let long =
        "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r) SELECT sum(n) FROM r";
    for (index, sql) in [(0, "block 0"), (1, long)] {
        let w = wb(JOB);
        w.set_sql(index, sql);
        let engine = w.e.engine.clone();
        let id = w.id.clone();
        let t = std::thread::spawn(move || engine.run_workbook(&id, WorkbookRun::All).unwrap());
        let running = |v: WorkbookView| states(&v)[index] == "running";
        while !running(w.view()) {
            assert!(!t.is_finished(), "{:?}", states(&w.view()));
            std::thread::sleep(Duration::from_millis(5));
        }
        // The workbook is usable during the run.
        assert!(w.e.engine.run_workbook(&w.id, WorkbookRun::All).is_err());
        assert!(w.e.engine.close_workbook(&w.id, true).is_err());
        assert_eq!(w.view().running.unwrap().current, index as u32 + 1);
        w.set("month", "later");
        let started = Instant::now();
        w.e.engine.stop_workbook(&w.id);
        let v = t.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(v.running.is_none());
        assert_eq!(states(&v)[index..], vec!["-"; 5 - index]);
        // And it runs again.
        w.set_sql(index, "SELECT 1 AS rows_1, 1 AS x, 1 AS d");
        assert_eq!(states(&w.run(WorkbookRun::All))[4].len(), 1);
    }
}

#[test]
fn a_new_extract_name_changes_the_workbook() {
    let w = wb(JOB);
    let e = &w.e.engine;
    w.run(WorkbookRun::All);
    // Also when the workbook is closed.
    e.close_workbook(&w.id, false).unwrap();
    let table = e.list_sources().unwrap()[0].tables[0].id;
    e.rename_table(table, "sales").unwrap();
    assert!(e.flush_workbooks().is_empty());
    let text = std::fs::read_to_string(w.file()).unwrap();
    assert_eq!(text, JOB.replace("pg -> orders", "pg -> sales"));
    let cell = w.view().cells[0].id;
    w.run(WorkbookRun::Cell { cell });
    assert_eq!(e.list_sources().unwrap().len(), 1);
}
