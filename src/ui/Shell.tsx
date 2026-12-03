import { getCurrentWindow } from "@tauri-apps/api/window";
import type { JSX } from "preact";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Crumb } from "../api";
import { bytes, number } from "../format";
import { errorText, t } from "../i18n";
import { DEFAULTS, layout, setLayout, VIEWS } from "../layout";
import type { Tool, View } from "../layout";
import {
  active, activeId, address, panes, analyzing, askTrash, asError, busy, clipboard, closeTab, copyPaths, createFolder, cycleTab, dialog,
  editAddress, favorites, goBack, goForward, goToText, goUp, inFolder, job, navigate, newTab, newWindow, onDrives, paste,
  placeName, reload, reopenTab, selectAll, settings, shellMenu, shownDrives, showProperties, startRename, tabs,
  tabTitle, THIS_PC, toast, toClipboard, toggleAnalysis, toggleAssistant, toggleFavorite, toggleFullscreen, undo,
} from "../store";
import type { Tab } from "../store";
import { Analysis } from "./Analysis";
import { Assistant } from "./Assistant";
import { setView, toolChoices, togglePreview } from "./commands";
import { Dialogs } from "./Dialogs";
import { FileList } from "./FileList";
import { dropOn, Glyph } from "./Icon";
import type { GlyphName } from "./Icon";
import { JobPanel } from "./JobPanel";
import { dropDown, Menu, openAt, openSort, openView } from "./Menu";
import type { Item } from "./commands";
import { Palette, palette, togglePalette } from "./Palette";
import { PreviewPane } from "./Preview";
import { Drives, Sidebar } from "./Places";
import { focusSearch, interpreting, SearchBox, SearchChips } from "./SearchBox";
import { SplitView } from "./SplitView";
import { TagPrompt } from "./Tags";
import { TabBar } from "./Tabs";
import { followSplit, switchPane, toggleSplit } from "../split";
import { UpdateNotice } from "./Update";

export function Shell() {
  const tab = active();

  useEffect(followSplit, []);

  useEffect(() => {
    window.addEventListener("keydown", shortcuts);
    const menu = (e: Event) => {
      if (!(e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement)) e.preventDefault();
    };
    window.addEventListener("contextmenu", menu);
    window.addEventListener("mouseup", sideButtons);
    return () => {
      window.removeEventListener("keydown", shortcuts);
      window.removeEventListener("contextmenu", menu);
      window.removeEventListener("mouseup", sideButtons);
    };
  }, []);

  const title = tab?.place ? `${tabTitle(tab)} - FolderAI` : "FolderAI";
  useEffect(() => {
    document.title = title;
    getCurrentWindow().setTitle(title).catch(() => {});
  }, [title]);

  if (!tab) return null;
  const pc = onDrives(tab);
  const analysis = analyzing(tab);
  const { side, files, chat, preview, assistant, previewPane, name, location, modified, type, size, sidebar, compact } =
    layout.value;
  const status = settings.value?.statusBar !== false;
  return (
    <div
      class={`shell${sidebar ? "" : " wide"}${compact ? " compact" : ""}${status ? "" : " bare"}`}
      style={{
        "--side": `${side}px`, "--files": `${files}px`, "--chat": `${chat}px`, "--preview": `${preview}px`,
        "--name": `${name}px`, "--location": `${location}px`, "--modified": `${modified}px`,
        "--type": `${type}px`, "--size": `${size}px`,
      }}
    >
      <TabBar />
      <Toolbar tab={tab} />
      {sidebar && <Sidebar tab={tab} />}
      {panes.value ? (
        <SplitView ids={panes.value} />
      ) : (
        <main class={analysis ? "main split" : "main"}>
          {pc ? <Drives tab={tab} /> : <FileList key={`list-${tab.id}`} tab={tab} />}
          {analysis && <Analysis key={`analysis-${tab.id}`} tab={tab} />}
        </main>
      )}
      {previewPane && <PreviewPane key={`preview-${tab.id}`} tab={tab} />}
      {assistant && <Assistant key={`assistant-${tab.id}`} tab={tab} />}
      {status && <StatusBar tab={tab} />}
      {toast.value && <div class="toast" role="alert">{toast.value}</div>}
      <JobPanel />
      {!job.value && <UpdateNotice />}
      <Menu />
      <TagPrompt />
      {palette.value && <Palette key={`palette-${tab.id}`} tab={tab} />}
      <Dialogs />
    </div>
  );
}

function StatusBar({ tab }: { tab: Tab }) {
  const pc = onDrives(tab);
  const { search } = tab;
  const working = busy.value || interpreting.value === tab.id || search?.running;
  return (
    <footer class="status">
      <span class="fact">{t("itemCount", number(pc ? shownDrives().length : tab.total))}</span>
      {tab.selected.size > 0 && <span class="fact">{t("selectedCount", number(tab.selected.size))}</span>}
      <SelectedSize tab={tab} />
      {search?.truncated && <span class="fact">{t("searchTruncated", number(search.found))}</span>}
      {search && search.denied > 0 && <span class="fact muted">{t("searchDenied", number(search.denied))}</span>}
      {working && (
        <span class="fact busy" role="status">
          {t(busy.value ? "working" : interpreting.value === tab.id ? "interpreting" : "searching")}
        </span>
      )}
      <span class="grow" />
      {!pc && !analyzing(tab) && (
        <>
          <ViewButton tab={tab} view="details" />
          <ViewButton tab={tab} view="large" />
        </>
      )}
    </footer>
  );
}

/** At most this many selected rows are read to add up their sizes. */
const SIZE_LIMIT = 5000;

/** Like Explorer, the total size when only files are selected. */
function SelectedSize({ tab }: { tab: Tab }) {
  const [total, setTotal] = useState<number | null>(null);
  const { listing, selected } = tab;
  useEffect(() => {
    setTotal(null);
    if (listing === null || selected.size === 0 || selected.size > SIZE_LIMIT) return;
    let dropped = false;
    const timer = setTimeout(async () => {
      const runs: [number, number][] = [];
      for (const i of [...selected].sort((a, b) => a - b)) {
        const last = runs.at(-1);
        if (last && last[0] + last[1] === i) last[1]++;
        else runs.push([i, 1]);
      }
      try {
        const rows = (await Promise.all(runs.map(([at, n]) => api.listPage(listing, at, n, null)))).flat();
        let sum = 0;
        for (const row of rows) {
          if (row.folder || row.size.state !== "known") return;
          sum += row.size.bytes;
        }
        if (!dropped) setTotal(sum);
      } catch {
        // The listing was replaced, and the selection with it.
      }
    }, 100);
    return () => {
      dropped = true;
      clearTimeout(timer);
    };
  }, [listing, selected]);
  return total === null ? null : <span class="fact">{bytes(total)}</span>;
}

function ViewButton({ tab, view }: { tab: Tab; view: View }) {
  const label = t(`view_${view}`);
  return (
    <button
      class="view-button" aria-label={label} title={label} aria-pressed={tab.view === view}
      onClick={() => {
        activeId.value = tab.id;
        setView(view);
      }}
    >
      <Glyph name={view} />
    </button>
  );
}

function showTool(tool: Tool, on: boolean) {
  const hidden = layout.peek().hiddenTools.filter((x) => x !== tool);
  setLayout({ hiddenTools: on ? hidden : [...hidden, tool] });
}

function customize(e: MouseEvent) {
  if (e.target instanceof HTMLInputElement) return;
  e.preventDefault();
  const { hiddenTools } = layout.peek();
  const items: Item[] = toolChoices().map(({ tool, label }) => ({
    label, checked: !hiddenTools.includes(tool), run: () => showTool(tool, hiddenTools.includes(tool)),
  }));
  items.push({ label: t("resetToolbar"), run: () => setLayout({ hiddenTools: DEFAULTS.hiddenTools }), line: true });
  openAt(e.clientX, e.clientY, items);
}

function Toolbar({ tab }: { tab: Tab }) {
  const pc = onDrives(tab);
  const folder = inFolder(tab);
  const none = tab.selected.size === 0;
  const hidden = new Set(layout.value.hiddenTools);
  const icon = (id: Tool, glyph: GlyphName, label: string, keys: string, run: () => unknown, disabled = false) => (
    <button
      key={id} id={id} class="icon" aria-label={label} title={keys ? `${label} (${keys})` : label} disabled={disabled}
      onClick={() => void run()}
    >
      <Glyph name={glyph} />
    </button>
  );
  const toggle = (id: Tool, glyph: GlyphName, label: string, keys: string, on: boolean, run: () => unknown, disabled = false) => (
    <button
      key={id} id={id} class="icon command" aria-pressed={on} aria-label={label} title={`${label} (${keys})`} disabled={disabled}
      onClick={() => void run()}
    >
      <Glyph name={glyph} />
    </button>
  );
  const picker = (id: "sort" | "view", glyph: GlyphName, open: (anchor: HTMLElement) => void, disabled = false) => (
    <button
      key={id} id={id} class="icon picker" aria-label={t(id)} title={t(id)} aria-haspopup="menu" disabled={disabled}
      onClick={(e) => open(e.currentTarget)}
    >
      <Glyph name={glyph} />
      <Glyph name="down" />
    </button>
  );
  const groups: [Tool, JSX.Element][][] = [
    [["new-folder", icon("new-folder", "add", t("newFolder"), "Ctrl+Shift+N", () => createFolder(tab.id), !folder)]],
    [
      ["cut", icon("cut", "cut", t("cut"), "Ctrl+X", () => toClipboard(tab.id, "move"), none)],
      ["copy", icon("copy", "copy", t("copy"), "Ctrl+C", () => toClipboard(tab.id, "copy"), none)],
      ["paste", icon("paste", "paste", t("paste"), "Ctrl+V", () => paste(tab.id), !folder || !clipboard.value || busy.value)],
      ["rename", icon("rename", "rename", t("rename"), "F2", () => startRename(tab.id), tab.selected.size !== 1)],
      ["trash", icon("trash", "trash", t("trash"), "Delete", () => askTrash(tab.id), none || busy.value)],
    ],
    [
      ["sort", picker("sort", "sort", (anchor) => openSort(anchor, tab.id), pc)],
      ["view", picker("view", "details", openView)],
    ],
    [
      ["analyze", toggle("analyze", "pie", t("analyze"), "Ctrl+Shift+U", analyzing(tab), () => toggleAnalysis(tab.id), !folder)],
      ["toggle-preview", toggle("toggle-preview", "preview", t("previewPane"), "Alt+P", layout.value.previewPane, togglePreview)],
      ["toggle-assistant", toggle("toggle-assistant", "chat", t("assistant"), "Ctrl+I", layout.value.assistant, toggleAssistant)],
    ],
    [
      ["palette", icon("palette", "palette", t("palette"), "Ctrl+Shift+P", togglePalette)],
      ["settings", icon("settings", "settings", t("settings"), "", () => (dialog.value = { type: "settings" }))],
    ],
  ];
  const shown = groups.map((g) => g.filter(([tool]) => !hidden.has(tool)).map(([, el]) => el)).filter((g) => g.length);
  return (
    <header class="toolbar" onContextMenu={customize}>
      <div class="line">
        {!hidden.has("back") && icon("back", "back", t("back"), "Alt+←", () => goBack(tab.id), tab.back.length === 0)}
        {!hidden.has("forward") && icon("forward", "forward", t("forward"), "Alt+→", () => goForward(tab.id), tab.forward.length === 0)}
        {!hidden.has("up") && icon("up", "up", t("up"), "Alt+↑", () => goUp(tab.id), !tab.place || pc)}
        {!hidden.has("refresh") && icon("refresh", "refresh", t("refresh"), "F5", () => reload(tab.id, undefined, true))}
        <Address key={tab.id} tab={tab} />
        {shown.length > 0 && (
          <div class="commands" role="toolbar" aria-label={t("commands")}>
            {shown.flatMap((g, i) => (i ? [<span key={`divider-${i}`} class="divider" />, ...g] : g))}
          </div>
        )}
        <SearchBox key={`search-${tab.id}`} tab={tab} />
      </div>
      {tab.query && <SearchChips tab={tab} />}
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
        // The address may be edited again before the folder has opened.
        const again = () => address.peek() !== null && address.peek() !== edit;
        goToText(tab.id, edit.text).then(
          () => {
            if (again()) return;
            stop();
            document.getElementById("list")?.focus();
          },
          (err) => !again() && setError(errorText(asError(err).code)),
        );
      }}
    >
      <input
        id="address-input"
        ref={input}
        aria-label={t("address")}
        title={t("addressHint")}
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
  const last = tab.query ? tabTitle(tab) : null;
  const key = `${tab.path}|${tab.query}|${width}|${crumbs.map(placeName).join("|")}`;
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
        {last && <span class="crumb results"><Glyph name="right" /><span class="text">{last}</span></span>}
      </div>
      {!layout.value.hiddenTools.includes("favorite") && <button
        id="favorite" class="icon" disabled={pc} aria-pressed={starred}
        aria-label={t(starred ? "removeFavorite" : "addFavorite")} title={t(starred ? "removeFavorite" : "addFavorite")}
        onClick={() => void toggleFavorite(tab.path)}
      >
        <Glyph name={starred ? "unpin" : "pin"} />
      </button>}
    </nav>
  );
}

/** The mouse's back and forward buttons, as in Explorer. */
function sideButtons(e: MouseEvent) {
  const tab = active();
  if (!tab || (e.button !== 3 && e.button !== 4)) return;
  e.preventDefault();
  if (!dialog.peek()) void (e.button === 3 ? goBack(tab.id) : goForward(tab.id));
}

/** Windows Explorer's shortcuts. Text fields and dialogs keep their own. */
function shortcuts(e: KeyboardEvent) {
  const tab = active();
  if (!tab) return;
  const typing = e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement ||
    e.target instanceof HTMLSelectElement;
  const ctrl = e.ctrlKey || e.metaKey;
  // What Shift makes of a digit depends on the keyboard layout.
  const digit = e.shiftKey && /^Digit\d$/.test(e.code) ? e.code.slice(-1) : null;
  const key = digit ?? (e.key.length === 1 ? e.key.toLowerCase() : e.key);
  const combo = `${ctrl ? "C-" : ""}${e.altKey ? "A-" : ""}${e.shiftKey ? "S-" : ""}${key}`;
  const id = tab.id;
  const anywhere: Record<string, () => unknown> = {
    "C-t": () => newTab(),
    "C-S-t": () => reopenTab(),
    "C-n": () => newWindow(),
    "C-w": () => closeTab(id),
    ...Object.fromEntries(
      Array.from({ length: 9 }, (_, i) => [`C-${i + 1}`, () => {
        // As in browsers, 9 is always the last one.
        const tab = i === 8 ? tabs.peek().at(-1) : tabs.peek()[i];
        if (tab) activeId.value = tab.id;
      }]),
    ),
    "C-Tab": () => cycleTab(1),
    "C-S-Tab": () => cycleTab(-1),
    "C-l": () => editAddress(id),
    "A-d": () => editAddress(id),
    F4: () => editAddress(id),
    F5: () => reload(id, undefined, true),
    F11: toggleFullscreen,
    "C-r": () => reload(id, undefined, true),
    "A-ArrowLeft": () => goBack(id),
    "A-ArrowRight": () => goForward(id),
    "A-ArrowUp": () => goUp(id),
    "C-S-u": () => toggleAnalysis(id),
    "C-i": () => toggleAssistant(),
    "C-\\": toggleSplit,
    F6: switchPane,
    "A-p": togglePreview,
    "C-S-n": () => createFolder(id),
    ...Object.fromEntries(VIEWS.map((view, i) => [`C-S-${i + 1}`, () => setView(view)])),
    "C-f": focusSearch,
    "C-e": focusSearch,
    F3: focusSearch,
    "C-k": togglePalette,
    "C-p": togglePalette,
    "C-S-p": togglePalette,
    // WebView shortcuts that make no sense in a file manager.
    "C-g": () => {},
    F7: () => {},
  };
  const onFiles: Record<string, () => unknown> = {
    F2: () => startRename(id),
    Delete: () => askTrash(id),
    "C-d": () => askTrash(id),
    "C-S-c": () => copyPaths(id),
    "S-Delete": () => askTrash(id, undefined, true),
    "C-c": () => toClipboard(id, "copy"),
    "C-x": () => toClipboard(id, "move"),
    "C-v": () => paste(id),
    "C-a": () => selectAll(id),
    "A-Enter": () => showProperties(id),
    "S-F10": () => {
      const { left, bottom } = (document.querySelector("#list .row.cursor.selected") ?? document.getElementById("list")!)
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
