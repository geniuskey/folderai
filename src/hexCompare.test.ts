import { expect, it } from "vitest";
import type { ByteRun } from "./api";
import { byteAt, runAt } from "./ui/HexCompare";

it("finds where each file's byte is at a place of the view, with gaps where one has none", () => {
  const runs: ByteRun[] = [
    { at: [0, 0], len: [4, 4], same: true }, { at: [4, 4], len: [0, 3], same: false },
    { at: [4, 7], len: [5, 5], same: true }, { at: [9, 12], len: [2, 1], same: false },
  ];
  const starts = [0, 4, 7, 12];
  expect([0, 3, 4, 6, 7, 11, 12, 13].map(place => runAt(starts, place))).toEqual([0, 0, 1, 1, 2, 2, 3, 3]);
  expect([3, 4, 6, 7, 12, 13].map(place => byteAt(runs, starts, place))).toEqual([[3, 3], [-1, 4], [-1, 6], [4, 7], [9, 12], [10, -1]]);
  expect(byteAt([], [], 0)).toEqual([-1, -1]);
});
