import { describe, expect, it } from "vitest";
import { lineEnding, sameFormat, withEnding } from "./textEditing";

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
