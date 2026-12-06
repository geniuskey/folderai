import { describe, expect, it } from "vitest";
import { position, stepSelected } from "./quickLook";

describe("quick look", () => {
  const picked = new Set([9, 2, 5]);

  it("moves through the selected items in list order", () => {
    expect(stepSelected(picked, 2, "next")).toBe(5);
    expect(stepSelected(picked, 5, "previous")).toBe(2);
    expect(stepSelected(picked, 5, "first")).toBe(2);
    expect(stepSelected(picked, 2, "last")).toBe(9);
  });

  it("stays at either end", () => {
    expect(stepSelected(picked, 9, "next")).toBe(9);
    expect(stepSelected(picked, 2, "previous")).toBe(2);
    expect(stepSelected(new Set(), 4, "next")).toBe(4);
  });

  it("finds the nearest selected item from a cursor outside them", () => {
    expect(stepSelected(picked, 3, "next")).toBe(5);
    expect(stepSelected(picked, 3, "previous")).toBe(2);
  });

  it("counts within the selection when there are several", () => {
    expect(position(picked, 5, 42)).toEqual([2, 3]);
    expect(position(picked, 4, 42)).toBeNull();
    expect(position(new Set([7]), 7, 42)).toEqual([8, 42]);
    expect(position(new Set(), 0, 0)).toBeNull();
  });
});
