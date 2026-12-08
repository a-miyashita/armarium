// Adds, changes, and deletes the parameters of a workbook.
import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { ParamType } from "../bindings/ParamType";
import type { WorkbookParamEdit } from "../bindings/WorkbookParamEdit";
import type { WorkbookView } from "../bindings/WorkbookView";
import { validValue } from "../lib/workbooks";
import { editBook } from "../workbooks";

const TYPES: ParamType[] = ["text", "date", "integer"];

export function ParamsDialog({ book, onClose }: { book: WorkbookView; onClose: () => void }) {
  const { t } = useTranslation();
  const [rows, setRows] = useState<(WorkbookParamEdit & { key: number })[]>(() =>
    book.params.map((param, key) => ({ key, oldName: param.name, param })),
  );
  const [nextKey, setNextKey] = useState(rows.length);
  const [error, setError] = useState<string | null>(null);
  const set = (key: number, patch: Partial<WorkbookParamEdit["param"]>) =>
    setRows((list) => list.map((r) => (r.key === key ? { ...r, param: { ...r.param, ...patch } } : r)));

  const save = async () => {
    try {
      const params = rows.map(({ oldName, param }) => ({ oldName, param: { ...param, name: param.name.trim().replace(/^:/, "") } }));
      await editBook(book.id, { op: "setParams", params });
      onClose();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };

  return (
    <div className="modal-backdrop">
      <form
        className="modal wide"
        role="dialog"
        aria-modal="true"
        aria-label={t("workbook.params")}
        onKeyDown={(e) => e.key === "Escape" && onClose()}
        onSubmit={(e) => {
          e.preventDefault();
          void save();
        }}
      >
        <h2>{t("workbook.params")}</h2>
        {rows.map(({ key, param }) => (
          <div key={key} className="param-row">
            <input
              aria-label={t("workbook.paramName")}
              placeholder={t("workbook.paramName")}
              autoFocus={!param.name}
              value={param.name}
              spellCheck={false}
              onChange={(e) => set(key, { name: e.target.value })}
            />
            <select aria-label={t("workbook.paramType")} value={param.paramType} onChange={(e) => set(key, { paramType: e.target.value as ParamType })}>
              {TYPES.map((x) => (
                <option key={x}>{x}</option>
              ))}
            </select>
            <input
              aria-label={t("workbook.paramValue")}
              placeholder={param.paramType === "date" ? "YYYY-MM-DD" : t("workbook.paramValue")}
              value={param.value}
              spellCheck={false}
              aria-invalid={!validValue(param)}
              onChange={(e) => set(key, { value: e.target.value })}
            />
            <button type="button" aria-label={t("dialog.delete")} onClick={() => setRows((list) => list.filter((r) => r.key !== key))}>
              ×
            </button>
          </div>
        ))}
        <button
          type="button"
          onClick={() => {
            setRows((list) => [...list, { key: nextKey, oldName: null, param: { name: "", paramType: "text", value: "" } }]);
            setNextKey(nextKey + 1);
          }}
        >
          + {t("workbook.addParam")}
        </button>
        <p className="hint">{t("workbook.paramsHelp")}</p>
        {error && (
          <p className="sql-error" role="alert">
            {error}
          </p>
        )}
        <div className="buttons">
          <button type="button" onClick={onClose}>
            {t("dialog.cancel")}
          </button>
          <button type="submit" className="primary">
            {t("dialog.ok")}
          </button>
        </div>
      </form>
    </div>
  );
}
