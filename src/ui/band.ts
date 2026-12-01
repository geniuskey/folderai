export type Band = { x: number; y: number; toX: number; toY: number };

/**
 * Positions of the cells that a selection rectangle touches. With `down`, the
 * cells fill columns from top to bottom, and `columns` counts the rows instead.
 */
export function touched(
  band: Band, cell: { width: number; height: number }, columns: number, total: number, down = false,
): number[] {
  if (down) {
    const turned = { x: band.y, y: band.x, toX: band.toY, toY: band.toX };
    return touched(turned, { width: cell.height, height: cell.width }, columns, total);
  }
  const range = (a: number, b: number, size: number, count: number) => ({
    from: Math.max(0, Math.floor(Math.min(a, b) / size)),
    to: Math.min(count - 1, Math.floor(Math.max(a, b) / size)),
  });
  const inRow = range(band.x, band.toX, cell.width, columns);
  const inColumn = range(band.y, band.toY, cell.height, Math.ceil(total / columns));
  const found: number[] = [];
  for (let row = inColumn.from; row <= inColumn.to; row++) {
    for (let column = inRow.from; column <= inRow.to; column++) {
      const i = row * columns + column;
      if (i < total) found.push(i);
    }
  }
  return found;
}
