// A workbook tab: parameters, the run buttons, and the cells (11. Workbooks, section 8).
import type { SQLNamespace } from "@codemirror/lang-sql";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { openTable, saveResultAsScratch } from "../actions";
import { api } from "../api";
import type { ParamValue } from "../bindings/ParamValue";
import type { WorkbookCell } from "../bindings/WorkbookCell";
import type { WorkbookEdit } from "../bindings/WorkbookEdit";
import type { WorkbookView } from "../bindings/WorkbookView";
import { editorText, mountEditor, replaceText, setCompletion } from "../lib/editors";
import { cellSql, clock, targetOf, validValue } from "../lib/workbooks";
import { ask, EMPTY_BOOK_UI, showError, useStore } from "../store";
import {
  bookEditor,
  cellExtract,
  editBook,
  flushEdits,
  isTyped,
  loadBook,
  resolveConflict,
  runBook,
  setBookUi,
  stopBook,
  typeEdit,
} from "../workbooks";
import { CellDialog } from "./CellDialog";
import { ExtractGrid, ResultGrid, seconds } from "./ConsolePane";
import { showMenu } from "./ContextMenu";
import { ExportDialog } from "./ExportDialog";
import { ParamsDialog } from "./ParamsDialog";

/** Which cell the dialog edits. `before` is the place of a new cell. */
type CellForm = { cell: WorkbookCell } | { before: number | null };

export function WorkbookPane({ workbookId: id }: { workbookId: string }) {
  const { t } = useTranslation();
  const book = useStore((s) => s.books[id]);
  const ui = useStore((s) => s.bookUi[id]) ?? EMPTY_BOOK_UI;
  const [error, setError] = useState<string | null>(null);
  const [form, setForm] = useState<CellForm | null>(null);
  const [params, setParams] = useState(false);

  const load = () => {
    setError(null);
    loadBook(id).catch((e) => setError(e instanceof Error ? e.message : String(e)));
  };
  useEffect(load, [id]);

  if (!book) {
    return (
      <div className="placeholder">
        {error ? <div className="sql-error">{error}</div> : t("grid.loading")}
        {error && <button onClick={load}>{t("dialog.retry")}</button>}
      </div>
    );
  }
  return (
    <div className="workbook">
      <div className="param-bar">
        <b>{t("workbook.params")}</b>
        {book.params.map((p) => (
          <ParamInput key={p.name} id={id} param={p} />
        ))}
        <button onClick={() => void flushEdits(id).then((ok) => ok && setParams(true))}>{t("workbook.editParams")}</button>
      </div>
      <RunBar book={book} text={ui.text} onAdd={() => setForm({ before: null })} />
      {book.conflict && (
        <div className="book-note" role="alert">
          <span className="grow">{t("workbook.conflict")}</span>
          <button onClick={() => void resolveConflict(id, false)}>{t("workbook.takeFile")}</button>
          <button onClick={() => void resolveConflict(id, true)}>{t("workbook.keepMine")}</button>
        </div>
      )}
      {book.problems.length > 0 && (
        <div className="book-note" role="alert">
          <ul className="grow">
            {book.problems.map((p, i) => (
              <li key={i}>{t("workbook.problem", { line: p.line, message: p.message })}</li>
            ))}
          </ul>
        </div>
      )}
      {ui.text ? (
        <TextEditor book={book} />
      ) : (
        <div className="cells">
          {book.cells.map((c, i) => (
            <Cell key={c.id} book={book} cell={c} index={i} open={ui.open.includes(c.id)} onForm={setForm} />
          ))}
          {!book.cells.length && <div className="placeholder">{t("workbook.empty")}</div>}
        </div>
      )}
      {form && (
        <CellDialog book={book} cell={"cell" in form ? form.cell : null} before={"before" in form ? form.before : null} onClose={() => setForm(null)} />
      )}
      {params && <ParamsDialog book={book} onClose={() => setParams(false)} />}
    </div>
  );
}

function ParamInput({ id, param }: { id: string; param: ParamValue }) {
  const ref = useRef<HTMLInputElement>(null);
  /** The text while the user types. */
  const [draft, setDraft] = useState<string | null>(null);
  const value = draft ?? param.value;
  return (
    <label>
      <code>:{param.name}</code> <span className="hint">{param.paramType}</span>
      <input
        ref={ref}
        value={value}
        spellCheck={false}
        aria-invalid={!validValue({ ...param, value })}
        onChange={(e) => {
          setDraft(e.target.value);
          typeEdit(id, `param:${param.name}`, { op: "setValue", name: param.name, value: e.target.value });
        }}
        onBlur={() => void flushEdits(id).then(() => document.activeElement !== ref.current && setDraft(null))}
      />
    </label>
  );
}

function RunBar({ book, text, onAdd }: { book: WorkbookView; text: boolean; onAdd: () => void }) {
  const { t } = useTranslation();
  const { id, running } = book;
  const path = book.path;
  return (
    <div className="run-bar">
      {running ? (
        <>
          <button className="stop" onClick={() => stopBook(id)}>
            ■ {t("workbook.stop")}
          </button>
          <span role="status">
            {t("workbook.running", { current: running.current, total: running.total })} · <Elapsed ms={running.elapsedMs} />
          </span>
        </>
      ) : (
        <>
          <button className="primary" disabled={!book.cells.length} onClick={() => void runBook(id, { what: "all" })}>
            ▶ {t("workbook.runAll")}
          </button>
          <button disabled={!book.cells.length} title={t("workbook.runStaleHelp")} onClick={() => void runBook(id, { what: "stale" })}>
            ↻ {t("workbook.runStale")}
          </button>
          {!text && <button onClick={onAdd}>+ {t("workbook.cell")}</button>}
        </>
      )}
      <button aria-pressed={text} onClick={() => void flushEdits(id).then((ok) => ok && setBookUi(id, { text: !text }))}>
        {t(text ? "workbook.showCells" : "workbook.editText")}
      </button>
      <span className="grow" />
      <span className={book.saveError ? "hint warn" : "hint"} title={book.saveError ?? path}>
        {book.saveError ? `⚠ ${book.saveError}` : `${t(book.dirty ? "workbook.saving" : "workbook.saved")} · ${path}`}
      </span>
    </div>
  );
}

/** The time since the start of a run. `ms` is the time when the engine sent the state. */
function Elapsed({ ms }: { ms: number }) {
  const start = useMemo(() => Date.now() - ms, [ms]);
  const [, tick] = useState(0);
  useEffect(() => {
    const h = setInterval(() => tick((n) => n + 1), 500);
    return () => clearInterval(h);
  }, []);
  return <>{clock(Date.now() - start)}</>;
}

interface CellProps {
  book: WorkbookView;
  cell: WorkbookCell;
  index: number;
  open: boolean;
  onForm: (f: CellForm) => void;
}

function Cell({ book, cell, index, open, onForm }: CellProps) {
  const { t } = useTranslation();
  const { id } = book;
  const { spec, status } = cell;
  const known = useStore((s) => spec.kind === "remote" && s.connections.some((c) => c.settings.name.toLowerCase() === spec.connection.toLowerCase()));
  const extract = useStore((s) => (spec.kind === "remote" ? cellExtract(s, id, spec.target) : undefined));
  const edit = (e: WorkbookEdit) => void editBook(id, e).catch(showError);
  const run = () => void runBook(id, { what: "cell", cell: cell.id });
  const hasRows = cell.result != null || extract != null;

  const remove = async () => {
    if (cell.sql) {
      const r = await ask({
        title: t("workbook.deleteCell"),
        body: t("workbook.confirmDeleteCell", { number: index + 1 }),
        buttons: [
          { id: "cancel", label: t("dialog.cancel") },
          { id: "ok", label: t("dialog.delete"), primary: true },
        ],
      });
      if (r.button !== "ok") return;
    }
    edit({ op: "removeCell", cell: cell.id });
  };

  const menu = (e: React.MouseEvent) => {
    const r = e.currentTarget.getBoundingClientRect();
    showMenu(r.left, r.bottom + 2, [
      { label: t("workbook.editCell"), action: () => onForm({ cell }), disabled: spec.kind === "invalid" },
      { label: t("workbook.insertAbove"), action: () => onForm({ before: cell.id }) },
      { label: t("workbook.moveUp"), action: () => edit({ op: "moveCell", cell: cell.id, to: index - 1 }), disabled: index === 0 },
      { label: t("workbook.moveDown"), action: () => edit({ op: "moveCell", cell: cell.id, to: index + 1 }), disabled: index === book.cells.length - 1 },
      { separator: true },
      { label: t("workbook.deleteCell"), action: () => void remove() },
    ]);
  };

  return (
    <section className={`cell ${spec.kind} ${status.state}`} aria-label={`${index + 1} ${targetOf(spec) ?? ""}`}>
      <div className="cell-head">
        <span className="hint">[{index + 1}]</span>
        {spec.kind === "remote" && (
          <span className="cell-source" title={known ? undefined : t("console.noConnection")}>
            {known ? "" : "⚠ "}
            {spec.connection}
          </span>
        )}
        {spec.kind === "local" && <span className="cell-source">{t("tree.localName")}</span>}
        {spec.kind === "output" && (
          <>
            <b>{t("workbook.output")}</b>
            <code>
              {spec.name} → {spec.path}
            </code>
          </>
        )}
        {spec.kind === "invalid" && <code>{spec.text}</code>}
        {targetOf(spec) && (
          <span>
            → <code className="cell-target">{targetOf(spec)}</code>
          </span>
        )}
        <Status cell={cell} />
        <span className="grow" />
        {spec.kind === "remote" && (
          <span className="hint">{spec.limit == null ? t("workbook.noLimit") : t("workbook.limit", { rows: spec.limit.toLocaleString() })}</span>
        )}
        {spec.kind === "local" && <span className="hint">{t("workbook.limit", { rows: (1_000_000).toLocaleString() })}</span>}
        {cell.lastFile && (
          <button title={cell.lastFile} onClick={() => void api.showInExplorer(cell.lastFile!).catch(showError)}>
            {t("tree.showInExplorer")}
          </button>
        )}
        {hasRows && (
          <button
            aria-expanded={open}
            onClick={() => {
              const list = useStore.getState().bookUi[id]?.open ?? [];
              setBookUi(id, { open: open ? list.filter((x) => x !== cell.id) : [...list, cell.id] });
            }}
          >
            {open ? "▾" : "▸"} {t("workbook.rows")}
          </button>
        )}
        <button aria-label={t("workbook.runCell")} title={t("workbook.runCell")} disabled={!!book.running || spec.kind === "invalid"} onClick={run}>
          ▶
        </button>
        <button aria-label={t("workbook.more")} aria-haspopup="menu" onClick={menu}>
          ⋯
        </button>
      </div>
      {status.state === "error" && (
        <div className="sql-error" role="alert">
          {status.error.message}
        </div>
      )}
      {status.state === "done" && (status.truncated || status.truncatedExtracts.length > 0) && (
        <div className="truncated">
          {status.truncated && t(spec.kind === "output" ? "workbook.truncatedOutput" : "workbook.truncated", { rows: status.rows.toLocaleString() })}{" "}
          {status.truncatedExtracts.length > 0 && t("sql.truncatedExtracts", { names: status.truncatedExtracts.join(", ") })}
        </div>
      )}
      {targetOf(spec) && <CellEditor book={book} cell={cell} index={index} />}
      {open && cell.result && <LocalRows cell={cell} />}
      {open && extract && <RemoteRows tableId={extract.id} />}
    </section>
  );
}

function Status({ cell }: { cell: WorkbookCell }) {
  const { t } = useTranslation();
  const { status } = cell;
  const runId = status.state === "running" ? status.runId : null;
  const fetched = useStore((s) => (runId ? s.progress[`remote:${runId}`]?.done : undefined));
  const file = cell.lastFile?.split(/[\\/]/).pop();
  const last = file && <span className="hint">{t("workbook.lastFile", { name: file })}</span>;
  if (status.state === "running") {
    return (
      <span className="state-running">
        {fetched != null ? t("workbook.fetching", { rows: fetched.toLocaleString() }) : t("console.running")} <progress />
      </span>
    );
  }
  if (status.state === "error") return <span className="state-error">{t("dialog.error")}</span>;
  if (status.state === "waiting") {
    return (
      <>
        <span className="hint">{t("workbook.waiting")}</span>
        {last}
      </>
    );
  }
  return (
    <>
      <span className="state-done">
        ✓ {t("sql.rows", { count: status.rows })} · {seconds(status.elapsedMs)}
      </span>
      {cell.stale && (
        <span className="state-stale" title={t("workbook.staleHelp")}>
          {t("workbook.stale")}
        </span>
      )}
      {last}
    </>
  );
}

/** Keeps an editor in step with the engine. The text of the user wins until the engine has it. */
function useSync(editor: string, id: string, field: string, text: string, same: (editorText: string) => boolean) {
  useEffect(() => {
    const now = editorText(editor);
    if (now != null && !isTyped(id, field) && !same(now)) replaceText(editor, text, false);
  });
}

function CellEditor({ book, cell, index }: { book: WorkbookView; cell: WorkbookCell; index: number }) {
  const host = useRef<HTMLDivElement>(null);
  const id = book.id;
  const cellId = cell.id;
  const editor = bookEditor(id, cellId);
  const field = `sql:${cellId}`;
  const remote = cell.spec.kind === "remote";
  const connection = cell.spec.kind === "remote" ? cell.spec.connection.toLowerCase() : null;
  const schemas = useStore((s) => {
    const c = connection != null && s.connections.find((x) => x.settings.name.toLowerCase() === connection);
    return c ? s.schemas[c.id] : undefined;
  });
  const sources = useStore((s) => s.sources);

  useEffect(() => {
    const now = useStore.getState().books[id]?.cells.find((c) => c.id === cellId);
    return mountEditor(editor, host.current!, now?.sql ?? "", remote, {
      onChange: (text) => {
        const old = useStore.getState().books[id]?.cells.find((c) => c.id === cellId)?.sql;
        const sql = cellSql(text);
        typeEdit(id, field, sql === old ? null : { op: "setSql", cell: cellId, sql });
      },
      onRun: () => void runBook(id, { what: "cell", cell: cellId }),
    });
  }, [editor, field, id, cellId, remote]);

  useSync(editor, id, field, cell.sql, (text) => cellSql(text) === cell.sql);

  // Completion: the remote tables, or the local tables and the results of the cells above.
  const above = JSON.stringify(
    book.cells.slice(0, index).flatMap((c) => (c.spec.kind === "local" ? [[c.spec.target, (c.result?.columns ?? []).map((x) => x.name)]] : [])),
  );
  useEffect(() => {
    const schema: Record<string, SQLNamespace> = {};
    if (remote) {
      if (schemas?.state === "ready") for (const s of schemas.schemas) schema[s.name] = Object.fromEntries(s.tables.map((tb) => [tb.name, []]));
      setCompletion(editor, true, schema);
      return;
    }
    let cancelled = false;
    api.completion().then(
      (tables) => {
        if (cancelled) return;
        for (const tb of tables) schema[tb.sqlName] = tb.columns ?? [];
        for (const [name, columns] of JSON.parse(above) as [string, string[]][]) schema[name] = columns;
        setCompletion(editor, false, schema);
      },
      () => {},
    );
    return () => {
      cancelled = true;
    };
  }, [editor, remote, sources, schemas, above]);

  return <div className="sql-editor cell-editor" ref={host} />;
}

/** "Edit as text": the whole file in one editor. */
function TextEditor({ book }: { book: WorkbookView }) {
  const host = useRef<HTMLDivElement>(null);
  const id = book.id;
  const editor = bookEditor(id, "text");
  useEffect(
    () =>
      mountEditor(editor, host.current!, useStore.getState().books[id]?.text ?? "", false, {
        onChange: (text) => {
          const now = useStore.getState().books[id];
          typeEdit(id, "text", !now || now.text === text ? null : { op: "setText", text, baseVersion: now.version });
        },
        onRun: () => void runBook(id, { what: "all" }),
      }),
    [editor, id],
  );
  useSync(editor, id, "text", book.text, (text) => text === book.text);
  return <div className="sql-editor book-text" ref={host} />;
}

function LocalRows({ cell }: { cell: WorkbookCell }) {
  const { t } = useTranslation();
  const [exporting, setExporting] = useState(false);
  const r = cell.result!;
  return (
    <div className="cell-rows">
      <div className="outcome">
        <span className="grow" />
        <button onClick={() => setExporting(true)}>{t("tree.export")}</button>
        <button onClick={() => void saveResultAsScratch(r.resultId)}>{t("sql.saveAsScratch")}</button>
      </div>
      <ResultGrid key={r.resultId} id={r.resultId} columns={r.columns} rowCount={r.rowCount} />
      {exporting && <ExportDialog target={{ result: r.resultId }} defaultName={targetOf(cell.spec) ?? "result"} onClose={() => setExporting(false)} />}
    </div>
  );
}

function RemoteRows({ tableId }: { tableId: number }) {
  const { t } = useTranslation();
  const meta = useStore((s) => s.metas[tableId]);
  useEffect(() => {
    if (!useStore.getState().metas[tableId]) api.openTable(tableId).then(useStore.getState().setMeta, showError);
  }, [tableId]);
  return (
    <div className="cell-rows">
      <div className="outcome">
        <span className="grow" />
        <button onClick={() => void openTable(tableId)}>{t("console.openAsTable")}</button>
      </div>
      {meta ? <ExtractGrid meta={meta} /> : <div className="placeholder">{t("grid.loading")}</div>}
    </div>
  );
}
