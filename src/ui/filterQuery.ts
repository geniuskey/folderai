import { editableTerms, sizeInBytes, withoutTerm } from "./terms";

/** Values shared by the picker and the query parser in the core. */
export const DATES = ["today", "yesterday", "thisweek", "lastweek", "thismonth", "lastmonth", "thisyear", "lastyear"];
export const SIZES = ["empty", "<1mb", ">=1mb", ">=10mb", ">=100mb", ">=1gb"];

export type Interval = { min: string; max: string };
export type Filters = {
  query: string;
  type: string;
  ext: string;
  modified: string | Interval;
  size: string | Interval;
  content: string;
};

export const emptyFilters = (query = ""): Filters => ({ query, type: "", ext: "", modified: "", size: "", content: "" });

const compact = (v: string) => v.trim().toLowerCase().replace(/(\d)\s+([a-z]+)$/, "$1$2");
function day(value: string): number | null {
  if (!/^\d{4}-\d\d-\d\d$/.test(value) || value.startsWith("0000")) return null;
  const ms = Date.parse(value);
  return Number.isFinite(ms) && new Date(ms).toISOString().startsWith(value) ? ms : null;
}

/** Empty ends are open bounds. Both dates and sizes include the end values. */
export function validRange(field: "modified" | "size", value: string | Interval): boolean {
  if (typeof value === "string") return true;
  const parse = field === "modified" ? day : sizeInBytes;
  const lo = compact(value.min);
  const hi = compact(value.max);
  const a = lo ? parse(lo) : -Infinity;
  const b = hi ? parse(hi) : Infinity;
  return !!(lo || hi) && a !== null && b !== null && a <= b;
}

function criterion(value: string | Interval): string {
  return typeof value === "string" ? value : compact(value.min) + ".." + compact(value.max);
}

/** As in the core, an extension is at most 16 letters, digits, underscores or hyphens. */
export function extensions(value: string): string | null {
  if (!value.trim()) return "";
  const parts = value.trim().split(/[,;\s]+/).filter(Boolean).map((x) => x.replace(/^\*?\./, "").toLowerCase());
  if (!parts.length || parts.some((x) => !/^[\p{L}\p{N}_-]{1,16}$/u.test(x))) return null;
  return [...new Set(parts)].join(",");
}

/** Extract only fields the controls can represent. Preserve advanced expressions,
 * including alternatives, grouped terms and negations, as editable search text. */
export function readFilters(input: string): Filters {
  const text = input.trim();
  const draft = emptyFilters(text);
  const fields = editableTerms(text);
  const counts = new Map<string, number>();
  for (const { kind } of fields) counts.set(kind, (counts.get(kind) ?? 0) + 1);
  for (const term of fields.toReversed()) {
    const { kind, value } = term;
    if (kind === "name" || kind === "about" || !value.trim()) continue;
    if (counts.get(kind) !== 1) continue;
    const lower = value.toLowerCase();
    if (kind === "type" && lower !== "file" && lower !== "folder") continue;
    if (kind === "modified" || kind === "size") {
      if ((kind === "modified" ? DATES : SIZES).includes(lower)) {
        draft[kind] = lower;
      } else {
        const [min, max, extra] = lower.split("..");
        if (max === undefined || extra !== undefined || !validRange(kind, { min, max })) continue;
        draft[kind] = { min, max };
      }
      draft.query = withoutTerm(draft.query, term);
      continue;
    }
    if (kind === "ext" && (extensions(value) === null || /\s/.test(value))) continue;
    draft[kind] = kind === "content" ? value : lower;
    draft.query = withoutTerm(draft.query, term);
  }
  // Do not hide or discard existing file criteria when a user-supplied
  // expression already asks for folders too.
  if (draft.type === "folder" && (draft.content || draft.ext || draft.size)) return emptyFilters(text);
  return draft;
}

/** A content phrase is literal even when it contains query operators. */
export function filterQuery(draft: Filters): string {
  const { type, modified, size, content } = draft;
  const files = type !== "folder";
  const ext = extensions(draft.ext);
  const phrase = content.trim();
  return [
    draft.query.trim(),
    type && "type:" + type,
    files && ext && "ext:" + ext,
    modified && "modified:" + criterion(modified),
    files && size && "size:" + criterion(size),
    files && phrase && 'content:"' + phrase + '"',
  ].filter(Boolean).join(" ");
}
