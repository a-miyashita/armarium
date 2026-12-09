# 07. SQL

- Status: Draft
- Last updated: 2026-12-07

## 1. Overview

- The SQL engine is SQLite ([ADR-0003](../adrs/0003-sqlite-as-engine.md)). The user writes SQL in the SQLite dialect.
- Tabellica allows only **queries and DML statements** ([ADR-0009](../adrs/0009-sql-sandbox.md)).
- SQL operates on the tables in the workspace (the working copies).

## 2. Allowed statements

| Type | Statements | Notes |
|---|---|---|
| Query | `SELECT`, `WITH ... SELECT`, `VALUES` | CTEs (also recursive), window functions, and `FULL OUTER JOIN` are available. |
| DML | `INSERT`, `UPDATE`, `DELETE` | Each statement changes one registered table. `RETURNING` and `UPDATE ... FROM` are available. |
| Query plan | `EXPLAIN QUERY PLAN`, `EXPLAIN` | Shows the plan or the bytecode. Does not run the query. |

### 2.1 Refused operations

- DDL: `CREATE`, `ALTER`, `DROP`. To change columns or structure, the user uses the grid operations.
- `ATTACH`, `DETACH`, `PRAGMA`, `VACUUM`, `ANALYZE`, `REINDEX`
- Transaction control (`BEGIN`, `COMMIT`, `ROLLBACK`, `SAVEPOINT`). Tabellica controls the transactions.
- References to internal tables (`__arm_*`, `sqlite_*`)
- Updates of `rowid`
- Calls to functions that are not on the allow list, and table-valued functions other than `json_each` and `json_tree`
- `VACUUM` (a statement that is not read-only must change exactly one working table)

### 2.2 How Tabellica checks statements

- Tabellica enables the authorizer when it prepares user SQL. The SQLite parser asks the authorizer about each operation in the statement (the tables and columns that the statement reads or writes, the functions, the DDL, and others). Tabellica compares each operation with the allow list.
- If the authorizer refuses an operation, the prepare step fails with `SQL_FORBIDDEN`. Nothing runs.
- Tabellica prepares and runs more than one statement one at a time.

## 3. Table references

### 3.1 Names

For details, see [ADR-0010](../adrs/0010-sql-naming.md).

- CSV and TSV: `sales`
- Excel: `budget_2026` (workbook name and sheet name)
- Column names: SQL names that Tabellica makes from the header row in the file. Japanese column names are also available (`SELECT 金額 FROM sales`).
- Identifiers are not case-sensitive (for ASCII letters). Put names that contain spaces or symbols in double quotes.

### 3.2 Loading tables that are not loaded

- A table that is only registered is not loaded yet. Tabellica loads it when SQL refers to it.
- Steps:
  1. Before Tabellica runs the SQL, it splits the text into tokens. It loads each table whose SQL name matches a token. Loading too many tables does not change the result, so Tabellica prefers to load too many rather than miss one.
  2. If the prepare step fails with `no such table: X`, Tabellica checks whether `X` is in the workspace. If it is, Tabellica loads the table and prepares the statement again.
- While Tabellica loads a table, the UI shows the progress. The user can cancel it.

## 4. Running statements and results

### 4.1 SELECT

- Tabellica keeps the result in an internal table, `__arm_res_{n}`. First, Tabellica prepares the SELECT statement alone with the authorizer enabled, to check it. Then Tabellica runs `INSERT INTO __arm_res_{n} SELECT * FROM (<statement>)`; the authorizer allows only this insert. The grid fetches the result in pages.
  - Tabellica knows the total number of rows immediately, and does not run the query again when the user scrolls.
- In the GUI, a result has at most 1,000,000 rows, if the query has no `LIMIT` of its own outside of parentheses. Tabellica reads one more row to know whether the result is complete, and then removes that row. A result that stopped at the limit shows the warning "The result stopped at 1,000,000 rows". An export or "Save as scratch" of this result has only these rows. To get more rows, the user writes a larger `LIMIT` (or `LIMIT -1` for all rows).
  - The MCP server has no such limit, because `export_result` writes all rows. Its timeout stops large queries.
- If the query reads a truncated extract, the result shows a warning with the name of the extract ([10. Remote sources and extracts](10-remote-sources-and-extracts.md), section 5.5).
- Tabellica sets the logical type of each result column from the value types (`typeof`). If the result contains an original column as it is, the result column gets the logical type of the original column.
- When the user runs the console again or closes it, Tabellica drops the result table.
- Operations on a result: export to CSV or XLSX, save as scratch, copy to the clipboard.
  - Export writes a file that the user names. Nothing is registered.
  - "Save as scratch" writes the whole result to a CSV file in the scratch directory of the workspace, with an automatic name (`scratch_01`, `scratch_02`, …), and registers it as a source in the "Scratch" group. The user does not choose a file name. The SQL name is the file name, so the next query can use `SELECT … FROM scratch_01`. For details, see [04. Workspace](04-workspace.md), section 6.
  - This is the replacement for `CREATE TABLE AS` and temporary views, which the sandbox refuses ([ADR-0009](../adrs/0009-sql-sandbox.md)).

### 4.2 DML

- Tabellica runs each statement in one transaction and pushes the changeset on the undo stack ([06. Editing](06-editing.md), section 3).
- Tabellica shows the number of changed rows and makes the target table dirty.
- If the target table is open in the grid, the grid updates.
- The user can also change the working copy of a read-only source (for example, `.xls`). For these sources, the user can save only by export.

### 4.3 Cancel and timeout

- The user can cancel a running statement (`sqlite3_interrupt`).
- The GUI has no timeout. The MCP server has a default timeout of 60 seconds ([08. MCP server](08-mcp-server.md)).

## 5. Additional functions

In addition to the built-in SQLite functions, Tabellica adds user-defined functions in Rust. M3 adds a minimum set. We add more functions later when users request them.

| Function | Purpose |
|---|---|
| `regexp(pattern, text)` | Makes the `REGEXP` operator available (`regex` crate) |
| `regexp_replace(text, pattern, repl)` | Replace text with a regular expression |
| `normalize_nfkc(text)` | Normalize full-width and half-width characters (to match Japanese data) |

## 6. Help in the SQL editor

- Completion: keywords, SQL names in the workspace, column names of loaded tables, and function names.
- Templates: right-click → "Create SELECT statement" in the tree inserts `SELECT * FROM sales LIMIT 100;`.
- Display of syntax errors.

## 7. Examples

```sql
-- Join and aggregate many files
SELECT u.部署, SUM(s.金額) AS 合計
FROM sales s
JOIN users u ON u.id = s.user_id
GROUP BY u.部署
ORDER BY 合計 DESC;

-- Compare with an Excel sheet
SELECT b.科目, b.予算, a.実績, a.実績 - b.予算 AS 差異
FROM budget_2026 b
LEFT JOIN actual a USING (科目);

-- Monthly totals (a Date column is ISO 8601 text, so string functions and date functions work)
SELECT strftime('%Y-%m', date) AS month, SUM(amount) FROM sales GROUP BY 1;

-- Update many rows (this changes the working copy; a save writes the change to the file)
UPDATE sales SET status = 'done' WHERE date < '2026-04-01';
```
