import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "./api";
import type { Row, CompareView, SyncPlan, SyncStep } from "./api";
import { activeId, closeTab, comparisonId, comparisons, comparing, confirmWindowClose, cycleTab, dialog, guardWindow, openComparison, panes, patch, patchComparison, selectTab, tabs, type Tab } from "./store";
import { chooseFolders, compareContents, comparePair, comparePaths, compareSelection, refreshResults, toggleCompare, firstChoices, markOf, picksOf, syncTotals } from "./folderCompare";

const step = (path: string, action: SyncStep["action"], to: SyncStep["to"], sizes: SyncStep["sizes"], conflict = false): SyncStep =>
  ({ path, folder: false, action, to, sizes, conflict });

const plan: SyncPlan = {
  direction: "both",
  mirror: false,
  online: 0,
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

it("finds a row's mark by its name in any case", () => {
  const view: CompareView = { side: "left", items: { "report.docx": "newer" }, other: "D:\\b", missing: 0 };
  expect(markOf(view, "Report.DOCX")).toBe("newer");
  expect(markOf(view, "other.txt")).toBeNull();
  expect(markOf(undefined, "Report.docx")).toBeNull();
});

describe("comparing the selected pair", () => {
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
      const compare = vi.spyOn(api, "compareFolders").mockResolvedValue({
        id: 2, summary: { leftOnly: 0, rightOnly: 0, leftNewer: 0, rightNewer: 0, same: 1, differs: 0, skipped: 0 },
      });
      await toggleCompare();
      expect(compare).toHaveBeenLastCalledWith(1, "/1", "/2", { by: "content", ignoreHour: true });
      await comparePaths("/1", "/2", "time");
      expect(compare).toHaveBeenLastCalledWith(1, "/1", "/2", { by: "time", ignoreHour: true });
      dialog.value = null;
      await compareContents(tabs.peek()[1]);
      expect(compare).toHaveBeenLastCalledWith(1, "/1", "/2", { by: "content", ignoreHour: true });
      expect(dialog.peek()).toEqual({ type: "compareResults", id: 2, roots: ["/1", "/2"] });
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
      const compare = vi.spyOn(api, "compareFolders").mockResolvedValue({
        id: 2, summary: { leftOnly: 0, rightOnly: 0, leftNewer: 0, rightNewer: 0, same: 0, differs: 1, skipped: 0 },
      });
      const folder = (path: string) => ({ path, kind: "dir", folder: true }) as Row;
      await comparePair(folder("/parent/a"), folder("/parent/b"));
      expect(compare).toHaveBeenCalledWith(1, "/parent/a", "/parent/b", { by: "content", ignoreHour: false });
      expect(dialog.peek()).toEqual({ type: "compareResults", id: 2, roots: ["/parent/a", "/parent/b"] });
    } finally {
      layout.value = previous;
    }
  });

  it("refreshes the original results after a merge while viewing subfolders", async () => {
    vi.stubGlobal("window", { setInterval });
    tabs.value = [tab(1), tab(2)];
    panes.value = [1, 2];
    const options = { by: "content", ignoreHour: false } as const;
    const roots = ["/a", "/b"] as const;
    comparing.value = { id: 7, roots, options, job: null, summary: null, error: null, mirror: false, differencesOnly: false };
    dialog.value = { type: "compareResults", id: 7, roots };
    vi.spyOn(api, "compareRelease").mockResolvedValue(undefined);
    vi.spyOn(api, "agentStart").mockResolvedValue(8);
    const compare = vi.spyOn(api, "compareFolders").mockResolvedValue({
      id: 9, summary: { leftOnly: 0, rightOnly: 0, leftNewer: 0, rightNewer: 0, same: 1, differs: 0, skipped: 0 },
    });
    await refreshResults();
    expect(compare).toHaveBeenCalledWith(8, "/a", "/b", options);
    expect(dialog.peek()).toEqual({ type: "compareResults", id: 9, roots });
  });
});
