import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { api } from "./api";
import type { Action, PathKey } from "./api";
import type { Spot } from "./favorites";
import { t } from "./i18n";
import { activeId, attach, busy, createShortcuts, dialog, fail, held, placeFavorites, selectTab, transfer } from "./store";
import { openAt } from "./ui/Menu";
import { gulp } from "./motion";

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

/**
 * A folder, the chat, which only takes note of the files, or a place among
 * the favorites, which only takes note of the folders.
 */
type Dest = { folder: PathKey } | { favorite: Spot } | "attach" | null;

let over: { session: number; x: number; y: number; answer?: string } | null = null;
let answers = 0;
let marked: Element | null = null;
let gapShown: HTMLElement | null = null;
let resting: { on: Element; since: number } | null = null;
let timer = 0;

/** The share of a favorite's height, at its top and bottom, that puts folders next to it rather than in it. */
const GAP_SHARE = 0.25;

type FavoriteDrop = { list: HTMLElement; spot: Spot; line: number | null; into: HTMLElement | null };

const spotOf = (row: HTMLElement): Spot =>
  ({ group: row.dataset.group === undefined ? null : Number(row.dataset.group), index: Number(row.dataset.index) });

/**
 * Where among the favorites something would go at `y`, in CSS pixels: between
 * two of them, or into a group when on the middle of its name. On the middle of
 * a folder it goes nowhere, unless `between` puts it next to the folder. A
 * `group` only goes between the entries at the top.
 */
export function favoriteSpot(y: number, { between, group }: { between: boolean; group: boolean }): FavoriteDrop | null {
  const list = document.getElementById("favorites");
  if (!list) return null;
  const rows = [...list.querySelectorAll<HTMLElement>("[data-favorite]")];
  const boxes = rows.map((e) => e.getBoundingClientRect());
  const on = boxes.findIndex((b) => y >= b.top && y <= b.bottom);
  if (on >= 0) {
    const edge = Math.max(4, boxes[on].height * GAP_SHARE);
    if (y > boxes[on].top + edge && y < boxes[on].bottom - edge) {
      const row = rows[on];
      if (row.dataset.folders !== undefined && !group) {
        return { list, spot: { group: Number(row.dataset.index), index: Number(row.dataset.folders) }, line: null, into: row };
      }
      if (!between) return null;
    }
  }
  const index = boxes.filter((b) => (b.top + b.bottom) / 2 < y).length;
  const next = rows[index];
  let spot: Spot = next ? spotOf(next) : { group: null, index: Number(list.dataset.count) };
  if (group && spot.group !== null) spot = { group: null, index: spot.group + 1 };
  const line = index > 0 ? boxes[index - 1].bottom : (boxes[0]?.top ?? list.getBoundingClientRect().bottom);
  return { list, spot, line: line - list.getBoundingClientRect().top, into: null };
}

function favoriteGap(at: Element | null, y: number) {
  const list = document.getElementById("favorites");
  const nav = list?.closest("nav");
  // Folders inside a favorite take what is dropped on them.
  if (!list || !at || !nav?.contains(at) || at.closest("#favorites li ul:not(.group-items)")) return null;
  const top = document.getElementById("recent")?.getBoundingClientRect().bottom ?? -Infinity;
  const bottom = document.getElementById("drives")?.getBoundingClientRect().top ?? Infinity;
  if (y < top || y > bottom) return null;
  return favoriteSpot(y, { between: false, group: false });
}

/** What is under the pointer. Positions come in physical pixels. */
function find(x: number, y: number) {
  const at = busy.peek() || dialog.peek() ? null : document.elementFromPoint(x / devicePixelRatio, y / devicePixelRatio);
  const gap = favoriteGap(at, y / devicePixelRatio);
  if (gap) return { at, target: gap.into, gap: gap.into ? null : gap, dest: { favorite: gap.spot } as Dest };
  const target = at?.closest<HTMLElement>("[data-drop], [data-attach]") ?? null;
  const folder = target?.dataset.drop;
  const dest: Dest = folder !== undefined ? { folder } : target && "attach";
  return { at, target, gap: null, dest };
}

/** Draws a line where folders would go among the favorites. */
function showGap(gap: FavoriteDrop | null) {
  if (gapShown && gapShown !== gap?.list) gapShown.removeAttribute("data-insert");
  gapShown = gap?.list ?? null;
  if (!gap) return;
  gap.list.style.setProperty("--insert", `${gap.line}px`);
  gap.list.setAttribute("data-insert", "");
}

function mark(target: Element | null) {
  if (marked === target) return;
  marked?.removeAttribute("data-over");
  target?.setAttribute("data-over", "");
  marked = target;
}

/** Shows where a favorite being dragged would go. */
export function showFavoriteDrop(drop: FavoriteDrop | null) {
  mark(drop?.into ?? null);
  showGap(drop?.into ? null : drop);
}

function update() {
  if (!over) return;
  const { at, target, gap, dest } = find(over.x, over.y);
  mark(target);
  showGap(gap);
  const answer = JSON.stringify(dest);
  if (over.answer !== answer) {
    over.answer = answer;
    const attaches = dest === "attach" || (!!dest && "favorite" in dest);
    const folder = dest && typeof dest === "object" && "folder" in dest ? dest.folder : null;
    const labels = { copy: t("dragCopy"), move: t("dragMove"), link: t("dragLink") };
    const name = target?.dataset.dropName ?? "";
    void api.dragHover(over.session, ++answers, attaches, folder, name, labels).catch(fail);
  }

  const box = at?.closest(".rows, .sidebar nav, .this-pc");
  if (box) scrollNear(box, over.x / devicePixelRatio, over.y / devicePixelRatio);

  // Folded favorites open as soon as something is brought over their heading.
  at?.closest('#favorite-places > li > .entry:has(> .place[aria-expanded="false"])')?.querySelector<HTMLElement>(".expand")?.click();

  // Resting on a tab shows it, and resting on a closed folder opens it.
  const on =at?.closest('[data-tab]:not([aria-selected="true"]), .entry:has(> .place[aria-expanded="false"])') ?? null;
  if (!on) resting = null;
  else if (resting?.on !== on) resting = { on, since: performance.now() };
  else if (performance.now() - resting.since > 800) {
    resting = null;
    if (on instanceof HTMLElement && on.dataset.tab) selectTab(Number(on.dataset.tab));
    else on.querySelector<HTMLElement>(".expand")?.click();
  }
}

function leave() {
  clearInterval(timer);
  over = null;
  resting = null;
  mark(null);
  showGap(null);
}

async function drop(session: number, x: number, y: number) {
  const { dest, target } = find(x, y);
  const id = activeId.peek();
  leave();
  try {
    if (dest === "attach") {
      const sources = await api.dragAttach(session);
      if (sources) await attach(id, sources);
    } else if (dest && "favorite" in dest) {
      const sources = await api.dragAttach(session);
      if (sources) await placeFavorites(sources, dest.favorite);
    } else if (dest) {
      await accept(session, x, y, dest.folder, target);
    }
  } finally {
    await api.dragRelease(session);
  }
}

async function accept(session: number, x: number, y: number, dest: PathKey, target: Element | null) {
  const id = activeId.peek();
  // Contents from another program may take a while to arrive.
  busy.value = true;
  const dropped = await api.dragTake(session, dest).finally(() => (busy.value = false));
  if (!dropped) return;
  const { sources, action, ask, actions } = dropped;
  const chosen = ask ? await choose(x, y, action, actions) : action;
  // The folder takes them in, unless they are only dropped into the one already open.
  if (chosen && !target?.matches(".rows")) gulp(target);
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
