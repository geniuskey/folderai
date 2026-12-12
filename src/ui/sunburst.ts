import type { ArcData, ChartData } from "../api";
import { fitText, FONT } from "./label";
import type { Measure } from "./label";

export const CENTER = 60;
export const RING = 37;
export const SLOTS = 8;

/** How far out the chart reaches: it fills the space even when the folders are not deep. */
export const edgeOf = (arcs: Iterable<{ depth: number }>) => {
  let deepest = 2;
  for (const a of arcs) deepest = Math.max(deepest, a.depth);
  return CENTER + deepest * RING + 4;
};

/** Ring segment, clockwise from the top. A ring at a depth below 1, on its way into the middle, is squeezed against it. */
export function arcPath(arc: Pick<ArcData, "start" | "end" | "depth">): string {
  const inner = CENTER + Math.max(0, arc.depth - 1) * RING + 1;
  const outer = CENTER + Math.max(0, arc.depth) * RING - 1;
  const sweep = arc.end - arc.start;
  if (outer <= inner || sweep <= 0) return "";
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

export type ArcLabel = { text: string } & ({ curve: string } | { transform: string });

/**
 * Where a slice's name fits: along the ring, or outward if only that has room
 * for all of it. `scale` is the number of screen pixels per chart unit.
 */
export function arcLabel(
  arc: Pick<ArcData, "start" | "end" | "depth">, name: string, scale: number, measure: Measure,
): ArcLabel | null {
  const line = (FONT + 3) / scale;
  const thick = RING - 2;
  if (thick < line) return null;
  const radius = CENTER + (arc.depth - 1) * RING + RING / 2;
  // Long names stay on one side of the ring instead of wrapping around it.
  const sweep = Math.min(arc.end - arc.start, 0.4);
  const middle = arc.end - arc.start > 0.99999 ? 0 : (arc.start + arc.end) / 2;
  const room = sweep * 2 * Math.PI * radius * scale - 10;
  const width = measure(name);

  const narrow = sweep * 2 * Math.PI * (radius - thick / 2);
  if (width > room && narrow >= line && width <= thick * scale - 6) {
    const turn = (middle * 360 - 90).toFixed(3);
    return { text: name, transform: `rotate(${turn})translate(${radius})${middle > 0.5 ? "rotate(180)" : ""}` };
  }
  const text = fitText(name, room, measure);
  if (!text) return null;
  // Names in the lower half run the other way, so none is upside down.
  const flip = middle > 0.25 && middle < 0.75;
  // Moves the baseline so that the letters are centered in the ring.
  const r = radius + ((flip ? 1 : -1) * FONT * 0.35) / scale;
  const a = (middle - sweep / 2) * 2 * Math.PI;
  const b = (middle + sweep / 2) * 2 * Math.PI;
  return {
    text,
    curve: flip ? `M${point(r, b)}A${r} ${r} 0 0 0 ${point(r, a)}` : `M${point(r, a)}A${r} ${r} 0 0 1 ${point(r, b)}`,
  };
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
