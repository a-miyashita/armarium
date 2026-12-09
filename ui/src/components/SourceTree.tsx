// The left pane: local sources, workbooks, and remote connections in a tree (03. UI, section 2).
import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { addFiles, openTable, quoteName, relocateSource, reloadTable, renameTable, saveTableAs, unregisterSource } from "../actions";
import { api } from "../api";
import type { SourceInfo } from "../bindings/SourceInfo";
import type { TableInfo } from "../bindings/TableInfo";
import { quotePostgres } from "../lib/consoles";
import {
  duplicateAsScratch,
  insertIntoConsole,
  keepExtract,
  loadSchemas,
  newConsole,
  openSourceConsole,
  peekTable,
  refreshExtract,
  removeConnection,
} from "../remote";
import { activeTableId, showError, useStore } from "../store";
import { activeWorkbook, newWorkbook, openWorkbook, openWorkbookFile, removeWorkbook, workbookName } from "../workbooks";
import { showMenu, type MenuItem } from "./ContextMenu";
import { ExportDialog } from "./ExportDialog";
import { ReadSettingsDialog } from "./ReadSettingsDialog";

function formatSize(n: number | null): string {
  if (n == null) return "-";
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

function statusIcon(src: SourceInfo, t: TableInfo): string {
  if (!src.exists || t.load.state === "error" || t.autoSaveFailed) return "⚠";
  if (t.externallyModified) return "↻";
  // Tabellica saves a scratch table by itself, so it never shows "●" (unless that fails, see above).
  if (!src.scratch && t.load.state === "loaded" && t.load.dirty) return "●";
  return "";
}

interface Row {
  key: string;
  depth: number;
  label: string;
  kind?: "section-local" | "section-workbooks" | "section-remote" | "group";
  icon?: string;
  status?: string;
  /** A short text on the right. */
  note?: string;
  noteWarn?: boolean;
  tip?: string;
  dim?: boolean;
  tableId?: number;
  workbookId?: string;
  /** Undefined for a row without children. */
  expanded?: boolean;
  toggle?: () => void;
  /** A click, or Enter. */
  open?: () => void;
  /** A double-click, or Enter. */
  openDouble?: () => void;
  menu?: () => MenuItem[];
  remove?: () => void;
  rename?: () => void;
}

export function SourceTree() {
  const { t } = useTranslation();
  const sources = useStore((s) => s.sources);
  const connections = useStore((s) => s.connections);
  const schemas = useStore((s) => s.schemas);
  const workbooks = useStore((s) => s.workbooks);
  const active = useStore(activeTableId);
  const activeBook = useStore(activeWorkbook);
  /** Rows that the user opened or closed. The others have the default state. */
  const [toggled, setToggled] = useState<Record<string, boolean>>({});
  const [focused, setFocused] = useState<string | null>(null);
  const [settingsFor, setSettingsFor] = useState<number | null>(null);
  const [exportFor, setExportFor] = useState<{ id: number; name: string } | null>(null);

  const rows = useMemo(() => {
    const out: Row[] = [];
    const node = (key: string, standard: boolean, onOpen?: () => void) => {
      const expanded = toggled[key] ?? standard;
      return {
        key,
        expanded,
        toggle: () => {
          if (!expanded) onOpen?.();
          setToggled((x) => ({ ...x, [key]: !expanded }));
        },
      };
    };

    const sqlItems = (tb: TableInfo): MenuItem[] => [
      { label: t("tree.rename"), action: () => void renameTable(tb.id) },
      { label: t("tree.insertName"), action: () => insertIntoConsole(null, quoteName(tb.sqlName)) },
      { label: t("tree.selectTemplate"), action: () => insertIntoConsole(null, `SELECT * FROM ${quoteName(tb.sqlName)} LIMIT 100;`) },
      { separator: true },
    ];
    const fileItems = (tb: TableInfo): MenuItem[] => [
      ...sqlItems(tb),
      { label: t("tree.reload"), action: () => void reloadTable(tb.id), disabled: tb.load.state !== "loaded" },
      { label: t("tree.discard"), action: () => void reloadTable(tb.id), disabled: !(tb.load.state === "loaded" && tb.load.dirty) },
      { label: t("tree.readSettings"), action: () => setSettingsFor(tb.id) },
      { separator: true },
    ];
    const exportItem = (tb: TableInfo): MenuItem => ({
      label: t("tree.export"),
      action: () => setExportFor({ id: tb.id, name: tb.sqlName }),
    });
    const explorerItem = (s: SourceInfo): MenuItem => ({
      label: t("tree.showInExplorer"),
      action: () => void api.showInExplorer(s.path).catch(showError),
    });
    const sourceItems = (s: SourceInfo): MenuItem[] => [
      explorerItem(s),
      { label: t("tree.relocate"), action: () => void relocateSource(s.id) },
      { separator: true },
      { label: t("tree.unregister"), action: () => void unregisterSource(s.id) },
    ];

    const tableRow = (s: SourceInfo, tb: TableInfo, rest: Pick<Row, "depth" | "label" | "icon" | "menu"> & Partial<Row>): Row => ({
      key: `t${tb.id}`,
      status: statusIcon(s, tb),
      tip:
        t("tree.tooltip", {
          path: s.path,
          sqlName: tb.sqlName,
          size: formatSize(s.size),
          modified: s.modifiedMs ? new Date(s.modifiedMs).toLocaleString() : "-",
        }) +
        (s.exists ? "" : `\n${t("tree.missing")}`) +
        (tb.externallyModified ? `\n${t("tree.changedOutside")}` : "") +
        (tb.load.state === "error" ? `\n${tb.load.message}` : "") +
        (tb.hidden ? `\n${t("tree.hidden")}` : ""),
      dim: tb.hidden,
      tableId: tb.id,
      open: () => void openTable(tb.id),
      remove: () => void unregisterSource(s.id),
      rename: () => void renameTable(tb.id),
      ...rest,
    });

    const fileRows = (s: SourceInfo) => {
      const only = s.tables[0];
      if (s.kind === "csv") {
        if (only) {
          out.push(tableRow(s, only, { depth: 1, label: s.fileName, icon: "📄", menu: () => [...fileItems(only), ...sourceItems(s)] }));
        }
        return;
      }
      const n = node(`s${s.id}`, true);
      const dirty = s.tables.some((x) => x.load.state === "loaded" && x.load.dirty);
      out.push({
        ...n,
        depth: 1,
        label: s.fileName,
        icon: "📗",
        status: s.exists ? (dirty ? "●" : "") : "⚠",
        tip: s.path,
        menu: () => sourceItems(s),
        remove: () => void unregisterSource(s.id),
      });
      if (!n.expanded) return;
      for (const tb of s.tables) {
        out.push(tableRow(s, tb, { depth: 2, label: tb.sheet ?? tb.sqlName, icon: "▦", menu: () => [...fileItems(tb), ...sourceItems(s)] }));
      }
    };

    const scratchRows = (s: SourceInfo) => {
      const tb = s.tables[0];
      if (!tb) return;
      // Tabellica owns the file of a scratch source (04. Workspace, section 6).
      const menu = () => [
        ...fileItems(tb),
        { label: t("tree.saveAs"), action: () => void saveTableAs(tb.id) },
        exportItem(tb),
        explorerItem(s),
        { separator: true },
        { label: t("tree.deleteScratch"), action: () => void unregisterSource(s.id) },
      ];
      out.push(tableRow(s, tb, { depth: 1, label: s.fileName, icon: "📝", menu }));
    };

    const extractRows = (s: SourceInfo) => {
      const tb = s.tables[0];
      if (!tb) return;
      const p = s.extract?.provenance;
      const connected = !!p && connections.some((c) => c.id === p.connectionId);
      const owner = s.extract?.owner;
      const inWorkbook = owner?.type === "workbook";
      const menu = () => [
        ...sqlItems(tb),
        { label: t("extract.refresh"), action: () => void refreshExtract(s.id), disabled: !connected },
        { label: t(inWorkbook ? "extract.openWorkbook" : "extract.openConsole"), action: () => openSourceConsole(s.id), disabled: !p && !inWorkbook },
        { label: t("extract.duplicate"), action: () => void duplicateAsScratch(tb.id), disabled: !p },
        ...(s.extract?.owner?.type === "peek" ? [{ label: t("extract.keep"), action: () => void keepExtract(s.id) }] : []),
        exportItem(tb),
        { separator: true },
        { label: t("extract.delete"), action: () => void unregisterSource(s.id) },
      ];
      out.push(
        tableRow(s, tb, {
          depth: 1,
          label: tb.sqlName,
          icon: "▦",
          note: p?.truncated ? t("extract.truncatedNote", { rows: p.rows.toLocaleString() }) : inWorkbook ? workbookName(workbooks, owner.id) : p?.connectionName,
          noteWarn: p?.truncated,
          tip: p
            ? t("extract.tooltip", { name: p.connectionName, time: new Date(p.fetchedAt).toLocaleString(), rows: p.rows.toLocaleString(), sql: p.sql })
            : t("tree.missing"),
          menu,
        }),
      );
    };

    const group = (key: string, label: string, list: SourceInfo[], add: (s: SourceInfo) => void) => {
      if (!list.length) return;
      const n = node(key, true);
      out.push({ ...n, depth: 0, label, kind: "group" });
      if (n.expanded) list.forEach(add);
    };

    if (sources.length) out.push({ key: "local", depth: 0, label: t("tree.local"), kind: "section-local" });
    group("g-files", t("tree.files"), sources.filter((s) => !s.scratch && !s.extract), fileRows);
    group("g-extracts", t("tree.extracts"), sources.filter((s) => s.extract), extractRows);
    group("g-scratch", t("tree.scratch"), sources.filter((s) => s.scratch), scratchRows);

    out.push({ key: "workbooks", depth: 0, label: t("tree.workbooks"), kind: "section-workbooks" });
    for (const w of workbooks) {
      out.push({
        key: `w${w.id}`,
        depth: 0,
        label: w.fileName,
        workbookId: w.id,
        note: w.path.slice(0, -w.fileName.length - 1),
        status: w.exists ? "" : "⚠",
        tip: w.path + (w.exists ? "" : `\n${t("tree.missing")}`),
        open: () => void openWorkbook(w.id),
        menu: () => [
          { label: t("sql.open"), action: () => void openWorkbook(w.id) },
          { label: t("tree.showInExplorer"), action: () => void api.showInExplorer(w.path).catch(showError) },
          { separator: true },
          { label: t("tree.unregister"), action: () => void removeWorkbook(w.id) },
        ],
        remove: () => void removeWorkbook(w.id),
      });
    }
    out.push({ key: "w-open", depth: 0, label: `+ ${t("workbook.open")}`, dim: true, open: () => void openWorkbookFile() });
    out.push({ key: "w-new", depth: 0, label: `+ ${t("workbook.new")}`, dim: true, open: () => void newWorkbook(true) });

    if (connections.length) out.push({ key: "remote", depth: 0, label: t("tree.remote"), kind: "section-remote" });
    for (const { id, settings: c } of connections) {
      const known = schemas[id];
      const n = node(`r${id}`, false, () => known?.state !== "ready" && void loadSchemas(id));
      out.push({
        ...n,
        depth: 0,
        label: c.name,
        kind: "group",
        note: t("tree.readOnly"),
        tip: `${c.user}@${c.host}:${c.port}/${c.database}`,
        menu: () => [
          { label: t("console.new"), action: () => void newConsole(id) },
          {
            label: t("connection.refreshSchema"),
            action: () => {
              setToggled((x) => ({ ...x, [`r${id}`]: true }));
              void loadSchemas(id, true);
            },
          },
          { separator: true },
          { label: t("connection.edit"), action: () => useStore.setState({ connectionDialog: { id } }) },
          { label: t("connection.remove"), action: () => void removeConnection(id) },
        ],
        remove: () => void removeConnection(id),
      });
      if (!n.expanded) continue;
      if (known?.state !== "ready") {
        const error = known?.state === "error" ? known.message : null;
        out.push({
          key: `r${id}/state`,
          depth: 1,
          label: error ?? (known ? t("grid.loading") : t("connection.load")),
          tip: error ?? undefined,
          status: error ? "⚠" : "",
          dim: true,
          open: () => void loadSchemas(id, true),
        });
        continue;
      }
      for (const s of known.schemas) {
        const sn = node(`r${id}/${s.name}`, s.name === "public");
        out.push({ ...sn, depth: 1, label: s.name });
        if (!sn.expanded) continue;
        for (const tb of s.tables) {
          const name = `${quotePostgres(s.name)}.${quotePostgres(tb.name)}`;
          const peek = () => peekTable(id, s.name, tb.name);
          out.push({
            key: `r${id}/${s.name}/${tb.name}`,
            depth: 2,
            label: tb.name,
            icon: tb.kind === "view" ? "◇" : "▦",
            tip: t("connection.peekTip", { name }),
            openDouble: peek,
            menu: () => [
              { label: t("connection.peek"), action: peek },
              { label: t("tree.insertName"), action: () => insertIntoConsole(id, name) },
              { label: t("tree.selectTemplate"), action: () => insertIntoConsole(id, `SELECT * FROM ${name} LIMIT 100;`) },
            ],
          });
        }
      }
    }
    return out;
  }, [sources, connections, schemas, workbooks, toggled, t]);

  const isActive = (r: Row) => (r.tableId != null && r.tableId === active) || (r.workbookId != null && r.workbookId === activeBook);

  const onKey = (e: React.KeyboardEvent) => {
    const i = rows.findIndex((r) => r.key === focused);
    const r = rows[i];
    const move = (step: number) => {
      let j = i + step;
      while (rows[j]?.kind?.startsWith("section")) j += step;
      const next = rows[j];
      if (next) {
        setFocused(next.key);
        document.getElementById(`tree-${next.key}`)?.scrollIntoView({ block: "nearest" });
      }
      e.preventDefault();
    };
    if (e.key === "ArrowDown") move(1);
    else if (e.key === "ArrowUp") move(-1);
    else if (!r) return;
    else if (e.key === "Enter") (r.open ?? r.openDouble ?? r.toggle)?.();
    else if (e.key === "ArrowRight" && r.expanded === false) r.toggle?.();
    else if (e.key === "ArrowLeft" && r.expanded) r.toggle?.();
    else if (e.key === "Delete") r.remove?.();
    else if (e.key === "F2") r.rename?.();
    else if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
      const rect = document.getElementById(`tree-${r.key}`)?.getBoundingClientRect();
      if (r.menu) showMenu(rect?.left ?? 0, rect?.bottom ?? 0, r.menu());
      e.preventDefault();
    }
  };

  return (
    <div className="source-tree" role="tree" tabIndex={0} onKeyDown={onKey} aria-activedescendant={focused ? `tree-${focused}` : undefined}>
      {sources.length === 0 && (
        <div className="tree-empty">
          <p>{t("tree.empty")}</p>
          <button onClick={() => void addFiles()}>{t("toolbar.add")}</button>
        </div>
      )}
      {rows.map((r) =>
        r.kind?.startsWith("section") ? (
          <div key={r.key} className={`tree-section ${r.kind}`}>
            {r.label}
          </div>
        ) : (
          <div
            id={`tree-${r.key}`}
            key={r.key}
            role="treeitem"
            aria-level={r.depth + 1}
            aria-expanded={r.expanded}
            aria-selected={isActive(r)}
            className={[
              "tree-row",
              isActive(r) ? "active" : "",
              focused === r.key ? "focused" : "",
              r.dim ? "dim" : "",
              r.workbookId ? "book-row" : "",
              r.kind ?? "",
            ].join(" ")}
            style={{ paddingLeft: 8 + r.depth * 16 }}
            title={r.tip}
            onClick={() => {
              setFocused(r.key);
              (r.toggle ?? r.open)?.();
            }}
            onDoubleClick={r.openDouble}
            onContextMenu={(e) => {
              e.preventDefault();
              setFocused(r.key);
              if (r.menu) showMenu(e.clientX, e.clientY, r.menu());
            }}
          >
            {r.expanded !== undefined && <span className="tree-arrow">{r.expanded ? "▾" : "▸"}</span>}
            {r.icon && <span className="tree-icon">{r.icon}</span>}
            <span className="tree-label">{r.label}</span>
            {r.note && <span className={`tree-note ${r.noteWarn ? "warn" : ""}`}>{r.note}</span>}
            {r.status && <span className={`tree-status s-${r.status === "●" ? "dirty" : r.status === "↻" ? "changed" : "warn"}`}>{r.status}</span>}
          </div>
        ),
      )}
      {settingsFor != null && <ReadSettingsDialog tableId={settingsFor} onClose={() => setSettingsFor(null)} />}
      {exportFor && <ExportDialog target={{ table: exportFor.id }} defaultName={exportFor.name} onClose={() => setExportFor(null)} />}
    </div>
  );
}
