//! M8-0 spike runner. Connection settings come from the environment:
//! `PGHOST` (default 127.0.0.1), `PGPORT` (55432), `PGUSER` (postgres), `PGPASSWORD`, `PGDATABASE` (postgres),
//! `PGTLS` (prefer), `PGCA` (a PEM file for verify-full), `SPIKE_TZ` (Asia/Tokyo).
//!
//! Commands: extract, types, cancel, readonly, tls, params, authz, load.

use anyhow::{bail, Result};
use tabellica_spike_pg::extract::{self, Mode, Request};
use tabellica_spike_pg::limit::{self, Plan};
use tabellica_spike_pg::pg::{self, ConnOpts, TlsMode};
use tabellica_spike_pg::{params, peak_rss_mib};
use postgres::types::{ToSql, Type};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn env(k: &str, d: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| d.into())
}

fn opts() -> Result<ConnOpts> {
    Ok(ConnOpts {
        host: env("PGHOST", "127.0.0.1"),
        port: env("PGPORT", "55432").parse()?,
        user: env("PGUSER", "postgres"),
        password: env("PGPASSWORD", ""),
        dbname: env("PGDATABASE", "postgres"),
        tls: env("PGTLS", "prefer").parse()?,
        ca_file: std::env::var("PGCA").ok(),
        time_zone: env("SPIKE_TZ", "Asia/Tokyo"),
    })
}

fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(|s| s.as_str())
}

fn out_dir() -> PathBuf {
    let d = PathBuf::from(env("SPIKE_OUT", "target/spike-out"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("extract") => cmd_extract(&args),
        Some("types") => cmd_types(),
        Some("cancel") => cmd_cancel(),
        Some("readonly") => cmd_readonly(),
        Some("tls") => cmd_tls(),
        Some("params") => cmd_params(),
        Some("authz") => cmd_authz(),
        Some("load") => cmd_load(&args),
        _ => bail!("usage: spike <extract|types|cancel|readonly|tls|params|authz|load> [options]"),
    }
}

/// `extract --sql "…" [--mode text|binary] [--limit N|all] [--batch N] [--out file]`
fn cmd_extract(args: &[String]) -> Result<()> {
    let sql = arg(args, "--sql").unwrap_or("SELECT * FROM big");
    let mode = match arg(args, "--mode").unwrap_or("text") {
        "binary" => Mode::BinaryPortal,
        _ => Mode::TextCursor,
    };
    let default = match arg(args, "--limit").unwrap_or("all") {
        "all" => None,
        n => Some(n.parse()?),
    };
    let batch: usize = arg(args, "--batch").unwrap_or("10000").parse()?;
    let out = out_dir().join(arg(args, "--out").unwrap_or("extract.db"));
    let (plan, top) = limit::plan(sql, default);
    let mut client = pg::connect(&opts()?)?;
    let cancel = AtomicBool::new(false);
    let progress = AtomicU64::new(0);
    let req = Request { sql, params: &[], param_types: &[], plan, batch, mode };
    let s = extract::extract(&mut client, &req, &out, &cancel, &progress)?;
    let secs = s.elapsed.as_secs_f64();
    println!("mode={mode:?} batch={batch} top_limit={top:?} plan={plan:?}");
    println!(
        "rows={} truncated={} elapsed={:.2}s rows/s={:.0} first_batch={:.3}s sqlite_write={:.2}s file={:.1} MiB peak_rss={:.1} MiB",
        s.rows,
        s.truncated,
        secs,
        s.rows as f64 / secs,
        s.first_batch.as_secs_f64(),
        s.write_time.as_secs_f64(),
        s.file_bytes as f64 / 1048576.0,
        peak_rss_mib().unwrap_or(0.0)
    );
    Ok(())
}

/// Extracts the `types` table and prints what SQLite stores.
fn cmd_types() -> Result<()> {
    let mut client = pg::connect(&opts()?)?;
    let out = out_dir().join("types.db");
    let req = Request {
        sql: "SELECT * FROM types ORDER BY id",
        params: &[],
        param_types: &[],
        plan: Plan { keep: None, sql_limit: false },
        batch: 100,
        mode: Mode::TextCursor,
    };
    let s = extract::extract(&mut client, &req, &out, &AtomicBool::new(false), &AtomicU64::new(0))?;
    let conn = rusqlite::Connection::open(&out)?;
    for (i, (name, pg_type)) in s.columns.iter().enumerate() {
        let q = format!("SELECT typeof(\"{name}\"), CAST(\"{name}\" AS TEXT) FROM data ORDER BY rowid LIMIT 1");
        let (t, v): (String, Option<String>) = conn.query_row(&q, [], |r| Ok((r.get(0)?, r.get(1)?)))?;
        println!("{i:>2} {name:<10} {pg_type:<12} → {t:<8} {}", v.unwrap_or("NULL".into()));
    }
    let nulls: i64 = conn.query_row(
        &format!(
            "SELECT {} FROM data WHERE id = 2",
            s.columns.iter().skip(1).map(|(n, _)| format!("(\"{n}\" IS NULL)")).collect::<Vec<_>>().join(" + ")
        ),
        [],
        |r| r.get(0),
    )?;
    println!("row 2: {nulls} of {} values are NULL", s.columns.len() - 1);
    // SQLite and NaN
    let nan: Option<f64> = conn.query_row("SELECT ?1", [f64::NAN], |r| r.get(0))?;
    println!("SQLite stores a NaN REAL as: {nan:?}");
    // SUM over REAL money values
    let sum: f64 = conn.query_row("SELECT sum(v) FROM (SELECT 0.1 AS v UNION ALL SELECT 0.2)", [], |r| r.get(0))?;
    let sum_txt: String = conn.query_row("SELECT CAST(sum(v) AS TEXT) FROM (SELECT 0.1 AS v UNION ALL SELECT 0.2)", [], |r| r.get(0))?;
    println!("SQLite sum(0.1, 0.2) = {sum:?}, displayed as {sum_txt}");
    // A time zone with DST: two rows one hour apart across the change.
    for tz in ["Asia/Tokyo", "America/Los_Angeles"] {
        let mut o = opts()?;
        o.time_zone = tz.into();
        let mut c = pg::connect(&o)?;
        let msgs = c.simple_query(
            "SELECT timestamptz '2026-11-01 08:30:00+00', timestamptz '2026-11-01 09:30:00+00'",
        )?;
        if let Some(postgres::SimpleQueryMessage::Row(r)) = msgs.into_iter().find(|m| matches!(m, postgres::SimpleQueryMessage::Row(_))) {
            println!(
                "TimeZone={tz}: {} | {}",
                tabellica_spike_pg::types::timestamptz(r.get(0).unwrap()),
                tabellica_spike_pg::types::timestamptz(r.get(1).unwrap())
            );
        }
    }
    Ok(())
}

fn cmd_cancel() -> Result<()> {
    let o = opts()?;
    // 1. Cancel while the server works before the first row (a sort of 10 million rows).
    let mut client = pg::connect(&o)?;
    let token = client.cancel_token();
    let tls = pg::tls_connector(&o)?;
    let out = out_dir().join("cancel.db");
    std::fs::write(&out, b"old extract")?;
    let t = Instant::now();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1000));
        let t = Instant::now();
        token.cancel_query(tls).map(|_| t.elapsed())
    });
    let req = Request {
        sql: "SELECT * FROM big ORDER BY md5(label || score::text)",
        params: &[],
        param_types: &[],
        plan: Plan { keep: None, sql_limit: false },
        batch: 10000,
        mode: Mode::TextCursor,
    };
    let r = extract::extract(&mut client, &req, &out, &AtomicBool::new(false), &AtomicU64::new(0));
    let send = canceller.join().unwrap()?;
    println!(
        "server-side cancel: result after {:.2}s (cancel request took {:.1} ms): {}",
        t.elapsed().as_secs_f64(),
        send.as_secs_f64() * 1000.0,
        match &r {
            Ok(_) => "finished (not cancelled)".to_string(),
            Err(e) => format!("error: {e:#}"),
        }
    );
    println!("old extract kept: {}", std::fs::read(&out)? == b"old extract");
    let one: i32 = client.query_one("SELECT 1", &[])?.get(0);
    println!("session usable after cancel: {}", one == 1);

    // 2. Cancel while rows stream (between batches).
    let cancel = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(AtomicU64::new(0));
    let (c2, p2) = (cancel.clone(), progress.clone());
    let watcher = std::thread::spawn(move || {
        while p2.load(Ordering::Relaxed) < 500_000 {
            std::thread::sleep(Duration::from_millis(5));
        }
        c2.store(true, Ordering::Relaxed);
        Instant::now()
    });
    let req = Request { sql: "SELECT * FROM big", ..req };
    let r = extract::extract(&mut client, &req, &out, &cancel, &progress);
    let at = watcher.join().unwrap();
    println!(
        "client-side cancel at {} rows: stopped {:.1} ms later: {}",
        progress.load(Ordering::Relaxed),
        at.elapsed().as_secs_f64() * 1000.0,
        r.err().map(|e| e.to_string()).unwrap_or("finished".into())
    );
    println!("old extract kept: {}", std::fs::read(&out)? == b"old extract");
    Ok(())
}

fn cmd_readonly() -> Result<()> {
    let mut client = pg::connect(&opts()?)?;
    client.batch_execute("SELECT 1")?;
    let tries = [
        ("plain DML", "DELETE FROM types WHERE id = 0"),
        ("DDL", "CREATE TABLE t_spike (a int)"),
        ("nextval", "SELECT nextval('spike_seq')"),
        ("data-modifying CTE", "WITH d AS (DELETE FROM types WHERE id = 0 RETURNING *) SELECT * FROM d"),
        ("turn read-only off in the transaction", "SELECT set_config('transaction_read_only', 'off', true)"),
        ("turn the session default off", "SET default_transaction_read_only = off"),
        ("SELECT … FOR UPDATE", "SELECT * FROM types FOR UPDATE"),
    ];
    let _ = client.batch_execute("SET default_transaction_read_only = off; CREATE SEQUENCE IF NOT EXISTS spike_seq; SET default_transaction_read_only = on");
    for (what, sql) in tries {
        // As the console would run it: in a read-only transaction, through a cursor.
        let mut tx = client.build_transaction().read_only(true).start()?;
        let r = tx.batch_execute(&format!("DECLARE c NO SCROLL CURSOR FOR {sql}")).and_then(|_| tx.batch_execute("FETCH 1 FROM c"));
        let _ = tx.rollback();
        // Directly, in the read-only session.
        let direct = client.batch_execute(sql);
        let first = |r: Result<(), postgres::Error>| match r {
            Ok(_) => "ALLOWED".to_string(),
            Err(e) => e.as_db_error().map(|d| d.message().to_string()).unwrap_or(e.to_string()),
        };
        println!("{what:<38} cursor: {:<55} direct: {}", first(r), first(direct));
    }
    let ro: String = client.query_one("SHOW default_transaction_read_only", &[])?.get(0);
    println!("default_transaction_read_only is still {ro} (the direct SET above ran outside the cursor)");
    Ok(())
}

fn cmd_tls() -> Result<()> {
    for (mode, ca, host) in [
        (TlsMode::Disable, None, "127.0.0.1"),
        (TlsMode::Prefer, None, "127.0.0.1"),
        (TlsMode::Require, None, "127.0.0.1"),
        (TlsMode::VerifyFull, None, "localhost"),
        (TlsMode::VerifyFull, std::env::var("PGCA").ok(), "localhost"),
        (TlsMode::VerifyFull, std::env::var("PGCA").ok(), "127.0.0.1"),
    ] {
        let mut o = opts()?;
        o.tls = mode;
        o.ca_file = ca.clone();
        o.host = host.into();
        let t = Instant::now();
        let r = pg::connect(&o).and_then(|mut c| {
            let row = c.query_one(
                "SELECT ssl, coalesce(version, '-') FROM pg_stat_ssl WHERE pid = pg_backend_pid()",
                &[],
            )?;
            Ok(format!("ssl={} {}", row.get::<_, bool>(0), row.get::<_, String>(1)))
        });
        println!(
            "{mode:?} host={host} ca={} ({:.0} ms): {}",
            ca.is_some(),
            t.elapsed().as_secs_f64() * 1000.0,
            match r {
                Ok(s) => s,
                Err(e) => format!("FAILED: {}", e.chain().map(|c| c.to_string()).collect::<Vec<_>>().join(": ")),
            }
        );
    }
    Ok(())
}

fn cmd_params() -> Result<()> {
    let mut client = pg::connect(&opts()?)?;
    let declared = ["month_start", "month_end", "customer", "n"];
    let sql = "SELECT id, ordered_at::date AS d, ':customer' AS literal, total \
               FROM big /* :n */ \
               WHERE ordered_at >= :month_start AND ordered_at < :month_end \
                 AND customer_id = :customer AND label <> $$:n$$ \
               ORDER BY id LIMIT :n";
    let (pg_sql, order) = params::to_positional(sql, &declared).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    println!("{pg_sql}\norder: {order:?}");
    // Values from the parameter bar, with the declared types.
    let month_start = chrono::NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
    let month_end = chrono::NaiveDate::from_ymd_opt(2026, 1, 3).unwrap();
    let customer: i64 = 7;
    let n: i64 = 5;
    let mut values: Vec<&(dyn ToSql + Sync)> = Vec::new();
    let mut types: Vec<Type> = Vec::new();
    for name in &order {
        let (v, t): (&(dyn ToSql + Sync), Type) = match name.as_str() {
            "month_start" => (&month_start, Type::DATE),
            "month_end" => (&month_end, Type::DATE),
            "customer" => (&customer, Type::INT8),
            "n" => (&n, Type::INT8),
            _ => unreachable!(),
        };
        values.push(v);
        types.push(t);
    }
    let (plan, top) = limit::plan(&pg_sql, None);
    println!("top-level limit: {top:?} → plan {plan:?}");
    let out = out_dir().join("params.db");
    let req = Request { sql: &pg_sql, params: &values, param_types: &types, plan, batch: 1000, mode: Mode::TextCursor };
    let s = extract::extract(&mut client, &req, &out, &AtomicBool::new(false), &AtomicU64::new(0))?;
    println!("rows={} truncated={}", s.rows, s.truncated);
    let conn = rusqlite::Connection::open(&out)?;
    let mut st = conn.prepare("SELECT * FROM data")?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        println!("  {:?} {:?} {:?} {:?}", r.get_ref(0)?, r.get_ref(1)?, r.get_ref(2)?, r.get_ref(3)?);
    }
    // A text parameter where the server expects an integer.
    let r = client.prepare_typed("SELECT * FROM big WHERE customer_id = $1", &[Type::TEXT]);
    println!("text value for an integer column: {}", r.err().and_then(|e| e.as_db_error().map(|d| d.message().to_string())).unwrap_or("ok".into()));
    Ok(())
}

#[cfg(not(feature = "core-authz"))]
fn cmd_authz() -> Result<()> {
    bail!("build with --features core-authz")
}

/// Item 6: can a local cell read the result of another cell by name, under the authorizer?
#[cfg(feature = "core-authz")]
fn cmd_authz() -> Result<()> {
    use tabellica_core::db::auth::Sandbox;
    use rusqlite::hooks::{AuthContext, Authorization};
    let conn = rusqlite::Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE sales (region TEXT, amount REAL);
         INSERT INTO sales VALUES ('east', 10), ('west', 20);
         CREATE TABLE orders_2026 (region TEXT, n INTEGER);      -- an extract, loaded like a file
         INSERT INTO orders_2026 VALUES ('east', 1);
         CREATE TABLE __arm_res_7 (region TEXT, total REAL);     -- the result of cell [3] 'report'
         INSERT INTO __arm_res_7 VALUES ('east', 10);
         CREATE TEMP VIEW report AS SELECT * FROM main.__arm_res_7;
         CREATE TABLE __arm_wb_1_report AS SELECT * FROM __arm_res_7;",
    )?;
    // What does the authorizer see when SQL reads a view?
    {
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let l2 = log.clone();
        conn.authorizer(Some(move |ctx: AuthContext<'_>| {
            l2.lock().unwrap().push(format!("{:?} db={:?} accessor={:?}", ctx.action, ctx.database_name, ctx.accessor));
            Authorization::Allow
        }))?;
        conn.prepare("SELECT region, total FROM report")?;
        conn.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
        println!("authorizer calls for `SELECT region, total FROM report` (temp view over __arm_res_7):");
        for l in log.lock().unwrap().iter() {
            println!("  {l}");
        }
    }
    let sb = Sandbox::install(&conn)?;
    let check = |label: &str, sql: &str, working: &[&str], read_only: bool| {
        sb.begin(working.iter().map(|s| s.to_string()), read_only);
        let r = conn.prepare(sql).map(|_| ());
        let rep = sb.report();
        sb.end();
        println!(
            "{label:<58} {}",
            match r {
                Ok(_) => format!("allowed (writes: {:?})", rep.writes),
                Err(_) => format!("refused: {}", rep.denied.unwrap_or_default()),
            }
        );
    };
    println!("\nwith the Sandbox of tabellica-core:");
    check("A. temp view `report` over __arm_res_7", "SELECT * FROM report", &["sales"], false);
    check("A'. temp view in the working set", "SELECT * FROM report", &["sales", "report"], false);
    check(
        "B. real table, name in the working set",
        "SELECT s.region, r.total FROM sales s JOIN __arm_wb_1_report r USING (region)",
        &["sales", "__arm_wb_1_report"],
        false,
    );
    check(
        "B. …but DML is also allowed (needs a read-only set)",
        "DELETE FROM __arm_wb_1_report",
        &["sales", "__arm_wb_1_report"],
        false,
    );
    check("C. extract in the working set: read", "SELECT * FROM orders_2026", &["sales", "orders_2026"], false);
    check("C. extract in the working set: DML", "UPDATE orders_2026 SET n = 2", &["sales", "orders_2026"], false);
    check("D. internal name read directly", "SELECT * FROM __arm_res_7", &["sales"], false);
    Ok(())
}

/// How long it takes to load an extract file into a session database (copy, or ATTACH).
fn cmd_load(args: &[String]) -> Result<()> {
    let src = out_dir().join(arg(args, "--file").unwrap_or("extract.db"));
    let session = out_dir().join("session.db");
    let _ = std::fs::remove_file(&session);
    let conn = rusqlite::Connection::open(&session)?;
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
    let t = Instant::now();
    conn.execute("ATTACH DATABASE ?1 AS ext", [src.to_str().unwrap()])?;
    let attach = t.elapsed();
    let n: i64 = conn.query_row("SELECT count(*) FROM ext.data", [], |r| r.get(0))?;
    let t = Instant::now();
    conn.execute_batch("CREATE TABLE extract_copy AS SELECT * FROM ext.data")?;
    let copy = t.elapsed();
    let t = Instant::now();
    let s1: f64 = conn.query_row("SELECT sum(total) FROM ext.data WHERE customer_id = 7", [], |r| r.get(0))?;
    let q_attached = t.elapsed();
    let t = Instant::now();
    let s2: f64 = conn.query_row("SELECT sum(total) FROM extract_copy WHERE customer_id = 7", [], |r| r.get(0))?;
    let q_copy = t.elapsed();
    println!(
        "{n} rows: ATTACH {:.1} ms, copy into the session DB {:.2}s; scan query attached {:.2}s / copied {:.2}s (sums equal: {}) peak_rss={:.1} MiB",
        attach.as_secs_f64() * 1000.0,
        copy.as_secs_f64(),
        q_attached.as_secs_f64(),
        q_copy.as_secs_f64(),
        s1 == s2,
        peak_rss_mib().unwrap_or(0.0)
    );
    Ok(())
}
