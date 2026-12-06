import { effect } from "@preact/signals";
import { api } from "./api";
import type { CompareMark, CompareOptions, CompareView, PathKey, Side, SyncAction, SyncDirection, SyncPick, SyncPlan } from "./api";
import { t } from "./i18n";
import { showSplit } from "./split";
import {
  activeId, asError, compareViews, comparing, dialog, finish, getTab, inFolder, navigate, notify, panes, reload, tabs, track, working,
} from "./store";
import type { Comparing } from "./store";

const OPTIONS = "compareOptions";

function savedOptions(): CompareOptions {
  try {
    return { by: "time", ignoreHour: false, ...JSON.parse(localStorage.getItem(OPTIONS) ?? "{}") };
  } catch {
    return { by: "time", ignoreHour: false };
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

/** Compares the folders the two panes show now. */
async function compare() {
  const now = comparing.peek();
  const ids = panes.peek();
  if (!now || !ids) return;
  const [left, right] = ids.map(getTab);
  release(now);
  compareViews.value = new Map();
  if (!left || !right || !inFolder(left) || !inFolder(right)) {
    comparing.value = { ...now, id: null, roots: null, summary: null, error: { code: "notADirectory", detail: "" } };
    return;
  }
  const job = await api.agentStart();
  comparing.value = { ...now, id: null, roots: null, summary: null, job, error: null };
  try {
    const { id, summary } = await track(job, "compare", () => api.compareFolders(job, left.path, right.path, now.options));
    if (comparing.peek()?.job !== job) return void api.compareRelease(id);
    update({ id, summary, roots: [left.path, right.path], job: null });
    if (comparing.peek()?.differencesOnly) relist();
  } catch (e) {
    const error = asError(e);
    if (comparing.peek()?.job === job) update({ job: null, error: error.code === "cancelled" ? null : error });
  }
}

export const compareNow = () => working(compare);

export async function startCompare() {
  if (!(await showSplit())) return;
  if (!comparing.peek()) {
    comparing.value = {
      id: null, roots: null, summary: null, options: savedOptions(), differencesOnly: false, mirror: false, job: null, error: null,
    };
  }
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

export const toggleCompare = () => (comparing.peek() ? stopCompare() : startCompare());

export function setCompareOptions(options: CompareOptions) {
  localStorage.setItem(OPTIONS, JSON.stringify(options));
  update({ options });
  void compareNow();
}

export function setDifferencesOnly(on: boolean) {
  update({ differencesOnly: on });
  relist();
}

export const setMirror = (mirror: boolean) => update({ mirror });

/** Opens the split view with `path` in the other pane, and compares it with this one. */
export async function compareWith(path: PathKey) {
  const ids = await showSplit();
  if (!ids) return;
  const other = ids.find((id) => id !== activeId.peek()) ?? ids[1];
  await navigate(other, path);
  await startCompare();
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
