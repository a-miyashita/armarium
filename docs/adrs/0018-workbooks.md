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
- Output file names can use `{:name}` (for example, `out/report_{:month}.xlsx`).

### 4. Extracts belong to a workbook

- An extract that a workbook cell makes is owned by that workbook. The tree shows the owner.
- Extract names are unique in the workspace. If a workbook wants a name that another owner uses, Armarium
  refuses it, and the user chooses another name.
- "Add to workbook…" in a remote console moves a query into a workbook as a new cell. The extract moves to
  the workbook. Armarium offers to replace literals that match workbook parameters (for example,
  `'2026-11-01'` → `:month_start`).

## Alternatives considered

| Alternative | Evaluation |
|---|---|
| Only consoles (no workbooks) | Simple, but repeated jobs are manual and easy to get wrong. |
| Store workbooks in `workspace.json` or in a directory that Armarium owns | The user cannot put them under Git, share them, or let an agent edit them as files. |
| A JSON or notebook format (for example, like `.ipynb`) | Precise, but hard to read in a diff and hard to write by hand. Plain SQL with comment directives opens in any SQL editor. |
| A lineage graph (sources → extracts → outputs) as the main UI | Good for an overview, but too heavy for daily work. It can come later as an extra view of the same data. |
| A scripting language (Python) for jobs | Flexible, but it is a second programming environment inside Armarium, with a much larger security surface. |

## Consequences

### Good

- A repeated job is one file. "Run all" with new parameter values reproduces it.
- The file works with Git and with AI agents. Later, MCP can run a workbook.
- The steps of a job are visible, so a person can check how a number was made.

### Bad

- A new file format to design, parse, and keep compatible.
- Two places to write SQL (consoles and workbooks). The UI must make the move from a console to a workbook easy.
- If the workbook file changes outside Armarium while it is open, Armarium must detect it, as for data files.
