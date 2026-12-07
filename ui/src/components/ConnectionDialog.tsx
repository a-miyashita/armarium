// The connection dialog (10. Remote sources and extracts, section 3.1).
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../api";
import type { ConnectionSettings } from "../bindings/ConnectionSettings";
import type { TlsMode } from "../bindings/TlsMode";
import { forgetSchemas, refreshConnections } from "../remote";
import { useStore } from "../store";

const NEW: ConnectionSettings = {
  name: "",
  kind: "postgres",
  host: "",
  port: 5432,
  database: "",
  user: "",
  tlsMode: "prefer",
  caFile: null,
  timeZone: null,
  rowLimit: 1000,
};

const TLS_MODES: TlsMode[] = ["disable", "prefer", "require", "verify-full"];

export function ConnectionDialog({ id }: { id: string | null }) {
  const { t } = useTranslation();
  const saved = useStore((s) => s.connections.find((c) => c.id === id)?.settings);
  const [form, setForm] = useState<ConnectionSettings>(saved ?? NEW);
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<{ ok: boolean; text: string } | null>(null);
  const first = useRef<HTMLInputElement>(null);
  useEffect(() => first.current?.focus(), []);

  const set = (patch: Partial<ConnectionSettings>) => {
    setForm((f) => ({ ...f, ...patch }));
    setStatus(null);
  };
  const close = () => useStore.setState({ connectionDialog: null });
  const valid = !!(form.name.trim() && form.host.trim() && form.database.trim() && form.user.trim()) && form.port > 0 && form.port < 65536 && form.rowLimit > 0;

  const settings = (): ConnectionSettings => ({
    ...form,
    name: form.name.trim(),
    host: form.host.trim(),
    database: form.database.trim(),
    user: form.user.trim(),
    caFile: form.caFile?.trim() || null,
    timeZone: form.timeZone?.trim() || null,
  });

  const attempt = async (work: () => Promise<void>) => {
    setBusy(true);
    setStatus(null);
    try {
      await work();
    } catch (e) {
      setStatus({ ok: false, text: e instanceof Error ? e.message : String(e) });
    } finally {
      setBusy(false);
    }
  };

  // An empty password field keeps the stored password.
  const test = () =>
    attempt(async () => {
      const version = await api.testConnection(id, settings(), password || null);
      setStatus({ ok: true, text: t("connection.testOk", { version }) });
    });

  const save = () =>
    attempt(async () => {
      if (id) {
        await api.updateConnection(id, settings(), password || null);
        forgetSchemas(id);
      } else {
        await api.addConnection(settings(), password || null);
      }
      await refreshConnections();
      close();
    });

  const text = (key: "name" | "host" | "database" | "user", ref?: React.Ref<HTMLInputElement>) => (
    <label className="field">
      <span>{t(`connection.${key}`)}</span>
      <input ref={ref} value={form[key]} spellCheck={false} autoComplete="off" onChange={(e) => set({ [key]: e.target.value })} />
    </label>
  );

  return (
    <div className="modal-backdrop">
      <form
        className="modal wide"
        role="dialog"
        aria-modal="true"
        aria-label={t(id ? "connection.edit" : "connection.new")}
        onKeyDown={(e) => e.key === "Escape" && !busy && close()}
        onSubmit={(e) => {
          e.preventDefault();
          if (valid && !busy) void save();
        }}
      >
        <h2>{t(id ? "connection.edit" : "connection.new")}</h2>
        {text("name", first)}
        <label className="field">
          <span>{t("connection.type")}</span>
          <select value={form.kind} disabled>
            <option value="postgres">PostgreSQL</option>
          </select>
        </label>
        {text("host")}
        <label className="field">
          <span>{t("connection.port")}</span>
          <input type="number" min={1} max={65535} value={form.port || ""} onChange={(e) => set({ port: Math.trunc(Number(e.target.value)) })} />
        </label>
        {text("database")}
        {text("user")}
        <label className="field">
          <span>{t("connection.password")}</span>
          <input
            type="password"
            autoComplete="off"
            value={password}
            placeholder={id ? t("connection.passwordKept") : ""}
            onChange={(e) => {
              setPassword(e.target.value);
              setStatus(null);
            }}
          />
        </label>
        <label className="field">
          <span>{t("connection.tls")}</span>
          <select value={form.tlsMode} onChange={(e) => set({ tlsMode: e.target.value as TlsMode })}>
            {TLS_MODES.map((m) => (
              <option key={m}>{m}</option>
            ))}
          </select>
        </label>
        {form.tlsMode === "verify-full" && (
          <div className="field">
            <span>{t("connection.caFile")}</span>
            <span className="file-field">
              <input aria-label={t("connection.caFile")} value={form.caFile ?? ""} spellCheck={false} onChange={(e) => set({ caFile: e.target.value })} />
              <button
                type="button"
                onClick={async () => {
                  const path = await openDialog({ multiple: false, filters: [{ name: "PEM", extensions: ["pem", "crt", "cer"] }] });
                  if (typeof path === "string") set({ caFile: path });
                }}
              >
                …
              </button>
            </span>
          </div>
        )}
        <label className="field">
          <span>{t("connection.timeZone")}</span>
          <input value={form.timeZone ?? ""} placeholder={t("connection.timeZonePc")} spellCheck={false} onChange={(e) => set({ timeZone: e.target.value })} />
        </label>
        <label className="field">
          <span>{t("connection.rowLimit")}</span>
          <input type="number" min={1} value={form.rowLimit || ""} onChange={(e) => set({ rowLimit: Math.trunc(Number(e.target.value)) })} />
        </label>
        <p className="hint">{t("connection.help")}</p>
        {status && (
          <p className={status.ok ? "status-ok" : "sql-error"} role={status.ok ? "status" : "alert"}>
            {status.text}
          </p>
        )}
        <div className="buttons">
          <button type="button" disabled={!valid || busy} onClick={() => void test()}>
            {t(busy ? "connection.working" : "connection.test")}
          </button>
          <span className="grow" />
          <button type="button" disabled={busy} onClick={close}>
            {t("dialog.cancel")}
          </button>
          <button type="submit" className="primary" disabled={!valid || busy}>
            {t("toolbar.save")}
          </button>
        </div>
      </form>
    </div>
  );
}
