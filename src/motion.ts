import { computed, effect, signal } from "@preact/signals";
import { useLayoutEffect, useRef, useState } from "preact/hooks";
import type { PathKey } from "./api";
import { settings } from "./store";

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

/**
 * The folder that was opened lifts off its row and opens its front, as the
 * new folder's items come up from where it was.
 */
export function openFolder(icon: Element | null, at: DOMRect | null) {
  if (!animates() || !icon || !at || !seen(at)) return;
  const ghost = layer("folder-ghost", at);
  ghost.append(icon.cloneNode(true));
  const front = ghost.querySelector(".folder-art .front");
  const timing = { duration: 280, easing: SETTLE, fill: "forwards" as const };
  removeAfter(
    ghost,
    ghost.animate([
      { transform: "none", opacity: 1 },
      { transform: "scale(1.5)", opacity: 1, offset: 0.45 },
      { transform: "scale(2.6)", opacity: 0 },
    ], timing),
    front?.animate([{ transform: "none" }, { transform: "skewX(-14deg) scaleY(0.55)", offset: 0.5 }, { transform: "skewX(-18deg) scaleY(0.4)" }], timing),
  );
}

/** A folder just come back out of shuts its front. */
export function shutFolder(icon: Element | null) {
  const front = icon?.querySelector(".folder-art .front");
  if (!animates() || !front) return;
  front.animate([{ transform: "skewX(-16deg) scaleY(0.45)" }, { transform: "none" }], { duration: 260, delay: 60, easing: SPRING, fill: "backwards" });
}

/**
 * The items of a folder just shown: grown from the folder that was opened,
 * or shrunk down from around the one come out of, or faded in.
 */
export function showFolder(list: HTMLElement, way: Way, from: Box | null) {
  if (!animates()) return;
  const box = list.getBoundingClientRect();
  if (!seen(box)) return;
  if (way === "aside") {
    list.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 140, easing: "ease-out" });
    return;
  }
  const spot = from && seen(from) ? center(from) : center(box);
  list.style.transformOrigin = `${spot.x - box.left}px ${spot.y - box.top}px`;
  const scale = way === "in" ? 0.9 : 1.08;
  const anim = list.animate(
    [{ opacity: 0, transform: `scale(${scale})` }, { opacity: 1, transform: "none" }],
    { duration: way === "in" ? 240 : 220, easing: SETTLE },
  );
  void anim.finished.then(() => (list.style.transformOrigin = ""), () => {});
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
  const shade = backdrop ? layer(`${backdrop.className} shade`, { left: 0, top: 0, width: innerWidth, height: innerHeight }) : null;
  const frame = layer(`${sheet.className} frame`, at);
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
