import { describe, expect, it } from "vitest";
import type { ArchiveEntry } from "./api";
import { buildTree, choose, everything, extOf, moveTo, NOTHING, onScreen, topmost, visibleLines } from "./previewList";

const entry = (path: string, change: Partial<ArchiveEntry> = {}): ArchiveEntry => ({
  path, dir: false, size: 10, packed: 4, modified: null, encrypted: false, problem: null, ...change,
});

describe("preview list selection", () => {
  it("selects by click, Ctrl and Shift as the file list does", () => {
    let s = choose(NOTHING, 2, "one");
    expect([...s.selected]).toEqual([2]);
    s = choose(s, 5, "range");
    expect([...s.selected].sort()).toEqual([2, 3, 4, 5]);
    s = choose(s, 0, "range");
    expect([...s.selected].sort()).toEqual([0, 1, 2]);
    s = choose(s, 1, "toggle");
    expect([...s.selected].sort()).toEqual([0, 2]);
    s = choose(s, 7, "toggle");
    expect([...s.selected].sort()).toEqual([0, 2, 7]);
    expect(choose(NOTHING, 3, "range").selected).toEqual(new Set([3]));
  });

  it("moves with the keys, and stays inside the list", () => {
    let s = moveTo(NOTHING, 0, 4, false);
    s = moveTo(s, s.cursor + 1, 4, true);
    s = moveTo(s, s.cursor + 9, 4, true);
    expect([...s.selected].sort()).toEqual([0, 1, 2, 3]);
    expect(moveTo(s, -3, 4, false).selected).toEqual(new Set([0]));
    expect(moveTo(s, 1, 0, false)).toBe(NOTHING);
    expect(everything(3).selected).toEqual(new Set([0, 1, 2]));
    expect(everything(0)).toBe(NOTHING);
  });

  it("draws only the rows on screen", () => {
    expect(onScreen(0, 100, 20, 1000, 0)).toEqual({ start: 0, end: 5 });
    expect(onScreen(400, 100, 20, 1000, 2)).toEqual({ start: 18, end: 27 });
    expect(onScreen(400, 100, 20, 10, 2)).toEqual({ start: 18, end: 18 });
  });
});

describe("archive tree", () => {
  const tree = buildTree([
    entry("docs/", { dir: true, path: "docs", size: 0, packed: 0, modified: 5 }),
    entry("docs/b.txt"),
    entry("docs/deep/a 10.txt"),
    entry("docs/deep/a 9.txt"),
    entry("z.txt"),
    entry("../evil", { problem: "name" }),
    entry("Album/song.mp3", { encrypted: true }),
  ]);

  it("adds the folders that are only implied, folders first", () => {
    expect(tree.map((n) => n.name)).toEqual(["Album", "docs", "../evil", "z.txt"]);
    const docs = tree[1];
    expect(docs.modified).toBe(5);
    expect(docs.files).toBe(3);
    expect(docs.size).toBe(30);
    expect(docs.children.map((n) => n.name)).toEqual(["deep", "b.txt"]);
    expect(docs.children[0].children.map((n) => n.name)).toEqual(["a 9.txt", "a 10.txt"]);
    expect(tree[0].children[0].encrypted).toBe(true);
  });

  it("never offers an unsafe name for extracting", () => {
    const evil = tree[2];
    expect(evil.path).toBeNull();
    expect(evil.problem).toBe("name");
    expect(evil.key).not.toBe("../evil");
  });

  it("shows what is inside open folders only", () => {
    const names = (open: string[]) => visibleLines(tree, new Set(open)).map((l) => `${l.depth}:${l.node.name}`);
    expect(names([])).toEqual(["0:Album", "0:docs", "0:../evil", "0:z.txt"]);
    expect(names(["docs", "docs/deep"])).toEqual([
      "0:Album", "0:docs", "1:deep", "2:a 9.txt", "2:a 10.txt", "1:b.txt", "0:../evil", "0:z.txt",
    ]);
    // A closed folder hides what is in its open subfolders.
    expect(names(["docs/deep"])).toEqual(names([]));
  });

  it("extracts a picked folder with what is in it", () => {
    expect(topmost(["docs/deep/a.txt", "docs", "z.txt", "docsx/b", "docs"])).toEqual(["docs", "z.txt", "docsx/b"]);
    expect(topmost(["a/b/c", "a/b"])).toEqual(["a/b"]);
  });

  it("finds the extension for the icon", () => {
    expect(extOf("Report.PDF")).toBe("pdf");
    expect(extOf(".gitignore")).toBe("");
    expect(extOf("noext")).toBe("");
  });
});
