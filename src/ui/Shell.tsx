import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import type { Crumb } from "../api";
import { number } from "../format";
import { errorText, t } from "../i18n";
import { layout, setLayout } from "../layout";
import type { View } from "../layout";
import {
  active, activeId, address, askTrash, asError, busy, clipboard, closeTab, createFolder, cycleTab, dialog, drives,
  editAddress, favorites, goBack, goForward, goToText, goUp, navigate, newTab, paste, placeName, reload, selectAll,
  startRename, tabs, THIS_PC, toast, toClipboard, toggleAnalysis, toggleFavorite, undo,
  shellMenu, showProperties,
} from "../store";
import type { Tab } from "../store";
import { Analysis } from "./Analysis";
import { Dialogs } from "./Dialogs";
import { FileList } from "./FileList";
import { dropOn, FileIcon, Glyph, placeIcon } from "./Icon";
import type { GlyphName } from "./Icon";
import { JobPanel } from "./JobPanel";
import { dropDown, Menu, openSort, openView } from "./Menu";
import { Drives, Sidebar } from "./Places";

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

  const title = tab?.place ? `${placeName(tab.place)} - Folderai` : "Folderai";
  useEffect(() => {
    document.title = title;
    getCurrentWindow().setTitle(title).catch(() => {});
  }, [title]);

  if (!tab) return null;
  const pc = tab.path === THIS_PC;
  const { side, files, name, modified, type } = layout.value;
  return (
    <div
      class="shell"
      style={{
        "--side": `${side}px`, "--files": `${files}px`,
        "--name": `${name}px`, "--modified": `${modified}px`, "--type": `${type}px`,
      }}
    >
      <TabBar />
      <Toolbar tab={tab} />
      <Sidebar tab={tab} />
      <main class={tab.analysis && !pc ? "main split" : "main"}>
        {pc ? <Drives tab={tab} /> : <FileList key={`list-${tab.id}`} tab={tab} />}
        {tab.analysis && !pc && <Analysis key={`analysis-${tab.id}`} tab={tab} />}
      </main>
      <footer class="status">
        <span>{t("itemCount", number(pc ? drives.value.length : tab.total))}</span>
        {tab.selected.size > 0 && <span>{t("selectedCount", number(tab.selected.size))}</span>}
        {busy.value && <span role="status">{t("working")}</span>}
        <span class="grow" />
        {!pc && !tab.analysis && (
          <>
            <ViewButton view="details" label={t("viewDetails")} />
            <ViewButton view="icons" label={t("viewIcons")} />
          </>
        )}
      </footer>
      {toast.value && <div class="toast" role="alert">{toast.value}</div>}
      <JobPanel />
      <Menu />
      <Dialogs />
    </div>
  );
}

function ViewButton({ view, label }: { view: View; label: string }) {
  return (
    <button
      class="view-button" aria-label={label} title={label} aria-pressed={layout.value.view === view}
      onClick={() => setLayout({ view })}
    >
      <Glyph name={view} />
    </button>
  );
}

function TabBar() {
  return (
    <div class="tabs">
      <div class="tablist" role="tablist">
        {tabs.value.map((x) => {
          const name = x.place ? placeName(x.place) : "…";
          return (
            <div key={x.id} class={x.id === activeId.value ? "tab on" : "tab"}>
              <button
                role="tab"
                aria-selected={x.id === activeId.value}
                data-tab={x.id}
                title={x.place?.display || name}
                onClick={() => (activeId.value = x.id)}
                onAuxClick={(e) => e.button === 1 && void closeTab(x.id)}
              >
                {x.scan?.status === "running" ? (
                  <span class="spinner" role="img" aria-label={t("scanning")} />
                ) : (
                  <FileIcon icon={x.place ? placeIcon(x.place) : { kind: "folder" }} />
                )}
                <span class="text">{name}</span>
              </button>
              <button class="close" aria-label={t("closeTab")} title={`${t("closeTab")} (Ctrl+W)`} onClick={() => void closeTab(x.id)}>
                <Glyph name="close" />
              </button>
            </div>
          );
        })}
      </div>
      <button id="new-tab" class="icon" aria-label={t("newTab")} title={`${t("newTab")} (Ctrl+T)`} onClick={() => void newTab()}>
        <Glyph name="add" />
      </button>
      <div class="drag" data-tauri-drag-region />
      <WindowButtons />
    </div>
  );
}

function WindowButtons() {
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    const update = () => void getCurrentWindow().isMaximized().then(setMaximized, () => {});
    update();
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, []);
  const button = (icon: GlyphName, label: string, run: () => Promise<void>) => (
    <button class={`window-button ${icon}`} tabIndex={-1} aria-label={label} title={label} onClick={() => void run()}>
      <Glyph name={icon} />
    </button>
  );
  return (
    <div class="window-buttons">
      {button("minimize", t("minimize"), () => getCurrentWindow().minimize())}
      {button(maximized ? "restore" : "maximize", t(maximized ? "restore" : "maximize"), () =>
        getCurrentWindow().toggleMaximize(),
      )}
      {button("chromeClose", t("close"), () => getCurrentWindow().close())}
    </div>
  );
}

function Toolbar({ tab }: { tab: Tab }) {
  const pc = tab.path === THIS_PC;
  const none = tab.selected.size === 0;
  const icon = (id: string, glyph: GlyphName, label: string, keys: string, run: () => unknown, disabled = false) => (
    <button
      id={id} class="icon" aria-label={label} title={keys ? `${label} (${keys})` : label} disabled={disabled}
      onClick={() => void run()}
    >
      <Glyph name={glyph} />
    </button>
  );
  return (
    <header class="toolbar">
      <div class="line">
        {icon("back", "back", t("back"), "Alt+←", () => goBack(tab.id), tab.back.length === 0)}
        {icon("forward", "forward", t("forward"), "Alt+→", () => goForward(tab.id), tab.forward.length === 0)}
        {icon("up", "up", t("up"), "Alt+↑", () => goUp(tab.id), !tab.place || pc)}
        {icon("refresh", "refresh", t("refresh"), "F5", () => reload(tab.id))}
        <Address key={tab.id} tab={tab} />
      </div>
      <div class="line commands">
        <button id="new-folder" class="command" title="Ctrl+Shift+N" disabled={pc} onClick={() => createFolder(tab.id)}>
          <Glyph name="add" />
          <span>{t("newFolder")}</span>
        </button>
        <span class="divider" />
        {icon("cut", "cut", t("cut"), "Ctrl+X", () => toClipboard(tab.id, "move"), none)}
        {icon("copy", "copy", t("copy"), "Ctrl+C", () => toClipboard(tab.id, "copy"), none)}
        {icon("paste", "paste", t("paste"), "Ctrl+V", () => paste(tab.id), pc || !clipboard.value || busy.value)}
        {icon("rename", "rename", t("rename"), "F2", () => startRename(tab.id), tab.selected.size !== 1)}
        {icon("trash", "trash", t("trash"), "Delete", () => askTrash(tab.id), none || busy.value)}
        <span class="divider" />
        <button
          id="sort" class="command" aria-haspopup="menu" disabled={pc}
          onClick={(e) => openSort(e.currentTarget, tab.id)}
        >
          <Glyph name="sort" />
          <span>{t("sort")}</span>
          <Glyph name="down" />
        </button>
        <button id="view" class="command" aria-haspopup="menu" disabled={pc} onClick={(e) => openView(e.currentTarget)}>
          <Glyph name="details" />
          <span>{t("view")}</span>
          <Glyph name="down" />
        </button>
        <span class="divider" />
        {icon("settings", "settings", t("settings"), "", () => (dialog.value = { type: "settings" }))}
        <span class="grow" />
        <button
          id="analyze" class="command" aria-pressed={tab.analysis && !pc} title="Ctrl+Shift+U" disabled={pc}
          onClick={() => void toggleAnalysis(tab.id)}
        >
          <Glyph name="pie" />
          <span>{t("analyze")}</span>
        </button>
      </div>
    </header>
  );
}

function Address({ tab }: { tab: Tab }) {
  const [error, setError] = useState("");
  const input = useRef<HTMLInputElement>(null);
  const edit = address.value?.tab === tab.id ? address.value : null;
  const editing = edit !== null;
  const stop = () => {
    if (address.peek()?.tab === tab.id) address.value = null;
  };

  useLayoutEffect(() => {
    setError("");
    if (!editing) return;
    input.current?.focus();
    input.current?.select();
  }, [editing]);

  if (!edit) return <Crumbs tab={tab} />;
  return (
    <form
      class="address editing"
      onSubmit={(e) => {
        e.preventDefault();
        setError("");
        goToText(tab.id, edit.text).then(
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
        value={edit.text}
        spellcheck={false}
        onInput={(e) => (address.value = { tab: tab.id, text: e.currentTarget.value })}
        onBlur={stop}
        onKeyDown={(e) => {
          if (e.key !== "Escape") return;
          stop();
          document.getElementById("list")?.focus();
        }}
      />
      {error && <span class="address-error" role="alert">{error}</span>}
    </form>
  );
}

/** The address as buttons. Locations that do not fit move into a menu. */
function Crumbs({ tab }: { tab: Tab }) {
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const [fit, setFit] = useState({ key: "", hidden: 0 });
  const starred = favorites.value.some((f) => f.path === tab.path);
  const pc = tab.path === THIS_PC;
  const root: Crumb = { name: "", path: THIS_PC, known: null };
  const crumbs = tab.place ? [root, ...tab.place.crumbs] : [];
  const key = `${tab.path}|${width}|${crumbs.map(placeName).join("|")}`;
  const hidden = fit.key === key ? fit.hidden : 0;

  useLayoutEffect(() => {
    const el = box.current!;
    const observer = new ResizeObserver(() => setWidth(el.clientWidth));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  useLayoutEffect(() => {
    const el = box.current!;
    if (el.scrollWidth > el.clientWidth && hidden < crumbs.length - 1) setFit({ key, hidden: hidden + 1 });
  });

  return (
    <nav
      id="address"
      class="address"
      aria-label={t("address")}
      title={tab.place?.display ?? ""}
      onClick={(e) => (e.target === e.currentTarget || e.target === box.current) && editAddress(tab.id)}
    >
      <span class="where" aria-hidden="true"><Glyph name="monitor" /></span>
      <div ref={box} class={hidden > 0 && hidden === crumbs.length - 1 ? "crumbs single" : "crumbs"}>
        {hidden > 0 && (
          <span class="crumb">
            <Glyph name="right" />
            <button
              aria-label={t("hiddenCrumbs")} title={t("hiddenCrumbs")} aria-haspopup="menu"
              onClick={(e) =>
                dropDown(
                  e.currentTarget,
                  crumbs.slice(0, hidden).reverse().map((c) => ({
                    label: placeName(c), run: () => navigate(tab.id, c.path),
                  })),
                )
              }
            >
              <Glyph name="more" />
            </button>
          </span>
        )}
        {crumbs.slice(hidden).map((c) => (
          <span key={c.path} class="crumb">
            <Glyph name="right" />
            <button {...dropOn(c.path, placeName(c))} onClick={() => void navigate(tab.id, c.path)}>{placeName(c)}</button>
          </span>
        ))}
      </div>
      <button
        id="favorite" class="icon" disabled={pc} aria-pressed={starred}
        aria-label={t(starred ? "removeFavorite" : "addFavorite")} title={t(starred ? "removeFavorite" : "addFavorite")}
        onClick={() => void toggleFavorite(tab.path)}
      >
        <Glyph name={starred ? "unpin" : "pin"} />
      </button>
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
    "C-l": () => editAddress(id),
    "A-d": () => editAddress(id),
    F4: () => editAddress(id),
    F5: () => reload(id),
    "C-r": () => reload(id),
    "A-ArrowLeft": () => goBack(id),
    "A-ArrowRight": () => goForward(id),
    "A-ArrowUp": () => goUp(id),
    "C-S-u": () => toggleAnalysis(id),
    "C-S-n": () => createFolder(id),
    // WebView shortcuts that make no sense in a file manager.
    "C-p": () => {},
    "C-f": () => {},
    "C-g": () => {},
    F3: () => {},
    F7: () => {},
  };
  const onFiles: Record<string, () => unknown> = {
    F2: () => startRename(id),
    Delete: () => askTrash(id),
    // Permanent deletion does not exist here, so this asks for the bin too.
    "S-Delete": () => askTrash(id),
    "C-c": () => toClipboard(id, "copy"),
    "C-x": () => toClipboard(id, "move"),
    "C-v": () => paste(id),
    "C-a": () => selectAll(id),
    "A-Enter": () => showProperties(id),
    "S-F10": () => {
      const { left, bottom } = (document.querySelector(".row.cursor.selected") ?? document.getElementById("list")!)
        .getBoundingClientRect();
      return shellMenu(id, left + 40, Math.min(bottom, innerHeight));
    },
    "C-z": () => undo(false),
    "C-y": () => undo(true),
    "C-S-z": () => undo(true),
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
