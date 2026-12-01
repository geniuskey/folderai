import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { api } from "./api";
import type { Action, PathKey } from "./api";
import { t } from "./i18n";
import { activeId, attach, busy, createShortcuts, dialog, fail, held, transfer } from "./store";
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
export function scrollNear(box: Element, x: number, y: number) {
  const { top, bottom, left, right } = box.getBoundingClientRect();
  const sideways = box.parentElement?.classList.contains("columns");
  const [at, start, end] = sideways ? [x, left, right] : [y, top, bottom];
  const past = Math.max(0, at - (end - EDGE)) - Math.max(0, start + EDGE - at);
  if (past) box[sideways ? "scrollLeft" : "scrollTop"] += Math.sign(past) * Math.min(40, 4 + Math.abs(past) / 2);
}

// ---- Dropping

/** A folder, or the chat, which only takes note of the files. */
type Dest = { folder: PathKey } | "attach" | null;

let over: { session: number; x: number; y: number; answer?: string } | null = null;
let answers = 0;
let marked: Element | null = null;
let resting: { on: Element; since: number } | null = null;
let timer = 0;

/** What is under the pointer. Positions come in physical pixels. */
function find(x: number, y: number) {
  const at = busy.peek() || dialog.peek() ? null : document.elementFromPoint(x / devicePixelRatio, y / devicePixelRatio);
  const target = at?.closest<HTMLElement>("[data-drop], [data-attach]") ?? null;
  const folder = target?.dataset.drop;
  const dest: Dest = folder !== undefined ? { folder } : target && "attach";
  return { at, target, dest };
}

function mark(target: Element | null) {
  if (marked === target) return;
  marked?.removeAttribute("data-over");
  target?.setAttribute("data-over", "");
  marked = target;
}

function update() {
  if (!over) return;
  const { at, target, dest } = find(over.x, over.y);
  mark(target);
  const answer = JSON.stringify(dest);
  if (over.answer !== answer) {
    over.answer = answer;
    const attaches = dest === "attach";
    const folder = attaches ? null : (dest?.folder ?? null);
    const labels = { copy: t("dragCopy"), move: t("dragMove"), link: t("dragLink") };
    const name = target?.dataset.dropName ?? "";
    void api.dragHover(over.session, ++answers, attaches, folder, name, labels).catch(fail);
  }

  const box = at?.closest(".rows, .sidebar nav, .this-pc");
  if (box) scrollNear(box, over.x / devicePixelRatio, over.y / devicePixelRatio);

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
  const { dest } = find(x, y);
  const id = activeId.peek();
  leave();
  try {
    if (dest === "attach") {
      const sources = await api.dragAttach(session);
      if (sources) await attach(id, sources);
    } else if (dest) {
      await accept(session, x, y, dest.folder);
    }
  } finally {
    await api.dragRelease(session);
  }
}

async function accept(session: number, x: number, y: number, dest: PathKey) {
  const id = activeId.peek();
  // Contents from another program may take a while to arrive.
  busy.value = true;
  const dropped = await api.dragTake(session, dest).finally(() => (busy.value = false));
  if (!dropped) return;
  const { sources, action, ask, actions } = dropped;
  const chosen = ask ? await choose(x, y, action, actions) : action;
  if (chosen === "link") await createShortcuts(id, sources, dest);
  else if (chosen) await transfer(id, sources, dest, chosen);
}

/** Resolves to `null` if the menu closes without a choice. */
function choose(x: number, y: number, main: Action, actions: Action[]) {
  const labels = { copy: t("copyHere"), move: t("moveHere"), link: t("linkHere") };
  return new Promise<Action | null>((resolve) => {
    const items = [
      ...actions.map((a) => ({ label: labels[a], main: a === main, run: () => resolve(a) })),
      { label: t("cancel"), line: true, run: () => resolve(null) },
    ];
    openAt(x / devicePixelRatio, y / devicePixelRatio, items, () => resolve(null));
  });
}

export async function receiveDrops() {
  await getCurrentWebviewWindow().listen<DragEvent>("drag", ({ payload: e }) => {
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
