export type Band = { x: number; y: number; toX: number; toY: number };

/** Positions of the cells that a selection rectangle touches. */
export function touched(band: Band, cell: { width: number; height: number }, columns: number, total: number): number[] {
  const range = (a: number, b: number, size: number, count: number) => ({
    from: Math.max(0, Math.floor(Math.min(a, b) / size)),
    to: Math.min(count - 1, Math.floor(Math.max(a, b) / size)),
  });
  const across = range(band.x, band.toX, cell.width, columns);
  const down = range(band.y, band.toY, cell.height, Math.ceil(total / columns));
  const found: number[] = [];
  for (let row = down.from; row <= down.to; row++) {
    for (let column = across.from; column <= across.to; column++) {
      const i = row * columns + column;
      if (i < total) found.push(i);
    }
  }
  return found;
}
