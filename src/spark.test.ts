import { describe, expect, it } from "vitest";
import { nearestPoint, sparkPaths, sparkPoints } from "./spark";

describe("spark", () => {
  it("places records by their days and breaks the line where one is missing", () => {
    const days = ["2026-12-01", "2026-12-02", "2026-12-03", "2026-12-05"];
    const points = sparkPoints([100, null, 300, 200], days, 40, 10);
    expect(points.map((p) => [p.i, p.x])).toEqual([[0, 0], [2, 20], [3, 40]]);
    expect(points.map((p) => p.y)).toEqual([10, 0, 5]);
    const { line, area } = sparkPaths(points, 10);
    expect(line).toBe("M0.0 10.0M20.0 0.0L40.0 5.0");
    expect(area).toBe("M20.0 10L20.0 0.0L40.0 5.0L40.0 10Z");
    expect(sparkPaths(points, 10).gaps).toBe("M0.0 10.0L20.0 0.0");
    expect(nearestPoint(points, 27).i).toBe(2);
  });

  it("keeps a small change small and needs two records", () => {
    const points = sparkPoints([10_000, 10_010], ["2026-12-01", "2026-12-02"], 40, 10);
    // 10 bytes of a folder of 10 KB is far less than the whole height.
    expect(points[0].y - points[1].y).toBeLessThan(1);
    expect(sparkPoints([5, null], ["2026-12-01", "2026-12-02"], 40, 10)).toEqual([]);
  });
});
