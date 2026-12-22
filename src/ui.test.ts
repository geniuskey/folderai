import { afterEach, describe, expect, it, vi } from "vitest";
import type { ArcData, ChartData } from "./api";
import { bytes, percent, sizeCell, splitName } from "./format";
import { errorText, locale } from "./i18n";
import en from "./locales/en";
import ko from "./locales/ko";
import { COLUMNS, moveColumn, setLayout } from "./layout";
import { DEFAULT_TYPES, defaultsByKind, parseExtensions, previewKind, withType } from "./preview";
import { touched } from "./ui/band";
import { dateGroupStarts, groupLabel, headersIn, itemsIn, joinsOf, linesOf, placeOf, stepLines, touchedIn } from "./ui/groups";
import { find, inAll, looksLikePath, recentFirst, remember } from "./ui/find";
import { fitText } from "./ui/label";
import { arcLabel, arcPath, colorSlots } from "./ui/sunburst";
import { describeStep, stepGroups } from "./ui/proposal";
import { treemap } from "./ui/treemap";

afterEach(() => {
  locale.value = "en";
});

describe("translations", () => {
  it("have the same placeholders in both languages", () => {
    expect(Object.keys(en).sort()).toEqual(Object.keys(ko).sort());
    const slots = (s: string) => [...new Set(s.match(/\{\d\}/g) ?? [])].sort();
    for (const key of Object.keys(ko) as (keyof typeof ko)[]) {
      expect(ko[key].trim()).not.toBe("");
      expect(slots(en[key]), key).toEqual(slots(ko[key]));
    }
  });

  it("cover every error code the core can return", async () => {
    const { readFileSync } = await import("node:fs");
    const source = readFileSync("crates/core/src/error.rs", "utf8");
    const body = /pub enum Code \{([^}]*)\}/.exec(source)![1];
    const codes = body.match(/[A-Z]\w+/g)!;
    expect(codes.length).toBeGreaterThan(15);
    for (const c of codes) expect(ko).toHaveProperty(`err_${c[0].toLowerCase()}${c.slice(1)}`);
    expect(errorText("unknown-code")).toBe(en.err_io);
  });
});

describe("sizes", () => {
  it("separate unknown, in progress, denied and zero", () => {
    const states = [
      sizeCell({ state: "known", bytes: 0 }), sizeCell({ state: "uncomputed" }),
      sizeCell({ state: "computing", bytes: 0 }), sizeCell({ state: "denied" }), sizeCell({ state: "partial", bytes: 0 }),
    ];
    expect(new Set(states).size).toBe(5);
    expect(states[0]).toBe("0 bytes");
    locale.value = "ko";
    expect(sizeCell({ state: "known", bytes: 0 })).toBe("0바이트");
  });

  it("use 1024-based units without rolling over badly", () => {
    expect(bytes(1023)).toBe("1,023 bytes".replace(",", ""));
    expect(bytes(1024)).toBe("1 KB");
    expect(bytes(1024 ** 2 - 1)).toBe("1 MB");
    expect(bytes(10 * 1024 ** 3)).toBe("10 GB");
    expect(percent(0.0001)).toBe("<0.1%");
  });
});

describe("hidden extensions", () => {
  it("are left out of file names only, and never leave a name empty", () => {
    const split = (name: string, folder = false) => splitName({ name, folder });
    expect(split("a.tar.gz")).toEqual(["a.tar.gz", ""]);
    setLayout({ extensions: false });
    expect(split("a.tar.gz")).toEqual(["a.tar", ".gz"]);
    expect(split("README")).toEqual(["README", ""]);
    expect(split(".gitignore")).toEqual([".gitignore", ""]);
    expect(split("v1.2", true)).toEqual(["v1.2", ""]);
    setLayout({ extensions: true });
  });
});

describe("toolbar button sets", () => {
  it("keeps a legacy set visible when any of its buttons were visible", async () => {
    vi.resetModules();
    const setItem = vi.fn();
    vi.stubGlobal("localStorage", {
      getItem: () => JSON.stringify({ hiddenTools: ["back", "cut", "copy", "paste", "rename", "trash", "sort", "view"] }),
      setItem,
    });
    try {
      const { layout, setLayout } = await import("./layout");
      expect(layout.value.hiddenToolGroups).toEqual(["toolbarEditing", "toolbarView"]);
      setLayout({ hiddenToolGroups: ["toolbarNavigation"] });
      const saved = JSON.parse(setItem.mock.calls[0][1]);
      expect(saved.hiddenToolGroups).toEqual(["toolbarNavigation"]);
      expect(saved).not.toHaveProperty("hiddenTools");
    } finally {
      vi.unstubAllGlobals();
      vi.resetModules();
    }
  });
});

describe("columns", () => {
  it("move before another column or to the end", () => {
    expect(moveColumn(COLUMNS, "size", "name", "size"))
      .toEqual(["size", "name", "location", "modified", "type", "created", "tags", "status", "git"]);
    expect(moveColumn(COLUMNS, "name", null, "size"))
      .toEqual(["location", "modified", "type", "size", "name", "created", "tags", "status", "git"]);
    expect(moveColumn(COLUMNS, "type", "type", "size")).toEqual([...COLUMNS]);
    expect(moveColumn(COLUMNS, "size", null, "size")).toEqual([...COLUMNS]);
  });

  it("added since the layout was saved go last, hidden if Explorer hides them", async () => {
    vi.resetModules();
    vi.stubGlobal("localStorage", {
      getItem: () => JSON.stringify({ columns: ["size", "name", "location", "modified", "type", "created", "tags"], hiddenColumns: [] }),
      setItem: vi.fn(),
    });
    try {
      const { layout } = await import("./layout");
      expect(layout.value.columns).toEqual(["size", "name", "location", "modified", "type", "created", "tags", "status", "git"]);
      expect(layout.value.hiddenColumns).toEqual(["status", "git"]);
    } finally {
      vi.unstubAllGlobals();
      vi.resetModules();
    }
  });

  it("of the other pane of a split view keep widths of their own", async () => {
    vi.resetModules();
    let stored = JSON.stringify({ name: 300, size: 90 });
    vi.stubGlobal("localStorage", { getItem: () => stored, setItem: (_: string, value: string) => (stored = value) });
    try {
      const { layout, setWidths, widthsOf } = await import("./layout");
      // Before it had any, it starts as the first pane was.
      expect(widthsOf(true)).toMatchObject({ name: 300, size: 90, modified: 160 });
      setWidths(true, { name: 500 });
      setWidths(false, { size: 140 });
      expect(widthsOf(false)).toMatchObject({ name: 300, size: 140 });
      expect(widthsOf(true)).toMatchObject({ name: 500, size: 90 });
      expect(layout.value.name).toBe(300);
      vi.resetModules();
      const again = await import("./layout");
      expect(again.widthsOf(true)).toMatchObject({ name: 500, size: 90 });
    } finally {
      vi.unstubAllGlobals();
      vi.resetModules();
    }
  });

  it("keep a hidden column where it is", () => {
    const order = ["name", "size", "modified", "type", "location"] as const;
    expect(moveColumn(order, "name", null, "type")).toEqual(["size", "modified", "type", "name", "location"]);
  });
});

describe("command palette", () => {
  const entry = (id: string, more = {}) => ({ id, names: [id], ...more });
  const ids = (query: string, all: { id: string; names: string[] }[]) => find(query, all).map((x) => x.id);

  it("prefers the start, then words, then other letters in a row, then scattered ones", () => {
    const all = ["c-o-p-y", "photocopy", "Make copy", "Copy", "Paste"].map((id) => entry(id));
    expect(ids("COPY", all)).toEqual(["Copy", "Make copy", "photocopy", "c-o-p-y"]);
    expect(ids(" copy  make ", all)).toEqual(["Make copy"]);
    expect(ids("copy paste", all)).toEqual([]);
  });

  it("keeps the order of equal matches", () => {
    expect(ids("new", ["New tab", "New window", "New folder"].map((id) => entry(id)))).toEqual([
      "New tab", "New window", "New folder",
    ]);
  });

  it("puts a name typed as it begins before the same words found apart", () => {
    const all = [{ id: "menu", names: ["Folder", "New: Folder"] }, entry("New folder")];
    expect(ids("new folder", all)).toEqual(["New folder", "menu"]);
  });

  it("finds Korean by initial consonants, even joined ones, and in either language", () => {
    const all = (["newFolder", "copy", "cut"] as const).map((id) => ({ id, names: inAll(id) }));
    expect(ids("ㅅㅍㄷ", all)).toEqual(["newFolder"]);
    expect(ids("새ㅍ", all)).toEqual(["newFolder"]);
    expect(ids("폴더", all)).toEqual(["newFolder"]);
    expect(ids("new fold", all)).toEqual(["newFolder"]);
    expect(ids("ㅄ", all)).toEqual(["copy"]);
    expect(ids("복사".normalize("NFD"), all)).toEqual(["copy"]);
    expect(inAll("undoOf", "change_copy")).toEqual(["실행 취소: 복사", "Undo: Copy"]);
  });

  it("never suggests risky commands on weak grounds", () => {
    const trash = entry("Move to Recycle Bin", { risky: true });
    const move = entry("Move tab to new window");
    expect(ids("move", [trash, move])).toEqual([move.id, trash.id]);
    expect(ids("mtrb", [trash])).toEqual([]);
    expect(recentFirst([trash.id, move.id], [entry("x"), trash, move])[0]).toBe(move);
  });

  it("finds paths only by letters in a row", () => {
    const all = [entry("Work", { path: "D:\\projects\\work" })];
    expect(ids("projects", all)).toEqual(["Work"]);
    expect(ids("pjk", all)).toEqual([]);
  });

  it("remembers the last few commands, without repeats", () => {
    expect(remember(["a", "b", "c"], "c")).toEqual(["c", "a", "b"]);
    expect(remember(["a", "b", "c", "d", "e"], "f")).toEqual(["f", "a", "b", "c", "d"]);
    const all = ["a", "b", "c"].map((id) => entry(id));
    expect(recentFirst(["c", "gone"], all).map((x) => x.id)).toEqual(["c", "a", "b"]);
  });

  it("tells paths from what could be a program", () => {
    for (const path of ["C:", "c:\\x", "D:/x", '"C:\\a b"', "\\\\server\\share", "~", "~\\x", "%TEMP%", "%TEMP%\\x"]) {
      expect(looksLikePath(path), path).toBe(true);
    }
    for (const text of ["cmd", "code .", "note: x", "a\\b", "~x", "100%", "%COMSPEC% /c x", "\\x"]) {
      expect(looksLikePath(text), text).toBe(false);
    }
  });
});

describe("selection rectangle", () => {
  const cell = { width: 100, height: 20 };

  it("selects rows it touches, in any direction", () => {
    expect(touched({ x: 10, y: 25, toX: 60, toY: 65 }, cell, 1, 10)).toEqual([1, 2, 3]);
    expect(touched({ x: 60, y: 65, toX: 10, toY: 25 }, cell, 1, 10)).toEqual([1, 2, 3]);
    expect(touched({ x: 10, y: 150, toX: 20, toY: 900 }, cell, 1, 10)).toEqual([7, 8, 9]);
    expect(touched({ x: 10, y: 5, toX: 20, toY: 9 }, cell, 1, 0)).toEqual([]);
  });

  it("selects tiles by column, and nothing beside them", () => {
    expect(touched({ x: 110, y: 5, toX: 250, toY: 25 }, cell, 3, 5)).toEqual([1, 2, 4]);
    expect(touched({ x: 310, y: 0, toX: 390, toY: 99 }, cell, 3, 5)).toEqual([]);
    expect(touched({ x: -8, y: 0, toX: -2, toY: 99 }, cell, 1, 5)).toEqual([]);
  });

  it("selects items that run down the columns", () => {
    expect(touched({ x: 10, y: 25, toX: 150, toY: 55 }, cell, 3, 5, true)).toEqual([1, 2, 4]);
    expect(touched({ x: 210, y: 0, toX: 290, toY: 59 }, cell, 3, 5, true)).toEqual([]);
  });
});

const arc = (id: number | null, parent: number, depth: number, start: number, end: number): ArcData => ({
  id, parent, depth, start, end, size: 1, name: "", kind: "dir", count: 1, offset: 0,
});
const measure = (text: string) => Array.from(text).length * 10;

describe("chart labels", () => {
  it("are shortened by whole characters, or left out", () => {
    expect(fitText("folder", 60, measure)).toBe("folder");
    expect(fitText("folder", 59, measure)).toBe("fold…");
    expect(fitText("🎬🎬🎬🎬", 30, measure)).toBe("🎬🎬…");
    expect(fitText("folder", 29, measure)).toBe("");
    expect(fitText("folder", -5, measure)).toBe("");
    expect(fitText("abc", 25, measure)).toBe("");
  });

  it("follow the ring, turn outward when only that fits, or stay hidden", () => {
    const at = (start: number, end: number, name: string, scale = 1) =>
      arcLabel({ start, end, depth: 1 }, name, scale, measure);
    expect(at(0, 0.25, "folder")).toMatchObject({ text: "folder", curve: expect.stringContaining(" 0 0 1 ") });
    expect(at(0.4, 0.6, "fold")).toMatchObject({ text: "fold", curve: expect.stringContaining(" 0 0 0 ") });
    expect(at(0, 0.05, "ab")).toMatchObject({ text: "ab", transform: expect.not.stringContaining("180") });
    expect(at(0.9, 0.95, "ab")).toMatchObject({ transform: expect.stringContaining("rotate(180)") });
    expect(at(0, 0.01, "ab")).toBeNull();
    expect(at(0, 1, "folder", 0.3)).toBeNull();
    expect(at(0, 1, "folder")).toMatchObject({ text: "folder", curve: expect.not.stringContaining("NaN") });
  });
});

describe("treemap", () => {
  const sized = (id: number | null, parent: number, size: number) => ({ ...arc(id, parent, 1, 0, 0), size });

  it("fills the space in proportion to size, without overlaps", () => {
    const cells = treemap([6, 6, 4, 3, 2, 2, 1].map((n, i) => sized(i + 1, 0, n)), 0, 600, 400);
    expect(cells).toHaveLength(7);
    for (const c of cells) {
      expect(c.width * c.height).toBeCloseTo((c.arc.size / 24) * 240000, 3);
      expect(Math.max(c.width / c.height, c.height / c.width)).toBeLessThan(3);
      expect(c.x + c.width).toBeLessThan(600.001);
      expect(c.y + c.height).toBeLessThan(400.001);
      for (const d of cells) {
        if (c === d) continue;
        const x = Math.min(c.x + c.width, d.x + d.width) - Math.max(c.x, d.x);
        const y = Math.min(c.y + c.height, d.y + d.height) - Math.max(c.y, d.y);
        expect(Math.min(x, y)).toBeLessThan(0.001);
      }
    }
  });

  it("puts items inside their folder, and only when there is room", () => {
    const arcs = [sized(10, 1, 6), sized(null, 1, 3), sized(1, 0, 9), sized(2, 0, 1)];
    const cells = treemap(arcs, 0, 300, 200);
    const [folder, ...items] = cells;
    expect(cells.map((c) => c.arc.id)).toEqual([1, 10, null, 2]);
    for (const c of items.slice(0, 2)) {
      expect(c.x).toBeGreaterThan(folder.x);
      expect(c.y).toBeGreaterThan(folder.y);
      expect(c.x + c.width).toBeLessThan(folder.x + folder.width);
      expect(c.y + c.height).toBeLessThan(folder.y + folder.height);
    }
    expect(treemap(arcs, 0, 30, 40).map((c) => c.arc.id)).toEqual([1, 2]);
    expect(treemap([sized(1, 0, 0)], 0, 300, 200)).toEqual([]);
  });
});

describe("sunburst", () => {
  it("draws quarter, large and full slices", () => {
    expect(arcPath({ start: 0, end: 0.25, depth: 1 })).toMatch(/A96 96 0 0 1 96\.000 -?0\.000/);
    expect(arcPath({ start: 0, end: 0.75, depth: 1 })).toContain("A96 96 0 1 1");
    expect(arcPath({ start: 0, end: 1, depth: 1 }).match(/M/g)).toHaveLength(2);
  });

  it("squeezes a ring sinking into the middle, and draws nothing once it is gone", () => {
    expect(arcPath({ start: 0, end: 0.25, depth: 0.5 })).toMatch(/A77\.5 77\.5 0 0 1/);
    expect(arcPath({ start: 0, end: 0.25, depth: 0 })).toBe("");
    expect(arcPath({ start: 0.3, end: 0.3, depth: 1 })).toBe("");
  });

  it("gives children their branch color and never reuses one", () => {
    const top = Array.from({ length: 10 }, (_, i) => arc(i + 1, 0, 1, i / 10, (i + 1) / 10));
    const chart = { scan: 1, focus: {}, arcs: [arc(20, 2, 2, 0.1, 0.2), arc(30, 10, 2, 0.9, 1), ...top] };
    const slots = colorSlots(chart as unknown as ChartData);
    expect(slots.get(20)).toBe(2);
    expect(top.map((a) => slots.get(a.id!))).toEqual([1, 2, 3, 4, 5, 6, 7, 8, undefined, undefined]);
    expect(slots.has(30)).toBe(false);
  });
});

describe("suggested changes", () => {
  const step = (op: "create" | "move" | "trash" | "write", from: string, folder: string, name: string) => ({
    op, from, folder, name, path: from || null, kind: "file" as const, size: 1, renumbered: false, files: null,
  });

  it("are grouped by where things go, and what is removed comes last", () => {
    const steps = [
      step("trash", "b\\x", "b", "x"), step("move", "1", "b", "1"), step("move", "2", "", "3"), step("move", "4", "b", "4"),
    ];
    const groups = stepGroups({ steps }).map(({ folder, trash, indices }) => [folder, trash, indices]);
    expect(groups).toEqual([["", false, [2]], ["b", false, [1, 3]], ["", true, [0]]]);
  });

  it("never tell the model where items from elsewhere are", () => {
    expect(describeStep(step("move", "in\\a.txt", "new\\b", "c.txt"))).toBe("in/a.txt -> new/b/c.txt");
    expect(describeStep(step("move", "E:\\secret\\a.txt", "new", "a.txt"))).toBe("a.txt -> new/a.txt");
    expect(describeStep(step("move", "\\\\srv\\secret\\a.txt", "\\\\srv\\secret", "b.txt"))).toBe("a.txt -> secret/b.txt");
    expect(describeStep(step("create", "", "new", "x"))).toBe("create new/x");
    expect(describeStep(step("trash", "a.txt", "", "a.txt"))).toBe("trash a.txt");
    expect(describeStep(step("write", "", "notes", "index.md"))).toBe("write notes/index.md");
  });
});

describe("previews", () => {
  const none = { types: {}, sniffText: true };

  it("follow the settings before the defaults", () => {
    expect(previewKind("png", none)).toBe("image");
    expect(previewKind("ini", none)).toBe("text");
    expect(previewKind("docx", none)).toBe("thumbnail");
    expect(previewKind("xyz", none)).toBe("auto");
    expect(previewKind("xyz", { ...none, sniffText: false })).toBe("none");
    const s = { types: { svg: "text", xyz: "text", png: "none" }, sniffText: false } as const;
    expect([previewKind("svg", s), previewKind("xyz", s), previewKind("png", s)]).toEqual(["text", "text", "none"]);
  });

  it("give every extension one default", () => {
    const all = defaultsByKind().flatMap(([, exts]) => exts);
    expect(new Set(all).size).toBe(all.length);
    expect(Object.keys(DEFAULT_TYPES).length).toBe(all.length);
  });

  it("read extensions as they are typed", () => {
    expect(parseExtensions(" .INI, cfg;*.conf  nfo .ini")).toEqual(["ini", "cfg", "conf", "nfo"]);
    expect(parseExtensions("a/b, tar.gz, , ...")).toEqual([]);
  });

  it("only keep what differs from the default", () => {
    const s = withType(none, "ini", "image");
    expect(s.types).toEqual({ ini: "image" });
    expect(withType(s, "ini", "text").types).toEqual({});
    expect(withType(s, "ini", null).types).toEqual({});
    expect(withType(none, "xyz", "text").types).toEqual({ xyz: "text" });
    expect(withType(none, "ini", "text", true).types).toEqual({ ini: "text" });
  });
});

describe("groups", () => {
  // Three items, then five, two to a line: 5 + 2 lines, then 5 + 3 lines.
  const grouped = linesOf([{ start: 0, count: 3 }, { start: 3, count: 5 }], 8, 2, 10, 5);

  it("lay out like a plain list without groups", () => {
    for (const [total, perLine, line] of [[0, 1, 28], [1, 1, 28], [57, 1, 22], [57, 4, 106], [100, 7, 154]]) {
      const lines = linesOf([], total, perLine, line, 34);
      expect(lines.header).toBe(0);
      expect(lines.extent).toBe(Math.ceil(total / perLine) * line);
      for (const from of [0, 13, 300, 2000]) {
        const extent = 480;
        const spare = 6;
        const first = Math.max(0, Math.floor(from / line) - spare) * perLine;
        const last = Math.min(total, (Math.ceil((from + extent) / line) + spare) * perLine);
        const [a, b] = itemsIn(lines, from - spare * line, from + extent + spare * line);
        expect(b > a ? [a, b] : [0, 0]).toEqual(last > first ? [first, last] : [0, 0]);
      }
      const band = { x: 30, y: 40, toX: 260, toY: 333 };
      expect(touchedIn(lines, band, 100)).toEqual(touched(band, { width: 100, height: line }, perLine, total));
    }
  });

  it("start each group on a line of its own, below its heading", () => {
    expect(grouped.runs.map((r) => r.top)).toEqual([5, 30]);
    expect(grouped.extent).toBe(60);
    // 0 1 | 2, then 3 4 | 5 6 | 7 in the next group.
    const all = new Set([0, 1, 2, 3, 4, 5, 6, 7]);
    expect([0, 1, 2, 3, 6, 7].map((i) => joinsOf(grouped, i, false, all))).toEqual(["right down", "left", "up", "right down", "left up", "up"]);
    expect(joinsOf(grouped, 3, false, new Set([2, 3, 6]))).toBe("");
    expect(joinsOf(linesOf([], 6, 3, 10, 0), 1, true, new Set([0, 1, 4]))).toBe("up right");
    expect(placeOf(grouped, 2)).toEqual({ at: 15, column: 0, first: false });
    expect(placeOf(grouped, 3)).toEqual({ at: 30, column: 0, first: true });
    expect(placeOf(grouped, 6)).toEqual({ at: 40, column: 1, first: false });
    expect(itemsIn(grouped, 26, 31)).toEqual([3, 5]);
    expect(itemsIn(grouped, 0, 6)).toEqual([0, 2]);
    expect(itemsIn(grouped, 0, 4)).toEqual([0, 0]);
    expect(headersIn(grouped, 0, 4)).toEqual([0]);
    expect(headersIn(grouped, 26, 60)).toEqual([1]);
  });

  it("select what the rectangle touches in every group", () => {
    expect(touchedIn(grouped, { x: 0, y: 16, toX: 150, toY: 34 }, 100)).toEqual([2, 3, 4]);
    expect(touchedIn(grouped, { x: 0, y: 26, toX: 50, toY: 29 }, 100)).toEqual([]);
  });

  it("move by lines from one group to the next", () => {
    expect(stepLines(grouped, 2, 1)).toBe(3);
    expect(stepLines(grouped, 1, 1)).toBe(2);
    expect(stepLines(grouped, 3, -1)).toBe(2);
    expect(stepLines(grouped, 4, -1)).toBe(2);
    expect(stepLines(grouped, 0, -1)).toBe(0);
    expect(stepLines(grouped, 7, 1)).toBe(7);
    expect(stepLines(grouped, 5, 9)).toBe(7);
    expect(stepLines(grouped, 1, 9, true)).toBe(7);
    expect(stepLines(grouped, 6, -9, true)).toBe(0);
  });

  it("date groups start where Explorer's do", () => {
    const at = (y: number, m: number, d: number) => new Date(y, m - 1, d).getTime();
    // A Friday, with weeks that start on Monday.
    expect(dateGroupStarts(new Date(2026, 11, 4, 15, 30), 1)).toEqual([
      at(2026, 12, 4), at(2026, 12, 3), at(2026, 11, 30), at(2026, 11, 23), at(2026, 12, 1), at(2026, 11, 1), at(2026, 1, 1),
    ]);
    expect(dateGroupStarts(new Date(2026, 0, 1), 0)[5]).toBe(at(2025, 12, 1));
  });

  it("are named as in Explorer", () => {
    expect(groupLabel("name", { key: "a-h", label: null })).toBe("A – H");
    expect(groupLabel("name", { key: "hangul", label: null })).toBe("Hangul");
    expect(groupLabel("type", { key: ".txt", label: null })).toBe("TXT file");
    expect(groupLabel("type", { key: ".txt", label: "Text Document" })).toBe("Text Document");
    expect(groupLabel("type", { key: "folder", label: null })).toBe("File folder");
    expect(groupLabel("modified", { key: "d0", label: null })).toBe("Today");
    expect(groupLabel("created", { key: "none", label: null })).toBe("Unspecified");
    expect(groupLabel("size", { key: "tiny", label: null })).toBe("Tiny (0 - 16 KB)");
    locale.value = "ko";
    expect(groupLabel("modified", { key: "d7", label: null })).toBe("오래 전");
  });
});
