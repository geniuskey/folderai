import { batch, effect } from "@preact/signals";
import { layout, setLayout } from "./layout";
import { activeId, duplicateTab, getTab, panes, tabs } from "./store";

type Panes = readonly [number, number];

const KEY = "split";

/**
 * Keeps both panes on open tabs, with the active tab in one of them. A tab
 * chosen elsewhere replaces the pane that was active, on `side`. A pane whose
 * tab has closed takes the next tab, or else the split ends.
 */
export function fitPanes(now: Panes, side: 0 | 1, active: number, open: readonly number[]): Panes | null {
  if (!open.includes(active)) return now;
  const next: [number, number] = [now[0], now[1]];
  const at = next.indexOf(active);
  const mine = at < 0 ? side : at;
  next[mine] = active;
  const other = 1 - mine;
  if (next[other] === active || !open.includes(next[other])) {
    const i = open.indexOf(active);
    const spare = [open[i + 1], open[i - 1], ...open].find((id) => id !== undefined && id !== active);
    if (spare === undefined) return null;
    next[other] = spare;
  }
  return next[0] === now[0] && next[1] === now[1] ? now : next;
}

let side: 0 | 1 = 0;
/** Whether the other tab is in the folder pane, as last followed. */
let aside = false;
/** The other pane from the last split, which is shown again if it is still open. */
let partner: number | null = null;

let written = "";

function save() {
  const now = panes.peek();
  const index = now ? tabs.peek().findIndex((x) => x.id === now[1 - side]) : -1;
  const text = JSON.stringify(now ? { partner: index } : null);
  if (text === written) return;
  written = text;
  try {
    localStorage.setItem(KEY, text);
  } catch {
    // It just starts without a split next time.
  }
}

function saved(): { partner: number } | null {
  try {
    return JSON.parse(localStorage.getItem(KEY) ?? "null");
  } catch {
    return null;
  }
}

export async function openSplit(with_: number | null = partner) {
  const id = activeId.peek();
  const tab = getTab(id);
  if (!tab || panes.peek()) return;
  if (with_ !== null && with_ !== id && getTab(with_)) {
    side = 0;
    panes.value = [id, with_];
    return save();
  }
  // The same folder, with its own history from here on.
  const loading = duplicateTab(id);
  const added = activeId.peek();
  if (added === id) return;
  batch(() => {
    side = 0;
    panes.value = [id, added];
    activeId.value = id;
  });
  save();
  await loading;
}

export function closeSplit() {
  const now = panes.peek();
  if (!now) return;
  partner = now[1 - side];
  panes.value = null;
  if (layout.peek().explorerPane) setLayout({ explorerPane: false });
  save();
}

/** From the folder pane, the other tab moves beside the first. */
export function toggleSplit() {
  if (panes.peek() && layout.peek().explorerPane) {
    aside = false;
    return setLayout({ explorerPane: false });
  }
  return panes.peek() ? closeSplit() : openSplit();
}

export function switchPane() {
  const now = panes.peek();
  if (!now) return;
  activeId.value = now[1 - side];
  requestAnimationFrame(() => document.getElementById("list")?.focus());
}

/** Makes a pane the active one when it is clicked or focused. */
export function focusPane(id: number) {
  if (activeId.peek() !== id && panes.peek()?.includes(id)) activeId.value = id;
}

/** Restores a split from last time, and keeps the panes on open tabs. */
export function followSplit() {
  const last = saved();
  if (last) {
    const other = tabs.peek()[last.partner];
    void openSplit(other && other.id !== activeId.peek() ? other.id : null);
  }
  // The folder pane is the split's other tab in another place: it opens and closes the split.
  aside = layout.peek().explorerPane;
  const placed = effect(() => {
    const now = layout.value.explorerPane;
    if (now === aside) return;
    aside = now;
    if (now) void openSplit();
    else closeSplit();
  });
  if (aside && !panes.peek()) void openSplit();
  const fitted = effect(() => {
    const now = panes.value;
    if (!now) return;
    const next = fitPanes(now, side, activeId.value, tabs.value.map((x) => x.id));
    if (next === null) return closeSplit();
    side = next.indexOf(activeId.peek()) === 1 ? 1 : 0;
    if (next !== now) panes.value = next;
    save();
  });
  return () => {
    placed();
    fitted();
  };
}
