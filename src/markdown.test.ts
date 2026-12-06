import { describe, expect, it } from "vitest";
import { blocks, spans } from "./ui/markdown";

describe("what the assistant writes", () => {
  it("can have bold and code in a line, and keeps marks that are not closed", () => {
    expect(spans("Move **all** of `*.jpg` now")).toEqual([
      { text: "Move " }, { text: "all", bold: true }, { text: " of " }, { text: "*.jpg", code: true }, { text: " now" },
    ]);
    expect(spans("2 ** 3 and a ` alone")).toEqual([{ text: "2 ** 3 and a ` alone" }]);
    expect(spans("<b>not HTML</b>")).toEqual([{ text: "<b>not HTML</b>" }]);
  });

  it("is split into paragraphs, lists, headings and code", () => {
    const found = blocks("## Result\nFirst line\nsecond line\n\n- one\n- **two**\n\n1. a\n2) b\n```sh\nls -la\n  x\n```\nEnd");
    expect(found.map((b) => b.type)).toEqual(["heading", "text", "list", "list", "code", "text"]);
    expect(found[1]).toEqual({ type: "text", spans: [{ text: "First line" }, { text: "\n" }, { text: "second line" }] });
    expect(found[2]).toEqual({ type: "list", ordered: false, items: [[{ text: "one" }], [{ text: "two", bold: true }]] });
    expect(found[3]).toMatchObject({ ordered: true, items: [[{ text: "a" }], [{ text: "b" }]] });
    expect(found[4]).toEqual({ type: "code", text: "ls -la\n  x" });
  });

  it("keeps a list together over blank lines, and shows code that is still being written", () => {
    expect(blocks("- a\n\n- b\n\ntext")).toMatchObject([{ type: "list", items: [{}, {}] }, { type: "text" }]);
    expect(blocks("so:\n```\nhalf")).toEqual([{ type: "text", spans: [{ text: "so:" }] }, { type: "code", text: "half" }]);
    expect(blocks("  \n\n")).toEqual([]);
  });
});
