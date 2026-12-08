// Operations on connections, consoles, and extracts (10. Remote sources and extracts).
import { openTable, refreshMeta, refreshSources, refreshView } from "./actions";
import { api, CoreError } from "./api";
import type { StatementResult } from "./bindings/StatementResult";
import i18n from "./i18n";
import { defaultExtractName, limitOf, nextNumber, ownerOf, peekName, quotePostgres, utf16Offset, type RowLimit } from "./lib/consoles";
import { editorText, insertText, replaceText, showPosition, textToRun } from "./lib/editors";
import {
  ask,
  connectionName,
  consoleKey,
  findTable,
  promptText,
  showError,
  showInfo,
  tableTab,
  useStore,
} from "./store";
import { openWorkbook } from "./workbooks";

const t = (key: string, opts?: Record<string, unknown>) => i18n.t(key, opts);

// ----- Connections -----

export async function refreshConnections() {
  try {
    const connections = await api.listConnections();
    useStore.setState({ connections });
  } catch (e) {
    showError(e);
  }
}

/** Reads the schemas of a connection for the tree and for the completion. */
export async function loadSchemas(connectionId: string, refresh = false) {
  const set = (x: ReturnType<typeof useStore.getState>["schemas"][string]) =>
    useStore.setState((s) => ({ schemas: { ...s.schemas, [connectionId]: x } }));
  if (useStore.getState().schemas[connectionId]?.state === "loading") return;
  set({ state: "loading" });
  try {
    set({ state: "ready", schemas: await api.remoteSchemas(connectionId, refresh) });
  } catch (e) {
    set({ state: "error", message: e instanceof Error ? e.message : String(e) });
  }
}

export function forgetSchemas(connectionId: string) {
  useStore.setState((s) => {
    const { [connectionId]: _old, ...schemas } = s.schemas;
    return { schemas };
  });
}

export async function removeConnection(connectionId: string) {
  const r = await ask({
    title: t("connection.remove"),
    body: t("connection.confirmRemove", { name: connectionName(useStore.getState().connections, connectionId) }),
    buttons: [
      { id: "cancel", label: t("dialog.cancel") },
      { id: "ok", label: t("connection.remove"), primary: true },
    ],
  });
  if (r.button !== "ok") return;
  try {
    await api.removeConnection(connectionId);
    forgetSchemas(connectionId);
  } catch (e) {
    showError(e);
  }
  await refreshConnections();
}

// ----- Consoles -----

/** The names that a new extract cannot use. */
export function usedNames(): string[] {
  const s = useStore.getState();
  return [...s.sources.flatMap((x) => x.tables.map((tb) => tb.sqlName)), ...s.consoles.map((c) => c.extractName)];
}

export function newConsole(connectionId: string | null, text = ""): string {
  const s = useStore.getState();
  const id = crypto.randomUUID();
  const extractName = connectionId ? defaultExtractName(connectionName(s.connections, connectionId), usedNames()) : "";
  s.addConsole({ id, connectionId, text, extractName, rowLimit: "default", peek: null });
  return id;
}

/** Inserts text at the cursor of the last console of a data source, and shows this console. */
export function insertIntoConsole(connectionId: string | null, text: string) {
  const s = useStore.getState();
  const own = s.consoles.filter((c) => c.connectionId === connectionId && !c.peek);
  const last = s.lastConsole[connectionId ?? "local"];
  const c = own.find((x) => x.id === last) ?? own[own.length - 1];
  if (!c) {
    newConsole(connectionId, text);
    return;
  }
  if (insertText(c.id, text)) s.updateConsole(c.id, { text: editorText(c.id) ?? c.text });
  else s.updateConsole(c.id, { text: c.text ? `${c.text}\n${text}` : text });
  s.activate(consoleKey(c.id));
}

/** Replaces the text of a console (from the history, or for a peek). */
export function setConsoleText(id: string, text: string) {
  replaceText(id, text);
  useStore.getState().updateConsole(id, { text });
}

export function runConsole(id: string) {
  const s = useStore.getState();
  const c = s.consoles.find((x) => x.id === id);
  if (!c || s.runs[id]?.running) return;
  const part = textToRun(id, c.connectionId != null);
  if (!part?.text.trim()) return;
  if (c.connectionId) void runRemote(id, part.text, part.from);
  else void runLocal(id, part.text, part.from);
}

export function cancelConsole(id: string) {
  const run = useStore.getState().runs[id];
  if (run?.runId) void api.cancelRemote(run.runId).catch(showError);
  else void api.interrupt();
}

/** True if a local console or a local cell runs. The engine runs one local statement at a time. */
export function localRunning(s: ReturnType<typeof useStore.getState>): boolean {
  const cells = Object.values(s.books).flatMap((b) => b.cells);
  if (cells.some((c) => c.status.state === "running" && c.spec.kind !== "remote")) return true;
  return s.consoles.some((c) => c.connectionId == null && s.runs[c.id]?.running);
}

/** Runs local SQL. If a statement is too large to undo, asks the user and runs the rest again. */
async function runLocal(id: string, text: string, from: number) {
  const s = useStore.getState();
  if (localRunning(s)) return;
  s.addHistory(null, text.trim());
  // Close the old results.
  for (const r of s.runs[id]?.results ?? []) {
    if (r.resultId != null) void api.closeView(r.resultId).catch(() => {});
  }
  s.patchRun(id, { running: true, error: null, results: [], activeResult: null });
  let pending = text;
  let allow = false;
  const all: StatementResult[] = [];
  try {
    for (;;) {
      const before = all.length;
      const run = await api.runSql(pending, allow);
      all.push(...run.results);
      if (!run.error) break;
      if (run.error.code === "UNDO_LIMIT_EXCEEDED") {
        const r = await ask({
          title: t("sql.run"),
          body: t("sql.undoLimit"),
          buttons: [
            { id: "no", label: t("dialog.no") },
            { id: "yes", label: t("dialog.yes"), primary: true },
          ],
        });
        if (r.button === "yes") {
          // Continue from the statement that failed.
          pending = pending.slice(run.error.offset);
          allow = true;
          continue;
        }
      }
      const message = `${run.error.code}: ${run.error.message}`;
      s.patchRun(id, { error: t("sql.errorAt", { index: before + run.error.statementIndex + 1, message }) });
      showPosition(id, from + text.length - pending.length + run.error.offset);
      break;
    }
  } catch (e) {
    showError(e);
  } finally {
    const lastRows = [...all].reverse().find((r) => r.resultId != null);
    s.patchRun(id, { running: false, results: all, activeResult: lastRows?.resultId ?? null });
    // Tables that DML changed.
    const changed = new Set(all.flatMap((r) => (r.kind === "changed" ? [r.tableId] : [])));
    for (const tableId of changed) {
      await refreshMeta(tableId);
      await refreshView(tableId);
    }
    if (changed.size) await refreshSources();
  }
}

/** Runs SQL on the remote database. The result becomes an extract. */
async function runRemote(id: string, text: string, from: number) {
  const s = useStore.getState();
  const c = s.consoles.find((x) => x.id === id);
  if (!c?.connectionId) return;
  const runId = crypto.randomUUID();
  if (!c.peek) s.addHistory(c.connectionId, text.trim());
  s.patchRun(id, { running: true, runId, error: null });
  try {
    const result = await api.runRemote({
      runId,
      connectionId: c.connectionId,
      sql: text,
      extractName: c.extractName.trim(),
      rowLimit: limitOf(c, s.connections.find((x) => x.id === c.connectionId)),
      owner: ownerOf(c),
    });
    await showExtract(result.tableId);
    s.patchRun(id, { extract: { result, at: Date.now() } });
  } catch (e) {
    if (e instanceof CoreError && e.code === "CANCELLED") {
      s.patchRun(id, { error: t("console.cancelled") });
    } else {
      s.patchRun(id, { error: e instanceof Error ? e.message : String(e) });
      if (e instanceof CoreError && e.position != null) showPosition(id, from + utf16Offset(text, e.position));
    }
  } finally {
    s.patchRun(id, { running: false, runId: null });
  }
}

/** Reads the new rows of an extract after a run. */
export async function showExtract(tableId: number) {
  await refreshSources();
  useStore.getState().setMeta(await api.openTable(tableId));
  if (tableTab(useStore.getState(), tableId)) await refreshView(tableId);
  else useStore.getState().bump(tableId);
}

/** A double-click on a remote table: shows its first rows (section 5.6). */
export function peekTable(connectionId: string, schema: string, table: string) {
  const s = useStore.getState();
  const extractName = peekName(connectionName(s.connections, connectionId), table);
  const sql = `SELECT * FROM ${quotePostgres(schema)}.${quotePostgres(table)} LIMIT 1000;`;
  const open = s.consoles.find((c) => c.connectionId === connectionId && c.peek?.extractName === extractName);
  const id = open?.id ?? crypto.randomUUID();
  if (open) {
    if (s.runs[id]?.running) {
      s.activate(consoleKey(id));
      return;
    }
    setConsoleText(id, sql);
    s.updateConsole(id, { extractName });
    s.activate(consoleKey(id));
  } else {
    s.addConsole({ id, connectionId, text: sql, extractName, rowLimit: "default", peek: { extractName, table } });
  }
  void runRemote(id, sql, 0);
}

// ----- Extracts -----

/** Runs work on the server for an extract. The status bar shows the progress and the cancel button. */
async function extractJob<T>(sourceId: string, work: (runId: string) => Promise<T>): Promise<T | undefined> {
  if (useStore.getState().extractJobs[sourceId]) return undefined;
  const runId = crypto.randomUUID();
  useStore.setState((s) => ({ extractJobs: { ...s.extractJobs, [sourceId]: runId } }));
  try {
    return await work(runId);
  } catch (e) {
    if (e instanceof CoreError && e.code === "CANCELLED") showInfo(t("console.cancelled"));
    else showError(e);
    return undefined;
  } finally {
    useStore.setState((s) => {
      const { [sourceId]: _done, ...extractJobs } = s.extractJobs;
      return { extractJobs };
    });
  }
}

export async function refreshExtract(sourceId: string, allRows = false) {
  await extractJob(sourceId, async (runId) => {
    const r = await api.refreshExtract(sourceId, runId, allRows);
    await showExtract(r.tableId);
  });
}

export function countRows(sourceId: string): Promise<number | undefined> {
  return extractJob(sourceId, (runId) => api.countRemoteRows(sourceId, runId));
}

/** Opens the console or the workbook that made an extract. If the console is closed, opens it again with the SQL of the extract. */
export function openSourceConsole(sourceId: string) {
  const s = useStore.getState();
  const source = s.sources.find((x) => x.id === sourceId);
  const p = source?.extract?.provenance;
  const name = source?.tables[0]?.sqlName;
  if (!p || !name) return;
  const owner = source.extract?.owner;
  if (owner?.type === "workbook") {
    void openWorkbook(owner.id);
    return;
  }
  const open = s.consoles.find((c) =>
    owner?.type === "peek"
      ? c.connectionId === owner.connectionId && c.peek?.extractName === name
      : c.id === (owner?.id ?? sourceId),
  );
  if (open) {
    s.activate(consoleKey(open.id));
    return;
  }
  const standard = s.connections.find((c) => c.id === p.connectionId)?.settings.rowLimit;
  const rowLimit: RowLimit = p.rowLimit == null ? "all" : p.rowLimit === standard ? "default" : p.rowLimit;
  s.addConsole({
    id: owner?.type === "console" ? owner.id : owner ? crypto.randomUUID() : sourceId,
    connectionId: p.connectionId,
    // The query of a removed workbook: a console has no parameters, so show the values.
    text: [...(p.params ?? []).map((x) => `-- :${x.name} = ${x.value}`), p.sql].join("\n"),
    extractName: name,
    rowLimit,
    peek: owner?.type === "peek" ? { extractName: name, table: name } : null,
  });
}

/** "Rename to keep…": the next peek does not replace the extract any more. */
export async function keepExtract(sourceId: string) {
  const s = useStore.getState();
  const source = s.sources.find((x) => x.id === sourceId);
  const table = source?.tables[0];
  if (!source || !table) return;
  const name = await promptText(t("extract.keep"), "SQL", table.sqlName, t("dialog.ok"), t("dialog.cancel"));
  if (name == null) return;
  const owner = source.extract?.owner;
  const c = s.consoles.find((x) => owner?.type === "peek" && x.connectionId === owner.connectionId && x.peek?.extractName === table.sqlName);
  const consoleId = c?.id ?? crypto.randomUUID();
  try {
    await api.keepExtract(sourceId, name, consoleId);
    await refreshSources();
    await refreshMeta(table.id);
    const kept = findTable(useStore.getState().sources, table.id)?.table.sqlName ?? name;
    if (c) s.updateConsole(c.id, { extractName: kept, peek: null, number: nextNumber(s.consoles, c.connectionId) });
  } catch (e) {
    showError(e);
  }
}

export async function duplicateAsScratch(tableId: number) {
  try {
    const info = await api.duplicateAsScratch(tableId);
    await refreshSources();
    showInfo(t("sql.savedAsScratch", { name: info.sqlName }), { label: t("sql.open"), run: () => void openTable(info.tableId) });
  } catch (e) {
    showError(e);
  }
}
