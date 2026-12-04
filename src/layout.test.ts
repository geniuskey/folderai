import { describe, expect, it } from "vitest";
import { iconSizeIn, stepFrom } from "./layout";
import type { View } from "./layout";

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
      "details", "list", "small", "medium", "medium@56", "medium@64", "medium@72", "medium@80", "large", "large@112",
      "large@128", "large@160", "large@192", "large@224", "huge",
    ]);
  });

  it("shrinks them the same way back, then goes on through the other views", () => {
    expect(walk("huge", 1)).toEqual([
      "huge", "large@224", "large@192", "large@160", "large@128", "large@112", "large", "medium@80", "medium@72",
      "medium@64", "medium@56", "medium", "small", "list", "details", "tiles", "content",
    ]);
  });

  it("keeps only sizes that belong to the view", () => {
    expect(iconSizeIn("large", 128)).toBe(128);
    expect(iconSizeIn("large", 96)).toBeNull();
    expect(iconSizeIn("medium", 128)).toBeNull();
    expect(iconSizeIn("details", 64)).toBeNull();
    expect(iconSizeIn("large", 100)).toBeNull();
    expect(iconSizeIn("large", "128")).toBeNull();
  });
});
