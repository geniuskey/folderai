import { diffArrays } from "diff";

/** Lines from `start` up to but not `end`, counted from 0. */
export type Span = [start: number, end: number];
/** Who changed a stretch of the base: nobody, one side, both alike, or both differently. */
export type Kind = "same" | "left" | "right" | "both" | "conflict";
export type Chunk = { kind: Kind; left: Span; base: Span; right: Span };
export type Sources = { left: string[]; base: string[]; right: string[] };
/** What a stretch of the result holds: one of the versions, both sides one after the other, a conflict left open, or something else. */
export type Choice = "left" | "right" | "base" | "both";
export type State = Choice | "conflict" | "edited";

type Hunk = { side: "left" | "right"; base: Span; mine: Span };

/** Where `side` differs from the base, or nothing where they are too different to tell in a moment. */
function hunks(base: string[], lines: string[], side: Hunk["side"]): Hunk[] | undefined {
  const parts = diffArrays(base, lines, { timeout: 5000 });
  if (!parts) return undefined;
  const found: Hunk[] = [];
  let [b, m] = [0, 0];
  let open: Hunk | undefined;
  for (const part of parts) {
    if (!part.added && !part.removed) {
      b += part.count;
      m += part.count;
      open = undefined;
      continue;
    }
    if (!open) found.push(open = { side, base: [b, b], mine: [m, m] });
    if (part.removed) open.base[1] = b += part.count;
    else open.mine[1] = m += part.count;
  }
  return found;
}

const same = (a: string[], [a0, a1]: Span, b: string[], [b0, b1]: Span) => {
  if (a1 - a0 !== b1 - b0) return false;
  for (let i = 0; i < a1 - a0; i++) if (a[a0 + i] !== b[b0 + i]) return false;
  return true;
};

/**
 * Lays three versions of a text side by side, stretch by stretch: what both sides left as the
 * base has it, what one changed, what both changed alike, and what they changed differently.
 * Changes that touch count as one, as git has it: lines next to each other often belong together.
 */
export function merge3({ left, base, right }: Sources): Chunk[] | undefined {
  const [ours, theirs] = [hunks(base, left, "left"), hunks(base, right, "right")];
  if (!ours || !theirs) return undefined;
  const all = [...ours, ...theirs].sort((a, b) => a.base[0] - b.base[0] || a.base[1] - b.base[1]);
  const chunks: Chunk[] = [];
  // Where what is not yet laid out begins, in each version.
  const at = { left: 0, base: 0, right: 0 };
  for (let i = 0; i < all.length;) {
    const group = [all[i++]];
    const [from] = group[0].base;
    let [, to] = group[0].base;
    while (i < all.length && all[i].base[0] <= to) {
      to = Math.max(to, all[i].base[1]);
      group.push(all[i++]);
    }
    const span = (side: Hunk["side"]): Span => {
      const mine = group.filter(hunk => hunk.side === side);
      const shift = at[side] - at.base;
      if (!mine.length) return [from + shift, to + shift];
      const [first, last] = [mine[0], mine.at(-1)!];
      return [first.mine[0] - (first.base[0] - from), last.mine[1] + (to - last.base[1])];
    };
    const [l, r] = [span("left"), span("right")];
    if (from > at.base) chunks.push({ kind: "same", left: [at.left, l[0]], base: [at.base, from], right: [at.right, r[0]] });
    const sides = new Set(group.map(hunk => hunk.side));
    const kind = sides.size === 1 ? group[0].side : same(left, l, right, r) ? "both" : "conflict";
    chunks.push({ kind, left: l, base: [from, to], right: r });
    Object.assign(at, { left: l[1], base: to, right: r[1] });
  }
  if (at.base < base.length) chunks.push({ kind: "same", left: [at.left, left.length], base: [at.base, base.length], right: [at.right, right.length] });
  return chunks;
}

const lines = (text: string[], [start, end]: Span) => text.slice(start, end);

/** A conflict left open, as git writes it: both sides between marks, under the names given. */
export const conflictLines = (chunk: Chunk, { left, right }: Sources, names: [string, string]) =>
  [`<<<<<<< ${names[0]}`, ...lines(left, chunk.left), "=======", ...lines(right, chunk.right), `>>>>>>> ${names[1]}`];

/** The lines a stretch of the result holds when it takes `choice`. */
export function chosen(chunk: Chunk, sources: Sources, choice: Choice): string[] {
  if (choice === "both") return [...lines(sources.left, chunk.left), ...lines(sources.right, chunk.right)];
  return lines(sources[choice], chunk[choice]);
}

/** What a stretch of the result starts as: the change where only one side made one or both made the same, and an open conflict otherwise. */
export const initial = (chunk: Chunk, sources: Sources, names: [string, string]) =>
  chunk.kind === "conflict" ? conflictLines(chunk, sources, names)
    : chosen(chunk, sources, chunk.kind === "right" ? "right" : chunk.kind === "same" ? "base" : "left");

const equal = (a: string[], b: string[]) => a.length === b.length && a.every((line, i) => line === b[i]);

/** What the lines of a stretch of the result are now, the side that made a change before the base where they read the same. */
export function stateOf(chunk: Chunk, now: string[], sources: Sources, names: [string, string]): State {
  if (chunk.kind === "conflict" && equal(now, conflictLines(chunk, sources, names))) return "conflict";
  const order: Choice[] = chunk.kind === "right" ? ["right", "left", "base", "both"] : ["left", "right", "base", "both"];
  return order.find(choice => equal(now, chosen(chunk, sources, choice))) ?? "edited";
}

/** An edit as whole lines: those from `start` up to but not `end` become `count` lines. */
export type LineEdit = { start: number; end: number; count: number };
type TextChange = { range: { startLineNumber: number; startColumn: number; endLineNumber: number; endColumn: number }; text: string };

/** An editor's change as the lines it touches. Whole lines put in or taken out touch no line beside them. */
export function lineEdit({ range: r, text }: TextChange): LineEdit {
  const added = text.split("\n").length - 1;
  if (r.startColumn === 1 && r.endColumn === 1 && (text === "" || text.endsWith("\n"))) {
    return { start: r.startLineNumber - 1, end: r.endLineNumber - 1, count: added };
  }
  // A line break typed at the end of a line, with what follows it: new lines after that one.
  if (r.startLineNumber === r.endLineNumber && r.startColumn === r.endColumn && r.startColumn > 1 && text.startsWith("\n")) {
    return { start: r.startLineNumber, end: r.startLineNumber, count: added };
  }
  return { start: r.startLineNumber - 1, end: r.endLineNumber, count: 1 + added };
}

/**
 * Where the stretches of a text are after an edit: those before it stay, those after it move,
 * and one it touches takes it in. Lines put in go to the stretch they are put into: an empty
 * one at that place, or one they are within or at the top of.
 */
export function adjust(spans: readonly Span[], { start, end, count }: LineEdit): Span[] {
  const delta = count - (end - start);
  let taken = false;
  let floor = 0;
  return spans.map(([c, d]): Span => {
    let next: Span;
    if (start === end) {
      const within = !taken && (c === d ? c === start : c <= start && start < d);
      taken ||= within;
      next = within ? [c, d + delta] : c >= start ? [c + delta, d + delta] : [c, d];
    } else if (d <= start) next = [c, d];
    else if (c >= end) next = [c + delta, d + delta];
    else next = [Math.min(c, start), Math.max(d, end) + delta];
    next = [Math.max(next[0], floor), Math.max(next[1], floor)];
    floor = next[1];
    return next;
  });
}
