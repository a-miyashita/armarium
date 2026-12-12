# M8-0 spike: PostgreSQL connection and extracts

- Date: 2026-12-06
- Task: M8-0 in [09. Roadmap](../../docs/specs/09-roadmap.md)
- Decisions: [ADR-0017](../../docs/adrs/0017-remote-sources-through-extracts.md),
  [ADR-0018](../../docs/adrs/0018-workbooks.md)
- Specifications: [10. Remote sources and extracts](../../docs/specs/10-remote-sources-and-extracts.md),
  [11. Workbooks](../../docs/specs/11-workbooks.md)

This crate is throwaway code. It is not part of the Cargo workspace (it has its own `[workspace]` table), so it
does not change the build, `Cargo.lock`, or CI. M8-2 and later tasks write the product code in `tabellica-core`.
ADR-0017 and ADR-0018 link to this directory as the record of the measurements, so keep it. Product code can
copy parts of it (`limit.rs`, `params.rs`, `types.rs`) with their tests.

## Contents

| File | What it tests |
|---|---|
| `src/pg.rs` | Connection with `postgres` + `tokio-postgres-rustls` (ring), TLS modes, startup options of the session |
| `src/extract.rs` | Cursor → bounded channel → SQLite writer thread, row limits, truncation, atomic replacement |
| `src/types.rs` | PostgreSQL text output → SQLite values (numeric, timestamptz, arrays, …) |
| `src/binary.rs` | Binary decoders, only to compare the speed with the text cursor |
| `src/limit.rs` | Top-level `LIMIT` / `FETCH FIRST` with sqlparser (PostgreSQL dialect) |
| `src/params.rs` | `:name` → `$n` for workbook parameters |
| `src/bin/spike.rs` | The experiments: `extract`, `types`, `cancel`, `readonly`, `tls`, `params`, `authz`, `load` |

## How to run

```sh
# PostgreSQL 17 with TLS (any local server works).
docker run -d --name tabellica-pg-spike -e POSTGRES_PASSWORD=... -p 127.0.0.1:55432:5432 postgres:17
# Test data: see "Test data" below.

cd spikes/m8-0-postgres
cargo test --release --lib                       # parser and mapping tests (no server)
PGPASSWORD=... cargo run --release --bin spike -- extract --mode text --limit all
PGPASSWORD=... cargo run --release --bin spike -- types     # also: cancel, readonly, tls, params, load
cargo run --release --features core-authz --bin spike -- authz   # needs libclang (rusqlite "session")
```

Environment variables: `PGHOST` (127.0.0.1), `PGPORT` (55432), `PGUSER` (postgres), `PGPASSWORD`,
`PGDATABASE` (postgres), `PGTLS` (prefer), `PGCA` (PEM file for verify-full), `SPIKE_TZ` (Asia/Tokyo).

Test data:

```sql
CREATE TABLE big AS
SELECT g::bigint AS id, (g % 1000)::int AS customer_id, round((random()*10000)::numeric, 2) AS total,
       'item-' || md5(g::text) AS label,
       timestamptz '2026-01-01 00:00:00+00' + (g || ' seconds')::interval AS ordered_at,
       (g % 2 = 0) AS paid, random() AS score, date '2020-01-01' + (g % 2000) AS ship_date
FROM generate_series(1, 10000000) g;   -- 1.2 GB in PostgreSQL
```

The `types` table has one row with each tricky type and one row of NULLs (see the output in section 3).

## Environment of the measurements

- Windows 11, WSL2 (Linux 6.6), 12 logical CPUs, 19 GiB RAM. Rust 1.100, release build.
- PostgreSQL 17 in Docker on the same machine (loopback). TLS 1.3 was on (`prefer`) in all measurements.
- The numbers show the order of size. A real network adds latency and limits the bandwidth.

## Results

### 1. Client crate and TLS

| Question | Result |
|---|---|
| Crate | `postgres` 0.19 (the synchronous wrapper of `tokio-postgres` 0.7). It runs its own small tokio runtime inside the client, so `tabellica-core` keeps a synchronous API and does not depend on tokio directly ([ADR-0004](../../docs/adrs/0004-cargo-workspace-layout.md)). |
| TLS | `tokio-postgres-rustls` 0.14 with rustls 0.23 and the `ring` provider. `ring` builds without cmake or NASM. rustls marks `ring::default_provider()` as deprecated (no post-quantum key exchange); `aws-lc-rs` is the alternative. Check the build of each provider on the Windows CI in M8-2. |
| Modes | `disable` → no TLS. `prefer` / `require` → TLS 1.3, no certificate check (as libpq). `verify-full` without the private CA → `invalid peer certificate: UnknownIssuer`. `verify-full` with the CA file → TLS 1.3, host name checked (DNS and IP SAN). |
| Authentication | SCRAM-SHA-256 (the default of PostgreSQL 17) works. |
| Connect time | 5–11 ms on loopback, with TLS. |

### 2. Reading with a cursor into SQLite

Pipeline: `prepare` (Describe: names and types) → `BEGIN READ ONLY` → `DECLARE __arm_cursor NO SCROLL CURSOR FOR <sql>` →
`FETCH FORWARD 10000` in a loop (simple protocol: every value comes as PostgreSQL text) → a bounded channel
(2 batches) → a writer thread that inserts into a new SQLite file (`journal_mode = OFF`, one transaction) →
metadata tables → `rename` over the old file.

10,000,000 rows, 8 columns (bigint, int, numeric(·,2), text, timestamptz, boolean, double, date):

| Mode | Batch | Time | Rows/s | Peak memory (RSS) | SQLite writer busy | File |
|---|---|---|---|---|---|---|
| **Text cursor** (`DECLARE` + `FETCH`) | 10,000 | **16.8 s** | **596,000** | **85 MiB** | 7.8 s | 1,058 MiB |
| Text cursor | 1,000 | 18.1 s | 553,000 | 78 MiB | 7.5 s | 1,058 MiB |
| Text cursor | 50,000 | 23.0 s | 434,000 | 118 MiB | 9.2 s | 1,058 MiB |
| Binary portal (`Bind` + `Execute n`) | 10,000 | 19.3 s | 519,000 | 85 MiB | 7.9 s | 1,058 MiB |
| Baseline: `psql COPY … TO STDOUT > /dev/null` | – | 9.9 s | – | – | – | – |

- Both modes made the same data: `count`, `sum(id)`, `sum(total)`, and `sum(paid)` are equal to the values
  in PostgreSQL.
- The memory does not grow with the number of rows. The bounded channel stops the reader when SQLite is slower.
- The first batch arrives in 3–20 ms for a simple scan.
- **Decision: text cursor.** It is as fast as binary (here faster), and the server formats every type
  (`timestamptz` in the session time zone, exact `numeric`, extension types). Binary needs a decoder for each
  type and a time zone database in the client. `DECLARE CURSOR` also accepts only queries (see 4).

### 3. Cancel

| Case | Result |
|---|---|
| The server sorts 10 million rows before the first row. `CancelToken::cancel_query` after 1 s. | The request took 5 ms. The extract call returned 30 ms later with `ERROR: canceling statement due to user request`. The old extract file was not changed. The session was usable after the cancel. |
| Cancel while rows stream (a flag checked between batches) | Stopped 118 ms after the flag (one batch). The old extract file was not changed. |

A product cancel does both: it sets the flag and sends `CancelRequest`.

### 4. Read-only session

The session gets startup options: `default_transaction_read_only=on`, `DateStyle=ISO`,
`IntervalStyle=postgres`, `bytea_output=hex`, `extra_float_digits=3`, and `TimeZone=<zone of the PC>`.

The measurements used `extra_float_digits=1`. It was changed to `3` after the review: on PostgreSQL 12 and later
both give the shortest exact text, and on older servers only `3` gives an exact text (17 digits).

| User SQL | Through `BEGIN READ ONLY` + `DECLARE CURSOR` | Run directly in the session |
|---|---|---|
| `DELETE …` | syntax error (`DECLARE` takes only a query) | cannot execute DELETE in a read-only transaction |
| `CREATE TABLE …` | syntax error | cannot execute CREATE TABLE in a read-only transaction |
| `SELECT nextval('s')` | cannot execute nextval() in a read-only transaction | same |
| `WITH d AS (DELETE … RETURNING *) SELECT …` | DECLARE CURSOR must not contain data-modifying statements in WITH | cannot execute SELECT in a read-only transaction |
| `SELECT set_config('transaction_read_only', 'off', true)` | transaction read-write mode must be set before any query | same |
| `SET default_transaction_read_only = off` | syntax error | **allowed** |
| `SELECT … FOR UPDATE` (after the `SET` above) | cannot execute SELECT FOR UPDATE in a read-only transaction | **allowed** |

- A read-only session is not enough alone: user SQL can turn it off with `SET`. Tabellica must run user SQL
  **only** through the cursor in a read-only transaction.
- A read-only transaction does not stop every side effect. `pg_cancel_backend()`, `pg_notify()`, and
  `pg_advisory_lock()` run without an error. The documentation must recommend a database role with only
  `SELECT` privileges.
- Cost: `EXPLAIN`, `SHOW`, and other statements that are not queries cannot run in a remote console.

### 5. Types

Output of `spike types` (PostgreSQL type → SQLite storage class → value; session `TimeZone = Asia/Tokyo`):

| Column | PostgreSQL | SQLite | Value |
|---|---|---|---|
| n_big | numeric | text | `12345678901234567890123.456789` |
| n_int | numeric | integer | `42` |
| n_frac | numeric | real | `1.5` |
| n_nan | numeric | text | `NaN` |
| n_i64max | numeric | integer | `9223372036854775807` |
| n_i64over | numeric | text | `9223372036854775808` |
| n_negzero | numeric (`-0.00`) | real | `0.0` |
| tstz | timestamptz | text | `2026-03-08 18:30:00.123456+09:00` |
| ts | timestamp | text | `2026-01-02 03:04:05` |
| d / d_inf | date | text | `2026-12-31` / `infinity` |
| b | bytea | text | `\xdeadbeef` |
| arr_int | int4[] | text | `[1,2,null]` |
| arr_text | text[] (2-D) | text | `[["a","b\"q"],["c,d",null]]` |
| j / jb | json / jsonb | text | `{"b":1,"a":[1,2]}` / `{"a": [1, 2], "b": 1}` (jsonb is normalized by the server) |
| m | enum | text | `happy` |
| iv | interval | text | `1 day 02:03:04` |
| ip | inet | text | `192.168.0.1/24` |
| u | uuid | text | `5b208620-…` |
| f_inf | float8 (`Infinity`) | real | `Inf` |
| tm | time | text | `12:34:56` |
| mn | money | text | `$12.34` (depends on `lc_monetary` of the server) |

- The row of NULLs: 23 of 23 values are NULL.
- SQLite stores a NaN REAL as **NULL**. So `NaN` (float and numeric) is stored as the text `NaN`.
- `numeric` rule (lossless): no decimal point and fits in i64 → INTEGER; a decimal point and at most 15
  significant digits → REAL (a double keeps 15 decimal digits exactly); else TEXT with the exact digits.
  A `numeric(12,2)` column is always REAL. Only very large or very precise values become TEXT.
- REAL arithmetic shows binary noise: SQLite `sum(0.1, 0.2)` → `0.30000000000000004`, and `CAST(… AS TEXT)`
  writes it. (The grid later got a 15-digit display: spec 03, section 3.2.) This is the same for any REAL source (CSV files too). Users write `round(sum(x), 2)`.
- `timestamptz` with the session time zone: SQLite date functions read the offset
  (`datetime('2026-03-08 18:30:00.123456+09:00')` → `2026-03-08 09:30:00`). But in a time zone with daylight
  saving time, text order is wrong around the change: with `America/Los_Angeles`, 08:30Z and 09:30Z are
  `01:30:00-07:00` and `01:30:00-08:00`, and `'…01:30:00-07:00' < '…01:00:00-08:00'` is false in text,
  although it is true in time. `unixepoch(x)` compares correctly. Time zones without DST (for example,
  `Asia/Tokyo`) have no problem.

### 6. Row limits and truncation

Console limit 1,000 unless noted (`keep + 1` rows are read when the SQL has no limit):

| SQL | Rows | Truncated | Time |
|---|---|---|---|
| `SELECT * FROM big` | 1,000 | yes | 0.06 s |
| `SELECT * FROM big LIMIT 1000` (a peek) | 1,000 | yes (rows = limit) | 0.06 s |
| `SELECT * FROM big LIMIT 50000` (the SQL limit wins) | 50,000 | yes | 0.17 s |
| `SELECT * FROM big WHERE id <= 1000` | 1,000 | **no** | 0.49 s |
| `SELECT * FROM big WHERE id <= 1001` | 1,000 | yes | 0.38 s |
| `SELECT * FROM big WHERE id <= 500 LIMIT 1000` | 500 | no | 0.45 s |
| `SELECT * FROM big FETCH FIRST 3 ROWS ONLY;` | 3 | yes | 0.06 s |
| `SELECT * FROM big ORDER BY score DESC` | 1,000 | yes | **6.70 s** |
| `SELECT * FROM big ORDER BY score DESC LIMIT 1000` | 1,000 | yes | 1.59 s |

- The console limit protects the client, not the server: without `LIMIT` in the SQL, the server still sorts
  all rows before the first row. A top-N query is 4 times faster with its own `LIMIT`. The console can show
  a hint when a truncated result had `ORDER BY` and no `LIMIT`.

sqlparser 0.64 (PostgreSQL dialect), `cargo test --lib limit -- --nocapture`:

- Detected: `LIMIT n`, `LIMIT n OFFSET m`, `OFFSET m LIMIT n`, `FETCH FIRST/NEXT n ROW(S) ONLY`,
  set operations (`… UNION ALL … LIMIT 5` → 5; a limit inside a parenthesized branch → none), CTEs,
  `(SELECT … LIMIT 5)`. Inner limits (subqueries, CTEs, LATERAL) are ignored.
- `LIMIT ALL` and `LIMIT NULL` → no limit. `LIMIT $1` and `LIMIT 10 * 2` → "not a literal" → the default limit applies.
- `FETCH FIRST n ROWS WITH TIES` → "not a literal" (changed after the review): the server can return more
  than n rows, so n is not the row count.
- PostgreSQL forms that parse: 32 of 34 tested (casts, JSON operators, `DISTINCT ON`, `FILTER`,
  `WITHIN GROUP`, `GROUPING SETS`, `TABLESAMPLE`, `WITH ORDINALITY`, dollar quotes, `E''`, `U&''`, …).
  Not parsed: `BETWEEN SYMMETRIC`, `xmlelement(name …)`, and `TABLE t`.
- When sqlparser cannot parse the SQL, Tabellica applies the default limit. This is always safe: the result
  is at most cut and marked truncated, never silently cut.

### 7. Workbook parameters

`params::to_positional` is a small lexer (no SQL parser). Unit tests and a live run:

```sql
-- in
SELECT id, ordered_at::date AS d, ':customer' AS literal, total FROM big /* :n */
WHERE ordered_at >= :month_start AND ordered_at < :month_end
  AND customer_id = :customer AND label <> $$:n$$ ORDER BY id LIMIT :n
-- out
SELECT id, ordered_at::date AS d, ':customer' AS literal, total FROM big /* :n */
WHERE ordered_at >= $1 AND ordered_at < $2
  AND customer_id = $3 AND label <> $$:n$$ ORDER BY id LIMIT $4
```

- Skipped correctly: `'…'` with `''`, `E'…\'…'`, `"…"` with `""`, `--`, nested `/* /* */ */`, `$$…$$`,
  `$tag$…$tag$`, `::`, `:=`, `a$b`. Non-ASCII names (`:名前`) work. The same name gets the same `$n`.
- Errors: an undeclared `:name`, `$1` in the SQL, an unterminated literal or comment.
- One ambiguity: an array slice with a column name (`arr[lo:hi]`) looks like the parameter `:hi`. It is an
  error ("not declared"), not a silent change. The user writes `arr[lo : hi]`.
- The values are bound with the declared types (`date` → `DATE`, `integer` → `INT8`, `text` → `TEXT`):
  - `ordered_at >= $1` with a `DATE` value works on a `timestamptz` column. The server converts the date at
    midnight **in the session time zone**.
  - `customer_id = $3` with `INT8` works on an `int4` column. `LIMIT $4` with `INT8` works.
  - A `text` value against an integer column fails on the server: `operator does not exist: integer = text`.
    The user declares the parameter as `integer`, or writes a cast (`:p::int`).
- `LIMIT :n` is "not a literal" for the limit detection. A workbook cell has no default limit, so the server
  limit applies and the extract is not marked truncated. (A console has no parameters.)

### 8. Workbook results under the SQLite authorizer (spec 11, open question 1)

`spike authz` uses the `Sandbox` of `tabellica-core`.

What the authorizer sees for `SELECT region, total FROM report`, where `report` is a temp view over the
result table `__arm_res_7`:

```
Select                                               accessor=None
Read { table: "__arm_res_7", column: "region" }  db=main  accessor=Some("report")
Read { table: "__arm_res_7", column: "total" }   db=main  accessor=Some("report")
Read { table: "report", column: "region" }       db=temp  accessor=None
Read { table: "report", column: "total" }        db=temp  accessor=None
Select                                               accessor=Some("report")
```

With the `Sandbox` of today:

| Case | Result |
|---|---|
| A. Temp view `report` over `__arm_res_7` | refused: reading table `__arm_res_7` |
| B. A real table, its name in the working set | read allowed, **but DML is also allowed** |
| C. An extract in the working set | read allowed, **but DML is also allowed** |
| D. `__arm_res_7` read directly | refused |

Conclusion: it works with a small extension of the `Sandbox`:

1. A **read-only set**: names that user SQL can read but not write (extracts, workbook results). Case C shows
   that extracts need this anyway.
2. Reads through a view: allow `Read` of an internal result table when the accessor is a view that Tabellica
   made for the running workbook, and allow `Read` of that view in the `temp` database.
3. Tabellica creates the temp views of a workbook (`CREATE TEMP VIEW report AS SELECT * FROM __arm_res_7`)
   just before a local cell of that workbook runs, and drops them after. The worker runs one statement at a
   time, so other tabs never see them. A view in `temp` hides a table with the same name in `main`, so a
   result name must not be the name of a source (the shared namespace already forbids it).

### 9. Loading an extract into the session database

`spike load` with the 10-million-row extract (1,058 MiB):

| Method | Time | Query `sum(total) WHERE customer_id = 7` |
|---|---|---|
| Copy into the session database (`CREATE TABLE … AS SELECT * FROM ext.data`) | 8.7 s, and the disk use doubles | 0.57 s |
| `ATTACH` the extract file | 0.1 ms | 0.57 s |

- `ATTACH` is free, and a read-only attach (`file:…?mode=ro`) refuses writes by itself. But the core sets
  `SQLITE_LIMIT_ATTACHED = 0` ([ADR-0009](../../docs/adrs/0009-sql-sandbox.md)), the authorizer allows reads
  only in `main`, and the bundled SQLite allows at most 10 attached databases (125 with
  `LIBSQLITE3_FLAGS=-DSQLITE_MAX_ATTACHED=125`). SQLite finds an unqualified table name in attached
  databases, so the table in the file must have the SQL name of the extract.
- This is a decision for M8-4 (spec 10, open question 7).
