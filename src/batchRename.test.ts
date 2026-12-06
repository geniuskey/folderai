import { describe, expect, it } from "vitest";
import { DEFAULT_RULE, formatDate, nameProblem, plan, withIds } from "./batchRename";
import type { Rule, Source } from "./batchRename";

const at = (y: number, m: number, d: number, h = 0, min = 0, s = 0) => new Date(y, m - 1, d, h, min, s).getTime();

function source(name: string, extra: Partial<Source> = {}): Source {
  return {
    path: `C:\\photos\\${name}`, name, folder: false, modified: at(2024, 3, 9, 14, 5, 7), created: at(2023, 12, 31),
    id: "ab12cd34", uuid: "ab12cd34-0000-4000-8000-000000000000", ...extra,
  };
}

const names = (sources: Source[], rule: Partial<Rule>, typed = new Map<string, string>()) =>
  plan(sources, { ...DEFAULT_RULE, ...rule }, typed).map((item) => item.name);

describe("batch rename", () => {
  it("numbers items and keeps their extensions", () => {
    const list = [source("IMG_001.JPG"), source("IMG_002.png"), source("Trip", { folder: true, path: "C:\\photos\\Trip" })];
    expect(names(list, { template: "여행 {n}", start: 9 })).toEqual(["여행 09.JPG", "여행 10.png", "여행 11"]);
  });

  it("uses file dates in the chosen format", () => {
    expect(formatDate(at(2024, 3, 9, 14, 5, 7), "YYYYMMDD_HHmmss")).toBe("20240309_140507");
    expect(names([source("a.jpg")], { template: "{date} {name}" })).toEqual(["2024-03-09 a.jpg"]);
    expect(names([source("a.jpg")], { template: "{created}", dateFormat: "YY.MM.DD" })).toEqual(["23.12.31.jpg"]);
  });

  it("gives unique ids", () => {
    const list = withIds(Array.from({ length: 50 }, (_, i) => ({ ...source(`f${i}.txt`) })));
    expect(new Set(list.map((s) => s.id)).size).toBe(50);
    expect(names(list.slice(0, 1), { template: "{id}" })[0]).toMatch(/^[0-9a-f]{8}\.txt$/);
    expect(names(list.slice(0, 1), { template: "{uuid}" })[0]).toBe(`${list[0].uuid}.txt`);
  });

  it("finds and replaces, then changes case", () => {
    const list = [source("Holiday PHOTO photo.jpeg")];
    expect(names(list, { find: "photo", replace: "pic" })).toEqual(["Holiday pic pic.jpeg"]);
    expect(names(list, { find: "photo", replace: "pic", matchCase: true })).toEqual(["Holiday PHOTO pic.jpeg"]);
    expect(names(list, { find: "(", replace: "" })).toEqual(["Holiday PHOTO photo.jpeg"]);
    expect(names(list, { casing: "title" })).toEqual(["Holiday Photo Photo.jpeg"]);
    expect(names(list, { casing: "lower" })).toEqual(["holiday photo photo.jpeg"]);
  });

  it("numbers in the chosen order", () => {
    const list = [source("b.txt", { modified: 2 }), source("a10.txt", { modified: 3 }), source("a9.txt", { modified: 1 })];
    expect(names(list, { template: "{n}-{name}", order: "name", digits: 1 })).toEqual(["1-a9.txt", "2-a10.txt", "3-b.txt"]);
    expect(names(list, { template: "{n}", order: "modified", digits: 1 })).toEqual(["1.txt", "2.txt", "3.txt"]);
    expect(plan(list, { ...DEFAULT_RULE, order: "modified" }, new Map()).map((p) => p.source.name)).toEqual(["a9.txt", "b.txt", "a10.txt"]);
  });

  it("adds text before and after the name, ahead of the extension", () => {
    const list = [source("a.jpg"), source("Trip", { folder: true, path: "C:\photos\Trip" })];
    expect(names(list, { prefix: "2024_", suffix: " 사본" })).toEqual(["2024_a 사본.jpg", "2024_Trip 사본"]);
    expect(names(list, { prefix: "{n}-", template: "x", digits: 1 })).toEqual(["1-x.jpg", "2-x"]);
  });

  it("takes names typed for single items", () => {
    const list = [source("a.txt"), source("b.txt")];
    const typed = new Map([[list[1].path, "직접.md"]]);
    expect(names(list, { template: "x{n}" }, typed)).toEqual(["x01.txt", "직접.md"]);
  });

  it("flags names that cannot be used", () => {
    expect(nameProblem("ok name.txt")).toBeNull();
    expect(nameProblem("  ")).toBe("empty");
    expect(nameProblem("a:b.txt")).toBe("invalid");
    expect(nameProblem("dot.")).toBe("invalid");
    expect(nameProblem("CON.txt")).toBe("reserved");
    const list = [source("a.txt"), source("b.TXT"), source("c.txt", { path: "D:\\other\\c.txt" })];
    const problems = plan(list, { ...DEFAULT_RULE, template: "same" }, new Map()).map((p) => p.problem);
    expect(problems).toEqual(["duplicate", "duplicate", null]);
  });

  it("allows swapping names within the batch", () => {
    const list = [source("a.txt"), source("b.txt")];
    const typed = new Map([[list[0].path, "b.txt"], [list[1].path, "a.txt"]]);
    expect(plan(list, DEFAULT_RULE, typed).map((p) => [p.changed, p.problem])).toEqual([[true, null], [true, null]]);
  });
});
