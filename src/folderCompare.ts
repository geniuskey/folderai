import { batch, effect, signal } from "@preact/signals";
import { api } from "./api";
import type {
  ComparedFile, CompareEntry, CompareMark, CompareOptions, CompareRows, CompareView, PathKey, Row, Side, SyncAction, SyncDirection, SyncPick, SyncPlan,
} from "./api";
import { t } from "./i18n";
import { selectedRows } from "./selectedRows";
import { showSplit } from "./split";
import {
  activeId, asError, askTrash, busy, closeComparison, compareViews, comparing, comparisons, dialog, fail, finish, foldersChanged, getTab, inFolder, navigate, notify, openComparison, panes, patchComparison, reload, selectTab, tabs, track, working,
} from "./store";
import type { Comparing, Tab } from "./store";

const OPTIONS = "compareOptions";

function savedOptions(by: CompareOptions["by"]): CompareOptions {
  try {
    // A previously saved quick comparison must never override a content scan.
    const saved = JSON.parse(localStorage.getItem(OPTIONS) ?? "{}");
    return { by, ignoreHour: saved?.ignoreHour === true, text: saved?.text === true, names: typeof saved?.names === "string" ? saved.names : "" };
  } catch {
    return { by, ignoreHour: false, text: false, names: "" };
  }
}

const samePath = (a: PathKey, b: PathKey) => a.toLowerCase() === b.toLowerCase();

/** How a row compares, by its name: in any case and however its accents and Hangul are composed, unless its folder holds several such names. */
export const markOf = (view: CompareView | undefined, name: string): CompareMark | null =>
  view?.items["\0" + name] ?? view?.items[name.normalize("NFC").toLowerCase()] ?? null;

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

/** How often the counts are asked for while the contents are read. */
const FOLLOW_MS = 400;

/**
 * Compares in two steps: names, sizes and times, which show at once, and then the contents,
 * which show as they are read. The comparison before of the same roots stays on screen until
 * the new one is there, and hands over the files it read that are still as they were: only
 * `fresh` reads them all again. `original` are the roots to refresh after saving, even when
 * browsing a subfolder; `show` opens the results once there are any.
 */
async function compare(original?: Comparing["roots"], { fresh = false, show = false } = {}) {
  const now = comparing.peek();
  const ids = now?.detached ? null : panes.peek();
  if (!now || (!ids && !now.detached)) return;
  const [left, right] = ids?.map(getTab) ?? [];
  // An archive has no pane to compare again: it is compared where it was.
  const roots = original ?? (now.detached ? now.roots
    : left && right && inFolder(left) && inFolder(right) ? [left.path, right.path] as const : null);
  const before = now.id !== null && roots && now.roots?.[0] === roots[0] && now.roots[1] === roots[1] ? now.id : null;
  if (before === null) {
    release(now);
    compareViews.value = new Map();
  }
  if (!roots) {
    comparing.value = { ...now, id: null, summary: null, error: { code: "notADirectory", detail: "" } };
    return;
  }
  const job = await api.agentStart();
  if (!comparing.peek() || (!now.detached && panes.peek() !== ids)) return;
  // The roots stay, so that a comparison stopped or failed can be done again from its tab.
  comparing.value = { ...now, id: before, roots, summary: before === null ? null : now.summary, job, error: null };
  const started = Date.now();
  const mine = () => comparing.peek()?.job === job;
  await track(job, "compare", async () => {
    let id: number;
    try {
      const listed = await api.compareFolders(job, roots[0], roots[1], now.options, fresh ? null : before);
      id = listed.id;
      if (!mine()) return void api.compareRelease(id);
      if (before !== null) void api.compareRelease(before);
      batch(() => {
        update({ id, summary: listed.summary, revision: listed.revision, roots, archives: listed.archives });
        const shown = comparisons.peek().find((x) => x.folders);
        if (now.detached || show) showResults();
        else if (shown) patchComparison(shown.id, resultsOf(id, roots));
      });
      if (comparing.peek()?.differencesOnly && !now.detached) relist();
      if (!listed.summary.pending) return update({ job: null, took: Date.now() - started });
    } catch (e) {
      const error = asError(e);
      if (!mine()) return;
      // The comparison before, if it is still shown, stands.
      update({ job: null, error: error.code === "cancelled" ? null : error });
      // Without the split view there is nowhere else to tell. A stopped one keeps its tab, to compare again.
      if (now.detached && error.code !== "cancelled") {
        stopCompare();
        fail(e);
      }
      return;
    }
    const follow = async () => {
      const status = await api.compareStatus(id, Number.MAX_SAFE_INTEGER).catch(() => null);
      const live = comparing.peek();
      if (status && live?.id === id && live.revision !== status.revision) update({ summary: status.summary, revision: status.revision });
    };
    const timer = setInterval(() => void follow(), FOLLOW_MS);
    try {
      await api.compareContents(job, id);
    } catch (e) {
      // Stopped, what was read stays, and the rest shows as not read.
      if (mine() && asError(e).code !== "cancelled") update({ error: asError(e) });
    } finally {
      clearInterval(timer);
    }
    await follow();
    if (!mine() || comparing.peek()?.id !== id) return;
    update({ job: null, took: Date.now() - started });
    if (comparing.peek()?.differencesOnly && !now.detached) relist();
  });
}

/** Reads every file again, as the user asks for by hand. */
export const compareNow = () => working(() => compare(undefined, { fresh: true }));

const asCompared = (path: PathKey): ComparedFile => ({ path, name: path.split(/[\\/]/).filter(Boolean).at(-1) ?? path, ext: "", modified: null });
const resultsOf = (id: number, roots: readonly [PathKey, PathKey]) =>
  ({ folders: { id, roots }, files: [asCompared(roots[0]), asCompared(roots[1])] as [ComparedFile, ComparedFile] });

/** The comparison as both folders lined up, in a tab of its own. */
export function showResults() {
  const now = comparing.peek();
  if (now?.id == null || !now.roots) return;
  const { folders, files } = resultsOf(now.id, now.roots);
  const shown = comparisons.peek().find((x) => x.folders);
  if (!shown) return openComparison(files, folders);
  patchComparison(shown.id, { folders, files });
  selectTab(shown.id);
}

/**
 * Compares other folders or archives in the same tab: the panes go along to
 * folders, and an archive, which no pane can show, leaves them behind.
 */
export async function changeRoots(left: string, right: string) {
  const now = comparing.peek();
  if (!now || busy.peek() || dialog.peek()) return;
  let roots: readonly [PathKey, PathKey];
  try {
    roots = await api.compareRoots(left, right);
  } catch (e) {
    return fail(e);
  }
  const live = comparing.peek();
  if (!live) return;
  const ids = panes.peek();
  const detached = now.detached || !ids || isArchive(roots[0]) || isArchive(roots[1]);
  // The old comparison ends first, so that the panes moving to the new roots are not taken for a move of their own.
  const views = [...compareViews.peek().keys()];
  release(live);
  comparing.value = { ...live, id: null, detached };
  compareViews.value = new Map();
  if (detached) {
    if (now.differencesOnly) relist(views);
  } else {
    await Promise.all(roots.map((path, i) => {
      const tab = getTab(ids[i]);
      if (tab && (tab.path !== path || tab.query)) return navigate(tab.id, path);
    }));
    if (panes.peek() !== ids) return;
  }
  await working(() => compare(roots));
}

/** Compares the same roots again, with other options if given; `fresh` also reads again what was read. */
export async function refreshResults(options?: Partial<CompareOptions>, fresh = false) {
  const now = comparing.peek();
  if (!now?.roots) return;
  if (options) saveOptions({ ...now.options, ...options });
  await working(() => compare(now.roots, { fresh }));
}

async function startCompare(by: CompareOptions["by"] = "content", detached?: readonly [PathKey, PathKey], show = false) {
  comparing.value = {
    id: null, roots: null, summary: null, options: savedOptions(by), differencesOnly: false, mirror: false, job: null, error: null,
    detached: !!detached,
  };
  await working(() => compare(detached, { show }));
}

/** A ZIP, 7z or RAR file, which compares like a folder but is never synced. */
export const isArchive = (path: string) => /\.(zip|7z|rar)([\\/]|$)/i.test(path);

export function stopCompare() {
  const now = comparing.peek();
  if (!now) return;
  if (now.job !== null) void api.jobCancel(now.job);
  release(now);
  // The split may be gone already, and its tabs still list only differences.
  const shown = [...new Set([...compareViews.peek().keys(), ...(panes.peek() ?? [])])];
  comparing.value = null;
  compareViews.value = new Map();
  for (const x of comparisons.peek()) if (x.folders) closeComparison(x.id);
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
    localStorage.setItem(OPTIONS, JSON.stringify({ ignoreHour: options.ignoreHour, text: options.text, names: options.names }));
  } catch {
    // The current comparison can still use these options.
  }
}

export function setCompareOptions(options: CompareOptions) {
  saveOptions(options);
  void working(compare);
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
  const folderLike = (row: Row) => row.folder || (row.kind === "file" && isArchive(row.path));
  if (left.path !== right.path && (isArchive(left.path) || isArchive(right.path)) && folderLike(left) && folderLike(right)) {
    if (left.cloud === "online" || right.cloud === "online") return notify(t("compareLocal"));
    return comparePaths(left.path, right.path);
  }
  if (left.path === right.path || left.kind !== right.kind || left.kind === "link") return notify(t("comparePickPair"));
  if (left.cloud === "online" || right.cloud === "online") return notify(t("compareLocal"));
  if (dialog.peek()) return;
  if (!left.folder) {
    const file = (row: Row) => ({ ...row, bytes: row.size?.state === "known" ? row.size.bytes : undefined });
    openComparison([file(left), file(right)]);
    return;
  }
  await comparePaths(left.path, right.path);
}

export async function comparePaths(left: PathKey, right: PathKey, by: CompareOptions["by"] = "content") {
  if (busy.peek() || dialog.peek()) return;
  stopCompare();
  // An archive has no pane to show it in: the comparison is only a tab.
  if (isArchive(left) || isArchive(right)) return startCompare(by, [left, right]);
  const ids = await showSplit();
  if (!ids) return;
  await Promise.all([left, right].map((path, i) => {
    const tab = getTab(ids[i]);
    if (tab && (tab.path !== path || tab.query)) return navigate(tab.id, path);
  }));
  const roots = splitFolders();
  if (panes.peek() !== ids || roots?.[0] !== left || roots[1] !== right) return;
  await startCompare(by, undefined, true);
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

/**
 * Asks for the three files of a merge. Three files that are selected fill it in: the oldest as
 * the version the other two came from, which is a guess the user can change. Two are the sides.
 */
export async function chooseMerge(tab?: Tab, sides?: [string, string]) {
  if (dialog.peek()) return;
  let [left, base, right] = [sides?.[0] ?? "", "", sides?.[1] ?? ""];
  if (!sides && tab) {
    try {
      const rows = (await selectedPair(tab))?.filter(row => row.kind === "file" && !row.path.startsWith("\0")) ?? [];
      if (dialog.peek()) return;
      if (rows.length === 3) {
        const oldest = rows.reduce((a, b) => ((b.modified ?? Infinity) < (a.modified ?? Infinity) ? b : a));
        [left, right] = rows.filter(row => row !== oldest).map(row => row.path);
        base = oldest.path;
      } else if (rows.length === 2) [left, right] = rows.map(row => row.path);
    } catch (e) {
      return fail(e);
    }
  }
  dialog.value = { type: "mergeFiles", left, base, right };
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

type Scope = [number, number][] | null;

/**
 * Shows what a sync would do, of everything or of the items at `only`, of comparison `of` when
 * given. It keeps to the names the comparison was made with, also inside folders only on one
 * side. Nothing runs until the user confirms it.
 */
export const askSync = (direction: SyncDirection, only: Scope | (() => Promise<Scope>) = null, of?: number) =>
  working(async () => {
    const now = comparing.peek();
    if (now?.id === null || now?.id === undefined || (of !== undefined && of !== now.id)) return;
    if (now.archives?.some(Boolean)) return notify(t("compareArchiveReadOnly"));
    const scope = typeof only === "function" ? await only() : only;
    if (comparing.peek()?.id !== now.id) return;
    const { token, plan } = await api.planSync(now.id, direction, now.mirror && direction !== "both", scope);
    if (plan.steps.length) {
      dialog.value = { type: "sync", token, plan };
      return;
    }
    void api.discardPlan(token);
    notify(plan.online ? t("syncOnlyOnline", plan.online) : plan.leftOut.length ? t("syncLeftOut", plan.leftOut.length) : t("syncNothing"));
  });

/** Sends items of the comparison to the Recycle Bin, as from a folder, and compares again once that is over. */
export async function trashCompared(paths: PathKey[]) {
  const before = foldersChanged.peek();
  await askTrash(activeId.peek(), paths);
  // Where it asks first, it only runs once the dialog is answered.
  const stop = effect(() => {
    if (dialog.value || busy.value) return;
    queueMicrotask(() => {
      if (dialog.peek() || busy.peek()) return;
      stop();
      if (foldersChanged.peek() !== before) void refreshResults();
    });
  });
}

export function confirmSync(token: number, picks: SyncPick[]) {
  dialog.value = null;
  return working(async () => {
    const report = await track(token, "sync", () => api.runSync(token, picks));
    await finish(activeId.peek(), report, null);
    await compare(comparing.peek()?.roots ?? undefined);
  });
}

/**
 * Keeps the marks of both panes up to date, and the other pane in step: a
 * pane that opens a folder of the comparison takes the other one along to the
 * same folder on its side.
 */
export function followCompare() {
  const seen = new Map<number, { of: string; where: string }>();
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
    if (now?.detached) {
      // It lasts as long as its tab.
      if (now.id !== null && now.job === null && !comparisons.value.some((x) => x.folders)) stopCompare();
      return;
    }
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
      // The marks are read again as the contents are, without that counting as a move.
      const [of, where] = [`${now.id}:${now.revision}`, `${now.id}:${tab.path}:${tab.query}`];
      const before = seen.get(id);
      if (before?.of === of && before.where === where) continue;
      seen.set(id, { of, where });
      if (tab.query) {
        const next = new Map(compareViews.peek());
        next.delete(id);
        compareViews.value = next;
        continue;
      }
      // Only a move of its own takes the other pane along, not a new comparison.
      void shown(id, tab.path, now.id, !!before?.where.startsWith(`${now.id}:`) && before.where !== where);
    }
  });
}

export type LinedFilter = "all" | "differences" | "same" | "orphans";
/** A row of the lined-up folders: `key` is the keys of the rows that lead to it and its own, joined with `/`. */
export type Lined = { entry: CompareEntry; depth: number; key: string; open: boolean; paths: [PathKey | null, PathKey | null] };

export const entryName = (entry: CompareEntry) => (entry.items[0] ?? entry.items[1])!.name;
const isFolder = (entry: CompareEntry) => entry.items.some((item) => item?.folder);
const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
const join = (dir: PathKey, name: string) => dir + (/[\\/]$/.test(dir) ? "" : dir.includes("/") && !dir.includes("\\") ? "/" : "\\") + name;

function shows(entry: CompareEntry, filter: LinedFilter) {
  switch (filter) {
    case "all": return true;
    case "differences": return entry.state !== "same";
    case "same": return entry.state === "same" || entry.sub !== null;
    case "orphans": return entry.state === "leftOnly" || entry.state === "rightOnly" || entry.state === "inside";
  }
}

/** The folder or archive that holds `path`, as typed. */
export const parentPath = (path: string) => {
  const trimmed = path.replace(/[\\/]+$/, "");
  const at = Math.max(trimmed.lastIndexOf("\\"), trimmed.lastIndexOf("/"));
  return at <= 0 ? path : trimmed.slice(0, at) + (/^[a-z]:$/i.test(trimmed.slice(0, at)) ? "\\" : "");
};

/** Both folders as one list: folders first, each open one followed by what is in it, and the folders still to load. */
export function lineUp(rows: ReadonlyMap<number, CompareRows>, open: ReadonlySet<string>, filter: LinedFilter) {
  const lines: Lined[] = [];
  const missing: number[] = [];
  const walk = (folder: number, depth: number, prefix: string) => {
    const listed = rows.get(folder);
    if (!listed) return void missing.push(folder);
    const entries = listed.entries.filter((e) => shows(e, filter))
      .sort((a, b) => Number(isFolder(b)) - Number(isFolder(a)) || collator.compare(entryName(a), entryName(b)));
    for (const entry of entries) {
      const key = prefix + entry.key;
      const opened = entry.sub !== null && open.has(key);
      const paths = entry.items.map((item, i) => item && join(listed.paths[i], item.name)) as Lined["paths"];
      lines.push({ entry, depth, key, open: opened, paths });
      if (opened) walk(entry.sub!, depth + 1, key + "/");
    }
  };
  walk(0, 0, "");
  return { lines, missing };
}

/**
 * What a sync takes while a view filter or a search hides rows: each item below the roots, or
 * below the rows `picked`, that they let through, and nothing they hide, even inside a picked
 * folder. Folders are walked only where they differ inside.
 */
export async function shownScope(
  load: (folder: number) => Promise<CompareRows | null>, filter: LinedFilter, query: string, picked: ReadonlySet<string> | null,
): Promise<[number, number][]> {
  const text = query.toLowerCase().replace(/\\/g, "/");
  const only: [number, number][] = [];
  const walk = async (folder: number, prefix: string, taken: boolean): Promise<void> => {
    const listed = await load(folder);
    if (!listed) return;
    await Promise.all(listed.entries.map(async (entry) => {
      const key = prefix + entry.key;
      const within = taken || !picked || picked.has(key);
      if (entry.sub !== null && entry.state !== "skipped") {
        if (entry.state === "inside") await walk(entry.sub, key + "/", within);
      } else if (within && shows(entry, filter) && key.includes(text)) only.push(entry.at);
    }));
  };
  await walk(0, "", false);
  return only;
}
