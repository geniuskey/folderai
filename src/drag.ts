import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import type { Action, PathKey } from "./api";
import { t } from "./i18n";
import { activeId, busy, createShortcuts, dialog, fail, held, transfer } from "./store";
import { openAt } from "./ui/Menu";

type DragEvent =
  | { type: "over" | "drop"; session: number; x: number; y: number }
  | { type: "leave"; session: number };

const THRESHOLD = 4;
const EDGE = 28;
const TICK = 50;

/**
 * Follows the mouse until its button is released. `drag` runs once the mouse
 * has moved far enough; returning false from it stops following.
 */
export function follow(
  e: MouseEvent,
  on: { drag: () => boolean; move?: (e: MouseEvent) => void; end: (dragged: boolean) => void },
) {
  let dragged = false;
  const stop = () => {
    window.removeEventListener("mousemove", move, true);
    window.removeEventListener("mouseup", end, true);
    window.removeEventListener("blur", end);
  };
  const end = () => {
    stop();
    on.end(dragged);
  };
  const move = (now: MouseEvent) => {
    // The release can be missed, for example when another window takes over.
    if (now.buttons === 0) return end();
    if (!dragged) {
      if (Math.max(Math.abs(now.clientX - e.clientX), Math.abs(now.clientY - e.clientY)) < THRESHOLD) return;
      dragged = true;
      if (!on.drag()) return stop();
    }
    on.move?.(now);
  };
  window.addEventListener("mousemove", move, true);
  window.addEventListener("mouseup", end, true);
  window.addEventListener("blur", end);
}

/** Hands files to Windows, which drags them until the button is released. */
export async function dragFiles(paths: PathKey[] | Promise<PathKey[]>) {
  if (held.peek()) return;
  held.value = true;
  try {
    const files = await paths;
    if (files.length) await api.dragStart(files);
  } catch (e) {
    fail(e);
  } finally {
    held.value = false;
  }
}

/** Scrolls while the mouse is near the edge, faster the closer it gets. */
export function scrollNear(box: Element, y: number) {
  const { top, bottom } = box.getBoundingClientRect();
  const past = Math.max(0, y - (bottom - EDGE)) - Math.max(0, top + EDGE - y);
  if (past) box.scrollTop += Math.sign(past) * Math.min(40, 4 + Math.abs(past) / 2);
}

// ---- Dropping

let over: { session: number; x: number; y: number; answer?: PathKey | null } | null = null;
let answers = 0;
let marked: Element | null = null;
let resting: { on: Element; since: number } | null = null;
let timer = 0;

/** What is under the pointer. Positions come in physical pixels. */
function find(x: number, y: number) {
  const at = busy.peek() || dialog.peek() ? null : document.elementFromPoint(x / devicePixelRatio, y / devicePixelRatio);
  return { at, target: at?.closest<HTMLElement>("[data-drop]") ?? null };
}

function mark(target: Element | null) {
  if (marked === target) return;
  marked?.removeAttribute("data-over");
  target?.setAttribute("data-over", "");
  marked = target;
}

function update() {
  if (!over) return;
  const { at, target } = find(over.x, over.y);
  mark(target);
  const folder = target?.dataset.drop ?? null;
  if (over.answer !== folder) {
    over.answer = folder;
    const labels = { copy: t("dragCopy"), move: t("dragMove"), link: t("dragLink") };
    void api.dragHover(over.session, ++answers, folder, target?.dataset.dropName ?? "", labels).catch(fail);
  }

  const box = at?.closest(".rows, .sidebar nav, .this-pc");
  if (box) scrollNear(box, over.y / devicePixelRatio);

  // Resting on a tab shows it, and resting on a closed folder opens it.
  const on = at?.closest('[data-tab]:not([aria-selected="true"]), .entry:has(> .place[aria-expanded="false"])') ?? null;
  if (!on) resting = null;
  else if (resting?.on !== on) resting = { on, since: performance.now() };
  else if (performance.now() - resting.since > 800) {
    resting = null;
    if (on instanceof HTMLElement && on.dataset.tab) activeId.value = Number(on.dataset.tab);
    else on.querySelector<HTMLElement>(".expand")?.click();
  }
}

function leave() {
  clearInterval(timer);
  over = null;
  resting = null;
  mark(null);
}

async function drop(session: number, x: number, y: number) {
  const dest = find(x, y).target?.dataset.drop;
  leave();
  if (dest === undefined) return;
  const id = activeId.peek();
  const dropped = await api.dragTake(session, dest);
  if (!dropped) return;
  const { sources, action, ask, actions } = dropped;
  const run = (chosen: Action) =>
    chosen === "link" ? createShortcuts(id, sources, dest) : transfer(id, sources, dest, chosen);
  if (!ask) return run(action);
  const labels = { copy: t("copyHere"), move: t("moveHere"), link: t("linkHere") };
  openAt(x / devicePixelRatio, y / devicePixelRatio, [
    ...actions.map((a) => ({ label: labels[a], main: a === action, run: () => run(a) })),
    { label: t("cancel"), line: true, run: () => {} },
  ]);
}

export async function receiveDrops() {
  await listen<DragEvent>("drag", ({ payload: e }) => {
    if (e.type === "leave") return leave();
    if (e.type === "drop") return void drop(e.session, e.x, e.y).catch(fail);
    if (over?.session !== e.session) {
      leave();
      over = { session: e.session, x: e.x, y: e.y };
      // What is under a resting pointer can change too.
      timer = window.setInterval(update, TICK);
    }
    over!.x = e.x;
    over!.y = e.y;
    update();
  });
}
