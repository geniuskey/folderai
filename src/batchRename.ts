import type { PathKey, Row } from "./api";

export type Source = Pick<Row, "path" | "name" | "folder" | "modified" | "created"> & { id: string; uuid: string };
export type Casing = "keep" | "lower" | "upper" | "title";
export type Order = "list" | "name" | "modified" | "created";
export type Rule = {
  prefix: string;
  template: string;
  suffix: string;
  find: string;
  replace: string;
  matchCase: boolean;
  start: number;
  digits: number;
  dateFormat: string;
  casing: Casing;
  order: Order;
};
export type Problem = "empty" | "invalid" | "reserved" | "duplicate";
export type Planned = { source: Source; name: string; changed: boolean; problem: Problem | null };

export const TOKENS = ["name", "n", "date", "created", "id", "uuid"] as const;
export type Token = (typeof TOKENS)[number];

export const DEFAULT_RULE: Rule = {
  prefix: "", template: "{name}", suffix: "", find: "", replace: "", matchCase: false, start: 1, digits: 2,
  dateFormat: "YYYY-MM-DD", casing: "keep", order: "list",
};

/** Files keep their extensions; a folder's whole name is its stem. */
export function splitStem(name: string, folder: boolean): [stem: string, ext: string] {
  const dot = folder ? -1 : name.lastIndexOf(".");
  return dot > 0 ? [name.slice(0, dot), name.slice(dot)] : [name, ""];
}

/** `YYYY`, `YY`, `MM`, `DD`, `HH`, `mm` and `ss`, in local time. */
export function formatDate(ms: number | null, pattern: string): string {
  if (ms === null) return "";
  const d = new Date(ms);
  const two = (n: number) => String(n).padStart(2, "0");
  const parts: Record<string, string> = {
    YYYY: String(d.getFullYear()), YY: two(d.getFullYear() % 100), MM: two(d.getMonth() + 1), DD: two(d.getDate()),
    HH: two(d.getHours()), mm: two(d.getMinutes()), ss: two(d.getSeconds()),
  };
  return pattern.replace(/YYYY|YY|MM|DD|HH|mm|ss/g, (key) => parts[key]);
}

/** Short ids, different for every item of one batch. */
export function withIds(rows: Omit<Source, "id" | "uuid">[]): Source[] {
  const used = new Set<string>();
  return rows.map((row) => {
    let uuid = crypto.randomUUID();
    while (used.has(uuid.slice(0, 8))) uuid = crypto.randomUUID();
    used.add(uuid.slice(0, 8));
    return { ...row, id: uuid.slice(0, 8), uuid };
  });
}

function ordered(sources: Source[], order: Order): Source[] {
  if (order === "list") return sources;
  const by = (s: Source) => (order === "name" ? 0 : s[order] ?? Number.MAX_SAFE_INTEGER);
  return [...sources].sort((a, b) =>
    order === "name" ? a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" }) : by(a) - by(b));
}

function escape(text: string) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function cased(text: string, casing: Casing): string {
  if (casing === "lower") return text.toLocaleLowerCase();
  if (casing === "upper") return text.toLocaleUpperCase();
  if (casing === "title") return text.toLocaleLowerCase().replace(/(^|[\s_\-.(\[])(\p{L})/gu, (_, gap, c: string) => gap + c.toLocaleUpperCase());
  return text;
}

export function newName(source: Source, index: number, rule: Rule): string {
  const [rawStem, ext] = splitStem(source.name, source.folder);
  const stem = rule.find ? rawStem.replace(new RegExp(escape(rule.find), rule.matchCase ? "g" : "gi"), () => rule.replace) : rawStem;
  const values: Record<Token, () => string> = {
    name: () => stem,
    n: () => String(rule.start + index).padStart(rule.digits, "0"),
    date: () => formatDate(source.modified, rule.dateFormat),
    created: () => formatDate(source.created, rule.dateFormat),
    id: () => source.id,
    uuid: () => source.uuid,
  };
  const made = (rule.prefix + rule.template + rule.suffix).replace(/\{(name|n|date|created|id|uuid)\}/g, (_, token: Token) => values[token]());
  return cased(made, rule.casing).trim() + ext;
}

const INVALID = /[<>:"/\\|?*\u0000-\u001f]|[. ]$/;
const RESERVED = /^(con|prn|aux|nul|com[0-9¹²³]|lpt[0-9¹²³])(\..*)?$/i;

export function nameProblem(name: string): Problem | null {
  if (!name.trim() || name === "." || name === "..") return "empty";
  if (INVALID.test(name) || name.length > 255) return "invalid";
  if (RESERVED.test(name)) return "reserved";
  return null;
}

const parentOf = (path: PathKey) => path.slice(0, Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/")) + 1).toLowerCase();

/** In numbering order. A name typed for one item takes the place of the rule's. */
export function plan(sources: Source[], rule: Rule, typed: ReadonlyMap<PathKey, string>): Planned[] {
  const list = ordered(sources, rule.order).map((source, index): Planned => {
    const name = typed.get(source.path) ?? newName(source, index, rule);
    return { source, name, changed: name !== source.name, problem: nameProblem(name) };
  });
  const seen = new Map<string, number>();
  for (const item of list) {
    const key = parentOf(item.source.path) + item.name.toLowerCase();
    seen.set(key, (seen.get(key) ?? 0) + 1);
  }
  for (const item of list) {
    if (!item.problem && seen.get(parentOf(item.source.path) + item.name.toLowerCase())! > 1) item.problem = "duplicate";
  }
  return list;
}
