import { effect, signal } from "@preact/signals";
import { api } from "./api";
import type { CompareMark, CompareOptions, CompareView, PathKey, Row, Side, SyncAction, SyncDirection, SyncPick, SyncPlan } from "./api";
import { t } from "./i18n";
import { selectedRows } from "./selectedRows";
import { showSplit } from "./split";
import {
  activeId, asError, busy, compareViews, comparing, dialog, fail, finish, getTab, inFolder, navigate, notify, openComparison, panes, reload, tabs, track, working,
} from "./store";
import type { Comparing, Tab } from "./store";

const OPTIONS = "compareOptions";

function savedOptions(by: CompareOptions["by"]): CompareOptions {
  try {
    // A previously saved quick comparison must never override a content scan.
    return { by, ignoreHour: JSON.parse(localStorage.getItem(OPTIONS) ?? "{}")?.ignoreHour === true };
  } catch {
    return { by, ignoreHour: false };
  }
}

const samePath = (a: PathKey, b: PathKey) => a.toLowerCase() === b.toLowerCase();

/** How a row compares, by its name. */
export const markOf = (view: CompareView | undefined, name: string): CompareMark | null => view?.items[name.toLowerCase()] ?? null;

/** What each step does until the user changes it: a conflict is left alone. */
export const firstChoices = (plan: SyncPlan): (Side | null)[] => plan.steps.map((s) => (s.conflict ? null : s.to[0]));

export const picksOf = (choices: readonly (Side | null)[]): SyncPick[] =>
  choices.flatMap((to, step) => (to ? [{ step, to }] : []));

const other = (side: Side): Side => (side === "left" ? "right" : "left");
const at = (side: Side) => (side === "left" ? 0 : 1);

/** How many items each action takes and the bytes it copies, or sends to the Recycle Bin. */
export function syncTotals(plan: SyncPlan, choices: readonly (Side | null)[]): Record<SyncAction, { count: number; bytes: number }> {
  const totals = { copy: { count: 0, bytes: 0 }, replace: { count: 0, bytes: 0 }, remove: { count: 0, bytes: 0 } };
  plan.steps.forEach((step, i) => {
    const to = choices[i];
    if (!to) return;
    const size = step.sizes[at(step.action === "remove" ? to : other(to))] ?? 0;
    totals[step.action].count++;
    totals[step.action].bytes += size;
  });
  return totals;
}

function release(now: Comparing | null) {
  if (now?.id !== null && now?.id !== undefined) void api.compareRelease(now.id);
}

function update(change: Partial<Comparing>) {
  const now = comparing.peek();
  if (now) comparing.value = { ...now, ...change };
}

/** Lists the panes again, so that "Differences only" applies to them as it is now. */
function relist(ids: readonly number[] = panes.peek() ?? []) {
  for (const id of ids) void reload(id);
}

/** Refresh the original roots after saving, even when browsing a subfolder. */
async function compare(original?: Comparing["roots"]) {
  const now = comparing.peek();
  const ids = panes.peek();
  if (!now || !ids) return;
  const [left, right] = ids.map(getTab);
  release(now);
  compareViews.value = new Map();
  const roots = original ?? (left && right && inFolder(left) && inFolder(right) ? [left.path, right.path] as const : null);
  if (!roots) {
    comparing.value = { ...now, id: null, roots: null, summary: null, error: { code: "notADirectory", detail: "" } };
    return;
  }
  const job = await api.agentStart();
  if (!comparing.peek() || panes.peek() !== ids) return;
  comparing.value = { ...now, id: null, roots: null, summary: null, job, error: null };
  try {
    const { id, summary } = await track(job, "compare", () => api.compareFolders(job, roots[0], roots[1], now.options));
    if (comparing.peek()?.job !== job) return void api.compareRelease(id);
    update({ id, summary, roots, job: null });
    if (comparing.peek()?.differencesOnly) relist();
  } catch (e) {
    const error = asError(e);
    if (comparing.peek()?.job === job) update({ job: null, error: error.code === "cancelled" ? null : error });
  }
}

export const compareNow = () => working(compare);

export function showResults() {
  const now = comparing.peek();
  if (now?.id != null && now.roots && !dialog.peek()) dialog.value = { type: "compareResults", id: now.id, roots: now.roots };
}

export async function refreshResults(by?: CompareOptions["by"]) {
  const now = comparing.peek();
  const reopen = dialog.peek()?.type === "compareResults";
  if (reopen) dialog.value = null;
  if (!now?.roots) return;
  if (by) saveOptions({ ...now.options, by });
  await working(() => compare(now.roots));
  if (reopen) showResults();
}

async function startCompare(by: CompareOptions["by"] = "content") {
  comparing.value = {
    id: null, roots: null, summary: null, options: savedOptions(by), differencesOnly: false, mirror: false, job: null, error: null,
  };
  await compareNow();
}

export function stopCompare() {
  const now = comparing.peek();
  if (!now) return;
  if (now.job !== null) void api.jobCancel(now.job);
  release(now);
  // The split may be gone already, and its tabs still list only differences.
  const shown = [...new Set([...compareViews.peek().keys(), ...(panes.peek() ?? [])])];
  comparing.value = null;
  compareViews.value = new Map();
  if (now.differencesOnly) relist(shown);
}

function splitFolders() {
  const [left, right] = panes.peek()?.map(getTab) ?? [];
  return left && right && inFolder(left) && inFolder(right) && left.path !== right.path
    ? [left.path, right.path] as const : null;
}

export function toggleCompare() {
  if (comparing.peek()) return stopCompare();
  if (busy.peek() || dialog.peek()) return;
  return splitFolders() ? startCompare() : chooseFolders(getTab(activeId.peek()));
}

function saveOptions(options: CompareOptions) {
  update({ options });
  try {
    localStorage.setItem(OPTIONS, JSON.stringify({ ignoreHour: options.ignoreHour }));
  } catch {
    // The current comparison can still use these options.
  }
}

export function setCompareOptions(options: CompareOptions) {
  saveOptions(options);
  void compareNow();
}

export function setDifferencesOnly(on: boolean) {
  update({ differencesOnly: on });
  relist();
}

export const setMirror = (mirror: boolean) => update({ mirror });

/** Opens the split view with `path` in the other pane, and compares it with this one. */
export async function compareWith(path: PathKey) {
  if (busy.peek() || dialog.peek()) return;
  stopCompare();
  const ids = await showSplit();
  if (!ids) return;
  const other = ids.find((id) => id !== activeId.peek()) ?? ids[1];
  await navigate(other, path);
  if (panes.peek() === ids && getTab(other)?.path === path) await startCompare();
}

/** Keep one item while navigating to the other, including in another tab. */
export const compareFirst = signal<Row | null>(null);

export async function comparePair(left: Row, right: Row) {
  if (left.path === right.path || left.kind !== right.kind || left.kind === "link") return notify(t("comparePickPair"));
  if (left.cloud === "online" || right.cloud === "online") return notify(t("compareLocal"));
  if (dialog.peek()) return;
  if (!left.folder) {
    openComparison([left, right]);
    return;
  }
  await comparePaths(left.path, right.path);
}

export async function comparePaths(left: PathKey, right: PathKey, by: CompareOptions["by"] = "content") {
  if (busy.peek() || dialog.peek()) return;
  stopCompare();
  const ids = await showSplit();
  if (!ids) return;
  await Promise.all([left, right].map((path, i) => {
    const tab = getTab(ids[i]);
    if (tab && (tab.path !== path || tab.query)) return navigate(tab.id, path);
  }));
  const roots = splitFolders();
  if (panes.peek() !== ids || roots?.[0] !== left || roots[1] !== right) return;
  await startCompare(by);
  showResults();
}

function selection(tab: Tab) {
  if (tab.selected.size === 2) return [tab];
  const ids = panes.peek();
  const both = ids?.map(getTab);
  return ids?.includes(tab.id) && both?.every((x): x is Tab => x?.selected.size === 1) ? both : [];
}

export const canCompareSelection = (tab: Tab) => selection(tab).length > 0;

async function selectedPair(tab: Tab) {
  const picked = selection(tab);
  const rows = (await Promise.all(picked.map(({ listing, selected }) => listing === null ? [] :
    selectedRows([...selected], (at, n) => api.listPage(listing, at, n, null))))).flat();
  if (picked.some(x => getTab(x.id)?.listing !== x.listing || getTab(x.id)?.selected !== x.selected)) return;
  return rows;
}

export async function chooseFolders(tab?: Tab) {
  if (dialog.peek() || busy.peek()) return;
  const path = (x?: Tab) => x && inFolder(x) && !x.path.startsWith("\0") ? x.path : "";
  const ids = panes.peek();
  let left = path(ids ? getTab(ids[0]) : tab);
  let right = ids ? path(getTab(ids[1])) : path(tabs.peek().find(x => path(x) && x.path !== left));
  if (tab && canCompareSelection(tab)) {
    try {
      const rows = await selectedPair(tab);
      if (!rows || dialog.peek()) return;
      if (rows.length === 2 && rows.every(x => x.kind === "dir" && !x.path.startsWith("\0"))) {
        [left, right] = rows.map(x => x.path);
      }
    } catch (e) {
      return fail(e);
    }
  }
  dialog.value = { type: "compareFolders", left, right: left === right ? "" : right };
}

export async function compareContents(tab: Tab) {
  if (canCompareSelection(tab)) return compareSelection(tab);
  const roots = splitFolders();
  if (roots) return comparePaths(...roots);
  return chooseFolders(tab);
}

export async function compareSelection(tab: Tab) {
  try {
    const rows = await selectedPair(tab);
    if (!rows) return;
    if (rows.length !== 2) return notify(t("comparePickPair"));
    await comparePair(rows[0], rows[1]);
  } catch (e) {
    fail(e);
  }
}

/** Shows what a sync would do. Nothing runs until the user confirms it. */
export const askSync = (direction: SyncDirection) =>
  working(async () => {
    const now = comparing.peek();
    if (now?.id === null || now?.id === undefined) return;
    const { token, plan } = await api.planSync(now.id, direction, now.mirror && direction !== "both");
    if (plan.steps.length) {
      dialog.value = { type: "sync", token, plan };
      return;
    }
    void api.discardPlan(token);
    notify(plan.online ? t("syncOnlyOnline", plan.online) : t("syncNothing"));
  });

export function confirmSync(token: number, picks: SyncPick[]) {
  dialog.value = null;
  return working(async () => {
    const report = await track(token, "sync", () => api.runSync(token, picks));
    await finish(activeId.peek(), report, null);
    await compare();
  });
}

/**
 * Keeps the marks of both panes up to date, and the other pane in step: a
 * pane that opens a folder of the comparison takes the other one along to the
 * same folder on its side.
 */
export function followCompare() {
  const seen = new Map<number, string>();
  const shown = async (id: number, path: PathKey, compared: number, follow: boolean) => {
    const view = await api.compareView(compared, path).catch(() => null);
    const tab = getTab(id);
    if (comparing.peek()?.id !== compared || tab?.path !== path || tab.query) return;
    const next = new Map(compareViews.peek());
    if (view) next.set(id, view);
    else next.delete(id);
    compareViews.value = next;
    const partner = panes.peek()?.find((x) => x !== id);
    const there = partner === undefined ? undefined : getTab(partner);
    if (view && follow && there && (there.query || !samePath(there.path, view.other))) void navigate(there.id, view.other);
  };
  return effect(() => {
    const now = comparing.value;
    const ids = panes.value;
    const all = tabs.value;
    if (!ids) {
      if (now) stopCompare();
      return;
    }
    if (now?.id === null || now?.id === undefined) {
      seen.clear();
      return;
    }
    for (const id of ids) {
      const tab = all.find((x) => x.id === id);
      if (!tab) continue;
      const key = `${now.id}:${tab.path}:${tab.query}`;
      const before = seen.get(id);
      if (before === key) continue;
      seen.set(id, key);
      if (tab.query) {
        const next = new Map(compareViews.peek());
        next.delete(id);
        compareViews.value = next;
        continue;
      }
      // Only a move of its own takes the other pane along, not a new comparison.
      void shown(id, tab.path, now.id, before?.startsWith(`${now.id}:`) ?? false);
    }
  });
}
