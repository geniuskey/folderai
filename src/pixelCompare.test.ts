import { expect, it } from "vitest";
import { pixelDifference } from "./pixelCompare";

it("counts and paints the pixels that differ by more than the tolerance in any channel", () => {
  const a = new Uint8ClampedArray([0, 0, 0, 255, 10, 10, 10, 255, 200, 0, 0, 255, 5, 5, 5, 0]);
  const b = new Uint8ClampedArray([0, 0, 0, 255, 14, 10, 10, 255, 200, 0, 9, 255, 5, 5, 5, 255]);
  const out = new Uint8ClampedArray(16);
  expect(pixelDifference(a, b, 0, out)).toBe(3);
  expect([...out.slice(4, 8)]).toEqual([255, 0, 64, 255]);
  // What is the same stays as a faded grey of the first picture, as see-through as it was.
  expect([...out.slice(0, 4)]).toEqual([178, 178, 178, 255]);
  expect(pixelDifference(a, b, 4, out)).toBe(2);
  expect(pixelDifference(a, b, 9, out)).toBe(1);
  expect([...out.slice(12, 16)]).toEqual([255, 0, 64, 255]);
  expect(pixelDifference(a, a, 0, out)).toBe(0);
  expect(out[15]).toBe(0);
});
