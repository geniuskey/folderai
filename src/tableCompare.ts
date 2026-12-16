import type { Rows } from "./csvGrid";

export type RecordPair = { left?: number; right?: number; different: boolean };

/** Pair duplicate keys in file order. Missing key columns never match an empty cell. */
export function alignRecords(left: Rows, right: Rows, column: number): RecordPair[] {
  const pairs: RecordPair[] = [];
  const used = new Set<number>();
  const keys = new Map<string, { indices: number[]; next: number }>();
  if (column >= 0) right.forEach((row, i) => {
    const key = row[column];
    if (key === undefined) return;
    const group = keys.get(key);
    if (group) group.indices.push(i);
    else keys.set(key, { indices: [i], next: 0 });
  });
  left.forEach((row, i) => {
    const group = keys.get(row[column]);
    const j = column < 0 ? (i < right.length ? i : undefined) : group?.indices[group.next++];
    if (j !== undefined) used.add(j);
    const other = j === undefined ? undefined : right[j];
    const different = !other || row.length !== other.length || row.some((value, k) => value !== other[k]);
    pairs.push({ left: i, right: j, different });
  });
  right.forEach((_, i) => { if (!used.has(i)) pairs.push({ right: i, different: true }); });
  return pairs;
}
