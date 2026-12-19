import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "./api";
import type { CompareEntry, CompareRows, CompareState, CompareView, Row, SyncPlan, SyncStep } from "./api";
import { activeId, closeTab, comparisonId, comparisons, comparing, confirmWindowClose, cycleTab, dialog, guardWindow, openComparison, panes, patch, patchComparison, selectTab, tabs, type Tab } from "./store";
import {
  askSync, chooseFolders, compareContents, compareNow, comparePair, comparePaths, compareSelection, refreshResults, toggleCompare, firstChoices, followCompare, changeRoots,
  parentPath, lineUp, markOf, picksOf, shownScope, syncTotals, trashCompared, type LinedFilter,
} from "./folderCompare";

const step = (path: string, action: SyncStep["action"], to: SyncStep["to"], sizes: SyncStep["sizes"], conflict = false): SyncStep =>
  ({ path, folder: false, action, to, sizes, conflict, partial: false });

const plan: SyncPlan = {
  direction: "both",
  mirror: false,
  online: 0,
  leftOut: [],
  steps: [
    step("new.txt", "copy", ["right"], [100, null]),
    step("theirs.txt", "copy", ["left"], [null, 7]),
    step("edited.txt", "replace", ["right"], [50, 40]),
    step("clash.txt", "replace", ["right", "left"], [3, 4], true),
    step("gone.txt", "remove", ["right"], [null, 9]),
  ],
};

describe("a sync preview", () => {
  it("starts with every step but the conflicts", () => {
    expect(firstChoices(plan)).toEqual(["right", "left", "right", null, "right"]);
  });

  it("sends only the kept steps, with the side picked for a conflict", () => {
    const choices = firstChoices(plan);
    choices[1] = null;
    choices[3] = "left";
    expect(picksOf(choices)).toEqual([
      { step: 0, to: "right" }, { step: 2, to: "right" }, { step: 3, to: "left" }, { step: 4, to: "right" },
    ]);
  });

  it("counts the bytes copied from the source, and those a mirror removes from the target", () => {
    const choices = firstChoices(plan);
    expect(syncTotals(plan, choices)).toEqual({
      copy: { count: 2, bytes: 107 }, replace: { count: 1, bytes: 50 }, remove: { count: 1, bytes: 9 },
    });
    choices[3] = "left";
    choices[4] = null;
    expect(syncTotals(plan, choices)).toEqual({
      copy: { count: 2, bytes: 107 }, replace: { count: 2, bytes: 54 }, remove: { count: 0, bytes: 0 },
    });
  });
});

it("finds a row's mark by its name in any case and composition, and by its very name where several fold alike", () => {
  const view: CompareView = { side: "left", items: { "report.docx": "newer", "\uac00.txt": "same", "\0a.txt": "here", "\0A.txt": "differs" }, other: "D:\\b", missing: 0 };
  expect(markOf(view, "Report.DOCX")).toBe("newer");
  expect(markOf(view, "\u1100\u1161.TXT")).toBe("same");
  expect([markOf(view, "a.txt"), markOf(view, "A.txt")]).toEqual(["here", "differs"]);
  expect(markOf(view, "other.txt")).toBeNull();
  expect(markOf(undefined, "Report.docx")).toBeNull();
});

describe("comparing the selected pair", () => {
  const summary = { leftOnly: 0, rightOnly: 0, leftNewer: 0, rightNewer: 0, same: 1, differs: 0, skipped: 0, pending: 0 };
  const options = { by: "content", ignoreHour: false, text: false, names: "" } as const;
  const tab = (id: number, ...indices: number[]) => ({ id, listing: id, selected: new Set(indices) }) as Tab;
  const file = (path: string) => ({ path, kind: "file", folder: false }) as Row;

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    dialog.value = null;
    comparisons.value = [];
    comparisonId.value = null;
    panes.value = null;
    tabs.value = [];
    comparing.value = null;
  });

  it("uses selection order for two files in the same list", async () => {
    const one = tab(1, 1, 0);
    tabs.value = [one];
    vi.spyOn(api, "listPage").mockResolvedValue([file("a"), file("b")]);
    await compareContents(one);
    expect(dialog.peek()).toBeNull();
    expect(comparisons.peek()[0].files).toEqual([file("b"), file("a")]);
    expect(comparisonId.peek()).toBe(comparisons.peek()[0].id);
  });

  it("uses pane order even when invoked on the right", async () => {
    const right = tab(2, 0);
    tabs.value = [tab(1, 0), right];
    panes.value = [1, 2];
    vi.spyOn(api, "listPage").mockImplementation(async id => [file(String(id))]);
    await compareSelection(right);
    expect(comparisons.peek()[0].files).toEqual([file("1"), file("2")]);
    expect(panes.peek()).toEqual([1, 2]);
  });

  it("cycles through multiple comparisons and guards even a hidden dirty tab", () => {
    tabs.value = [tab(1), tab(2)];
    selectTab(2);
    openComparison([file("a"), file("b")]);
    const first = comparisonId.peek()!;
    patchComparison(first, { dirty: true });
    openComparison([file("c"), file("d")]);
    const second = comparisonId.peek()!;
    expect(activeId.peek()).toBe(2);
    cycleTab(1);
    expect(comparisonId.peek()).toBeNull();
    expect(activeId.peek()).toBe(1);
    cycleTab(-1);
    expect(comparisonId.peek()).toBe(second);
    closeTab(first);
    expect(comparisonId.peek()).toBe(first);
    expect(comparisons.peek()[0].discard).toBe("tab");
    selectTab(second);
    confirmWindowClose();
    expect(comparisonId.peek()).toBe(first);
    expect(comparisons.peek()[0].discard).toBe("window");
    patchComparison(first, { dirty: false, saving: true });
    closeTab(first);
    expect(comparisons.peek()).toHaveLength(2);
    patchComparison(first, { saving: false });
    closeTab(first);
    expect(comparisonId.peek()).toBe(second);
    closeTab(second);
    expect(comparisons.peek()).toHaveLength(0);
    expect(activeId.peek()).toBe(1);
  });

  it("keeps native window protection until the last edited comparison is safe", () => {
    vi.stubGlobal("window", { addEventListener: vi.fn(), removeEventListener: vi.fn() });
    const editing = vi.spyOn(api, "windowEditing").mockResolvedValue(undefined);
    const stop = guardWindow();
    try {
      openComparison([file("a"), file("b")]);
      const first = comparisonId.peek()!;
      patchComparison(first, { dirty: true });
      openComparison([file("a"), file("c")]);
      const second = comparisonId.peek()!;
      patchComparison(second, { dirty: true });
      patchComparison(first, { dirty: false });
      closeTab(first);
      expect(editing).toHaveBeenLastCalledWith(true);
      patchComparison(second, { saving: true, dirty: false });
      expect(editing).toHaveBeenLastCalledWith(true);
      patchComparison(second, { saving: false });
      expect(editing).toHaveBeenLastCalledWith(false);
    } finally {
      stop();
    }
  });

  it("does not open a stale selection", async () => {
    const one = tab(1, 0, 1);
    tabs.value = [one];
    vi.spyOn(api, "listPage").mockResolvedValue([file("a"), file("b")]);
    const opening = compareSelection(one);
    patch(1, { selected: new Set([2]) });
    await opening;
    expect(comparisons.peek()).toHaveLength(0);
    expect(dialog.peek()).toBeNull();
  });

  it("asks for a second folder without duplicating the active folder", async () => {
    const one = { ...tab(1), path: "/a", query: "" };
    tabs.value = [one];
    await compareContents(one);
    expect(dialog.peek()).toEqual({ type: "compareFolders", left: "/a", right: "" });
    expect(panes.peek()).toBeNull();
  });

  it("prefills the folder chooser in selection order", async () => {
    const one = { ...tab(1, 1, 0), path: "/a", query: "" };
    tabs.value = [one];
    vi.spyOn(api, "listPage").mockResolvedValue(["/a/one", "/a/two"].map(path => ({ path, kind: "dir", folder: true }) as Row));
    await chooseFolders(one);
    expect(dialog.peek()).toEqual({ type: "compareFolders", left: "/a/two", right: "/a/one" });
  });

  it("checks contents even after a quick comparison and with legacy time settings", async () => {
    vi.stubGlobal("window", { setInterval });
    vi.stubGlobal("localStorage", { getItem: () => JSON.stringify({ by: "time", ignoreHour: true }) });
    const { layout } = await import("./layout");
    const previous = layout.peek();
    layout.value = { ...previous, explorerPane: true };
    try {
      tabs.value = [1, 2].map(id => ({ ...tab(id), path: "/" + id, query: "" }));
      panes.value = [1, 2];
      vi.spyOn(api, "compareRelease").mockResolvedValue(undefined);
      vi.spyOn(api, "agentStart").mockResolvedValue(1);
      const compare = vi.spyOn(api, "compareFolders").mockResolvedValue({ id: 2, summary, revision: 1, archives: [null, null] });
      await toggleCompare();
      expect(compare).toHaveBeenLastCalledWith(1, "/1", "/2", { ...options, ignoreHour: true }, null);
      await comparePaths("/1", "/2", "time");
      expect(compare).toHaveBeenLastCalledWith(1, "/1", "/2", { ...options, by: "time", ignoreHour: true }, null);
      dialog.value = null;
      await compareContents(tabs.peek()[1]);
      expect(compare).toHaveBeenLastCalledWith(1, "/1", "/2", { ...options, ignoreHour: true }, null);
      expect(dialog.peek()).toBeNull();
      expect(comparisons.peek()[0].folders).toEqual({ id: 2, roots: ["/1", "/2"] });
      expect(comparisonId.peek()).toBe(comparisons.peek()[0].id);
    } finally {
      layout.value = previous;
    }
  });

  it("opens both selected folders and compares their contents before showing the results", async () => {
    vi.stubGlobal("window", { setInterval });
    vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
    const { layout } = await import("./layout");
    const previous = layout.peek();
    layout.value = { ...previous, explorerPane: true };
    try {
      tabs.value = [1, 2].map(id => ({ ...tab(id), path: "/parent", query: "", back: [], sort: "name" }));
      panes.value = [1, 2];
      vi.spyOn(api, "listClose").mockResolvedValue(undefined);
      vi.spyOn(api, "listOpen").mockResolvedValue({ listing: 3, total: 0, groups: [] });
      vi.spyOn(api, "places").mockResolvedValue([]);
      vi.spyOn(api, "agentStart").mockResolvedValue(1);
      const compare = vi.spyOn(api, "compareFolders").mockResolvedValue({ id: 2, summary, revision: 1, archives: [null, null] });
      const folder = (path: string) => ({ path, kind: "dir", folder: true }) as Row;
      await comparePair(folder("/parent/a"), folder("/parent/b"));
      expect(compare).toHaveBeenCalledWith(1, "/parent/a", "/parent/b", options, null);
      expect(comparisons.peek()[0].folders).toEqual({ id: 2, roots: ["/parent/a", "/parent/b"] });
      expect(comparisons.peek()[0].files.map(f => f.name)).toEqual(["a", "b"]);
    } finally {
      layout.value = previous;
    }
  });

  it("compares an archive with a folder in a tab of its own, which ends the comparison when closed", async () => {
    vi.stubGlobal("window", { setInterval });
    vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
    vi.spyOn(api, "agentStart").mockResolvedValue(1);
    vi.spyOn(api, "compareRelease").mockResolvedValue(undefined);
    const compare = vi.spyOn(api, "compareFolders").mockResolvedValue({ id: 2, summary, revision: 1, archives: ["/a/pack.zip", null] });
    const stop = followCompare();
    try {
      await comparePair({ path: "/a/pack.zip", kind: "file", folder: false } as Row, { path: "/b", kind: "dir", folder: true } as Row);
      expect(compare).toHaveBeenCalledWith(1, "/a/pack.zip", "/b", options, null);
      expect(panes.peek()).toBeNull();
      expect(comparisons.peek().map(x => [x.folders, x.files[0].name])).toEqual([[{ id: 2, roots: ["/a/pack.zip", "/b"] }, "pack.zip"]]);
      expect(comparing.peek()?.archives).toEqual(["/a/pack.zip", null]);

      // Another path, here a folder in the archive, is compared in the same tab.
      vi.spyOn(api, "compareRoots").mockImplementation(async (l, r) => [l, r]);
      compare.mockResolvedValue({ ...await compare.mock.results[0].value, id: 3 });
      const tabId = comparisons.peek()[0].id;
      await changeRoots("/a/pack.zip/docs", "/b");
      expect(compare).toHaveBeenLastCalledWith(1, "/a/pack.zip/docs", "/b", options, null);
      expect(comparisons.peek().map(x => [x.id, x.folders, x.files[0].name])).toEqual([[tabId, { id: 3, roots: ["/a/pack.zip/docs", "/b"] }, "docs"]]);
      closeTab(comparisons.peek()[0].id);
      expect(comparing.peek()).toBeNull();
    } finally {
      stop();
    }
  });

  it("refreshes the original results after a merge while viewing subfolders", async () => {
    vi.stubGlobal("window", { setInterval });
    tabs.value = [tab(1), tab(2)];
    panes.value = [1, 2];
    const roots = ["/a", "/b"] as const;
    comparing.value = { id: 7, roots, options, job: null, summary: null, error: null, mirror: false, differencesOnly: false };
    openComparison([{ path: "/a", name: "a", ext: "", modified: null }, { path: "/b", name: "b", ext: "", modified: null }], { id: 7, roots });
    const release = vi.spyOn(api, "compareRelease").mockResolvedValue(undefined);
    vi.spyOn(api, "agentStart").mockResolvedValue(8);
    const compare = vi.spyOn(api, "compareFolders").mockImplementation(async () => {
      // The comparison before stays on screen, and alive to hand over what it read, until the new one is there.
      expect(comparing.peek()).toMatchObject({ id: 7, job: 8 });
      expect(release).not.toHaveBeenCalled();
      return { id: 9, summary, revision: 1, archives: [null, null] };
    });
    await refreshResults();
    expect(compare).toHaveBeenCalledWith(8, "/a", "/b", options, 7);
    expect(release).toHaveBeenCalledWith(7);
    expect(comparisons.peek().map(x => x.folders)).toEqual([{ id: 9, roots }]);
    // Asked for by hand, every file is read again.
    await refreshResults(undefined, true);
    expect(compare).toHaveBeenLastCalledWith(8, "/a", "/b", options, null);
    await refreshResults({ names: "-node_modules", text: true });
    expect(compare).toHaveBeenLastCalledWith(8, "/a", "/b", { ...options, names: "-node_modules", text: true }, 9);
  });

  it("shows names, sizes and times at once, and what the contents are as they are read", async () => {
    vi.useFakeTimers();
    vi.stubGlobal("window", { setInterval, clearInterval });
    try {
      tabs.value = [tab(1), tab(2)];
      panes.value = [1, 2];
      const roots = ["/a", "/b"] as const;
      comparing.value = { id: null, roots, options, job: null, summary: null, error: null, mirror: false, differencesOnly: false, detached: true };
      vi.spyOn(api, "compareRelease").mockResolvedValue(undefined);
      vi.spyOn(api, "agentStart").mockResolvedValue(8);
      vi.spyOn(api, "jobStatus").mockRejectedValue(null);
      vi.spyOn(api, "compareFolders").mockResolvedValue({ id: 9, summary: { ...summary, same: 0, pending: 3 }, revision: 1, archives: [null, null] });
      let read = (_?: unknown) => {};
      const contents = vi.spyOn(api, "compareContents").mockImplementation(() => new Promise<void>((done, stop) => (read = e => (e ? stop(e) : done()))));
      const status = vi.spyOn(api, "compareStatus").mockResolvedValue({ summary: { ...summary, pending: 1 }, revision: 2, changed: [] });
      const done = refreshResults();
      await vi.advanceTimersByTimeAsync(0);
      // The results are open and can be read while the job goes on.
      expect(contents).toHaveBeenCalledWith(8, 9);
      expect(comparisons.peek().map(x => x.folders)).toEqual([{ id: 9, roots }]);
      expect(comparing.peek()).toMatchObject({ id: 9, job: 8, revision: 1, summary: { pending: 3 } });
      await vi.advanceTimersByTimeAsync(400);
      expect(comparing.peek()).toMatchObject({ id: 9, job: 8, revision: 2, summary: { pending: 1 } });
      // Stopped, what was read stays.
      status.mockResolvedValue({ summary: { ...summary, pending: 1, differs: 1 }, revision: 3, changed: [] });
      read({ code: "cancelled", detail: "" });
      await done;
      expect(comparing.peek()).toMatchObject({ id: 9, job: null, error: null, revision: 3, summary: { pending: 1, differs: 1 } });
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the comparison before when comparing the same folders again is stopped or fails", async () => {
    vi.stubGlobal("window", { setInterval });
    tabs.value = [tab(1), tab(2)];
    panes.value = [1, 2];
    const roots = ["/a", "/b"] as const;
    comparing.value = { id: 7, roots, options, job: null, summary, error: null, mirror: false, differencesOnly: false };
    shownTab(roots);
    const release = vi.spyOn(api, "compareRelease").mockResolvedValue(undefined);
    vi.spyOn(api, "agentStart").mockResolvedValue(8);
    vi.spyOn(api, "compareFolders").mockRejectedValueOnce({ code: "cancelled", detail: "" });
    await refreshResults();
    expect(comparing.peek()).toMatchObject({ id: 7, summary, job: null, error: null });
    expect(release).not.toHaveBeenCalled();
  });

  it("moves items of the comparison to the Recycle Bin and compares again once that is done", async () => {
    vi.stubGlobal("window", { setInterval });
    const roots = ["/a", "/b"] as const;
    comparing.value = { id: 7, roots, options, job: null, summary, error: null, mirror: false, differencesOnly: false, detached: true };
    shownTab(roots);
    vi.spyOn(api, "compareRelease").mockResolvedValue(undefined);
    vi.spyOn(api, "agentStart").mockResolvedValue(8);
    const compare = vi.spyOn(api, "compareFolders").mockResolvedValue({ id: 9, summary, revision: 1, archives: [null, null] });
    const { foldersChanged } = await import("./store");
    vi.spyOn(api, "planTrash").mockResolvedValue({ token: 3, plan: { items: [], rejected: [] } as never });
    await trashCompared(["/a/old.txt"]);
    // Asked first: nothing happens until the dialog is answered, and nothing if it is not.
    expect(dialog.peek()).toMatchObject({ type: "trash", token: 3 });
    await Promise.resolve();
    expect(compare).not.toHaveBeenCalled();
    foldersChanged.value++;
    dialog.value = null;
    await vi.waitFor(() => expect(compare).toHaveBeenCalledWith(8, "/a", "/b", options, 7));
  });

  const shownTab = (roots: readonly [string, string], id = 7) =>
    openComparison([{ path: roots[0], name: "a", ext: "", modified: null }, { path: roots[1], name: "b", ext: "", modified: null }], { id, roots });

  it("compares a stopped or failed split comparison again from its tab", async () => {
    vi.stubGlobal("window", { setInterval });
    tabs.value = [tab(1), tab(2)];
    panes.value = [1, 2];
    const roots = ["/a", "/b"] as const;
    comparing.value = { id: null, roots, options, job: null, summary: null, error: null, mirror: false, differencesOnly: false };
    shownTab(roots);
    vi.spyOn(api, "compareRelease").mockResolvedValue(undefined);
    vi.spyOn(api, "agentStart").mockResolvedValue(8);
    const compare = vi.spyOn(api, "compareFolders").mockRejectedValueOnce({ code: "cancelled", detail: "" });
    await refreshResults();
    expect(comparing.peek()).toMatchObject({ id: null, roots, job: null, error: null });
    compare.mockRejectedValueOnce({ code: "accessDenied", detail: "" });
    await refreshResults();
    expect(comparing.peek()).toMatchObject({ id: null, roots, error: { code: "accessDenied" } });
    compare.mockResolvedValue({ id: 9, summary, revision: 1, archives: [null, null] });
    await refreshResults();
    expect(compare).toHaveBeenCalledTimes(3);
    expect(comparing.peek()).toMatchObject({ id: 9, roots, error: null });
  });

  it("names the tab after the folders compared now", async () => {
    vi.stubGlobal("window", { setInterval });
    tabs.value = [tab(1), tab(2)];
    panes.value = [1, 2];
    shownTab(["/a", "/b"]);
    comparing.value = { id: 7, roots: ["/b", "/c/d"], options, job: null, summary: null, error: null, mirror: false, differencesOnly: false };
    vi.spyOn(api, "compareRelease").mockResolvedValue(undefined);
    vi.spyOn(api, "agentStart").mockResolvedValue(8);
    vi.spyOn(api, "compareFolders").mockResolvedValue({ id: 9, summary, revision: 1, archives: [null, null] });
    await refreshResults();
    expect(comparisons.peek()[0].folders).toEqual({ id: 9, roots: ["/b", "/c/d"] });
    expect(comparisons.peek()[0].files.map(f => [f.path, f.name])).toEqual([["/b", "b"], ["/c/d", "d"]]);
  });

  it("compares an archive again where it was, even with the split view open", async () => {
    vi.stubGlobal("window", { setInterval });
    tabs.value = [{ ...tab(1), path: "/x", query: "" }, { ...tab(2), path: "/y", query: "" }];
    panes.value = [1, 2];
    const roots = ["/a/pack.zip", "/b"] as const;
    comparing.value = { id: 7, roots, options, job: null, summary: null, error: null, mirror: false, differencesOnly: false, detached: true };
    shownTab(roots);
    vi.spyOn(api, "compareRelease").mockResolvedValue(undefined);
    vi.spyOn(api, "agentStart").mockResolvedValue(8);
    const compare = vi.spyOn(api, "compareFolders").mockResolvedValue({ id: 9, summary, revision: 1, archives: ["/a/pack.zip", null] });
    await compareNow();
    expect(compare).toHaveBeenCalledWith(8, "/a/pack.zip", "/b", options, null);
    expect(comparing.peek()).toMatchObject({ id: 9, roots, error: null });
    expect(comparisons.peek()[0].folders).toEqual({ id: 9, roots });
  });

  it("ends the old comparison before the panes move to other roots", async () => {
    vi.stubGlobal("window", { setInterval });
    vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
    const { layout } = await import("./layout");
    const previous = layout.peek();
    layout.value = { ...previous, explorerPane: true };
    try {
      tabs.value = [1, 2].map(id => ({ ...tab(id), path: id === 1 ? "/a" : "/b", query: "", back: [], sort: "name" }));
      panes.value = [1, 2];
      comparing.value = { id: 7, roots: ["/a", "/b"], options, job: null, summary: null, error: null, mirror: false, differencesOnly: false };
      shownTab(["/a", "/b"]);
      vi.spyOn(api, "compareRoots").mockImplementation(async (l, r) => [l, r]);
      const release = vi.spyOn(api, "compareRelease").mockResolvedValue(undefined);
      vi.spyOn(api, "listClose").mockResolvedValue(undefined);
      const listed: (number | null)[] = [];
      vi.spyOn(api, "listOpen").mockImplementation(async () => {
        listed.push(comparing.peek()?.id ?? null);
        return { listing: 3, total: 0, groups: [] };
      });
      vi.spyOn(api, "places").mockResolvedValue([]);
      vi.spyOn(api, "agentStart").mockResolvedValue(8);
      vi.spyOn(api, "compareFolders").mockResolvedValue({ id: 9, summary, revision: 1, archives: [null, null] });
      await changeRoots("/a/x", "/b/x");
      expect(release).toHaveBeenCalledWith(7);
      expect(listed).toEqual([null, null]);
      expect(comparisons.peek()[0].folders).toEqual({ id: 9, roots: ["/a/x", "/b/x"] });
    } finally {
      layout.value = previous;
    }
  });

  it("plans a sync only of the comparison it was asked for, with the scope worked out first", async () => {
    vi.stubGlobal("window", { setInterval, setTimeout });
    comparing.value = { id: 7, roots: ["/a", "/b"], options, job: null, summary: null, error: null, mirror: true, differencesOnly: false };
    const plan = vi.spyOn(api, "planSync").mockResolvedValue({ token: 1, plan: { direction: "toRight", mirror: true, steps: [], online: 0, leftOut: [] } });
    vi.spyOn(api, "discardPlan").mockResolvedValue(undefined);
    await askSync("toRight", [[0, 1]], 6);
    expect(plan).not.toHaveBeenCalled();
    await askSync("toRight", async () => [[0, 2]], 7);
    expect(plan).toHaveBeenCalledWith(7, "toRight", true, [[0, 2]]);
    await askSync("toRight", async () => {
      comparing.value = { ...comparing.peek()!, id: 8 };
      return [[0, 3]];
    }, 7);
    expect(plan).toHaveBeenCalledTimes(1);
  });
});

const item = (name: string, folder = false) => ({ name, folder, size: folder ? null : 1, modified: 0, online: false });

const entry = (name: string, state: CompareState, opts: { folder?: boolean; sub?: number; side?: "left" | "right" } = {}): CompareEntry => {
  const it = item(name, opts.folder);
  return {
    key: name.toLowerCase(), items: opts.side === "left" ? [it, null] : opts.side === "right" ? [null, it] : [it, { ...it }],
    state, sub: opts.sub ?? null, at: [0, 0],
  };
};
const names = (lines: { entry: CompareEntry }[]) => lines.map((l) => (l.entry.items[0] ?? l.entry.items[1])!.name);

describe("the scope of a sync while filters hide rows", () => {
  const at = (folder: number, pair: number, e: CompareEntry): CompareEntry => ({ ...e, at: [folder, pair] });
  const rows = new Map<number, CompareRows>([
    [0, { paths: ["/a", "/b"], entries: [
      at(0, 0, entry("src", "inside", { folder: true, sub: 1 })), at(0, 1, entry("node_modules", "inside", { folder: true, sub: 2 })),
      at(0, 2, entry("twin", "same", { folder: true, sub: 3 })), at(0, 3, entry("new.ts", "leftOnly", { side: "left" })),
      at(0, 4, entry("gone.ts", "rightOnly", { side: "right" })),
    ] }],
    [1, { paths: ["/a/src", "/b/src"], entries: [
      at(1, 0, entry("main.ts", "differs")), at(1, 1, entry("node_modules", "inside", { folder: true, sub: 4 })),
      at(1, 2, entry("extra.js", "rightOnly", { side: "right" })), at(1, 3, entry("same.ts", "same")),
    ] }],
    [2, { paths: ["/a/node_modules", "/b/node_modules"], entries: [at(2, 0, entry("lib.js", "leftNewer"))] }],
    [4, { paths: ["/a/src/node_modules", "/b/src/node_modules"], entries: [at(4, 0, entry("dep.js", "rightOnly", { side: "right" }))] }],
  ]);
  const loaded: number[] = [];
  const load = async (folder: number) => (loaded.push(folder), rows.get(folder) ?? null);
  const scope = (filter: LinedFilter, query = "", picked: string[] | null = null) =>
    shownScope(load, filter, query, picked && new Set(picked)).then(x => x.sort((a, b) => a[0] - b[0] || a[1] - b[1]));

  it("takes only the rows a view filter shows, at any depth and inside a picked folder", async () => {
    expect(await scope("orphans", "", ["src"])).toEqual([[1, 2], [4, 0]]);
    expect(await scope("differences", "", ["src"])).toEqual([[1, 0], [1, 2], [4, 0]]);
    expect(await scope("same")).toEqual([[1, 3]]);
    expect(loaded).not.toContain(3);
  });

  it("takes only what a search finds, and of it what is picked", async () => {
    expect(await scope("all", "SRC/", null)).toEqual([[1, 0], [1, 2], [1, 3], [4, 0]]);
    expect(await scope("all", "src\\", ["src/main.ts"])).toEqual([[1, 0]]);
  });
});

describe("lining up a comparison", () => {
  it("puts folders first, then names in natural order regardless of case", () => {
    const rows = new Map<number, CompareRows>([[0, {
      paths: ["C:\\a", "D:\\b"],
      entries: [
        entry("file10", "same"), entry("File2", "same"), entry("zeta", "same", { folder: true }),
        entry("alpha", "same", { folder: true }), entry("file1", "same"),
      ],
    }]]);
    const { lines, missing } = lineUp(rows, new Set(), "all");
    expect(names(lines)).toEqual(["alpha", "zeta", "file1", "File2", "file10"]);
    expect(lines.every((l) => l.depth === 0 && !l.open)).toBe(true);
    expect(lines.map((l) => l.key)).toEqual(["alpha", "zeta", "file1", "file2", "file10"]);
    expect(missing).toEqual([]);
  });

  it("lists an open folder's items below it, one level deeper", () => {
    const rows = new Map<number, CompareRows>([
      [0, { paths: ["/home/a", "/home/b"], entries: [entry("Src", "inside", { folder: true, sub: 1 }), entry("z.txt", "same")] }],
      [1, { paths: ["/home/a/Src", "/home/b/Src"], entries: [entry("Lib", "same", { folder: true, sub: 2 }), entry("main.rs", "differs")] }],
    ]);
    const { lines, missing } = lineUp(rows, new Set(["src", "src/lib"]), "all");
    expect(lines.map((l) => [l.key, l.depth, l.open])).toEqual([
      ["src", 0, true], ["src/lib", 1, true], ["src/main.rs", 1, false], ["z.txt", 0, false],
    ]);
    expect(missing).toEqual([2]);
    expect(lineUp(rows, new Set(), "all").lines.map((l) => l.key)).toEqual(["src", "z.txt"]);
  });

  it("joins each side's path with that path's own separator, and none where the item is missing", () => {
    const rows = new Map<number, CompareRows>([[0, {
      paths: ["C:\\a", "/home/a"],
      entries: [entry("both.txt", "same"), entry("left.txt", "leftOnly", { side: "left" }), entry("right.txt", "rightOnly", { side: "right" })],
    }]]);
    expect(lineUp(rows, new Set(), "all").lines.map((l) => l.paths)).toEqual([
      ["C:\\a\\both.txt", "/home/a/both.txt"],
      ["C:\\a\\left.txt", null],
      [null, "/home/a/right.txt"],
    ]);
    const root = new Map<number, CompareRows>([[0, { paths: ["C:\\", "/"], entries: [entry("x", "same")] }]]);
    expect(lineUp(root, new Set(), "all").lines[0].paths).toEqual(["C:\\x", "/x"]);
  });

  it("shows the rows each filter asks for", () => {
    const rows = new Map<number, CompareRows>([[0, {
      paths: ["/a", "/b"],
      entries: [
        entry("same.txt", "same"), entry("differs.txt", "differs"), entry("newer.txt", "leftNewer"),
        entry("left.txt", "leftOnly", { side: "left" }), entry("right.txt", "rightOnly", { side: "right" }),
        entry("inner", "inside", { folder: true, sub: 1 }), entry("twin", "same", { folder: true, sub: 2 }),
      ],
    }]]);
    const shown = (filter: LinedFilter) => names(lineUp(rows, new Set(), filter).lines);
    expect(shown("all")).toEqual(["inner", "twin", "differs.txt", "left.txt", "newer.txt", "right.txt", "same.txt"]);
    expect(shown("differences")).toEqual(["inner", "differs.txt", "left.txt", "newer.txt", "right.txt"]);
    expect(shown("same")).toEqual(["inner", "twin", "same.txt"]);
    expect(shown("orphans")).toEqual(["inner", "left.txt", "right.txt"]);
  });
});

describe("moving up the roots", () => {
  it("goes up to the folder or archive that holds a root, and stops at the drive", () => {
    expect(parentPath("C:\\x\\pack.zip\\src")).toBe("C:\\x\\pack.zip");
    expect(parentPath("C:\\x\\pack.zip")).toBe("C:\\x");
    expect(parentPath("C:\\x\\")).toBe("C:\\");
    expect(parentPath("C:\\")).toBe("C:\\");
    expect(parentPath("/home/a/b")).toBe("/home/a");
  });
});
