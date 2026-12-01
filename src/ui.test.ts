import { afterEach, describe, expect, it } from "vitest";
import type { ArcData, ChartData } from "./api";
import { bytes, percent, sizeCell, splitName } from "./format";
import { errorText, locale, messages } from "./i18n";
import { COLUMNS, moveColumn, setLayout } from "./layout";
import { touched } from "./ui/band";
import { fitText } from "./ui/label";
import { arcLabel, arcPath, colorSlots } from "./ui/sunburst";
import { treemap } from "./ui/treemap";

afterEach(() => {
  locale.value = "en";
});

describe("translations", () => {
  it("have the same placeholders in both languages", () => {
    expect(Object.keys(messages.en).sort()).toEqual(Object.keys(messages.ko).sort());
    const slots = (s: string) => [...new Set(s.match(/\{\d\}/g) ?? [])].sort();
    for (const key of Object.keys(messages.ko) as (keyof typeof messages.ko)[]) {
      expect(messages.ko[key].trim()).not.toBe("");
      expect(slots(messages.en[key]), key).toEqual(slots(messages.ko[key]));
    }
  });

  it("cover every error code the core can return", async () => {
    const { readFileSync } = await import("node:fs");
    const source = readFileSync("crates/core/src/error.rs", "utf8");
    const body = /pub enum Code \{([^}]*)\}/.exec(source)![1];
    const codes = body.match(/[A-Z]\w+/g)!;
    expect(codes.length).toBeGreaterThan(15);
    for (const c of codes) expect(messages.ko).toHaveProperty(`err_${c[0].toLowerCase()}${c.slice(1)}`);
    expect(errorText("unknown-code")).toBe(messages.en.err_io);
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

describe("columns", () => {
  it("move before another column or to the end", () => {
    expect(moveColumn(COLUMNS, "size", "name", "size")).toEqual(["size", "name", "location", "modified", "type"]);
    expect(moveColumn(COLUMNS, "name", null, "size")).toEqual(["location", "modified", "type", "size", "name"]);
    expect(moveColumn(COLUMNS, "type", "type", "size")).toEqual([...COLUMNS]);
    expect(moveColumn(COLUMNS, "size", null, "size")).toEqual([...COLUMNS]);
  });

  it("keep a hidden column where it is", () => {
    const order = ["name", "size", "modified", "type", "location"] as const;
    expect(moveColumn(order, "name", null, "type")).toEqual(["size", "modified", "type", "name", "location"]);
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

  it("gives children their branch color and never reuses one", () => {
    const top = Array.from({ length: 10 }, (_, i) => arc(i + 1, 0, 1, i / 10, (i + 1) / 10));
    const chart = { scan: 1, focus: {}, arcs: [arc(20, 2, 2, 0.1, 0.2), arc(30, 10, 2, 0.9, 1), ...top] };
    const slots = colorSlots(chart as unknown as ChartData);
    expect(slots.get(20)).toBe(2);
    expect(top.map((a) => slots.get(a.id!))).toEqual([1, 2, 3, 4, 5, 6, 7, 8, undefined, undefined]);
    expect(slots.has(30)).toBe(false);
  });
});
