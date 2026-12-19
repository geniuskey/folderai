import { getCurrentWindow } from "@tauri-apps/api/window";
import type { JSX } from "preact";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import { appSlots } from "../appFavorites";
import type { Completion, Crumb, GitView, PathKey } from "../api";
import { bytes, number } from "../format";
import { branchText } from "../git";
import { errorText, t } from "../i18n";
import { DEFAULTS, layout, setLayout, TOOL_GROUP_NAMES, TOOL_GROUPS, VIEWS } from "../layout";
import type { Tool, View } from "../layout";
import {
  active, activeId, address, fail, openInCode, openTerminal, panes, showChanged, analyzing, askTrash, asError, busy, clipboard, closeTab, copyPaths, createFolder, cycleTab, dialog,
  driveName, editAddress, favorites, getTab, goBack, goForward, goToText, goUp, inFolder, job, navigate, newTab, newWindow, onAppFavorites, onDrives, paste, serverAddress, serverOf,
  listShares, openNetwork, placeName, reload, reopenTab, revealInTree, selectAll, settings, shellMenu, shownDrives, showProperties, startRename, subfolders, comparisons, comparisonId, selectTab, tabIds, guardWindow,
  tabTitle, THIS_PC, toast, toClipboard, toggleAnalysis, toggleAssistant, toggleFullscreen, travel, undo, openHelp,
  settingsPane, toggleSettings,
} from "../store";
import type { Stop, Tab } from "../store";
import { diagnosing, moreItems, newItems, palette, setView, toggleDetails, togglePalette, togglePreview } from "./commands";
import { FileList } from "./FileList";
import { DetailsPane, useSelectedSize } from "./Details";
import { dropOn, FileIcon, Glyph, PcArt, placeIcon, rowIcon } from "./Icon";
import type { GlyphName } from "./Icon";
import { JobPanel } from "./JobPanel";
import { dropDown, dropDownLater, Menu, openAt, openClipHistory, openSort, openView } from "./Menu";
import type { Item } from "./commands";
import { Analysis, AppFavorites, Assistant, Diagnosis, Dialogs, FileCompare, FileMerge, FolderResults, Palette, PreviewPane, SettingsPane } from "./lazy";
import { QuickLook } from "./QuickLook";
import { FileWorkflows } from "./FileWorkflows";
import { ImageConversion } from "./ImageConversion";
import { Drives, Sidebar } from "./Places";
import { focusSearch, interpreting, searchAllDrives, SearchBox, SearchChips } from "./SearchBox";
import { SplitView } from "./SplitView";
import { MemoPrompt, TagPrompt } from "./Tags";
import { TabBar } from "./Tabs";
import { followSplit, switchPane, toggleSplit } from "../split";
import { chooseFolders, compareContents, followCompare, toggleCompare } from "../folderCompare";
import { SpaceNotice, StartNotice } from "./StartNotice";
import { UpdateNotice } from "./Update";
import { shortcut } from "../os";
import { sameNetworkPath, smbLocation, typedServer } from "../network";
import { flyToPane } from "../motion";

export function Shell() {
  const tab = active();

  const comparison = comparisons.value.find(x => x.id === comparisonId.value);
  useEffect(guardWindow, []);
  useEffect(followSplit, []);
  useEffect(followCompare, []);

  useEffect(() => {
    // Monaco consumes tab shortcuts before they reach the window.
    const beforeEditor = (e: KeyboardEvent) => {
      if (!comparisonId.peek() || dialog.peek() || !(e.ctrlKey || e.metaKey) || e.altKey ||
          !/^(Tab|[tTnNwW1-9])$/.test(e.key)) return;
      shortcuts(e);
      if (e.defaultPrevented) e.stopPropagation();
    };
    window.addEventListener("keydown", beforeEditor, true);
    window.addEventListener("keydown", shortcuts);
    const menu = (e: Event) => {
      if (!(e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement)) e.preventDefault();
    };
    window.addEventListener("contextmenu", menu);
    window.addEventListener("mouseup", sideButtons);
    return () => {
      window.removeEventListener("keydown", beforeEditor, true);
      window.removeEventListener("keydown", shortcuts);
      window.removeEventListener("contextmenu", menu);
      window.removeEventListener("mouseup", sideButtons);
    };
  }, []);

  const appTitle = import.meta.env.DEV ? "FolderAI Dev" : "FolderAI";
  const title = comparison ? `${comparison.files.map(f => f.name).join(" ↔ ")} - ${appTitle}` : tab?.place ? `${tabTitle(tab)} - ${appTitle}` : appTitle;
  useEffect(() => {
    document.title = title;
    getCurrentWindow().setTitle(title).catch(() => {});
  }, [title]);

  // The selected item flies over to the preview or details pane as it opens, but not as a tab that has it is shown.
  const paneOpen = !!tab && !onAppFavorites(tab) && (layout.value.previewPane || layout.value.detailsPane);
  const hadPane = useRef({ id: tab?.id, open: paneOpen });
  useLayoutEffect(() => {
    const was = hadPane.current;
    hadPane.current = { id: tab?.id, open: paneOpen };
    if (!tab || !paneOpen || was.open || was.id !== tab.id) return;
    const one = tab.selected.size === 1 ? [...tab.selected][0] : null;
    flyToPane(one === null ? null : document.getElementById(`row-${one}`));
  }, [tab?.id, paneOpen]);

  if (!tab) return null;
  const pc = onDrives(tab);
  const launcher = onAppFavorites(tab);
  const analysis = analyzing(tab);
  const {
    side, files, aside, assistant, previewPane, detailsPane, sidebar, compact,
  } = layout.value;
  const status = !launcher && settings.value?.statusBar !== false;
  return (
    <div
      class={`shell${sidebar ? "" : " wide"}${compact ? " compact" : ""}${status ? "" : " bare"}`}
      style={{
        "--side": `${side}px`, "--files": `${files}px`, "--aside": `${aside}px`,
      }}
    >
      <TabBar />
      {comparisons.value.map(x => x.folders
        ? <section class="comparison file-comparison folder-results" key={x.id}
          role="tabpanel" aria-label={t("compareResults")} hidden={x !== comparison}>
          <FolderResults tab={x} />
        </section>
        : <section class="comparison file-comparison" key={x.id}
          role="tabpanel" aria-label={t(x.merge ? "mergeFiles" : "compareFiles")} hidden={x !== comparison}>
          {x.merge ? <FileMerge tab={x} /> : <FileCompare tab={x} />}
        </section>)}
      {!comparison && <>
        <Toolbar tab={tab} />
        {sidebar && <Sidebar tab={tab} />}
        {panes.value ? (
          <SplitView ids={panes.value} />
        ) : (
          <main class={analysis ? "main split" : "main"}>
            {launcher ? <AppFavorites key={`apps-${tab.id}`} /> : pc ? <Drives tab={tab} />
              : <FileList key={`list-${tab.id}`} tab={tab} />}
            {analysis && <Analysis key={`analysis-${tab.id}`} tab={tab} />}
          </main>
        )}
        {!launcher && previewPane && <PreviewPane key={`preview-${tab.id}`} tab={tab} />}
        {!launcher && !previewPane && detailsPane && <DetailsPane key={`details-${tab.id}`} tab={tab} />}
        {!launcher && assistant && <Assistant key={`assistant-${tab.id}`} tab={tab} />}
        {settingsPane.value && <SettingsPane key={settingsPane.value.n} page={settingsPane.value.page} />}
        {status && <StatusBar tab={tab} />}
      </>}
      {toast.value && <div class="toast" role="alert">{toast.value}</div>}
      <JobPanel />
      {!job.value && <UpdateNotice />}
      {!job.value && <StartNotice />}
      {!job.value && <SpaceNotice />}
      <QuickLook />
      <FileWorkflows />
      <ImageConversion />
      <Menu />
      <TagPrompt />
      <MemoPrompt />
      {palette.value && <Palette key={`palette-${tab.id}`} tab={tab} />}
      {diagnosing.value && <Diagnosis />}
      {dialog.value && <Dialogs />}
    </div>
  );
}

function StatusBar({ tab }: { tab: Tab }) {
  const pc = onDrives(tab);
  const { search } = tab;
  const working = busy.value || interpreting.value.has(tab.id) || search?.running;
  return (
    <footer class="status">
      <span class="fact">{t("itemCount", number(pc ? shownDrives().length : tab.total))}</span>
      {tab.selected.size > 0 && <span class="fact">{t("selectedCount", number(tab.selected.size))}</span>}
      <SelectedSize tab={tab} />
      {search?.truncated && <span class="fact">{t("searchTruncated", number(search.found))}</span>}
      {search && search.denied > 0 && <span class="fact muted">{t("searchDenied", number(search.denied))}</span>}
      {working && (
        <span class="fact busy" role="status">
          {t(busy.value ? "working" : interpreting.value.has(tab.id) ? "interpreting" : "searching")}
        </span>
      )}
      <span class="grow" />
      {tab.git && <GitBranch tab={tab} git={tab.git} />}
      {!pc && !analyzing(tab) && (
        <>
          <ViewButton tab={tab} view="details" />
          <ViewButton tab={tab} view="large" />
        </>
      )}
    </footer>
  );
}

/** The branch of the working tree that the folder is in, and what can be done there. */
function GitBranch({ tab, git }: { tab: Tab; git: GitView }) {
  const [ahead, behind] = git.aheadBehind ?? [0, 0];
  const title = [
    t("gitBranch", git.head), ...(ahead || behind ? [t("gitAheadBehind", ahead, behind)] : []), ...(git.partial ? [t("gitPartial")] : []),
  ].join("\n");
  const items = (): Item[] => [
    { label: t("copyBranch"), icon: "copy", run: () => navigator.clipboard.writeText(git.head).catch(fail) },
    { label: t("openTerminal"), icon: "terminal", run: () => openTerminal(tab.id, git.root), line: true },
    ...(git.code ? [{ label: t("openInCode"), icon: "launch" as const, run: () => openInCode(git.root) }] : []),
    ...(git.partial ? [] : [{ label: t("showChanged"), icon: "search" as const, run: () => showChanged(tab.id), line: true }]),
  ];
  return (
    <button class="git-branch" title={title} onClick={(e) => dropDown(e.currentTarget, items())}>
      <span class="mark" aria-hidden="true">⎇</span>
      {branchText(git)}
    </button>
  );
}

/** Like Explorer, the total size when only files are selected. */
function SelectedSize({ tab }: { tab: Tab }) {
  const total = useSelectedSize(tab);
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

function customize(e: MouseEvent) {
  if (e.target instanceof HTMLInputElement) return;
  e.preventDefault();
  const { hiddenToolGroups, twoLineToolbar } = layout.peek();
  const items: Item[] = TOOL_GROUP_NAMES.map((group) => ({
    label: t(group), checked: !hiddenToolGroups.includes(group),
    run: () => {
      const hidden = layout.peek().hiddenToolGroups;
      setLayout({ hiddenToolGroups: hidden.includes(group) ? hidden.filter((x) => x !== group) : [...hidden, group] });
    },
  }));
  items.push(
    { label: t("twoLineToolbar"), checked: twoLineToolbar, run: () => setLayout({ twoLineToolbar: !twoLineToolbar }), line: true },
    { label: t("resetToolbar"), run: () => setLayout({ hiddenToolGroups: DEFAULTS.hiddenToolGroups }), line: true },
  );
  openAt(e.clientX, e.clientY, items);
}

const searchSlot = (el: HTMLElement | null) => void (appSlots.search.value = el);
const commandSlot = (el: HTMLElement | null) => void (appSlots.commands.value = el);

function Toolbar({ tab }: { tab: Tab }) {
  const pc = onDrives(tab);
  const launcher = onAppFavorites(tab);
  const folder = inFolder(tab);
  const none = tab.selected.size === 0 || serverOf(tab) !== null;
  const hidden = new Set<Tool>(layout.value.hiddenToolGroups.flatMap((group) => TOOL_GROUPS[group]));
  const two = layout.value.twoLineToolbar;
  // With a line of their own, the commands that open menus or panes are named, as in Explorer.
  const named = (text: string) => two && <span class="label">{text}</span>;
  const icon = (id: Tool, glyph: GlyphName, label: string, keys: string, run: () => unknown, disabled = false, showName = false) => (
    <button
      key={id} id={id} class="icon" aria-label={label} title={keys ? `${label} (${shortcut(keys)})` : label} disabled={disabled}
      onClick={() => void run()}
    >
      <Glyph name={glyph} />
      {showName && named(label)}
    </button>
  );
  const toggle = (id: Tool, glyph: GlyphName, label: string, keys: string, on: boolean, run: () => unknown, disabled = false) => (
    <button
      key={id} id={id} class="icon command" aria-pressed={on} aria-label={label} title={keys ? `${label} (${shortcut(keys)})` : label} disabled={disabled}
      onClick={() => void run()}
    >
      <Glyph name={glyph} />
      {named(label)}
    </button>
  );
  const picker = (id: Tool, glyph: GlyphName, label: string, open: (anchor: HTMLElement) => void, disabled = false) => (
    <button
      key={id} id={id} class="icon picker" aria-label={label} title={label} aria-haspopup="menu" disabled={disabled}
      onClick={(e) => open(e.currentTarget)}
    >
      <Glyph name={glyph} />
      {named(label)}
      <Glyph name="down" />
    </button>
  );
  const groups: [Tool, JSX.Element][][] = [
    [["new-folder", picker("new-folder", "add", t("newMenu"), (anchor) => dropDown(anchor, newItems(tab.id)), !folder)]],
    [
      ["cut", icon("cut", "cut", t("cut"), "Ctrl+X", () => toClipboard(tab.id, "move"), none)],
      ["copy", icon("copy", "copy", t("copy"), "Ctrl+C", () => toClipboard(tab.id, "copy"), none)],
      ["paste", icon("paste", "paste", t("paste"), "Ctrl+V", () => paste(tab.id), !folder || !clipboard.value || busy.value)],
      ["rename", icon("rename", "rename", t("rename"), "F2", () => startRename(tab.id), none)],
      ["trash", icon("trash", "trash", t("trash"), "Delete", () => askTrash(tab.id), none || busy.value)],
    ],
    [
      ["compare-folders", icon("compare-folders", "folder", t("compareFolders"), "", () => chooseFolders(tab), busy.value, true)],
      ["compare-contents", icon("compare-contents", "compare", t("compareContents"), "Ctrl+Shift+D", () => compareContents(tab), busy.value, true)],
    ],
    [
      ["sort", picker("sort", "sort", t("sort"), (anchor) => openSort(anchor, tab.id), pc)],
      ["view", picker("view", "details", t("view"), openView)],
      [
        "more",
        <button
          key="more" id="more" class="icon" aria-label={t("seeMore")} title={t("seeMore")} aria-haspopup="menu"
          onClick={(e) => dropDown(e.currentTarget, moreItems(tab.id))}
        >
          <Glyph name="more" />
        </button>,
      ],
    ],
    [
      ["analyze", toggle("analyze", "pie", t("analyze"), "Ctrl+Shift+U", analyzing(tab), () => toggleAnalysis(tab.id), !folder)],
      [
        "toggle-preview",
        toggle("toggle-preview", "preview", t("previewPane"), "Alt+P", layout.value.previewPane || layout.value.detailsPane, togglePreview),
      ],
      ["toggle-explorer", toggle("toggle-explorer", "splitView", t("splitView"), "Ctrl+\\", layout.value.explorerPane, toggleSplit)],
      ["toggle-assistant", toggle("toggle-assistant", "chat", t("assistant"), "Ctrl+I", layout.value.assistant, toggleAssistant)],
      ["settings", toggle("settings", "settings", t("settings"), "", settingsPane.value !== null, toggleSettings)],
    ],
    [["palette", icon("palette", "palette", t("palette"), "Ctrl+Shift+P", togglePalette)]],
  ];
  // The panes and the app's own commands go to the right end of their own line.
  const RIGHT = 4;
  const shown = groups
    .map((g, i) => ({ right: i >= RIGHT, panes: i === RIGHT, tools: g.filter(([tool]) => !hidden.has(tool)).map(([, el]) => el) }))
    .filter((g) => g.tools.length);
  const commands = shown.length > 0 && (
    <div class="commands" role="toolbar" aria-label={t("commands")}>
      {shown.flatMap((g, i) => {
        // The panes take turns, so they are shown as one control with a part for each.
        const tools = g.panes && g.tools.length > 1 ? [<span key="panes" class="segmented">{g.tools}</span>] : g.tools;
        if (!i) return tools;
        const apart = two && g.right && !shown[i - 1].right;
        return [<span key={`divider-${i}`} class={apart ? "spacer" : "divider"} />, ...tools];
      })}
    </div>
  );
  if (launcher) {
    const settings = !hidden.has("settings") && toggle("settings", "settings", t("settings"), "", settingsPane.value !== null, toggleSettings);
    // The app favorites put their own commands in the slot.
    const appCommands = (
      <div class="commands" role="toolbar" aria-label={t("commands")}>
        <span class="app-slot" ref={commandSlot} />
        {settings && <span class="spacer" />}
        {settings}
      </div>
    );
    return (
      <header class={two ? "toolbar two" : "toolbar"}>
        <div class="line">
          <span class="travel" onContextMenu={(e) => showHistory(e, tab)}>
            {icon("back", "back", t("back"), "Alt+←", () => goBack(tab.id), tab.back.length === 0)}
            {icon("forward", "forward", t("forward"), "Alt+→", () => goForward(tab.id), tab.forward.length === 0)}
          </span>
          <span class="app-address text"><Glyph name="tiles" />{t("appFavorites")}</span>
          {!two && appCommands}
          <span class="app-slot" ref={searchSlot} />
        </div>
        {two && <div class="line">{appCommands}</div>}
      </header>
    );
  }
  return (
    <header class={two ? "toolbar two" : "toolbar"} onContextMenu={customize}>
      <div class="line">
        <span class="travel" onContextMenu={(e) => showHistory(e, tab)}>
          {!hidden.has("back") && icon("back", "back", t("back"), "Alt+←", () => goBack(tab.id), tab.back.length === 0)}
          {!hidden.has("forward") && icon("forward", "forward", t("forward"), "Alt+→", () => goForward(tab.id), tab.forward.length === 0)}
        </span>
        {!hidden.has("up") && icon("up", "up", t("up"), "Alt+↑", () => goUp(tab.id), !tab.place || pc)}
        {!hidden.has("refresh") && icon("refresh", "refresh", t("refresh"), "F5", () => reload(tab.id, undefined, true))}
        <Address key={tab.id} tab={tab} />
        {!two && commands}
        <SearchBox key={`search-${tab.id}`} tab={tab} />
      </div>
      {two && commands && <div class="line">{commands}</div>}
      {tab.query && serverOf(tab) === null && <SearchChips tab={tab} />}
    </header>
  );
}

const TYPED = "typedPaths";
const MAX_TYPED = 25;

/** Addresses that were typed and opened, latest first, as Explorer keeps them. */
function typedPaths(): string[] {
  try {
    const saved: unknown = JSON.parse(localStorage.getItem(TYPED) ?? "[]");
    return Array.isArray(saved) ? saved.filter((x): x is string => typeof x === "string") : [];
  } catch {
    return [];
  }
}

function rememberTyped(text: string) {
  const typed = text.trim();
  if (!typed) return;
  const rest = typedPaths().filter((x) => x.toLowerCase() !== typed.toLowerCase());
  try {
    localStorage.setItem(TYPED, JSON.stringify([typed, ...rest].slice(0, MAX_TYPED)));
  } catch {
    // It is just not suggested again.
  }
}

type Suggestion = { text: string; folder: boolean; typed: boolean };

/** Typed addresses first, then what the folder being typed holds. */
function suggest(text: string, found: Completion[]): Suggestion[] {
  const lower = text.toLowerCase();
  const typed = typedPaths().filter((x) => x.toLowerCase().startsWith(lower) && x.toLowerCase() !== lower).slice(0, 5);
  const seen = new Set([lower, ...typed.map((x) => x.toLowerCase())]);
  return [
    ...typed.map((x) => ({ text: x, folder: true, typed: true })),
    ...found.filter((c) => !seen.has(c.text.toLowerCase())).map((c) => ({ text: c.text, folder: c.folder, typed: false })),
  ];
}

/** The longest start all of them share, ignoring case as Windows does. */
function commonStart(texts: string[]): string {
  const first = texts[0];
  let end = first.length;
  for (const x of texts) {
    let i = 0;
    while (i < end && i < x.length && x[i].toLowerCase() === first[i].toLowerCase()) i++;
    end = i;
  }
  const code = first.charCodeAt(end - 1);
  if (code >= 0xd800 && code <= 0xdbff) end--;
  return first.slice(0, end);
}

/** How long typing pauses before the address is completed. */
const COMPLETE_DELAY = 120;

function Address({ tab }: { tab: Tab }) {
  const [error, setError] = useState("");
  const [suggestions, setSuggestions] = useState<Suggestion[]>([]);
  const [pick, setPick] = useState(-1);
  const input = useRef<HTMLInputElement>(null);
  /** What was typed, while the arrow keys show suggestions in its place. */
  const typed = useRef<string | null>(null);
  /** Nothing is suggested before the user types. */
  const changed = useRef(false);
  /** The text the suggestions shown were found for. */
  const shownFor = useRef<string | null>(null);
  const edit = address.value?.tab === tab.id ? address.value : null;
  const editing = edit !== null;
  const text = edit?.text ?? "";
  const stop = () => {
    if (address.peek()?.tab === tab.id) address.value = null;
  };
  const setText = (value: string) => (address.value = { tab: tab.id, text: value });
  const hide = () => {
    setSuggestions([]);
    setPick(-1);
    typed.current = null;
    shownFor.current = null;
  };
  const show = (value: string, found: Suggestion[], at = -1) => {
    setSuggestions(found);
    setPick(at);
    shownFor.current = value;
  };
  const load = (value: string) => api.completePath(value, tab.path || null).then((found) => suggest(value, found));
  /** Whether the address still reads `value`, so what was found for it applies. */
  const still = (value: string) => {
    const now = address.peek();
    return now?.tab === tab.id && now.text === value;
  };
  /** Takes the suggestion, and goes on into it if it is a folder. */
  const accept = (chosen: Suggestion) => {
    const sep = chosen.text.includes("/") && !chosen.text.includes("\\") ? "/" : "\\";
    const into = chosen.folder && !chosen.typed && !/[\\/]$/.test(chosen.text);
    hide();
    changed.current = true;
    setText(into ? `${chosen.text}${sep}` : chosen.text);
  };
  /** As a shell does: the only match, else what all matches share, else the list to choose from. */
  const complete = (value: string, found: Suggestion[]) => {
    if (found.length === 0) return;
    if (found.length === 1) return accept(found[0]);
    const common = commonStart(found.map((x) => x.text));
    if (common.length > value.length) {
      changed.current = true;
      typed.current = null;
      show(common, found.filter((x) => x.text.toLowerCase() !== common.toLowerCase()));
      setText(common);
      return;
    }
    typed.current = value;
    show(value, found, 0);
    setText(found[0].text);
  };

  useLayoutEffect(() => {
    setError("");
    hide();
    changed.current = false;
    if (!editing) return;
    input.current?.focus();
    input.current?.select();
  }, [editing]);

  useEffect(() => {
    if (!editing || !changed.current || typed.current !== null || shownFor.current === text) return;
    if (!text.trim()) return hide();
    let dropped = false;
    const timer = setTimeout(() => {
      load(text).then(
        (found) => !dropped && show(text, found),
        () => !dropped && hide(),
      );
    }, COMPLETE_DELAY);
    return () => {
      dropped = true;
      clearTimeout(timer);
    };
  }, [editing, text]);

  const go = (to: string) => {
    setError("");
    hide();
    // The address may be edited again before the folder has opened.
    const now = address.peek();
    const again = () => address.peek() !== null && address.peek() !== now;
    goToText(tab.id, to).then(
      (accepted) => {
        if (!accepted) return;
        rememberTyped(to);
        if (again()) return;
        stop();
        document.getElementById("list")?.focus();
      },
      // Dismissing the system's sign-in window is no error.
      (err) => !again() && asError(err).code !== "cancelled" && setError(errorText(asError(err).code)),
    );
  };

  if (!edit) return <Crumbs tab={tab} />;
  const open = suggestions.length > 0;
  return (
    <form
      class="address editing"
      onSubmit={(e) => {
        e.preventDefault();
        go(edit.text);
      }}
    >
      <input
        id="address-input"
        ref={input}
        role="combobox"
        aria-label={t("address")}
        aria-autocomplete="list"
        aria-expanded={open}
        aria-controls="address-suggestions"
        aria-activedescendant={pick >= 0 ? `suggestion-${pick}` : undefined}
        title={t("addressHint")}
        aria-invalid={error !== ""}
        value={edit.text}
        spellcheck={false}
        onInput={(e) => {
          changed.current = true;
          typed.current = null;
          setText(e.currentTarget.value);
        }}
        onBlur={stop}
        onKeyDown={(e) => {
          if ((e.key === "ArrowDown" || e.key === "ArrowUp") && open) {
            e.preventDefault();
            const next = Math.max(-1, Math.min(suggestions.length - 1, pick + (e.key === "ArrowDown" ? 1 : -1)));
            typed.current ??= text;
            setPick(next);
            setText(next < 0 ? typed.current : suggestions[next].text);
            return;
          }
          if (e.key === "ArrowDown" && !open && text.trim()) {
            e.preventDefault();
            const value = text;
            load(value).then((found) => still(value) && show(value, found), () => {});
            return;
          }
          if (e.key === "Tab" && !e.shiftKey && !e.ctrlKey && !e.altKey && text.trim()) {
            e.preventDefault();
            if (open && pick >= 0) return accept(suggestions[pick]);
            const value = text;
            if (open && shownFor.current === value) return complete(value, suggestions);
            load(value).then((found) => still(value) && complete(value, found), () => {});
            return;
          }
          if (e.key !== "Escape") return;
          e.preventDefault();
          if (open) return hide();
          stop();
          document.getElementById("list")?.focus();
        }}
      />
      {open && (
        <ul id="address-suggestions" class="suggestions" role="listbox" aria-label={t("suggestions")}>
          {suggestions.map((x, i) => (
            <li
              key={`${x.typed}:${x.text}`} id={`suggestion-${i}`} role="option" aria-selected={i === pick}
              // Keeps the focus in the address, which would otherwise close.
              onMouseDown={(e) => {
                e.preventDefault();
                setText(x.text);
                go(x.text);
              }}
            >
              {x.typed ? (
                <Glyph name="history" />
              ) : (
                <FileIcon icon={x.folder ? { kind: "folder" } : { kind: "file", value: /\.([^.\\/]+)$/.exec(x.text)?.[1]?.toLowerCase() ?? "" }} />
              )}
              <span class="text">{x.text}</span>
            </li>
          ))}
        </ul>
      )}
      {error && <span class="address-error" role="alert">{error}</span>}
    </form>
  );
}

/** The address as buttons. Locations that do not fit move into a menu. */
function Crumbs({ tab }: { tab: Tab }) {
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const [fit, setFit] = useState({ key: "", hidden: 0 });
  const server = serverOf(tab);
  const smb = smbLocation(tab.path);
  const host = server ?? smb?.host;
  const address = host ? serverAddress(host) : null;
  const root: Crumb = { name: address ?? "", path: address ?? THIS_PC, known: null };
  // Windows treats the whole UNC share as the root. Give its server a button of its own.
  const crumbs = tab.place ? [root, ...tab.place.crumbs.map((c, i) =>
    i === 0 && smb?.names[0] ? { ...c, name: smb.names[0] } : c)] : [];
  const visit = (c: Crumb) => c.path === address ? openNetwork(tab.id, c.path) : navigate(tab.id, c.path);
  const last = tab.query && !server ? tabTitle(tab) : null;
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
      title={server ? serverAddress(server) : tab.place?.display ?? ""}
      onClick={(e) => (e.target === e.currentTarget || e.target === box.current) && editAddress(tab.id)}
    >
      <span class="where" aria-hidden="true">{host ? <Glyph name="network" /> : <PcArt />}</span>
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
                    label: placeName(c), run: () => visit(c),
                  })),
                )
              }
            >
              <Glyph name="more" />
            </button>
          </span>
        )}
        {crumbs.slice(hidden).map((c, i) => (
          <span key={c.path} class="crumb">
            <Chevron id={tab.id} parent={crumbs[hidden + i - 1] ?? null} current={c.path} />
            <button {...(c.path === address ? {} : dropOn(c.path, placeName(c)))} onClick={() => void visit(c)}>{placeName(c)}</button>
          </span>
        ))}
        {last && <span class="crumb results"><Glyph name="right" /><span class="text">{last}</span></span>}
        {!last && crumbs.length > 0 && (
          <span class="crumb">
            <Chevron id={tab.id} parent={crumbs.at(-1)!} current={null} />
          </span>
        )}
      </div>
    </nav>
  );
}

/** At most this many folders are listed under a part of the address. */
const MAX_BRANCHES = 500;

/** Lists what is in a part of the address, or the main places before the first part. */
function Chevron({ id, parent, current }: { id: number; parent: Crumb | null; current: PathKey | null }) {
  const label = parent ? t("foldersIn", placeName(parent)) : t("places");
  return (
    <button
      class="chevron" tabIndex={-1} aria-label={label} title={label} aria-haspopup="menu" aria-expanded="false"
      onClick={(e) => void dropDownLater(e.currentTarget, () => branches(id, parent, current))}
    >
      <Glyph name="right" />
    </button>
  );
}

async function branches(id: number, parent: Crumb | null, current: PathKey | null): Promise<Item[]> {
  const at = (path: PathKey) => ({ main: path === current, run: () => navigate(id, path) });
  if (!parent) {
    return [
      { label: t("thisPc"), file: { kind: "pc", folder: true }, ...at(THIS_PC) },
      ...favorites.peek().map((f): Item => ({ label: placeName(f), file: placeIcon(f), ...at(f.path), line: false })),
    ];
  }
  if (parent.path === THIS_PC) {
    return shownDrives().map((d): Item => ({
      label: driveName(d), file: placeIcon({ path: d.path, known: null, parent: null }), ...at(d.path),
    }));
  }
  const host = typedServer(parent.path);
  if (host) {
    const tab = getTab(id);
    const found = tab && serverOf(tab) === host && tab.shares ? { list: tab.shares } : await listShares(host);
    if (!("list" in found) || !found.list.length) return [{ label: t("noShares"), disabled: true }];
    return found.list.slice(0, MAX_BRANCHES).map(({ name, address }): Item => ({
      label: name, file: { kind: "folder" }, main: !!current && sameNetworkPath(current, address),
      run: () => openNetwork(id, address),
    }));
  }
  const folders = await subfolders(parent.path);
  if (!folders.length) return [{ label: t("noFolders"), disabled: true, run: () => {} }];
  return folders.slice(0, MAX_BRANCHES).map((f): Item => ({ label: f.name, file: rowIcon(f), ...at(f.path) }));
}

/** At most this many places are listed each way. */
const MAX_TRAVEL = 12;

/** Explorer's recent locations: those ahead above, this one, then those behind. */
async function showHistory(e: MouseEvent, tab: Tab) {
  e.preventDefault();
  e.stopPropagation();
  const { clientX: x, clientY: y } = e;
  const back = tab.back.slice(-MAX_TRAVEL).reverse();
  const ahead = tab.forward.slice(0, MAX_TRAVEL);
  if (!back.length && !ahead.length) return;
  const stops: Stop[] = [...ahead.toReversed(), { path: tab.path, query: tab.query }, ...back];
  const paths = [...new Set(stops.map((x) => x.path).filter((p) => p !== THIS_PC))];
  const places = new Map((await api.places(paths).catch(() => [])).map((p) => [p.path, p]));
  if (getTab(tab.id) === undefined) return;
  openAt(x, y, stops.map(({ path, query }, i): Item => {
    const place = places.get(path);
    const name = path === THIS_PC ? t("thisPc") : place ? placeName(place) : path;
    const server = serverOf({ path, query });
    const step = ahead.length - i;
    return {
      label: server !== null ? serverAddress(server) : query ? t("resultsIn", query, name) : name, checked: step === 0,
      file: path === THIS_PC ? { kind: "pc", folder: true } : place ? placeIcon(place) : { kind: "folder" },
      run: () => travel(tab.id, step),
    };
  }));
}

/** The mouse's back and forward buttons, as in Explorer. */
function sideButtons(e: MouseEvent) {
  const tab = active();
  if (!tab || (e.button !== 3 && e.button !== 4)) return;
  e.preventDefault();
  if (!dialog.peek() && !comparisonId.peek()) void (e.button === 3 ? goBack(tab.id) : goForward(tab.id));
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
  const tabKeys: Record<string, () => unknown> = {
    "C-t": () => newTab(),
    "C-S-t": () => reopenTab(),
    "C-n": () => newWindow(),
    "C-w": () => closeTab(comparisonId.peek() ?? id),
    ...Object.fromEntries(
      Array.from({ length: 9 }, (_, i) => [`C-${i + 1}`, () => {
        // As in browsers, 9 is always the last one.
        const target = tabIds().at(i === 8 ? -1 : i);
        if (target !== undefined) selectTab(target);
      }]),
    ),
    "C-Tab": () => cycleTab(1),
    "C-S-Tab": () => cycleTab(-1),
    F11: toggleFullscreen,
  };
  const anywhere: Record<string, () => unknown> = {
    ...tabKeys,
    "C-l": () => editAddress(id),
    "A-d": () => editAddress(id),
    F4: () => editAddress(id),
    F5: () => reload(id, undefined, true),
    F1: openHelp,
    "C-r": () => reload(id, undefined, true),
    "A-ArrowLeft": () => goBack(id),
    "A-ArrowRight": () => goForward(id),
    "A-ArrowUp": () => goUp(id),
    "C-S-u": () => toggleAnalysis(id),
    "C-i": () => toggleAssistant(),
    "C-\\": toggleSplit,
    // Shift makes the key "|" on most layouts.
    "C-S-|": toggleCompare,
    "C-S-\\": toggleCompare,
    F6: switchPane,
    "A-p": togglePreview,
    "A-S-p": toggleDetails,
    "C-S-e": revealInTree,
    "C-S-n": () => createFolder(id),
    ...Object.fromEntries(VIEWS.map((view, i) => [`C-S-${i + 1}`, () => setView(view)])),
    "C-f": () => {
      const scope = document.querySelector(".quick-look") ?? (e.target as HTMLElement).closest?.(".preview-pane");
      const find = scope?.querySelector<HTMLButtonElement>(".view-find");
      if (find) find.click();
      else focusSearch();
    },
    "C-S-f": () => searchAllDrives(id, tab.path === THIS_PC ? undefined : tab.query).catch(fail),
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
    "C-S-d": () => compareContents(tab),
    Delete: () => askTrash(id),
    "C-d": () => askTrash(id),
    "C-S-c": () => copyPaths(id),
    "S-Delete": () => askTrash(id, undefined, true),
    "C-c": () => toClipboard(id, "copy"),
    "C-x": () => toClipboard(id, "move"),
    "C-v": () => paste(id),
    "C-S-v": () => inFolder(tab) && openClipHistory(id),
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
  const filesFocused = !onAppFavorites(tab) && !typing && (target === document.body || target.closest?.(".list") !== null);
  const run = comparisonId.peek() ? tabKeys[combo] : anywhere[combo] ?? (filesFocused ? onFiles[combo] : undefined);
  if (!run || (dialog.peek() && combo !== "F1" && combo !== "F5" && combo !== "C-r")) return;
  e.preventDefault();
  if (!dialog.peek() || combo === "F1") void run();
}
