import type { Group, GroupBy } from "../api";
import { t } from "../i18n";
import type { Band } from "./band";

/** Where a run of items starts along the list, below its header. */
export type Run = { start: number; count: number; top: number };

/**
 * Positions in a list whose items sit in lines of `perLine`, each `line` long.
 * Every group starts on a new line, below a header `header` long. Without
 * groups there is a single run, and no header.
 */
export type Lines = { perLine: number; line: number; header: number; runs: Run[]; extent: number; total: number };

export function linesOf(
  groups: readonly Pick<Group, "start" | "count">[], total: number, perLine: number, line: number, header: number,
): Lines {
  const grouped = groups.length > 0;
  const head = grouped ? header : 0;
  let top = 0;
  const runs = (grouped ? groups : [{ start: 0, count: total }]).map(({ start, count }) => {
    const run = { start, count, top: top + head };
    top += head + Math.ceil(count / perLine) * line;
    return run;
  });
  return { perLine, line, header: head, runs, extent: top, total };
}

const lineCount = (lines: Lines, run: Run) => Math.ceil(run.count / lines.perLine);

/** The run that holds item `i`. */
export function runOf(lines: Lines, i: number): number {
  const { runs } = lines;
  let low = 0;
  let high = runs.length - 1;
  while (low < high) {
    const mid = (low + high + 1) >> 1;
    if (runs[mid].start <= i) low = mid;
    else high = mid - 1;
  }
  return low;
}

/** How far along the list item `i` starts, and its place in its line. `first` is its run's first line. */
export function placeOf(lines: Lines, i: number): { at: number; column: number; first: boolean } {
  const run = lines.runs[runOf(lines, i)];
  const offset = Math.max(0, i - run.start);
  const line = Math.floor(offset / lines.perLine);
  return { at: run.top + line * lines.line, column: offset % lines.perLine, first: line === 0 };
}

/**
 * The sides on which a selected item touches another one, so that they are
 * drawn as one area. With `down`, lines are columns.
 */
export function joinsOf(lines: Lines, i: number, down: boolean, selected: ReadonlySet<number>): string {
  const { perLine } = lines;
  const run = lines.runs[runOf(lines, i)];
  const offset = i - run.start;
  const column = offset % perLine;
  const [before, after, back, on] = down ? ["up", "down", "left", "right"] : ["left", "right", "up", "down"];
  return [
    column > 0 && selected.has(i - 1) && before,
    column < perLine - 1 && offset + 1 < run.count && selected.has(i + 1) && after,
    offset >= perLine && selected.has(i - perLine) && back,
    offset + perLine < run.count && selected.has(i + perLine) && on,
  ].filter(Boolean).join(" ");
}

/** The items whose lines reach into `[from, to)`, as `[first, end)`. */
export function itemsIn(lines: Lines, from: number, to: number): [number, number] {
  let first = Infinity;
  let end = 0;
  for (const run of lines.runs) {
    const count = lineCount(lines, run);
    if (run.top + count * lines.line <= from || run.top >= to) continue;
    const a = Math.max(0, Math.floor((from - run.top) / lines.line));
    const b = Math.min(count, Math.ceil((to - run.top) / lines.line));
    first = Math.min(first, run.start + a * lines.perLine);
    end = Math.max(end, Math.min(run.start + run.count, run.start + b * lines.perLine));
  }
  return first < end ? [first, end] : [0, 0];
}

/** The runs whose headers reach into `[from, to)`. */
export function headersIn(lines: Lines, from: number, to: number): number[] {
  if (!lines.header) return [];
  const found: number[] = [];
  lines.runs.forEach((run, k) => {
    if (run.top > from && run.top - lines.header < to) found.push(k);
  });
  return found;
}

/** The items that a selection rectangle touches, for items `width` wide. */
export function touchedIn(lines: Lines, band: Band, width: number): number[] {
  const top = Math.min(band.y, band.toY);
  const bottom = Math.max(band.y, band.toY);
  const c0 = Math.max(0, Math.floor(Math.min(band.x, band.toX) / width));
  const c1 = Math.min(lines.perLine - 1, Math.floor(Math.max(band.x, band.toX) / width));
  const found: number[] = [];
  for (const run of lines.runs) {
    const count = lineCount(lines, run);
    if (bottom < run.top || top >= run.top + count * lines.line) continue;
    const l0 = Math.max(0, Math.floor((top - run.top) / lines.line));
    const l1 = Math.min(count - 1, Math.floor((bottom - run.top) / lines.line));
    for (let l = l0; l <= l1; l++) {
      for (let c = c0; c <= c1; c++) {
        const i = l * lines.perLine + c;
        if (i < run.count) found.push(run.start + i);
      }
    }
  }
  return found;
}

/**
 * The item `n` lines after `i` (before it if `n` is negative), in the same
 * place in its line or the last one there is. Groups follow one another, as
 * in Explorer. With `ends`, a move that runs out goes to the first or last item.
 */
export function stepLines(lines: Lines, i: number, n: number, ends = false): number {
  if (lines.total === 0) return 0;
  let k = runOf(lines, i);
  let run = lines.runs[k];
  const offset = i - run.start;
  let line = Math.floor(offset / lines.perLine);
  const column = offset % lines.perLine;
  let left = n;
  while (left !== 0) {
    if (left > 0) {
      if (line + 1 < lineCount(lines, run)) line++;
      else if (k + 1 < lines.runs.length) [k, run, line] = [k + 1, lines.runs[k + 1], 0];
      else break;
      left--;
    } else {
      if (line > 0) line--;
      else if (k > 0) [k, run, line] = [k - 1, lines.runs[k - 1], lineCount(lines, lines.runs[k - 1]) - 1];
      else break;
      left++;
    }
  }
  if (left !== 0 && ends) return n > 0 ? lines.total - 1 : 0;
  return Math.min(run.start + run.count - 1, run.start + line * lines.perLine + column);
}

/**
 * Where Explorer's date groups start, in local time and newest first: today,
 * yesterday, this week, last week, this month, last month and this year.
 * The week starts on the day that the system's language starts it on.
 */
export function dateGroupStarts(now = new Date(), firstDay = weekStart()): number[] {
  const [y, m, d] = [now.getFullYear(), now.getMonth(), now.getDate()];
  const back = (new Date(y, m, d).getDay() - firstDay + 7) % 7;
  return [
    new Date(y, m, d), new Date(y, m, d - 1), new Date(y, m, d - back), new Date(y, m, d - back - 7),
    new Date(y, m, 1), new Date(y, m - 1, 1), new Date(y, 0, 1),
  ].map((date) => date.getTime());
}

type WeekInfo = { firstDay: number };

/** 0 is Sunday. */
function weekStart(): number {
  try {
    const locale = new Intl.Locale(navigator.language) as Intl.Locale & { getWeekInfo?: () => WeekInfo; weekInfo?: WeekInfo };
    const info = locale.getWeekInfo?.() ?? locale.weekInfo;
    return info ? info.firstDay % 7 : 0;
  } catch {
    return 0;
  }
}

const NAMES: Record<string, string> = { "0-9": "0 – 9", "a-h": "A – H", "i-p": "I – P", "q-z": "Q – Z" };

/** A group's heading, as Explorer words it. */
export function groupLabel(by: GroupBy, { key, label }: Pick<Group, "key" | "label">): string {
  switch (by) {
    case "name":
      return NAMES[key] ?? t(key === "hangul" ? "groupHangul" : "groupOther");
    case "modified":
    case "created":
      return /^d[0-7]$/.test(key) ? t(`groupDate${key.slice(1) as "0"}`) : t("groupUnknown");
    case "type":
      if (key === "folder") return t("fileFolder");
      if (key === "none") return t("file");
      return label ?? t("fileType", key.slice(1).toUpperCase());
    case "size":
      return key === "folder" ? t("groupFolders") : t(`groupSize_${key as "empty"}`);
  }
}
