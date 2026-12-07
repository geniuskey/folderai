import { describe, expect, it } from "vitest";
import { hasTagTerm, tagOf, tagQuery } from "./tags";

describe("tag searches", () => {
  it("quote names that the search syntax would split", () => {
    expect(tagQuery("업무")).toBe("tag:업무");
    expect(tagQuery("내 태그")).toBe('tag:"내 태그"');
    expect(tagQuery("a|b")).toBe('tag:"a|b"');
    for (const name of ["업무", "내 태그", "a|b"]) expect(tagOf(tagQuery(name))).toBe(name);
  });

  it("know a search for one tag from one that combines terms", () => {
    expect(tagOf(" TAG:업무 ")).toBe("업무");
    expect(tagOf("tag:업무 ext:pdf")).toBeNull();
    expect(tagOf("tag:")).toBeNull();
    expect(tagOf("보고서")).toBeNull();
    expect(hasTagTerm("*.pdf !tag:업무")).toBe(true);
    expect(hasTagTerm("a|tag:b")).toBe(true);
    expect(hasTagTerm("nottag:x")).toBe(false);
    expect(hasTagTerm("memo:세무")).toBe(true);
    expect(hasTagTerm("*.pdf 메모:")).toBe(true);
    expect(hasTagTerm("nomemo:x")).toBe(false);
  });
});
