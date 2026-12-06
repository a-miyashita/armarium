# ADR-0018: Keep repeatable extract-and-combine jobs in workbook files

- Status: Proposed
- Date: 2026-12-06

## Context

- Some work repeats: for example, a monthly report that extracts data from two PostgreSQL databases,
  joins it with local files, and writes an Excel file. In a console, the user must run the same queries
  again by hand, in the right order, and change the dates each time.
- [ADR-0017](0017-remote-sources-through-extracts.md) makes every remote result an extract with a name.
  A job is then a sequence of steps: remote SQL → extract, local SQL → result, result → output file.
- The maintainer uses AI agents for most work. A job definition that an agent can read and write, and that
  Git can track, is useful.

## Decision

### 1. Workbook

- A **workbook** is an ordered list of **cells** and a set of **parameters**.
  - A remote cell runs SQL on one connection and writes an extract.
  - A local cell runs SQL in SQLite and makes a named result.
  - An output cell writes a result or an extract to a file (CSV, TSV, or XLSX).
- "Run all" runs the cells from top to bottom and stops at the first error. The user can also run one cell.
- Remote cells in a workbook have no row limit by default (ADR-0017, section 4). A monthly job must not be
  cut silently.

### 2. A workbook is a text file that the user owns

- A workbook is a file with the extension `.armsql`, at a path that the user chooses (for example, next to
  the report it makes). The workspace keeps a list of the registered workbooks, as for sources.
- The file is SQL with comment directives (`-- @param`, `-- @cell`, `-- @output`). For the format, see
  [11. Workbooks](../specs/11-workbooks.md).
- The file refers to connections by name. It never contains credentials.
- Relative output paths are relative to the workbook file.

### 3. Parameters

- A workbook declares parameters with a name, a type (`text`, `date`, or `integer`), and a default value.
  The UI shows them in a bar at the top of the workbook.
- SQL uses them as `:name`. Armarium sends them as bind variables to the remote server and to SQLite. It
  never pastes the values into the SQL text.
- For PostgreSQL, a small lexer changes `:name` to `$1`, `$2`, … It skips string literals (also `E''` and
  dollar quotes), quoted identifiers, comments, and `::`. A `:name` that is not declared is an error, never
  a silent change. (One ambiguity: an array slice `arr[lo:hi]` looks like the parameter `:hi`. The user
  writes `arr[lo : hi]`.)
- Armarium binds a value with its declared type (`date` → `DATE`, `integer` → `INT8`, `text` → `TEXT`). The
  server converts a `date` value to `timestamptz` at midnight in the session time zone. A `text` value
  against a number column fails on the server, so the user declares the right type.
- Output file names can use `{:name}` (for example, `out/report_{:month}.xlsx`).

### 4. Extracts belong to a workbook

- An extract that a workbook cell makes is owned by that workbook. The tree shows the owner.
- Extract names are unique in the workspace. If a workbook wants a name that another owner uses, Armarium
  refuses it, and the user chooses another name.
- "Add to workbook…" in a remote console moves a query into a workbook as a new cell. The extract moves to
  the workbook. Armarium offers to replace literals that match workbook parameters (for example,
  `'2026-11-01'` → `:month_start`).

### 5. Workbook results under the SQL sandbox

- A local cell can read the result of an earlier local cell of the same workbook by its name.
- Implementation (checked in M8-0): the result is an internal result table (`__arm_res_N`). Just before a
  local cell of the workbook runs, Armarium creates a temporary view with the result name over that table,
  and it drops the view after the cell. The SQLite authorizer reports a read through a view with the view
  name as the accessor, so the sandbox ([ADR-0009](0009-sql-sandbox.md)) allows the read only through these
  views. Other tabs never see the views.
- The sandbox gets a **read-only set**: names that user SQL can read but not write. Workbook results and
  extracts are in it. (Today a table is either a working table, which SQL can read and write, or not readable.)
- A result name must not be the name of a source, because a temporary view hides a table with the same name.

## Alternatives considered

| Alternative | Evaluation |
|---|---|
| Only consoles (no workbooks) | Simple, but repeated jobs are manual and easy to get wrong. |
| Store workbooks in `workspace.json` or in a directory that Armarium owns | The user cannot put them under Git, share them, or let an agent edit them as files. |
| A JSON or notebook format (for example, like `.ipynb`) | Precise, but hard to read in a diff and hard to write by hand. Plain SQL with comment directives opens in any SQL editor. |
| A lineage graph (sources → extracts → outputs) as the main UI | Good for an overview, but too heavy for daily work. It can come later as an extra view of the same data. |
| A scripting language (Python) for jobs | Flexible, but it is a second programming environment inside Armarium, with a much larger security surface. |
| Positional parameters (`$1`) or `?` in the file | No conversion needed for PostgreSQL. But the file is hard to read, and SQLite and PostgreSQL use different forms. |
| Paste the parameter values into the SQL text | Simple. But it is open to SQL injection through parameter values, and quoting rules differ between dialects. |
| Workbook results as real tables with the result name | The name would be visible to all tabs, and the sandbox would allow DML on them. |

## Consequences

### Good

- A repeated job is one file. "Run all" with new parameter values reproduces it.
- The file works with Git and with AI agents. Later, MCP can run a workbook.
- The steps of a job are visible, so a person can check how a number was made.

### Bad

- A new file format to design, parse, and keep compatible.
- Two places to write SQL (consoles and workbooks). The UI must make the move from a console to a workbook easy.
- If the workbook file changes outside Armarium while it is open, Armarium must detect it, as for data files.
- The SQL sandbox gets more rules (the read-only set and reads through the workbook views). The regression
  tests of the sandbox must cover them.
