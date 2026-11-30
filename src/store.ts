import { batch, signal } from "@preact/signals";
import { api } from "./api";
import type {
  Answer, AppError, ChartData, Drive, Located, Mode, OnConflict, PastePlan, PathKey, Place, Report, Row, Settings,
  SortBy, Summary, TrashPlan,
} from "./api";
import { errorText, locale, t } from "./i18n";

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
  /**
   * Row that contains the analyzed item, when that item is deeper. It is only
   * highlighted: it must never become the target of a file operation.
   */
  contains: number | null;
  analysis: boolean;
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
  | { type: "name"; title: string; initial: string; stem: boolean; submit: (name: string) => Promise<void> }
  | { type: "trash"; token: number; plan: TrashPlan }
  | { type: "paste"; token: number; plan: PastePlan }
  | { type: "report"; report: Report }
  | { type: "issues"; scan: number; total: number };

export const tabs = signal<Tab[]>([]);
export const activeId = signal(0);
export const settings = signal<Settings | null>(null);
export const drives = signal<Drive[]>([]);
export const favorites = signal<Place[]>([]);
export const clipboard = signal<{ mode: Mode; paths: PathKey[] } | null>(null);
export const dialog = signal<Dialog | null>(null);
export const toast = signal<string | null>(null);
export const busy = signal(false);
/**
 * Address being edited. Kept here, not in the address bar, so a shortcut
 * pressed before a new tab is drawn still works.
 */
export const address = signal<{ tab: number; text: string } | null>(null);
/** Rises when live scan data should be fetched again. */
export const tick = signal(0);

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
  batch(() => {
    settings.value = boot.settings;
    drives.value = boot.drives;
  });
  favorites.value = await api.places(boot.settings.favorites ?? []);
  await newTab();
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
  if (!s) return;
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
    sort: "name", desc: false, selected: new Set(), anchor: 0, cursor: 0, contains: null, analysis: false,
    scan: null, focus: null, node: null, question: "", asking: false, answer: null, aiError: null,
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

/** Shows `path`. `select` picks items once listed; `node` keeps an analysis item. */
async function load(id: number, path: PathKey, select: PathKey[] = [], keepNode = false) {
  const tab = getTab(id);
  if (!tab) return;
  const current = begin(id, "list");
  const moved = tab.path !== path;
  // Rows of the old folder must not be usable under the new address.
  if (moved && tab.listing !== null) void api.listClose(tab.listing);
  if (moved && address.peek()?.tab === id) address.value = null;
  patch(id, {
    path, loading: true,
    ...(moved ? { listing: null, total: 0, error: null, selected: new Set<number>(), cursor: 0, anchor: 0, contains: null, focus: null, place: null } : {}),
    ...(moved && !keepNode ? { node: null } : {}),
  });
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
  const found = opened && select.length ? await api.listFind(opened.listing, select).catch(() => []) : [];
  if (!current()) {
    if (opened) void api.listClose(opened.listing);
    return;
  }
  const old = getTab(id)?.listing ?? null;
  patch(id, {
    listing: opened?.listing ?? null, total: opened?.total ?? 0, error, loading: false, contains: null,
    selected: new Set(found), cursor: found[0] ?? 0, anchor: found[0] ?? 0,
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
  if (tab?.place?.parent) await navigate(id, tab.place.parent, { select: [tab.path] });
}

/** Lists the folder again, keeping the selection by path. */
export async function reload(id: number, select?: PathKey[]) {
  const tab = getTab(id);
  if (!tab) return;
  const keep = select ?? (await selectedPaths(id).catch(() => []));
  await load(id, tab.path, keep);
}

export async function goToText(id: number, text: string) {
  const target = await api.resolve(text);
  await navigate(id, target.folder, { select: target.select ? [target.select] : [] });
}

export function editAddress(id: number) {
  const tab = getTab(id);
  if (!tab || address.peek()?.tab === id) return;
  // A path without a text form starts empty instead of showing its key.
  address.value = { tab: id, text: tab.place?.display ?? (tab.path.startsWith("\0") ? "" : tab.path) };
}

export async function setSort(id: number, sort: SortBy) {
  const tab = getTab(id);
  if (!tab) return;
  // Sizes and dates are most useful largest or newest first.
  const desc = tab.sort === sort ? !tab.desc : sort === "size" || sort === "modified";
  const keep = await selectedPaths(id).catch(() => []);
  patch(id, { sort, desc });
  await load(id, tab.path, keep);
}

export async function openRow(id: number, row: Row) {
  if (row.folder) await navigate(id, row.path);
  else await api.openFile(row.path).catch(fail);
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
  if (how === "move") return patch(id, { cursor: at });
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
  patch(id, { selected, anchor, cursor: at, contains: null });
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
    patch(id, { node: located, selected: new Set(), contains: null });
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
  if (!tab?.scan) return patch(id, { focus: null });
  const current = begin(id, "focus");
  const { scan } = tab.scan;
  const focus = await api.scanLocate(scan, tab.path).catch(() => null);
  const now = getTab(id);
  if (current() && now?.scan?.scan === scan && now.path === tab.path) patch(id, { focus });
}

export async function startScan(id: number, path?: PathKey) {
  const tab = getTab(id);
  if (!tab) return;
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
  } catch (e) {
    fail(e);
  }
}

export async function toggleAnalysis(id: number) {
  const tab = getTab(id);
  if (!tab) return;
  patch(id, { analysis: !tab.analysis });
  if (tab.analysis || tab.focus) return;
  if (!tab.scan) await startScan(id);
}

/** Follows running scans in every tab. Replies for replaced scans are dropped. */
async function poll() {
  for (;;) {
    await new Promise((r) => setTimeout(r, 250));
    for (const { id, scan } of tabs.peek()) {
      if (scan?.status !== "running") continue;
      try {
        const summary = await api.scanSummary(scan.scan);
        const now = getTab(id)?.scan;
        if (now?.scan !== summary.scan || now.status !== "running") continue;
        patch(id, { scan: summary });
        if (summary.status !== "running" && getTab(id)?.sort === "size") await reload(id);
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

async function finish(id: number, report: Report) {
  const here = getTab(id)?.path;
  await Promise.all(tabs.peek().map((x) => reload(x.id, x.id === id && x.path === here ? report.created : undefined)));
  await refreshSummaries();
  drives.value = await api.drives().catch(() => drives.peek());
  if (report.failures.length || report.skipped) dialog.value = { type: "report", report };
}

async function working(task: () => Promise<void>) {
  if (busy.peek()) return;
  busy.value = true;
  try {
    await task();
  } catch (e) {
    fail(e);
  } finally {
    busy.value = false;
  }
}

export function askNewFolder(id: number) {
  const parent = getTab(id)?.path;
  if (parent === undefined) return;
  dialog.value = {
    type: "name", title: t("newFolder"), initial: t("newFolder"), stem: false,
    submit: async (name) => finish(id, await api.createFolder(parent, name)),
  };
}

export async function askRename(id: number) {
  const tab = getTab(id);
  if (!tab || tab.listing === null || tab.selected.size !== 1) return;
  const [index] = tab.selected;
  const [row] = await api.listPage(tab.listing, index, 1, null).catch(() => []);
  if (!row) return;
  dialog.value = {
    type: "name", title: t("rename"), initial: row.name, stem: !row.folder,
    submit: async (name) => finish(id, await api.rename(row.path, name)),
  };
}

export async function toClipboard(id: number, mode: Mode) {
  const paths = await selectedPaths(id).catch(() => []);
  if (paths.length) clipboard.value = { mode, paths };
}

export function paste(id: number) {
  const clip = clipboard.peek();
  const tab = getTab(id);
  if (!clip || !tab) return Promise.resolve();
  return working(async () => {
    const { token, plan } = await api.planPaste(clip.paths, tab.path, clip.mode);
    if (plan.recyclesSources || plan.items.some((x) => x.conflict)) {
      dialog.value = { type: "paste", token, plan };
    } else {
      await runPlan(id, token, "skip", clip.mode === "move");
    }
  });
}

export function askTrash(id: number) {
  return working(async () => {
    const targets = await selectedPaths(id);
    if (!targets.length) return;
    const { token, plan } = await api.planTrash(targets);
    dialog.value = { type: "trash", token, plan };
  });
}

async function runPlan(id: number, token: number, onConflict: OnConflict, clear: boolean) {
  const report = await api.runPlan(token, onConflict);
  if (clear) clipboard.value = null;
  await finish(id, report);
}

export function confirmPlan(token: number, onConflict: OnConflict, clear: boolean) {
  dialog.value = null;
  return working(() => runPlan(activeId.peek(), token, onConflict, clear));
}

export function discardPlan(token: number) {
  dialog.value = null;
  void api.discardPlan(token);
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
