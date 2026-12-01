import { batch, effect, signal } from "@preact/signals";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import type {
  Answer, AppError, ArcData, ChartData, Chosen, Clip, Drive, History, Located, MenuCommand, MenuTarget, Mode, OnConflict, PastePlan, PathKey, Place, Preview, Report, Row,
  Settings, SortBy, Status, Summary, TrashPlan,
} from "./api";
import { errorText, locale, t } from "./i18n";

/** The "This PC" page. It holds no files, so no file command accepts it. */
export const THIS_PC: PathKey = "";
const thisPc: Place = { path: THIS_PC, display: "", name: "", parent: null, known: null, crumbs: [] };

export type Tab = {
  id: number;
  path: PathKey;
  place: Place | null;
  back: PathKey[];
  forward: PathKey[];
  listing: number | null;
  total: number;
  error: AppError | null;
  loading: boolean;
  sort: SortBy;
  desc: boolean;
  selected: ReadonlySet<number>;
  anchor: number;
  cursor: number;
  /** The list changed on its own, so it must not scroll to the cursor. */
  still: boolean;
  /**
   * Row that contains the analyzed item, when that item is deeper. It is only
   * highlighted: it must never become the target of a file operation.
   */
  contains: number | null;
  analysis: boolean;
  /** The order from before the analysis, which sorts by size. */
  order: { sort: SortBy; desc: boolean } | null;
  scan: Summary | null;
  /** Current folder within the scan, if the scan covers it. */
  focus: Located | null;
  /** Item selected across list, tree and chart. */
  node: Located | null;
  question: string;
  asking: boolean;
  answer: Answer | null;
  aiError: AppError | null;
};

export type Dialog =
  | { type: "settings" }
  | { type: "trash"; token: number; plan: TrashPlan }
  /** `cut` holds the files to take off the clipboard afterwards. */
  | { type: "paste"; token: number; plan: PastePlan; cut: PathKey[] | null }
  | { type: "undo"; preview: Preview; redo: boolean }
  | { type: "report"; report: Report }
  | { type: "issues"; scan: number; total: number };

export const tabs = signal<Tab[]>([]);
export const activeId = signal(0);
export const settings = signal<Settings | null>(null);
export const drives = signal<Drive[]>([]);
export const favorites = signal<Place[]>([]);
/** Files on the Windows clipboard, as of the last look. */
export const clipboard = signal<Clip | null>(null);
/** The row whose name is being edited. `text` is what the editor starts with. */
export const renaming = signal<{ tab: number; row: Row; text: string } | null>(null);
/** The mouse is dragging something, so the list must not change beneath it. */
export const held = signal(false);
export const dialog = signal<Dialog | null>(null);
export const toast = signal<string | null>(null);
export const busy = signal(false);
export type Job = {
  id: number;
  kind: Mode | "trash" | "undo" | "redo";
  status: Status;
  /** Bytes per second lately. */
  speed: number | null;
  stopping: boolean;
};
/** The running file operation, once it has taken a moment. */
export const job = signal<Job | null>(null);
/** What Ctrl+Z and Ctrl+Y would do. */
export const history = signal<History>({ undo: null, redo: null });
/**
 * Address being edited. Kept here, not in the address bar, so a shortcut
 * pressed before a new tab is drawn still works.
 */
export const address = signal<{ tab: number; text: string } | null>(null);
/** Rises when folders in the navigation pane may have changed. */
export const foldersChanged = signal(0);
/** Rises when live scan data should be fetched again. */
export const tick = signal(0);
/** Use `chartMatches` first: it may belong to another tab or folder. */
export const chart = signal<ChartData | null>(null);
/** A row to bring to the top of the list, once. */
export const topRow = signal<{ tab: number; row: number } | null>(null);

let home: PathKey = "";
let nextTab = 1;
let koreanSystem: boolean | null = null;
/** Latest request per tab and purpose; older replies are dropped. */
const latest = new Map<string, number>();

function begin(tab: number, purpose: string): () => boolean {
  const key = `${tab}:${purpose}`;
  const mine = (latest.get(key) ?? 0) + 1;
  latest.set(key, mine);
  return () => latest.get(key) === mine && tabs.peek().some((x) => x.id === tab);
}

export const getTab = (id: number) => tabs.peek().find((x) => x.id === id);
export const active = () => tabs.value.find((x) => x.id === activeId.value);

export function patch(id: number, change: Partial<Tab>) {
  tabs.value = tabs.peek().map((x) => (x.id === id ? { ...x, ...change } : x));
}

export const driveName = (d: Drive) => `${d.label || t("localDisk")} (${d.path.replace(/\\$/, "")})`;

/** Name as Explorer shows it: known folders are translated, drives have labels. */
export function placeName({ path, name, known }: Pick<Place, "path" | "name" | "known">): string {
  if (path === THIS_PC) return t("thisPc");
  if (known && known !== "profile") return t(known);
  const drive = drives.value.find((d) => d.path === path);
  return drive ? driveName(drive) : name;
}

export function asError(e: unknown): AppError {
  if (e && typeof e === "object" && "code" in e) return e as AppError;
  return { code: "io", detail: String(e) };
}

let toastTimer = 0;
export function notify(text: string) {
  toast.value = text;
  clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => (toast.value = null), 6000);
}

export function fail(e: unknown) {
  const { code, detail } = asError(e);
  notify(detail ? `${errorText(code)} ${detail}` : errorText(code));
}

// ---- Startup and settings

function applyLanguage(s: Settings) {
  const system = koreanSystem ?? navigator.language.toLowerCase().startsWith("ko");
  locale.value = s.language === "system" ? (system ? "ko" : "en") : s.language;
  document.documentElement.lang = locale.value;
}

export async function start() {
  const boot = await api.boot();
  koreanSystem = boot.koreanSystem;
  home = boot.home;
  applyLanguage(boot.settings);
  if (boot.accent) {
    document.documentElement.style.setProperty("--accent-light", boot.accent.light);
    document.documentElement.style.setProperty("--accent-dark", boot.accent.dark);
  }
  batch(() => {
    settings.value = boot.settings;
    drives.value = boot.drives;
  });
  favorites.value = await api.places(boot.settings.favorites ?? []);
  await newTab();
  await watchFolders();
  void readClipboard();
  window.addEventListener("focus", () => void readClipboard());
  void poll();
}

export async function saveSettings(next: Settings) {
  const before = settings.peek();
  await api.saveSettings(next);
  settings.value = next;
  applyLanguage(next);
  favorites.value = await api.places(next.favorites ?? []);
  if (before?.showHidden !== next.showHidden) await Promise.all(tabs.peek().map((x) => reload(x.id)));
}

export async function toggleFavorite(path: PathKey) {
  const s = settings.peek();
  if (!s || path === THIS_PC) return;
  const list = s.favorites ?? [];
  const next = list.includes(path) ? list.filter((p) => p !== path) : [...list, path];
  await saveSettings({ ...s, favorites: next }).catch(fail);
}

// ---- Tabs and navigation

export async function newTab(path?: PathKey) {
  const id = nextTab++;
  const at = path ?? active()?.path ?? home;
  const tab: Tab = {
    id, path: at, place: null, back: [], forward: [], listing: null, total: 0, error: null, loading: true,
    sort: "name", desc: false, selected: new Set(), anchor: 0, cursor: 0, still: false, contains: null,
    analysis: false,
    order: null, scan: null, focus: null, node: null, question: "", asking: false, answer: null, aiError: null,
  };
  batch(() => {
    tabs.value = [...tabs.peek(), tab];
    activeId.value = id;
  });
  await load(id, at);
}

export async function closeTab(id: number) {
  const list = tabs.peek();
  const index = list.findIndex((x) => x.id === id);
  const tab = list[index];
  if (!tab) return;
  if (list.length === 1) await newTab(home);
  batch(() => {
    tabs.value = tabs.peek().filter((x) => x.id !== id);
    if (activeId.peek() === id) {
      const rest = tabs.peek();
      activeId.value = rest[Math.min(index, rest.length - 1)].id;
    }
  });
  if (tab.listing !== null) void api.listClose(tab.listing);
  if (tab.scan) void api.scanRelease(tab.scan.scan);
}

export function cycleTab(step: number) {
  const list = tabs.peek();
  const index = list.findIndex((x) => x.id === activeId.peek());
  activeId.value = list[(index + step + list.length) % list.length].id;
}

/**
 * Shows `path`. `select` picks items once listed; `keepNode` keeps an analysis
 * item. `still` refreshes in place, and gives way to anything the user does.
 */
async function load(
  id: number, path: PathKey, select: PathKey[] = [], keepNode = false, still: { cursor?: PathKey } | null = null,
) {
  const tab = getTab(id);
  if (!tab) return;
  const current = begin(id, "list");
  const moved = tab.path !== path;
  // Rows of the old folder must not be usable under the new address.
  if (moved && tab.listing !== null) void api.listClose(tab.listing);
  if (moved && address.peek()?.tab === id) address.value = null;
  if (moved && renaming.peek()?.tab === id) renaming.value = null;
  patch(id, {
    path, loading: true,
    ...(moved ? { listing: null, total: 0, error: null, selected: new Set<number>(), cursor: 0, anchor: 0, contains: null, focus: null, place: null } : {}),
    ...(moved && !keepNode ? { node: null } : {}),
  });
  if (path === THIS_PC) {
    patch(id, { place: thisPc, loading: false });
    drives.value = await api.drives().catch(() => drives.peek());
    return;
  }
  const [place] = await api.places([path]).catch(() => [null]);
  if (!current()) return;
  patch(id, { place });
  void syncFocus(id);

  let opened: { listing: number; total: number } | null = null;
  let error: AppError | null = null;
  try {
    opened = await api.listOpen(path, tab.sort, tab.desc, getTab(id)?.scan?.scan ?? null);
  } catch (e) {
    error = asError(e);
  }
  const locate = async (paths: PathKey[]) =>
    opened && paths.length ? api.listFind(opened.listing, paths).catch(() => []) : [];
  const found = await locate(select);
  const [kept] = still?.cursor === undefined ? [] : await locate([still.cursor]);
  if (!current()) {
    if (opened) void api.listClose(opened.listing);
    return;
  }
  const now = getTab(id)!;
  if (still && (now.selected !== tab.selected || now.cursor !== tab.cursor || handsOn())) {
    if (opened) void api.listClose(opened.listing);
    patch(id, { loading: false });
    outdated.add(id);
    return;
  }
  const old = now.listing;
  const total = opened?.total ?? 0;
  const cursor = still ? (kept ?? Math.max(0, Math.min(tab.cursor, total - 1))) : (found[0] ?? 0);
  patch(id, {
    listing: opened?.listing ?? null, total, error, loading: false, contains: null, still: still !== null,
    selected: new Set(found), cursor, anchor: cursor,
  });
  if (old !== null) void api.listClose(old);
  // A restored or new selection wins over the previously analyzed item.
  const node = getTab(id)?.node;
  if (found.length) await syncNodeFromList(id);
  else if (node) await markInList(id, node);
}

export async function navigate(id: number, path: PathKey, options: { select?: PathKey[]; keepNode?: boolean } = {}) {
  const tab = getTab(id);
  if (!tab) return;
  if (tab.path !== path) patch(id, { back: [...tab.back, tab.path], forward: [] });
  await load(id, path, options.select, options.keepNode);
}

export async function goBack(id: number) {
  const tab = getTab(id);
  const to = tab?.back.at(-1);
  if (!tab || to === undefined) return;
  patch(id, { back: tab.back.slice(0, -1), forward: [tab.path, ...tab.forward] });
  await load(id, to, [tab.path]);
}

export async function goForward(id: number) {
  const tab = getTab(id);
  const to = tab?.forward[0];
  if (!tab || to === undefined) return;
  patch(id, { back: [...tab.back, tab.path], forward: tab.forward.slice(1) });
  await load(id, to);
}

export async function goUp(id: number) {
  const tab = getTab(id);
  if (!tab?.place || tab.path === THIS_PC) return;
  await navigate(id, tab.place.parent ?? THIS_PC, { select: [tab.path] });
}

/** Lists the folder again, keeping the selection by path. */
export async function reload(id: number, select?: PathKey[]) {
  const tab = getTab(id);
  if (!tab) return;
  const keep = select ?? (await selectedPaths(id).catch(() => []));
  await load(id, tab.path, keep);
}

// ---- Changes made by other programs

/** Tabs whose folder has changed. */
const outdated = new Set<number>();
let nextRefresh = 0;

const handsOn = () => held.peek() || renaming.peek() !== null;

async function watchFolders() {
  await listen<PathKey[]>("changed", ({ payload }) => {
    for (const { id, path } of tabs.peek()) if (payload.includes(path)) outdated.add(id);
  });
  let watched = "";
  effect(() => {
    const folders = [...new Set(tabs.value.map((x) => x.path))].filter((p) => p !== THIS_PC);
    const key = JSON.stringify(folders);
    if (key === watched) return;
    watched = key;
    void api.watch(folders).catch(fail);
  });
}

/** Refreshes the visible list in place, when that disturbs nothing. */
async function refreshOutdated() {
  const tab = getTab(activeId.peek());
  if (!tab || !outdated.has(tab.id) || tab.loading || handsOn() || performance.now() < nextRefresh) return;
  const { id, listing, path, total } = tab;
  outdated.delete(id);
  const started = performance.now();
  nextRefresh = Infinity;
  try {
    const keep = await selectedPaths(id);
    const [cursor] = listing === null ? [] : await api.listPaths(listing, [tab.cursor]);
    const now = getTab(id);
    if (now?.listing === listing && now.selected === tab.selected && now.cursor === tab.cursor && !now.loading) {
      await load(id, path, keep, false, { cursor });
    } else {
      outdated.add(id);
    }
  } catch {
    outdated.add(id);
  }
  // A large folder that keeps changing must not be listed all the time.
  nextRefresh = performance.now() + 4 * (performance.now() - started);
  if (getTab(id)?.total !== total) foldersChanged.value++;
}

export async function goToText(id: number, text: string) {
  if (text.trim().toLowerCase() === t("thisPc").toLowerCase()) return navigate(id, THIS_PC);
  const target = await api.resolve(text);
  await navigate(id, target.folder, { select: target.select ? [target.select] : [] });
}

export function editAddress(id: number) {
  const tab = getTab(id);
  if (!tab || address.peek()?.tab === id) return;
  // A path without a text form starts empty instead of showing its key.
  const path = tab.place?.display ?? (tab.path.startsWith("\0") ? "" : tab.path);
  address.value = { tab: id, text: tab.path === THIS_PC ? t("thisPc") : path };
}

export async function setSort(id: number, sort: SortBy) {
  const tab = getTab(id);
  if (!tab) return;
  // Sizes and dates are most useful largest or newest first.
  await sortBy(id, sort, tab.sort === sort ? !tab.desc : sort === "size" || sort === "modified");
}

export async function sortBy(id: number, sort: SortBy, desc: boolean) {
  const tab = getTab(id);
  if (!tab) return;
  const keep = await selectedPaths(id).catch(() => []);
  patch(id, { sort, desc });
  await load(id, tab.path, keep);
}

export async function openRow(id: number, row: Row) {
  if (row.folder) await navigate(id, row.path);
  else await api.openFile(row.path).catch(fail);
}

/** Folders directly inside `path`, for the navigation pane. */
export async function subfolders(path: PathKey): Promise<Row[]> {
  const { listing, total } = await api.listOpen(path, "name", false, null);
  try {
    const folders: Row[] = [];
    while (folders.length < total) {
      // Folders always come first, so the first file ends the search.
      const page = await api.listPage(listing, folders.length, 500, null);
      const found = page.filter((row) => row.folder);
      folders.push(...found);
      if (page.length === 0 || found.length < page.length) break;
    }
    return folders;
  } finally {
    void api.listClose(listing);
  }
}

// ---- Selection

export async function selectedPaths(id: number): Promise<PathKey[]> {
  const tab = getTab(id);
  if (!tab || tab.listing === null || tab.selected.size === 0) return [];
  return api.listPaths(tab.listing, [...tab.selected].sort((a, b) => a - b));
}

export function select(id: number, index: number, how: "one" | "toggle" | "range" | "move") {
  const tab = getTab(id);
  if (!tab || tab.total === 0) return;
  const at = Math.max(0, Math.min(tab.total - 1, index));
  if (how === "move") return patch(id, { cursor: at, still: false });
  let selected = new Set<number>();
  let anchor = at;
  if (how === "toggle") {
    selected = new Set(tab.selected);
    if (!selected.delete(at)) selected.add(at);
  } else if (how === "range") {
    anchor = tab.anchor;
    for (let i = Math.min(anchor, at); i <= Math.max(anchor, at); i++) selected.add(i);
  } else {
    selected.add(at);
  }
  patch(id, { selected, anchor, cursor: at, still: false, contains: null });
  void syncNodeFromList(id);
}

/** Selects everything a selection rectangle touches, on top of `base`. */
export function selectWithin(id: number, hits: number[], base: ReadonlySet<number>, toggle: boolean) {
  const selected = new Set(base);
  for (const i of hits) {
    if (toggle && base.has(i)) selected.delete(i);
    else selected.add(i);
  }
  const at = hits.length ? { cursor: hits[0], anchor: hits[0] } : {};
  patch(id, { selected, ...at, still: true, contains: null });
  void syncNodeFromList(id);
}

export function clearSelection(id: number) {
  const tab = getTab(id);
  if (!tab || (tab.selected.size === 0 && tab.contains === null)) return;
  patch(id, { selected: new Set(), contains: null });
  void syncNodeFromList(id);
}

export function selectAll(id: number) {
  const tab = getTab(id);
  if (!tab) return;
  patch(id, { selected: new Set(Array.from({ length: tab.total }, (_, i) => i)), contains: null, node: null });
}

async function syncNodeFromList(id: number) {
  const current = begin(id, "node");
  const tab = getTab(id);
  if (!tab?.scan) return;
  if (tab.selected.size !== 1) return patch(id, { node: null });
  try {
    const [path] = await selectedPaths(id);
    const node = path === undefined ? null : await api.scanLocate(tab.scan.scan, path);
    if (current() && getTab(id)?.scan?.scan === tab.scan.scan) patch(id, { node });
  } catch {
    if (current()) patch(id, { node: null });
  }
}

/** Selects the node's own row, or only highlights the row that contains it. */
async function markInList(id: number, node: Located) {
  const tab = getTab(id);
  if (!tab || tab.listing === null) return;
  const [row] = await api.listFind(tab.listing, [node.path]).catch(() => []);
  const now = getTab(id);
  if (now?.listing !== tab.listing || now.node?.id !== node.id || now.node.scan !== node.scan) return;
  if (row !== undefined && node.folder === now.path) {
    patch(id, { selected: new Set([row]), cursor: row, anchor: row, contains: null });
  } else {
    patch(id, { selected: new Set(), contains: row ?? null, ...(row === undefined ? {} : { cursor: row }) });
  }
}

/** Selects a scanned item in the list, tree and chart at once. */
export async function selectNode(id: number, node: number) {
  const scan = getTab(id)?.scan?.scan;
  if (scan === undefined) return;
  const current = begin(id, "node");
  try {
    const located = await api.scanNode(scan, node);
    if (!current() || getTab(id)?.scan?.scan !== scan) return;
    patch(id, { node: located, selected: new Set(), still: false, contains: null });
    await markInList(id, located);
  } catch (e) {
    fail(e);
  }
}

/** Folders open; files are shown selected inside their folder. */
export async function enterNode(id: number, node: number) {
  const scan = getTab(id)?.scan?.scan;
  if (scan === undefined) return;
  const current = begin(id, "node");
  try {
    const located = await api.scanNode(scan, node);
    if (!current() || getTab(id)?.scan?.scan !== scan) return;
    if (located.kind === "dir") {
      patch(id, { node: null });
      await navigate(id, located.path);
    } else if (located.folder) {
      patch(id, { node: located });
      await navigate(id, located.folder, { keepNode: true });
    }
  } catch (e) {
    fail(e);
  }
}

// ---- Analysis

async function syncFocus(id: number) {
  const tab = getTab(id);
  if (!tab?.scan || tab.path === THIS_PC) return patch(id, { focus: null });
  const current = begin(id, "focus");
  const { scan } = tab.scan;
  const focus = await api.scanLocate(scan, tab.path).catch(() => null);
  const now = getTab(id);
  if (current() && now?.scan?.scan === scan && now.path === tab.path) patch(id, { focus });
}

export async function startScan(id: number, path?: PathKey) {
  const tab = getTab(id);
  if (!tab || (path ?? tab.path) === THIS_PC) return;
  const current = begin(id, "scan");
  try {
    const summary = await api.scanStart(path ?? tab.path);
    if (!current()) {
      void api.scanRelease(summary.scan);
      return;
    }
    // Swap results in one step, so a rescan does not blank the view.
    const at = getTab(id)?.path;
    const focus = at === undefined ? null : await api.scanLocate(summary.scan, at).catch(() => null);
    if (!current()) {
      void api.scanRelease(summary.scan);
      return;
    }
    const old = getTab(id)?.scan;
    patch(id, { scan: summary, focus: getTab(id)?.path === at ? focus : null, node: null, contains: null });
    if (old) void api.scanRelease(old.scan);
    await syncFocus(id);
    // Polling only notices scans that take longer.
    if (summary.status !== "running") await resort(id);
  } catch (e) {
    if (current()) fail(e);
  }
}

export async function cancelScan(id: number) {
  const scan = getTab(id)?.scan?.scan;
  if (scan === undefined) return;
  try {
    const summary = await api.scanCancel(scan);
    if (getTab(id)?.scan?.scan === scan) patch(id, { scan: summary });
    tick.value++;
    await resort(id);
  } catch (e) {
    fail(e);
  }
}

/** Puts folders in order again after their sizes have changed. */
async function resort(id: number) {
  if (getTab(id)?.sort === "size") await reload(id);
}

/** The list shows the largest items first during the analysis. */
export async function toggleAnalysis(id: number) {
  const tab = getTab(id);
  if (!tab || tab.path === THIS_PC) return;
  const { sort, desc, order } = tab;
  if (tab.analysis) {
    patch(id, { analysis: false, order: null });
    // Unless the user has chosen another order since.
    if (order && sort === "size" && desc) await sortBy(id, order.sort, order.desc);
    return;
  }
  patch(id, { analysis: true, order: { sort, desc } });
  await Promise.all([sortBy(id, "size", true), tab.scan ? null : startScan(id)]);
}

/** Shows the first of the items that a chart combines, in its own folder. */
export async function showOther(id: number, { parent, offset }: Pick<ArcData, "parent" | "offset">) {
  const scan = getTab(id)?.scan?.scan;
  if (scan === undefined) return;
  const current = begin(id, "node");
  try {
    const [folder, page] = await Promise.all([api.scanNode(scan, parent), api.scanChildren(scan, parent, offset, 1)]);
    const first = page.rows[0] && (await api.scanNode(scan, page.rows[0].id));
    if (!current() || getTab(id)?.scan?.scan !== scan) return;
    patch(id, { node: null, sort: "size", desc: true });
    if (getTab(id)?.path === folder.path) await reload(id, []);
    else await navigate(id, folder.path);
    const tab = getTab(id);
    if (!first || tab?.path !== folder.path || tab.listing === null) return;
    const [row] = await api.listFind(tab.listing, [first.path]);
    if (row === undefined || getTab(id)?.listing !== tab.listing) return;
    // Only the cursor moves there: nothing was chosen to work on.
    patch(id, { cursor: row, anchor: row, still: false });
    topRow.value = { tab: id, row };
  } catch (e) {
    fail(e);
  }
}

/** Follows running scans in every tab. Replies for replaced scans are dropped. */
async function poll() {
  for (;;) {
    await new Promise((r) => setTimeout(r, 250));
    void refreshOutdated();
    for (const { id, scan } of tabs.peek()) {
      if (scan?.status !== "running") continue;
      try {
        const summary = await api.scanSummary(scan.scan);
        const now = getTab(id)?.scan;
        if (now?.scan !== summary.scan || now.status !== "running") continue;
        patch(id, { scan: summary });
        if (summary.status !== "running") await resort(id);
      } catch {
        // Released while the request was in flight.
      }
      // The folder may have been found only now, in any tab.
      await syncFocus(id);
      if (id === activeId.peek()) {
        await refreshNode(id);
        tick.value++;
      }
    }
  }
}

async function refreshNode(id: number) {
  const tab = getTab(id);
  if (!tab?.node || !tab.scan) return;
  const { scan, id: node } = tab.node;
  const fresh = await api.scanNode(scan, node).catch(() => null);
  const now = getTab(id)?.node;
  if (fresh && now?.id === node && now.scan === scan) patch(id, { node: fresh });
}

async function refreshSummaries() {
  for (const { id, scan } of tabs.peek()) {
    if (!scan) continue;
    const summary = await api.scanSummary(scan.scan).catch(() => null);
    if (summary && getTab(id)?.scan?.scan === summary.scan) patch(id, { scan: summary });
  }
}

/** Slices outside the current scan and folder must not be drawn. */
export function chartMatches(tab: Tab, chart: ChartData | null): chart is ChartData {
  return chart !== null && chart.scan === tab.scan?.scan && chart.focus.id === tab.focus?.id;
}

// ---- File operations

/** Shows the results, and selects what is new if the tab still shows `dest`. */
async function finish(id: number, report: Report, dest: PathKey | null) {
  const created = report.created.length ? report.created : undefined;
  await Promise.all(tabs.peek().map((x) => reload(x.id, x.id === id && x.path === dest ? created : undefined)));
  foldersChanged.value++;
  await refreshSummaries();
  drives.value = await api.drives().catch(() => drives.peek());
  history.value = await api.historyAvailable().catch(() => history.peek());
  if (report.failures.length || report.skipped) dialog.value = { type: "report", report };
  else if (report.cancelled) notify(t("cancelled", report.done));
}

/** Runs an operation, and follows it if it takes longer than a moment. */
async function track(id: number, kind: Job["kind"], run: () => Promise<Report>): Promise<Report> {
  let samples: { at: number; copied: number }[] = [];
  let running = true;
  const follow = async () => {
    const status = await api.jobStatus(id).catch(() => null);
    if (!running || !status) return;
    const now = { at: performance.now(), copied: status.copied };
    samples = [...samples.filter((x) => now.at - x.at < 5000), now];
    const [first] = samples;
    const speed = now.at - first.at > 900 ? ((now.copied - first.copied) / (now.at - first.at)) * 1000 : null;
    job.value = { id, kind, status, speed, stopping: job.peek()?.stopping ?? false };
  };
  const timer = window.setInterval(() => void follow(), 300);
  try {
    return await run();
  } finally {
    running = false;
    clearInterval(timer);
    job.value = null;
  }
}

export function stopJob() {
  const now = job.peek();
  if (!now) return;
  job.value = { ...now, stopping: true };
  void api.jobCancel(now.id).catch(fail);
}

/** Only one operation runs at a time. */
async function working(task: () => Promise<void>) {
  // Most are over in a moment, and keys pressed meanwhile must not get lost.
  for (let i = 0; i < 40 && busy.peek() && !job.peek(); i++) await new Promise((r) => setTimeout(r, 25));
  if (busy.peek() || dialog.peek()) return;
  busy.value = true;
  try {
    await task();
  } catch (e) {
    fail(e);
  } finally {
    busy.value = false;
  }
}

/** Like Explorer, creates the folder first and then asks for its name. */
export async function createFolder(id: number) {
  const parent = getTab(id)?.path;
  if (parent === undefined || parent === THIS_PC) return;
  let created = false;
  await working(async () => {
    await finish(id, await api.createFolder(parent, t("newFolder")), parent);
    created = getTab(id)?.path === parent;
  });
  if (created) await startRename(id);
}

/** Edits the name of the selected item in the list. */
export async function startRename(id: number) {
  const tab = getTab(id);
  if (!tab || tab.listing === null || tab.selected.size !== 1 || busy.peek() || handsOn()) return;
  const [index] = tab.selected;
  const [row] = await api.listPage(tab.listing, index, 1, null).catch(() => []);
  const now = getTab(id);
  if (!row || now?.listing !== tab.listing || now.selected !== tab.selected || activeId.peek() !== id) return;
  patch(id, { cursor: index, still: false });
  renaming.value = { tab: id, row, text: row.name };
}

/**
 * Enter selects the renamed item, or edits again if the name cannot be used.
 * Otherwise the user has clicked elsewhere, which already changed the selection.
 */
export async function endRename(name: string | null, entered = false) {
  const edit = renaming.peek();
  if (!edit) return;
  renaming.value = null;
  const { tab: id, row } = edit;
  const folder = getTab(id)?.path;
  if (name === null || name === "" || name === row.name || folder === undefined) return;
  await working(async () => {
    try {
      await finish(id, await api.rename(row.path, name), entered ? folder : null);
    } catch (e) {
      if (entered && getTab(id)?.path === folder && activeId.peek() === id) renaming.value = { ...edit, text: name };
      throw e;
    }
  });
}

async function readClipboard() {
  clipboard.value = await api.clipboardRead().catch(() => null);
}

export async function toClipboard(id: number, mode: Mode) {
  try {
    const paths = await selectedPaths(id);
    if (!paths.length) return;
    await api.clipboardWrite(paths, mode);
    clipboard.value = { mode, paths };
  } catch (e) {
    fail(e);
  }
}

/** Into the open folder, unless another one is given. */
export async function paste(id: number, dest = getTab(id)?.path) {
  await readClipboard();
  const clip = clipboard.peek();
  if (!clip || dest === undefined || dest === THIS_PC) return;
  await transfer(id, clip.paths, dest, clip.mode, clip.mode === "move" ? clip.paths : null);
}

/** Copies or moves files, and asks first if any of them need a decision. */
export function transfer(id: number, sources: PathKey[], dest: PathKey, mode: Mode, cut: PathKey[] | null = null) {
  return working(async () => {
    const { token, plan } = await api.planPaste(sources, dest, mode);
    if (plan.recyclesSources || plan.items.some((x) => x.conflict)) {
      dialog.value = { type: "paste", token, plan, cut };
    } else {
      await runPlan(id, token, mode, "skip", dest, cut);
    }
  });
}

export function createShortcuts(id: number, targets: PathKey[], dest: PathKey) {
  return working(async () => finish(id, await api.createShortcuts(targets, dest, t("shortcutName")), dest));
}

export function askTrash(id: number) {
  return working(async () => {
    const targets = await selectedPaths(id);
    if (!targets.length) return;
    const { token, plan } = await api.planTrash(targets);
    dialog.value = { type: "trash", token, plan };
  });
}

async function runPlan(
  id: number, token: number, kind: Job["kind"], onConflict: OnConflict, dest: PathKey | null, cut: PathKey[] | null,
) {
  const report = await track(token, kind, () => api.runPlan(token, onConflict));
  if (cut && !report.cancelled) {
    await api.clipboardClear(cut).catch(fail);
    await readClipboard();
  }
  await finish(id, report, dest);
}

export function confirmPlan(d: Extract<Dialog, { type: "paste" | "trash" }>, onConflict: OnConflict) {
  dialog.value = null;
  const id = activeId.peek();
  if (d.type === "trash") return working(() => runPlan(id, d.token, "trash", onConflict, null, null));
  return working(() => runPlan(id, d.token, d.plan.mode, onConflict, d.plan.dest, d.cut));
}

export function discardPlan(token: number) {
  dialog.value = null;
  void api.discardPlan(token);
}

/** Asks first if this takes anything away. */
export function undo(redo: boolean) {
  return working(async () => {
    const preview = await api.historyPreview(redo);
    if (!preview) return;
    if (preview.recycles.length) dialog.value = { type: "undo", preview, redo };
    else await runUndo(preview, redo);
  });
}

async function runUndo({ id }: Preview, redo: boolean) {
  const report = await track(id, redo ? "redo" : "undo", () => api.historyRun(id, redo));
  await finish(activeId.peek(), report, null);
}

export function confirmUndo(preview: Preview, redo: boolean) {
  dialog.value = null;
  return working(() => runUndo(preview, redo));
}

// ---- Explorer's own menu

/** The selected items, or the folder itself if nothing is selected. */
async function menuTarget(id: number): Promise<MenuTarget | null> {
  const tab = getTab(id);
  if (!tab || tab.path === THIS_PC) return null;
  const items = await selectedPaths(id);
  return items.length ? { items } : { background: tab.path };
}

export async function showProperties(id: number) {
  try {
    const target = await menuTarget(id);
    if (target) await api.properties(target);
  } catch (e) {
    fail(e);
  }
}

/** The position is in the page. `extended` adds what Explorer shows with Shift. */
export async function shellMenu(id: number, x: number, y: number, extended = false) {
  try {
    const target = await menuTarget(id);
    if (!target) return;
    const at = { x: Math.round(x * devicePixelRatio), y: Math.round(y * devicePixelRatio), extended };
    await afterMenu(id, target, await api.shellMenu(target, at));
  } catch (e) {
    fail(e);
  }
}

async function afterMenu(id: number, target: MenuTarget, chosen: Chosen) {
  if (typeof chosen === "string") return;
  if ("created" in chosen) {
    await reload(id, [chosen.created]);
    return startRename(id);
  }
  if ("background" in target) return chosen.own === "newFolder" ? createFolder(id) : undefined;
  // The command is for what the menu was opened on, whatever is selected now.
  const folder = getTab(id)?.path;
  const now = await selectedPaths(id);
  if (now.length !== target.items.length || now.some((path, i) => path !== target.items[i])) {
    return notify(t("selectionChanged"));
  }
  const commands: Record<MenuCommand, () => unknown> = {
    open: () => openSelected(id),
    cut: () => toClipboard(id, "move"),
    copy: () => toClipboard(id, "copy"),
    paste: () => paste(id, target.items[0]),
    link: () => folder !== undefined && createShortcuts(id, target.items, folder),
    delete: () => askTrash(id),
    rename: () => startRename(id),
    newFolder: () => createFolder(id),
  };
  await commands[chosen.own]();
}

/** One folder opens here. Several open in new tabs, next to their files. */
async function openSelected(id: number) {
  const tab = getTab(id);
  if (!tab || tab.listing === null) return;
  const { listing } = tab;
  const pages = await Promise.all([...tab.selected].map((i) => api.listPage(listing, i, 1, null)));
  const rows = pages.flat();
  if (rows.length === 1) return openRow(id, rows[0]);
  for (const row of rows) await (row.folder ? newTab(row.path) : openRow(id, row));
}

// ---- AI

export async function ask(id: number, question: string) {
  const tab = getTab(id);
  if (!tab?.scan || !tab.focus || !question.trim()) return;
  const current = begin(id, "ask");
  patch(id, { asking: true, question, answer: null, aiError: null });
  try {
    const answer = await api.aiAsk(tab.scan.scan, tab.focus.id, question, locale.peek() === "ko");
    if (current()) patch(id, { answer, asking: false });
  } catch (e) {
    if (current()) patch(id, { aiError: asError(e), asking: false });
  }
}

/** Checks the disk before pointing at an item from an answer. */
export async function showAnswerItem(id: number, scan: number, node: number) {
  if (getTab(id)?.scan?.scan !== scan) return notify(t("aiOutdated"));
  try {
    const presence = await api.scanPresence(scan, node);
    if (presence === "missing") notify(t("aiMissing"));
    else if (presence === "changed") notify(t("aiChanged"));
  } catch (e) {
    fail(e);
  }
  await selectNode(id, node);
}
