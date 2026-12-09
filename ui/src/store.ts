// Application state (Zustand).
import { create } from "zustand";
import type { ConnectionInfo } from "./bindings/ConnectionInfo";
import type { ExtractResult } from "./bindings/ExtractResult";
import type { RemoteSchema } from "./bindings/RemoteSchema";
import type { SourceInfo } from "./bindings/SourceInfo";
import type { StatementResult } from "./bindings/StatementResult";
import type { TableInfo } from "./bindings/TableInfo";
import type { TableMeta } from "./bindings/TableMeta";
import type { ViewSpec } from "./bindings/ViewSpec";
import type { WorkbookInfo } from "./bindings/WorkbookInfo";
import type { WorkbookView } from "./bindings/WorkbookView";
import { nextNumber, type Console } from "./lib/consoles";

export interface TableTab {
  kind: "table";
  tableId: number;
  viewId: number | null;
  viewSpec: ViewSpec | null;
  viewTotal: number | null;
}

export interface ConsoleTab {
  kind: "console";
  consoleId: string;
}

export interface WorkbookTab {
  kind: "workbook";
  workbookId: string;
}

export type Tab = TableTab | ConsoleTab | WorkbookTab;

export const tableKey = (tableId: number) => `t${tableId}`;
export const consoleKey = (consoleId: string) => `c${consoleId}`;
export const workbookKey = (workbookId: string) => `w${workbookId}`;
export const tabKey = (t: Tab) =>
  t.kind === "table" ? tableKey(t.tableId) : t.kind === "console" ? consoleKey(t.consoleId) : workbookKey(t.workbookId);

/** What a console shows below its editor. Not saved. */
export interface ConsoleRun {
  running: boolean;
  /** The ID of a remote run, for the cancel. */
  runId: string | null;
  error: string | null;
  /** The results of a local console. */
  results: StatementResult[];
  activeResult: number | null;
  /** The result of a remote console, and the time of the run. */
  extract: { result: ExtractResult; at: number } | null;
}

export const EMPTY_RUN: ConsoleRun = { running: false, runId: null, error: null, results: [], activeResult: null, extract: null };

/** How a workbook tab shows its workbook. Not saved. */
export interface BookUi {
  /** "Edit as text". */
  text: boolean;
  /** The cells that show their rows. */
  open: number[];
}

export const EMPTY_BOOK_UI: BookUi = { text: false, open: [] };

/** The schemas of a connection in the tree. */
export type SchemaState = { state: "loading" } | { state: "error"; message: string } | { state: "ready"; schemas: RemoteSchema[] };

/** An entry of the query history. `connectionId: null` is Local. */
export interface HistoryEntry {
  connectionId: string | null;
  sql: string;
}

const HISTORY_SIZE = 100;

export interface Settings {
  language: string;
  theme: "light" | "dark" | "system";
  nullDisplay: "empty" | "null";
}

export interface Layout {
  leftWidth: number;
  leftCollapsed: boolean;
  /** The height of the SQL editor in a console. */
  editorHeight: number;
}

export interface DialogButton {
  id: string;
  label: string;
  primary?: boolean;
}

export interface DialogRequest {
  title: string;
  body?: string;
  list?: string[];
  buttons: DialogButton[];
  input?: { label: string; value: string };
  resolve: (result: { button: string; value?: string }) => void;
}

export interface State {
  sources: SourceInfo[];
  metas: Record<number, TableMeta>;
  tabs: Tab[];
  /** The key of the active tab (`tabKey`). */
  active: string | null;
  connections: ConnectionInfo[];
  schemas: Record<string, SchemaState>;
  consoles: Console[];
  runs: Record<string, ConsoleRun>;
  /** The console that was active last, for each data source (`connectionId ?? "local"`). */
  lastConsole: Record<string, string>;
  /** Running work on an extract (refresh or count), by source ID. The value is the run ID. */
  extractJobs: Record<string, string>;
  /** The registered workbooks. */
  workbooks: WorkbookInfo[];
  /** The open workbooks, by ID. */
  books: Record<string, WorkbookView>;
  bookUi: Record<string, BookUi>;
  /** The console of the dialog "Add to workbook". */
  addToWorkbook: string | null;
  /** The connection dialog: `{ id: null }` makes a new connection. */
  connectionDialog: { id: string | null } | null;
  settings: Settings;
  layout: Layout;
  history: HistoryEntry[];
  selectionCount: number;
  /** Incremented when a table changes, so that the grid fetches again. */
  versions: Record<number, number>;
  dialogs: DialogRequest[];
  message: { kind: "error" | "info"; text: string; action?: { label: string; run: () => void } } | null;
  /** Long operations, by task name. */
  progress: Record<string, { done: number; total: number | null }>;

  set: (patch: Partial<State>) => void;
  setMeta: (meta: TableMeta) => void;
  bump: (tableId: number) => void;
  openTab: (tableId: number) => void;
  activate: (key: string) => void;
  closeTab: (key: string) => void;
  addConsole: (c: Omit<Console, "number">) => void;
  updateConsole: (id: string, patch: Partial<Console>) => void;
  patchRun: (id: string, patch: Partial<ConsoleRun>) => void;
  updateTab: (tableId: number, patch: Partial<TableTab>) => void;
  setSettings: (patch: Partial<Settings>) => void;
  setLayout: (patch: Partial<Layout>) => void;
  addHistory: (connectionId: string | null, sql: string) => void;
}

export const useStore = create<State>((set, get) => ({
  sources: [],
  metas: {},
  tabs: [],
  active: null,
  connections: [],
  schemas: {},
  consoles: [],
  runs: {},
  lastConsole: {},
  extractJobs: {},
  workbooks: [],
  books: {},
  bookUi: {},
  addToWorkbook: null,
  connectionDialog: null,
  settings: { language: "en", theme: "system", nullDisplay: "empty" },
  layout: { leftWidth: 260, leftCollapsed: false, editorHeight: 220 },
  history: [],
  selectionCount: 0,
  versions: {},
  dialogs: [],
  message: null,
  progress: {},

  set: (patch) => set(patch),
  setMeta: (meta) => set((s) => ({ metas: { ...s.metas, [meta.id]: meta } })),
  bump: (tableId) => set((s) => ({ versions: { ...s.versions, [tableId]: (s.versions[tableId] ?? 0) + 1 } })),
  openTab: (tableId) =>
    set((s) => ({
      tabs: s.tabs.some((t) => tabKey(t) === tableKey(tableId))
        ? s.tabs
        : [...s.tabs, { kind: "table", tableId, viewId: null, viewSpec: null, viewTotal: null }],
      active: tableKey(tableId),
    })),
  activate: (key) =>
    set((s) => {
      const c = s.consoles.find((x) => consoleKey(x.id) === key);
      return { active: key, ...(c && { lastConsole: { ...s.lastConsole, [c.connectionId ?? "local"]: c.id } }) };
    }),
  closeTab: (key) =>
    set((s) => {
      const i = s.tabs.findIndex((t) => tabKey(t) === key);
      const tabs = s.tabs.filter((t) => tabKey(t) !== key);
      const next = tabs[Math.max(0, i - 1)];
      return {
        tabs,
        consoles: s.consoles.filter((c) => consoleKey(c.id) !== key),
        active: s.active !== key ? s.active : next ? tabKey(next) : null,
      };
    }),
  addConsole: (c) => {
    set((s) => ({
      consoles: [...s.consoles, { ...c, number: nextNumber(s.consoles, c.connectionId) }],
      tabs: [...s.tabs, { kind: "console", consoleId: c.id }],
    }));
    get().activate(consoleKey(c.id));
  },
  updateConsole: (id, patch) => set((s) => ({ consoles: s.consoles.map((c) => (c.id === id ? { ...c, ...patch } : c)) })),
  patchRun: (id, patch) => set((s) => ({ runs: { ...s.runs, [id]: { ...(s.runs[id] ?? EMPTY_RUN), ...patch } } })),
  updateTab: (tableId, patch) =>
    set((s) => ({ tabs: s.tabs.map((t) => (t.kind === "table" && t.tableId === tableId ? { ...t, ...patch } : t)) })),
  setSettings: (patch) => set((s) => ({ settings: { ...s.settings, ...patch } })),
  setLayout: (patch) => set((s) => ({ layout: { ...s.layout, ...patch } })),
  addHistory: (connectionId, sql) =>
    set((s) => {
      const same = (h: HistoryEntry) => h.connectionId === connectionId;
      const own = [{ connectionId, sql }, ...s.history.filter((h) => same(h) && h.sql !== sql)].slice(0, HISTORY_SIZE);
      return { history: [...own, ...s.history.filter((h) => !same(h))] };
    }),
}));

/** Shows a modal dialog and waits for the answer. */
export function ask(req: Omit<DialogRequest, "resolve">): Promise<{ button: string; value?: string }> {
  return new Promise((resolve) => {
    useStore.setState((s) => ({ dialogs: [...s.dialogs, { ...req, resolve }] }));
  });
}

/** Asks for a line of text. Returns null if the user cancels. */
export async function promptText(title: string, label: string, value: string, ok: string, cancel: string) {
  const r = await ask({
    title,
    input: { label, value },
    buttons: [
      { id: "cancel", label: cancel },
      { id: "ok", label: ok, primary: true },
    ],
  });
  return r.button === "ok" ? (r.value ?? "") : null;
}

export function showError(e: unknown) {
  const text = e instanceof Error ? e.message : String(e);
  useStore.setState({ message: { kind: "error", text } });
}

export function showInfo(text: string, action?: { label: string; run: () => void }) {
  useStore.setState({ message: { kind: "info", text, action } });
}

/**
 * True if the user must save the table. Tabellica saves a scratch table by itself,
 * so it counts as unsaved only if the automatic save failed (04. Workspace, section 6.4).
 */
export function needsSave(sources: SourceInfo[], meta: TableMeta | undefined): boolean {
  if (!meta?.dirty) return false;
  if (!meta.scratch) return true;
  return findTable(sources, meta.id)?.table.autoSaveFailed ?? false;
}

/** Finds a table and its source in the source list. */
export function findTable(sources: SourceInfo[], tableId: number) {
  for (const s of sources) {
    const t = s.tables.find((t) => t.id === tableId);
    if (t) return { source: s, table: t };
  }
  return undefined;
}

/** The name of a table for tabs and messages. The file name of an extract means nothing to the user. */
export function tableLabel(found: { source: SourceInfo; table: TableInfo }): string {
  const { source, table } = found;
  if (source.extract) return table.sqlName;
  return table.sheet ? `${source.fileName} / ${table.sheet}` : source.fileName;
}

/** The table of the active tab, or null if another tab is active. */
export function activeTableId(s: State): number | null {
  const tab = s.tabs.find((t) => tabKey(t) === s.active);
  return tab?.kind === "table" ? tab.tableId : null;
}

/** The tab of a table, if it is open. */
export function tableTab(s: State, tableId: number): TableTab | undefined {
  return s.tabs.find((t): t is TableTab => t.kind === "table" && t.tableId === tableId);
}

export function connectionName(connections: ConnectionInfo[], id: string): string {
  return connections.find((c) => c.id === id)?.settings.name ?? "?";
}
