# 10. Remote sources and extracts

- Status: Draft (implemented in M8 and M9; [ADR-0017](../adrs/0017-remote-sources-through-extracts.md) is Accepted)
- Last updated: 2026-12-07

## 1. Overview

Tabellica can connect to remote databases. The first remote type is PostgreSQL. The focus is **extraction**:
the user runs a SELECT on a remote database, keeps the result as an **extract**, and combines extracts with
local files in local SQL. Editing remote data is not in the first version.

Repeated jobs (for example, a monthly report) go into workbooks. See [11. Workbooks](11-workbooks.md).

The spike M8-0 checked the open points of this document. See
[`spikes/m8-0-postgres`](../../spikes/m8-0-postgres/README.md) for the code and the measurements.

## 2. Terms

| Term | Meaning |
|---|---|
| Connection | The settings to reach one remote database (for example, `pg-prod`). |
| Data source | Where SQL runs. **Local** (SQLite: files, scratch sources, extracts) or one **Remote** data source for each connection. |
| Console | A tab with an SQL editor that belongs to one data source. There can be more than one console for each data source. |
| Extract | A local, read-only table that holds the result of a remote SELECT, with its provenance. |
| Provenance | Where an extract came from: connection, SQL text, parameter values, fetch time, number of rows, truncated or not. |
| Peek extract | An extract that a double-click on a remote table makes (section 5.6). |
| Truncated | An extract that stopped at a row limit. More rows can exist on the remote side. |

## 3. Connections

### 3.1 Settings

| Setting | Notes |
|---|---|
| Name | Unique in the workspace. Letters, digits, `-`, and `_`. `local` is reserved. Workbooks refer to a connection by this name. |
| Type | `postgres` (first version) |
| Host, port, database, user | Port default: 5432 |
| TLS mode | `disable`, `prefer`, `require`, `verify-full` (default: `prefer`) |
| CA file | Optional. A PEM file with more trusted CA certificates, for `verify-full` with a private CA. |
| Time zone | The session `TimeZone` (default: the time zone of the PC). For example, `UTC`. |
| Default row limit | For consoles of this connection (default: 1,000; section 6) |

- "+ Connection" on the toolbar opens the connection dialog. It has "Test connection".
- The password is stored in the Windows Credential Manager (`keyring` crate), with the service name
  `Tabellica` and the connection ID as the key. It is never in `workspace.json` and never in a log.
  Passwords that Armarium stored under the service name `Armarium` move to the new name when Tabellica
  first reads them ([ADR-0019](../adrs/0019-rename-to-tabellica.md)).
- SSH tunnels, other authentication methods (for example, IAM), and other remote types come later.

### 3.2 Persistence

`workspace.json` gets a new list, `connections`. The schema version becomes 2, because an older Tabellica cannot
read a source with `"kind": "extract"` ([ADR-0012](../adrs/0012-workspace-persistence.md), amendment of 2026-12-07).

```json
{
  "connections": [
    {
      "id": "0193a2b1-...",
      "name": "pg-prod",
      "kind": "postgres",
      "host": "db.example.internal",
      "port": 5432,
      "database": "shop",
      "user": "readonly",
      "tlsMode": "require",
      "caFile": null,
      "timeZone": null,
      "rowLimit": 1000
    }
  ]
}
```

### 3.3 Session

- Client: the `postgres` crate with rustls (`tokio-postgres-rustls`). TLS modes as in libpq: `prefer` and
  `require` do not check the certificate; `verify-full` checks the chain and the host name. A connection can
  name an extra CA file (PEM) for a private CA.
- Tabellica opens each remote session with these startup options:

  | Option | Value | Why |
  |---|---|---|
  | `default_transaction_read_only` | `on` | Read-only from the first statement |
  | `application_name` | `Tabellica` | The server administrator can see the client |
  | `DateStyle` | `ISO` | Same date text on every server |
  | `IntervalStyle` | `postgres` | Same interval text on every server |
  | `bytea_output` | `hex` | `\x…` text |
  | `extra_float_digits` | `3` | Exact text of float values: the shortest exact text on PostgreSQL 12 and later, 17 digits on older servers |
  | `TimeZone` | The time zone of the PC (IANA name), or the connection setting | Text of `timestamptz` (section 5.3) |

- Tabellica runs user SQL only as a query: `BEGIN READ ONLY`, then `DECLARE __arm_cursor NO SCROLL CURSOR FOR
  <sql>`, then `FETCH FORWARD 10000` until the end or the limit, then `ROLLBACK`. It never runs user SQL
  directly in the session, because direct SQL could run `SET default_transaction_read_only = off`.
- A statement that tries to write fails on the server (`cannot execute … in a read-only transaction`), or
  the cursor refuses it (a statement that is not a query, a data-modifying `WITH`). Tabellica shows the
  server error.
- Tabellica keeps one session for each connection while a console or a workbook uses it, and closes it after
  5 minutes without use.
- Cancel does two things: it sends a cancel request to the server (PostgreSQL: `CancelRequest`), and it
  stops the fetch loop before the next batch. The old extract stays (section 5.2).

## 4. Consoles

- A console belongs to exactly one data source. The tab shows the data source with a color mark
  (Local: blue, Remote: orange) and the name (`pg-prod · console 1`).
- The toolbar of a console shows "Runs on: <data source>". For a remote console it also shows "read-only".
- "New console ▾" on the toolbar, and the context menu of a connection in the tree, open a new console.

### 4.1 Remote console

- The run button is "▶ Extract" (Ctrl+Enter).
- "Extract to" is the name of the extract. The default is `<connection>_extract_N`. Running the console again
  with the same name **replaces** that extract. A new name makes a new extract.
- "Row limit": the limit for this console (section 6). Choices: the connection default, 10,000, "All rows".
- More than one statement in the text: Tabellica runs only the statement at the cursor, or the selected text.
  One run makes one extract.
- After the run, the console shows a message ("Extracted 48,213 rows into `orders_2026` · 1.8 s"), a preview of
  the first rows, "Open as table", and "Use in Local console" (inserts the name at the cursor of the last
  Local console).
- The console cannot run DML on the remote database (section 3.3).
- The console runs only queries (`SELECT`, `VALUES`, `WITH … SELECT`). `EXPLAIN`, `SHOW`, and other
  statements are not available in the first version.
- If the result is truncated and the SQL has `ORDER BY` but no `LIMIT`, the console shows a hint: "Add
  LIMIT to the SQL. The server sorts all rows before it sends the first row."
- If the server reports the position of an error, the cursor of the editor moves there.
- "Add to workbook…" moves the query into a workbook (M9, [11. Workbooks](11-workbooks.md), section 6).

### 4.2 Local console

- For local SQL, see [07. SQL](07-sql.md). It sees files, scratch sources, and extracts.
- It cannot reach a remote database. To use new remote data, the user makes an extract first.
- If a result uses a truncated extract, the result shows the truncated warning (section 5.5).

## 5. Extracts

### 5.1 Names

- An extract has an SQL name, by the rules of [ADR-0010](../adrs/0010-sql-naming.md). Files, scratch sources,
  and extracts share one namespace.
- If the name is used by a file or a scratch source, or by an extract with another owner, Tabellica refuses it.
  The user chooses another name.

### 5.2 Storage

- Each extract is one SQLite file: `%USERPROFILE%\.tabellica\data\extracts\<workspaceId>\<extractId>-<generation>.db`.
  The generation is a number that grows with each fetch.
- The file has the data table and a metadata table (provenance and the original type of each column).
- Tabellica never overwrites the file of an extract. Each fetch writes a file with a new generation, and then
  Tabellica changes the path in `workspace.json`. This change is the atomic replacement. If the fetch fails or the
  user cancels it, Tabellica deletes the new file, and the old extract stays.
- Reason: on Windows, a file that SQLite has open cannot be replaced or deleted. Tabellica can detach a file on its
  own connections, but not in another process. The MCP server can have the same extract attached.
- After the path changes, each process attaches the new file before its next read of the extract, and detaches the
  old file. A query that runs at that time finishes with the old file. Open grids then read the new data.
- Tabellica deletes the old file when no process uses it. If the delete fails, the cleanup at the next start of the
  GUI deletes the files in the directory that no source uses. The cleanup does not touch a file that a running
  fetch writes.
- The fetch thread sends batches of 10,000 rows through a bounded channel to a writer thread. The writer
  inserts them into the new file in one transaction, with `journal_mode = OFF` (nobody reads the file before
  the rename). The memory does not grow with the number of rows (M8-0: 85 MiB peak for 10 million rows).
- The status bar shows the progress: the number of rows so far.
- The workspace lists an extract as a source with `"kind": "extract"`, its path, its SQL name, and its owner
  (a console, a peek, or a workbook ID). The provenance is in the extract file.
- Local SQL reads an extract through a read-only `ATTACH` of its file (open question 7). The data table in the
  file has the SQL name of the extract, so SQL uses the name without a schema. "Rename" renames the table in
  the file too. If the two names are different (for example, after a crash), Tabellica renames the table in the file
  when it reads the extract.
- Tabellica attaches extracts on demand. Before a statement runs, it attaches the extracts that the statement
  reads, and it detaches extracts that were not used recently when it needs a free slot. A
  statement can read at most 10 extracts: the default `SQLITE_MAX_ATTACHED` of the bundled SQLite. A build
  flag cannot raise this limit, because `cargo install` ([ADR-0015](../adrs/0015-cargo-install-distribution.md)) does
  not apply the build settings of the repository. A statement that names more extracts fails with an error
  that gives the limit.

### 5.3 Types

Tabellica maps the PostgreSQL type of each column to an SQLite storage class and a logical type. It keeps the
original type name in the metadata, and the table tab shows it in the column header. The input is the
PostgreSQL text output of each value, with the session options of section 3.3.

| PostgreSQL | Stored as | Logical type | Example |
|---|---|---|---|
| `boolean` | INTEGER (0, 1) | Boolean | `1` |
| `smallint`, `integer`, `bigint` | INTEGER | Integer | `42` |
| `real`, `double precision` | REAL. `NaN` → TEXT `NaN` (SQLite stores a NaN REAL as NULL). | Real | `0.5`, `Inf` |
| `numeric` | Each value: no decimal point and fits in 64 bits → INTEGER; a decimal point and at most 15 significant digits → REAL; else TEXT with the exact digits (also `NaN`). | Real | `42`, `1234.5`, `12345678901234567890123.456789` |
| `text`, `varchar`, `char`, `uuid`, enum types | TEXT | Text | `happy` |
| `date` | TEXT (`YYYY-MM-DD`) | Date | `2026-12-31`, `infinity` |
| `timestamp` | TEXT (`YYYY-MM-DD HH:MM:SS[.ffffff]`) | DateTime | `2026-01-02 03:04:05` |
| `timestamptz` | TEXT with the offset of the session time zone (`+HH:MM`) | DateTime | `2026-03-08 18:30:00.123456+09:00` |
| `json`, `jsonb` | TEXT (JSON, as the server writes it; `jsonb` is normalized) | Text | `{"a": [1, 2], "b": 1}` |
| Arrays | TEXT (JSON array). Numbers and booleans of the elements stay JSON numbers and booleans. Bounds other than 1 are lost. | Text | `[["a","b\"q"],["c,d",null]]` |
| `bytea` | TEXT (`\x` and hex) | Text | `\xdeadbeef` |
| Other types (`interval`, `inet`, `time`, `money`, …) | TEXT (the PostgreSQL text output) | Text | `1 day 02:03:04` |

- NULL stays NULL.
- The date and time text uses a space between the date and the time, as the other sources of Tabellica do.
  SQLite date functions read it, with the offset (`datetime('2026-03-08 18:30:00+09:00')` →
  `2026-03-08 09:30:00`).
- In a time zone with daylight saving time, the text order of `timestamptz` values is wrong for one hour
  around the change (`01:30-07:00` is before `01:00-08:00`). Compare with `unixepoch(x)` in such a case. The
  connection can set `TimeZone` to `UTC` to avoid it.
- REAL values have binary noise in sums (`0.1 + 0.2` → `0.30000000000000004`), as for other sources. Users
  write `round(sum(x), 2)` for a fixed number of decimals. The grid shows at most 15 significant digits
  (open question 8), so the noise of a sum is not visible there.
- A `numeric` column can have INTEGER, REAL, and TEXT values together, and the data table declares no type
  for it (no affinity). SQLite sorts and compares TEXT after all numbers, so the few TEXT values (more than 15
  significant digits) are wrong in comparisons, sorting, `min`, and `max`. Example: the TEXT
  `-12345678901234.567` is greater than `1000`. This is the cost of storing the exact digits. Users write
  `CAST(x AS REAL)` when they compare such a column.

### 5.4 Operations

| Operation | Result |
|---|---|
| Open (click in the tree) | A table tab, read-only. The top of the tab shows the provenance. |
| Refresh | Run the same SQL with the same parameter values again, and replace the extract. |
| Open source console | Open the console (or the workbook) that owns the extract. If the console is closed, Tabellica opens it again with the SQL, the name, and the row limit of the extract. |
| Duplicate as scratch | Make an editable scratch source with the same rows ([04. Workspace](04-workspace.md), section 6). |
| Export… | As for other tables. |
| Rename | Change the SQL name. For a workbook extract, the directive of its cell changes too. The SQL of other cells does not change. |
| Delete extract | Remove it from the workspace and delete its file. Tabellica asks the user to confirm. |

- Grid edits and DML on an extract are refused. The message points to "Duplicate as scratch".

### 5.5 Truncated extracts

- An extract is truncated when the fetch stopped at a row limit (section 6).
- The tree shows "1,000+ truncated" next to the name. The table tab shows a warning: "Truncated: 1,000 of more
  rows. Totals and joins with this extract can be wrong." with "Extract all rows" and "Count rows on
  <connection>".
- "Extract all rows" runs the SQL again without its top-level `LIMIT` and without a row limit, and replaces the
  extract. An `OFFSET` stays. Tabellica keeps the new SQL text in the provenance.
- "Count rows on <connection>" runs `SELECT count(*)` over the SQL without its top-level `LIMIT`. It does not change
  the extract.
- If Tabellica cannot parse the SQL, it does not guess: both operations fail, and the message points to the source
  console.
- A local result that reads a truncated extract shows the same warning above the result.

### 5.6 Peek extracts

- A double-click on a remote table in the tree opens a console of that connection with
  `SELECT * FROM <schema>.<table> LIMIT 1000;` and runs it at once.
- The extract name is `<connection>__<table>` (for example, `pg_prod__orders`). Each peek of the same table
  replaces it. "Rename to keep…" turns it into a normal extract.

## 6. Row limits

| Where the SQL runs | Limit when the SQL has no top-level `LIMIT` |
|---|---|
| Remote console | The console setting. Default: the connection default (1,000). |
| Remote cell in a workbook | No limit (the cell can set one) |
| Local (console or workbook cell) | 1,000,000 rows in a result |

- If the SQL has a top-level `LIMIT` (or `FETCH FIRST … ONLY`), that value wins. `FETCH FIRST … WITH TIES` can
  return more rows than its count, so Tabellica treats it as a limit that is not a number (see below).
- Tabellica reads remote rows from a cursor and stops after the limit. It reads one more row to know whether the
  result is complete. It does not rewrite the SQL.
- When the SQL has its own `LIMIT` and the result has exactly that many rows, the extract is also marked
  truncated, because more rows can exist.
- Tabellica finds the top-level limit with sqlparser-rs (PostgreSQL dialect):
  - A limit in a subquery, a CTE, or a parenthesized branch of a set operation is not top-level.
    `… UNION ALL … LIMIT 5` has a top-level limit. `(SELECT … LIMIT 5)` alone also has one.
  - `LIMIT ALL` and `LIMIT NULL` mean no limit.
  - A limit that is not a number (`LIMIT $1`, `LIMIT 10 * 2`, `FETCH … PERCENT`), or SQL that sqlparser cannot
    parse: the default limit of the console or the cell applies. The result can be cut and marked
    truncated, but never cut silently.
- The limit protects the client, not the server. Without `LIMIT` in the SQL, an `ORDER BY` still sorts all
  rows on the server (section 4.1, the hint).

## 7. UI

### 7.1 Layout

```
┌────────────────────────────────────────────────────────────────────────────┐
│ Tabellica  [+ Add file] [+ Connection] [New console ▾]           Search…    │
├────────────────────────┬───────────────────────────────────────────────────┤
│ LOCAL                  │ Tabs: [● Local · 1] [● pg-prod · 1]               │
│ ▾ Files                │       [▦ orders_2026] [monthly_report]            │
│   sales.csv            ├───────────────────────────────────────────────────┤
│   ▸ budget.xlsx        │ Runs on: pg-prod · read-only   [▶ Extract]        │
│ ▾ Extracts             │ Extract to [orders_2026]  Row limit [All rows ▾]  │
│   orders_2026   wb     ├───────────────────────────────────────────────────┤
│   pg_prod__orders 1k+  │ SELECT id, customer_id, ordered_at, total         │
│ ▸ Scratch              │ FROM orders WHERE ordered_at >= '2026-01-01';     │
│ WORKBOOKS              ├───────────────────────────────────────────────────┤
│   monthly_report       │ Extracted 48,213 rows into orders_2026 · 1.8 s    │
│ REMOTE                 │ [Open as table] [Use in Local console]            │
│ ▾ pg-prod  read-only   │  id    | customer_id | ordered_at                 │
│   ▾ public             │  10231 | 884         | 2026-01-02 09:14           │
│     orders             │  …                                                │
│ ▸ pg-auth              │                                                   │
├────────────────────────┴───────────────────────────────────────────────────┤
│ Status bar                                                                 │
└────────────────────────────────────────────────────────────────────────────┘
```

- The tree has three groups: **LOCAL** (Files, Extracts, Scratch), **WORKBOOKS**, and **REMOTE**
  (connection → schema → table and view).
- Table tabs and console tabs are separate tabs. The split "grid above, SQL below" of today's right pane
  is replaced by console tabs. A file table tab shows only the grid.
- An extract in the tree shows its owner or its state on the right (`monthly_report`, `1,000+ truncated`).

### 7.2 Wireframes

These images come from the design discussion (2026-12-06). They show the intent, not the final look.

| Screen | Image |
|---|---|
| Remote console | [a1-remote-console.png](wireframes/a1-remote-console.png) |
| Local console | [a2-local-console.png](wireframes/a2-local-console.png) |
| Table tab of an extract | [a3-extract-table.png](wireframes/a3-extract-table.png) |
| Peek extract, truncated | [a4-peek-extract-truncated.png](wireframes/a4-peek-extract-truncated.png) |

## 8. MCP server

- First version: extracts are local tables, so the existing tools (`list_sources`, `describe_table`,
  `read_rows`, `query`) can read them. `list_sources` shows `kind: "extract"`, the connection, the fetch time,
  and `truncated`.
- The MCP server does not connect to remote databases in the first version. Later, an option such as
  `--allow-connection <name>` can allow an `extract` tool and a `run_workbook` tool for named connections only.

## 9. Security

- Remote sessions are read-only, and user SQL runs only through a cursor in a read-only transaction (section 3.3).
  The default row limit protects the client.
- A read-only transaction does not stop every side effect: functions such as `pg_cancel_backend()`,
  `pg_notify()`, and `pg_advisory_lock()` still run. The connection dialog and the documentation recommend a
  database role with only `SELECT` privileges.
- Credentials are only in the Windows Credential Manager.
- Logs contain the connection name and the SQL text only at the debug level. They never contain passwords or
  row data ([02. Architecture](02-architecture.md), section 8).
- Remote SQL is checked by the server and by the read-only session, not by the authorizer.
- The local sandbox ([ADR-0009](../adrs/0009-sql-sandbox.md)) gets a **read-only set**: tables that user SQL
  can read but not write. Extracts are in it. (M8-0 showed that an extract in the working set of today
  accepts DML.)

## 10. Open questions

| # | Question | Status |
|---|---|---|
| 1 | `numeric`: REAL loses digits after about 15 significant digits. | **Decided (M8-0)**: each value: no decimal point and fits in i64 → INTEGER; at most 15 significant digits → REAL; else TEXT with the exact digits (section 5.3). The stored values lose no digits. A `numeric(p,s)` column with p ≤ 15 and s > 0 is always REAL; with s = 0 it is always INTEGER. Comparisons and sorting can be wrong when one column has TEXT values too (section 5.3). |
| 2 | `bytea` | **Decided (M8-0)**: TEXT with hex (`\x…`), from `bytea_output = hex`. |
| 3 | Time zone of `timestamptz` text | **Decided (M8-0)**: the session `TimeZone` is the time zone of the PC; a connection setting can change it (for example, to `UTC`). The text has the offset. In time zones with DST, text order is wrong for one hour around the change (section 5.3). On Windows, M8-2 maps the Windows time zone ID to an IANA name. |
| 4 | Very large extracts (tens of millions of rows) | **Measured (M8-0)**: 10 million rows in 16.8 s at 85 MiB peak memory (section 5.2). The file is about 1 GB. Progress shows the number of rows. |
| 5 | Cache of the remote schema for the tree and for completion | **Decided (2026-12-06)**: Tabellica reads the schemas and tables of a connection when the user expands it in the tree. "Refresh schema" in the context menu of the connection reads them again. The cache is in memory only; it is not saved. |
| 6 | PostgreSQL client crate (`postgres` / `tokio-postgres`, TLS library) | **Decided (M8-0)**: `postgres` (synchronous), `tokio-postgres-rustls`, rustls with the `ring` provider (builds without cmake or NASM). rustls marks `ring` as deprecated (no post-quantum key exchange): check `aws-lc-rs` on the Windows CI in M8-2. Text format through `DECLARE CURSOR` and `FETCH` (section 3.3). |
| 7 | How local SQL reads an extract: copy into the session database, or `ATTACH` the extract file | **Decided (2026-12-06)**: read-only `ATTACH` (section 5.2). M8-0, 10 million rows: copy 8.7 s and double disk use; `ATTACH` 0.1 ms with the same query speed. The sandbox changes are in the amendment of 2026-12-06 of [ADR-0009](../adrs/0009-sql-sandbox.md). |
| 8 | Grid display of REAL values (`0.30000000000000004`) | **Decided (2026-12-06)**: the grid shows at most 15 significant digits (`0.3`). The cell editor, copy, export, and MCP keep the full text. This applies to all sources, not only extracts ([03. UI](03-ui.md), section 3.2). The shortest exact text (Ryu, Dragonbox) does not help: it is `0.30000000000000004` too. |
