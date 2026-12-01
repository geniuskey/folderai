import type { ArcData } from "../api";

/** Height of the line that holds a folder's name, above its items. */
export const HEADER = 18;
const PAD = 2;
const MIN = 4;

type Box = { x: number; y: number; width: number; height: number };
type Placed = Box & { arc: ArcData };

/** Nested boxes, each folder before its items. Leaves out boxes too small to see. */
export function treemap(arcs: readonly ArcData[], focus: number, width: number, height: number): Placed[] {
  const children = new Map<number, ArcData[]>();
  for (const arc of arcs) {
    const siblings = children.get(arc.parent);
    if (siblings) siblings.push(arc);
    else children.set(arc.parent, [arc]);
  }
  const cells: Placed[] = [];
  const place = (parent: number, box: Box) => {
    for (const cell of squarify(children.get(parent) ?? [], box)) {
      if (cell.width < MIN || cell.height < MIN) continue;
      cells.push(cell);
      const inner = {
        x: cell.x + PAD, y: cell.y + HEADER, width: cell.width - 2 * PAD, height: cell.height - HEADER - PAD,
      };
      if (cell.arc.id !== null && Math.min(inner.width, inner.height) >= HEADER) place(cell.arc.id, inner);
    }
  };
  place(focus, { x: 0, y: 0, width, height });
  return cells;
}

/** Fills the box with areas in proportion to size, each as square as possible. */
function squarify(arcs: readonly ArcData[], box: Box): Placed[] {
  const items = arcs.filter((a) => a.size > 0).sort((a, b) => b.size - a.size);
  const placed: Placed[] = [];
  let { x, y, width, height } = box;
  let left = items.reduce((sum, a) => sum + a.size, 0);
  for (let from = 0; from < items.length; ) {
    const side = Math.min(width, height);
    const scale = (width * height) / left;
    const largest = items[from].size * scale;
    let sum = 0;
    let worst = Infinity;
    let to = from;
    while (to < items.length) {
      const next = sum + items[to].size;
      const thick = (next * scale) / side;
      const ratio = Math.max(largest / thick ** 2, thick ** 2 / (items[to].size * scale));
      if (ratio > worst) break;
      worst = ratio;
      sum = next;
      to++;
    }
    // Not `sum / left` of the long side: rounding could leave some over at the end.
    const thick = to === items.length ? Math.max(width, height) : (sum * scale) / side;
    const across = width >= height;
    let at = across ? y : x;
    for (const arc of items.slice(from, to)) {
      const length = (arc.size / sum) * side;
      placed.push(
        across ? { arc, x, y: at, width: thick, height: length } : { arc, x: at, y, width: length, height: thick },
      );
      at += length;
    }
    if (across) {
      x += thick;
      width -= thick;
    } else {
      y += thick;
      height -= thick;
    }
    left -= sum;
    from = to;
  }
  return placed;
}
