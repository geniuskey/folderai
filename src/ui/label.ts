export const FONT = 11;

export type Measure = (text: string) => number;

let context: CanvasRenderingContext2D | null = null;

/** Measures chart labels in the app's current font. */
export function measurer(): Measure {
  context ??= document.createElement("canvas").getContext("2d")!;
  context.font = `${FONT}px ${getComputedStyle(document.documentElement).fontFamily}`;
  return (text) => context!.measureText(text).width;
}

/** The text, shortened to fit. Empty if fewer than two letters would be left. */
export function fitText(text: string, width: number, measure: Measure): string {
  if (measure(text) <= width) return text;
  const letters = Array.from(text);
  const short = (n: number) => `${letters.slice(0, n).join("").trimEnd()}…`;
  let low = 1;
  let high = letters.length - 1;
  while (low < high) {
    const mid = Math.ceil((low + high) / 2);
    if (measure(short(mid)) <= width) low = mid;
    else high = mid - 1;
  }
  return low >= 2 ? short(low) : "";
}
