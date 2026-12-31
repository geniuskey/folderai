import { bytes } from "../format";
import { t } from "../i18n";
import type { Key } from "../i18n";

/** The keys that the core reads in a search, besides words for names. */
const KEYS = ["ext", "type", "size", "modified", "content", "about"] as const;

export type Term = {
  kind: "name" | (typeof KEYS)[number];
  value: string;
  /** Where it is in the search text. */
  start: number;
  end: number;
};

/** Each key, and Everything's other names for it. */
const ALIASES: [string, (typeof KEYS)[number]][] = [
  ...KEYS.map((k) => [k, k] as [string, (typeof KEYS)[number]]),
  ["datemodified", "modified"], ["dm", "modified"],
];

const space = (c: string | undefined) => c !== undefined && /\s/.test(c);

/** Splits a search the way the core does: words, "quoted phrases" and key:value terms. */
export function terms(query: string): Term[] {
  const found: Term[] = [];
  let i = 0;
  while (i < query.length) {
    if (space(query[i])) {
      i++;
      continue;
    }
    const start = i;
    const [spelled, key] = (i === 0 || space(query[i - 1])
      ? ALIASES.find(([k]) => query.slice(i, i + k.length + 1).toLowerCase() === `${k}:`)
      : undefined) ?? [];
    let value: string;
    if (spelled) i += spelled.length + 1;
    if (query[i] === '"') {
      const close = query.indexOf('"', i + 1);
      const stop = close < 0 ? query.length : close;
      value = query.slice(i + 1, stop);
      i = close < 0 ? query.length : close + 1;
    } else {
      let stop = i;
      while (stop < query.length && !space(query[stop]) && (key || query[stop] !== '"')) stop++;
      value = query.slice(i, stop);
      i = stop;
    }
    if (key || value.trim()) found.push({ kind: key ?? "name", value, start, end: i });
  }
  return found;
}

/** Whether a search looks into files, as with `content:rent`. */
export const looksInside = (query: string) => terms(query).some((x) => x.kind === "content" && x.value.trim() !== "");

export const hasFilters = (query: string) => terms(query).some((x) => x.kind !== "name");

/** Only independent terms can safely become fields or be removed one by one.
 * A comparison in a range is not a group, nor is a quoted | an alternative. */
export function editableTerms(text: string): Term[] {
  const plain = text.replace(/"[^"]*"/g, "").replace(/(?:^|\s)(?:size|dm|modified|datemodified):[<>]/gi, "");
  if (/[!|<>"]/.test(plain)) return [];
  // A quoted phrase attached to an operator such as regex: belongs to it.
  if (/(?:^|\s)(?!(?:content|about|type|ext|size|dm|modified|datemodified):)[^\s"]+:"/i.test(text)) return [];
  return terms(text);
}

export function withoutTerm(query: string, term: Term): string {
  return `${query.slice(0, term.start).trimEnd()} ${query.slice(term.end).trimStart()}`.trim();
}

const SHIFTS: Record<string, number> = { "": 0, b: 0, k: 10, kb: 10, m: 20, mb: 20, g: 30, gb: 30, t: 40, tb: 40 };

/** Byte counts accepted by the native search parser, up to one pebibyte. */
export function sizeInBytes(value: string): number | null {
  const m = /^(\d+(?:\.\d+)?)([a-z]*)$/i.exec(value);
  const shift = m ? SHIFTS[m[2].toLowerCase()] : undefined;
  if (!m || shift === undefined) return null;
  const n = Math.round(Number(m[1]) * 2 ** shift);
  return n <= 2 ** 50 ? n : null;
}

function size(value: string): string {
  const n = sizeInBytes(value);
  return n === null ? value : bytes(n);
}

/** `>=a`, `<=b`, `a..b`, `a..`, `..b`, or a value alone. */
function bounds(value: string, show: (v: string) => string, min: Key, max: Key, aloneIsMin: boolean): string {
  if (value.startsWith("=")) return "= " + show(value.slice(1));
  const at = /^([<>])(=?)(.*)$/.exec(value);
  if (at) {
    const above = at[1] === ">";
    if (at[2]) return t(above ? min : max, show(at[3]));
    const strict = aloneIsMin ? (above ? "sizeMore" : "sizeLess") : (above ? "dateAfter" : "dateBefore");
    return t(strict, show(at[3]));
  }
  const range = value.split("..");
  if (range.length === 2) {
    const [a, b] = range;
    if (!a) return t(max, show(b));
    if (!b) return t(min, show(a));
    return `${show(a)} – ${show(b)}`;
  }
  return aloneIsMin ? t(min, show(value)) : show(value);
}

const RELATIVE_DATES = new Map<string, Key>([
  ["today", "groupDate0"], ["yesterday", "groupDate1"], ["thisweek", "filterThisWeek"], ["lastweek", "groupDate3"],
  ["thismonth", "filterThisMonth"], ["lastmonth", "groupDate5"], ["thisyear", "filterThisYear"], ["lastyear", "filterLastYear"],
]);

export function dateLabel(value: string): string {
  const label = RELATIVE_DATES.get(value.toLowerCase());
  return label ? t(label) : value;
}

export function sizeLabel(value: string): string {
  return value.toLowerCase() === "empty" ? t("filterEmpty") : bounds(value, size, "sizeMin", "sizeMax", true);
}

export function termLabel({ kind, value }: Term): string {
  switch (kind) {
    case "name":
      return t("chipName", value);
    case "ext":
      return t("chipExt", value.split(/[,;]/).filter(Boolean).map((x) => `.${x.replace(/^\*?\./, "")}`).join(" "));
    case "type":
      return /^(folders?|dir|폴더)$/i.test(value) ? t("chipFolders") : t("chipFiles");
    case "size":
      return t("chipSize", sizeLabel(value));
    case "modified":
      return t("chipModified", bounds(value, dateLabel, "dateFrom", "dateUntil", false));
    case "content":
      return t("chipContent", value);
    case "about":
      return t("chipAbout", value);
  }
}

/** The local date as YYYY-MM-DD. */
export function localToday(now = new Date()): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`;
}
