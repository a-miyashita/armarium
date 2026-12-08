// Adds a cell to a workbook, or changes the directive of a cell.
import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { CellSpec } from "../bindings/CellSpec";
import type { WorkbookCell } from "../bindings/WorkbookCell";
import type { WorkbookView } from "../bindings/WorkbookView";
import { newTarget, targetOf } from "../lib/workbooks";
import { useStore } from "../store";
import { editBook } from "../workbooks";

// The value of the type field: a connection has the prefix "c:".
const LOCAL = "local";
const OUTPUT = "output";

interface Props {
  book: WorkbookView;
  /** `null`: a new cell. */
  cell: WorkbookCell | null;
  /** The next cell of a new cell. `null` is the end. */
  before: number | null;
  onClose: () => void;
}

export function CellDialog({ book, cell, before, onClose }: Props) {
  const { t } = useTranslation();
  const connections = useStore((s) => s.connections);
  const sources = useStore((s) => s.sources);
  const spec = cell?.spec;
  const targets = book.cells.flatMap((c) => targetOf(c.spec) ?? []);
  const extracts = sources.filter((s) => s.extract).flatMap((s) => s.tables.map((tb) => tb.sqlName));
  const outputs = [...new Set([...targets, ...extracts])];
  const lastTarget = targets[targets.length - 1] ?? "";

  const [type, setType] = useState(spec?.kind === "remote" ? `c:${spec.connection}` : (spec?.kind ?? LOCAL));
  const [target, setTarget] = useState(
    (spec && targetOf(spec)) ?? newTarget([...targets, ...sources.flatMap((s) => s.tables.map((tb) => tb.sqlName))]),
  );
  const [limit, setLimit] = useState(spec?.kind === "remote" && spec.limit != null ? String(spec.limit) : "");
  const [name, setName] = useState(spec?.kind === "output" ? spec.name : lastTarget);
  const [path, setPath] = useState(spec?.kind === "output" ? spec.path : lastTarget && `out/${lastTarget}.xlsx`);
  const [error, setError] = useState<string | null>(null);

  const output = type === OUTPUT;
  const remote = type.startsWith("c:");
  const names = connections.map((c) => c.settings.name);
  // The file can name a connection that this PC does not have.
  if (spec?.kind === "remote" && !names.includes(spec.connection)) names.push(spec.connection);
  const valid = output ? !!name && !!path.trim() : !!target.trim() && (!remote || !limit || Number(limit) >= 1);

  const save = async () => {
    const next: CellSpec = output
      ? { kind: "output", name, path: path.trim() }
      : remote
        ? { kind: "remote", connection: type.slice(2), target: target.trim(), limit: limit ? Math.trunc(Number(limit)) : null }
        : { kind: "local", target: target.trim() };
    try {
      await editBook(book.id, cell ? { op: "setCell", cell: cell.id, spec: next } : { op: "insertCell", before, spec: next, sql: "" });
      onClose();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };

  const title = t(cell ? "workbook.editCell" : "workbook.newCell");
  return (
    <div className="modal-backdrop">
      <form
        className="modal wide"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        onKeyDown={(e) => e.key === "Escape" && onClose()}
        onSubmit={(e) => {
          e.preventDefault();
          if (valid) void save();
        }}
      >
        <h2>{title}</h2>
        <label className="field">
          <span>{t("workbook.runsOn")}</span>
          <select autoFocus value={type} disabled={spec?.kind === "output"} onChange={(e) => setType(e.target.value)}>
            <option value={LOCAL}>{t("tree.localName")}</option>
            {names.map((n) => (
              <option key={n} value={`c:${n}`}>
                {n}
              </option>
            ))}
            {(!cell || output) && <option value={OUTPUT}>{t("workbook.outputFile")}</option>}
          </select>
        </label>
        {output ? (
          <>
            <label className="field">
              <span>{t("workbook.outputName")}</span>
              <select value={name} onChange={(e) => setName(e.target.value)}>
                {!outputs.includes(name) && <option>{name}</option>}
                {outputs.map((n) => (
                  <option key={n}>{n}</option>
                ))}
              </select>
            </label>
            <label className="field">
              <span>{t("workbook.outputPath")}</span>
              <input value={path} spellCheck={false} onChange={(e) => setPath(e.target.value)} />
            </label>
            <p className="hint">{t("workbook.outputHelp")}</p>
          </>
        ) : (
          <label className="field">
            <span>{t(remote ? "workbook.extractName" : "workbook.resultName")}</span>
            <input value={target} spellCheck={false} onChange={(e) => setTarget(e.target.value)} />
          </label>
        )}
        {remote && (
          <label className="field">
            <span>{t("console.rowLimit")}</span>
            <input type="number" min={1} value={limit} placeholder={t("workbook.noLimit")} onChange={(e) => setLimit(e.target.value)} />
          </label>
        )}
        {error && (
          <p className="sql-error" role="alert">
            {error}
          </p>
        )}
        <div className="buttons">
          <button type="button" onClick={onClose}>
            {t("dialog.cancel")}
          </button>
          <button type="submit" className="primary" disabled={!valid}>
            {t(cell ? "dialog.ok" : "workbook.addCell")}
          </button>
        </div>
      </form>
    </div>
  );
}
