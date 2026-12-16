import { describe, expect, it } from "vitest";
import {
  columnValues, compactJson, CONVERSIONS, endingOf, invertCase, lineEnding, removeDuplicates, sameFormat, sentenceCase, SORTS, tabsToSpaces, whereFrom, withEnding,
} from "./textEditing";

describe("line endings", () => {
  it("takes the most frequent, or the system's for a single line", () => {
    expect(lineEnding("a\r\nb\r\nc\nd")).toBe("\r\n");
    expect(lineEnding("a\nb\nc\r\nd")).toBe("\n");
    expect(lineEnding("a\rb\rc")).toBe("\r");
    expect(lineEnding("one line", "\n")).toBe("\n");
    expect(lineEnding("one line")).toBe("\r\n");
  });

  it("writes the editor's lines with the chosen ending", () => {
    expect(withEnding("a\nb\n", "\r\n")).toBe("a\r\nb\r\n");
    expect(withEnding("a\nb\n", "\r")).toBe("a\rb\r");
    expect(withEnding("a\nb\n", "\n")).toBe("a\nb\n");
  });

  it("counts a new encoding or ending as a change", () => {
    expect(sameFormat({ encoding: "utf8", ending: "\n" }, { encoding: "utf8", ending: "\n" })).toBe(true);
    expect(sameFormat({ encoding: "utf8", ending: "\n" }, { encoding: "cp949", ending: "\n" })).toBe(false);
    expect(sameFormat({ encoding: "utf8", ending: "\n" }, { encoding: "utf8", ending: "\r\n" })).toBe(false);
  });
});

describe("line tools", () => {
  it("sorts with numbers by value, and keeps equal lines in order", () => {
    expect(SORTS.ascending(["file10", "file2", "File1"])).toEqual(["File1", "file2", "file10"]);
    expect(SORTS.descending(["b", "a", "c"])).toEqual(["c", "b", "a"]);
    expect(SORTS.ignoringCase(["b", "B", "a", "A"])).toEqual(["a", "A", "b", "B"]);
    expect(SORTS.byNumber(["10 ten", "x", "-2", "1,000", "3.5", "", "2e1"])).toEqual(["-2", "3.5", "10 ten", "2e1", "1,000", "", "x"]);
    expect(SORTS.byLength(["ccc", "a", "bb", "가"])).toEqual(["a", "가", "bb", "ccc"]);
    expect(SORTS.reverse(["a", "b", "c"])).toEqual(["c", "b", "a"]);
  });

  it("shuffles every line into some place", () => {
    const lines = ["a", "b", "c", "d"];
    expect(SORTS.shuffle(lines, () => 0)).toEqual(["b", "c", "d", "a"]);
    expect(SORTS.shuffle(lines).sort()).toEqual(lines);
  });

  it("removes repeated lines, or those that repeat the line above", () => {
    expect(removeDuplicates(["a", "b", "a", "a", "c", "b"])).toEqual(["a", "b", "c"]);
    expect(removeDuplicates(["a", "a", "b", "a", "a"], true)).toEqual(["a", "b", "a"]);
  });

  it("follows each line to where it was put, for its bookmark to go with it", () => {
    const lines = ["pear", "b", "apple", "b", "", "b"];
    // Equal lines keep their order, as the stable sorts do.
    expect(whereFrom(lines, SORTS.ascending(lines))).toEqual([4, 2, 1, 3, 5, 0]);
    // Removing keeps the first of the same lines, or the first of each run.
    expect(whereFrom(lines, removeDuplicates(lines))).toEqual([0, 1, 2, 4]);
    expect(whereFrom(["a", "a", "b", "a", "a"], ["a", "b", "a"])).toEqual([0, 2, 3]);
    expect(whereFrom(lines, lines.filter(Boolean))).toEqual([0, 1, 2, 3, 5]);
    // Lines changed in place stay where they are.
    expect(whereFrom(["a ", "a"], ["a", "a"])).toEqual([0, 1]);
    expect(whereFrom(["a", "b"], ["c"])).toBeNull();
  });

  it("turns tabs into spaces to the next tab stop", () => {
    expect(tabsToSpaces("\ta\tbc\td", 4)).toBe("    a   bc  d");
    expect(tabsToSpaces("한\tx", 2)).toBe("한 x");
  });

  it("changes case the ways Notepad++ does", () => {
    expect(invertCase("Hello wORLD 한")).toBe("hELLO World 한");
    expect(sentenceCase("hELLO there. how ARE you?\nnew line")).toBe("Hello there. How are you?\nNew line");
  });
});

describe("column editor", () => {
  it("repeats text", () => {
    expect(columnValues({ kind: "text", text: "| " }, 3)).toEqual(["| ", "| ", "| "]);
  });

  it("counts, repeats and pads numbers", () => {
    const number = { kind: "number", start: 1, step: 1, repeat: 1, base: 10, pad: "none" } as const;
    expect(columnValues(number, 3)).toEqual(["1", "2", "3"]);
    expect(columnValues({ ...number, start: 8, pad: "zeros" }, 3)).toEqual(["08", "09", "10"]);
    expect(columnValues({ ...number, start: 8, pad: "spaces" }, 3)).toEqual([" 8", " 9", "10"]);
    expect(columnValues({ ...number, start: 0, step: 5, repeat: 2 }, 5)).toEqual(["0", "0", "5", "5", "10"]);
    expect(columnValues({ ...number, start: 254, base: 16, pad: "zeros" }, 3)).toEqual(["0FE", "0FF", "100"]);
    expect(columnValues({ ...number, start: -1, pad: "zeros" }, 12)).toEqual(
      ["-1", "00", "01", "02", "03", "04", "05", "06", "07", "08", "09", "10"]);
    expect(columnValues({ ...number, base: 2 }, 3)).toEqual(["1", "10", "11"]);
  });
});

describe("conversions", () => {
  it("encodes and decodes Base64 as UTF-8", () => {
    expect(CONVERSIONS.base64Encode("한글 ok")).toBe("7ZWc6riAIG9r");
    expect(CONVERSIONS.base64Decode("7ZWc6riAIG9r")).toBe("한글 ok");
    expect(CONVERSIONS.base64Decode("aGk")).toBe("hi");
    expect(() => CONVERSIONS.base64Decode("!!")).toThrow();
    expect(() => CONVERSIONS.base64Decode("/w==")).toThrow();
  });

  it("encodes and decodes web addresses and HTML", () => {
    expect(CONVERSIONS.urlEncode("a b&c=한")).toBe("a%20b%26c%3D%ED%95%9C");
    expect(CONVERSIONS.urlDecode("a+b%26c")).toBe("a b&c");
    expect(() => CONVERSIONS.urlDecode("%E0%A4%A")).toThrow();
    expect(CONVERSIONS.htmlEscape(`<a href="x">'&'</a>`)).toBe("&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;");
    expect(CONVERSIONS.htmlUnescape("&lt;b&gt; &amp;amp; &#54620; &#xD55C; &nbsp;&unknown;")).toBe("<b> &amp; 한 한 \u00a0&unknown;");
  });

  it("compacts JSON but leaves its strings and comments alone", () => {
    expect(compactJson('{\n  "a b": [1, 2],\n  "c": "x \\" y"\n}\n')).toBe('{"a b":[1,2],"c":"x \\" y"}');
    expect(compactJson('{ "url": "http://x" }')).toBe('{"url":"http://x"}');
    expect(compactJson('{ // note\n "a": 1 }')).toBeNull();
  });
});

describe("endingOf", () => {
  it("names the line ending a preview uses", () => {
    expect(endingOf("a\r\nb\r\n")).toBe("CRLF");
    expect(endingOf("a\nb")).toBe("LF");
    expect(endingOf("a\rb")).toBe("CR");
    expect(endingOf("a\r\nb\n")).toBe("mixed");
    expect(endingOf("one line")).toBeNull();
  });
});
