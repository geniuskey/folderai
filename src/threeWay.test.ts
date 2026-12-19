import { describe, expect, it } from "vitest";
import { adjust, chosen, conflictLines, initial, lineEdit, merge3, stateOf, type Chunk, type Sources, type Span } from "./threeWay";

const of = (text: string) => (text ? text.split(" ") : []);
const sources = (left: string, base: string, right: string): Sources => ({ left: of(left), base: of(base), right: of(right) });
const names: [string, string] = ["mine", "theirs"];
const merged = (s: Sources) => merge3(s)!.flatMap(chunk => initial(chunk, s, names)).join(" ");
const kinds = (s: Sources) => merge3(s)!.map(chunk => chunk.kind).join(" ");

describe("merging three versions", () => {
  it("takes what either side changed and what both changed alike", () => {
    const s = sources("a B c d e f", "a b c d e f", "a b c d E f g");
    expect(kinds(s)).toBe("same left same right same right");
    expect(merged(s)).toBe("a B c d E f g");
    expect(merged(sources("a X c", "a b c", "a X c"))).toBe("a X c");
    expect(kinds(sources("a X c", "a b c", "a X c"))).toBe("same both same");
    expect(merged(sources("b c", "a b c", "a b"))).toBe("b");
    expect(merged(sources("a b", "a b", "a b"))).toBe("a b");
    expect(merge3(sources("", "", ""))).toEqual([]);
  });

  it("lays every stretch out in all three versions", () => {
    const s = sources("a new b c", "a b c", "a b C tail");
    expect(merge3(s)).toEqual<Chunk[]>([
      { kind: "same", left: [0, 1], base: [0, 1], right: [0, 1] },
      { kind: "left", left: [1, 2], base: [1, 1], right: [1, 1] },
      { kind: "same", left: [2, 3], base: [1, 2], right: [1, 2] },
      { kind: "right", left: [3, 4], base: [2, 3], right: [2, 4] },
    ]);
  });

  it("leaves open what the sides changed differently, or right beside each other", () => {
    const s = sources("a L c", "a b c", "a R c");
    expect(kinds(s)).toBe("same conflict same");
    expect(merged(s)).toBe("a <<<<<<< mine L ======= R >>>>>>> theirs c");
    // One side takes a line out that the other changes; both put lines in at the same place.
    expect(kinds(sources("a c", "a b c", "a B c"))).toBe("same conflict same");
    expect(kinds(sources("a x b", "a b", "a y b"))).toBe("same conflict same");
    expect(kinds(sources("A b c", "a b c", "a B c"))).toBe("conflict same");
    const wide = sources("a L1 L2 d e", "a b c d e", "a b C D e");
    expect(merge3(wide)![1]).toEqual({ kind: "conflict", left: [1, 4], base: [1, 4], right: [1, 4] });
  });

  it("tells what a stretch of the result holds now", () => {
    const s = sources("a L c", "a b c", "a R c");
    const chunk = merge3(s)![1];
    expect(stateOf(chunk, conflictLines(chunk, s, names), s, names)).toBe("conflict");
    expect((["left", "right", "base", "both"] as const).map(choice => stateOf(chunk, chosen(chunk, s, choice), s, names))).toEqual(["left", "right", "base", "both"]);
    expect(chosen(chunk, s, "both")).toEqual(["L", "R"]);
    expect(stateOf(chunk, ["typed"], s, names)).toBe("edited");
    expect(stateOf(chunk, [], s, names)).toBe("edited");
    // A change only the right made reads as the right's, also where the left is as the base.
    const one = sources("a b", "a b", "a B");
    expect(stateOf(merge3(one)![1], ["B"], one, names)).toBe("right");
    expect(stateOf(merge3(one)![1], ["b"], one, names)).toBe("left");
  });
});

describe("following the stretches of the result as it is edited", () => {
  const change = (a: number, b: number, c: number, d: number, text: string) =>
    ({ range: { startLineNumber: a, startColumn: b, endLineNumber: c, endColumn: d }, text });
  const spans: Span[] = [[2, 4], [6, 6], [8, 9]];

  it("reads an editor's change as the lines it touches", () => {
    expect(lineEdit(change(3, 2, 3, 5, "x"))).toEqual({ start: 2, end: 3, count: 1 });
    expect(lineEdit(change(3, 1, 5, 1, ""))).toEqual({ start: 2, end: 4, count: 0 });
    expect(lineEdit(change(3, 1, 3, 1, "x\ny\n"))).toEqual({ start: 2, end: 2, count: 2 });
    expect(lineEdit(change(3, 4, 3, 4, "\n  "))).toEqual({ start: 3, end: 3, count: 1 });
    expect(lineEdit(change(3, 2, 4, 3, "x\ny\nz"))).toEqual({ start: 2, end: 4, count: 3 });
    expect(lineEdit(change(3, 1, 4, 1, "x"))).toEqual({ start: 2, end: 4, count: 1 });
  });

  it("moves what is after an edit and takes it into the stretch it touches", () => {
    expect(adjust(spans, { start: 0, end: 1, count: 3 })).toEqual([[4, 6], [8, 8], [10, 11]]);
    expect(adjust(spans, { start: 3, end: 4, count: 1 })).toEqual(spans);
    expect(adjust(spans, { start: 2, end: 4, count: 1 })).toEqual([[2, 3], [5, 5], [7, 8]]);
    expect(adjust(spans, { start: 2, end: 4, count: 0 })).toEqual([[2, 2], [4, 4], [6, 7]]);
    expect(adjust(spans, { start: 9, end: 10, count: 1 })).toEqual(spans);
    // Reaching over the edge of a stretch takes the lines beside it in.
    expect(adjust(spans, { start: 3, end: 5, count: 1 })).toEqual([[2, 4], [5, 5], [7, 8]]);
  });

  it("puts new lines into the stretch they are put in", () => {
    expect(adjust(spans, { start: 6, end: 6, count: 2 })).toEqual([[2, 4], [6, 8], [10, 11]]);
    expect(adjust(spans, { start: 2, end: 2, count: 1 })).toEqual([[2, 5], [7, 7], [9, 10]]);
    expect(adjust(spans, { start: 3, end: 3, count: 1 })).toEqual([[2, 5], [7, 7], [9, 10]]);
    // After the last line of a stretch is outside it.
    expect(adjust(spans, { start: 4, end: 4, count: 1 })).toEqual([[2, 4], [7, 7], [9, 10]]);
    expect(adjust([[3, 3], [3, 5]], { start: 3, end: 3, count: 2 })).toEqual([[3, 5], [5, 7]]);
  });
});
