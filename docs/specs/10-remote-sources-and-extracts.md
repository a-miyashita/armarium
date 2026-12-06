# 10. Remote sources and extracts

- Status: Draft (proposal; depends on [ADR-0017](../adrs/0017-remote-sources-through-extracts.md), which is Proposed)
- Last updated: 2026-12-06

## 1. Overview

Armarium can connect to remote databases. The first remote type is PostgreSQL. The focus is **extraction**:
the user runs a SELECT on a remote database, keeps the result as an **extract**, and combines extracts with
local files in local SQL. Editing remote data is not in the first version.

Repeated jobs (for example, a monthly report) go into workbooks. See [11. Workbooks](11-workbooks.md).

When ADR-0017 is accepted, these documents change:

- [01. Overview](01-overview.md), section 3.2: remove "Connection to databases" from the out-of-scope list.
- [03. UI](03-ui.md): the tree, the tabs, and the SQL editor change as in section 7 of this document.
- [07. SQL](07-sql.md), section 4.1: a local SELECT keeps at most 1,000,000 rows in its result (section 6).
- [04. Workspace](04-workspace.md), section 5.1: the new fields of section 3.2 and 5.2.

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
| Default row limit | For consoles of this connection (default: 1,000; section 6) |

- "+ Connection" on the toolbar opens the connection dialog. It has "Test connection".
- The password is stored in the Windows Credential Manager (`keyring` crate), with the connection ID as the
  key. It is never in `workspace.json` and never in a log.
- SSH tunnels, other authentication methods (for example, IAM), and other remote types come later.

### 3.2 Persistence

`workspace.json` gets a new optional list. The schema version stays 1 ([ADR-0012](../adrs/0012-workspace-persistence.md)).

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
      "rowLimit": 1000
    }
  ]
}
```

### 3.3 Session

- Armarium opens each remote session as read-only (`SET default_transaction_read_only = on`) and sets
  `application_name = 'Armarium'`.
- A statement that tries to write fails on the server. Armarium shows the server error.
- Armarium keeps one session for each connection while a console or a workbook uses it, and closes it after
  some idle time.
- Cancel sends a cancel request to the server (PostgreSQL: `CancelRequest`).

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
- More than one statement in the text: Armarium runs only the statement at the cursor, or the selected text.
  One run makes one extract.
- After the run, the console shows a message ("Extracted 48,213 rows into `orders_2026` · 1.8 s"), a preview of
  the first rows, "Open as table", and "Use in Local console" (inserts the name at the cursor of the last
  Local console).
- The console cannot run DML on the remote database (section 3.3).
- "Add to workbook…" moves the query into a workbook ([11. Workbooks](11-workbooks.md), section 6).

### 4.2 Local console

- Same as the SQL editor of today ([07. SQL](07-sql.md)). It sees files, scratch sources, and extracts.
- It cannot reach a remote database. To use new remote data, the user makes an extract first.
- If a result uses a truncated extract, the result shows the truncated warning (section 5.5).

## 5. Extracts

### 5.1 Names

- An extract has an SQL name, by the rules of [ADR-0010](../adrs/0010-sql-naming.md). Files, scratch sources,
  and extracts share one namespace.
- If the name is used by a file or a scratch source, or by an extract with another owner, Armarium refuses it.
  The user chooses another name.

### 5.2 Storage

- Each extract is one SQLite file: `%LOCALAPPDATA%\Armarium\extracts\<workspaceId>\<extractId>.db`.
- The file has the data table and a metadata table (provenance and the original type of each column).
- Armarium writes a new file and replaces the old file atomically. If the fetch fails or the user cancels it,
  the old extract stays.
- The workspace lists an extract as a source with `"kind": "extract"`, its path, its SQL name, and its owner
  (a console, or a workbook path). The provenance is in the extract file.
- When local SQL uses an extract, Armarium loads it into the session database, as it does for a file.

### 5.3 Types

Armarium maps the PostgreSQL type of each column to an SQLite storage class and a logical type. It keeps the
original type name in the metadata, and the table tab shows it in the column header.

| PostgreSQL | Stored as | Logical type |
|---|---|---|
| `boolean` | INTEGER (0, 1) | Boolean |
| `smallint`, `integer`, `bigint` | INTEGER | Integer |
| `real`, `double precision` | REAL | Real |
| `numeric` | See open question 1 | Real or Text |
| `text`, `varchar`, `char`, `uuid`, enum types | TEXT | Text |
| `date` | TEXT (`YYYY-MM-DD`) | Date |
| `timestamp` | TEXT (ISO 8601) | DateTime |
| `timestamptz` | TEXT (ISO 8601 with offset) | DateTime |
| `json`, `jsonb` | TEXT (JSON) | Text |
| Arrays | TEXT (JSON array) | Text |
| Other types | TEXT (the PostgreSQL text output) | Text |

- NULL stays NULL.

### 5.4 Operations

| Operation | Result |
|---|---|
| Open (click in the tree) | A table tab, read-only. The top of the tab shows the provenance. |
| Refresh | Run the same SQL with the same parameter values again, and replace the extract. |
| Open source console | Open the console (or the workbook) that owns the extract. |
| Duplicate as scratch | Make an editable scratch source with the same rows ([04. Workspace](04-workspace.md), section 6). |
| Export… | As for other tables. |
| Rename | Change the SQL name. For a workbook extract, the workbook file changes too. |
| Delete extract | Remove it from the workspace and delete its file. Armarium asks the user to confirm. |

- Grid edits and DML on an extract are refused. The message points to "Duplicate as scratch".

### 5.5 Truncated extracts

- An extract is truncated when the fetch stopped at a row limit (section 6).
- The tree shows "1,000+ truncated" next to the name. The table tab shows a warning: "Truncated: 1,000 of more
  rows. Totals and joins with this extract can be wrong." with "Extract all rows" and "Count rows on
  <connection>".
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

- If the SQL has a top-level `LIMIT` (or `FETCH FIRST`), that value wins.
- Armarium reads remote rows from a cursor and stops after the limit. It reads one more row to know whether the
  result is complete. It does not rewrite the SQL.
- When the SQL has its own `LIMIT` and the result has exactly that many rows, the extract is also marked
  truncated, because more rows can exist.

## 7. UI

### 7.1 Layout

```
┌────────────────────────────────────────────────────────────────────────────┐
│ Armarium  [+ Add file] [+ Connection] [New console ▾]           Search…    │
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

- Remote sessions are read-only (section 3.3). The default row limit protects the client and the server.
- Credentials are only in the Windows Credential Manager.
- Logs contain the connection name and the SQL text only at the debug level. They never contain passwords or
  row data ([02. Architecture](02-architecture.md), section 8).
- The local sandbox ([ADR-0009](../adrs/0009-sql-sandbox.md)) does not change. Remote SQL is checked by the
  server and by the read-only session, not by the authorizer.

## 10. Open questions

| # | Question | Proposal |
|---|---|---|
| 1 | `numeric`: REAL loses digits after about 15 significant digits. TEXT keeps them, but SUM on TEXT is REAL anyway. | Integer `numeric` that fits in i64 → INTEGER; others → REAL; keep the text in the metadata only if a spike shows a need. |
| 2 | `bytea` | TEXT with hex (`\x…`) in the first version. |
| 3 | Time zone of `timestamptz` text | Set the session `TimeZone` to the time zone of the PC. A connection setting can change it. |
| 4 | Very large extracts (tens of millions of rows) | Stream into the SQLite file in batches. Show progress and the number of rows. Measure in a spike. |
| 5 | Cache of the remote schema for the tree and for completion | Load on expand. "Refresh schema" in the context menu. |
| 6 | PostgreSQL client crate (`postgres` / `tokio-postgres`, TLS library) | Decide in a spike (M8-0). |
