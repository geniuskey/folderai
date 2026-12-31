import type { AiSettings, PathKey, Settings } from "./api";

type Fields = Record<string, unknown>;

const isFields = (x: unknown): x is Fields => typeof x === "object" && x !== null && !Array.isArray(x);

function merge(opened: Fields, draft: Fields, now: Fields): Fields {
  const merged: Fields = { ...now };
  for (const key of new Set([...Object.keys(opened), ...Object.keys(draft)])) {
    const [was, is, other] = [opened[key], draft[key], now[key]];
    if (JSON.stringify(was) === JSON.stringify(is)) continue;
    if (!(key in draft)) delete merged[key];
    else merged[key] = isFields(was) && isFields(is) && isFields(other) ? merge(was, is, other) : is;
  }
  return merged;
}

/**
 * The settings as they are `now`, with what the user changed from `opened` to
 * `draft`. The rest of the window stays in use while the settings are open, and
 * what was changed there, or in another window, must not be put back.
 */
export const mergeSettings = (opened: Settings, draft: Settings, now: Settings) =>
  merge(opened as unknown as Fields, draft as unknown as Fields, now as unknown as Fields) as unknown as Settings;

/** Keep the spelling of the first path, including the separator of a drive root. */
export function folderLines(lines: PathKey[], windows: boolean): PathKey[] {
  const seen = new Set<string>();
  const result: PathKey[] = [];
  for (let line of lines) {
    line = line.trim();
    // Explorer's "Copy as path" includes quotation marks.
    if (windows && /^".*"$/.test(line)) line = line.slice(1, -1);
    if (!line) continue;
    const key = windows
      ? line.replaceAll("/", "\\").replace(/\\+$/, "\\").replace(/([^:])\\$/, "$1").toLowerCase()
      : line.replace(/\/+$/, "") || "/";
    if (seen.has(key)) continue;
    seen.add(key);
    result.push(line);
  }
  return result;
}

/** Opaque keys are already encoded by the native file picker. */
export function fullPath(path: PathKey, windows: boolean): boolean {
  if (path.startsWith("\0")) return true;
  return windows ? /^(?:[A-Za-z]:[/\\]|[/\\]{2}[^/\\]+[/\\][^/\\]+)/.test(path) : path.startsWith("/");
}

/** While entering a new server or editing credentials, send headers only on explicit refresh. */
export const autoLoadModels = (draft: AiSettings, saved: AiSettings) =>
  !draft.headers.trim() || (draft.endpoint.trim() === saved.endpoint.trim() && draft.headers === saved.headers);

/** An update uses the settings on disk, never the fields still being edited. */
export function readingMatches(draft: Settings, saved: Settings, mode: "semantic" | "fullText", windows: boolean) {
  const options = (s: Settings) => [
    s.showHidden, s.showSystem, s.indexSkipDrives, s.indexExclude.map((x) => x.trim()).filter(Boolean),
    ...(mode === "semantic"
      ? [s.ai.enabled, s.ai.semantic, s.ai.embeddingModel, s.ai.endpoint, s.ai.headers, folderLines(s.ai.semanticFolders, windows)]
      : [s.fullText, s.fullTextSeen, folderLines(s.fullTextFolders, windows)]),
  ];
  return JSON.stringify(options(draft)) === JSON.stringify(options(saved));
}
