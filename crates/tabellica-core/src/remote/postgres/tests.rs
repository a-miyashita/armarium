//! Tests with a real server. Run them with `scripts/test-postgres.sh` (start, then test).

use super::*;
use crate::model::{ConnectionKind, LogicalType};
use crate::remote::limit::plan;
use std::sync::Arc;
use std::time::Instant;

fn env(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} is not set: use scripts/test-postgres.sh"))
}

fn settings() -> ConnectionSettings {
    ConnectionSettings {
        name: "test".into(),
        kind: ConnectionKind::Postgres,
        host: "localhost".into(),
        port: env("TABELLICA_TEST_PG_PORT").parse().unwrap(),
        database: "postgres".into(),
        user: "postgres".into(),
        tls_mode: TlsMode::Prefer,
        ca_file: None,
        time_zone: Some("Asia/Tokyo".into()),
        row_limit: 1000,
    }
}

fn password() -> Secret {
    Secret::new(env("TABELLICA_TEST_PG_PASSWORD"))
}

fn connect(s: &ConnectionSettings) -> Result<PgSession> {
    PgSession::connect(s, Some(&password()))
}

/// A connection that can write, to prepare test data. Each test uses its own schema.
fn setup(sql: &str) {
    let s = settings();
    let mut c = ::postgres::Config::new()
        .host(&s.host)
        .port(s.port)
        .user(&s.user)
        .password(password().expose())
        .dbname(&s.database)
        .connect(::postgres::NoTls)
        .unwrap();
    c.batch_execute(sql).unwrap();
}

#[derive(Default)]
struct Collect {
    columns: Vec<RemoteColumn>,
    rows: Vec<Vec<CellValue>>,
    batches: usize,
}

impl RowSink for Collect {
    fn columns(&mut self, columns: &[RemoteColumn]) -> Result<()> {
        self.columns = columns.to_vec();
        Ok(())
    }
    fn rows(&mut self, batch: Vec<Vec<CellValue>>) -> Result<()> {
        self.batches += 1;
        self.rows.extend(batch);
        Ok(())
    }
}

fn run(s: &mut PgSession, sql: &str, default: Option<u64>) -> Result<(Collect, Fetched)> {
    let mut out = Collect::default();
    let f = s.query(
        sql,
        &[],
        plan(sql, default),
        &AtomicBool::new(false),
        &mut out,
    )?;
    assert_eq!(f.rows, out.rows.len() as u64);
    Ok((out, f))
}

#[test]
#[ignore = "needs PostgreSQL"]
fn tls_modes() {
    let encrypted = |s: &mut PgSession| {
        let sql = "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()";
        run(s, sql, None).unwrap().0.rows[0][0] == CellValue::Integer(1)
    };
    let with = |mode, host: &str, ca: Option<String>| {
        connect(&ConnectionSettings {
            tls_mode: mode,
            host: host.into(),
            ca_file: ca,
            ..settings()
        })
    };
    let ca = || Some(env("TABELLICA_TEST_PG_CA"));
    assert!(!encrypted(
        &mut with(TlsMode::Disable, "localhost", None).unwrap()
    ));
    assert!(encrypted(
        &mut with(TlsMode::Prefer, "localhost", None).unwrap()
    ));
    assert!(encrypted(
        &mut with(TlsMode::Require, "127.0.0.1", None).unwrap()
    ));
    assert!(encrypted(
        &mut with(TlsMode::VerifyFull, "localhost", ca()).unwrap()
    ));
    // Not a known CA, and not the host name of the certificate.
    for r in [
        with(TlsMode::VerifyFull, "localhost", None),
        with(TlsMode::VerifyFull, "127.0.0.1", ca()),
    ] {
        let e = r.err().unwrap();
        assert_eq!(e.code(), "REMOTE_CONNECT");
        assert!(e.to_string().contains("certificate"), "{e}");
    }
}

#[test]
#[ignore = "needs PostgreSQL"]
fn connect_errors_do_not_show_the_password() {
    let r = PgSession::connect(&settings(), Some(&Secret::new("wrong-secret")));
    let e = r.err().unwrap();
    assert_eq!(e.code(), "REMOTE_CONNECT");
    assert!(
        e.to_string().contains("password authentication failed"),
        "{e}"
    );
    assert!(!format!("{e:?}").contains("wrong-secret"));
    let bad_zone = ConnectionSettings {
        time_zone: Some("UTC -c default_transaction_read_only=off".into()),
        ..settings()
    };
    assert_eq!(connect(&bad_zone).err().unwrap().code(), "INVALID_ARGUMENT");
}

#[test]
#[ignore = "needs PostgreSQL"]
fn the_time_zone_of_the_pc_works() {
    let mut s = connect(&ConnectionSettings {
        time_zone: None,
        ..settings()
    })
    .unwrap();
    let (out, _) = run(&mut s, "SELECT current_setting('TimeZone')", None).unwrap();
    assert_eq!(out.rows[0][0], CellValue::Text(local_time_zone()));
    assert!(s.server_version().unwrap().starts_with("PostgreSQL "));
}

#[test]
#[ignore = "needs PostgreSQL"]
fn the_session_refuses_writes() {
    setup(
        "DROP SCHEMA IF EXISTS ro CASCADE; CREATE SCHEMA ro;
         CREATE TABLE ro.t AS SELECT 1 AS a; CREATE SEQUENCE ro.s;",
    );
    let mut s = connect(&settings()).unwrap();
    for sql in [
        "DELETE FROM ro.t",
        "DELETE FROM ro.t RETURNING a",
        "CREATE TABLE ro.x (a int)",
        "WITH d AS (DELETE FROM ro.t RETURNING *) SELECT * FROM d",
        "SELECT nextval('ro.s')",
        "SELECT * FROM ro.t FOR UPDATE",
        "SELECT set_config('transaction_read_only', 'off', true)",
        "SET default_transaction_read_only = off",
        "SELECT 1; DELETE FROM ro.t",
        "SELECT 1; COMMIT; DELETE FROM ro.t",
        "COMMIT",
        "SELECT * INTO ro.y FROM ro.t",
        "EXPLAIN ANALYZE SELECT 1",
        "",
    ] {
        assert!(run(&mut s, sql, None).is_err(), "{sql}");
        // The session is usable and still read-only after each error.
        let (out, _) = run(
            &mut s,
            "SELECT count(*), current_setting('default_transaction_read_only') FROM ro.t",
            None,
        )
        .unwrap();
        let want = vec![CellValue::Integer(1), CellValue::Text("on".into())];
        assert_eq!(out.rows[0], want, "{sql}");
    }
}

#[test]
#[ignore = "needs PostgreSQL"]
fn accepts_query_forms_and_gives_error_positions() {
    let mut s = connect(&settings()).unwrap();
    for sql in [
        "SELECT 1;",
        "SELECT 1 -- end",
        "SELECT 1; -- end\n/* more */",
        "VALUES (1)",
        "WITH x AS (SELECT 1) SELECT * FROM x",
        "TABLE pg_catalog.pg_am",
    ] {
        assert!(run(&mut s, sql, None).is_ok(), "{sql}");
    }
    // The last line looks like a comment, but it is in a string.
    let (out, _) = run(&mut s, "SELECT 'a\n-- b'", None).unwrap();
    assert_eq!(out.rows[0][0], CellValue::Text("a\n-- b".into()));

    for (sql, at) in [("SELECT 語, nope", 8), ("EXPLAIN SELECT 1", 1)] {
        match run(&mut s, sql, None).err().unwrap() {
            CoreError::Remote { position, .. } => assert_eq!(position, Some(at), "{sql}"),
            e => panic!("{sql}: {e:?}"),
        }
    }
    let e = run(&mut s, "SELECT $1::int", None).err().unwrap();
    assert_eq!(e.code(), "INVALID_ARGUMENT");
}

#[test]
#[ignore = "needs PostgreSQL"]
fn row_limits() {
    let mut s = connect(&settings()).unwrap();
    let series = |n: u64| format!("SELECT g FROM generate_series(1, {n}) g");
    for (sql, default, rows, truncated) in [
        (series(1000), Some(1000), 1000, false),
        (series(1001), Some(1000), 1000, true),
        (format!("{} LIMIT 50", series(100)), Some(10), 50, true),
        (format!("{} LIMIT 50", series(49)), Some(10), 49, false),
        (format!("{} LIMIT 0", series(49)), Some(10), 0, false),
        (format!("{} LIMIT 5 * 4", series(100)), Some(10), 10, true),
        (series(10_000), Some(10_000), 10_000, false),
        (series(10_001), Some(10_000), 10_000, true),
        (series(25_000), None, 25_000, false),
        (series(20_000), None, 20_000, false),
        (series(0), Some(10), 0, false),
    ] {
        let (out, f) = run(&mut s, &sql, default).unwrap();
        assert_eq!((f.rows, f.truncated), (rows, truncated), "{sql}");
        assert_eq!(out.columns.len(), 1);
        if rows > 0 {
            let last = out.rows.last().unwrap()[0].clone();
            assert_eq!(last, CellValue::Integer(rows as i64), "{sql}");
        }
    }
    assert_eq!(run(&mut s, &series(25_000), None).unwrap().0.batches, 3);

    // The fetch stops at the limit. It does not read the rest of a very large result.
    let started = Instant::now();
    let (_, f) = run(&mut s, "SELECT generate_series(1, 1000000000)", Some(1000)).unwrap();
    assert_eq!((f.rows, f.truncated), (1000, true));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
#[ignore = "needs PostgreSQL"]
fn type_mapping() {
    setup(
        "DROP SCHEMA IF EXISTS ty CASCADE; CREATE SCHEMA ty;
         CREATE TYPE ty.mood AS ENUM ('happy', 'sad');
         CREATE DOMAIN ty.price AS numeric(12,2);",
    );
    let mut s = connect(&settings()).unwrap();
    let text = |t: &str| CellValue::Text(t.into());
    let (int, real) = (CellValue::Integer, CellValue::Real);
    use LogicalType::*;
    let cases = [
        ("true", Boolean, int(1)),
        ("(-5)::smallint", Integer, int(-5)),
        ("9223372036854775807::bigint", Integer, int(i64::MAX)),
        ("0.1::real", Real, real(0.1)),
        ("(0.1::float8 + 0.2::float8)", Real, real(0.1 + 0.2)),
        ("1e-300::float8", Real, real(1e-300)),
        ("'Infinity'::float8", Real, real(f64::INFINITY)),
        ("'NaN'::float8", Real, text("NaN")),
        ("42::numeric", Real, int(42)),
        ("1234.50::numeric", Real, real(1234.5)),
        (
            "9223372036854775808::numeric",
            Real,
            text("9223372036854775808"),
        ),
        (
            "12345678901234567890123.456789::numeric",
            Real,
            text("12345678901234567890123.456789"),
        ),
        ("'NaN'::numeric", Real, text("NaN")),
        ("9.5::ty.price", Real, real(9.5)),
        ("'x'::text", Text, text("x")),
        ("''::text", Text, text("")),
        ("'happy'::ty.mood", Text, text("happy")),
        ("date '2026-12-31'", Date, text("2026-12-31")),
        (
            "timestamp '2026-01-02 03:04:05'",
            DateTime,
            text("2026-01-02 03:04:05"),
        ),
        (
            "timestamptz '2026-03-08 09:30:00.123456+00'",
            DateTime,
            text("2026-03-08 18:30:00.123456+09:00"),
        ),
        (
            "'{\"b\":1, \"a\":[1,2]}'::jsonb",
            Text,
            text("{\"a\": [1, 2], \"b\": 1}"),
        ),
        ("ARRAY[1,2,NULL]", Text, text("[1,2,null]")),
        (
            "ARRAY[['a','b\"q'],['c,d',NULL]]",
            Text,
            text("[[\"a\",\"b\\\"q\"],[\"c,d\",null]]"),
        ),
        ("ARRAY[true,false]", Text, text("[true,false]")),
        ("ARRAY['{\"a\":1}'::jsonb]", Text, text("[{\"a\": 1}]")),
        ("'\\xdeadbeef'::bytea", Text, text("\\xdeadbeef")),
        ("interval '1 day 2:03:04'", Text, text("1 day 02:03:04")),
        ("inet '192.168.0.1/24'", Text, text("192.168.0.1/24")),
        ("NULL::int", Integer, CellValue::Null),
    ];
    let list: Vec<&str> = cases.iter().map(|c| c.0).collect();
    let (out, _) = run(&mut s, &format!("SELECT {}", list.join(", ")), None).unwrap();
    for (i, (expr, ty, value)) in cases.iter().enumerate() {
        assert_eq!(&out.rows[0][i], value, "{expr}");
        assert_eq!(out.columns[i].logical_type, *ty, "{expr}");
    }
    assert_eq!(out.columns[19].remote_type, "timestamptz");
}

#[test]
#[ignore = "needs PostgreSQL"]
fn lists_schemas() {
    setup(
        "DROP SCHEMA IF EXISTS ls CASCADE; CREATE SCHEMA ls;
         DROP SCHEMA IF EXISTS ls_empty CASCADE; CREATE SCHEMA ls_empty;
         CREATE TABLE ls.b (a int) PARTITION BY RANGE (a);
         CREATE TABLE ls.b_1 PARTITION OF ls.b FOR VALUES FROM (1) TO (2);
         CREATE TABLE ls.\"A b\" (a int); CREATE VIEW ls.v AS SELECT 1 AS x;",
    );
    let all = connect(&settings()).unwrap().schemas().unwrap();
    let find = |n: &str| all.iter().find(|s| s.name == n).unwrap();
    let mut names: Vec<(&str, RemoteTableKind)> = find("ls")
        .tables
        .iter()
        .map(|t| (t.name.as_str(), t.kind))
        .collect();
    names.sort_by_key(|n| n.0);
    use RemoteTableKind::*;
    assert_eq!(names, [("A b", Table), ("b", Table), ("v", View)]);
    assert!(find("ls_empty").tables.is_empty());
    assert!(!all
        .iter()
        .any(|s| s.name.starts_with("pg_") || s.name == "information_schema"));
}

#[test]
#[ignore = "needs PostgreSQL"]
fn cancels_a_running_statement() {
    let mut s = connect(&settings()).unwrap();
    let handle = s.cancel_handle();
    let flag = Arc::new(AtomicBool::new(false));
    let f2 = flag.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        f2.store(true, Ordering::SeqCst);
        handle.cancel().unwrap();
    });
    let started = Instant::now();
    let sql = "SELECT pg_sleep(30)";
    let r = s.query(sql, &[], plan(sql, None), &flag, &mut Collect::default());
    t.join().unwrap();
    assert!(matches!(r, Err(CoreError::Cancelled)), "{r:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    // The session is usable after a cancel.
    assert!(!s.is_closed());
    assert_eq!(run(&mut s, "SELECT 1", None).unwrap().1.rows, 1);
}

#[test]
#[ignore = "needs PostgreSQL"]
fn workbook_parameters() {
    use crate::remote::limit::cell_plan;
    use crate::workbook::params::Positional;
    setup(
        "DROP SCHEMA IF EXISTS t_params CASCADE; CREATE SCHEMA t_params;
         CREATE TABLE t_params.o AS SELECT n::int AS id, 'c' || n AS label,
           timestamptz '2026-10-31 23:59:59+09' + (n - 1) * interval '1 second' AS at
           FROM generate_series(1, 10) n",
    );
    let p = |name: &str, param_type, value: &str| ParamValue {
        name: name.into(),
        param_type,
        value: value.into(),
    };
    let params = [
        p("d", ParamType::Date, "2026-11-01"),
        p("n", ParamType::Integer, "3"),
        p("t", ParamType::Text, "c5' OR '1'='1"),
        p("old", ParamType::Date, "1999-12-31"),
    ];
    let mut s = connect(&settings()).unwrap();
    let mut run = |sql: &str, limit| {
        let q = Positional::new(sql, &params)?;
        let mut out = Collect::default();
        let plan = cell_plan(&q.sql, &q.values, limit);
        let f = s.query(&q.sql, &q.values, plan, &AtomicBool::new(false), &mut out)?;
        Ok::<_, CoreError>((out.rows, f))
    };
    // A date means midnight in the time zone of the session.
    let (rows, f) = run("SELECT id FROM t_params.o WHERE at >= :d ORDER BY id", None).unwrap();
    assert_eq!((rows[0][0].clone(), f.rows), (CellValue::Integer(2), 9));
    // `LIMIT :n` is a limit of the SQL. A smaller limit of the cell wins.
    let sql = "SELECT id FROM t_params.o WHERE id <> :n::int LIMIT :n";
    let (_, f) = run(sql, None).unwrap();
    assert_eq!((f.rows, f.truncated), (3, true));
    let (_, f) = run(sql, Some(2)).unwrap();
    assert_eq!((f.rows, f.truncated), (2, true));
    // Values are never SQL.
    let (_, f) = run("SELECT id FROM t_params.o WHERE label = :t", None).unwrap();
    assert_eq!(f.rows, 0);
    let (rows, _) = run("SELECT :t, :d, :old, :n, 'x:n'", None).unwrap();
    let text = |s: &str| CellValue::Text(s.into());
    assert_eq!(
        rows[0],
        [
            text("c5' OR '1'='1"),
            text("2026-11-01"),
            text("1999-12-31"),
            CellValue::Integer(3),
            text("x:n")
        ]
    );
    // A wrong type is an error of the server.
    let e = run("SELECT id FROM t_params.o WHERE id = :t", None).unwrap_err();
    assert!(e.to_string().contains("integer = text"), "{e}");
}
