import type { TextEncoding } from "./api";

/** How the editor's lines end on disk. Inside the editor they are always `\n`. */
export type Ending = "\r\n" | "\n" | "\r";

export const ENDINGS: readonly [Ending, string][] = [
  ["\r\n", "Windows (CR LF)"],
  ["\n", "Unix (LF)"],
  ["\r", "Macintosh (CR)"],
];

/** The forms of Unicode a document is saved in, by the editor's ids. */
export const UNICODE_ENCODINGS: readonly TextEncoding[] = ["utf8", "utf8Bom", "utf16Le", "utf16Be", "utf16LeNoBom", "utf16BeNoBom"];

/** What an editor's encoding is called; other than Unicode, it goes by its WHATWG name. */
export const editorEncodingName = (encoding: TextEncoding) =>
  ({
    utf8: "UTF-8", utf8Bom: "UTF-8 BOM", utf16Le: "UTF-16 LE BOM", utf16Be: "UTF-16 BE BOM", utf16LeNoBom: "UTF-16 LE", utf16BeNoBom: "UTF-16 BE",
  })[encoding] ?? encodingName(encoding);

/** The editor's id for an encoding a preview names. */
export const editorEncoding = (name: string): TextEncoding =>
  ({ "UTF-8": "utf8", "UTF-16LE": "utf16Le", "UTF-16BE": "utf16Be" })[name] ?? name;

/**
 * What a preview can be read as, by WHATWG name, grouped by script. `system`
 * is the code page Windows uses for programs that are not Unicode.
 */
export const PREVIEW_ENCODINGS = [
  ["unicode", ["UTF-8", "UTF-16LE", "UTF-16BE"]],
  ["korean", ["EUC-KR"]],
  ["japanese", ["Shift_JIS", "EUC-JP", "ISO-2022-JP"]],
  ["chineseSimplified", ["GBK", "gb18030"]],
  ["chineseTraditional", ["Big5"]],
  ["western", ["windows-1252", "macintosh"]],
  ["centralEuropean", ["windows-1250", "ISO-8859-2"]],
  ["cyrillic", ["windows-1251", "KOI8-R", "KOI8-U", "IBM866"]],
  ["greek", ["windows-1253"]],
  ["turkish", ["windows-1254"]],
  ["hebrew", ["windows-1255"]],
  ["arabic", ["windows-1256"]],
  ["baltic", ["windows-1257"]],
  ["vietnamese", ["windows-1258"]],
  ["thai", ["windows-874"]],
] as const;

export type EncodingGroup = (typeof PREVIEW_ENCODINGS)[number][0];

/** How an encoding is called: Windows names CP949 for what the web calls EUC-KR. */
export const encodingName = (name: string) =>
  ({ "EUC-KR": "CP949 (EUC-KR)", "UTF-16LE": "UTF-16 LE", "UTF-16BE": "UTF-16 BE", gb18030: "GB18030", macintosh: "Mac Roman" })[name] ?? name;

/** Which line ending a text uses, or `mixed`; nothing when it has a single line. */
export function endingOf(text: string): "CRLF" | "LF" | "CR" | "mixed" | null {
  const found = new Set(text.match(/\r\n|[\r\n]/g));
  if (found.size > 1) return "mixed";
  const [only] = found;
  return only === undefined ? null : only === "\r\n" ? "CRLF" : only === "\n" ? "LF" : "CR";
}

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

/** Lines in order of their text, as the user's language orders words, with numbers by their value. */
const collator = (base: boolean) => new Intl.Collator(undefined, { numeric: true, sensitivity: base ? "base" : "variant" });

/** The ways lines are put in order, all of them stable: equal lines keep their order. */
export const SORTS = {
  ascending: (lines: string[]) => lines.slice().sort(collator(false).compare),
  descending: (lines: string[]) => lines.slice().sort((a, b) => collator(false).compare(b, a)),
  /** Upper and lower case, and accents, count as the same letter. */
  ignoringCase: (lines: string[]) => lines.slice().sort(collator(true).compare),
  /** By the number each starts with; lines without one go last, in order of their text. */
  byNumber: (lines: string[]) => {
    const value = (line: string) => {
      const found = /^\s*([-+]?(?:\d[\d,]*\.?\d*|\.\d+)(?:e[-+]?\d+)?)/i.exec(line);
      return found ? Number(found[1].replace(/,/g, "")) : NaN;
    };
    const text = collator(false);
    return lines.slice().sort((a, b) => {
      const x = value(a), y = value(b);
      if (Number.isNaN(x) || Number.isNaN(y)) return Number.isNaN(x) === Number.isNaN(y) ? text.compare(a, b) : Number.isNaN(x) ? 1 : -1;
      return x - y;
    });
  },
  byLength: (lines: string[]) => lines.slice().sort((a, b) => [...a].length - [...b].length),
  reverse: <T>(lines: T[]) => lines.slice().reverse(),
  shuffle: <T>(lines: T[], random = Math.random) => {
    const out = lines.slice();
    for (let i = out.length - 1; i > 0; i--) {
      const j = Math.floor(random() * (i + 1));
      [out[i], out[j]] = [out[j], out[i]];
    }
    return out;
  },
};

/** Keeps the first of each line; `nextOnly` removes a line only where it repeats the one above it. */
export function removeDuplicates(lines: string[], nextOnly = false) {
  if (nextOnly) return lines.filter((line, i) => i === 0 || line !== lines[i - 1]);
  const seen = new Set<string>();
  return lines.filter((line) => !seen.has(line) && !!seen.add(line));
}

/**
 * Where each line of `after` was in `before`, so that a mark goes with its
 * line: `after` holds the same lines put in another order, or some of them
 * left out, or as many lines changed in place. Lines of the same text keep
 * their order, as the sorts do (unlike reversing or shuffling), and the first of them is the one kept, as
 * removing duplicates does. Nothing if `after` is none of these.
 */
export function whereFrom(before: string[], after: string[]): number[] | null {
  const places = new Map<string, number[]>();
  before.forEach((line, i) => places.set(line, [...(places.get(line) ?? []), i]));
  const reordered = after.length === before.length && after.map((line) => places.get(line)?.shift());
  if (reordered && reordered.every((i) => i !== undefined)) return reordered as number[];
  const kept: number[] = [];
  for (let i = 0; i < before.length && kept.length < after.length; i++) if (before[i] === after[kept.length]) kept.push(i);
  if (kept.length === after.length) return kept;
  return after.length === before.length ? after.map((_, i) => i) : null;
}

/** Each tab as the spaces to the next tab stop, counted in characters from the start of its line. */
export function tabsToSpaces(line: string, size: number) {
  let out = "";
  for (const char of line) out += char === "\t" ? " ".repeat(size - ([...out].length % size)) : char;
  return out;
}

/** Each letter in the other case. */
export const invertCase = (text: string) =>
  [...text].map((c) => { const up = c.toUpperCase(); return up === c ? c.toLowerCase() : up; }).join("");

/** The first letter of each sentence in upper case and the rest in lower case. */
export const sentenceCase = (text: string) =>
  text.toLowerCase().replace(/(^|[.!?。！？]\s+|\n\s*)(\p{L})/gu, (_, before: string, letter: string) => before + letter.toUpperCase());

/** What the column editor writes on each line: the same text, or counted numbers. */
export type Column =
  | { kind: "text"; text: string }
  | { kind: "number"; start: number; step: number; repeat: number; base: 2 | 8 | 10 | 16; pad: "none" | "zeros" | "spaces" };

/** The column's values for `count` lines, as wide as the widest of them where they are padded. */
export function columnValues(column: Column, count: number): string[] {
  if (column.kind === "text") return Array(count).fill(column.text);
  const { start, step, repeat, base, pad } = column;
  const values = Array.from({ length: count }, (_, i) => {
    const n = start + step * Math.floor(i / Math.max(1, repeat));
    const digits = Math.abs(n).toString(base);
    return { negative: n < 0, digits: base === 16 ? digits.toUpperCase() : digits };
  });
  const width = Math.max(0, ...values.map((v) => v.digits.length + (v.negative ? 1 : 0)));
  return values.map(({ negative, digits }) => {
    const sign = negative ? "-" : "";
    if (pad === "zeros") return sign + digits.padStart(width - sign.length, "0");
    if (pad === "spaces") return (sign + digits).padStart(width, " ");
    return sign + digits;
  });
}

/** Text written for a web address, Base64 or HTML, and back. Decoding throws if it is not such text. */
export const CONVERSIONS = {
  base64Encode: (text: string) => {
    const bytes = new TextEncoder().encode(text);
    let binary = "";
    for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    return btoa(binary);
  },
  base64Decode: (text: string) => {
    const binary = atob(text.replace(/\s+/g, "").replace(/-/g, "+").replace(/_/g, "/"));
    return new TextDecoder("utf-8", { fatal: true }).decode(Uint8Array.from(binary, (c) => c.charCodeAt(0)));
  },
  urlEncode: (text: string) => encodeURIComponent(text),
  urlDecode: (text: string) => decodeURIComponent(text.replace(/\+/g, " ")),
  htmlEscape: (text: string) =>
    text.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!),
  htmlUnescape: (text: string) => text.replace(/&(#\d+|#x[\da-f]+|[a-z]+\d*);/gi, (whole, name: string) => {
    if (name[0] === "#") {
      const code = name[1] === "x" || name[1] === "X" ? parseInt(name.slice(2), 16) : parseInt(name.slice(1), 10);
      return code <= 0x10ffff ? String.fromCodePoint(code) : whole;
    }
    return ({ amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: " " } as Record<string, string>)[name.toLowerCase()] ?? whole;
  }),
};
export type Conversion = keyof typeof CONVERSIONS;

/**
 * JSON without the spaces and line ends between its values, its strings as
 * they are. Text with comments is left alone: null.
 */
export function compactJson(text: string): string | null {
  let out = "";
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === '"') {
      let j = i + 1;
      while (j < text.length && text[j] !== '"') j += text[j] === "\\" ? 2 : 1;
      out += text.slice(i, j + 1);
      i = j;
    } else if (c === "/" && (text[i + 1] === "/" || text[i + 1] === "*")) {
      return null;
    } else if (!/\s/.test(c)) {
      out += c;
    }
  }
  return out;
}
