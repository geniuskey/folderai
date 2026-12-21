import { computed, effect, signal } from "@preact/signals";
import { useLayoutEffect, useRef, useState } from "preact/hooks";
import type { PathKey } from "./api";
import { settings } from "./store";
import { arcPath, edgeOf } from "./ui/sunburst";
import { HEADER } from "./ui/treemap";

// ---- Whether to move at all

const reduce = typeof matchMedia === "function" ? matchMedia("(prefers-reduced-motion: reduce)") : null;
const systemReduces = signal(reduce?.matches ?? false);
reduce?.addEventListener("change", () => (systemReduces.value = reduce.matches));

/** The setting, or with "system" what the system asks for. */
export const moving = computed(() => {
  const asked = settings.value?.motion ?? "system";
  return asked === "on" || (asked === "system" && !systemReduces.value);
});

// The style sheet stops its own transitions and animations by this.
if (typeof document !== "undefined") effect(() => void (document.documentElement.dataset.motion = moving.value ? "on" : "off"));

/** Whether to animate now: not while the window is hidden, when nothing would be seen. */
export const animates = () => moving.peek() && typeof document !== "undefined" && document.visibilityState === "visible";

// ---- Small pieces

type Box = { left: number; top: number; width: number; height: number };
const center = (b: Box) => ({ x: b.left + b.width / 2, y: b.top + b.height / 2 });
const seen = (b: Box) => b.width > 0 && b.height > 0;
const easeInOut = (t: number) => (t < 0.5 ? 4 * t ** 3 : 1 - (-2 * t + 2) ** 3 / 2);
/** Something that springs a little past where it goes. */
const SPRING = "cubic-bezier(0.34, 1.45, 0.64, 1)";
const SETTLE = "cubic-bezier(0.2, 0, 0, 1)";

/** A layer over the window that nothing can be clicked through to, gone when its animations end. */
function layer(className: string, at: Box): HTMLElement {
  const el = document.createElement("div");
  el.className = `ghost ${className}`;
  el.setAttribute("aria-hidden", "true");
  Object.assign(el.style, { left: `${at.left}px`, top: `${at.top}px`, width: `${at.width}px`, height: `${at.height}px` });
  document.body.append(el);
  return el;
}

/** What a copy needs to look like its original, once it no longer has the original's classes. */
const LOOKS = [
  "display", "flexDirection", "alignItems", "justifyContent", "gap", "boxSizing", "width", "height", "padding", "fontSize", "fontWeight",
  "color", "backgroundColor", "border", "borderRadius", "boxShadow", "whiteSpace", "overflow", "textOverflow",
] as const;

function copyLook(from: Element, to: HTMLElement | SVGElement) {
  const look = getComputedStyle(from);
  for (const name of LOOKS) to.style[name] = look[name];
}

/**
 * A copy of an element that looks the same but is nothing that the page, or
 * a test, would look for: without its classes, ids, roles or data. Drawings
 * keep theirs, as they only color them.
 */
function lookalike(el: Element): HTMLElement {
  const copy = el.cloneNode(true) as HTMLElement;
  const [from, to] = [[el, ...el.querySelectorAll("*")], [copy, ...copy.querySelectorAll("*")]];
  from.forEach((original, i) => {
    const twin = to[i] as HTMLElement;
    if (original instanceof SVGElement && !(original instanceof SVGSVGElement)) return;
    copyLook(original, twin);
    for (const { name } of [...twin.attributes]) {
      if (name === "class" || name === "id" || name === "role" || name === "title" || name.startsWith("data-") || name.startsWith("aria-")) {
        if (!(twin instanceof SVGSVGElement && name === "class")) twin.removeAttribute(name);
      }
    }
  });
  copy.style.transform = "";
  copy.style.margin = "0";
  return copy;
}

const removeAfter = (el: Element, ...anims: (Animation | null | undefined)[]) =>
  void Promise.allSettled(anims.map((a) => a?.finished)).then(() => el.remove());

/** The icon of a row of the file list, or of anything that shows one. */
export const iconIn = (el: Element | null | undefined): Element | null =>
  el?.querySelector(".file-icon, .thumb, img") ?? null;

/** The row the list's keyboard is on. */
export function cursorRow(list: Element | null | undefined): HTMLElement | null {
  const id = list?.getAttribute("aria-activedescendant");
  return id ? document.getElementById(id) : null;
}

// ---- Where a folder went

export type Way = "in" | "out" | "aside";

const SEPARATORS = ["/", "\\"];
/** Whether `path` is inside `folder`, however deep. This PC holds every drive. */
function inside(path: PathKey, folder: PathKey): boolean {
  if (folder === "") return path !== "";
  if (path.length <= folder.length || !path.startsWith(folder)) return false;
  return SEPARATORS.includes(folder.at(-1)!) || SEPARATORS.includes(path[folder.length]);
}

/** Going from one folder to another: down into it, up out of it, or to somewhere else. */
export const wayBetween = (from: PathKey, to: PathKey): Way => (inside(to, from) ? "in" : inside(from, to) ? "out" : "aside");

// ---- Going into a folder, and back out

/** A folder just come back out of shuts its front. */
export function shutFolder(icon: Element | null) {
  const front = icon?.querySelector(".folder-art .front");
  if (!animates() || !front) return;
  front.animate([{ transform: "skewX(-16deg) scaleY(0.45)" }, { transform: "none" }], { duration: 260, delay: 60, easing: SPRING, fill: "backwards" });
}

/** The items of a folder just shown fade in, without moving or growing. */
export function showFolder(list: HTMLElement): Animation | null {
  if (!animates() || !seen(list.getBoundingClientRect())) return null;
  return list.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 160, easing: "ease-out" });
}

// ---- An item flying over to the preview

/**
 * A copy of the row's icon and name lifts off it and flies in an arc to the
 * pane, which pops open where it lands.
 */
export function flyTo(pane: HTMLElement, row: HTMLElement | null) {
  if (!animates()) return;
  const to = pane.getBoundingClientRect();
  if (!seen(to)) return;
  const land = { x: to.left + to.width / 2, y: to.top + Math.min(to.height / 2, 200) };
  const name = row?.querySelector(".cell.name") ?? null;
  const from = name?.getBoundingClientRect();
  const flies = !!from && seen(from) && from.left < to.left;
  const arrive = flies ? 300 : 0;

  pane.style.transformOrigin = `${land.x - to.left}px ${land.y - to.top}px`;
  const pop = pane.animate(
    [{ opacity: 0, transform: "scale(0.9)" }, { opacity: 1, transform: "none" }],
    { duration: 300, delay: arrive, easing: SPRING, fill: "backwards" },
  );
  void pop.finished.then(() => (pane.style.transformOrigin = ""), () => {});
  burst(land, arrive);
  if (!flies) return;

  const ghost = layer("fly-ghost", { left: from.left, top: from.top, width: 0, height: from.height });
  const icon = iconIn(name);
  if (icon) ghost.append(icon.cloneNode(true));
  const label = document.createElement("span");
  label.textContent = name!.querySelector(".text")?.textContent ?? "";
  ghost.append(label);
  ghost.style.width = "";
  // From where it is to where it lands, the arc's peak above both.
  const card = ghost.getBoundingClientRect();
  const start = { x: card.left + card.width / 2, y: card.top + card.height / 2 };
  const peak = { x: (start.x + land.x) / 2, y: Math.min(start.y, land.y) - 70 };
  const steps = 14;
  const frames: Keyframe[] = Array.from({ length: steps + 1 }, (_, i) => {
    const t = easeInOut(i / steps);
    const u = 1 - t;
    const x = u * u * start.x + 2 * u * t * peak.x + t * t * land.x - start.x;
    const y = u * u * start.y + 2 * u * t * peak.y + t * t * land.y - start.y;
    const s = 1 + 0.35 * Math.sin(Math.PI * t) - 0.3 * t * t;
    return { offset: i / steps, transform: `translate(${x}px, ${y}px) scale(${s}) rotate(${-4 * Math.sin(Math.PI * t)}deg)`, opacity: i === steps ? 0 : 1 };
  });
  removeAfter(ghost, ghost.animate(frames, { duration: arrive + 40, easing: "linear", fill: "forwards" }));
}

/** A flight waiting for its pane, whose code is loaded the first time it is shown. */
let waiting: { row: HTMLElement | null; since: number } | null = null;

/** The preview or details pane just opened, which the row of the selected item flies over to. */
export function flyToPane(row: HTMLElement | null) {
  const pane = document.querySelector<HTMLElement>(".shell > .preview-pane");
  if (pane) flyTo(pane, row);
  else waiting = { row, since: performance.now() };
}

/** For a pane shown the first time, which may come after it was opened. */
export function useArrival(pane: { current: HTMLElement | null }) {
  useLayoutEffect(() => {
    const flight = waiting;
    waiting = null;
    if (flight && pane.current && performance.now() - flight.since < 1500) flyTo(pane.current, flight.row);
  }, []);
}

/** A ring and a few sparks where something lands. */
function burst(at: { x: number; y: number }, delay: number) {
  const size = 18;
  const here = layer("burst", { left: at.x - size / 2, top: at.y - size / 2, width: size, height: size });
  // The sparks fly beside the ring rather than in it, so as not to grow with it.
  const ring = document.createElement("b");
  here.append(ring);
  const anims: Animation[] = [
    ring.animate([{ transform: "scale(0.4)", opacity: 0.9 }, { transform: "scale(5)", opacity: 0 }], {
      duration: 420, delay, easing: "cubic-bezier(0.1, 0.6, 0.3, 1)", fill: "both",
    }),
  ];
  const sparks = 8;
  for (let i = 0; i < sparks; i++) {
    const spark = document.createElement("i");
    here.append(spark);
    const angle = (i / sparks) * 2 * Math.PI + Math.PI / sparks;
    const reach = 44 + (i % 2) * 14;
    const [dx, dy] = [Math.cos(angle) * reach, Math.sin(angle) * reach];
    anims.push(spark.animate([
      { transform: "translate(0, 0) scale(1)", opacity: 1 },
      { transform: `translate(${dx}px, ${dy}px) scale(0.3)`, opacity: 0 },
    ], { duration: 460, delay, easing: "cubic-bezier(0.1, 0.7, 0.3, 1)", fill: "both" }));
  }
  removeAfter(here, ...anims);
}

// ---- A sheet growing out of an icon

/** The sheet grows out of the icon, its height running ahead of its width, and the backdrop and contents fade in. */
const GROW: KeyframeAnimationOptions = { duration: 420, easing: "cubic-bezier(0.3, 0.7, 0.2, 1)", fill: "both" };
/** Played backward, so that it starts quick and slows into the icon. */
const SHRINK: KeyframeAnimationOptions = { duration: 300, easing: "cubic-bezier(0.7, 0, 0.9, 0.5)", fill: "both" };

export function genie(
  backdrop: HTMLElement | null, sheet: HTMLElement | null, from: Element | null | undefined, timing = GROW,
): Animation[] {
  if (!backdrop || !sheet || !from || !animates()) return [];
  const a = from.getBoundingClientRect();
  const b = sheet.getBoundingClientRect();
  if (!seen(a) || !seen(b)) return [];
  const [icon, page] = [getComputedStyle(from), getComputedStyle(sheet)];
  const [r0, r1] = [parseFloat(icon.borderTopLeftRadius) || 0, parseFloat(page.borderTopLeftRadius) || 0];
  const dx = a.left + a.width / 2 - b.left - b.width / 2;
  const dy = a.top + a.height / 2 - b.top - b.height / 2;
  const steps = 10;
  const frames: Keyframe[] = Array.from({ length: steps + 1 }, (_, i) => {
    const t = i / steps;
    const wide = t ** 1.8;
    const tall = 1 - (1 - t) ** 1.8;
    const x = a.width / b.width + (1 - a.width / b.width) * wide;
    const y = a.height / b.height + (1 - a.height / b.height) * tall;
    const r = r0 + (r1 - r0) * t;
    return {
      offset: t,
      transform: `translate(${dx * (1 - tall)}px, ${dy * (1 - tall)}px) scale(${x}, ${y})`,
      borderRadius: `${r / x}px / ${r / y}px`,
    };
  });
  const bare = (c: string) => c === "rgba(0, 0, 0, 0)" || c === "transparent";
  frames[0].backgroundColor = bare(icon.backgroundColor) ? page.backgroundColor : icon.backgroundColor;
  frames[steps].backgroundColor = page.backgroundColor;
  return [
    sheet.animate(frames, timing),
    backdrop.animate({ opacity: [0, 1] }, timing),
    ...Array.from(sheet.children, (child) => child.animate([{ opacity: 0 }, { opacity: 0, offset: 0.4 }, { opacity: 1 }], timing)),
  ];
}

/**
 * A sheet that has already gone, shrinking back into the icon: a plain copy
 * of its frame stands in for it, so that what closed it is not kept waiting.
 */
export function genieBack(sheet: Element | null, backdrop: Element | null, to: Element | null | undefined) {
  if (!sheet || !animates()) return;
  const at = sheet.getBoundingClientRect();
  if (!seen(at)) return;
  const shade = backdrop ? layer("shade", { left: 0, top: 0, width: innerWidth, height: innerHeight }) : null;
  if (shade && backdrop) shade.style.backgroundColor = getComputedStyle(backdrop).backgroundColor;
  const frame = layer("frame", at);
  copyLook(sheet, frame);
  Object.assign(frame.style, { width: `${at.width}px`, height: `${at.height}px`, padding: "0" });
  const anims = shade && to ? genie(shade, frame, to, SHRINK) : [];
  if (anims.length) {
    anims.forEach((anim) => anim.reverse());
    removeAfter(frame, ...anims);
    removeAfter(shade!, ...anims);
    return;
  }
  const timing = { duration: 140, easing: "ease-in", fill: "forwards" as const };
  removeAfter(frame, frame.animate([{ opacity: 1 }, { opacity: 0, transform: "scale(0.97)" }], timing));
  if (shade) removeAfter(shade, shade.animate([{ opacity: 1 }, { opacity: 0 }], timing));
}

// ---- Branches of a tree folding open and shut

/** Branches taller than this only fade, as growing them would only flash. */
const FOLD_HEIGHT = 640;
/** Items that come one after another as a branch opens; the rest come with the last. */
const STAGGERED = 14;

/**
 * Keeps a branch's items shown while they fold away, and unfolds them when
 * they come, which for a folder may be a moment after it was opened.
 */
export function useFold<T extends HTMLElement>(open: boolean) {
  const ref = useRef<T>(null);
  const was = useRef(open);
  const folding = useRef<Animation | null>(null);
  const unfolding = useRef(false);
  const [, rerender] = useState(0);
  // While it shuts, it stays until its animation is done.
  const shutting = was.current && !open && moving.peek();

  useLayoutEffect(() => {
    if (open === was.current) return;
    was.current = open;
    folding.current?.cancel();
    folding.current = null;
    const el = ref.current;
    if (open) {
      // Its items may not have come yet.
      unfolding.current = animates();
      return;
    }
    unfolding.current = false;
    if (!el || !animates()) return rerender((n) => n + 1);
    const anim = fold(el, false);
    folding.current = anim;
    const done = () => {
      if (folding.current !== anim) return;
      folding.current = null;
      rerender((n) => n + 1);
    };
    void anim.finished.then(done, done);
  }, [open]);

  useLayoutEffect(() => {
    const el = ref.current;
    if (!unfolding.current || !el || el.childElementCount === 0) return;
    unfolding.current = false;
    fold(el, true);
  });

  const shown = open || shutting || folding.current !== null;
  // What is folding away can no longer be reached.
  return { ref, shown, closing: shown && !open };
}

function fold(el: HTMLElement, opening: boolean): Animation {
  const height = el.scrollHeight;
  const tall = height > FOLD_HEIGHT;
  const frames: Keyframe[] = tall ? [{ opacity: 0 }, { opacity: 1 }] : [{ height: "0px", opacity: 0 }, { height: `${height}px`, opacity: 1 }];
  // Shut, it holds until it is taken away, rather than showing again for a moment.
  const timing: KeyframeAnimationOptions = { duration: opening ? 220 : 160, easing: SETTLE, fill: opening ? "none" : "forwards" };
  el.style.overflow = "clip";
  const anim = el.animate(opening ? frames : frames.toReversed(), timing);
  const clear = () => (el.style.overflow = "");
  void anim.finished.then(clear, clear);
  if (opening && !tall) {
    Array.from(el.children).slice(0, STAGGERED).forEach((item, i) =>
      item.animate([{ opacity: 0, transform: "translateX(-8px)" }, { opacity: 1, transform: "none" }], {
        duration: 200, delay: 20 + i * 18, easing: SETTLE, fill: "backwards",
      }),
    );
  }
  return anim;
}

// ---- Turning from one file to the next in the preview

/**
 * The preview's contents come in from the side of the file they follow, as a
 * page turned: from the right for a file further down the list, from the
 * left for one further up, and in place when there is no telling.
 */
export function turnTo(pane: HTMLElement, parts: Element[], way: number) {
  if (!animates() || !seen(pane.getBoundingClientRect())) return;
  const dx = Math.sign(way) * 36;
  const from = dx ? `translateX(${dx}px)` : "scale(0.98)";
  // Kept within the pane while they slide, rather than over the list beside it.
  pane.style.overflow = "clip";
  const anims = parts.map((el, i) =>
    el.animate([{ opacity: 0, transform: from }, { opacity: 1, transform: "none" }], {
      duration: 260, delay: i * 30, easing: SETTLE, fill: "backwards",
    }),
  );
  void Promise.allSettled(anims.map((a) => a.finished)).then(() => (pane.style.overflow = ""));
}

// ---- Items of a list moving, coming and going

/** Slides an element from where it was drawn, `dx` and `dy` away, to where it is. */
export function slide(el: Element, dx: number, dy: number, delay = 0) {
  if (Math.abs(dx) < 1 && Math.abs(dy) < 1) return;
  el.animate([{ transform: `translate(${dx}px, ${dy}px)` }, { transform: "none" }], { duration: 260, delay, easing: SETTLE, fill: "backwards" });
}

/** Something that was not there a moment ago, such as an item come into view. */
export function enter(el: Element, delay = 0) {
  el.animate([{ opacity: 0, transform: "translateY(6px)" }, { opacity: 1, transform: "none" }], {
    duration: 220, delay, easing: SETTLE, fill: "backwards",
  });
}

const accent = () => getComputedStyle(document.documentElement).getPropertyValue("--accent").trim() || "#0067c0";

/** A new item pops into its place, lit up for a moment, with a ring spreading from it. */
export function arrive(el: HTMLElement, delay = 0) {
  el.animate([
    { transform: "scale(0.85)", opacity: 0 },
    { transform: "scale(1.03)", opacity: 1, offset: 0.6 },
    { transform: "none", opacity: 1 },
  ], { duration: 340, delay, easing: "ease-out", fill: "backwards" });
  const tint = `color-mix(in srgb, ${accent()} 28%, transparent)`;
  el.animate([{ backgroundColor: tint }, { backgroundColor: tint, offset: 0.3 }, { backgroundColor: getComputedStyle(el).backgroundColor }], {
    duration: 1100, delay, easing: "ease-in",
  });
  el.animate([{ boxShadow: `0 0 0 0 ${accent()}` }, { boxShadow: "0 0 0 7px transparent" }], { duration: 700, delay: delay + 180, easing: "ease-out" });
}

/** What an item that went away looked like in its row, taken while the row still showed it. */
export type Leaving = { icon: Node | null; name: string; at: DOMRect };

/** The icon and name of a row, as it is drawn now. */
export function leavingFrom(row: Element | null): Leaving | null {
  const name = row?.querySelector(".cell.name");
  const at = name?.getBoundingClientRect();
  if (!name || !at || !seen(at)) return null;
  return { icon: iconIn(name)?.cloneNode(true) ?? null, name: name.querySelector(".text")?.textContent ?? "", at };
}

/** At most this many copies fly at once; more would only be a blur. */
const MAX_LEAVING = 12;

/**
 * Items taken away: copies of them fly into the Recycle Bin's button, which
 * takes them in, or fall away where they were.
 */
export function depart(items: readonly Leaving[], into: Element | null) {
  if (!animates() || !items.length) return;
  const bin = into?.getBoundingClientRect();
  const toBin = !!bin && seen(bin);
  items.slice(0, MAX_LEAVING).forEach((item, i) => {
    const ghost = layer("fly-ghost leaving", { left: item.at.left, top: item.at.top, width: 0, height: item.at.height });
    if (item.icon) ghost.append(item.icon);
    const label = document.createElement("span");
    label.textContent = item.name;
    ghost.append(label);
    ghost.style.width = "";
    const delay = i * 35;
    if (!toBin) {
      removeAfter(ghost, ghost.animate([
        { transform: "none", opacity: 1 },
        { transform: "translateY(10px) scale(0.92)", opacity: 0 },
      ], { duration: 240, delay, easing: "ease-in", fill: "both" }));
      return;
    }
    const card = ghost.getBoundingClientRect();
    const start = center(card);
    const land = center(bin!);
    const peak = { x: (start.x + land.x) / 2, y: Math.min(start.y, land.y) - 50 };
    const steps = 12;
    const frames: Keyframe[] = Array.from({ length: steps + 1 }, (_, k) => {
      const t = (k / steps) ** 1.6;
      const u = 1 - t;
      const x = u * u * start.x + 2 * u * t * peak.x + t * t * land.x - start.x;
      const y = u * u * start.y + 2 * u * t * peak.y + t * t * land.y - start.y;
      return { offset: k / steps, transform: `translate(${x}px, ${y}px) scale(${1 - 0.85 * t})`, opacity: k === steps ? 0 : 1 };
    });
    removeAfter(ghost, ghost.animate(frames, { duration: 420, delay, easing: "linear", fill: "both" }));
  });
  if (toBin) gulp(into, 380 + Math.min(items.length, MAX_LEAVING) * 35);
}

/** A folder, or the Recycle Bin, taking in what was dropped on it. */
export function gulp(el: Element | null | undefined, delay = 0) {
  if (!animates() || !el) return;
  el.animate([
    { transform: "none" },
    { transform: "scale(0.9)", offset: 0.3 },
    { transform: "scale(1.06)", offset: 0.65 },
    { transform: "none" },
  ], { duration: 380, delay, easing: "ease-out" });
  el.querySelector(".folder-art .front")?.animate([
    { transform: "none" },
    { transform: "skewX(-14deg) scaleY(0.5)", offset: 0.35 },
    { transform: "none" },
  ], { duration: 440, delay, easing: "ease-in-out" });
}

// ---- Keyed items, such as tabs, changing places

type Placed = Map<string, { el: HTMLElement; at: DOMRect }>;

function placed(container: HTMLElement, items: string, keyOf: (el: HTMLElement) => string): Placed {
  return new Map(Array.from(container.querySelectorAll<HTMLElement>(items), (el) => [keyOf(el), { el, at: el.getBoundingClientRect() }]));
}

/**
 * As the keys of a container's items change, those that stay slide from
 * where they were to where they are, new ones come in, and copies of those
 * gone fall away. `still` is one that moves by itself, such as one dragged.
 * Many new ones at once, as when a window opens, just appear.
 */
export function useFlip(
  container: { current: HTMLElement | null }, keys: string, items: string, keyOf: (el: HTMLElement) => string, still: string | null = null,
) {
  const last = useRef(keys);
  const before = useRef<Placed | null>(null);
  const gone = useRef(new Map<string, HTMLElement>());
  // Where they are drawn as they are about to change, any slide still under way
  // included, and copies of those about to go, while they can still be copied.
  if (keys !== last.current && container.current && animates()) {
    before.current = placed(container.current, items, keyOf);
    const staying = new Set(keys.split(","));
    gone.current = new Map([...before.current].flatMap(([key, { el }]) => (staying.has(key) ? [] : [[key, lookalike(el)] as const])));
  }

  useLayoutEffect(() => {
    const was = before.current;
    before.current = null;
    last.current = keys;
    const box = container.current;
    if (!was || !box) return;
    for (const { el } of was.values()) for (const anim of el.getAnimations()) anim.cancel();
    const now = placed(box, items, keyOf);
    const fresh = [...now.keys()].filter((k) => !was.has(k));
    for (const [key, { el, at }] of now) {
      const old = was.get(key);
      if (key === still) continue;
      if (old) slide(el, old.at.left - at.left, old.at.top - at.top);
      else if (fresh.length <= 3) enter(el);
    }
    const copies = gone.current;
    gone.current = new Map();
    for (const [key, { at }] of was) {
      const copy = copies.get(key);
      if (now.has(key) || !copy || !seen(at)) continue;
      const ghost = layer("leaving", at);
      copy.style.width = "100%";
      ghost.append(copy);
      removeAfter(ghost, ghost.animate([{ opacity: 1, transform: "none" }, { opacity: 0, transform: "translateY(6px) scale(0.9)" }], {
        duration: 180, easing: "ease-in", fill: "forwards",
      }));
    }
  }, [keys]);
}

// ---- Going in and out of a chart

/** How long a chart takes to zoom into a piece of it, or back out. */
const ZOOM = 520;
const ZOOM_EASING = "cubic-bezier(0.65, 0, 0.35, 1)";

/** The chart as it was drawn, taken just before it is drawn for another folder. */
export type ChartShot = { svg: SVGSVGElement; at: DOMRect; from: number; to: number };

/** A copy of the chart for the folder `from`, on its way to the folder `to`. */
export function shootChart(svg: SVGSVGElement | null, from: number, to: number): ChartShot | null {
  if (!svg || !animates()) return null;
  const at = svg.getBoundingClientRect();
  if (!seen(at)) return null;
  return { svg: svg.cloneNode(true) as SVGSVGElement, at, from, to };
}

type Ring = { start: number; end: number; depth: number };
type Rect = { x: number; y: number; width: number; height: number };

const ringOf = (el: Element): Ring => ({ start: +el.getAttribute("data-start")!, end: +el.getAttribute("data-end")!, depth: +el.getAttribute("data-depth")! });
const rectOf = (el: Element): Rect => ({
  x: +el.getAttribute("x")!, y: +el.getAttribute("y")!, width: +el.getAttribute("width")!, height: +el.getAttribute("height")!,
});
/** Where a cell's items are drawn, below its name. `rect` is drawn a pixel inside the cell. */
const itemsOf = (rect: Rect): Rect => {
  const [x, y, w, h] = [rect.x - 1, rect.y - 1, rect.width + 2, rect.height + 2];
  return h - HEADER - 2 >= 4 ? { x: x + 2, y: y + HEADER, width: w - 4, height: h - HEADER - 2 } : { x, y, width: w, height: h };
};
const lerp = (a: number, b: number, t: number) => a + (b - a) * t;
const clamp01 = (n: number) => Math.min(1, Math.max(0, n));

/** Attributes of a chart's pieces moved frame by frame, each piece left alone once the chart redraws it. */
type Tween = { el: Element; name: string; final: string; at: (t: number) => string; wrote?: string };
let tweening: (() => void) | null = null;

function play(tweens: Tween[]) {
  tweening?.();
  // Counted from the first frame shown, so work done before it, such as
  // drawing a long list, does not eat into the zoom.
  let begun: number | null = null;
  let frame = 0;
  const step = (now: number) => {
    const t = begun === null ? 0 : Math.min(1, (now - begun) / ZOOM);
    if (begun === null && now > 0) begun = now;
    const e = easeInOut(t);
    for (const tw of tweens) {
      if (tw.wrote !== undefined && tw.el.getAttribute(tw.name) !== tw.wrote) continue;
      tw.wrote = t === 1 ? tw.final : tw.at(e);
      tw.el.setAttribute(tw.name, tw.wrote);
    }
    frame = t < 1 ? requestAnimationFrame(step) : 0;
    if (!frame) tweening = null;
  };
  tweening = () => {
    cancelAnimationFrame(frame);
    begun ??= 0;
    step(begun + ZOOM);
  };
  step(0);
}

/** The copy of the chart that was, laid over the one drawn now, with nothing in it that the page would look for. */
function copyOver(shot: ChartShot, kind: "treemap" | "sunburst", at: Box): { frame: HTMLElement; copy: SVGSVGElement } {
  const frame = layer(`plot ${kind}`, at);
  frame.style.overflow = "hidden";
  const copy = shot.svg;
  for (const el of [copy, ...copy.querySelectorAll("*")]) {
    for (const { name } of [...el.attributes]) {
      if (name === "id") el.id = `was-${el.id}`;
      else if (name === "href") el.setAttribute("href", `#was-${el.getAttribute("href")!.slice(1)}`);
      else if (name === "role" || name.startsWith("aria-") || name.startsWith("data-")) el.removeAttribute(name);
    }
  }
  copy.setAttribute("aria-hidden", "true");
  Object.assign(copy.style, { width: "100%", height: "100%", display: "block", transformOrigin: "0 0" });
  frame.append(copy);
  return { frame, copy };
}

const pieceKey = (el: Element) => `${el.getAttribute("data-id")}/${el.getAttribute("data-parent")}`;
const square = (edge: number) => `${-edge} ${-edge} ${edge * 2} ${edge * 2}`;

/**
 * The sunburst seen through a window that slides from the outer chart to the
 * slice of the folder opened, the inner chart. Rings come in from the edge or
 * sink into the middle, and slices outside the window are squeezed shut
 * against it. The window narrows at an even rate, so the zoom does not rush
 * at its end, and the slice keeps its place in it as it grows.
 */
function sunburstZoom(svg: SVGSVGElement, box: Box, shot: ChartShot, way: "in" | "out", pieceEl: Element): Tween[] {
  const piece = ringOf(pieceEl);
  const span = Math.max(piece.end - piece.start, 1e-6);
  const lead = span < 1 ? piece.start / (1 - span) : 0;
  const outward = (r: Ring): Ring => ({ start: piece.start + span * r.start, end: piece.start + span * r.end, depth: r.depth + piece.depth });
  let cached: { e: number; view: (r: Ring) => Ring } | null = null;
  const viewAt = (e: number) => {
    if (cached?.e === e) return cached.view;
    const u = way === "in" ? e : 1 - e;
    const width = span ** u;
    const x0 = piece.start - lead * (width - span);
    const view = (r: Ring): Ring => ({
      start: clamp01((r.start - x0) / width), end: clamp01((r.end - x0) / width), depth: r.depth - piece.depth * u,
    });
    cached = { e, view };
    return view;
  };

  const olds = Array.from(shot.svg.querySelectorAll(".arc"), (el) => ({ el, ring: ringOf(el), key: pieceKey(el) }));
  const news = Array.from(svg.querySelectorAll(".arc"), (el) => ({ el, ring: ringOf(el), key: pieceKey(el) }));
  const known = new Set(olds.map((o) => o.key));
  const [edge0, edge1] = [edgeOf(olds.map((o) => o.ring)), edgeOf(news.map((n) => n.ring))];
  const tweens: Tween[] = [];
  const scaling = (el: Element) => tweens.push({ el, name: "viewBox", final: square(edge1), at: (e) => square(lerp(edge0, edge1, e)) });
  const glide = (el: Element, ring: Ring, final: string) =>
    tweens.push({ el, name: "d", final, at: (e) => arcPath(viewAt(e)(ring)) });

  scaling(svg);
  for (const { el, ring, key } of news) {
    glide(el, way === "in" ? outward(ring) : ring, el.getAttribute("d")!);
    if (!known.has(key)) el.animate([{ opacity: 0 }, { opacity: 1 }], { duration: ZOOM, easing: "ease-out", fill: "backwards" });
  }

  // The chart that was moves with it, its colors fading into the new ones,
  // and what it had that the new one does not fading away where it goes.
  const { frame, copy } = copyOver(shot, "sunburst", box);
  scaling(copy);
  for (const { el, ring } of olds) {
    const at = way === "in" ? ring : outward(ring);
    glide(el, at, arcPath(viewAt(1)(at)));
  }
  const quick = { duration: ZOOM * 0.25, easing: "ease-out", fill: "forwards" } as const;
  for (const el of copy.querySelectorAll(".labels, .center")) el.animate([{ opacity: 1 }, { opacity: 0 }], quick);
  removeAfter(frame, copy.animate([{ opacity: 1 }, { opacity: 0 }], { duration: ZOOM, easing: "ease-in", fill: "forwards" }));

  svg.querySelector(".labels")?.animate([{ opacity: 0 }, { opacity: 1 }], {
    duration: ZOOM * 0.45 + 80, delay: ZOOM * 0.55, easing: "ease-out", fill: "backwards",
  });
  svg.querySelector(".center")?.animate(
    [{ transform: `scale(${way === "in" ? 0.6 : 1.25})`, opacity: 0 }, { transform: "none", opacity: 1 }],
    { duration: ZOOM * 0.6, delay: ZOOM * 0.3, easing: SPRING, fill: "backwards" },
  );
  return tweens;
}

/**
 * The treemap's cells spread out of the cell opened to fill the map, or
 * gather back into the cell of the folder left, as the old map goes the same
 * way: blown up past the frame, or shrunk down into the cell.
 */
function treemapZoom(svg: SVGSVGElement, box: Box, shot: ChartShot, way: "in" | "out", pieceEl: Element): Tween[] {
  const tweens: Tween[] = [];
  const piece = itemsOf(rectOf(pieceEl));
  const [kx, ky] = [piece.width / box.width, piece.height / box.height];
  const from = (r: Rect): Rect => way === "in"
    ? { x: piece.x + r.x * kx, y: piece.y + r.y * ky, width: r.width * kx, height: r.height * ky }
    : { x: (r.x - piece.x) / kx, y: (r.y - piece.y) / ky, width: r.width / kx, height: r.height / ky };
  for (const cell of svg.querySelectorAll("g")) {
    const rect = cell.querySelector(".arc");
    if (!rect) continue;
    const final = rectOf(rect);
    const was = from(final);
    for (const name of ["x", "y", "width", "height"] as const) {
      tweens.push({ el: rect, name, final: rect.getAttribute(name)!, at: (t) => lerp(was[name], final[name], t).toFixed(2) });
    }
    const text = cell.querySelector("text");
    if (!text) continue;
    const [tx, ty] = [+text.getAttribute("x")!, +text.getAttribute("y")!];
    tweens.push({ el: text, name: "x", final: text.getAttribute("x")!, at: (t) => lerp(was.x + (tx - final.x), tx, t).toFixed(2) });
    tweens.push({ el: text, name: "y", final: text.getAttribute("y")!, at: (t) => lerp(was.y + (ty - final.y), ty, t).toFixed(2) });
    text.animate([{ opacity: 0 }, { opacity: 1 }], { duration: ZOOM * 0.55 + 80, delay: ZOOM * 0.45, easing: "ease-out", fill: "backwards" });
  }
  const to = way === "in"
    ? `translate(${-piece.x / kx}px, ${-piece.y / ky}px) scale(${1 / kx}, ${1 / ky})`
    : `translate(${piece.x}px, ${piece.y}px) scale(${kx}, ${ky})`;
  const { frame, copy } = copyOver(shot, "treemap", shot.at);
  removeAfter(frame, copy.animate([{ transform: "none", opacity: 1 }, { opacity: 0.6, offset: 0.35 }, { transform: to, opacity: 0 }], {
    duration: ZOOM, easing: ZOOM_EASING, fill: "forwards",
  }));
  return tweens;
}

/**
 * A chart just drawn for another folder. Going in, the pieces of the folder
 * opened spread out of its slice to fill the chart while the rest is pushed
 * out of sight; coming back out, they gather back into the folder's slice
 * as the pieces around it come back in.
 */
export function zoomChart(svg: SVGSVGElement | null, kind: "treemap" | "sunburst", shot: ChartShot | null) {
  if (!animates() || !svg) return;
  const box = svg.getBoundingClientRect();
  if (!seen(box)) return;
  const opened = shot?.svg.querySelector(`.arc[data-id="${shot.to}"]`) ?? null;
  const left = shot && !opened ? svg.querySelector(`.arc[data-id="${shot.from}"]`) : null;
  if (!shot || (!opened && !left)) {
    tweening?.();
    svg.animate([{ opacity: 0, transform: "scale(0.96)" }, { opacity: 1, transform: "none" }], { duration: 240, easing: SETTLE });
    return;
  }
  const way = opened ? "in" : "out";
  play((kind === "sunburst" ? sunburstZoom : treemapZoom)(svg, box, shot, way, (opened ?? left)!));
}

// ---- Icons changing size with the view

/** Where an item's icon was, by its path, before the view changed. */
export type IconSpots = Map<PathKey, DOMRect>;

/** Each icon grows or shrinks from where it was to where it is, and the rest of its item fades in around it. */
export function morph(before: IconSpots, now: Iterable<{ path: PathKey; row: HTMLElement }>) {
  if (!animates()) return;
  let n = 0;
  for (const { path, row } of now) {
    if (++n > 200) return;
    const icon = iconIn(row);
    const old = before.get(path);
    const at = icon?.getBoundingClientRect();
    if (!icon || !old || !at || !seen(at)) {
      enter(row);
      continue;
    }
    const [a, b] = [center(old), center(at)];
    icon.animate([{ transform: `translate(${a.x - b.x}px, ${a.y - b.y}px) scale(${old.width / at.width})` }, { transform: "none" }], {
      duration: 300, easing: SETTLE,
    });
    for (const text of row.querySelectorAll(".text")) text.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 220, delay: 60, easing: "ease-out", fill: "backwards" });
  }
}
