import { describe, expect, it } from "vitest";
import { ANALYSIS_COLUMNS, DEFAULTS, analysisColumnsFrom, iconSizeIn, moveLine, stepFrom } from "./layout";
import type { View } from "./layout";

describe("size analysis columns", () => {
  it("starts with dates hidden and preserves older customized layouts", () => {
    expect(DEFAULTS.analysisModified).toBe(false);
    expect(analysisColumnsFrom(["size", "trend", "share"])).toEqual(["size", "trend", "share", "modified"]);
    const order = ["modified", "trend", "size", "share"];
    expect(analysisColumnsFrom(order)).toEqual(order);
  });

  it("recovers from unknown, incomplete or duplicate column orders", () => {
    for (const order of [null, [], ["share", "size"], ["bad", "share", "size"], ["size", "size", "trend"], ["share", "modified", "size"]]) {
      expect(analysisColumnsFrom(order)).toEqual(ANALYSIS_COLUMNS);
    }
  });
});

/** Where Ctrl with the wheel goes, notch by notch, from a view. */
function walk(view: View, step: number) {
  const seen: string[] = [];
  for (let at: { view: View; size: number | null } | null = { view, size: null }; at; at = stepFrom(at.view, at.size, step)) {
    seen.push(at.size ? `${at.view}@${at.size}` : at.view);
  }
  return seen;
}

describe("Ctrl with the wheel", () => {
  it("grows the icons a little at a time between the icon views", () => {
    expect(walk("details", -1)).toEqual([
      "details", "list", "small", "small@20", "small@24", "small@28", "small@32", "medium", "medium@56",
      "medium@64", "medium@72", "medium@80", "large", "large@112",
      "large@128", "large@160", "large@192", "large@224", "huge",
    ]);
  });

  it("shrinks them the same way back, then goes on through the other views", () => {
    expect(walk("huge", 1)).toEqual([
      "huge", "large@224", "large@192", "large@160", "large@128", "large@112", "large", "medium@80", "medium@72",
      "medium@64", "medium@56", "medium", "small@32", "small@28", "small@24", "small@20", "small", "list", "details", "tiles", "content",
    ]);
  });

  it("keeps only sizes that belong to the view", () => {
    expect(iconSizeIn("small", 24)).toBe(24);
    expect(iconSizeIn("small", 16)).toBeNull();
    expect(iconSizeIn("small", 48)).toBeNull();
    expect(iconSizeIn("large", 128)).toBe(128);
    expect(iconSizeIn("large", 96)).toBeNull();
    expect(iconSizeIn("medium", 128)).toBeNull();
    expect(iconSizeIn("details", 64)).toBeNull();
    expect(iconSizeIn("large", 100)).toBeNull();
    expect(iconSizeIn("large", "128")).toBeNull();
  });
});

describe("a line between columns", () => {
  const least = [100, 50, 50, 50];
  it("follows the pointer, taking from the next column", () => {
    expect(moveLine([200, 100, 100, 100], least, 1, 30)).toEqual([200, 130, 70, 100]);
    expect(moveLine([200, 100, 100, 100], least, 1, -30)).toEqual([200, 70, 130, 100]);
  });
  it("pushes the columns beyond one that is at its least", () => {
    expect(moveLine([200, 100, 60, 100], least, 1, 40)).toEqual([200, 140, 50, 70]);
    expect(moveLine([200, 60, 60, 100], least, 2, -40)).toEqual([180, 50, 50, 140]);
  });
  it("stops once every column it pushes is at its least", () => {
    expect(moveLine([200, 100, 60, 60], least, 1, 100)).toEqual([200, 120, 50, 50]);
    expect(moveLine([100, 50, 100, 100], least, 1, -40)).toEqual([100, 50, 100, 100]);
  });
});
