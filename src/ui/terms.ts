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

export function withoutTerm(query: string, term: Term): string {
  return `${query.slice(0, term.start).trimEnd()} ${query.slice(term.end).trimStart()}`.trim();
}

const SHIFTS: Record<string, number> = { "": 0, b: 0, k: 10, kb: 10, m: 20, mb: 20, g: 30, gb: 30, t: 40, tb: 40 };

function size(value: string): string {
  const m = /^(\d+(?:\.\d+)?)([a-z]*)$/i.exec(value);
  const shift = m ? SHIFTS[m[2].toLowerCase()] : undefined;
  return m && shift !== undefined ? bytes(Math.round(Number(m[1]) * 2 ** shift)) : value;
}

/** `>=a`, `<=b`, `a..b`, `a..`, `..b`, or a value alone. */
function bounds(value: string, show: (v: string) => string, min: Key, max: Key, aloneIsMin: boolean): string {
  const at = /^([<>])=?(.*)$/.exec(value);
  if (at) return t(at[1] === ">" ? min : max, show(at[2]));
  const range = value.split("..");
  if (range.length === 2) {
    const [a, b] = range;
    if (!a) return t(max, show(b));
    if (!b) return t(min, show(a));
    return `${show(a)} – ${show(b)}`;
  }
  return aloneIsMin ? t(min, show(value)) : show(value);
}

export function termLabel({ kind, value }: Term): string {
  switch (kind) {
    case "name":
      return t("chipName", value);
    case "ext":
      return t("chipExt", value.split(",").filter(Boolean).map((x) => `.${x.replace(/^\*?\./, "")}`).join(" "));
    case "type":
      return /^(folders?|dir|폴더)$/i.test(value) ? t("chipFolders") : t("chipFiles");
    case "size":
      return t("chipSize", bounds(value, size, "sizeMin", "sizeMax", true));
    case "modified":
      return t("chipModified", bounds(value, (v) => v, "dateFrom", "dateUntil", false));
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
