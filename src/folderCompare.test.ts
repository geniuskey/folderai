import { describe, expect, it } from "vitest";
import type { CompareView, SyncPlan, SyncStep } from "./api";
import { firstChoices, markOf, picksOf, syncTotals } from "./folderCompare";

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
