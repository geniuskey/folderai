import { describe, expect, it } from "vitest";
import { addGroup, favoritePaths, groupOf, mapFolders, moveGroup, placeFolders, removeFolders, renameGroup, ungroup } from "./favorites";
import type { Favorite } from "./api";

const list: Favorite[] = ["A", { name: "Work", folders: ["B", "C"] }, "D"];

describe("favorites", () => {
  it("lists every folder in order", () => {
    expect(favoritePaths(list)).toEqual(["A", "B", "C", "D"]);
    expect(groupOf(list, "C")).toBe(1);
    expect(groupOf(list, "A")).toBe(-1);
  });

  it("moves folders into a group and out of it", () => {
    expect(placeFolders(list, ["A"], { group: 1, index: 1 })).toEqual([{ name: "Work", folders: ["B", "A", "C"] }, "D"]);
    expect(placeFolders(list, ["C"], { group: null, index: 0 })).toEqual(["C", "A", { name: "Work", folders: ["B"] }, "D"]);
    expect(placeFolders(list, ["B"], { group: 1, index: 2 })).toEqual(["A", { name: "Work", folders: ["C", "B"] }, "D"]);
    expect(placeFolders(list, ["A"], { group: null, index: 3 })).toEqual([{ name: "Work", folders: ["B", "C"] }, "D", "A"]);
    expect(placeFolders(list, ["E", "D"], { group: 1, index: 0 })).toEqual(["A", { name: "Work", folders: ["E", "D", "B", "C"] }]);
  });

  it("removes folders but keeps groups", () => {
    expect(removeFolders(list, ["B", "C", "D"])).toEqual(["A", { name: "Work", folders: [] }]);
  });

  it("makes, moves, renames and ungroups groups", () => {
    const made = addGroup(list, "New", ["D"]);
    expect(made).toEqual({ list: ["A", { name: "Work", folders: ["B", "C"] }, { name: "New", folders: ["D"] }], at: 2 });
    expect(addGroup(list, "New", ["B"]).list).toEqual(["A", { name: "Work", folders: ["C"] }, { name: "New", folders: ["B"] }, "D"]);
    expect(addGroup(list, "New", []).list.at(-1)).toEqual({ name: "New", folders: [] });
    expect(moveGroup(list, 1, 0)).toEqual([{ name: "Work", folders: ["B", "C"] }, "A", "D"]);
    expect(moveGroup(list, 1, 3)).toEqual(["A", "D", { name: "Work", folders: ["B", "C"] }]);
    expect(renameGroup(list, 1, "Home")[1]).toEqual({ name: "Home", folders: ["B", "C"] });
    expect(ungroup(list, 1)).toEqual(["A", "B", "C", "D"]);
  });

  it("follows folders that moved", () => {
    expect(mapFolders(list, (p) => p.toLowerCase())).toEqual(["a", { name: "Work", folders: ["b", "c"] }, "d"]);
  });
});
