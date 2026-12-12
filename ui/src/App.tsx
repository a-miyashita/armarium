// The main window: toolbar, source tree, tabs (tables, consoles, and workbooks), and status bar (03. UI).
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { addFiles, closeConsole, closeTableTab, redo, refreshMeta, refreshSources, saveAll, saveTable, saveTableAs, setView, undo } from "./actions";
import { api } from "./api";
import type { CoreEvent } from "./bindings/CoreEvent";
import { AddToWorkbookDialog } from "./components/AddToWorkbookDialog";
import { ConnectionDialog } from "./components/ConnectionDialog";
import { ConsolePane } from "./components/ConsolePane";
import { ContextMenu, showMenu } from "./components/ContextMenu";
import { DialogHost } from "./components/DialogHost";
import { ExportDialog } from "./components/ExportDialog";
import { SettingsDialog } from "./components/SettingsDialog";
import { SourceTree } from "./components/SourceTree";
import { Splitter } from "./components/Splitter";
import { TableGrid } from "./components/TableGrid";
import { WorkbookPane } from "./components/WorkbookPane";
import { newConsole, refreshConnections } from "./remote";
import { activeTableId, ask, connectionName, findTable, needsSave, showError, tabKey, tableLabel, useStore, workbookKey, type Tab } from "./store";
import { activeWorkbook, closeWorkbook, flushAllEdits, refreshBook, refreshWorkbooks, saveWorkbook, workbookName } from "./workbooks";

function Toolbar({ onSettings, onExport }: { onSettings: () => void; onExport: () => void }) {
  const { t } = useTranslation();
  const active = useStore(activeTableId);
  const meta = useStore((s) => s.metas[activeTableId(s) ?? -1]);
  const connections = useStore((s) => s.connections);
  // An extract is read-only.
  const canSave = active != null && !meta?.extract;
  const [search, setSearch] = useState("");
  const searchRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const onFind = () => searchRef.current?.focus();
    window.addEventListener("tabellica:find", onFind);
    return () => window.removeEventListener("tabellica:find", onFind);
  }, []);

  return (
    <div className="toolbar" role="toolbar">
      <button onClick={() => void addFiles()} title="Ctrl+O">
        {t("toolbar.add")}
      </button>
      <button onClick={() => useStore.setState({ connectionDialog: { id: null } })}>{t("toolbar.connection")}</button>
      <button
        aria-haspopup="menu"
        onClick={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          showMenu(r.left, r.bottom + 2, [
            { label: t("tree.localName"), action: () => void newConsole(null) },
            ...connections.map((c) => ({ label: c.settings.name, action: () => void newConsole(c.id) })),
          ]);
        }}
      >
        {t("console.new")} ▾
      </button>
      <span className="sep" />
      <button onClick={() => void saveTable()} disabled={!canSave} title="Ctrl+S">
        {t("toolbar.save")}
      </button>
      <button onClick={() => void saveTableAs()} disabled={!canSave} title="Ctrl+Shift+S">
        {t("toolbar.saveAs")}
      </button>
      <button onClick={onExport} disabled={active == null}>
        {t("toolbar.export")}
      </button>
      <span className="sep" />
      <button onClick={() => void undo()} disabled={!meta?.canUndo} title="Ctrl+Z">
        ↶ {t("toolbar.undo")}
      </button>
      <button onClick={() => void redo()} disabled={!meta?.canRedo} title="Ctrl+Y">
        ↷ {t("toolbar.redo")}
      </button>
      <span className="grow" />
      <input
        ref={searchRef}
        className="search"
        type="search"
        placeholder={t("toolbar.search")}
        value={search}
        disabled={active == null}
        onChange={(e) => setSearch(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && active != null) {
            const text = search.trim();
            void setView(active, text ? { sort: [], filters: [{ column: null, op: "contains", value: text }] } : null);
          }
          if (e.key === "Escape" && active != null) {
            setSearch("");
            void setView(active, null);
          }
        }}
      />
      <button onClick={onSettings} title={t("toolbar.settings")}>
        ⚙
      </button>
    </div>
  );
}

function TabBar() {
  const tabs = useStore((s) => s.tabs);
  const active = useStore((s) => s.active);
  const sources = useStore((s) => s.sources);
  const metas = useStore((s) => s.metas);
  const consoles = useStore((s) => s.consoles);
  const connections = useStore((s) => s.connections);
  const runs = useStore((s) => s.runs);
  const workbooks = useStore((s) => s.workbooks);
  const books = useStore((s) => s.books);
  const { t } = useTranslation();

  const describe = (tab: Tab) => {
    if (tab.kind === "table") {
      const found = findTable(sources, tab.tableId);
      return {
        label: found ? tableLabel(found) : "?",
        title: found?.source.extract ? undefined : found?.source.path,
        mark: found?.source.extract ? "▦" : null,
        dirty: needsSave(sources, metas[tab.tableId]),
        data: "",
        close: () => void closeTableTab(tab.tableId),
      };
    }
    if (tab.kind === "workbook") {
      const b = books[tab.workbookId];
      return {
        label: workbookName(workbooks, tab.workbookId),
        title: workbooks.find((w) => w.id === tab.workbookId)?.path,
        mark: b?.running ? "◌" : null,
        dirty: !!b && (b.conflict || b.saveError != null),
        data: "",
        close: () => void closeWorkbook(tab.workbookId),
      };
    }
    const c = consoles.find((x) => x.id === tab.consoleId);
    const name = c?.connectionId ? connectionName(connections, c.connectionId) : t("tree.localName");
    return {
      label: `${name} · ${c?.peek ? t("console.peekTitle", { table: c.peek.table }) : t("console.title", { number: c?.number })}`,
      title: undefined,
      mark: runs[tab.consoleId]?.running ? "◌" : "●",
      dirty: false,
      data: c?.connectionId ? "remote" : "local",
      close: () => closeConsole(tab.consoleId),
    };
  };

  return (
    <div className="tabbar" role="tablist">
      {tabs.map((tab) => {
        const key = tabKey(tab);
        const d = describe(tab);
        return (
          <div
            key={key}
            role="tab"
            aria-selected={key === active}
            className={`tab ${d.data} ${key === active ? "active" : ""}`}
            onClick={() => useStore.getState().activate(key)}
            onAuxClick={(e) => e.button === 1 && d.close()}
            title={d.title}
          >
            {d.mark && <span className="tab-mark">{d.mark}</span>}
            <span>{d.label}</span>
            {d.dirty && <span className="dirty">●</span>}
            <button
              className="tab-close"
              aria-label={t("dialog.close")}
              onClick={(e) => {
                e.stopPropagation();
                d.close();
              }}
            >
              ×
            </button>
          </div>
        );
      })}
    </div>
  );
}

function StatusBar() {
  const { t } = useTranslation();
  const meta = useStore((s) => s.metas[activeTableId(s) ?? -1]);
  const selected = useStore((s) => s.selectionCount);
  const progress = useStore((s) => s.progress);
  const d = meta?.dialect;
  const delim = d ? ({ ",": "Comma", "\t": "Tab", ";": "Semicolon", "|": "Pipe" } as Record<string, string>)[d.delimiter] ?? d.delimiter : null;
  return (
    <div className="statusbar">
      {d && <span>{`${d.encoding}${d.bom ? " (BOM)" : ""}`}</span>}
      {d && <span>{delim}</span>}
      {d && <span>{d.lineEnding.toUpperCase()}</span>}
      {d && !d.hasHeader && <span>{t("status.noHeader")}</span>}
      {meta && <span>{t("status.rows", { rows: meta.rowCount.toLocaleString(), cols: meta.columns.length })}</span>}
      {selected > 0 && <span>{t("status.selected", { count: selected })}</span>}
      {meta && meta.warnings.length > 0 && (
        <span className="warn" title={meta.warnings.join("\n")}>
          ⚠ {t("status.warnings", { count: meta.warnings.length })}
        </span>
      )}
      {meta?.extract && <span>{t("extract.status")}</span>}
      {Object.entries(progress).map(([task, p]) => {
        const runId = task.startsWith("remote:") ? task.slice("remote:".length) : null;
        return (
          <span key={task} className="progress">
            {runId ? t("status.fetching", { rows: p.done.toLocaleString() }) : p.total ? `${Math.round((p.done / p.total) * 100)}%` : p.done.toLocaleString()}
            <button onClick={() => void (runId ? api.cancelRemote(runId) : api.interrupt())}>{t("dialog.cancel")}</button>
          </span>
        );
      })}
    </div>
  );
}

function Message() {
  const message = useStore((s) => s.message);
  useEffect(() => {
    if (!message) return;
    const h = setTimeout(
      () => useStore.setState({ message: null }),
      message.kind === "error" ? 12000 : message.action ? 10000 : 4000,
    );
    return () => clearTimeout(h);
  }, [message]);
  if (!message) return null;
  return (
    <div className={`message ${message.kind}`} role={message.kind === "error" ? "alert" : "status"} onClick={() => useStore.setState({ message: null })}>
      {message.text}
      {message.action && (
        <button
          className="message-action"
          onClick={(e) => {
            e.stopPropagation();
            useStore.setState({ message: null });
            message.action!.run();
          }}
        >
          {message.action.label}
        </button>
      )}
    </div>
  );
}

export function App() {
  const { t } = useTranslation();
  const layout = useStore((s) => s.layout);
  const active = useStore(activeTableId);
  const tab = useStore((s) => s.tabs.find((x) => tabKey(x) === s.active));
  const addTo = useStore((s) => s.addToWorkbook);
  const connectionDialog = useStore((s) => s.connectionDialog);
  const theme = useStore((s) => s.settings.theme);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [exportOpen, setExportOpen] = useState(false);
  const [dragging, setDragging] = useState(false);

  // Core events.
  useEffect(() => {
    const un = listen<CoreEvent>("core-event", (e) => {
      const ev = e.payload;
      if (ev.type === "tableChanged") {
        const s = useStore.getState();
        const meta = s.metas[ev.tableId];
        if (meta && (meta.version !== ev.version || meta.rowCount !== ev.rowCount || meta.dirty !== ev.dirty)) {
          void refreshMeta(ev.tableId).then(() => useStore.getState().bump(ev.tableId));
        }
        void refreshSources();
      } else if (ev.type === "workspaceChanged") {
        void refreshSources();
        void refreshConnections();
        void refreshWorkbooks();
      } else if (ev.type === "workbookChanged") {
        refreshBook(ev.workbookId);
      } else if (ev.type === "progress") {
        useStore.setState((s) => {
          const { [ev.task]: _old, ...progress } = s.progress;
          if (ev.done < (ev.total ?? Infinity)) progress[ev.task] = { done: ev.done, total: ev.total };
          return { progress };
        });
      }
    });
    return () => {
      void un.then((f) => f());
    };
  }, []);

  // Drag and drop from Explorer.
  useEffect(() => {
    const un = getCurrentWebview().onDragDropEvent((e) => {
      if (e.payload.type === "over" || e.payload.type === "enter") setDragging(true);
      else if (e.payload.type === "leave") setDragging(false);
      else if (e.payload.type === "drop") {
        setDragging(false);
        if (e.payload.paths.length) void addFiles(e.payload.paths);
      }
    });
    return () => {
      void un.then((f) => f());
    };
  }, []);

  // Unsaved changes on exit.
  useEffect(() => {
    const win = getCurrentWindow();
    const un = win.onCloseRequested(async (event) => {
      // Tabellica saves the scratch tables first. A table that failed stays in the list.
      await api.flushScratch().catch(() => []);
      const dirty = await api.dirtyTables().catch(() => []);
      const unsent = await flushAllEdits();
      const books = new Set([...unsent, ...(await api.flushWorkbooks().catch(() => []))]);
      if (!dirty.length && !books.size) return;
      event.preventDefault();
      const sources = useStore.getState().sources;
      const list = dirty.map((d) => {
        const f = findTable(sources, d.id);
        return f ? tableLabel(f) : d.sqlName;
      });
      for (const id of books) list.push(workbookName(useStore.getState().workbooks, id));
      const r = await ask({
        title: t("dialog.exitTitle"),
        body: t("dialog.exitBody"),
        list,
        buttons: [
          { id: "cancel", label: t("dialog.cancel") },
          { id: "discard", label: t("dialog.dontSave") },
          { id: "save", label: t("dialog.saveAll"), primary: true },
        ],
      });
      if (r.button === "cancel") return;
      if (r.button === "save") {
        if (!(await saveAll())) return;
        const failed = [...(await flushAllEdits()), ...(await api.flushWorkbooks())];
        if (failed.length) {
          // The workbook tab shows the reason.
          const s = useStore.getState();
          if (s.books[failed[0]]) s.activate(workbookKey(failed[0]));
          showError(t("workbook.notSaved", { name: workbookName(s.workbooks, failed[0]) }));
          return;
        }
      }
      await win.destroy();
    });
    return () => {
      void un.then((f) => f());
    };
  }, [t]);

  // Check external changes when the window gets the focus.
  useEffect(() => {
    const onFocus = () => void api.checkExternalChanges().catch(() => {});
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, []);

  // Keyboard shortcuts (03. UI, section 3.3).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const inEditor = !!target?.closest(".cm-editor") || target?.tagName === "INPUT" || target?.tagName === "TEXTAREA" || target?.tagName === "SELECT";
      const mod = e.ctrlKey || e.metaKey;
      if (!mod) return;
      const key = e.key.toLowerCase();
      if (key === "s") {
        e.preventDefault();
        const book = activeWorkbook();
        if (book) void saveWorkbook(book);
        else if (e.shiftKey) void saveTableAs();
        else void saveTable();
      } else if (key === "o") {
        e.preventDefault();
        void addFiles();
      } else if (key === "f") {
        e.preventDefault();
        window.dispatchEvent(new Event("tabellica:find"));
      } else if (!inEditor && key === "z" && !e.shiftKey) {
        e.preventDefault();
        void undo();
      } else if (!inEditor && (key === "y" || (key === "z" && e.shiftKey))) {
        e.preventDefault();
        void redo();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  // Font size: Ctrl + mouse wheel.
  useEffect(() => {
    let size = 13;
    const onWheel = (e: WheelEvent) => {
      if (!e.ctrlKey) return;
      e.preventDefault();
      size = Math.min(24, Math.max(10, size + (e.deltaY < 0 ? 1 : -1)));
      document.documentElement.style.setProperty("--font-size", `${size}px`);
    };
    window.addEventListener("wheel", onWheel, { passive: false });
    return () => window.removeEventListener("wheel", onWheel);
  }, []);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  const activeName = (() => {
    const f = active != null ? findTable(useStore.getState().sources, active) : undefined;
    if (f?.source.extract) return f.table.sqlName;
    return f ? (f.table.sheet ? `${f.source.fileName.replace(/\.[^.]+$/, "")}_${f.table.sheet}` : f.source.fileName.replace(/\.[^.]+$/, "")) : "table";
  })();

  return (
    <div className={`app ${dragging ? "dragging" : ""}`}>
      <Toolbar onSettings={() => setSettingsOpen(true)} onExport={() => setExportOpen(true)} />
      <div className="main">
        {!layout.leftCollapsed && (
          <>
            <aside className="left" style={{ width: layout.leftWidth }}>
              <SourceTree />
            </aside>
            <Splitter
              vertical
              onDrag={(d) => useStore.getState().setLayout({ leftWidth: Math.min(800, Math.max(140, useStore.getState().layout.leftWidth + d)) })}
            />
          </>
        )}
        <section className="right">
          <div className="tabs-row">
            <button
              className="collapse"
              aria-label="toggle left pane"
              onClick={() => useStore.getState().setLayout({ leftCollapsed: !layout.leftCollapsed })}
            >
              {layout.leftCollapsed ? "»" : "«"}
            </button>
            <TabBar />
          </div>
          <div className="grid-area">
            {tab?.kind === "table" && <TableGrid key={tab.tableId} tableId={tab.tableId} />}
            {tab?.kind === "console" && <ConsolePane key={tab.consoleId} consoleId={tab.consoleId} />}
            {tab?.kind === "workbook" && <WorkbookPane key={tab.workbookId} workbookId={tab.workbookId} />}
            {!tab && <div className="placeholder">{t("grid.noTable")}</div>}
          </div>
        </section>
      </div>
      <StatusBar />
      <Message />
      <ContextMenu />
      <DialogHost />
      {addTo && <AddToWorkbookDialog key={addTo} consoleId={addTo} />}
      {connectionDialog && <ConnectionDialog key={connectionDialog.id} id={connectionDialog.id} />}
      {settingsOpen && <SettingsDialog onClose={() => setSettingsOpen(false)} />}
      {exportOpen && active != null && <ExportDialog target={{ table: active }} defaultName={activeName} onClose={() => setExportOpen(false)} />}
    </div>
  );
}
