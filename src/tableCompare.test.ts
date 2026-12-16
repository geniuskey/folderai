import { expect, it } from "vitest";
import { parseDelimited } from "./csvGrid";
import { alignRecords } from "./tableCompare";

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
