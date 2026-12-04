import { expect, it, vi } from "vitest";
import { selectedRows } from "./selectedRows";

it("reads dense selections in batches and preserves selection order across gaps", async () => {
  const indices = [9999, ...Array.from({ length: 1000 }, (_, i) => i)];
  const read = vi.fn(async (start: number, count: number) => Array.from({ length: count }, (_, i) => start + i));
  expect(await selectedRows(indices, read)).toEqual(indices);
  expect(read.mock.calls.length).toBe(3);
});
