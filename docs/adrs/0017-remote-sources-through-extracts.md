# ADR-0017: Connect to remote databases, and use their data only through extracts

- Status: Accepted
- Date: 2026-12-06

## Context

- The maintainer often makes one output from many data sources: more than one PostgreSQL instance, other
  external sources such as BigQuery, and local CSV and Excel files. Today this needs a database client
  (for example, DataGrip) for the remote data and Armarium for the files.
- The first release put "Connection to databases (for example, PostgreSQL)" out of scope
  ([01. Overview](../specs/01-overview.md), section 3.2).
- The main need is **extraction**: run a SELECT on a remote database, keep the result, and combine it with
  other data. Editing rows in a remote database (an UPDATE workflow with commits) is not important.
- The architecture of Armarium is built around local data in SQLite ([ADR-0003](0003-sqlite-as-engine.md),
  [ADR-0006](0006-working-copy-edit-model.md)). A remote database is different in almost every way: the data
  can be very large, the SQL dialect is different, there is no working copy, and there is no undo.
- One SQL text that joins a remote table and a local file (a "federated" query) is attractive, but it is
  hard to predict which part runs on the remote side and how many rows Armarium fetches.

## Decision

### 1. Data sources: one Local and one Remote for each connection

- Armarium has two kinds of data sources:
  - **Local**: the registered files, the scratch sources, and the extracts. Local SQL runs in SQLite, as today.
  - **Remote**: one for each **connection** (for example, `pg-prod`). Remote SQL runs on the remote server,
    in the dialect of that server. Armarium does not parse or rewrite it, except to find a top-level `LIMIT`
    (section 4).
- One SQL text runs on exactly one data source. Armarium never joins a remote table and a local table in
  one statement.

### 2. Extracts are the only bridge from Remote to Local

- The result of a remote SELECT always goes into an **extract**. An extract is a local source with a name.
  Local SQL uses it by that name, like a file (`SELECT … FROM orders_2026 JOIN sales …`).
- An extract remembers where it came from: the connection, the SQL text, the parameter values, the time of
  the fetch, the number of rows, and whether a limit cut the result.
- **Refresh** runs the same SQL again and **replaces** the extract. Running a console again with the same
  extract name also replaces it. A different name makes a new extract.
- An extract is **read-only**. Refresh would overwrite edits. To edit the data, the user makes an editable
  copy with "Duplicate as scratch".

### 3. Extracts are stored in SQLite files

- Each extract is one SQLite database file in `%LOCALAPPDATA%\Armarium\extracts\<workspaceId>\`. It holds
  the rows and a metadata table (the provenance of section 2, and the original type of each column).
- SQLite keeps NULL and the value types. A CSV file cannot keep them (the scratch format has this limit:
  [04. Workspace](../specs/04-workspace.md), section 6.3).
- Refresh writes a new file and replaces the old file atomically.
- Local SQL reads an extract through a read-only `ATTACH` of its file, not a copy (M8-0: 0.1 ms instead of
  8.7 s for 10 million rows, with the same query speed). The table in the file has the SQL name of the
  extract, so local SQL uses the name without a schema. For the changes to the sandbox, see the amendment of
  2026-12-06 in [ADR-0009](0009-sql-sandbox.md).

### 4. Row limits

| Where the SQL runs | Limit when the SQL has no top-level `LIMIT` |
|---|---|
| Remote, in a console | 1,000 rows. The user can change it for each console (for example, "All rows"). |
| Remote, in a workbook ([ADR-0018](0018-workbooks.md)) | No limit |
| Local | 1,000,000 rows in a result |

- If the SQL has a top-level `LIMIT`, that value wins.
- Armarium reads remote rows from a server cursor and stops at the limit. It reads one more row to know
  whether the result is complete. It does not rewrite the SQL.
- Armarium finds a top-level `LIMIT` with an SQL parser (sqlparser-rs, PostgreSQL dialect). If the parser
  cannot read the SQL, or the limit is not a number (`LIMIT $1`), the default limit applies. Thus a result
  can be cut and marked truncated, but never cut silently.
- An extract that stopped at a limit is marked **truncated**. The tree, the table tab, and every local
  result that uses the extract show the mark. One click ("Extract all rows") runs the SQL again with no
  limit.

### 5. Connections are read-only

- Armarium opens every remote session as read-only (for PostgreSQL, the startup option
  `default_transaction_read_only = on`).
- Armarium runs user SQL **only** as a query in a read-only transaction, through a cursor (for PostgreSQL,
  `BEGIN READ ONLY` and `DECLARE … CURSOR FOR <sql>`). A cursor accepts only a query, and the server refuses
  data-modifying `WITH` clauses in it. This is necessary: in a plain session, user SQL can run
  `SET default_transaction_read_only = off` (M8-0).
- A read-only transaction does not stop every side effect (for example, `pg_cancel_backend()` and
  `pg_advisory_lock()` still run). The documentation recommends a database role with only `SELECT`
  privileges.
- Statements that are not queries (`EXPLAIN`, `SHOW`) cannot run in a remote console in the first version.
- DML on a remote database is not in the first version. Later, a connection can get an explicit "Allow
  writes" setting, with a confirmation for each statement. We will write a separate ADR for it.

### 6. Connection settings and credentials

- Connection settings (name, host, port, database, user, TLS mode) are in `workspace.json`
  ([ADR-0012](0012-workspace-persistence.md)).
- Passwords are **not** in `workspace.json`. Armarium stores them in the Windows Credential Manager
  (the `keyring` crate).

### 7. PostgreSQL first

- The first remote type is PostgreSQL. The core defines a small trait for a remote type (connect, list
  schemas and tables, run a query with a cursor, cancel, map types). BigQuery and others come later as
  other implementations.
- The client library is the `postgres` crate (the synchronous wrapper of `tokio-postgres`). It runs its own
  small runtime inside the client, so the core API stays synchronous
  ([ADR-0004](0004-cargo-workspace-layout.md)). TLS uses rustls through `tokio-postgres-rustls`.
- Armarium reads rows in the **text format** (`DECLARE CURSOR` and `FETCH 10000` with the simple
  protocol). The server formats every type, so Armarium needs no binary decoder for each type and no time
  zone database. The spike measured it as fast as the binary format.

### 8. Results of the spike (M8-0)

The spike is in [`spikes/m8-0-postgres`](../../spikes/m8-0-postgres/README.md). Main numbers (PostgreSQL 17 on
the same machine, TLS on):

| Measurement | Result |
|---|---|
| 10 million rows, 8 columns, into an SQLite file | 16.8 s (596,000 rows/s), peak memory 85 MiB, file 1.06 GB |
| The same in the binary format | 19.3 s (519,000 rows/s), peak memory 85 MiB |
| Cancel while the server sorts | Ended 30 ms after the cancel request. The old extract stayed. |
| Console limit 1,000 on a scan | 0.06 s, marked truncated |
| sqlparser on 34 PostgreSQL query forms | 32 parsed. Not parsed: `BETWEEN SYMMETRIC` and `xmlelement(name …)`. `TABLE t` is also not parsed. In these cases the default limit applies. |

## Alternatives considered

| Alternative | Evaluation |
|---|---|
| A separate application for databases | Simpler to build. But the main value, a bridge between remote data and local files, is lost. The grid, the SQL editor, the export, and the MCP server would exist two times. |
| Federated SQL: one statement over remote and local tables, with extracts as a hidden cache | Fewest steps for the user. But it is hard to see which filters go to the remote server, a small change can fetch millions of rows, and two dialects mix in one text. It is also a large implementation. |
| Working copies of remote tables (the edit model of ADR-0006) | Remote tables can be too large to copy. A save would need a different design (transactions and conflicts on the server). |
| Store extracts as CSV, like scratch sources | Loses NULL and the types (timestamptz, numeric, jsonb). |
| Read rows in the binary format | Measured: not faster than text (M8-0). Needs a decoder for each type and a time zone database for `timestamptz`. Extension types have no decoder. |
| Rewrite the SQL to add `LIMIT` | The server could stop earlier. But Armarium would change the SQL of the user, and the change is not always correct (set operations, `FETCH FIRST`, parenthesized queries). |
| Run local SQL with DuckDB and its PostgreSQL extension | DuckDB can read PostgreSQL directly. But it is a second SQL engine next to SQLite, with a different sandbox and edit model ([ADR-0003](0003-sqlite-as-engine.md), [ADR-0009](0009-sql-sandbox.md)). |

## Consequences

### Good

- The user always knows where SQL runs and what data moves. The only movement is "remote result → extract".
- The local engine, the sandbox, and the edit model do not change. An extract is one more kind of local source.
- Extracts keep their provenance, so a result can be refreshed and explained later.
- A read-only connection and a default row limit make mistakes on production databases unlikely.

### Bad

- The user takes an extra step (extract, then join), compared with a federated query.
- Extracts use disk space. A large extract takes time to fetch again.
- A row limit can cut an extract. The truncated mark must be visible everywhere, or local results can be
  silently wrong.
- Armarium must handle network errors, timeouts, TLS, and credentials. Today it has none of these.
- The console limit protects the client, not the server. Without `LIMIT` in the SQL, the server can still
  sort all rows before it sends the first row (M8-0: 6.7 s for `ORDER BY` over 10 million rows, 1.6 s with
  `LIMIT 1000`).
- `EXPLAIN` and other statements that are not queries are not available in a remote console.

## Amendments

### 2026-12-07: A refresh writes a new file and does not replace the old file

- Section 3 says that Refresh "replaces the old file atomically". This changes. Each fetch writes a new file
  (`<extractId>-<generation>.db`), and then Armarium changes the path of the source in `workspace.json`.
- Reason: on Windows, a file that SQLite has open cannot be replaced. The GUI can detach the file on its own
  connections, but the MCP server is a different process and can have the same file attached. A refresh would
  then fail.
- The change of `workspace.json` is atomic ([ADR-0012](0012-workspace-persistence.md)), so a reader sees the old
  extract or the new extract, never a part of one.
- Cost: an old file can stay on the disk until no process uses it. The cleanup at the start of the GUI deletes it.
