import { useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { t } from "../i18n";
import type { Key } from "../i18n";
import { layout } from "../layout";
import {
  activeId, analyzing, askBatchRename, askTrash, busy, canReopenTab, closedTabs, cancelScan, clipboard, clearSelection, closeOtherTabs, compress, closeTab, copyPath,
  copyPaths, createFolder, createTextFile, dialog, driveName, drives, duplicateTab, editAddress, fail, favorites, goBack, goForward, goToText, goUp,
  history, inFolder, newTypeName, invertSelection, mapDrive, askNetworkLocation, pinCloud, navigate, newTab, newTypes, newWindow, onDrives, openAssistant, openHelp, openInFileManager, openTerminal, paste, showInFileManager,
  pasteShortcut, placeName, reload, reopenTab, revealInTree, runAsAdmin, search, selectAll, settings, setWallpaper, shortcutsHere, shownDrives,
  showProperties, startRename, startScan, tabs, tabTitle, tabToNewWindow, THIS_PC, toClipboard, toggleAnalysis, toggleAssistant, toggleFavorite,
  toggleFullscreen, undo, createNew, showChanged, clearChat, compactChat, openSettings, openRules,
} from "../store";
import type { SettingsPage, Tab } from "../store";
import { closePalette as close, groupItems, newItems, openDiagnosis, palette, sortItems, viewItems } from "./commands";
import type { Item } from "./commands";
import { find, inAll, looksLikePath, recentFirst, remember } from "./find";
import type { Found } from "./find";
import { FileIcon, Glyph, placeIcon } from "./Icon";
import type { GlyphName, Icon } from "./Icon";
import { driveOf } from "../diagnose";
import { openQuickLook } from "./QuickLook";
import { copyGitPaths, openGitDiff, openResumeCopy } from "./FileWorkflows";
import { findSimilar } from "./Space";
import { focusSearch, searchAllDrives, smartSearch } from "./SearchBox";
import { promptMemo, promptNewTag, showMemos, showTag, tagList, toggleTag } from "../tags";
import { openClipHistory, openWithAt } from "./Menu";
import { switchPane } from "../split";
import { comparing, panes } from "../store";
import { askSync, chooseFolders, chooseMerge, compareContents, toggleCompare } from "../folderCompare";
import { shortcut } from "../os";
import { fileManager, MAC, WINDOWS } from "../os";

type Entry = Item & Found & {
  /** Windows' own icon, instead of a glyph. */
  file?: Icon;
  /** What kind of place it is. Only commands have none, and are remembered. */
  kind?: string;
};

const PAGE = 8;
const KEY = "commands";
/** Text editing keeps these keys. All others with Ctrl would reach WebView. */
const EDITING = /^([acvxyz]|Arrow.+|Backspace|Delete|Home|End)$/i;

function used(): string[] {
  try {
    const saved: unknown = JSON.parse(localStorage.getItem(KEY) ?? "[]");
    return Array.isArray(saved) ? saved : [];
  } catch {
    return [];
  }
}

function keep(id: string) {
  try {
    localStorage.setItem(KEY, JSON.stringify(remember(used(), id)));
  } catch {
    // It is just not listed first.
  }
}

function commands(tab: Tab): Entry[] {
  const { id, place, scan, selected } = tab;
  const pc = onDrives(tab);
  const folder = inFolder(tab);
  const none = selected.size === 0;
  const index = tabs.peek().findIndex((x) => x.id === id);
  const last = tabs.peek().length - 1;
  const starred = favorites.peek().some((f) => f.path === tab.path);
  const star = starred ? "removeFavorite" : "addFavorite";
  const { undo: before, redo: after } = history.peek();
  // On This PC, or off the fixed drives, the first fixed drive: usually Windows'.
  const syncable = (comparing.peek()?.id ?? null) !== null && !busy.peek();
  const drive = driveOf(tab.path, drives.peek()) ?? drives.peek().find((d) => d.kind === "fixed")?.path ?? null;

  /** Commands that only Windows carries out. */
  const windowsOnly = new Set<string>(["runAsAdmin", "setWallpaper", "mapDrive", "disconnectDrive", "keepOnDevice", "freeUpSpace"]);
  const command = (key: Key, icon: GlyphName, keys: string, run: () => unknown, more: Partial<Entry> = {}): Entry =>
    ({ id: key, label: t(key), names: inAll(key), icon, keys, run, ...more, ...(!WINDOWS && windowsOnly.has(key) ? { disabled: true } : {}) });
  const change = (key: "undoOf" | "redoOf", of: Key, icon: GlyphName, keys: string, run: () => unknown) =>
    command(key, icon, keys, run, { label: t(key, t(of)), names: inAll(key, of), risky: true });
  const group = (key: Key, icon: GlyphName, items: Item[]): Entry[] =>
    items.flatMap((item) => {
      if (!item.text) return [];
      const names = inAll(item.text);
      const all = [...names, ...inAll(key).map((name, i) => `${name}: ${names[i]}`)];
      return [{ icon, ...item, id: `${key}.${item.text}`, label: `${t(key)}: ${item.label}`, names: all }];
    });
  const page = (text: Key, name: SettingsPage): Item => ({ text, label: t(text), run: () => openSettings(name) });

  return [
    command("newTab", "add", "Ctrl+T", () => newTab()),
    command("newWindow", "newWindow", "Ctrl+N", () => newWindow()),
    command("newFolder", "add", "Ctrl+Shift+N", () => createFolder(id), { disabled: !folder }),
    command("pageSearch", "search", "Ctrl+F", focusSearch),
    command("searchFilters", "search", "", () => document.getElementById("edit-filters")?.click(),
      { disabled: !document.getElementById("edit-filters") }),
    command("allDrivesSearch", "search", "Ctrl+Shift+F", () => searchAllDrives(id)),
    command("editAddress", "location", "Ctrl+L", () => editAddress(id)),
    command("back", "back", "Alt+←", () => goBack(id), { disabled: tab.back.length === 0 }),
    command("forward", "forward", "Alt+→", () => goForward(id), { disabled: tab.forward.length === 0 }),
    command("up", "up", "Alt+↑", () => goUp(id), { disabled: !place || pc }),
    command("refresh", "refresh", "F5", () => reload(id, undefined, true)),
    command("cut", "cut", "Ctrl+X", () => toClipboard(id, "move"), { disabled: none }),
    command("copy", "copy", "Ctrl+C", () => toClipboard(id, "copy"), { disabled: none }),
    command("paste", "paste", "Ctrl+V", () => paste(id), { disabled: !folder || !clipboard.peek() || busy.peek() }),
    command("rename", "rename", "F2", () => startRename(id), { disabled: none }),
    command("batchRename", "rename", "", () => askBatchRename(id), { disabled: none || busy.peek() }),
    command("selectAll", "checkboxes", "Ctrl+A", () => selectAll(id), { disabled: pc || tab.total === 0 }),
    command("selectNone", "selectNone", "", () => clearSelection(id), { disabled: none }),
    command("invertSelection", "checkboxes", "", () => invertSelection(id), { disabled: pc || tab.total === 0 }),
    command("newTextFile", "textFile", "", () => createTextFile(id), { disabled: !folder }),
    ...group("newMenu", "add", newItems(id)),
    ...newTypes.peek().map((type): Entry => ({
      id: `newMenu.${type.template ?? type.ext}`, label: `${t("newMenu")}: ${newTypeName(type)}`, file: { kind: "file", value: type.ext },
      names: inAll("newMenu").map((name) => `${name}: ${newTypeName(type)}`), disabled: !folder, run: () => createNew(id, type.ext, type.template),
    })),
    command("pasteShortcut", "link", "", () => pasteShortcut(id), { disabled: !folder || !clipboard.peek() || busy.peek() }),
    command("createShortcut", "link", "", () => shortcutsHere(id), { disabled: !folder || none || busy.peek() }),
    command("openWith", "openWith", "", () => openWithAt(id, innerWidth / 2, innerHeight / 3), {
      disabled: selected.size !== 1, ...(MAC ? { label: t("openWithMac"), names: inAll("openWithMac") } : {}),
    }),
    ...(WINDOWS ? [] : [
      command(fileManager(true), "location", "", () => showInFileManager(id), { disabled: none && !folder }),
      command(fileManager(false), "open", "", () => openInFileManager(id), { disabled: !folder }),
    ]),
    command("quickLook", "preview", settings.peek()?.spaceQuickLook ? "Space" : "", () => openQuickLook(id), { disabled: pc || tab.total === 0 }),
    command("runAsAdmin", "shield", "", () => runAsAdmin(id), { disabled: selected.size !== 1 }),
    command("setWallpaper", "picture", "", () => setWallpaper(id), { disabled: selected.size !== 1 }),
    command("revealInTree", "sidebar", "Ctrl+Shift+E", revealInTree, { disabled: pc || !place }),
    command("mapDrive", "network", "", () => mapDrive()),
    command("disconnectDrive", "disconnect", "", () => mapDrive(true)),
    command("addNetworkLocation", "add", "", askNetworkLocation),
    command("keepOnDevice", "keepOnDevice", "", () => pinCloud(id, true), { disabled: none || pc || busy.peek() }),
    command("freeUpSpace", "cloud", "", () => pinCloud(id, false), { disabled: none || pc || busy.peek() }),
    command("openTerminal", "terminal", "", () => openTerminal(id), { disabled: !folder }),
    command("showChanged", "search", "", () => showChanged(id), { disabled: !tab.git || tab.git.partial }),
    command("compress", "archive", "", () => compress(id), { disabled: none || busy.peek() }),
    command("copyPath", "path", "Ctrl+Shift+C", () => copyPaths(id), { disabled: none }),
    command("resumeCopy", "copy", "", () => openResumeCopy(id), { disabled: none }),
    command("gitDiff", "compare", "", () => openGitDiff(id), { disabled: !tab.git || selected.size !== 1 }),
    command("gitRelativePath", "path", "", () => copyGitPaths(id), { disabled: !tab.git || none }),
    command("fullscreen", "fullscreen", "F11", toggleFullscreen),
    command("help", "help", "F1", openHelp),
    command("copyFolderPath", "path", "", () => place && copyPath(place), { disabled: !place || tab.path === THIS_PC }),
    command("properties", "wrench", "Alt+Enter", () => showProperties(id), { disabled: !folder && none }),
    command(star, starred ? "unpin" : "pin", "", () => toggleFavorite(tab.path), {
      id: "favorite", disabled: tab.path === THIS_PC,
    }),
    command("diagnoseDrive", "diagnose", "", () => drive && openDiagnosis(drive), { disabled: !drive }),
    command("analyze", "pie", "Ctrl+Shift+U", () => toggleAnalysis(id), { checked: analyzing(tab), disabled: !folder }),
    command("similarFind", "picture", "", () => findSimilar(id), { disabled: !folder }),
    scan?.status === "running"
      ? command("stopScan", "close", "", () => cancelScan(id), { disabled: !analyzing(tab) })
      : command("rescan", "refresh", "", () => startScan(id, scan?.root), { disabled: !scan || !analyzing(tab) }),
    command("toggleAssistant", "chat", "Ctrl+I", toggleAssistant, { checked: layout.peek().assistant }),
    command("newChat", "add", "/clear", () => clearChat(id), { disabled: !tab.chat.length || !!tab.agent }),
    command("compactChat", "chat", "/compact", () => void compactChat(id).catch(fail), { disabled: !tab.chat.length || !!tab.agent }),
    command("switchPane", "splitView", "F6", switchPane, { disabled: !panes.peek() }),
    command("compareContents", "compare", "Ctrl+Shift+D", () => compareContents(tab), { disabled: busy.peek() }),
    command("compareFolders", "folder", "", () => chooseFolders(tab), { disabled: busy.peek() }),
    command("mergeFiles", "compare", "", () => chooseMerge(tab), { disabled: busy.peek() }),
    command("compareSplit", "compare", "Ctrl+Shift+\\", toggleCompare, { checked: comparing.peek() !== null }),
    command("syncToRight", "forward", "", () => askSync("toRight"), { disabled: !syncable }),
    command("syncToLeft", "back", "", () => askSync("toLeft"), { disabled: !syncable }),
    command("syncBoth", "compare", "", () => askSync("both"), { disabled: !syncable }),
    command("duplicateTab", "copy", "", () => duplicateTab(id)),
    command("tabToNewWindow", "newWindow", "", () => tabToNewWindow(id), { disabled: last === 0 }),
    command("reopenTab", "undo", "Ctrl+Shift+T", reopenTab, { disabled: !canReopenTab() }),
    ...group("view", "details", viewItems()),
    ...(pc ? [] : group("sort", "sort", sortItems(id))),
    ...(pc ? [] : group("groupBy", "group", groupItems(id))),
    command("settings", "settings", "", () => openSettings()),
    ...group("settings", "settings", [
      page("pageGeneral", "general"), page("pageView", "view"), page("pageSearch", "search"),
      page("pagePreview", "preview"), page("pageAi", "ai"), page("pageRules", "rules"),
    ]),
    command("ruleForFolder", "list", "", () => openRules({ folder: tab.path }), { disabled: !folder }),
    command("closeTab", "close", "Ctrl+W", () => closeTab(id), { risky: true }),
    command("closeOtherTabs", "close", "", () => closeOtherTabs(id), { risky: true, disabled: last === 0 }),
    command("closeLeftTabs", "close", "", () => closeOtherTabs(id, "left"), { risky: true, disabled: index === 0 }),
    command("closeRightTabs", "close", "", () => closeOtherTabs(id, "right"), { risky: true, disabled: index === last }),
    ...(before ? [change("undoOf", `change_${before}`, "undo", "Ctrl+Z", () => undo(false))] : []),
    ...(after ? [change("redoOf", `change_${after}`, "redo", "Ctrl+Y", () => undo(true))] : []),
    command("trash", "trash", "Delete", () => askTrash(id), { risky: true, disabled: none || busy.peek() }),
    command("deleteConfirm", "trash", "Shift+Delete", () => askTrash(id, undefined, true), { risky: true, disabled: none || busy.peek() }),
    ...tagList.peek().map((tag): Entry => ({
      id: `tagSelection.${tag.name}`, label: `${t("tagSelection")}: ${tag.name}`, icon: "tag", disabled: none || pc,
      names: inAll("tagSelection").map((name) => `${name}: ${tag.name}`), run: () => toggleTag(id, tag.name),
    })),
    command("newTag", "tag", "", () => promptNewTag(id), { disabled: none || pc }),
    command("editMemo", "memo", "", () => promptMemo(id), { disabled: selected.size !== 1 || pc }),
    command("showMemos", "memo", "", () => showMemos(id)),
    command("clipHistory", "history", "Ctrl+Shift+V", () => openClipHistory(id), { disabled: !folder }),
  ];
}

function places(tab: Tab): Entry[] {
  const go = (path: string) => () => navigate(tab.id, path);
  return [
    ...tabs.peek().filter((x) => x.id !== tab.id).map((x): Entry => ({
      id: `tab.${x.id}`, label: tabTitle(x), names: [tabTitle(x)], path: x.place?.display, kind: t("openTab"),
      ...(x.query || !x.place ? { icon: "search" } : { file: placeIcon(x.place) }),
      run: () => (activeId.value = x.id),
    })),
    ...closedTabs().map((x, i): Entry => ({
      id: `closed.${i}`, label: x.title, names: [x.title], path: x.place?.display, kind: t("closedTab"),
      ...(x.place ? { file: placeIcon(x.place) } : { icon: "search" }),
      run: () => reopenTab(x),
    })),
    ...favorites.peek().map((f): Entry => ({
      id: `favorite.${f.path}`, label: placeName(f), path: f.display, kind: t("favorites"), file: placeIcon(f),
      names: [placeName(f), ...(f.known && f.known !== "profile" ? inAll(f.known) : [])], run: go(f.path),
    })),
    ...shownDrives().map((d): Entry => ({
      id: `drive.${d.path}`, label: driveName(d), names: [driveName(d)], path: d.path, kind: t("drivesGroup"),
      file: placeIcon({ path: d.path, known: null, parent: null }), run: go(d.path),
    })),
    ...tagList.peek().map((tag): Entry => ({
      id: `tag.${tag.name}`, label: tag.name, names: [tag.name, ...inAll("tags").map((name) => `${name}: ${tag.name}`)],
      kind: t("tags"), icon: "tag", run: () => showTag(tab.id, tag.name),
    })),
    {
      id: "thisPc", label: t("thisPc"), names: inAll("thisPc"), kind: "",
      file: { kind: "pc", folder: true }, run: go(THIS_PC),
    },
  ];
}

/** Must be keyed by tab: the commands are those for when it opened. */
export function Palette({ tab }: { tab: Tab }) {
  const box = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState("");
  const [at, setAt] = useState(0);
  const all = useMemo(() => [...commands(tab), ...places(tab)].filter((x) => !x.disabled), []);
  const text = query.trim();
  const found = useMemo(() => (text ? find(text, all) : recentFirst(used(), all)), [text]);
  const extra = (key: Key, icon: GlyphName, run: () => unknown): Entry =>
    ({ id: key, label: t(key, text), names: [], icon, kind: "", run });
  const go = extra("goOrRun", "right", () => goToText(tab.id, text).catch(fail));
  const path = looksLikePath(text);
  const extras = text
    ? [
        extra("searchHere", "search", () => search(tab.id, text)),
        extra("smartSearchFor", "smart", async () => (await smartSearch(tab.id, text, true)) || search(tab.id, text)),
        // It can start programs, so it only comes first for a path.
        ...(path ? [] : [go]),
        ...(settings.value?.ai.enabled && inFolder(tab)
          ? [extra("askAssistant", "chat", () => openAssistant(text))]
          : []),
      ]
    : [];
  const shown = [...(text && path ? [go] : []), ...found, ...extras];
  const current = Math.min(at, shown.length - 1);
  const blocked = dialog.value !== null;

  useLayoutEffect(() => box.current!.querySelector("input")!.focus(), []);

  // An operation that has just ended may show its results.
  useLayoutEffect(() => {
    if (blocked) palette.value = false;
  }, [blocked]);

  useLayoutEffect(() => {
    box.current!.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
  }, [current, query]);

  useLayoutEffect(() => {
    const outside = (e: MouseEvent) => {
      const on = e.target as Element;
      // The button closes it by itself.
      if (!box.current?.contains(on) && !on.closest("#palette")) close();
    };
    window.addEventListener("mousedown", outside, true);
    return () => window.removeEventListener("mousedown", outside, true);
  }, []);

  const choose = (entry: Entry) => {
    close();
    if (entry.kind === undefined) keep(entry.id);
    void entry.run?.();
    // Another tab has its own list.
    requestAnimationFrame(() => {
      if (document.activeElement === document.body) document.getElementById("list")?.focus();
    });
  };

  const onKeyDown = (e: KeyboardEvent) => {
    e.stopPropagation();
    const ctrl = (e.ctrlKey || e.metaKey) && !e.altKey;
    if ((ctrl && !EDITING.test(e.key)) || (/^F\d+$/.test(e.key) && !e.altKey) || e.key === "Tab") e.preventDefault();
    if (ctrl && (/^p$/i.test(e.key) || (e.key.toLowerCase() === "k" && !e.shiftKey))) {
      if (!e.repeat) close();
      return;
    }
    // These keys also choose between and confirm text that is being composed.
    if (e.isComposing || e.altKey || e.shiftKey) return;
    const to = {
      ArrowDown: (current + 1) % shown.length, ArrowUp: (current - 1 + shown.length) % shown.length,
      PageDown: Math.min(shown.length - 1, current + PAGE), PageUp: Math.max(0, current - PAGE),
      Home: 0, End: shown.length - 1,
    }[e.key];
    if (to !== undefined) setAt(to);
    else if (e.key === "Escape") close();
    // The key may still be down from opening the palette.
    else if (e.key === "Enter" && !ctrl && !e.repeat) choose(shown[current]);
    else return;
    e.preventDefault();
  };

  return (
    <div
      ref={box} class="palette" role="dialog" aria-label={t("palette")}
      onKeyDown={onKeyDown}
      // The focus stays in the text.
      onMouseDown={(e) => !(e.target instanceof HTMLInputElement) && e.preventDefault()}
    >
      <input
        id="palette-input" type="text" role="combobox" aria-expanded="true" aria-controls="palette-list"
        aria-autocomplete="list" aria-activedescendant={`palette-${current}`} aria-label={t("palette")}
        placeholder={t("paletteHint")} value={query} spellcheck={false} autocomplete="off"
        onInput={(e) => {
          setQuery(e.currentTarget.value);
          setAt(0);
        }}
      />
      <div id="palette-list" role="listbox" aria-label={t("palette")}>
        {shown.map((entry, i) => (
          <div
            key={entry.id} id={`palette-${i}`} data-command={entry.id} role="option" title={entry.path}
            class={entry === extras[0] && i > 0 ? "option lined" : "option"}
            aria-selected={i === current} aria-checked={entry.checked}
            onClick={() => choose(entry)}
          >
            {entry.file ? <FileIcon icon={entry.file} /> : <Glyph name={entry.icon!} />}
            <span class="text grow">{entry.label}</span>
            {entry.checked && <Glyph name="check" />}
            <kbd>{entry.kind ?? (entry.keys && shortcut(entry.keys))}</kbd>
          </div>
        ))}
      </div>
    </div>
  );
}
