import type { ArcData, ChartData } from "../api";

export const CENTER = 60;
export const RING = 37;
export const SLOTS = 8;

/** Ring segment, clockwise from the top. */
export function arcPath(arc: Pick<ArcData, "start" | "end" | "depth">): string {
  const inner = CENTER + (arc.depth - 1) * RING + 1;
  const outer = inner + RING - 2;
  const sweep = arc.end - arc.start;
  // An SVG arc cannot describe a full circle, so draw two whole rings.
  if (sweep > 0.99999) return `${circle(outer)}${circle(inner)}`;
  const a = arc.start * 2 * Math.PI;
  const b = arc.end * 2 * Math.PI;
  const large = sweep > 0.5 ? 1 : 0;
  return (
    `M${point(inner, a)}L${point(outer, a)}A${outer} ${outer} 0 ${large} 1 ${point(outer, b)}` +
    `L${point(inner, b)}A${inner} ${inner} 0 ${large} 0 ${point(inner, a)}Z`
  );
}

function circle(r: number): string {
  return `M0 ${-r}A${r} ${r} 0 1 1 0 ${r}A${r} ${r} 0 1 1 0 ${-r}Z`;
}

function point(r: number, angle: number): string {
  return `${(r * Math.sin(angle)).toFixed(3)} ${(-r * Math.cos(angle)).toFixed(3)}`;
}

/**
 * Color slot (1 to 8) per item. Each branch keeps the color of its inner
 * slice. Branches past the eighth stay neutral instead of reusing a color.
 */
export function colorSlots(chart: ChartData | null): Map<number, number> {
  const slots = new Map<number, number>();
  if (!chart) return slots;
  let next = 1;
  // Breadth first, so a parent always has its color before its children.
  for (const arc of [...chart.arcs].sort((a, b) => a.depth - b.depth || a.start - b.start)) {
    if (arc.id === null) continue;
    const slot = arc.depth === 1 ? (next <= SLOTS ? next++ : undefined) : slots.get(arc.parent);
    if (slot !== undefined) slots.set(arc.id, slot);
  }
  return slots;
}
