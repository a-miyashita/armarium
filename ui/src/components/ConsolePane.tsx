// A console tab: an SQL editor of one data source, and its results (10. Remote sources and extracts, section 4).
import type { SQLNamespace } from "@codemirror/lang-sql";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { openTable, quoteName, saveResultAsScratch } from "../actions";
import { api } from "../api";
import type { ResultColumn } from "../bindings/ResultColumn";
import type { TableMeta } from "../bindings/TableMeta";
import { ownerOf, sameOwner, type Console, type RowLimit } from "../lib/consoles";
import { mountEditor, setCompletion } from "../lib/editors";
import { cancelConsole, insertIntoConsole, localRunning, runConsole, setConsoleText } from "../remote";
import { EMPTY_RUN, findTable, useStore, type ConsoleRun } from "../store";
import { ExportDialog } from "./ExportDialog";
import { PagedGrid, toPage, type GridColumnDef } from "./PagedGrid";
import { Splitter } from "./Splitter";

export function ConsolePane({ consoleId }: { consoleId: string }) {
  const c = useStore((s) => s.consoles.find((x) => x.id === consoleId));
  const run = useStore((s) => s.runs[consoleId]) ?? EMPTY_RUN;
  const height = useStore((s) => s.layout.editorHeight);
  const pane = useRef<HTMLDivElement>(null);
  if (!c) return null;
  const remote = c.connectionId != null;
  return (
    <div className={`console ${remote ? "remote" : "local"}`} ref={pane}>
      {remote ? <RemoteToolbar c={c} run={run} /> : <LocalToolbar c={c} run={run} />}
      <Editor c={c} height={height} />
      <Splitter
        vertical={false}
        onDrag={(d) => {
          const max = (pane.current?.clientHeight ?? window.innerHeight) - 160;
          const s = useStore.getState();
          s.setLayout({ editorHeight: Math.max(60, Math.min(max, s.layout.editorHeight + d)) });
        }}
      />
      <div className="console-results">
        {run.error && (
          <div className="sql-error" role="alert">
            {run.error}
          </div>
        )}
        {remote ? <ExtractOutcome run={run} /> : <LocalResults c={c} run={run} />}
      </div>
    </div>
  );
}

function Editor({ c, height }: { c: Console; height: number }) {
  const host = useRef<HTMLDivElement>(null);
  const sources = useStore((s) => s.sources);
  const schemas = useStore((s) => (c.connectionId ? s.schemas[c.connectionId] : undefined));
  const remote = c.connectionId != null;

  useEffect(() => {
    const text = useStore.getState().consoles.find((x) => x.id === c.id)?.text ?? "";
    return mountEditor(c.id, host.current!, text, remote, {
      onChange: (t) => useStore.getState().updateConsole(c.id, { text: t }),
      onRun: () => runConsole(c.id),
    });
  }, [c.id, remote]);

  // Completion: the names of the data source of this console only.
  useEffect(() => {
    const schema: Record<string, SQLNamespace> = {};
    if (remote) {
      if (schemas?.state !== "ready") return;
      for (const s of schemas.schemas) schema[s.name] = Object.fromEntries(s.tables.map((tb) => [tb.name, []]));
      setCompletion(c.id, true, schema);
      return;
    }
    let cancelled = false;
    api.completion().then(
      (tables) => {
        if (cancelled) return;
        for (const tb of tables) schema[tb.sqlName] = tb.columns ?? [];
        setCompletion(c.id, false, schema);
      },
      () => {},
    );
    return () => {
      cancelled = true;
    };
  }, [c.id, remote, sources, schemas]);

  return <div className="sql-editor" style={{ height }} ref={host} />;
}

function History({ c }: { c: Console }) {
  const { t } = useTranslation();
  const history = useStore((s) => s.history);
  const own = history.filter((h) => h.connectionId === c.connectionId);
  return (
    <select aria-label={t("sql.history")} value="" disabled={!own.length} onChange={(e) => e.target.value && setConsoleText(c.id, e.target.value)}>
      <option value="">{t("sql.history")}…</option>
      {own.map((h, i) => (
        <option key={i} value={h.sql}>
          {h.sql.length > 80 ? `${h.sql.slice(0, 80)}…` : h.sql}
        </option>
      ))}
    </select>
  );
}

function LocalToolbar({ c, run }: { c: Console; run: ConsoleRun }) {
  const { t } = useTranslation();
  const busy = useStore(localRunning);
  return (
    <div className="console-toolbar">
      <span className="runs-on">{t("console.runsOnLocal")}</span>
      <button className="run" onClick={() => runConsole(c.id)} disabled={busy} title="Ctrl+Enter">
        ▶ {t("sql.run")}
      </button>
      {run.running && <button onClick={() => cancelConsole(c.id)}>{t("sql.cancel")}</button>}
      <History c={c} />
    </div>
  );
}

const LIMITS = [10_000];

function RemoteToolbar({ c, run }: { c: Console; run: ConsoleRun }) {
  const { t } = useTranslation();
  const connection = useStore((s) => s.connections.find((x) => x.id === c.connectionId));
  const sources = useStore((s) => s.sources);
  const name = c.extractName.trim().toLowerCase();
  const old = sources.find((s) => s.tables.some((tb) => tb.sqlName.toLowerCase() === name));
  const replaces = old?.extract && sameOwner(old.extract.owner, ownerOf(c));
  const update = useStore((s) => s.updateConsole);
  const limits = typeof c.rowLimit === "number" && !LIMITS.includes(c.rowLimit) ? [...LIMITS, c.rowLimit] : LIMITS;
  return (
    <div className="console-toolbar">
      <span className="runs-on">
        {connection ? t("console.runsOnRemote", { name: connection.settings.name }) : t("console.noConnection")}
      </span>
      <button className="run" onClick={() => runConsole(c.id)} disabled={run.running || !connection || !name} title={t("console.extractHelp")}>
        ▶ {t("console.extract")}
      </button>
      {run.running && <button onClick={() => cancelConsole(c.id)}>{t("sql.cancel")}</button>}
      <label>
        {t("console.extractTo")}
        <input
          className="extract-name"
          value={c.extractName}
          spellCheck={false}
          disabled={run.running}
          onChange={(e) => update(c.id, { extractName: e.target.value })}
        />
      </label>
      {old && <span className={replaces ? "hint" : "hint warn"}>{t(replaces ? "console.replaces" : "console.nameUsed")}</span>}
      <label>
        {t("console.rowLimit")}
        <select
          value={String(c.rowLimit)}
          disabled={run.running}
          onChange={(e) => {
            const v = e.target.value;
            update(c.id, { rowLimit: (v === "default" || v === "all" ? v : Number(v)) as RowLimit });
          }}
        >
          <option value="default">{t("console.limitDefault", { rows: (connection?.settings.rowLimit ?? 1000).toLocaleString() })}</option>
          {limits.map((n) => (
            <option key={n} value={n}>
              {n.toLocaleString()}
            </option>
          ))}
          <option value="all">{t("console.limitAll")}</option>
        </select>
      </label>
      <History c={c} />
      <span className="grow" />
      <button disabled={run.running || !connection || !c.text.trim()} onClick={() => useStore.setState({ addToWorkbook: c.id })}>
        + {t("workbook.addTo")}
      </button>
    </div>
  );
}

export function seconds(ms: number): string {
  return `${(ms / 1000).toFixed(ms < 10_000 ? 2 : 1)} s`;
}

/** The message and the rows after a remote run. */
function ExtractOutcome({ run }: { run: ConsoleRun }) {
  const { t } = useTranslation();
  const tableId = run.extract?.result.tableId;
  const meta = useStore((s) => (tableId != null ? s.metas[tableId] : undefined));
  const exists = useStore((s) => tableId != null && !!findTable(s.sources, tableId));
  if (!run.extract || !meta || !exists) {
    return !run.error && <div className="placeholder">{t(run.running ? "console.running" : "console.noExtract")}</div>;
  }
  const { result, at } = run.extract;
  return (
    <>
      <div className="outcome" role="status">
        <span>
          {t("console.extracted", { rows: result.rows.toLocaleString(), cols: meta.columns.length })} <code>{meta.sqlName}</code> · {seconds(result.elapsedMs)} ·{" "}
          {new Date(at).toLocaleTimeString()}
        </span>
        <span className="grow" />
        <button onClick={() => void openTable(result.tableId)}>{t("console.openAsTable")}</button>
        <button onClick={() => insertIntoConsole(null, quoteName(meta.sqlName))}>{t("console.useInLocal")}</button>
      </div>
      {result.truncated && (
        <div className="truncated">
          {t("extract.truncated", { rows: result.rows.toLocaleString() })} {result.limitHint && t("console.limitHint")}
        </div>
      )}
      <ExtractGrid meta={meta} />
    </>
  );
}

/** The rows of an extract. */
export function ExtractGrid({ meta }: { meta: TableMeta }) {
  const id = meta.id;
  const version = useStore((s) => s.versions[id] ?? 0);
  const columns = useMemo<GridColumnDef[]>(
    () => meta.columns.map((x) => ({ id: x.sqlName, title: x.displayName || x.sqlName, type: x.logicalType })),
    [meta.columns],
  );
  const fetch = useCallback(async (offset: number, limit: number) => toPage(await api.fetchRows(id, null, offset, limit)), [id]);
  return <PagedGrid sourceKey={`x${id}`} version={version} total={meta.rowCount} columns={columns} fetch={fetch} editable={false} />;
}

function LocalResults({ c, run }: { c: Console; run: ConsoleRun }) {
  const { t } = useTranslation();
  const [exporting, setExporting] = useState<number | null>(null);
  const { results, activeResult } = run;
  const active = results.find((r) => r.resultId != null && r.resultId === activeResult);
  return (
    <>
      {results.length > 0 && (
        <div className="result-list">
          <div role="tablist" className="result-chips">
            {results.map((r, i) => (
              <button
                key={i}
                role="tab"
                aria-selected={r === active}
                className={`result-chip ${r === active ? "active" : ""}`}
                disabled={r.resultId == null}
                title={r.sql}
                onClick={() => useStore.getState().patchRun(c.id, { activeResult: r.resultId })}
              >
                {`#${i + 1} `}
                {r.kind === "rows" ? t("sql.rows", { count: r.rowCount }) : t("sql.changed", { count: r.changedRows, table: r.sqlName })}
                {` · ${seconds(r.elapsedMs)}`}
              </button>
            ))}
          </div>
          {active && (
            <>
              <button onClick={() => setExporting(active.resultId)}>{t("toolbar.export")}…</button>
              <button onClick={() => void saveResultAsScratch(active.resultId!)}>{t("sql.saveAsScratch")}</button>
            </>
          )}
        </div>
      )}
      {active?.kind === "rows" && active.truncated && (
        <div className="truncated">{t("sql.truncated", { rows: active.rowCount.toLocaleString() })}</div>
      )}
      {active?.kind === "rows" && active.truncatedExtracts.length > 0 && (
        <div className="truncated">{t("sql.truncatedExtracts", { names: active.truncatedExtracts.join(", ") })}</div>
      )}
      {active ? (
        <ResultGrid key={active.resultId} id={active.resultId!} columns={active.columns} rowCount={active.rowCount} />
      ) : (
        !run.error && results.length === 0 && <div className="placeholder">{t(run.running ? "console.running" : "sql.noResult")}</div>
      )}
      {exporting != null && <ExportDialog target={{ result: exporting }} defaultName="result" onClose={() => setExporting(null)} />}
    </>
  );
}

/** The rows of a local query. */
export function ResultGrid({ id, columns: list, rowCount }: { id: number; columns: ResultColumn[]; rowCount: number }) {
  const columns = useMemo<GridColumnDef[]>(() => list.map((c, i) => ({ id: `c${i}`, title: c.name, type: c.logicalType })), [list]);
  const fetch = useCallback(async (offset: number, limit: number) => toPage(await api.fetchResult(id, offset, limit)), [id]);
  return (
    <PagedGrid
      sourceKey={`r${id}`}
      version={0}
      total={rowCount}
      columns={columns}
      fetch={fetch}
      editable={false}
      onSelectionCount={(n) => useStore.setState({ selectionCount: n })}
    />
  );
}
