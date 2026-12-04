import { describe, expect, it } from "vitest";
import type { SavedScan } from "./api";
import { defaultChoice } from "./ui/Compare";

const DAY = 24 * 60 * 60 * 1000;
const now = 100 * DAY;
const scan = (savedMs: number): SavedScan => ({ savedMs, size: 1, files: 1, dirs: 1, day: null });
const record = (daysAgo: number): SavedScan => ({ savedMs: now - daysAgo * DAY, size: 1, files: 1, dirs: 0, day: `d${daysAgo}` });

describe("what the comparison starts with", () => {
  it("takes the analysis before the newest, whose copy holds the results on screen", () => {
    expect(defaultChoice([record(0), scan(now - 5), record(3), scan(now - 9 * DAY)], now)).toBe(`scan:${now - 9 * DAY}`);
  });

  it("otherwise takes the daily record from about a week ago, or the oldest there is", () => {
    const records = [record(0), record(1), record(6), record(8), record(30)];
    expect(defaultChoice([scan(now - 5), ...records], now)).toBe("day:d8");
    expect(defaultChoice([record(0), record(2)], now)).toBe("day:d2");
    expect(defaultChoice([scan(now)], now)).toBeNull();
    expect(defaultChoice([], now)).toBeNull();
  });
});
