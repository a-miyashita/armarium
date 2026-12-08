# ADR-0009: Limit SQL to queries and DML

- Status: Accepted
- Date: 2026-10-11

## Context

- The user wants to "aggregate and transform data with standard SQL (DML)".
- Through MCP, AI agents write SQL. Their input can possibly contain a prompt injection.
- `DROP`, `ALTER`, `VACUUM`, and writes to internal tables must not break the edit model ([ADR-0006](0006-working-copy-edit-model.md)).
- If SQL can create a database file at any path with `ATTACH`, SQL can write to the file system.

## Decision

We limit SQL in several layers. The main layer is the SQLite authorizer callback (`sqlite3_set_authorizer`).

### 1. Allow list in the authorizer

Armarium enables the authorizer when it prepares user SQL. The authorizer allows only these operations:

| Action code | Condition |
|---|---|
| `SQLITE_SELECT`, `SQLITE_RECURSIVE` | Always allowed |
| `SQLITE_READ` | The target is a working table or a query result table. |
| `SQLITE_INSERT`, `SQLITE_UPDATE`, `SQLITE_DELETE` | The target is a working table. An `UPDATE` of the `rowid` column is refused. |
| `SQLITE_FUNCTION` | The function is on the allow list. (Armarium does not include `load_extension` and similar functions at all.) |
| The operations above, when the trigger name argument is an Armarium internal trigger | Reads and writes of internal tables (`__arm_*`) are allowed. |

- The authorizer refuses all other operations: `CREATE`, `DROP`, `ALTER`, `ATTACH`, `DETACH`, `PRAGMA`, `TRANSACTION`, `SAVEPOINT`, `ANALYZE`, `REINDEX`, creation of virtual tables, and others.
- The authorizer also refuses `VACUUM` (to protect `rowid`).
- A refusal causes an SQLite error (`not authorized`). Armarium returns it as `SQL_FORBIDDEN`.

### 2. Connection settings

- Enable `SQLITE_DBCONFIG_DEFENSIVE` (prevents writes to `sqlite_schema` and similar operations).
- Disable `SQLITE_DBCONFIG_TRUSTED_SCHEMA`.
- Set `SQLITE_LIMIT_ATTACHED` to 0.
- Do not use the `load_extension` feature of `rusqlite` (this removes extension loading from the build).

### 3. Resource limits

- The user can cancel a query (`sqlite3_interrupt`).
- The MCP server has a timeout (a progress handler checks it) and a maximum number of result rows.
- `cache_size` and `soft_heap_limit` limit the memory use.

### 4. Internal SQL of the application

- Armarium runs its own SQL (reading files, creating tables, applying undo, and others) with the authorizer disabled.
- The same worker thread runs user SQL and application SQL one at a time on the same connection. Thus, the authorizer switching cannot mix.

## Alternatives considered

| Alternative | Evaluation |
|---|---|
| No limits | Too dangerous with MCP. Internal structures can break. |
| Check for forbidden keywords with regular expressions | Easy to get around with comments, quotes, and letter case. |
| Allow only read-only statements with `sqlite3_stmt_readonly` | DML is not possible, so the "transform" requirement fails. We use it as an additional check in the `--read-only` mode of MCP and in the `query` tool. |

## Consequences

### Good

- The SQL parser itself makes the decision, so it is not possible to get around it.
- The control works for each table and each column. Internal tables and `rowid` are safe.
- The authorizer tells Armarium which tables SQL reads and changes. Armarium uses this for the dirty state.
- SQL has no method to access files or the network.

### Bad

- The user cannot use familiar methods such as `CREATE TABLE AS` or temporary views. "Save as new source" and "Export" in the UI replace them.
- We must maintain the list of allowed functions. The regression tests for refused operations (M3-8) detect problems.

## Amendments

### 2026-10-11: Implementation notes

- The authorizer is active only while Armarium prepares user SQL. Armarium disables it before the
  statement runs, because the session extension prepares its own SQL during the run. Statements are not
  prepared again during the run, because only the write connection changes the schema.
- Classification after the prepare step:
  - A read-only statement with result columns is a query. Armarium stores the result with
    `INSERT INTO __arm_res_N SELECT * FROM (<statement>)`. The authorizer allows only this one insert.
  - Any other statement must write exactly one working table. This rule also refuses `VACUUM` and
    `VACUUM INTO`, which have no authorizer action code.
- `EXPLAIN` and `EXPLAIN QUERY PLAN` are allowed. The table-valued functions `json_each` and
  `json_tree` are allowed. Other table-valued functions (for example, `pragma_table_info`) are refused.
- User SQL cannot read result tables (`__arm_res_*`), because all internal tables are refused.

### 2026-11-02: "Save as scratch" replaces "Save as new source"

- The sentence in "Consequences" says that "Save as new source" and "Export" replace `CREATE TABLE AS` and
  temporary views. "Save as new source" is removed. Reason: it asked for a file name and a folder, but the
  result was also registered in the workspace. Users did not understand the difference from "Export".
- The replacement is "Save as scratch". One click writes the result to a CSV file with an automatic name
  (`scratch_01`, `scratch_02`, …) in a directory that Armarium owns, and registers it in the "Scratch" group.
  The user can query it, edit it, export it, and move it to a normal file with "Save as".
- The sandbox does not change. SQL still cannot create tables or write files. Rust code writes the file.
- For the full behavior, see section 6 of [04. Workspace](../specs/04-workspace.md).

### 2026-12-06: Extracts and workbook results ([ADR-0017](0017-remote-sources-through-extracts.md), [ADR-0018](0018-workbooks.md))

The spike M8-0 checked these changes with the `Sandbox` of today. They are implemented in M8-4 and M9-3.

- **Read-only set.** The authorizer gets a set of tables that user SQL can read but not write: extracts and
  workbook results. Reason: today a table is either a working table (read and write) or not readable, and
  M8-0 showed that an extract in the working set accepts `UPDATE` and `DELETE`.
- **Extracts are attached, not copied.** Armarium attaches each extract file read-only
  (`file:…?mode=ro`) with its internal SQL. The rules of section 2 change:
  - `SQLITE_LIMIT_ATTACHED` is no longer 0. It is 10, the default `SQLITE_MAX_ATTACHED`: `cargo install`
    ([ADR-0015](0015-cargo-install-distribution.md)) does not apply build flags from the repository, so a
    larger build limit is not possible. Armarium attaches extracts on demand, for the statement that runs
    ([10. Remote sources and extracts](../specs/10-remote-sources-and-extracts.md), section 5.2). User SQL
    still cannot attach a database, because the authorizer refuses `SQLITE_ATTACH` and `SQLITE_DETACH`
    (section 1).
  - The authorizer allows `SQLITE_READ` in an attached extract database, for the tables of the read-only set.
    It still allows writes only in `main`.
  - A read-only attach also refuses writes in SQLite itself, as a second layer.
- **Workbook results through temporary views.** Just before a local cell of a workbook runs, Armarium creates
  a temporary view for each result of the workbook (`CREATE TEMP VIEW report AS SELECT * FROM __arm_res_N`),
  and it drops the views after the cell. SQLite gives the view name as the accessor (the fourth argument of the
  authorizer) when SQL reads a table through a view. The authorizer allows `SQLITE_READ` of `__arm_res_N` only
  with the accessor of its view, and `SQLITE_READ` of the view in `temp` only for the cells of that workbook.
  User SQL still cannot read `__arm_res_*` directly.
- The regression tests of the sandbox (M3-8) get cases for these rules: DML on an extract, DML on a workbook
  result, a direct read of `__arm_res_N`, and a read of a workbook view from another tab.

### 2026-12-07: Implementation notes for extracts

- Armarium attaches an extract when SQLite reports `no such table` for its name, and then prepares the statement
  again. This is the same method as for files that are not loaded. Thus the limit of 10 extracts counts only the
  extracts that the statement really uses.
- For a table with no used column (`SELECT count(*) FROM orders`), SQLite calls the authorizer with an empty column
  name and without the name of the attached database. In this case only, the authorizer compares the table name with
  the read-only set. This is safe, because SQL names are unique in the workspace.
- The authorizer also records the extracts that a statement reads. Armarium uses this for the truncated warning of a
  local result.

### 2026-12-08: Implementation notes for workbook results

- **Reads through a CTE name.** SQLite gives the name of a common table expression as the accessor. Before this
  change, `WITH __arm_x AS (SELECT * FROM __arm_res_1) SELECT * FROM __arm_x` could read internal tables, because
  the accessor looked like an internal trigger. The read was possible only in the same session, and writes were
  refused. Now an internal accessor can read only the
  tables that the internal triggers need (`__arm_ord_*`).
- **`SELECT count(*)` through a view.** SQLite reports this read with an empty column name and no accessor. The
  authorizer allows it for the results of the cells above, only while a cell of the workbook runs.
- Armarium creates views only for the results of the cells above the cell that runs.
