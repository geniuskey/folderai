import type { TextEncoding } from "./api";

/** How the editor's lines end on disk. Inside the editor they are always `\n`. */
export type Ending = "\r\n" | "\n" | "\r";

export const ENDINGS: readonly [Ending, string][] = [
  ["\r\n", "Windows (CR LF)"],
  ["\n", "Unix (LF)"],
  ["\r", "Macintosh (CR)"],
];

export const ENCODINGS: Record<TextEncoding, string> = {
  utf8: "UTF-8", utf8Bom: "UTF-8 BOM", utf16Le: "UTF-16 LE", utf16Be: "UTF-16 BE",
  cp949: "CP949", windows1252: "Windows-1252",
};

/** The most frequent one, as a file can mix them. A file of one line takes the system's. */
export function lineEnding(text: string, fallback: Ending = "\r\n"): Ending {
  const counts = new Map<Ending, number>();
  for (const found of text.match(/\r\n|[\r\n]/g) ?? []) counts.set(found as Ending, (counts.get(found as Ending) ?? 0) + 1);
  let best: Ending = fallback;
  for (const [ending, n] of counts) if (n > (counts.get(best) ?? 0)) best = ending;
  return best;
}

/** The text as it is written to disk. */
export const withEnding = (text: string, ending: Ending) => (ending === "\n" ? text : text.replace(/\n/g, ending));

/** What a file is saved as, and what it was last saved as. */
export type Format = { encoding: TextEncoding; ending: Ending };
export const sameFormat = (a: Format, b: Format) => a.encoding === b.encoding && a.ending === b.ending;
