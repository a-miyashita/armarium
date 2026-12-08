// "Add to workbook…": the query of a remote console becomes a cell (11. Workbooks, section 6).
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { refreshMeta, refreshSources } from "../actions";
import { api } from "../api";
import type { WorkbookLiteral } from "../bindings/WorkbookLiteral";
import type { WorkbookView } from "../bindings/WorkbookView";
import { defaultExtractName, ownerOf, sameOwner } from "../lib/consoles";
import { textToRun } from "../lib/editors";
import { targetOf } from "../lib/workbooks";
import { usedNames } from "../remote";
import { connectionName, showInfo, useStore } from "../store";
import { flushEdits, inOrder, newWorkbook, openWorkbook, refreshBook, workbookName } from "../workbooks";

const NEW = "new";

export function AddToWorkbookDialog({ consoleId }: { consoleId: string }) {
  const { t } = useTranslation();
  const workbooks = useStore((s) => s.workbooks);
  const [{ c, sql, source }] = useState(() => {
    const s = useStore.getState();
    const c = s.consoles.find((x) => x.id === consoleId)!;
    const name = c.extractName.trim().toLowerCase();
    const old = s.sources.find((x) => x.tables.some((tb) => tb.sqlName.toLowerCase() === name));
    return {
      c,
      sql: (textToRun(c.id, true)?.text ?? c.text).trim(),
      // Only the extract of this console moves.
      source: old?.extract && sameOwner(old.extract.owner, ownerOf(c)) ? old : null,
    };
  });
  const oldName = source?.tables[0]?.sqlName;
  const [id, setId] = useState(workbooks[0]?.id ?? "");
  const [book, setBook] = useState<WorkbookView | null>(null);
  /** The next cell. An empty string is the end. */
  const [before, setBefore] = useState("");
  const [name, setName] = useState(c.extractName);
  const [literals, setLiterals] = useState<{ literal: WorkbookLiteral; on: boolean }[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const close = () => useStore.setState({ addToWorkbook: null });
  const fail = (e: unknown) => setError(e instanceof Error ? e.message : String(e));

  useEffect(() => {
    setBook(null);
    setBefore("");
    setLiterals([]);
    setError(null);
    if (!id) return;
    let cancelled = false;
    void (async () => {
      await flushEdits(id);
      const b = await inOrder(id, () => api.openWorkbook(id));
      const found = await api.workbookLiterals(id, sql);
      if (cancelled) return;
      setBook(b);
      setLiterals(found.map((literal) => ({ literal, on: true })));
    })().catch((e) => !cancelled && fail(e));
    return () => {
      cancelled = true;
    };
  }, [id, sql]);

  const add = async () => {
    setBusy(true);
    setError(null);
    try {
      await inOrder(id, () =>
        api.addToWorkbook({
          workbookId: id,
          before: before ? Number(before) : null,
          connectionId: c.connectionId!,
          sql,
          name: name.trim(),
          literals: literals.filter((l) => l.on).map((l) => l.literal),
          sourceId: source?.id ?? null,
        }),
      );
      refreshBook(id);
      await refreshSources();
      if (source?.tables[0]) await refreshMeta(source.tables[0].id);
      // The workbook has the name now, so the next query of the console needs another one.
      const s = useStore.getState();
      if (name.trim().toLowerCase() === c.extractName.trim().toLowerCase()) {
        s.updateConsole(c.id, { extractName: defaultExtractName(connectionName(s.connections, c.connectionId!), usedNames()), peek: null });
      }
      close();
      showInfo(t("workbook.added", { name: workbookName(s.workbooks, id) }), { label: t("sql.open"), run: () => void openWorkbook(id) });
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };

  const valid = !!book && !!name.trim() && !!sql && !busy;
  return (
    <div className="modal-backdrop">
      <form
        className="modal wide"
        role="dialog"
        aria-modal="true"
        aria-label={t("workbook.addToTitle")}
        onKeyDown={(e) => e.key === "Escape" && !busy && close()}
        onSubmit={(e) => {
          e.preventDefault();
          if (valid) void add();
        }}
      >
        <h2>{t("workbook.addToTitle")}</h2>
        <label className="field">
          <span>{t("workbook.workbook")}</span>
          <select
            autoFocus
            value={id}
            onChange={(e) => {
              if (e.target.value !== NEW) setId(e.target.value);
              else void newWorkbook(false).then((made) => made && setId(made));
            }}
          >
            {!id && <option value="">-</option>}
            {workbooks.map((w) => (
              <option key={w.id} value={w.id}>
                {w.fileName}
              </option>
            ))}
            <option value={NEW}>{t("workbook.new")}</option>
          </select>
        </label>
        <label className="field">
          <span>{t("workbook.position")}</span>
          <select value={before} disabled={!book} onChange={(e) => setBefore(e.target.value)}>
            {book?.cells.map((x, i) => (
              <option key={x.id} value={x.id}>
                {i === 0
                  ? t("workbook.atStart")
                  : t("workbook.after", { number: i, name: targetOf(book.cells[i - 1].spec) ?? t("workbook.output") })}
              </option>
            ))}
            <option value="">{t("workbook.atEnd")}</option>
          </select>
        </label>
        <label className="field">
          <span>{t("workbook.extractName")}</span>
          <input className="extract-name" value={name} spellCheck={false} onChange={(e) => setName(e.target.value)} />
        </label>
        {literals.length > 0 && (
          <fieldset>
            <legend>{t("workbook.literals")}</legend>
            {literals.map(({ literal, on }, i) => (
              <label key={i} className="check">
                <input
                  type="checkbox"
                  checked={on}
                  onChange={() => setLiterals((list) => list.map((l, j) => (j === i ? { ...l, on: !l.on } : l)))}
                />
                <code>
                  {literal.text} → :{literal.param}
                </code>
              </label>
            ))}
          </fieldset>
        )}
        <pre className="code extract-sql">{sql}</pre>
        {oldName && (
          <p className="hint">
            {t(oldName === name.trim() ? "workbook.moves" : "workbook.movesRenamed", { old: oldName, name: name.trim() })}
          </p>
        )}
        {error && (
          <p className="sql-error" role="alert">
            {error}
          </p>
        )}
        <div className="buttons">
          <button type="button" disabled={busy} onClick={close}>
            {t("dialog.cancel")}
          </button>
          <button type="submit" className="primary" disabled={!valid}>
            {t("workbook.addCell")}
          </button>
        </div>
      </form>
    </div>
  );
}
