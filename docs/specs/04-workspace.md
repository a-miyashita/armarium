# 04. Workspace

- Status: Draft
- Last updated: 2026-11-02

## 1. Overview

The workspace keeps the list of registered sources and the settings of each source. The application has one workspace. (We can possibly add more than one workspace later.)

## 2. Registration

### 2.1 Files that the user can register

| Extension | Type | Notes |
|---|---|---|
| `.csv` | CSV | Tabellica detects the delimiter (the default is a comma). |
| `.tsv`, `.tab` | TSV | The delimiter is a tab. |
| `.txt` | Text | Tabellica detects the delimiter. If it cannot detect the delimiter, it shows the read settings dialog. |
| `.xlsx`, `.xlsm` | Excel | Read and write |
| `.xls` | Excel (old format) | Read only |
| `.ods` | OpenDocument | Read only (calamine supports it, so the extra cost is small) |

### 2.2 Steps during registration

1. Normalize the path (absolute path, long paths with `\\?\`, keep the letter case).
2. If the same path is already registered, select the existing source and stop. (Tabellica does not register a file two times.)
3. Create a `Source` and assign SQL names (see section 4).
4. For an Excel workbook, read only the list of sheets and create the child nodes. Do not read the data.
5. Save `workspace.json`.
6. Registration does not read the data. Tabellica reads the data when the user opens the table, or when SQL refers to it (lazy loading).

### 2.3 Unregistration

- Tabellica removes the `Source` from the workspace and drops its tables (working copies) in the session database.
- Tabellica does not delete the file. The exception is a scratch source: Tabellica deletes its file (see section 6.6).
- If there are changes that are not saved, Tabellica shows a dialog and asks the user to confirm.

### 2.4 When Tabellica cannot find a file

- At start, or when the user opens the table, Tabellica shows `⚠` if the file does not exist. The registration stays.
- With right-click → "Change file location", the user can connect the source to a different path. The SQL names and settings do not change.

## 3. Monitoring external changes

- Tabellica monitors the registered files with the `notify` crate. It monitors each parent directory one time for all the files in it.
- When Tabellica detects a change:
  - Table not loaded: Tabellica does nothing. It reads the latest file when the user opens the table.
  - Table loaded and not dirty: The tree shows `↻`, and Tabellica reloads the table automatically. (A setting can change this to a manual reload.)
  - Table dirty: The tree shows `↻`. Tabellica shows a warning when the user saves ([06. Editing](06-editing.md)).
- For an Excel workbook, Tabellica also updates the list of sheets (added, deleted, and renamed sheets).

## 4. SQL names

For details, see [ADR-0010](../adrs/0010-sql-naming.md).

- CSV and TSV: the file name without the extension
  - Example: `売上 2026.csv` → `売上_2026`
- Excel: the workbook name, `_`, and the sheet name
  - Example: sheet `2026` in `budget.xlsx` → `budget_2026`
- Rules:
  - Letters, digits, underscores, and non-ASCII characters (for example, Japanese) are allowed. Tabellica replaces all other characters with `_`.
  - All SQL names are unique in one namespace. If a name is a duplicate, Tabellica adds `_2`, `_3`, and so on.
  - Names that start with `__arm_` or `sqlite_` are not allowed (they are for internal use).
  - A name can be the same as an SQL keyword. In SQL, the user then puts the name in double quotes. Completion adds the quotes automatically.
  - The user can change a name at any time. Tabellica saves the change in the workspace.

## 5. Persistence

For details, see [ADR-0012](../adrs/0012-workspace-persistence.md).

- Location: `%USERPROFILE%\.tabellica\config\workspace.json`
- On Linux, the directory is `~/.config/tabellica`, and the data directory is `~/.local/share/tabellica`.
- On Windows, both directories are in `%USERPROFILE%\.tabellica`, not in AppData ([ADR-0020](../adrs/0020-microsoft-store-msix.md)).
- At the first start, Tabellica renames the directories of an earlier version to the new names: `Tabellica` (0.4.0) or `Armarium` ([ADR-0019](../adrs/0019-rename-to-tabellica.md)) in `%APPDATA%` and `%LOCALAPPDATA%`. It also changes the paths in `workspace.json` that point into the old data directory. An environment variable that sets a directory turns off the rename of that directory.
- Tabellica writes the file with atomic replacement. Both the GUI and the MCP server read and write the file. Thus, before each write, Tabellica reads the file again and merges the changes.

### 5.1 Schema (version 2)

```json
{
  "version": 2,
  "workspaceId": "0192f1c3-...",
  "nextScratchNumber": 3,
  "sources": [
    {
      "id": "0192f1c4-...",
      "path": "C:\\Users\\me\\data\\sales.csv",
      "kind": "csv",
      "sqlName": "sales",
      "addedAt": "2026-10-10T12:00:00Z",
      "options": {
        "encoding": null,
        "delimiter": null,
        "quote": null,
        "hasHeader": null,
        "skipRows": 0,
        "typeInference": true,
        "columnTypes": { "zip": "text" }
      }
    },
    {
      "id": "0192f1c5-...",
      "path": "C:\\Users\\me\\data\\budget.xlsx",
      "kind": "excel",
      "options": { "hasHeader": true },
      "sheets": [
        { "name": "2026", "sqlName": "budget_2026", "options": { "headerRow": 1 } }
      ]
    },
    {
      "id": "0193a2c0-...",
      "path": "C:\\Users\\me\\AppData\\Local\\Tabellica\\extracts\\0192f1c3-...\\0193a2c0-...-2.db",
      "kind": "extract",
      "sqlName": "orders_2026",
      "owner": { "type": "console", "id": "0f8e..." }
    }
  ],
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
  ],
  "workbooks": [
    { "id": "0193b0d4-...", "path": "D:\\work\\reports\\monthly_report.tabsql" }
  ]
}
```

- `null` means "detect automatically".
- `workspaceId` and `nextScratchNumber` are for scratch sources (section 6). Both are optional. Tabellica adds `workspaceId` (a random UUID) when the user saves the first scratch source. A missing `nextScratchNumber` means 1.
- A source can have `"scratch": true`. The default is `false`. The path of a scratch source is in the scratch directory.
- A source with `"kind": "extract"` is the result of a remote query ([10. Remote sources and extracts](10-remote-sources-and-extracts.md), section 5.2). `owner` is the console that made it (`{ "type": "console", "id": … }`) a peek (`{ "type": "peek", "connectionId": … }`), or a workbook (`{ "type": "workbook", "id": … }`). Only the same owner replaces it.
- `connections` is the list of remote databases ([10. Remote sources and extracts](10-remote-sources-and-extracts.md), section 3). It is optional. It never contains a password.
- `workbooks` is the list of registered workbooks ([11. Workbooks](11-workbooks.md), section 7). It is optional.
- Version 2 added `connections`, extracts, and `workbooks`. Tabellica reads a version 1 file without a migration, and writes version 2 at the next save. Tabellica 0.2.1 and earlier refuse a version 2 file ([ADR-0012](../adrs/0012-workspace-persistence.md), amendment 2026-12-07).
- Tabellica ignores unknown fields when it reads the file, and keeps them when it writes the file (forward compatibility).

### 5.2 Window state

- Tabellica saves the pane widths, the open tabs, the consoles (data source, text, extract name, row limit), and the query history in a separate file, `%USERPROFILE%\.tabellica\config\ui-state.json`. (The MCP server does not use this data, so it is in a separate file.)

## 6. Scratch sources

### 6.1 Purpose

A scratch source keeps the result of a SELECT statement so that the user can open it, edit it, and use it in later SQL. The user does not choose a file name or a folder. Tabellica owns the file.

SQL cannot create tables ([ADR-0009](../adrs/0009-sql-sandbox.md)). A scratch source is the replacement for `CREATE TABLE AS`. The UI action is "Save as scratch" ([03. UI](03-ui.md), section 4).

A scratch source is a normal source in most ways. It has a table, an SQL name, undo and redo, and it appears in the workspace file. The differences are in sections 6.2 to 6.7.

### 6.2 Location and names

| Item | Rule |
|---|---|
| Directory | `%USERPROFILE%\.tabellica\data\scratch\<workspaceId>\`. Tabellica creates it when needed. |
| File name | `scratch_NN.csv`. `NN` has at least two digits: `scratch_01`, `scratch_02`, … `scratch_99`, `scratch_100`. |
| SQL name | The file name without the extension (`scratch_01`), by the normal rule of [ADR-0010](../adrs/0010-sql-naming.md). If the name is already used, Tabellica adds `_2`. |
| Format | CSV, UTF-8 without BOM, comma, LF, with a header row. Tabellica quotes a field only when it needs to. |

- Each workspace file has its own `workspaceId`. Two workspace files (for example, with the MCP option `--workspace`) never share a scratch directory.
- The number comes from `nextScratchNumber` in `workspace.json`. Tabellica takes the number and increments the counter while it holds the workspace lock ([ADR-0012](../adrs/0012-workspace-persistence.md)), and then it writes the file. Because the counter only grows, a number is not used again after a delete or a restart.
- If a file with the chosen name already exists, Tabellica takes the next number.

### 6.3 Create: "Save as scratch"

1. Tabellica takes the next number (section 6.2).
2. Tabellica writes all rows of the result to a temporary file in the scratch directory, and then replaces it with the final name (atomic replacement). The UI shows progress and a cancel button, as for an export.
3. Tabellica registers the file as a source with `scratch: true`. It follows the steps in section 2.2.
4. The tree shows the new source in the "Scratch" group.

Rules:

- The scratch source is a snapshot. Tabellica does not keep the query. It does not run the query again.
- After the save, the scratch source and the result are not connected. Closing the console does not change the scratch source.
- If the user cancels or the write fails, Tabellica deletes the temporary file and registers nothing. The number stays used, so there can be a gap in the numbers.
- There is no limit on the number or the size of scratch sources in the first release.

Known limit: a scratch file is a CSV file. It cannot keep the difference between NULL and an empty string (an empty field is NULL; see [09. Roadmap](09-roadmap.md), Q3). When Tabellica reads the file, it infers the column types again ([ADR-0007](../adrs/0007-round-trip-safe-typing.md)). A column type can be different from the type in the result.

### 6.4 Edit and save

- The user edits a scratch table in the same way as other tables ([06. Editing](06-editing.md)).
- Tabellica saves a scratch table to its file by itself. It saves when 2 seconds pass after the last change, when the tab is closed, and when the application exits. Ctrl+S saves at once. The tree and the tab do not show `●`, and the exit dialog does not list the table.
- If the automatic save fails (for example, the disk is full or the file is locked), the tree shows `⚠`. The table then works as a normal dirty table: its tab shows `●`, and it appears in the exit dialog until the user saves it. After a failure, Tabellica tries again only after the next change, or when the user saves.
- Tabellica checks for external changes before each save, as for other files ([06. Editing](06-editing.md), section 5.2). If another program changed the file, the automatic save stops, and the normal warning dialog appears at the next manual save.

### 6.5 Save as

"Save as…" turns a scratch source into a normal source. It **moves** the data. It does not copy it.

1. The dialog starts in the user's Documents folder. The default file name is the SQL name plus `.csv`. The user can choose CSV or TSV. (For XLSX, the user uses "Export…", as for other CSV sources.) Tabellica writes the file with the export defaults for the extension (UTF-8 with BOM, CRLF; a tab as the delimiter for `.tsv`). The scratch file itself has no BOM and uses LF.
2. Tabellica writes the file and connects the source to the new path. This is the same operation as "Save as" for a CSV source ([06. Editing](06-editing.md), section 5.1). It refuses a path that is registered as another source.
3. Tabellica sets `scratch` to `false`. The source moves to the "Files" group.
4. Tabellica deletes the old file in the scratch directory.
5. The SQL name does not change ([ADR-0010](../adrs/0010-sql-naming.md)). SQL that uses `scratch_01` still works. The user can rename the SQL name.

If Tabellica cannot delete the old file, it ignores the error. The cleanup at the next start (section 6.7) deletes the file.

### 6.6 Export and delete

- "Export…" writes a copy of the table to a file. The scratch source does not change. It works as for other tables.
- "Delete scratch" removes the source and **deletes its file**. The GUI asks the user to confirm. Changes of the working copy are lost.
- Unregistration of a scratch source always deletes the file. This is true for the MCP tool `unregister_source` too. The MCP server does not ask for confirmation, as for its other write tools.
- "Change file location" is not available for a scratch source. The user uses "Save as…" instead.

### 6.7 Cleanup at start

When the GUI starts, Tabellica looks at the scratch directory of the workspace. It deletes each file that matches `scratch_NN.csv` (or is an unfinished temporary file) and is not registered as a source. It does not touch files with other names. The MCP server does not run this cleanup.

If a registered scratch file is missing, Tabellica shows `⚠` ([section 2.4](#24-when-tabellica-cannot-find-a-file)). This can happen when the user copies `workspace.json` to another PC without the data directory. The user can delete such a source.
