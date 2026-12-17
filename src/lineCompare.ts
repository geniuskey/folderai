import type { editor } from "monaco-editor";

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

/**
 * The line on the other side that `line` (from 1) of `column` lines up with,
 * or null where the other side has a gap; `changes` in order.
 */
export function counterpart(changes: readonly Change[], column: Column, line: number): number | null {
  let [end, otherEnd] = [0, 0];
  for (const change of changes) {
    const [first, last] = lineRange(change, column);
    const [otherFirst, otherLast] = lineRange(change, column ? 0 : 1);
    if (line - 1 < first) break;
    if (line - 1 < last) return otherFirst + line - 1 - first < otherLast ? otherFirst + line - first : null;
    [end, otherEnd] = [last, otherLast];
  }
  return line - end + otherEnd;
}

/** A batch is one undo step. Ranges all refer to the same document version. */
export function blockEdits(lines: [string[], string[]], changes: Change[], to: Column) {
  const from = to ? 0 : 1;
  const target = lines[to];
  return changes.map(change => {
    const [a, b] = lineRange(change, from);
    const [start, end] = lineRange(change, to);
    const last = target.length;
    const tail = end < last;
    const atEnd = (line: number) => ({ lineNumber: line, column: target[line - 1].length + 1 });
    const atStart = (line: number) => ({ lineNumber: line + 1, column: 1 });
    // Appending at EOF includes the preceding newline, and deleting the
    // last line consumes it. Interior edits use the following newline.
    const first = !tail && a === b && start ? atEnd(start) : start === last ? atEnd(last) : atStart(start);
    const after = tail ? atStart(end) : atEnd(last);
    const block = lines[from].slice(a, b).join("\n");
    return {
      range: { startLineNumber: first.lineNumber, startColumn: first.column, endLineNumber: after.lineNumber, endColumn: after.column },
      text: a === b ? "" : (start === last ? "\n" : "") + block + (tail ? "\n" : ""),
    };
  });
}

/** Monaco stores LF. For mixed files, keep the original separator of each
 * untouched line and use the preferred one only where lines were inserted. */
export function editEndings(endings: string, edits: readonly Pick<editor.IModelContentChange, "text" | "range">[], preferred: string) {
  for (const { range, text } of edits) {
    const first = range.startLineNumber - 1;
    const end = range.endLineNumber - 1;
    const added = text.split("\n").length - 1;
    if (end - first === added) continue;
    endings = endings.slice(0, first) + preferred.repeat(added) + endings.slice(end);
  }
  return endings;
}

/** Only the changes included by the current rules and category. */
export function differenceReport(names: string[], changes: Change[], line: (i: Column, n: number) => string) {
  const result = ["--- " + names[0], "+++ " + names[1]];
  for (const change of changes) {
    const [a, b] = lineRange(change, 0);
    const [c, d] = lineRange(change, 1);
    result.push(`@@ -${a === b ? a : a + 1},${b - a} +${c === d ? c : c + 1},${d - c} @@`);
    for (let i = a; i < b; i++) result.push("-" + line(0, i + 1));
    for (let i = c; i < d; i++) result.push("+" + line(1, i + 1));
  }
  return result.join("\n") + "\n";
}
