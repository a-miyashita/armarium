# 06. Editing

- Status: Draft
- Last updated: 2026-11-02

## 1. Edit model

For details, see [ADR-0006](../adrs/0006-working-copy-edit-model.md).

- When the user opens a table, Tabellica reads the file into a **working table** in SQLite.
- Edits in the grid and SQL DML statements both change the working table.
- The file does not change until the user saves.

### 1.1 Working table

- The name of the working table is the SQL name (for example, `sales`). It is a `STRICT` table that has only the columns of the file.
- The row ID is the hidden SQLite `rowid`. `SELECT *` does not show it.
- The order of the rows is in an internal table, `__arm_ord_{table_id}(rid, ord)`.
  - Triggers keep it up to date: an `INSERT` into the working table adds a row at the end, and a `DELETE` removes the row.
  - When the user inserts a row in the middle in the grid, Tabellica sets `ord` to a value between the values of the rows before and after it.
- Tabellica runs user SQL as it is, without changes.

## 2. Edit operations

| Operation (`EditOp`) | Processing in SQLite | Undo method |
|---|---|---|
| `SetCells { cells: [(rid, col, value)] }` | `UPDATE ... WHERE rowid = ?` | Changeset |
| `InsertRows { after_rid, count, above }` | `INSERT`, and update the order. With `above`, the rows go before `after_rid`. | Changeset |
| `DeleteRows { rids }` | `DELETE WHERE rowid IN (...)` | Changeset |
| `Paste { anchor, tsv }` | Split into `SetCells` (and `InsertRows` if necessary) | Changeset |
| `Sql { statement }` | Run the user SQL | Changeset |
| `InsertColumn { name, type, position }` | `ALTER TABLE ADD COLUMN`, and update the column order metadata | Reverse operation (delete the column) |
| `DeleteColumn { name }` | `ALTER TABLE DROP COLUMN` | Reverse operation (add the column and restore the values). Tabellica records the column data before the change. |
| `RenameColumn { from, to }` | `ALTER TABLE RENAME COLUMN` | Reverse operation |
| `ChangeColumnType { name, type }` | Create the table again (copy the data into a new STRICT table and keep the `rowid` values) | Reverse operation. Tabellica records the column data before the change. |

- Tabellica runs one UI operation (for example, a paste) in one transaction. One UI operation is one undo unit.
- If a value does not agree with the column type (for example, `abc` in an `INTEGER` column), SQLite returns an error (STRICT). In the grid, the user then selects "Change the column to `Text` and enter the value" or "Cancel the input".
- Tabellica keeps the column order in metadata (the order of the `ColumnSchema` entries), not in the SQLite column order. Reason: `ALTER TABLE ADD COLUMN` can add a column only at the end.

### 2.1 Value input

- The grid gets each input as a string. Tabellica converts the string to the logical type of the column.
- Tabellica stores an empty input as NULL. (CSV does not make a difference between NULL and an empty string. Excel also does not.)
- A `Date` column accepts ISO 8601 (`2026-01-02`). It also accepts `2026/01/02` and converts it to ISO 8601.

## 3. Undo and redo

### 3.1 Mechanism

- For each operation, the session extension records a changeset. To undo, Tabellica inverts the changeset and applies it. To redo, Tabellica applies the changeset.
- The `rowid` is the key in the changeset. Thus, when the user undoes a delete, the restored rows get the same row IDs.
- The same changeset also contains the changes to the order table.

### 3.2 Stacks

- Each table has its own undo stack and redo stack. (There is no global stack.)
  - A DML statement can read other tables, but it changes only one table.
- Limits: 1,000 operations by default, or 256 MB of changesets in total. When a stack is full, Tabellica discards the oldest entries.
- If the changeset of one operation is larger than the limit, Tabellica rolls back the transaction and returns `UNDO_LIMIT_EXCEEDED`. The UI asks the user: "You cannot undo this operation. Do you want to continue?" If the user says yes, the UI runs the statement again with `allowNoUndo`, and Tabellica clears the history of the table. The MCP server always runs with `allowNoUndo` (it has no undo tool).
- Saving does not clear the undo history. (If the user undoes an operation after a save, the table becomes dirty again.)
- A reload or a discard of the working table clears the history.

## 4. Dirty state

- For each operation, Tabellica increments a change counter of the table. A table is dirty when its counter is different from the counter at the last save. (If the user undoes back to the state at the last save, the table is not dirty.)
- To find the tables that SQL changed, Tabellica uses the authorizer callbacks (the target tables of `SQLITE_INSERT`, `SQLITE_UPDATE`, and `SQLITE_DELETE`).
- The tree and the tab of a dirty table show `●`.

## 5. Save

### 5.1 Save operations

| Operation | Behavior |
|---|---|
| Save (Ctrl+S) | Write the active table to the original file. For an Excel sheet in M4, this changes to "Save as". |
| Save all | Save all dirty tables. |
| Save as | Write to a different file, and connect the source to the new file. Only text formats (CSV, TSV, TXT) for a CSV or TSV source. For an Excel sheet, see 05. File formats, section 2.2. |
| Export | Write to a different file. The source does not change. |

"Save as" changes where the source is saved. "Export" does not change the source: it writes a copy.

Scratch sources ([04. Workspace](04-workspace.md), section 6) differ in three ways:

- Tabellica saves them by itself (after 2 seconds without changes, when the tab closes, and on exit). The user does not need "Save". Ctrl+S saves at once.
- "Save as" also moves the file out of the scratch directory and deletes the old file. The source stops being a scratch source.
- They are not dirty in the UI, unless an automatic save fails. The exit dialog does not list them (section 6).

### 5.2 Detection of external changes

- When Tabellica reads a file, it records a fingerprint: the size, the date of the last change, and the xxHash3 of the first and last 64 KB.
- Immediately before a save, Tabellica calculates the fingerprint again. If it is different, Tabellica returns `EXTERNAL_MODIFICATION` and shows a dialog:
  - Overwrite / Reload (discard changes) / Save as / Cancel
- For an overwrite of an Excel file (M6), Tabellica does not allow the overwrite if there is an external change. Reason: the overwrite could delete changes in other sheets.

### 5.3 Write failure

- If the file is locked (for example, because Excel has it open), Tabellica returns `FILE_LOCKED` and shows "Retry" and "Save as".
- If a write fails before it is complete, the original file does not change (atomic replacement).

## 6. Exit

- If there are dirty tables, Tabellica shows a list of them and asks the user to confirm. Scratch sources are not in the list. Tabellica saves them first. If this save fails, the table is dirty and is in the list.
- Recovery after a crash is a possible later feature: if Tabellica keeps the session database after an abnormal exit, it can possibly restore the changes that were not saved at the next start.
