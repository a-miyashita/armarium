# ADR-0017: Connect to remote databases, and use their data only through extracts

- Status: Proposed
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

### 4. Row limits

| Where the SQL runs | Limit when the SQL has no top-level `LIMIT` |
|---|---|
| Remote, in a console | 1,000 rows. The user can change it for each console (for example, "All rows"). |
| Remote, in a workbook ([ADR-0018](0018-workbooks.md)) | No limit |
| Local | 1,000,000 rows in a result |

- If the SQL has a top-level `LIMIT`, that value wins.
- Armarium reads remote rows from a cursor and stops at the limit. It does not rewrite the SQL.
- An extract that stopped at a limit is marked **truncated**. The tree, the table tab, and every local
  result that uses the extract show the mark. One click ("Extract all rows") runs the SQL again with no
  limit.

### 5. Connections are read-only

- Armarium opens every remote session as read-only (for PostgreSQL, `default_transaction_read_only = on`).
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
- The client library is a decision for a spike (candidates: `postgres` / `tokio-postgres` with rustls).
  The core API stays synchronous ([ADR-0004](0004-cargo-workspace-layout.md)).

## Alternatives considered

| Alternative | Evaluation |
|---|---|
| A separate application for databases | Simpler to build. But the main value, a bridge between remote data and local files, is lost. The grid, the SQL editor, the export, and the MCP server would exist two times. |
| Federated SQL: one statement over remote and local tables, with extracts as a hidden cache | Fewest steps for the user. But it is hard to see which filters go to the remote server, a small change can fetch millions of rows, and two dialects mix in one text. It is also a large implementation. |
| Working copies of remote tables (the edit model of ADR-0006) | Remote tables can be too large to copy. A save would need a different design (transactions and conflicts on the server). |
| Store extracts as CSV, like scratch sources | Loses NULL and the types (timestamptz, numeric, jsonb). |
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
