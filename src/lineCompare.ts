import type { editor } from "monaco-editor";
import { lineEnding, withEnding } from "./textEditing";

export type Change = Pick<editor.ILineChange,
  "originalStartLineNumber" | "originalEndLineNumber" | "modifiedStartLineNumber" | "modifiedEndLineNumber">;

export type Column = 0 | 1;

/** Monaco uses inclusive one-based lines, or (line before an insertion, 0).
 * Use half-open zero-based ranges, counting the empty line after a final newline. */
export function lineRange(change: Change, column: Column): [number, number] {
  const start = column ? change.modifiedStartLineNumber : change.originalStartLineNumber;
  const end = column ? change.modifiedEndLineNumber : change.originalEndLineNumber;
  return end ? [start - 1, end] : [start, start];
}

/** Replace one block, keeping even mixed line endings outside the edit. */
export function copyBlock(text: [string, string], change: Change, to: Column): string {
  const from = to === 0 ? 1 : 0;
  const [a, b] = lineRange(change, from);
  const [start, end] = lineRange(change, to);
  const source = text[from].split(/\r\n?|\n/);
  const target = text[to].split(/(\r\n?|\n)/);
  const ending = lineEnding(text[to], lineEnding(text[from], "\n"));
  const block = withEnding(source.slice(a, b).join("\n"), ending);
  const tail = end * 2 < target.length;
  // At EOF the separator belongs before an appended block. Deleting the
  // last block removes its preceding separator, too.
  const before = target.slice(0, start * 2 - (!tail && a === b && start ? 1 : 0)).join("");
  const prepend = start * 2 > target.length && a !== b;
  const after = tail ? target.slice(end * 2).join("") : "";
  return before + (prepend ? ending : "") + block + (tail && a !== b ? ending : "") + after;
}
