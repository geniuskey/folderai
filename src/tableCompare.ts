import { diffArrays } from "diff";
import type { Rows } from "./csvGrid";

export type RecordPair = { left?: number; right?: number; different: boolean };

const differs = (row: readonly string[], other?: readonly string[]) => !other || row.length !== other.length || row.some((value, k) => value !== other[k]);

/**
 * Without a key, rows pair as the lines of a text comparison do, so that a row put in or
 * taken out leaves those after it paired with their own; within a stretch that changed, the
 * first with the first. Tables too different to line up in a moment pair by position.
 */
function inOrder(left: Rows, right: Rows): RecordPair[] {
  const key = (row: readonly string[]) => row.join("\u0001");
  const parts = diffArrays(left.map(key), right.map(key), { timeout: 2000 });
  const pairs: RecordPair[] = [];
  if (!parts) {
    for (let i = 0; i < Math.max(left.length, right.length); i++) {
      pairs.push({ left: i < left.length ? i : undefined, right: i < right.length ? i : undefined, different: !left[i] || differs(left[i], right[i]) });
    }
    return pairs;
  }
  let a = 0, b = 0;
  for (let i = 0; i < parts.length; i++) {
    const part = parts[i];
    if (!part.added && !part.removed) {
      for (let n = 0; n < part.count; n++) pairs.push({ left: a++, right: b++, different: false });
      continue;
    }
    const removed = part.removed ? part.count : 0;
    const added = part.added ? part.count : parts[i + 1]?.added ? parts[++i].count : 0;
    const both = Math.min(removed, added);
    for (let n = 0; n < both; n++) pairs.push({ left: a++, right: b++, different: true });
    for (let n = both; n < removed; n++) pairs.push({ left: a++, different: true });
    for (let n = both; n < added; n++) pairs.push({ right: b++, different: true });
  }
  return pairs;
}

/**
 * Where each column of the left table is in the right one, by the names in their first rows:
 * columns in another order, or put in or taken out, are then beside their own. Nothing where
 * the first rows are not names that tell the columns apart, or are in the same order already.
 */
export function columnsByName(left: Rows, right: Rows): number[] | null {
  const [a, b] = [left[0] ?? [], right[0] ?? []];
  const named = (row: readonly string[]) => row.length > 0 && row.every(name => name.trim()) && new Set(row).size === row.length;
  if (!named(a) || !named(b) || (a.length === b.length && a.every((name, i) => name === b[i]))) return null;
  const order = a.map(name => b.indexOf(name));
  if (order.every(i => i < 0)) return null;
  // Columns only the right has follow, in its order.
  b.forEach((_, i) => { if (!order.includes(i)) order.push(i); });
  return order;
}

/** The right table with its columns where `order` puts them: a column it has not is left out of each row, as a missing cell. */
export function reorder(right: Rows, order: readonly number[]): Rows {
  return right.map(row => {
    const cells = order.map(i => (i < 0 ? undefined : row[i]));
    while (cells.length && cells.at(-1) === undefined) cells.pop();
    return cells.map(cell => cell ?? "");
  });
}

/** Pair duplicate keys in file order. Missing key columns never match an empty cell. */
export function alignRecords(left: Rows, right: Rows, column: number): RecordPair[] {
  if (column < 0) return inOrder(left, right);
  const pairs: RecordPair[] = [];
  const used = new Set<number>();
  const keys = new Map<string, { indices: number[]; next: number }>();
  right.forEach((row, i) => {
    const key = row[column];
    if (key === undefined) return;
    const group = keys.get(key);
    if (group) group.indices.push(i);
    else keys.set(key, { indices: [i], next: 0 });
  });
  left.forEach((row, i) => {
    const group = keys.get(row[column]);
    const j = group?.indices[group.next++];
    if (j !== undefined) used.add(j);
    pairs.push({ left: i, right: j, different: differs(row, j === undefined ? undefined : right[j]) });
  });
  right.forEach((_, i) => { if (!used.has(i)) pairs.push({ right: i, different: true }); });
  return pairs;
}
