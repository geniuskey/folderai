/** Where the daily size records of a folder go in a small chart. */
export type SparkPoint = { i: number; x: number; y: number; size: number; day: string };

const DAY_MS = 86_400_000;
const dayNumber = (day: string) => {
  const [y, m, d] = day.split("-").map(Number);
  return Date.UTC(y, m - 1, d) / DAY_MS;
};

/**
 * The recorded sizes in a `w` by `h` box, placed by their days, so that a
 * missed day leaves room. A change that is small for the folder stays small:
 * the height always stands for at least 2% of its size.
 */
export function sparkPoints(sizes: (number | null)[], days: string[], w: number, h: number): SparkPoint[] {
  const time = sizes.map((_, i) => (days[i] ? dayNumber(days[i]) : i));
  const known = sizes.flatMap((size, i) => (size === null || !Number.isFinite(time[i]) ? [] : [{ i, size }]));
  if (known.length < 2) return [];
  const values = known.map((k) => k.size);
  const [low, high] = [Math.min(...values), Math.max(...values)];
  const span = Math.max(high - low, high * 0.02, 1);
  const bottom = (high + low) / 2 - span / 2;
  const [first, last] = [time[known[0].i], time[known[known.length - 1].i]];
  return known.map(({ i, size }) => ({
    i, size, day: days[i] ?? "",
    x: last === first ? w / 2 : ((time[i] - first) / (last - first)) * w,
    y: h - ((size - bottom) / span) * h,
  }));
}

/**
 * The line through the points, broken where a day between them was not
 * recorded, the area below it, and where it is broken.
 */
export function sparkPaths(points: SparkPoint[], h: number): { line: string; area: string; gaps: string } {
  const runs: SparkPoint[][] = [];
  for (const p of points) {
    const run = runs[runs.length - 1];
    if (run && run[run.length - 1].i === p.i - 1) run.push(p);
    else runs.push([p]);
  }
  const at = (p: SparkPoint) => `${p.x.toFixed(1)} ${p.y.toFixed(1)}`;
  const line = runs.map((run) => run.map((p, k) => `${k ? "L" : "M"}${at(p)}`).join("")).join("");
  const area = runs
    .filter((run) => run.length > 1)
    .map((run) => `M${run[0].x.toFixed(1)} ${h}${run.map((p) => `L${at(p)}`).join("")}L${run[run.length - 1].x.toFixed(1)} ${h}Z`)
    .join("");
  const gaps = runs.slice(1).map((run, k) => {
    const end = runs[k][runs[k].length - 1];
    return `M${at(end)}L${at(run[0])}`;
  }).join("");
  return { line, area, gaps };
}

/** The point nearest to `x`. */
export function nearestPoint(points: SparkPoint[], x: number): SparkPoint {
  return points.reduce((best, p) => (Math.abs(p.x - x) < Math.abs(best.x - x) ? p : best));
}
