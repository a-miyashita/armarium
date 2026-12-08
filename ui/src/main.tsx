import "@glideapps/glide-data-grid/dist/index.css";
import "./styles.css";
import React from "react";
import ReactDOM from "react-dom/client";
import { App } from "./App";
import { api } from "./api";
import { openTable, refreshSources } from "./actions";
import { defaultLanguage, initI18n } from "./i18n";
import { parseConsoles, type Console } from "./lib/consoles";
import { newConsole, refreshConnections } from "./remote";
import { refreshWorkbooks } from "./workbooks";
import { consoleKey, tabKey, useStore, type HistoryEntry, type Layout, type Settings, type Tab } from "./store";

/** An open tab: a table (by source ID and sheet name, because table IDs change at each start), a console, or a workbook. */
type TabRef = { sourceId: string; sheet: string | null } | { consoleId: string } | { workbookId: string };

/** The content of ui-state.json (04. Workspace, section 5.2). */
interface UiState {
  settings?: Partial<Settings>;
  layout?: Partial<Layout>;
  history?: HistoryEntry[];
  consoles?: Console[];
  tabs?: TabRef[];
  active?: TabRef | null;
}

async function restore() {
  const saved = ((await api.loadUiState().catch(() => null)) ?? {}) as UiState;
  const s = useStore.getState();
  const settings = { ...s.settings, language: defaultLanguage(), ...saved.settings };
  useStore.setState({
    settings,
    layout: { ...s.layout, ...saved.layout },
    history: (saved.history ?? []).filter((h) => typeof h?.sql === "string"),
    consoles: parseConsoles(saved.consoles),
  });
  initI18n(settings.language);
  await Promise.all([refreshSources(), refreshConnections(), refreshWorkbooks()]);
  const { sources, consoles, workbooks } = useStore.getState();
  const find = (ref: TabRef): Tab | undefined => {
    if ("consoleId" in ref) return consoles.some((c) => c.id === ref.consoleId) ? { kind: "console", consoleId: ref.consoleId } : undefined;
    if ("workbookId" in ref) return workbooks.some((w) => w.id === ref.workbookId) ? { kind: "workbook", workbookId: ref.workbookId } : undefined;
    const tb = sources.find((x) => x.id === ref.sourceId)?.tables.find((x) => (x.sheet ?? null) === (ref.sheet ?? null));
    return tb && { kind: "table", tableId: tb.id, viewId: null, viewSpec: null, viewTotal: null };
  };
  const tabs = (saved.tabs ?? []).map(find).filter((x): x is Tab => !!x);
  // Every console has a tab, so that its text is never out of reach.
  for (const c of consoles) {
    if (!tabs.some((x) => tabKey(x) === consoleKey(c.id))) tabs.push({ kind: "console", consoleId: c.id });
  }
  useStore.setState({ tabs });
  if (!saved.consoles) newConsole(null);
  const active = (saved.active && find(saved.active)) ?? useStore.getState().tabs[0];
  if (active?.kind === "table") void openTable(active.tableId);
  else if (active) useStore.getState().activate(tabKey(active));
}

function persist() {
  let timer: ReturnType<typeof setTimeout> | undefined;
  useStore.subscribe((s, prev) => {
    if (
      s.settings === prev.settings &&
      s.layout === prev.layout &&
      s.consoles === prev.consoles &&
      s.history === prev.history &&
      s.tabs === prev.tabs &&
      s.active === prev.active
    ) {
      return;
    }
    clearTimeout(timer);
    timer = setTimeout(() => {
      const st = useStore.getState();
      const ref = (tab: Tab): TabRef | null => {
        if (tab.kind === "console") return { consoleId: tab.consoleId };
        if (tab.kind === "workbook") return { workbookId: tab.workbookId };
        for (const src of st.sources) {
          const tb = src.tables.find((x) => x.id === tab.tableId);
          if (tb) return { sourceId: src.id, sheet: tb.sheet };
        }
        return null;
      };
      const active = st.tabs.find((x) => tabKey(x) === st.active);
      const state: UiState = {
        settings: st.settings,
        layout: st.layout,
        consoles: st.consoles,
        history: st.history,
        tabs: st.tabs.map(ref).filter((x) => x != null),
        active: active ? ref(active) : null,
      };
      void api.saveUiState(state).catch(() => {});
    }, 800);
  });
}

void restore().finally(() => {
  persist();
  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>,
  );
});
