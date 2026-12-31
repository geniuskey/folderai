import { beforeEach, expect, it } from "vitest";
import { clipHistory, forgetMoved, rememberClip } from "./store";

beforeEach(() => {
  clipHistory.value = [];
});

it("keeps the newest sets first, once each, and only ten", () => {
  rememberClip({ mode: "copy", paths: ["C:\\a"] });
  rememberClip({ mode: "move", paths: ["C:\\b", "C:\\c"] });
  rememberClip({ mode: "copy", paths: ["C:\\a"] });
  rememberClip({ mode: "copy", paths: ["C:\\a"] });
  rememberClip(null);
  rememberClip({ mode: "copy", paths: [] });
  expect(clipHistory.peek()).toEqual([
    { mode: "copy", paths: ["C:\\a"] },
    { mode: "move", paths: ["C:\\b", "C:\\c"] },
  ]);
  for (let i = 0; i < 12; i++) rememberClip({ mode: "copy", paths: [`C:\\${i}`] });
  expect(clipHistory.peek()).toHaveLength(10);
  expect(clipHistory.peek()[0].paths).toEqual(["C:\\11"]);
});

it("forgets cut files once they are moved, but not copies of them", () => {
  rememberClip({ mode: "copy", paths: ["C:\\b"] });
  rememberClip({ mode: "move", paths: ["C:\\b", "C:\\c"] });
  forgetMoved(["C:\\b", "C:\\c"]);
  expect(clipHistory.peek()).toEqual([{ mode: "copy", paths: ["C:\\b"] }]);
});

it("keeps skipped cut items available to retry without duplicating earlier lists", () => {
  rememberClip({ mode: "move", paths: ["a", "b"] });
  rememberClip({ mode: "copy", paths: ["a", "c"] });
  rememberClip({ mode: "move", paths: ["a", "b", "c"] });
  forgetMoved(["c"]);
  expect(clipHistory.peek()).toEqual([{ mode: "move", paths: ["a", "b"] }, { mode: "copy", paths: ["a", "c"] }]);
});
