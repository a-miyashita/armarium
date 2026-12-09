// Operations on workbooks (11. Workbooks).
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { refreshSources } from "./actions";
import { api, CoreError } from "./api";
import type { WorkbookEdit } from "./bindings/WorkbookEdit";
import type { WorkbookInfo } from "./bindings/WorkbookInfo";
import type { WorkbookRun } from "./bindings/WorkbookRun";
import type { WorkbookView } from "./bindings/WorkbookView";
import i18n from "./i18n";
import { utf16Offset } from "./lib/consoles";
import { editorText, forgetEditors, showPosition } from "./lib/editors";
import { leading } from "./lib/workbooks";
import { showExtract } from "./remote";
import { ask, EMPTY_BOOK_UI, showError, showInfo, tabKey, useStore, workbookKey, type BookUi, type State } from "./store";

const t = (key: string, opts?: Record<string, unknown>) => i18n.t(key, opts);

const FILTERS = [{ name: "Tabellica workbook", extensions: ["tabsql", "armsql"] }];
const NEW_FILTERS = [{ name: "Tabellica workbook", extensions: ["tabsql"] }];

// `.armsql`: workbooks that Armarium (the old name of Tabellica) made (ADR-0019).
export const isWorkbook = (path: string) => /\.(tabsql|armsql)$/i.test(path);

/** The ID of the editor of a cell, or of the whole text. */
export const bookEditor = (id: string, cell: number | "text") => `${workbookKey(id)}:${cell}`;

/** The name for tabs and the tree: the file name without the extension. */
export function workbookName(workbooks: WorkbookInfo[], id: string): string {
  return workbooks.find((w) => w.id === id)?.fileName.replace(/\.(tabsql|armsql)$/i, "") ?? "?";
}

export function activeWorkbook(s: State = useStore.getState()): string | null {
  const tab = s.tabs.find((x) => tabKey(x) === s.active);
  return tab?.kind === "workbook" ? tab.workbookId : null;
}

export function setBookUi(id: string, patch: Partial<BookUi>) {
  useStore.setState((s) => ({ bookUi: { ...s.bookUi, [id]: { ...(s.bookUi[id] ?? EMPTY_BOOK_UI), ...patch } } }));
}

export async function refreshWorkbooks() {
  try {
    useStore.setState({ workbooks: await api.listWorkbooks() });
  } catch (e) {
    showError(e);
  }
}

// ----- Calls in order -----
// All calls that return the state of a workbook run one after the other. So an old state never replaces a new one.

const queues = new Map<string, Promise<unknown>>();

export function inOrder<T>(id: string, work: () => Promise<T>): Promise<T> {
  const next = (queues.get(id) ?? Promise.resolve()).then(work);
  queues.set(
    id,
    next.catch(() => {}),
  );
  return next;
}

function setBook(book: WorkbookView) {
  const old = useStore.getState().books[book.id];
  useStore.setState((s) => ({ books: { ...s.books, [book.id]: book } }));
  // Show the new rows of an extract where it is open.
  for (const c of book.cells) {
    const before = old?.cells.find((x) => x.id === c.id)?.status;
    if (c.spec.kind === "remote" && c.status.state === "done" && before && JSON.stringify(before) !== JSON.stringify(c.status)) {
      void showRows(book.id, c.spec.target);
    }
  }
}

/** The extract of a remote cell. */
export function cellExtract(s: State, id: string, target: string) {
  return s.sources
    .filter((x) => x.extract?.owner?.type === "workbook" && x.extract.owner.id === id)
    .flatMap((x) => x.tables)
    .find((x) => x.sqlName.toLowerCase() === target.toLowerCase());
}

async function showRows(id: string, target: string) {
  await refreshSources();
  const s = useStore.getState();
  const table = cellExtract(s, id, target);
  if (table && s.metas[table.id]) await showExtract(table.id).catch(showError);
}

/** Reads the state of an open workbook again. */
export function refreshBook(id: string) {
  void inOrder(id, async () => {
    if (useStore.getState().books[id]) setBook(await api.openWorkbook(id));
  }).catch(showError);
}

/** Reads a workbook for its tab. */
export function loadBook(id: string): Promise<void> {
  return inOrder(id, async () => setBook(await api.openWorkbook(id)));
}

// ----- Edits -----

/** The text that the user types goes to the engine after a short pause. */
interface Typed {
  edit: WorkbookEdit;
  timer: ReturnType<typeof setTimeout>;
}

const typed = new Map<string, Map<string, Typed>>();
const PAUSE_MS = 300;

/** True if the engine does not have the text of this field yet. */
export const isTyped = (id: string, field: string) => typed.get(id)?.has(field) ?? false;

/** Sends an edit after a pause in typing. `null`: the field has the value of the engine again. */
export function typeEdit(id: string, field: string, edit: WorkbookEdit | null) {
  const fields = typed.get(id) ?? new Map<string, Typed>();
  typed.set(id, fields);
  const old = fields.get(field);
  clearTimeout(old?.timer);
  if (!edit) {
    fields.delete(field);
    return;
  }
  // The version of the text from which the user started.
  if (edit.op === "setText" && old?.edit.op === "setText") edit = { ...edit, baseVersion: old.edit.baseVersion };
  fields.set(field, { edit, timer: setTimeout(() => void send(id, field), PAUSE_MS) });
}

/** Returns false if the engine refused the edit. Then the text of the user stays in the field. */
function send(id: string, field: string): Promise<boolean> {
  return inOrder(id, async () => {
    const fields = typed.get(id);
    const x = fields?.get(field);
    if (!fields || !x) return true;
    clearTimeout(x.timer);
    try {
      const book = await api.editWorkbook(id, x.edit);
      if (fields.get(field) === x) fields.delete(field);
      setBook(book);
      return true;
    } catch (e) {
      // The cell does not exist any more.
      if (e instanceof CoreError && e.code === "NOT_FOUND") fields.delete(field);
      showError(e);
      return false;
    }
  });
}

/** Sends all typed text now. */
export async function flushEdits(id: string): Promise<boolean> {
  const all = await Promise.all([...(typed.get(id)?.keys() ?? [])].map((field) => send(id, field)));
  return all.every(Boolean);
}

/** Returns the workbooks that have text that the engine refused. */
export async function flushAllEdits(): Promise<string[]> {
  const ids = [...typed.keys()];
  const ok = await Promise.all(ids.map(flushEdits));
  return ids.filter((_, i) => !ok[i]);
}

function forgetTyped(id: string) {
  for (const x of typed.get(id)?.values() ?? []) clearTimeout(x.timer);
  typed.delete(id);
}

/** Applies an edit now. Throws the error of the engine, so that a dialog can show it. */
export async function editBook(id: string, edit: WorkbookEdit): Promise<void> {
  if (!(await flushEdits(id))) return;
  await inOrder(id, async () => setBook(await api.editWorkbook(id, edit)));
}

export async function saveWorkbook(id: string) {
  if (!(await flushEdits(id))) return;
  await api.flushWorkbooks().catch(showError);
  refreshBook(id);
}

/** Decides a conflict with another program. */
export async function resolveConflict(id: string, keep: boolean) {
  if (!keep) forgetTyped(id);
  else if (!(await flushEdits(id))) return;
  await inOrder(id, async () => setBook(await api.resolveWorkbook(id, keep))).catch(showError);
}

// ----- Runs -----

export async function runBook(id: string, run: WorkbookRun) {
  if (useStore.getState().books[id]?.running || !(await flushEdits(id))) return;
  try {
    await api.runWorkbook(id, run);
    // The run was not in the queue, so read its state again in order.
    await loadBook(id);
  } catch (e) {
    showError(e);
    return;
  } finally {
    await refreshSources();
  }
  // Show the place of the error in the SQL.
  const failed = useStore.getState().books[id]?.cells.find((c) => c.status.state === "error");
  if (failed?.status.state === "error" && failed.status.error.position != null) {
    const editor = bookEditor(id, failed.id);
    showPosition(editor, leading(editorText(editor) ?? "") + utf16Offset(failed.sql, failed.status.error.position));
  }
}

export function stopBook(id: string) {
  void api.stopWorkbook(id).catch(showError);
}

// ----- Files -----

export async function openWorkbook(id: string) {
  useStore.setState((s) => ({
    tabs: s.tabs.some((x) => tabKey(x) === workbookKey(id)) ? s.tabs : [...s.tabs, { kind: "workbook", workbookId: id }],
    active: workbookKey(id),
  }));
}

/** "+ Open workbook…": registers a file and opens it. */
export async function openWorkbookFile(path?: string) {
  const file = path ?? (await openDialog({ multiple: false, filters: FILTERS }));
  if (typeof file !== "string") return;
  try {
    const id = await api.addWorkbook(file, false);
    await refreshWorkbooks();
    await openWorkbook(id);
  } catch (e) {
    showError(e);
  }
}

/** Makes a new workbook file. Returns its ID, or null if the user cancels. */
export async function newWorkbook(show: boolean): Promise<string | null> {
  const picked = await saveDialog({ defaultPath: "workbook.tabsql", filters: NEW_FILTERS });
  if (!picked) return null;
  try {
    const id = await api.addWorkbook(isWorkbook(picked) ? picked : `${picked}.tabsql`, true);
    await refreshWorkbooks();
    if (show) await openWorkbook(id);
    return id;
  } catch (e) {
    showError(e);
    return null;
  }
}

/** Saves the workbook and closes its tab. Returns false if the tab stays open. */
export async function closeWorkbook(id: string): Promise<boolean> {
  const name = workbookName(useStore.getState().workbooks, id);
  if (useStore.getState().books[id]?.running) {
    showInfo(t("workbook.stillRunning"));
    return false;
  }
  try {
    if (!(await flushEdits(id))) throw new Error(t("workbook.notSaved", { name }));
    await inOrder(id, () => api.closeWorkbook(id, false));
  } catch (e) {
    const r = await ask({
      title: t("workbook.notSaved", { name }),
      body: e instanceof Error ? e.message : String(e),
      buttons: [
        { id: "cancel", label: t("dialog.cancel"), primary: true },
        { id: "discard", label: t("workbook.closeDiscard") },
      ],
    });
    if (r.button !== "discard") return false;
    try {
      await inOrder(id, () => api.closeWorkbook(id, true));
    } catch (e2) {
      showError(e2);
      return false;
    }
  }
  forgetTyped(id);
  useStore.getState().closeTab(workbookKey(id));
  useStore.setState((s) => {
    const { [id]: _book, ...books } = s.books;
    const { [id]: _ui, ...bookUi } = s.bookUi;
    return { books, bookUi };
  });
  // The editors leave the page after this event, and then keep their state. Remove the state after that.
  setTimeout(() => forgetEditors(`${workbookKey(id)}:`), 0);
  return true;
}

/** Unregisters a workbook. Asks what to do with its extracts. */
export async function removeWorkbook(id: string) {
  const s = useStore.getState();
  const extracts = s.sources.filter((x) => x.extract?.owner?.type === "workbook" && x.extract.owner.id === id);
  const r = await ask({
    title: t("tree.unregister"),
    body: t(extracts.length ? "workbook.confirmRemoveExtracts" : "workbook.confirmRemove", { name: workbookName(s.workbooks, id) }),
    list: extracts.length ? extracts.flatMap((x) => x.tables.map((tb) => tb.sqlName)) : undefined,
    buttons: [
      { id: "cancel", label: t("dialog.cancel") },
      ...(extracts.length ? [{ id: "delete", label: t("workbook.deleteExtracts") }] : []),
      { id: "keep", label: t(extracts.length ? "workbook.keepExtracts" : "tree.unregister"), primary: true },
    ],
  });
  if (r.button === "cancel") return;
  if (s.tabs.some((x) => tabKey(x) === workbookKey(id)) && !(await closeWorkbook(id))) return;
  try {
    await api.removeWorkbook(id, r.button === "delete");
  } catch (e) {
    showError(e);
  }
  await Promise.all([refreshWorkbooks(), refreshSources()]);
}
