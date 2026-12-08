// The top of the table tab of an extract: provenance, operations, and the truncated warning
// (10. Remote sources and extracts, sections 5.4 to 5.6).
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { SourceInfo } from "../bindings/SourceInfo";
import type { TableMeta } from "../bindings/TableMeta";
import { countRows, duplicateAsScratch, keepExtract, openSourceConsole, refreshExtract } from "../remote";
import { useStore } from "../store";
import { ExportDialog } from "./ExportDialog";

export function ExtractHeader({ source, meta }: { source: SourceInfo; meta: TableMeta }) {
  const { t } = useTranslation();
  const busy = useStore((s) => !!s.extractJobs[source.id]);
  const p = meta.extract!.provenance;
  const connected = useStore((s) => s.connections.some((c) => c.id === p.connectionId));
  const [count, setCount] = useState<number | null>(null);
  const [exporting, setExporting] = useState(false);
  const peek = source.extract?.owner?.type === "peek";
  const inWorkbook = source.extract?.owner?.type === "workbook";
  // A new fetch makes the count old.
  useEffect(() => setCount(null), [p.fetchedAt, source.id]);
  return (
    <div className="extract-header">
      <div className="extract-line">
        <code className="extract-title">{meta.sqlName}</code>
        <span className="badge">{t(peek ? "extract.peekBadge" : "extract.badge")}</span>
        <span className="hint">
          {t("extract.from")} <b className="remote-name">{p.connectionName}</b> · {new Date(p.fetchedAt).toLocaleString()} ·{" "}
          {t("sql.rows", { count: p.rows })}
        </span>
        <span className="grow" />
        {peek && <button onClick={() => void keepExtract(source.id)}>{t("extract.keep")}</button>}
        <button disabled={busy || !connected} onClick={() => void refreshExtract(source.id)}>
          ↻ {t("extract.refresh")}
        </button>
        <button onClick={() => openSourceConsole(source.id)}>{t(inWorkbook ? "extract.openWorkbook" : "extract.openConsole")}</button>
        <button onClick={() => void duplicateAsScratch(meta.id)}>{t("extract.duplicate")}</button>
        <button onClick={() => setExporting(true)}>{t("tree.export")}</button>
      </div>
      <pre className="code extract-sql" tabIndex={0}>
        {p.sql}
      </pre>
      {p.truncated && (
        <div className="truncated">
          <span>
            {t("extract.truncated", { rows: p.rows.toLocaleString() })}
            {count != null && <b> {t("extract.count", { rows: count.toLocaleString() })}</b>}
          </span>
          <span className="grow" />
          <button disabled={busy || !connected} onClick={() => void refreshExtract(source.id, true)}>
            {t("extract.all")}
          </button>
          <button disabled={busy || !connected} onClick={() => void countRows(source.id).then((n) => n != null && setCount(n))}>
            {t("extract.countRows", { name: p.connectionName })}
          </button>
        </div>
      )}
      {exporting && <ExportDialog target={{ table: meta.id }} defaultName={meta.sqlName} onClose={() => setExporting(false)} />}
    </div>
  );
}
