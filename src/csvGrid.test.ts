import { expect, it } from "vitest";
import {
  areaOf, cellsOf, clearArea, columnName, deleteColumns, deleteRows, fromClipboardText, insertColumns, insertRows,
  parseDelimited, pasteBlock, serializeDelimited, setBlock, summarize, toClipboardHtml, toClipboardText,
} from "./csvGrid";

it("reads quoted fields, doubled quotes, line breaks in values and every kind of line end", () => {
  expect(parseDelimited('a,"b,1","say ""hi"""\r\n"two\nlines",,x\ny', ",")).toEqual([
    ["a", "b,1", 'say "hi"'], ["two\nlines", "", "x"], ["y"],
  ]);
  expect(parseDelimited("a\tb\n", "\t")).toEqual([["a", "b"]]);
  expect(parseDelimited("a,b,\r", ",")).toEqual([["a", "b", ""]]);
  expect(parseDelimited("a\n\nb", ",")).toEqual([["a"], [""], ["b"]]);
  expect(parseDelimited("", ",")).toEqual([]);
  expect(parseDelimited('5" pipe,"open', ",")).toEqual([['5" pipe', "open"]]);
});

it("writes rows that were not edited as they were read, and quotes only what needs it", () => {
  const text = '"a",b\r\n1,"2"\r\n';
  const rows = parseDelimited(text, ",");
  expect(serializeDelimited(rows, ",", "\r\n", true)).toBe(text);
  const edited = setBlock(rows, 1, 1, [["x,y"]]);
  expect(serializeDelimited(edited, ",", "\r\n", true)).toBe('"a",b\r\n1,"x,y"\r\n');
  expect(serializeDelimited([['q"', "line\nbreak", "plain"]], "\t", "\n", false)).toBe('"q"""\t"line\nbreak"\tplain');
});

it("copies cells as Excel does, and reads back what it copied", () => {
  const cells = [["a", "tab\there"], ["new\nline", 'q"']];
  const text = toClipboardText(cells);
  expect(text).toBe('a\t"tab\there"\r\n"new\nline"\t"q"""\r\n');
  expect(fromClipboardText(text)).toEqual(cells);
  expect(fromClipboardText("")).toEqual([[""]]);
  expect(toClipboardHtml([["<b>", "x\ny"]])).toContain("<td>&#60;b&#62;</td><td>x<br");
});

it("selects whole rows and columns by the sheet's size, and gives empty values past a short row", () => {
  const rows = [["a", "b", "c"], ["d"]];
  expect(areaOf({ anchor: { r: 1, c: 2 }, focus: { r: 0, c: 1 } }, 2, 3)).toEqual({ top: 0, left: 1, bottom: 1, right: 2 });
  expect(areaOf({ anchor: { r: 0, c: 1 }, focus: { r: 0, c: 1 }, cols: true }, 2, 3)).toEqual({ top: 0, left: 1, bottom: 1, right: 1 });
  expect(cellsOf(rows, { top: 0, left: 1, bottom: 1, right: 2 })).toEqual([["b", "c"], ["", ""]]);
});

it("edits without changing the rows it was given", () => {
  const rows = [["a", "b"], ["c"]];
  expect(setBlock(rows, 1, 2, [["x"], ["y", "z"]])).toEqual([["a", "b"], ["c", "", "x"], ["", "", "y", "z"]]);
  expect(clearArea(rows, { top: 0, left: 1, bottom: 1, right: 1 })).toEqual([["a", ""], ["c"]]);
  expect(insertRows(rows, 1, 1, 2)).toEqual([["a", "b"], ["", ""], ["c"]]);
  expect(deleteRows(rows, 0, 0)).toEqual([["c"]]);
  expect(insertColumns(rows, 1, 1)).toEqual([["a", "", "b"], ["c", ""]]);
  expect(deleteColumns(rows, 0, 0)).toEqual([["b"], []]);
  expect(rows).toEqual([["a", "b"], ["c"]]);
});

it("fills a selection with one value or a block that fits it evenly", () => {
  expect(pasteBlock([["x"]], { top: 0, left: 0, bottom: 1, right: 1 })).toEqual([["x", "x"], ["x", "x"]]);
  expect(pasteBlock([["a", "b"]], { top: 0, left: 0, bottom: 1, right: 3 })).toEqual([["a", "b", "a", "b"], ["a", "b", "a", "b"]]);
  expect(pasteBlock([["a", "b"]], { top: 0, left: 0, bottom: 0, right: 2 })).toEqual([["a", "b"]]);
});

it("names columns and sums numbers", () => {
  expect([0, 25, 26, 701, 702].map(columnName)).toEqual(["A", "Z", "AA", "ZZ", "AAA"]);
  expect(summarize([["1", "x", ""], ["1,000", "2.5", "-"]], { top: 0, left: 0, bottom: 1, right: 2 })).toEqual({ count: 5, numbers: 3, sum: 1003.5 });
});
