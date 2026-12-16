import { diffArrays } from "diff";
import type { Change } from "./lineCompare";

export type Rules = { spaces: "exact" | "trim" | "all"; ignoreCase: boolean; blanks: boolean };
export const exact: Rules = { spaces: "exact", ignoreCase: false, blanks: false };

/** Compare keys, but return positions in the original, editable documents.
 * A skipped blank line breaks a run so a merge never removes that line. */
export function filteredChanges(texts: [string, string], rules: Rules): Change[] | undefined {
  const sides = texts.map(text => {
    const keys: string[] = [];
    const lines: number[] = [];
    const raw = text.split("\n");
    raw.forEach((line, i) => {
      if (rules.blanks && !line.trim()) return;
      const key = rules.spaces === "all" ? line.replace(/\s/g, "") : rules.spaces === "trim" ? line.trim() : line;
      keys.push(rules.ignoreCase ? key.toLowerCase() : key);
      lines.push(i);
    });
    lines.push(keys.length ? lines[keys.length - 1] + 1 : 0);
    return { keys, lines };
  });
  const [left, right] = sides;
  const parts = diffArrays(left.keys, right.keys, { timeout: 2500, maxEditLength: 8000 });
  if (!parts) return;
  const changes: Change[] = [];
  let a = 0, b = 0;
  for (let i = 0; i < parts.length; i++) {
    const part = parts[i];
    if (!part.added && !part.removed) {
      a += part.count;
      b += part.count;
      continue;
    }
    const endA = a + (part.removed ? part.count : 0);
    let endB = b + (part.added ? part.count : 0);
    if (part.removed && parts[i + 1]?.added) endB += parts[++i].count;
    while (a < endA || b < endB) {
      const x = left.lines[a], y = right.lines[b];
      const startA = a, startB = b;
      // Split both sides at a blank so an ignored separator stays between
      // the same two lines even if only one file contains it.
      do {
        if (a < endA) a++;
        if (b < endB) b++;
        if (a < endA && left.lines[a] !== x + a - startA) break;
        if (b < endB && right.lines[b] !== y + b - startB) break;
      } while (a < endA || b < endB);
      changes.push({
        originalStartLineNumber: x + Number(a > startA), originalEndLineNumber: a > startA ? x + a - startA : 0,
        modifiedStartLineNumber: y + Number(b > startB), modifiedEndLineNumber: b > startB ? y + b - startB : 0,
      });
    }
  }
  // The sole empty line of an empty document is a placeholder, not a
  // trailing newline to add to the incoming text.
  if (rules.blanks && changes.length) {
    const last = changes[changes.length - 1];
    if (!texts[0]) changes[changes.length - 1] = { ...last, originalStartLineNumber: 1, originalEndLineNumber: 1 };
    if (!texts[1]) changes[changes.length - 1] = { ...last, modifiedStartLineNumber: 1, modifiedEndLineNumber: 1 };
  }
  return changes;
}
