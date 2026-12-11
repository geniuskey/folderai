import { describe, expect, it } from "vitest";
import type { GitView } from "./api";
import { branchText, gitMark } from "./git";

const view = (change: Partial<GitView> = {}): GitView => ({
  root: "C:\\repo", gitDir: "C:\\repo\\.git", head: "main", detached: false, aheadBehind: null, dirty: false, partial: false,
  items: {}, inside: {}, all: null, code: false, ...change,
});

describe("git marks", () => {
  const git = view({ items: { "readme.md": "modified", node_modules: "ignored" }, inside: { src: { state: "added", count: 2 } } });

  it("are found by name whatever its case", () => {
    expect(gitMark(git, "README.md", false)).toEqual({ state: "modified", below: 0 });
    expect(gitMark(git, "node_modules", true)).toEqual({ state: "ignored", below: 0 });
    expect(gitMark(git, "other.txt", false)).toBeNull();
  });

  it("sum up a folder from what is below it, but not a file of the same name", () => {
    expect(gitMark(git, "src", true)).toEqual({ state: "added", below: 2 });
    expect(gitMark(git, "src", false)).toBeNull();
  });

  it("cover everything in an untracked or ignored folder", () => {
    expect(gitMark(view({ all: "untracked" }), "a.txt", false)).toEqual({ state: "untracked", below: 0 });
  });
});

describe("the branch", () => {
  it("shows changes and commits ahead or behind", () => {
    expect(branchText(view())).toBe("main");
    expect(branchText(view({ dirty: true, aheadBehind: [2, 1] }))).toBe("main* ↑2 ↓1");
    expect(branchText(view({ aheadBehind: [0, 3] }))).toBe("main ↓3");
  });
});
