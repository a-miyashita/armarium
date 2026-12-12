# 11. Workbooks

- Status: Draft (implemented in M9; [ADR-0018](../adrs/0018-workbooks.md) is Accepted)
- Last updated: 2026-12-08

## 1. Overview

A workbook keeps a repeatable job in one file: remote SQL that makes extracts, local SQL that combines them,
and outputs that write files. "Run all" with new parameter values runs the job again (for example, every month).

Workbooks use the connections, extracts, and row limits of [10. Remote sources and extracts](10-remote-sources-and-extracts.md).

## 2. Terms

| Term | Meaning |
|---|---|
| Workbook | A `.tabsql` file with parameters and cells. |
| Cell | One step of a workbook: a remote cell, a local cell, or an output cell. |
| Parameter | A named value (`:month_start`) that cells use. The workbook declares it with a type and a default value. |
| Workbook result | The result of a local cell. Later cells and output cells of the same workbook can use it by name. |

## 3. File format

A workbook is a UTF-8 text file with the extension `.tabsql`. It is SQL with comment directives, so any SQL
editor can open it.

Workbooks that Armarium (the old name of Tabellica) made have the extension `.armsql` and the header
`-- armarium workbook 1`. Tabellica opens them, and keeps the old header when it writes the file
([ADR-0019](../adrs/0019-rename-to-tabellica.md)). New workbooks always use `.tabsql`.

```sql
-- tabellica workbook 1
-- @param month_start date = 2026-11-01
-- @param month_end   date = 2026-12-01
-- @param month       text = 2026-11

-- @cell pg-prod -> orders_2026
SELECT id, customer_id, ordered_at, total
FROM orders
WHERE ordered_at >= :month_start AND ordered_at < :month_end;

-- @cell pg-auth -> active_users
SELECT id, region_code FROM users WHERE deleted_at IS NULL;

-- @cell local -> report
SELECT u.region_code, COUNT(*) AS orders, SUM(o.total) AS revenue
FROM orders_2026 o JOIN active_users u ON u.id = o.customer_id
GROUP BY 1 ORDER BY 1;

-- @output report -> out/report_{:month}.xlsx
```

### 3.1 Rules

| Directive | Syntax | Meaning |
|---|---|---|
| Header | `-- tabellica workbook 1` | The first line. The number is the format version. |
| Parameter | `-- @param <name> <type> = <default>` | `<type>` is `text`, `date`, or `integer`. |
| Remote cell | `-- @cell <connection> -> <extract> [limit=<n>]` | Runs on the connection. Makes or replaces the extract. No row limit unless `limit=` is given. |
| Local cell | `-- @cell local -> <name>` | Runs in SQLite. Makes a workbook result. |
| Output cell | `-- @output <name> -> <path>` | Writes a workbook result or an extract to a file. The extension selects CSV, TSV, or XLSX. |

- The SQL of a cell is the text from the line after its directive to the next directive or the end of the file.
  A cell has one statement.
- Other comments and blank lines are kept when Tabellica writes the file.
- Comments directly above a directive, after a blank line, belong to that directive. They move with its cell, and
  they are not in the SQL of the cell above.
- A directive that is not valid (for example, `-- @cell x`) stays in the file. The tab shows its line and the
  problem, and the workbook does not run until it is corrected.
- Connections are referred to by name. The file never contains credentials or host names.
- A relative output path is relative to the folder of the workbook file. `{:name}` in a path is replaced with
  the parameter value. The value cannot contain characters that a file name cannot have (`< > : " / \ | ? *`), so
  a value never selects another folder.

## 4. Parameters

- SQL uses a parameter as `:name`. A name is a letter or `_`, then letters, digits, or `_` (non-ASCII letters
  are allowed). Tabellica sends the values as bind variables:
  - SQLite supports `:name` directly.
  - For PostgreSQL, Tabellica changes `:name` to `$1`, `$2`, … The same name gets the same number. A small lexer
    skips:
    - string literals `'…'` (with `''`), escape strings `E'…'` (with `\'`), and `U&'…'`
    - dollar-quoted strings `$$…$$` and `$tag$…$tag$`
    - quoted identifiers `"…"` (with `""`)
    - comments `--` and `/* … */` (nested)
    - the cast operator `::` and `:=` (named arguments)
  - Example: `WHERE d >= :month_start AND label <> ':x' AND n = :n::int` → `WHERE d >= $1 AND label <> ':x' AND n = $2::int`.
- SQL with `$1` placeholders is an error in a workbook. Workbooks use only `:name`.
- An array slice with a column name (`arr[lo:hi]`) looks like the parameter `:hi`. It is an error (not
  declared), never a silent change. Write `arr[lo : hi]`.
- A `date` value is sent as a date (`DATE`), an `integer` value as an integer (`INT8`), and a `text` value as
  text (`TEXT`):
  - A `date` value compared with a `timestamptz` column means midnight in the session time zone
    ([10. Remote sources and extracts](10-remote-sources-and-extracts.md), section 3.3).
  - A `text` value compared with a number column fails on the server (`operator does not exist: integer =
    text`). Declare the parameter as `integer`, or write a cast (`:p::int`).
- If a cell uses a parameter that is not declared, the run stops before the first cell, with an error that names
  the parameter and the cell.
- `LIMIT :n` in a remote cell: Tabellica knows the value of `:n` when the cell runs, so it treats the SQL like
  `LIMIT <value>` (spec 10, section 6). When the result has exactly that many rows, the extract is marked
  truncated. When the cell also sets `limit=<n>`, the smaller value applies.
- The parameter bar shows the values. Changing a value in the bar changes the default in the file. (A later
  version can keep the last values separately.)

## 5. Running

- "Run all" runs the cells from top to bottom. It stops at the first error. "■ Stop" cancels the running cell.
  The cells after it do not run.
- Before the first cell, Tabellica checks all cells that will run: parameters, connections, names, and empty SQL.
  If a check fails, no cell runs.
- Cells that run use the text at the start of the run. The user can edit the workbook during a run.
- "▶" on a cell runs only that cell. It uses the current extracts and workbook results.
- Each cell shows its state: `Waiting`, `Fetching… N rows`, `✓ N rows · time`, `Error`, or `Stale`.
- A cell is **stale** when its SQL or a parameter that it uses changed after its last run, or when a cell
  above it ran again. A remote cell reads nothing from other cells, so only its own changes make it stale.
- "Run stale cells" runs the stale cells, the cells that did not run, and the cells that failed, in order. A local
  cell or an output cell below a cell that runs also runs.
- A cell that fails keeps its old extract or its old result.
- Output cells overwrite the file without a question. They make the folder if it does not exist. They write to a temporary file and replace the file
  atomically. The cell shows the last file that it wrote.
- Workbook results stay in the session database until the workbook tab closes. A local cell sees only the
  results of the cells above it. They are not saved, and other
  consoles cannot see them. To keep one, use an output cell or "Save as scratch".
- A local cell reads a workbook result by its name (`FROM report`). Implementation (checked in M8-0):
  - The result is an internal result table (`__arm_res_N`).
  - Just before a local cell of the workbook runs, Tabellica creates a temporary view for each result
    above the cell (`CREATE TEMP VIEW report AS SELECT * FROM __arm_res_N`). It drops the views after the cell.
  - The SQLite authorizer reports a read through a view with the view name as the accessor. The sandbox allows
    a read of `__arm_res_N` only through these views, and it allows no writes to them (the read-only set of
    [ADR-0018](../adrs/0018-workbooks.md), section 5).
  - A result name must not be the name of a source or an extract, because a temporary view hides a table with
    the same name.

## 6. From a console to a workbook

"Add to workbook…" in a remote console opens a dialog:

| Field | Notes |
|---|---|
| Workbook | A registered workbook, or "New workbook…" |
| Position | "After [n] <name>", or "At the end" |
| Extract name | The default is the current "Extract to" name. |
| Literals that match workbook parameters | Check boxes such as `'2026-11-01'` → `:month_start`. Tabellica finds the literals that are equal to a parameter value. |

- After "Add cell", the extract moves to the workbook (the workbook is the new owner). The console keeps its text.

## 7. Workspace and files

- The workspace keeps a list of the registered workbooks (`"workbooks": [{ "id": "…", "path": "…" }]` in
  `workspace.json`). The tree shows them in the **WORKBOOKS** group. "+ Open workbook…" registers a file.
- Tabellica saves the workbook file when the user changes a cell or a parameter (as for scratch sources: 2 seconds
  after the last change, and when the tab closes).
- Tabellica monitors the file. If another program (for example, an AI agent or Git) changes it, Tabellica reloads
  it when there are no unsaved changes. If there are, the tab asks the user: use the file, or keep the changes and
  overwrite the file. Tabellica does not save the workbook until the user decides.
- If the file is missing, the next save writes it again.
- Extracts that a workbook makes belong to the workbook. Unregistering the workbook asks whether to delete its
  extracts too. Extracts that stay have no owner. They can be refreshed with their last parameter values.

## 8. UI

### 8.1 Workbook tab

```
┌────────────────────────────────────────────────────────────────────────────┐
│ Tabs: [monthly_report] [● pg-prod · console 1] [● Local · console 1]       │
├────────────────────────────────────────────────────────────────────────────┤
│ Parameters :month_start [2026-11-01] :month_end [2026-12-01]               │
│            :month [2026-11]                                                │
├────────────────────────────────────────────────────────────────────────────┤
│ [■ Stop] Running 2 of 4 · 0:07       Saved · monthly_report.tabsql         │
├────────────────────────────────────────────────────────────────────────────┤
│ [1] pg-prod → orders_2026   ✓ 48,213 rows · 1.8 s           no limit [▶]   │
│     SELECT … WHERE ordered_at >= :month_start AND …;                       │
│ [2] pg-auth → active_users  Fetching… 7,950 rows ████░░      no limit [▶]  │
│     SELECT id, region_code FROM users WHERE deleted_at IS NULL;            │
│ [3] Local → report          Waiting                limit 1,000,000 [▶]     │
│     SELECT u.region_code, COUNT(*) … GROUP BY 1 ORDER BY 1;                │
│ [4] Output report → out\report_{:month}.xlsx  last: report_2026-10.xlsx    │
└────────────────────────────────────────────────────────────────────────────┘
```

- When not running, the toolbar has "▶ Run all", "↻ Run stale cells", and "+ Cell".
- "⋯" on a cell: Edit cell (connection, name, limit, or output path), Insert a cell above, Move up, Move down,
  Delete cell.
- "Edit…" next to the parameters adds, renames, and deletes parameters. It does not change the SQL of the cells.
- Ctrl+Enter in a cell runs that cell. Ctrl+S saves the file now.
- A cell shows its result grid under the SQL when the user expands it.
- "Edit as text" shows the whole `.tabsql` text in one editor.

### 8.2 Wireframes

| Screen | Image |
|---|---|
| Workbook: parameters and Run all | [c1-workbook-run.png](wireframes/c1-workbook-run.png) |
| Add a console query to a workbook | [c2-add-to-workbook.png](wireframes/c2-add-to-workbook.png) |

## 9. MCP server

- Not in the first version. Later: `list_workbooks`, and `run_workbook` with parameter values, for the
  connections that the MCP options allow ([10. Remote sources and extracts](10-remote-sources-and-extracts.md), section 8).
- An agent can already edit a `.tabsql` file as text. Tabellica reloads it (section 7).

## 10. Open questions

| # | Question | Status |
|---|---|---|
| 1 | Can a local cell use the result of another local cell by name? | **Decided (M8-0)**: yes, through temporary views and a read-only set in the sandbox (section 5). |
| 2 | More than one statement in one cell | **Decided (2026-12-06)**: no, in the first version. One cell is one statement and makes one result, so the name, the truncated mark, and the stale state stay simple. |
| 3 | Parameter values for one run without changing the file | **Decided (2026-12-06)**: later ("Run with values…"). In the first version, a change in the parameter bar changes the default value in the file (section 4). |
| 4 | Output to XLSX with more than one sheet | **Decided (2026-12-06)**: later (`-- @output a, b -> out/report.xlsx`, one sheet for each name). In the first version, one output cell writes one sheet. |
