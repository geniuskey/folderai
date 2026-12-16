import { signal } from "@preact/signals";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { ImageInfo, PathKey, Row } from "../api";
import { t } from "../i18n";
import {
  askBatchRename, askClearRecent, askNetworkLocation, pinCloud, askTrash, clipboard, clipHistory, forgetRecent, hasRecentTerm, compress, copyPath, copyPaths, createFolderIn, drives, ejectDrive, extract, fail, favorites, getTab, history,
  inFolder, isFixed, mapDrive, navigate, newTab, newWindow, openInFileManager, openLocation, selectedPaths, showInFileManager, openPreview, openRow, openTargetLocation, openTerminal, openWith, paste, pasteClip,
  actionsFor, pasteShortcut, placeAt, saveSettings, settings, placeProperties, placeShellMenu, reload, runAction, runAsAdmin, setWallpaper, shareItems, shellMenu, shortcutsHere, showProperties,
  startRename, startRenamePlace, THIS_PC, toClipboard, toggleFavorite, undo, newFavoriteGroup, placeFavorites, openRules, removeNetworkLocation, savedNetwork, openNetwork, addToNetwork, serverAddress, serverOf,
} from "../store";
import { groupOf, isGroup } from "../favorites";
import type { Section } from "../store";
import { groupItems, newItems, openDiagnosis, sortItems, viewItems } from "./commands";
import type { Item } from "./commands";
import { FileIcon, Glyph, rowIcon } from "./Icon";
import { openQuickLook } from "./QuickLook";
import { imageConversionMenu } from "./ImageConversion";
import { ARCHIVES, imageLabel, isArchive, previewKind, previewSource } from "../preview";
import { layout, setLayout } from "../layout";
import { promptMemo, tagItems } from "../tags";
import { canCompareSelection, chooseFolders, compareFirst, comparePair, compareSelection, compareWith } from "../folderCompare";
import { shortcut } from "../os";
import { fileManager, MAC, WINDOWS } from "../os";

type Open = {
  x: number;
  y: number;
  items: Item[];
  strip?: Item[];
  /** A picture to show above the items, with what it is. */
  picture?: { row: Row; open: () => void };
  /** The button that toggles the menu. */
  anchor?: HTMLElement;
  /** What was clicked. It is marked, and gets the focus back. */
  on?: HTMLElement;
  closed?: () => void;
};
const menu = signal<Open | null>(null);

/** Opens a menu below its button, or closes it if it is already open. */
export function dropDown(anchor: HTMLElement, items: Item[]) {
  if (menu.peek()?.anchor === anchor) return close();
  const { left, bottom } = anchor.getBoundingClientRect();
  menu.value = { x: left, y: bottom + 4, items, anchor };
}

/** Like `dropDown`, for items that take a moment to find. */
export async function dropDownLater(anchor: HTMLElement, find: () => Promise<Item[]>) {
  if (menu.peek()?.anchor === anchor) return close();
  const items = await find().catch((e) => void fail(e));
  // Another menu may have opened meanwhile.
  if (!items || !anchor.isConnected || menu.peek()) return;
  const { left, bottom } = anchor.getBoundingClientRect();
  menu.value = { x: left, y: bottom + 4, items, anchor };
}

/** `closed` runs last, whether or not an item was chosen. */
export function openAt(x: number, y: number, items: Item[], closed?: () => void, on?: HTMLElement) {
  menu.value = { x, y, items, closed, on };
}

/** The apps that can open a file, as Finder's "Open With" lists them; Windows and Linux desktops ask with their own dialog. */
export async function openWithAt(id: number, x: number, y: number, path?: PathKey) {
  if (!MAC) return openWith(id, path);
  const paths = path === undefined ? await selectedPaths(id).catch(() => []) : [path];
  if (paths.length !== 1) return;
  const file = paths[0];
  const apps = await api.appsFor(file).catch((e) => (fail(e), null));
  if (!apps) return;
  const items: Item[] = apps.map((app, i) => ({
    label: app.default ? t("defaultApp", app.name) : app.name,
    file: { kind: "path", value: app.path },
    run: () => api.openWithApp(file, app.path).catch(fail),
    line: i === 1 && apps[0].default,
  }));
  openAt(x, y, items.length ? items : [{ label: t("noApps"), disabled: true }]);
}

const leafName = (path: PathKey) => path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;

/** Earlier sets of copied or cut files, to paste again. */
function clipItems(id: number): Item[] {
  const clips = clipHistory.peek();
  if (!clips.length) return [{ label: t("clipHistoryEmpty"), disabled: true, run: () => {} }];
  return clips.map((clip) => {
    const first = leafName(clip.paths[0]);
    const label = clip.paths.length > 1 ? t("clipMore", first, clip.paths.length - 1) : first;
    return { label, icon: clip.mode === "move" ? "cut" : "copy", run: () => pasteClip(id, clip) };
  });
}

/** Near the cursor row of the list, as Shift+F10 opens its menu. */
export function openClipHistory(id: number) {
  const { left, bottom } = (document.querySelector("#list .row.cursor") ?? document.getElementById("list"))?.getBoundingClientRect() ??
    { left: 40, bottom: 40 };
  openAt(left + 40, Math.min(bottom, innerHeight), clipItems(id));
}

function historyItems(): Item[] {
  const { undo: last, redo: next } = history.peek();
  const items: Item[] = [];
  if (last) items.push({ label: t("undoOf", t(`change_${last}`)), icon: "undo", keys: "Ctrl+Z", run: () => undo(false) });
  if (next) items.push({ label: t("redoOf", t(`change_${next}`)), icon: "redo", keys: "Ctrl+Y", run: () => undo(true) });
  return items;
}

/** Puts a folder into a favorites group, adding it to the favorites if it is not one. */
function favoriteGroupItems(path: PathKey): Item[] {
  const list = settings.peek()?.favorites ?? [];
  const now = groupOf(list, path);
  const items: Item[] = list.flatMap((f, i) => (isGroup(f)
    ? [{ label: f.name, icon: "folder" as const, checked: i === now, run: () => placeFavorites([path], { group: i, index: f.folders.length }) }]
    : []));
  if (now >= 0) items.push({ label: t("leaveGroup"), icon: "up", run: () => placeFavorites([path], { group: null, index: now + 1 }), line: true });
  items.push({ label: t("newGroup"), icon: "add", run: () => newFavoriteGroup([path]), line: items.length > 0 });
  return items;
}

/** Local fixed drives, whose space can be diagnosed. */
const diagnosable = (path: PathKey) => drives.peek().some((d) => d.path === path && d.kind === "fixed");

function folderItems(path: PathKey, id: number, child = false): Item[] {
  const starred = favorites.peek().some((f) => f.path === path);
  return [
    { label: t("openNewTab"), icon: "newTab", run: () => newTab(path) },
    { label: t("openNewWindow"), icon: "newWindow", run: () => newWindow(path) },
    { label: t("openTerminal"), icon: "terminal", run: () => openTerminal(id, path) },
    {
      label: t(starred ? "removeFavorite" : "addFavorite"), icon: starred ? "unpin" : "pin",
      run: () => toggleFavorite(path), line: true,
    },
    ...(path === THIS_PC ? [] : [
      { label: t("moveToGroup"), icon: "folder" as const, sub: () => favoriteGroupItems(path) },
      { label: t("ruleForFolder"), icon: "list" as const, run: () => openRules({ folder: path }) },
      // A child and the open folder overlap. In the list, choose two items instead.
      ...(child ? [] : [{ label: t("compareWithFolder"), icon: "compare" as const, run: () => compareWith(path) }]),
    ]),
    ...(diagnosable(path) ? [{ label: t("diagnoseDrive"), icon: "diagnose" as const, run: () => openDiagnosis(path) }] : []),
  ];
}

/** Drives that Windows can let go of. */
const ejectable = (path: PathKey) => drives.peek().some((d) => d.path === path && (d.kind === "removable" || d.kind === "optical"));

/** For This PC, where Explorer offers network drives. */
function computerItems(): Item[] {
  if (!WINDOWS) return [{ label: t("addNetworkLocation"), icon: "add", run: askNetworkLocation, line: true }];
  return [
    { label: t("mapDrive"), icon: "network", run: () => mapDrive(), line: true },
    { label: t("disconnectDrive"), icon: "disconnect", run: () => mapDrive(true) },
    { label: t("addNetworkLocation"), icon: "add", run: askNetworkLocation },
  ];
}

/**
 * For a location under Network. It asks nothing of the location itself, so a
 * server that is off cannot keep the menu waiting.
 */
export function openNetworkMenu(e: MouseEvent, id: number, address: string, branch?: { open: boolean; toggle: () => void }) {
  e.preventDefault();
  e.stopPropagation();
  const target = e.currentTarget as HTMLElement;
  openAt(e.clientX, e.clientY, [
    ...(branch ? [{ label: t(branch.open ? "collapse" : "expand"), icon: branch.open ? "up" as const : "down" as const, run: branch.toggle }] : []),
    { label: t("open"), icon: "open", run: () => openNetwork(id, address), main: true },
    { label: t("openNewTab"), icon: "newTab", run: () => openNetwork(id, address, "tab") },
    { label: t("openNewWindow"), icon: "newWindow", run: () => openNetwork(id, address, "window") },
    { label: t("copyPath"), icon: "path", run: () => copyPath({ display: address }), line: true },
    networkPin(address),
    { label: t("addNetworkLocation"), icon: "add", run: askNetworkLocation, line: true },
  ], undefined, target.querySelector<HTMLElement>(".place") ?? target);
}

/** Puts a location under Network, or takes it off when it is there. */
function networkPin(address: string): Item {
  return savedNetwork(address).length
    ? { label: t("removeNetworkLocation"), icon: "unpin", run: () => removeNetworkLocation(address) }
    : { label: t("addToNetwork"), icon: "pin", run: () => addToNetwork(address) };
}

/** For Network itself, at the bottom of the navigation pane. */
export function networkItems(branch?: { open: boolean; toggle: () => void }): Item[] {
  return [
    ...(branch ? [{ label: t(branch.open ? "collapse" : "expand"), icon: branch.open ? "up" as const : "down" as const, run: branch.toggle }] : []),
    { label: t("addNetworkLocation"), icon: "add", run: askNetworkLocation },
    ...(WINDOWS
      ? [
        { label: t("mapDrive"), icon: "network" as const, run: () => mapDrive(), line: true },
        { label: t("disconnectDrive"), icon: "disconnect" as const, run: () => mapDrive(true) },
      ]
      : []),
  ];
}

export function sidebarVisibilityItems(): Item[] {
  const { showRecentShortcut, showAppFavoritesShortcut, showThisPc, showNetwork, showTags } = layout.peek();
  const current = settings.peek();
  return [
    { label: t("recentItems"), checked: showRecentShortcut, run: () => setLayout({ showRecentShortcut: !showRecentShortcut }) },
    { label: t("appFavorites"), checked: showAppFavoritesShortcut, run: () => setLayout({ showAppFavoritesShortcut: !showAppFavoritesShortcut }) },
    { label: t("thisPc"), checked: showThisPc, run: () => setLayout({ showThisPc: !showThisPc }) },
    { label: t("network"), checked: showNetwork, run: () => setLayout({ showNetwork: !showNetwork }) },
    { label: t("tags"), checked: showTags, run: () => setLayout({ showTags: !showTags }) },
    {
      label: t("expandToOpenFolder"), checked: current?.expandToFolder ?? false, disabled: !current, line: true,
      run: () => void (current && saveSettings({ ...current, expandToFolder: !current.expandToFolder }).catch(fail)),
    },
  ];
}

/**
 * For a folder in the navigation pane, or a drive on This PC. No keys are
 * shown: those are for the selection in the list.
 */
export async function openPlaceMenu(
  e: MouseEvent, id: number, path: PathKey, section: Section, branch?: { open: boolean; toggle: () => void },
) {
  if (e.target instanceof HTMLInputElement) return;
  e.preventDefault();
  e.stopPropagation();
  const { clientX: x, clientY: y, shiftKey } = e;
  const target = e.currentTarget as HTMLElement;
  const on = target.querySelector<HTMLElement>(".place") ?? target;
  const place = await placeAt(path).catch(fail);
  if (!place) return;
  if (shiftKey && WINDOWS) return placeShellMenu(id, place, section, x, y, true);
  const last: Item[] = [
    { label: t("properties"), icon: "wrench", run: () => placeProperties(place), line: true },
    ...(WINDOWS ? [{ label: t("moreOptions"), icon: "more" as const, run: () => placeShellMenu(id, place, section, x, y), line: true }] : []),
  ];
  const first: Item[] = [{ label: t("open"), icon: "open", run: () => navigate(id, path), main: true }];
  if (branch) {
    first.unshift({
      label: t(branch.open ? "collapse" : "expand"), icon: branch.open ? "up" : "down", run: branch.toggle,
    });
  }
  if (path === THIS_PC) {
    first.push(
      { label: t("openNewTab"), icon: "newTab", run: () => newTab(path) },
      { label: t("openNewWindow"), icon: "newWindow", run: () => newWindow(path) },
      ...computerItems(),
    );
    const shown = sidebarVisibilityItems().map((item, i) => (i ? item : { ...item, line: true }));
    menu.value = { x, y, on, items: [...first, ...last, ...shown] };
    return;
  }
  const fixed = isFixed(place);
  menu.value = {
    x, y, on,
    strip: [
      { label: t("cut"), icon: "cut", run: () => toClipboard(id, "move", [path]), disabled: fixed },
      { label: t("copy"), icon: "copy", run: () => toClipboard(id, "copy", [path]), disabled: place.parent === null },
      { label: t("paste"), icon: "paste", run: () => paste(id, path), disabled: !clipboard.peek() },
      { label: t("rename"), icon: "rename", run: () => startRenamePlace(place, section), disabled: fixed },
      { label: t("trash"), icon: "trash", run: () => askTrash(id, [path]), disabled: fixed },
    ],
    items: [
      ...first,
      ...folderItems(path, id),
      ...(ejectable(path) ? [{ label: t("eject"), icon: "eject" as const, run: () => ejectDrive(path), line: true }] : []),
      { label: t("newFolder"), icon: "add", run: () => createFolderIn(id, path), line: true },
      { label: t("pasteShortcut"), icon: "link", run: () => pasteShortcut(id, path), disabled: !clipboard.peek() },
      { label: t("copyPath"), icon: "path", run: () => copyPath(place) },
      ...last,
    ],
  };
}

/** The empty space of This PC. */
export function openComputerMenu(e: MouseEvent, id: number) {
  e.preventDefault();
  const { clientX: x, clientY: y } = e;
  menu.value = {
    x, y,
    items: [
      { label: t("view"), icon: "details", sub: viewItems },
      { label: t("refresh"), icon: "refresh", keys: "F5", run: () => reload(id, undefined, true), line: true },
      ...computerItems(),
      { label: t("properties"), icon: "wrench", run: () => placeAt(THIS_PC).then(placeProperties), line: true },
    ],
  };
}

/** Programs that Windows can start with an administrator's rights. */
const RUNNABLE = new Set(["exe", "bat", "cmd", "msi", "com"]);
/** Pictures that the desktop can show as its background. */
const PICTURES = new Set(["jpg", "jpeg", "jfif", "png", "bmp", "gif", "tif", "tiff", ...(MAC ? ["heic", "webp"] : [])]);

/** `first`: what was clicked offers too, such as a picture in the preview pane, above the item's own commands. */
export function openMenu(e: MouseEvent, id: number, row: Row | null, first: Item[] = []) {
  e.preventDefault();
  const at = { x: e.clientX, y: e.clientY };
  const tab = getTab(id);
  const server = tab && serverOf(tab);
  if (server && row) return openNetworkMenu(e, id, row.path);
  const one = tab?.selected.size === 1;
  const file = one && row && !row.folder;
  const preview = settings.peek()?.preview;
  const kind = file ? previewKind(row.ext, preview) : undefined;
  const picture = kind === "image";
  const canPreview = file && !layout.peek().previewPane && (picture || kind === "text" || kind === "html" || isArchive(row.ext, preview));
  const conversion = row && imageConversionMenu(id, row, fail);
  // As in Explorer, Shift goes straight to the full menu.
  if (!server && e.shiftKey && WINDOWS) return void shellMenu(id, at.x, at.y, true, canPreview ? t("preview") : undefined);
  const last: Item[] = [
    { label: t("properties"), icon: "wrench", keys: "Alt+Enter", run: () => showProperties(id), line: true },
    ...(WINDOWS ? [{ label: t("moreOptions"), icon: "more" as const, keys: "Shift+F10", run: () => shellMenu(id, at.x, at.y), line: true }] : []),
  ];
  const folder = tab !== undefined && inFolder(tab);
  if (!row) {
    const clip = clipboard.peek();
    menu.value = {
      ...at,
      items: [
        { label: t("view"), icon: "details", sub: viewItems },
        { label: t("sortBy"), icon: "sort", sub: () => sortItems(id) },
        ...(server ? [] : [{ label: t("groupBy"), icon: "group" as const, sub: () => groupItems(id) }]),
        { label: t("refresh"), icon: "refresh", keys: "F5", run: () => reload(id, undefined, true), line: true },
        ...(server ? [networkPin(serverAddress(server))] : []),
        ...(folder
          ? [
            { label: t("paste"), icon: "paste" as const, keys: "Ctrl+V", run: () => paste(id), disabled: !clip, line: true },
            { label: t("pasteShortcut"), icon: "link" as const, run: () => pasteShortcut(id), disabled: !clip },
            { label: t("clipHistory"), icon: "history" as const, keys: "Ctrl+Shift+V", sub: () => clipItems(id) },
            ...historyItems(),
            { label: t("newMenu"), icon: "add" as const, sub: () => newItems(id), line: true },
            { label: t("openTerminal"), icon: "terminal" as const, run: () => openTerminal(id), line: true },
            ...(WINDOWS ? [] : [{ label: t(fileManager(false)), icon: "open" as const, run: () => openInFileManager(id) }]),
            { label: t("compareFolders"), icon: "compare" as const, run: () => chooseFolders(tab) },
            { label: t("ruleForFolder"), icon: "list" as const, run: () => openRules({ folder: tab.path }) },
            ...last,
          ]
          : historyItems()),
        ...(tab && hasRecentTerm(tab.query) ? [{ label: t("clearRecent"), icon: "history" as const, run: askClearRecent, line: true }] : []),
      ],
    };
    return;
  }
  const open: Item[] = [{ label: t("open"), icon: "open", keys: "Enter", run: () => openRow(id, row), main: true }];
  if (tab?.query && one) open.push({ label: t("openLocation"), icon: "location", run: () => openLocation(id, row.path).catch(fail) });
  if (file && row.ext === "lnk") open.push({ label: t("openTargetLocation"), icon: "location", run: () => openTargetLocation(id, row.path) });
  if (file) open.push({ label: t(MAC ? "openWithMac" : "openWith"), icon: "openWith", run: () => openWithAt(id, at.x, at.y, row.path) });
  open.push({
    label: t("quickLook"), icon: "preview", keys: settings.peek()?.spaceQuickLook ? "Space" : undefined, run: () => openQuickLook(id),
  });
  if (tab && canCompareSelection(tab)) {
    open.push({ label: t(row.folder ? "compareFolders" : "compareContents"), icon: "compare", keys: "Ctrl+Shift+D", run: () => compareSelection(tab) });
  }
  if (one && row.kind !== "link") {
    const other = compareFirst.peek();
    if (other && other.path !== row.path && other.kind === row.kind) {
      open.push({ label: t("compareAgainst", other.name), icon: "compare", run: () => {
        compareFirst.value = null;
        return comparePair(other, row);
      } });
    }
    open.push({ label: t(other?.path === row.path ? "compareUnpin" : "comparePin"), icon: "compare",
      run: () => { compareFirst.value = other?.path === row.path ? null : row; } });
  }
  if (!WINDOWS) open.push({ label: t(fileManager(true)), icon: "location", run: () => showInFileManager(id) });
  if (file && WINDOWS && RUNNABLE.has(row.ext)) open.push({ label: t("runAsAdmin"), icon: "shield", run: () => runAsAdmin(id, row.path) });
  if (tab && hasRecentTerm(tab.query)) {
    open.push({ label: t("removeRecent"), icon: "history", run: () => forgetRecent(id).catch(fail), line: true });
  }
  // A picture the preview pane can draw is shown here too, as image viewers do.
  if (canPreview) {
    open.unshift({
      label: t("preview"), icon: "preview", keys: "Alt+P", run: openPreview,
    });
  }
  if (first.length) open[0] = { ...open[0], line: true };
  menu.value = {
    ...at,
    // Not over the picture that was clicked.
    picture: picture && !first.length ? { row, open: () => void openRow(id, row) } : undefined,
    strip: [
      { label: t("cut"), icon: "cut", keys: "Ctrl+X", run: () => toClipboard(id, "move") },
      { label: t("copy"), icon: "copy", keys: "Ctrl+C", run: () => toClipboard(id, "copy") },
      { label: t("rename"), icon: "rename", keys: "F2", run: () => startRename(id) },
      { label: t("trash"), icon: "trash", keys: "Delete", run: () => askTrash(id) },
    ],
    items: [
      ...first,
      ...open,
      ...(conversion ? [conversion] : []),
      ...(row.folder ? folderItems(row.path, id, folder) : []),
      ...(file && PICTURES.has(row.ext)
        ? [{ label: t("setWallpaper"), icon: "picture" as const, run: () => setWallpaper(id, row.path), line: true }]
        : []),
      ...(file && ARCHIVES.has(row.ext)
        ? [{ label: t("extractAll"), icon: "archive" as const, run: () => extract(id, row.path), line: true }]
        : []),
      { label: t("batchRename"), icon: "rename", run: () => askBatchRename(id), line: !file || !ARCHIVES.has(row.ext) },
      { label: t("compress"), icon: "archive", run: () => compress(id) },
      { label: t("resumeCopy"), icon: "copy", run: () => openResumeCopy(id).catch(fail) },
      ...(tab?.git ? [
        ...(file && one ? [{ label: t("gitDiff"), icon: "compare" as const, run: () => openGitDiff(id, row.path).catch(fail) }] : []),
        { label: t("gitRelativePath"), icon: "path" as const, run: () => copyGitPaths(id).catch(fail) },
      ] : []),
      { label: t("copyPath"), icon: "path", keys: "Ctrl+Shift+C", run: () => copyPaths(id) },
      { label: t("createShortcut"), icon: "link", run: () => shortcutsHere(id), disabled: !folder },
      ...(MAC ? [{ label: t("shareItems"), icon: "share" as const, run: () => shareItems(id) }] : []),
      { label: t("tags"), icon: "tag", run: () => tagItems(id).then((items) => openAt(at.x, at.y, items), fail) },
      ...(one ? [{ label: t("editMemo"), icon: "memo" as const, run: () => promptMemo(id) }] : []),
      ...(row.synced ? cloudItems(id, row) : []),
      ...last,
    ],
  };
  if (!WINDOWS) void addActions(id, menu.peek(), last.length);
}

/** Quick Actions or scripts, before the last items, once they are read. The menu is not held up for them. */
async function addActions(id: number, opened: Open | null, last: number) {
  const paths = await selectedPaths(id);
  const found = await actionsFor(paths);
  const open = menu.peek();
  if (!found.length || !open || open !== opened) return;
  const item: Item = {
    label: t(MAC ? "quickActions" : "scripts"), icon: "actions", line: true,
    sub: () => found.map((action): Item => ({ label: action.name, run: () => runAction(action.id, paths) })),
  };
  const at = open.items.length - last;
  menu.value = { ...open, items: [...open.items.slice(0, at), item, ...open.items.slice(at)] };
}

/** As in Explorer for files of OneDrive and other sync providers. A folder may hold both kinds, so it gets both. */
function cloudItems(id: number, row: Row): Item[] {
  return [
    {
      label: t("keepOnDevice"), icon: "keepOnDevice", run: () => pinCloud(id, true),
      disabled: !row.folder && row.cloud === "pinned", line: true,
    },
    { label: t("freeUpSpace"), icon: "cloud", run: () => pinCloud(id, false), disabled: !row.folder && row.cloud === "online" },
  ];
}

export const openSort = (anchor: HTMLElement, id: number) =>
  dropDown(anchor, [...sortItems(id), { label: t("groupBy"), icon: "group", sub: () => groupItems(id), line: true }]);
export const openView = (anchor: HTMLElement) => dropDown(anchor, viewItems());

function close() {
  const { anchor, on } = menu.peek() ?? {};
  menu.value = null;
  (anchor ?? on ?? document.getElementById("list"))?.focus();
}

/** How long the pointer rests on an item before its menu opens, as in Windows. */
const SUB_DELAY = 300;

type Sub = { index: number; items: Item[]; grid?: number; x: number; y: number; left: number };

const buttons = (panel: Element) =>
  [...panel.querySelectorAll<HTMLButtonElement>(":scope > .strip > button:not(:disabled), :scope > .items > button:not(:disabled)")];

export function Menu() {
  const box = useRef<HTMLDivElement>(null);
  const subBox = useRef<HTMLDivElement>(null);
  const timer = useRef(0);
  const [sub, setSub] = useState<Sub | null>(null);
  const open = menu.value;

  useLayoutEffect(() => {
    setSub(null);
    const el = box.current;
    if (!open || !el) return;
    el.style.left = `${Math.max(4, Math.min(open.x, innerWidth - el.offsetWidth - 4))}px`;
    el.style.top = `${Math.max(4, Math.min(open.y, innerHeight - el.offsetHeight - 4))}px`;
    // Never start on the strip: Enter must not cut or delete by accident.
    // Only its own items: the last menu's submenu is still drawn until `setSub(null)` lands.
    const first = el.querySelector<HTMLButtonElement>(":scope > .items > button[data-main]:not(:disabled)")
      ?? el.querySelector<HTMLButtonElement>(":scope > .items > button:not(:disabled)");
    first?.focus();
  }, [open]);

  // Beside its item, or on the other side if there is no room.
  useLayoutEffect(() => {
    const el = subBox.current;
    if (!sub || !el) return;
    const right = sub.x + el.offsetWidth <= innerWidth - 4;
    el.style.left = `${Math.max(4, right ? sub.x : sub.left - el.offsetWidth)}px`;
    el.style.top = `${Math.max(4, Math.min(sub.y, innerHeight - el.offsetHeight - 4))}px`;
  }, [sub]);

  useEffect(() => () => clearTimeout(timer.current), []);

  useLayoutEffect(() => open?.closed, [open]);

  useLayoutEffect(() => {
    open?.on?.setAttribute("data-menu", "");
    return () => open?.on?.removeAttribute("data-menu");
  }, [open]);

  useLayoutEffect(() => {
    const anchor = open?.anchor;
    anchor?.setAttribute("aria-expanded", "true");
    return () => anchor?.setAttribute("aria-expanded", "false");
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const outside = (e: Event) => {
      const within = (el?: HTMLElement | null) => e.type !== "blur" && el?.contains(e.target as Node);
      if (!within(box.current) && !within(open.anchor)) menu.value = null;
    };
    window.addEventListener("mousedown", outside, true);
    window.addEventListener("blur", outside);
    return () => {
      window.removeEventListener("mousedown", outside, true);
      window.removeEventListener("blur", outside);
    };
  }, [open]);

  if (!open) return null;

  const showSub = (index: number, item: Item, button: HTMLElement, focus: boolean) => {
    clearTimeout(timer.current);
    if (sub?.index !== index) {
      const { right, left, top } = button.getBoundingClientRect();
      setSub({ index, items: item.sub!(), grid: item.grid, x: right - 2, y: top - 5, left: left + 2 });
    }
    if (focus) requestAnimationFrame(() => subBox.current?.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus());
  };
  const hideSub = (focusParent: boolean) => {
    clearTimeout(timer.current);
    if (focusParent && sub) box.current?.querySelectorAll<HTMLButtonElement>(":scope > .items > button")[sub.index]?.focus();
    setSub(null);
  };
  const choose = (item: Item) => {
    close();
    void item.run?.();
  };

  const list = (items: Item[], nested: boolean) => {
    const checks = items.some((x) => x.checked !== undefined);
    const icons = items.some((x) => x.icon || x.dot || x.file || x.art);
    return (
      <div class="items">
        {items.map((item, i) => (
          <button
            key={`${i}:${item.label}`}
            class={`${item.line ? "lined" : ""}${!nested && sub?.index === i ? " opened" : ""}`}
            role={item.checked === undefined ? "menuitem" : "menuitemcheckbox"}
            aria-checked={item.checked}
            aria-haspopup={item.sub ? "menu" : undefined}
            aria-expanded={item.sub ? !nested && sub?.index === i : undefined}
            disabled={item.disabled}
            data-main={item.main || undefined}
            onClick={(e) => (item.sub && !item.run ? showSub(i, item, e.currentTarget, e.detail === 0) : choose(item))}
            onMouseEnter={(e) => {
              if (nested) return;
              clearTimeout(timer.current);
              const button = e.currentTarget;
              if (item.sub && !item.disabled) timer.current = window.setTimeout(() => showSub(i, item, button, false), SUB_DELAY);
              else if (sub) timer.current = window.setTimeout(() => hideSub(false), SUB_DELAY);
            }}
          >
            {checks && <span class="mark">{item.checked && <Glyph name="check" />}</span>}
            {icons && (
              <span class="mark">
                {item.icon ? (
                  <Glyph name={item.icon} />
                ) : item.file ? (
                  <FileIcon icon={item.file} />
                ) : item.art ? (
                  item.art
                ) : (
                  item.dot && <span class="tag-dot" style={{ background: item.dot }} />
                )}
              </span>
            )}
            <span class={item.main ? "grow main-item" : "grow"}>{item.label}</span>
            {(!item.sub || item.keys) && <kbd>{item.keys && shortcut(item.keys)}</kbd>}
            {item.sub && <Glyph name="right" />}
          </button>
        ))}
      </div>
    );
  };

  return (
    <div
      ref={box}
      class="menu panel"
      role="menu"
      onContextMenu={(e) => e.preventDefault()}
      onKeyDown={(e) => {
        e.stopPropagation();
        const focused = document.activeElement as HTMLElement | null;
        const panel = focused?.closest(".panel") ?? box.current!;
        const nested = panel !== box.current;
        const columns = nested ? sub?.grid : undefined;
        if (columns && e.key.startsWith("Arrow")) {
          e.preventDefault();
          const all = buttons(panel);
          const at = all.indexOf(focused as HTMLButtonElement);
          const step = { ArrowRight: 1, ArrowLeft: -1, ArrowDown: columns, ArrowUp: -columns }[e.key] ?? 0;
          if (e.key === "ArrowLeft" && at % columns === 0) hideSub(true);
          else all[Math.max(0, Math.min(all.length - 1, at + step))]?.focus();
          return;
        }
        if (e.key === "Escape" || (e.key === "ArrowLeft" && nested)) {
          e.preventDefault();
          if (nested) hideSub(true);
          else close();
          return;
        }
        if (e.key === "Tab") {
          e.preventDefault();
          close();
          return;
        }
        if (e.key === "ArrowRight" && !nested && focused?.getAttribute("aria-haspopup")) {
          e.preventDefault();
          const at = [...box.current!.querySelectorAll(":scope > .items > button")].indexOf(focused);
          showSub(at, open.items[at], focused, true);
          return;
        }
        const step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[e.key];
        if (!step) return;
        e.preventDefault();
        const all = buttons(panel);
        const at = all.indexOf(focused as HTMLButtonElement);
        all[(at + step + all.length) % all.length]?.focus();
      }}
    >
      {open.strip && (
        <div class="strip">
          {open.strip.map((item) => (
            <button
              key={item.label} class="icon" role="menuitem" aria-label={item.label}
              title={item.keys ? `${item.label} (${shortcut(item.keys)})` : item.label} disabled={item.disabled} onClick={() => choose(item)}
            >
              <Glyph name={item.icon!} />
            </button>
          ))}
        </div>
      )}
      {open.picture && (
        <Picture
          key={`${open.picture.row.path}|${open.picture.row.modified}`} row={open.picture.row}
          open={() => {
            const go = open.picture!.open;
            close();
            go();
          }}
        />
      )}
      {list(open.items, false)}
      {sub && (
        <div
          ref={subBox}
          class="menu panel sub"
          role="menu"
          onMouseEnter={() => clearTimeout(timer.current)}
        >
          {sub.grid ? (
            <div class="items grid" style={{ gridTemplateColumns: `repeat(${sub.grid}, 34px)` }}>
              {sub.items.map((item, i) => (
                <button
                  key={`${i}:${item.label}`} role="menuitemradio" aria-checked={item.checked ?? false} aria-label={item.label} title={item.label}
                  disabled={item.disabled} onClick={() => choose(item)}
                >
                  {item.art ?? item.label}
                </button>
              ))}
            </div>
          ) : list(sub.items, true)}
        </div>
      )}
    </div>
  );
}

/**
 * The picture, and its size, bits and format from the file's header. Its box
 * keeps its height while it loads, so the menu does not move.
 */
function Picture({ row, open }: { row: Row; open: () => void }) {
  const [info, setInfo] = useState<ImageInfo | null | undefined>(undefined);
  const [drawn, setDrawn] = useState<[number, number] | null>(null);
  const [broken, setBroken] = useState(false);
  useEffect(() => {
    let dropped = false;
    api.imageInfo(row.path).then(
      (found) => !dropped && setInfo(found),
      () => !dropped && setInfo(null),
    );
    return () => {
      dropped = true;
    };
  }, [row.path]);
  // Until the header is read, nothing rather than a guess that then changes.
  const label = info === undefined ? "" : imageLabel(info, drawn, row.ext);
  return (
    <div class="menu-picture">
      <button tabIndex={-1} title={t("openInApp")} aria-label={t("openInApp")} onClick={open}>
        {broken ? (
          <FileIcon icon={rowIcon(row)} size={64} />
        ) : (
          <img
            src={previewSource("image", row.path, String(row.modified ?? 0))} alt="" draggable={false}
            onLoad={(e) => setDrawn([e.currentTarget.naturalWidth, e.currentTarget.naturalHeight])}
            onError={() => setBroken(true)}
          />
        )}
      </button>
      <span class="muted">{label || "\u00a0"}</span>
    </div>
  );
}
import { copyGitPaths, openGitDiff, openResumeCopy } from "./FileWorkflows";
