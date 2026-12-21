import type { Settings } from "./api";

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
