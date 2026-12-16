import { expect, it } from "vitest";
import { copyBlock, lineRange, type Change } from "./lineCompare";

const change = (a: number, b: number, c: number, d: number): Change => ({
  originalStartLineNumber: a, originalEndLineNumber: b, modifiedStartLineNumber: c, modifiedEndLineNumber: d,
});

it("copies a replacement in either direction without normalizing untouched lines", () => {
  const pair: [string, string] = ["a\r\nb\r\nc\nd", "a\nx\ny\nc\nd"];
  const block = change(2, 2, 2, 3);
  expect(copyBlock(pair, block, 0)).toBe("a\r\nx\r\ny\r\nc\nd");
  expect(copyBlock(pair, block, 1)).toBe("a\nb\nc\nd");
});

it("understands an empty side as an insertion after the given line", () => {
  expect(lineRange(change(0, 0, 1, 1), 0)).toEqual([0, 0]);
  for (const [a, b, block] of [
    ["a", "x\na", change(0, 0, 1, 1)],
    ["a\nb", "a\nx\nb", change(1, 0, 2, 2)],
    ["a", "a\nx", change(1, 0, 2, 2)],
    ["a", "a\n", change(1, 0, 2, 2)],
    ["", "x", change(1, 1, 1, 1)],
    ["", "x\n", change(0, 0, 1, 1)],
    ["a\n", "a\nx\n", change(1, 0, 2, 2)],
  ] as const) {
    expect(copyBlock([a, b], block, 0)).toBe(b);
    expect(copyBlock([a, b], block, 1)).toBe(a);
    expect(copyBlock([b, a], change(block.modifiedStartLineNumber, block.modifiedEndLineNumber,
      block.originalStartLineNumber, block.originalEndLineNumber), 0)).toBe(a);
  }
});
