import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useRef, useState } from "preact/hooks";
import { bytes, number } from "../format";
import { t } from "../i18n";
import {
  active, activeId, askNewFolder, askRename, askTrash, asError, busy, clipboard, closeTab, cycleTab, dialog, drives,
  favorites, goBack, goForward, goToText, goUp, navigate, newTab, paste, reload, selectAll, tabs, toast, toClipboard,
  toggleAnalysis, toggleFavorite,
} from "../store";
import type { Tab } from "../store";
import { errorText } from "../i18n";
import { Analysis } from "./Analysis";
import { Dialogs } from "./Dialogs";
import { FileList } from "./FileList";
import { Menu } from "./Menu";

export function Shell() {
  const tab = active();

  useEffect(() => {
    window.addEventListener("keydown", shortcuts);
    const menu = (e: Event) => {
      if (!(e.target instanceof HTMLInputElement)) e.preventDefault();
    };
    window.addEventListener("contextmenu", menu);
    return () => {
      window.removeEventListener("keydown", shortcuts);
      window.removeEventListener("contextmenu", menu);
    };
  }, []);

  const title = tab?.place ? `${tab.place.name} - Folderai` : "Folderai";
  useEffect(() => {
    document.title = title;
    getCurrentWindow().setTitle(title).catch(() => {});
  }, [title]);

  if (!tab) return null;
  return (
    <div class="shell">
      <TabBar />
      <Toolbar tab={tab} />
      <Sidebar tab={tab} />
      <main class={tab.analysis ? "main split" : "main"}>
        <FileList key={tab.id} tab={tab} />
        {tab.analysis && <Analysis key={tab.id} tab={tab} />}
      </main>
      <footer class="status">
        <span>{t("itemCount", number(tab.total))}</span>
        {tab.selected.size > 0 && <span>{t("selectedCount", number(tab.selected.size))}</span>}
        {busy.value && <span role="status">{t("working")}</span>}
      </footer>
      {toast.value && <div class="toast" role="alert">{toast.value}</div>}
      <Menu />
      <Dialogs />
    </div>
  );
}

function TabBar() {
  return (
    <div class="tabs">
      <div class="tablist" role="tablist">
        {tabs.value.map((x) => (
          <div key={x.id} class={x.id === activeId.value ? "tab on" : "tab"}>
            <button
              role="tab"
              aria-selected={x.id === activeId.value}
              data-tab={x.id}
              title={x.place?.display}
              onClick={() => (activeId.value = x.id)}
              onAuxClick={(e) => e.button === 1 && void closeTab(x.id)}
            >
              {x.scan?.status === "running" && <span class="dot running" aria-label={t("scanning")} />}
              <span class="text">{x.place?.name ?? "…"}</span>
            </button>
            <button class="close" aria-label={t("closeTab")} title={t("closeTab")} onClick={() => void closeTab(x.id)}>
              ×
            </button>
          </div>
        ))}
      </div>
      <button id="new-tab" class="icon" aria-label={t("newTab")} title={`${t("newTab")} (Ctrl+T)`} onClick={() => void newTab()}>
        +
      </button>
    </div>
  );
}

function Toolbar({ tab }: { tab: Tab }) {
  const starred = favorites.value.some((f) => f.path === tab.path);
  const icon = (id: string, glyph: string, label: string, keys: string, run: () => unknown, disabled = false) => (
    <button
      id={id} class="icon" aria-label={label} title={keys ? `${label} (${keys})` : label} disabled={disabled}
      onClick={() => void run()}
    >
      {glyph}
    </button>
  );
  const none = tab.selected.size === 0;
  return (
    <header class="toolbar">
      <div class="line">
        {icon("back", "←", t("back"), "Alt+←", () => goBack(tab.id), tab.back.length === 0)}
        {icon("forward", "→", t("forward"), "Alt+→", () => goForward(tab.id), tab.forward.length === 0)}
        {icon("up", "↑", t("up"), "Alt+↑", () => goUp(tab.id), !tab.place?.parent)}
        {icon("refresh", "↻", t("refresh"), "F5", () => reload(tab.id))}
        <Address key={tab.id} tab={tab} />
        {icon("favorite", starred ? "★" : "☆", t(starred ? "removeFavorite" : "addFavorite"), "", () =>
          toggleFavorite(tab.path),
        )}
        {icon("settings", "⚙", t("settings"), "", () => (dialog.value = { type: "settings" }))}
      </div>
      <div class="line commands">
        <button id="new-folder" title="Ctrl+Shift+N" onClick={() => askNewFolder(tab.id)}>{t("newFolder")}</button>
        <button title="Ctrl+X" disabled={none} onClick={() => void toClipboard(tab.id, "move")}>{t("cut")}</button>
        <button title="Ctrl+C" disabled={none} onClick={() => void toClipboard(tab.id, "copy")}>{t("copy")}</button>
        <button title="Ctrl+V" disabled={!clipboard.value || busy.value} onClick={() => void paste(tab.id)}>
          {t("paste")}
        </button>
        <button title="F2" disabled={tab.selected.size !== 1} onClick={() => void askRename(tab.id)}>{t("rename")}</button>
        <button title="Delete" disabled={none || busy.value} onClick={() => void askTrash(tab.id)}>{t("trash")}</button>
        <span class="grow" />
        <button
          id="analyze" class="primary" aria-pressed={tab.analysis} title="Ctrl+Shift+U"
          onClick={() => void toggleAnalysis(tab.id)}
        >
          {t(tab.analysis ? "exitAnalysis" : "analyze")}
        </button>
      </div>
    </header>
  );
}

function Address({ tab }: { tab: Tab }) {
  const [draft, setDraft] = useState<string | null>(null);
  const [error, setError] = useState("");
  const input = useRef<HTMLInputElement>(null);
  const display = tab.place?.display ?? "";
  const stop = () => {
    setDraft(null);
    setError("");
  };
  useEffect(stop, [tab.path]);
  useEffect(() => {
    const edit = () => {
      setDraft((d) => d ?? display);
      requestAnimationFrame(() => input.current?.select());
    };
    window.addEventListener("edit-address", edit);
    return () => window.removeEventListener("edit-address", edit);
  }, [display]);
  useEffect(() => {
    if (draft !== null) input.current?.select();
  }, [draft === null]);

  if (draft === null) {
    return (
      <nav
        id="address"
        class="address"
        aria-label={t("address")}
        title={display}
        onClick={(e) => e.target === e.currentTarget && setDraft(display)}
      >
        {tab.place?.crumbs.map((c, i) => (
          <span key={c.path} class="crumb">
            {i > 0 && <span aria-hidden="true">›</span>}
            <button onClick={() => void navigate(tab.id, c.path)}>{c.name}</button>
          </span>
        ))}
      </nav>
    );
  }
  return (
    <form
      class="address editing"
      onSubmit={(e) => {
        e.preventDefault();
        goToText(tab.id, draft).then(
          () => {
            stop();
            document.getElementById("list")?.focus();
          },
          (err) => setError(errorText(asError(err).code)),
        );
      }}
    >
      <input
        id="address-input"
        ref={input}
        aria-label={t("address")}
        aria-invalid={error !== ""}
        value={draft}
        spellcheck={false}
        onInput={(e) => setDraft(e.currentTarget.value)}
        onBlur={stop}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            stop();
            document.getElementById("list")?.focus();
          }
        }}
      />
      {error && <span class="address-error" role="alert">{error}</span>}
    </form>
  );
}

function Sidebar({ tab }: { tab: Tab }) {
  return (
    <nav class="sidebar">
      <h2>{t("favorites")}</h2>
      <ul id="favorites">
        {favorites.value.map((f) => (
          <li key={f.path} class={f.path === tab.path ? "on" : ""}>
            <button
              class="place" title={f.display}
              onClick={() => void navigate(tab.id, f.path)}
              onAuxClick={(e) => e.button === 1 && void newTab(f.path)}
            >
              <span class="glyph dir" aria-hidden="true" />
              <span class="text">{f.name}</span>
            </button>
            <button
              class="close" aria-label={`${t("removeFavorite")}: ${f.name}`} title={t("removeFavorite")}
              onClick={() => void toggleFavorite(f.path)}
            >
              ×
            </button>
          </li>
        ))}
      </ul>
      <h2>{t("drives")}</h2>
      <ul id="drives">
        {drives.value.map((d) => {
          const used = d.total && d.free !== null ? 1 - d.free / d.total : null;
          return (
            <li key={d.path} class={d.path === tab.path ? "on" : ""}>
              <button class="place drive" onClick={() => void navigate(tab.id, d.path)}>
                <span class="text">{d.label ? `${d.label} (${d.path})` : d.path}</span>
                {used !== null && (
                  <>
                    <span class="bar" aria-hidden="true"><i style={{ width: `${used * 100}%` }} /></span>
                    <small>{t("freeOf", bytes(d.free!), bytes(d.total!))}</small>
                  </>
                )}
              </button>
            </li>
          );
        })}
      </ul>
    </nav>
  );
}

/** Windows Explorer's shortcuts. Text fields and dialogs keep their own. */
function shortcuts(e: KeyboardEvent) {
  const tab = active();
  if (!tab) return;
  const typing = e.target instanceof HTMLInputElement || e.target instanceof HTMLSelectElement;
  const ctrl = e.ctrlKey || e.metaKey;
  const key = e.key.length === 1 ? e.key.toLowerCase() : e.key;
  const combo = `${ctrl ? "C-" : ""}${e.altKey ? "A-" : ""}${e.shiftKey ? "S-" : ""}${key}`;
  const id = tab.id;
  const anywhere: Record<string, () => unknown> = {
    "C-t": () => newTab(),
    "C-w": () => closeTab(id),
    "C-Tab": () => cycleTab(1),
    "C-S-Tab": () => cycleTab(-1),
    "C-l": () => window.dispatchEvent(new Event("edit-address")),
    "A-d": () => window.dispatchEvent(new Event("edit-address")),
    F4: () => window.dispatchEvent(new Event("edit-address")),
    F5: () => reload(id),
    "C-r": () => reload(id),
    "A-ArrowLeft": () => goBack(id),
    "A-ArrowRight": () => goForward(id),
    "A-ArrowUp": () => goUp(id),
    "C-S-u": () => toggleAnalysis(id),
    "C-S-n": () => askNewFolder(id),
    // WebView shortcuts that make no sense in a file manager.
    "C-p": () => {},
    "C-f": () => {},
    "C-g": () => {},
    F3: () => {},
    F7: () => {},
  };
  const onFiles: Record<string, () => unknown> = {
    F2: () => askRename(id),
    Delete: () => askTrash(id),
    // Permanent deletion does not exist here, so this asks for the bin too.
    "S-Delete": () => askTrash(id),
    "C-c": () => toClipboard(id, "copy"),
    "C-x": () => toClipboard(id, "move"),
    "C-v": () => paste(id),
    "C-a": () => selectAll(id),
  };
  // A tree item can differ from the list selection, so only the list itself
  // (or no specific control) may start an operation on files.
  const target = e.target as HTMLElement;
  const filesFocused = !typing && (target === document.body || target.closest?.(".list") !== null);
  const run = anywhere[combo] ?? (filesFocused ? onFiles[combo] : undefined);
  if (!run || (dialog.peek() && combo !== "F5" && combo !== "C-r")) return;
  e.preventDefault();
  if (!dialog.peek()) void run();
}
