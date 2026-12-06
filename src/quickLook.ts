/** Keys that move through the list. With several items selected, Quick Look moves through those alone. */
export const STEPS: Readonly<Record<string, "next" | "previous" | "first" | "last">> = {
  ArrowDown: "next", ArrowRight: "next", PageDown: "next",
  ArrowUp: "previous", ArrowLeft: "previous", PageUp: "previous",
  Home: "first", End: "last",
};

/** The selected item a step leads to from the cursor, which stays put at either end. */
export function stepSelected(selected: ReadonlySet<number>, cursor: number, step: (typeof STEPS)[string]): number {
  const all = [...selected].sort((a, b) => a - b);
  if (!all.length) return cursor;
  switch (step) {
    case "first":
      return all[0];
    case "last":
      return all[all.length - 1];
    case "next":
      return all.find((i) => i > cursor) ?? cursor;
    case "previous":
      return all.findLast((i) => i < cursor) ?? cursor;
  }
}

/** Where the shown item is, `[3, 42]` for "3 / 42": among the selected items if there are several. */
export function position(selected: ReadonlySet<number>, cursor: number, total: number): [number, number] | null {
  if (selected.size <= 1) return total > 0 ? [cursor + 1, total] : null;
  const at = [...selected].sort((a, b) => a - b).indexOf(cursor);
  return at < 0 ? null : [at + 1, selected.size];
}
