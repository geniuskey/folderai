import { expect, it } from "vitest";
import { parseDelimited, serializeDelimited } from "./csvGrid";
import { alignRecords, columnMap, columnsByName, reorder, rowFor, takeRows } from "./tableCompare";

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

it("takes rows from the other table, and writes those it did not take as they were read", () => {
  const left = parseDelimited('id,name\r\n1,"a"\r\n2,"b, c"\r\n3,x\r\n', ",");
  const right = parseDelimited('id,name\r\n1,"a"\r\n2,changed\r\n4,"new"\r\n', ",");
  const pairs = alignRecords(left, right, 0);
  const cells = (pair: { left?: number; right?: number }) => right[pair.right!];
  const all = takeRows(left, pairs, new Set(pairs.filter(p => p.different)), 0, cells);
  expect(serializeDelimited(all, ",", "\r\n", true)).toBe('id,name\r\n1,"a"\r\n2,changed\r\n4,"new"\r\n');
  // Only the changed row: the row only the right has is not put in, and the row only the left has stays.
  const one = takeRows(left, pairs, new Set([pairs[2]]), 0, cells);
  expect(serializeDelimited(one, ",", "\r\n", true)).toBe('id,name\r\n1,"a"\r\n2,changed\r\n3,x\r\n');
});

it("puts a row in after the row before it, and takes one out where the other table has none", () => {
  const rows = (text: string) => text.split(" ").map(row => row.split(","));
  const [left, right] = [rows("h a b c"), rows("h a new b")];
  const pairs = alignRecords(left, right, -1);
  const picked = new Set(pairs.filter(p => p.different));
  expect(takeRows(left, pairs, picked, 0, p => right[p.right!])).toEqual(right);
  expect(takeRows(right, pairs, picked, 1, p => left[p.left!])).toEqual(left);
  const first = { right: 0, different: true };
  expect(takeRows(rows("a"), [first, { left: 0, right: 1, different: false }], new Set([first]), 0, () => ["x"])).toEqual([["x"], ["a"]]);
});

it("lands a row in the columns of the same name, and keeps cells of columns the other table has not", () => {
  const left = [["id", "name", "note"], ["1", "a", "kept"]];
  const right = [["name", "id", "extra"], ["b", "1", "e"]];
  const order = columnsByName(left, right)!;
  const width: [number, number] = [left[0].length, right[0].length];
  expect(rowFor(right[1], left[1], columnMap(order, width, 0))).toEqual(["1", "b", "kept"]);
  expect(rowFor(left[1], right[1], columnMap(order, width, 1))).toEqual(["a", "1", "e"]);
  expect(rowFor(left[1], undefined, columnMap(order, width, 1))).toEqual(["a", "1", ""]);
});
