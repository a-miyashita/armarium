// Typed functions that call the Tauri commands (src-tauri/src/commands.rs).
// The types come from Rust through ts-rs (src/bindings).
import { invoke } from "@tauri-apps/api/core";
import type { AddSourceResult } from "./bindings/AddSourceResult";
import type { AddToWorkbook } from "./bindings/AddToWorkbook";
import type { ConnectionInfo } from "./bindings/ConnectionInfo";
import type { ConnectionSettings } from "./bindings/ConnectionSettings";
import type { CompletionTable } from "./bindings/CompletionTable";
import type { EditOp } from "./bindings/EditOp";
import type { EditResult } from "./bindings/EditResult";
import type { ErrorPayload } from "./bindings/ErrorPayload";
import type { ExportFormat } from "./bindings/ExportFormat";
import type { ExtractResult } from "./bindings/ExtractResult";
import type { ReadOptions } from "./bindings/ReadOptions";
import type { RemoteRun } from "./bindings/RemoteRun";
import type { RemoteSchema } from "./bindings/RemoteSchema";
import type { RowPage } from "./bindings/RowPage";
import type { ScratchInfo } from "./bindings/ScratchInfo";
import type { SourceInfo } from "./bindings/SourceInfo";
import type { SqlRun } from "./bindings/SqlRun";
import type { TableDiff } from "./bindings/TableDiff";
import type { TableInfo } from "./bindings/TableInfo";
import type { TableMeta } from "./bindings/TableMeta";
import type { ViewSpec } from "./bindings/ViewSpec";
import type { WorkbookEdit } from "./bindings/WorkbookEdit";
import type { WorkbookInfo } from "./bindings/WorkbookInfo";
import type { WorkbookLiteral } from "./bindings/WorkbookLiteral";
import type { WorkbookRun } from "./bindings/WorkbookRun";
import type { WorkbookView } from "./bindings/WorkbookView";

/** An error from the core, with a stable code (02. Architecture, section 7). */
export class CoreError extends Error {
  code: string;
  /** Only for an error of a remote server: the character (from 1) in the SQL text. */
  position: number | null;
  constructor(payload: ErrorPayload) {
    super(payload.message);
    this.code = payload.code;
    this.position = payload.position;
  }
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    if (e && typeof e === "object" && "code" in e && "message" in e) {
      throw new CoreError(e as ErrorPayload);
    }
    throw new CoreError({ code: "INTERNAL", message: String(e), position: null });
  }
}

export const api = {
  listSources: () => call<SourceInfo[]>("list_sources"),
  addSources: (paths: string[]) => call<AddSourceResult[]>("add_sources", { paths }),
  removeSource: (sourceId: string) => call<void>("remove_source", { sourceId }),
  renameTable: (tableId: number, name: string) => call<TableInfo>("rename_table", { tableId, name }),
  relocateSource: (sourceId: string, path: string) => call<void>("relocate_source", { sourceId, path }),
  getReadOptions: (tableId: number) => call<ReadOptions>("get_read_options", { tableId }),
  setReadOptions: (tableId: number, options: ReadOptions) =>
    call<TableMeta>("set_read_options", { tableId, options }),
  openTable: (tableId: number) => call<TableMeta>("open_table", { tableId }),
  tableMeta: (tableId: number) => call<TableMeta>("table_meta", { tableId }),
  reloadTable: (tableId: number) => call<TableMeta>("reload_table", { tableId }),
  fetchRows: (tableId: number, viewId: number | null, offset: number, limit: number) =>
    call<RowPage>("fetch_rows", { tableId, viewId, offset, limit }),
  createView: (tableId: number, spec: ViewSpec) =>
    call<{ viewId: number; total: number }>("create_view", { tableId, spec }),
  closeView: (viewId: number) => call<void>("close_view", { viewId }),
  applyEdit: (tableId: number, op: EditOp) => call<EditResult>("apply_edit", { tableId, op }),
  undo: (tableId: number) => call<TableMeta>("undo", { tableId }),
  redo: (tableId: number) => call<TableMeta>("redo", { tableId }),
  saveTable: (tableId: number, force: boolean) => call<TableMeta>("save_table", { tableId, force }),
  saveTableAs: (tableId: number, path: string, format: ExportFormat | null) =>
    call<TableMeta>("save_table_as", { tableId, path, format }),
  exportTable: (tableId: number, path: string, format: ExportFormat) =>
    call<void>("export_table", { tableId, path, format }),
  exportResult: (resultId: number, path: string, format: ExportFormat) =>
    call<void>("export_result", { resultId, path, format }),
  saveResultAsScratch: (resultId: number) => call<ScratchInfo>("save_result_as_scratch", { resultId }),
  /** Saves all dirty scratch tables now. Returns the tables that could not be saved. */
  flushScratch: () => call<number[]>("flush_scratch"),
  runSql: (text: string, allowNoUndo = false) => call<SqlRun>("run_sql", { text, allowNoUndo }),
  fetchResult: (resultId: number, offset: number, limit: number) =>
    call<RowPage>("fetch_result", { resultId, offset, limit }),
  interrupt: () => call<void>("interrupt"),
  completion: () => call<CompletionTable[]>("completion"),
  dirtyTables: () => call<TableInfo[]>("dirty_tables"),
  checkExternalChanges: () => call<number[]>("check_external_changes"),
  diffTable: (tableId: number) => call<TableDiff>("diff_table", { tableId }),
  listConnections: () => call<ConnectionInfo[]>("list_connections"),
  addConnection: (settings: ConnectionSettings, password: string | null) =>
    call<ConnectionInfo>("add_connection", { settings, password }),
  /** `password: null` keeps the stored password. */
  updateConnection: (connectionId: string, settings: ConnectionSettings, password: string | null) =>
    call<ConnectionInfo>("update_connection", { connectionId, settings, password }),
  removeConnection: (connectionId: string) => call<void>("remove_connection", { connectionId }),
  /** Returns the version of the server. */
  testConnection: (connectionId: string | null, settings: ConnectionSettings, password: string | null) =>
    call<string>("test_connection", { connectionId, settings, password }),
  remoteSchemas: (connectionId: string, refresh: boolean) =>
    call<RemoteSchema[]>("remote_schemas", { connectionId, refresh }),
  runRemote: (request: RemoteRun) => call<ExtractResult>("run_remote", { request }),
  refreshExtract: (sourceId: string, runId: string, allRows: boolean) =>
    call<ExtractResult>("refresh_extract", { sourceId, runId, allRows }),
  countRemoteRows: (sourceId: string, runId: string) => call<number>("count_remote_rows", { sourceId, runId }),
  cancelRemote: (runId: string) => call<void>("cancel_remote", { runId }),
  duplicateAsScratch: (tableId: number) => call<ScratchInfo>("duplicate_as_scratch", { tableId }),
  keepExtract: (sourceId: string, name: string, consoleId: string) =>
    call<void>("keep_extract", { sourceId, name, consoleId }),
  listWorkbooks: () => call<WorkbookInfo[]>("list_workbooks"),
  /** Returns the ID. `create` writes a new empty workbook first. */
  addWorkbook: (path: string, create: boolean) => call<string>("add_workbook", { path, create }),
  removeWorkbook: (workbookId: string, deleteExtracts: boolean) =>
    call<void>("remove_workbook", { workbookId, deleteExtracts }),
  /** Opens a workbook, or returns the state of an open one. */
  openWorkbook: (workbookId: string) => call<WorkbookView>("open_workbook", { workbookId }),
  closeWorkbook: (workbookId: string, discard: boolean) => call<void>("close_workbook", { workbookId, discard }),
  editWorkbook: (workbookId: string, edit: WorkbookEdit) => call<WorkbookView>("edit_workbook", { workbookId, edit }),
  resolveWorkbook: (workbookId: string, keep: boolean) => call<WorkbookView>("resolve_workbook", { workbookId, keep }),
  /** Saves all workbooks now. Returns the workbooks that could not be saved. */
  flushWorkbooks: () => call<string[]>("flush_workbooks"),
  runWorkbook: (workbookId: string, run: WorkbookRun) => call<WorkbookView>("run_workbook", { workbookId, run }),
  stopWorkbook: (workbookId: string) => call<void>("stop_workbook", { workbookId }),
  workbookLiterals: (workbookId: string, sql: string) =>
    call<WorkbookLiteral[]>("workbook_literals", { workbookId, sql }),
  addToWorkbook: (request: AddToWorkbook) => call<WorkbookView>("add_to_workbook", { request }),
  showInExplorer: (path: string) => call<void>("show_in_explorer", { path }),
  loadUiState: () => call<unknown>("load_ui_state"),
  saveUiState: (state: unknown) => call<void>("save_ui_state", { state }),
  mcpInfo: () => call<{ command: string | null; workspace: string }>("mcp_info"),
};

/** The default export format for a file name. */
export function formatForPath(path: string, encoding = "UTF-8", bom = true): ExportFormat {
  const lower = path.toLowerCase();
  if (lower.endsWith(".xlsx")) return { format: "xlsx", sheetName: null };
  const tsv = lower.endsWith(".tsv") || lower.endsWith(".tab");
  return {
    format: "csv",
    encoding,
    bom,
    delimiter: tsv ? "\t" : ",",
    lineEnding: "crlf",
    quoteAll: false,
    header: true,
  };
}
