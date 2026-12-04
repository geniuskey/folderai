/** Read neighboring selected rows together, keeping the order in which they were selected. */
export async function selectedRows<T>(indices: number[], read: (start: number, count: number) => Promise<T[]>): Promise<T[]> {
  const sorted = [...indices].sort((a, b) => a - b);
  const rows = new Map<number, T>();
  for (let i = 0; i < sorted.length;) {
    const start = sorted[i];
    let end = i + 1;
    while (end < sorted.length && sorted[end] - start < 500) end++;
    const page = await read(start, sorted[end - 1] - start + 1);
    for (; i < end; i++) {
      const offset = sorted[i] - start;
      if (offset < page.length) rows.set(sorted[i], page[offset]);
    }
  }
  return indices.filter(index => rows.has(index)).map(index => rows.get(index)!);
}
