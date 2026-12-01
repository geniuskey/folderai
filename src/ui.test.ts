import { afterEach, describe, expect, it } from "vitest";
import type { ArcData, ChartData } from "./api";
import { bytes, percent, sizeCell } from "./format";
import { errorText, locale, messages } from "./i18n";
import { touched } from "./ui/band";
import { arcPath, colorSlots } from "./ui/sunburst";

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
});

describe("sunburst", () => {
  const arc = (id: number | null, parent: number, depth: number, start: number, end: number): ArcData => ({
    id, parent, depth, start, end, size: 1, name: "", kind: "dir", count: 1, offset: 0,
  });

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
