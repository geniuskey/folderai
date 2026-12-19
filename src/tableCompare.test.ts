import { expect, it } from "vitest";
import { parseDelimited } from "./csvGrid";
import { alignRecords, columnsByName, reorder } from "./tableCompare";

it("aligns reordered CSV and TSV records by key, including quoted newlines", () => {
  const a = parseDelimited('id,data\n1,"a\nb"\n2,two', ",");
  const b = parseDelimited('id\tdata\n2\ttwo\n1\t"a\nb"', "\t");
  expect(alignRecords(a, b, -1).filter(x => x.different)).toHaveLength(2);
  expect(alignRecords(a, b, 0).filter(x => x.different)).toHaveLength(0);
});

it("retains duplicate keys, added records, missing columns and explicit empty fields", () => {
  expect(alignRecords([["x", "1"], ["x", "2"], ["x"]], [["y", "2"], ["x", "1"], ["x", ""]], 0)).toEqual([
    { left: 0, right: 1, different: false }, { left: 1, right: 2, different: true },
    { left: 2, different: true }, { right: 0, different: true },
  ]);
  expect(alignRecords([["x"]], [["x", ""]], 1)).toHaveLength(2);
});

it("without a key, keeps the rows after one put in or taken out paired with their own", () => {
  const rows = (text: string) => text.split(" ").map(row => row.split(","));
  expect(alignRecords(rows("h a,1 b,2 c,3"), rows("h new,0 a,1 b,2 c,3"), -1)).toEqual([
    { left: 0, right: 0, different: false }, { right: 1, different: true },
    { left: 1, right: 2, different: false }, { left: 2, right: 3, different: false }, { left: 3, right: 4, different: false },
  ]);
  // A stretch that changed pairs its rows in order, and what is left over stands alone.
  expect(alignRecords(rows("h a,1 b,2 x,9 z"), rows("h a,7 z"), -1)).toEqual([
    { left: 0, right: 0, different: false }, { left: 1, right: 1, different: true },
    { left: 2, different: true }, { left: 3, different: true }, { left: 4, right: 2, different: false },
  ]);
  expect(alignRecords([], rows("a"), -1)).toEqual([{ right: 0, different: true }]);
});

it("puts columns beside those of the same name, whatever their order", () => {
  const left = [["id", "name", "note"], ["1", "a", "x"]];
  const right = [["name", "extra", "id"], ["a", "!", "1"]];
  const order = columnsByName(left, right)!;
  expect(order).toEqual([2, 0, -1, 1]);
  expect(reorder(right, order)).toEqual([["id", "name", "", "extra"], ["1", "a", "", "!"]]);
  expect(alignRecords(left, reorder([["name", "note", "id"], ["a", "x", "1"]], [2, 0, 1]), -1).some(pair => pair.different)).toBe(false);
  // The same order already, names that repeat or are empty, or none in common: by position.
  expect([columnsByName(left, left), columnsByName([["a", "a"]], [["a", "b"]]), columnsByName([["a", ""]], [["b", "a"]]), columnsByName([["a"]], [["b"]]), columnsByName([], left)])
    .toEqual([null, null, null, null, null]);
});
