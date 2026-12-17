import { expect, it } from "vitest";
import { blockEdits, counterpart, differenceReport, editEndings, lineRange, type Change, type Column } from "./lineCompare";
import { exact, filteredChanges } from "./compareRules";
import { lineEnding } from "./textEditing";

/** Apply the same LF edits Monaco receives, with offsets in the original file. */
function merge(pair: [string, string], changes: Change[], to: Column) {
  const lines = pair.map(s => s.split(/\r\n?|\n/)) as [string[], string[]];
  const token = (s: string) => s === "\r\n" ? "W" : s;
  const preferred = token(lineEnding(pair[to], lineEnding(pair[1 - to], "\n")));
  const edits = blockEdits(lines, changes, to).reverse();
  const separators = editEndings((pair[to].match(/\r\n?|\n/g) ?? []).map(token).join(""), edits, preferred);
  const at = (n: number, c: number) => lines[to].slice(0, n - 1).reduce((a, b) => a + b.length + 1, c - 1);
  let value = lines[to].join("\n");
  for (const { range: r, text } of edits) {
    value = value.slice(0, at(r.startLineNumber, r.startColumn)) + text + value.slice(at(r.endLineNumber, r.endColumn));
  }
  let i = 0;
  return value.replace(/\n/g, () => separators[i++] === "W" ? "\r\n" : separators[i - 1]);
}

const copyBlock = (pair: [string, string], change: Change, to: Column) => merge(pair, [change], to);

const change = (a: number, b: number, c: number, d: number): Change => ({
  originalStartLineNumber: a, originalEndLineNumber: b, modifiedStartLineNumber: c, modifiedEndLineNumber: d,
});

it("copies a replacement in either direction without normalizing untouched lines", () => {
  const pair: [string, string] = ["a\r\nb\r\nc\nd", "a\nx\ny\nc\nd"];
  const block = change(2, 2, 2, 3);
  expect(copyBlock(pair, block, 0)).toBe("a\r\nx\r\ny\r\nc\nd");
  expect(copyBlock(pair, block, 1)).toBe("a\nb\nc\nd");
});

it("retains each existing separator when the replacement has the same number of lines", () => {
  const pair: [string, string] = ["a\r\nb\nc\n", "x\ny\nc\n"];
  expect(copyBlock(pair, change(1, 2, 1, 2), 0)).toBe("x\r\ny\nc\n");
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

it("keeps the original spelling of matched lines in a filtered merge and report", () => {
  const pair: [string, string] = ["A b\nleft\nEND", " ab \nright\nend"];
  const changes = filteredChanges(pair, { ...exact, spaces: "all", ignoreCase: true })!;
  expect(changes).toEqual([change(2, 2, 2, 2)]);
  expect(merge(pair, changes, 1)).toBe(" ab \nleft\nend");
  expect(merge(pair, changes, 0)).toBe("A b\nright\nEND");
  expect(differenceReport(["a", "b"], changes, (i, line) => pair[i].split("\n")[line - 1]))
    .toBe("--- a\n+++ b\n@@ -2,1 +2,1 @@\n-left\n+right\n");
  expect(filteredChanges([" A ", "A"], { ...exact, spaces: "trim" })).toEqual([]);
  expect(filteredChanges(["A B", "AB"], { ...exact, spaces: "trim" })).toHaveLength(1);
});

it("preserves ignored blank lines inside replacements", () => {
  const pair: [string, string] = ["first\n   \nsecond\nlast", "a\nb\nlast"];
  const changes = filteredChanges(pair, { ...exact, blanks: true })!;
  expect(merge(pair, changes, 0)).toBe("a\n   \nb\nlast");
  expect(merge(pair, changes, 1)).toBe("first\nsecond\nlast");
});

it("applies whole batches in both directions, including empty lines and EOF", () => {
  const samples = ["", "a", "a\n", "\nb", "a\nb", "b\na", "a\n\nb", "b\n\n", "c\n\nd\n", "\n\n", "x\na\n \nb\ny"];
  for (const left of samples) for (const right of samples) {
    const pair: [string, string] = [left, right];
    for (const blanks of [true, false]) {
      const rules = { ...exact, blanks };
      const changes = filteredChanges(pair, rules)!;
      for (const i of [0, 1] as const) {
        const result = merge(pair, changes, i);
        expect(filteredChanges([result, pair[1 - i]], rules), JSON.stringify({ pair, result, changes, i })).toEqual([]);
      }
    }
  }
});

it("finds the line beside each line, across changes and gaps", () => {
  // Line 2 changed into two lines, and line 5 was removed.
  const changes = [change(2, 2, 2, 3), change(5, 5, 5, 0)];
  expect([1, 2, 3, 4, 5, 6].map(n => counterpart(changes, 0, n))).toEqual([1, 2, 4, 5, null, 6]);
  expect([1, 2, 3, 4, 5, 6].map(n => counterpart(changes, 1, n))).toEqual([1, 2, null, 3, 4, 6]);
  expect(counterpart([], 1, 7)).toBe(7);
});
