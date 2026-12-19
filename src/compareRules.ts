import { diffArrays, diffChars } from "diff";
import { lineRange, type Change, type Column } from "./lineCompare";

/** `skip` is a pattern of lines that do not count, such as comments. */
export type Rules = { spaces: "exact" | "trim" | "all"; ignoreCase: boolean; blanks: boolean; skip: string };
export const exact: Rules = { spaces: "exact", ignoreCase: false, blanks: false, skip: "" };

/** The lines to leave out, or nothing where there is no pattern or it is not one. */
export function skipOf(rules: Rules): RegExp | null {
  if (!rules.skip.trim()) return null;
  try {
    return new RegExp(rules.skip, rules.ignoreCase ? "iu" : "u");
  } catch {
    return null;
  }
}

/** Whether the rules leave out more than the editor's own comparison can: that one only trims lines. */
export const filters = (rules: Rules) => rules.ignoreCase || rules.blanks || rules.spaces === "all" || !!skipOf(rules);

const keyOf = (line: string, rules: Rules) => {
  const key = rules.spaces === "all" ? line.replace(/\s/g, "") : rules.spaces === "trim" ? line.trim() : line;
  return rules.ignoreCase ? key.toLowerCase() : key;
};

/** Compare keys, but return positions in the original, editable documents.
 * A skipped blank line breaks a run so a merge never removes that line. */
export function filteredChanges(texts: [string, string], rules: Rules): Change[] | undefined {
  const skip = skipOf(rules);
  const sides = texts.map(text => {
    const keys: string[] = [];
    const lines: number[] = [];
    const raw = text.split("\n");
    raw.forEach((line, i) => {
      if ((rules.blanks && !line.trim()) || skip?.test(line)) return;
      keys.push(keyOf(line, rules));
      lines.push(i);
    });
    lines.push(keys.length ? lines[keys.length - 1] + 1 : 0);
    return { keys, lines };
  });
  const [left, right] = sides;
  const parts = diffArrays(left.keys, right.keys, { timeout: 5000, maxEditLength: 20000 });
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
  if ((rules.blanks || skip?.test("")) && changes.length) {
    const last = changes[changes.length - 1];
    if (!texts[0]) changes[changes.length - 1] = { ...last, originalStartLineNumber: 1, originalEndLineNumber: 1 };
    if (!texts[1]) changes[changes.length - 1] = { ...last, modifiedStartLineNumber: 1, modifiedEndLineNumber: 1 };
  }
  return changes;
}

/** Where a changed line differs from the one beside it: the side, the line from 1, and the columns from 1 up to but not the last. */
export type Mark = [side: Column, line: number, from: number, to: number];

/**
 * What differs within the lines of each change that has lines on both sides, the first with
 * the first and so on, by the same rules as the lines: so that a change of one word in a long
 * line shows as that word. No more than `limit` pairs of lines are looked at.
 */
export function inlineMarks(lines: [string[], string[]], changes: readonly Change[], rules: Rules, limit = 500): Mark[] {
  const marks: Mark[] = [];
  const spaces = rules.spaces !== "exact";
  for (const change of changes) {
    const [a, b] = lineRange(change, 0);
    const [c, d] = lineRange(change, 1);
    for (let i = 0; i < Math.min(b - a, d - c); i++) {
      if (limit-- <= 0) return marks;
      const [left, right] = [lines[0][a + i], lines[1][c + i]];
      if (left.length + right.length > 4000) continue;
      const at = [1, 1];
      for (const part of diffChars(left, right, { ignoreCase: rules.ignoreCase })) {
        const sides: Column[] = part.added ? [1] : part.removed ? [0] : [0, 1];
        for (const side of sides) {
          if ((part.added || part.removed) && !(spaces && !part.value.trim())) marks.push([side, (side ? c : a) + i + 1, at[side], at[side] + part.value.length]);
          at[side] += part.value.length;
        }
      }
    }
  }
  return marks;
}

/** The changes by the rules and what differs within their lines, or nothing where there are too many to tell. */
export function compareTexts(texts: [string, string], rules: Rules): { changes: Change[]; marks: Mark[] } | undefined {
  const changes = filteredChanges(texts, rules);
  return changes && { changes, marks: inlineMarks(texts.map(text => text.split("\n")) as [string[], string[]], changes, rules) };
}
