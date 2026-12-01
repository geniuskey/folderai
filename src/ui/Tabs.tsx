import { signal } from "@preact/signals";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import { t } from "../i18n";
import {
  activeId, canReopenTab, closeOtherTabs, closeTab, dropTab, duplicateTab, fail, moveTab, newTab, onDrives, physical,
  receiveTab, reopenTab, tabs, tabTitle, tabToNewWindow,
} from "../store";
import type { Tab } from "../store";
import { FileIcon, Glyph, placeIcon } from "./Icon";
import type { GlyphName } from "./Icon";
import { openAt } from "./Menu";

const THRESHOLD = 5;
/** Space at either end of the tabs, as in the stylesheet. */
const GAP = 8;
/** How far above or below the tabs a drag still only changes their order. */
const SLACK = 12;

/**
 * The tab being dragged. `left` is where it should be while it only changes
 * places. Once it has left the tabs, it is `out` until it is dropped.
 */
const dragged = signal<{ id: number; left: number; out: boolean } | null>(null);
/** Where in this window's tabs a dragged tab would go. */
const target = signal<number | null>(null);
let lastDrag = Date.now();

const strip = () => document.querySelector<HTMLElement>(".tablist")!;
const boxes = (except?: number) =>
  [...document.querySelectorAll<HTMLElement>(".tablist .tab")].filter((el) => Number(el.dataset.id) !== except);

/** The place for a tab dropped at `x`, among the tabs other than `except`. */
function placeFor(x: number, except?: number): number {
  return boxes(except).filter((el) => {
    const { left, width } = el.getBoundingClientRect();
    return left + width / 2 < x;
  }).length;
}

/** Sends where the pointer is, but only one position at a time. */
function hovering(title: string) {
  const drag = ++lastDrag;
  let step = 0;
  let next: { x: number; y: number } | null = null;
  let busy = false;
  const send = async () => {
    if (busy) return;
    busy = true;
    while (next) {
      const { x, y } = next;
      next = null;
      await api.tabHover(drag, ++step, physical(x, y), title).catch(() => {});
    }
    busy = false;
  };
  return {
    move(x: number, y: number) {
      next = { x, y };
      void send();
    },
    /** Returns the last step, after which nothing is sent any more. */
    end() {
      next = null;
      return { drag, step: ++step };
    },
  };
}

function startDrag(e: PointerEvent, tab: Tab) {
  if (e.button !== 0 || (e.target as HTMLElement).closest(".close")) return;
  const el = e.currentTarget as HTMLElement;
  const grab = e.clientX - el.getBoundingClientRect().left;
  const { id } = tab;
  let moved = false;
  let hover: ReturnType<typeof hovering> | null = null;
  activeId.value = id;

  const stop = () => {
    window.removeEventListener("pointermove", move, true);
    window.removeEventListener("pointerup", up, true);
    window.removeEventListener("pointercancel", cancel, true);
    window.removeEventListener("keydown", key, true);
    el.removeEventListener("lostpointercapture", cancel);
    dragged.value = null;
    target.value = null;
  };
  const move = (now: PointerEvent) => {
    if (now.pointerId !== e.pointerId) return;
    const { clientX: x, clientY: y } = now;
    if (!moved) {
      if (Math.max(Math.abs(x - e.clientX), Math.abs(y - e.clientY)) < THRESHOLD) return;
      moved = true;
      // Otherwise the pointer is lost once it leaves the window.
      el.setPointerCapture(e.pointerId);
      el.addEventListener("lostpointercapture", cancel);
    }
    const { left: start, right: end, bottom } = strip().getBoundingClientRect();
    if (!hover && (y < -SLACK || y > bottom + SLACK || x < 0 || x >= innerWidth)) hover = hovering(tabTitle(tab));
    if (hover) {
      dragged.value = { id, left: 0, out: true };
      hover.move(x, y);
      return;
    }
    const left = Math.max(start + GAP, Math.min(end - GAP - el.offsetWidth, x - grab));
    dragged.value = { id, left, out: false };
    moveTab(id, placeFor(x - grab + el.offsetWidth / 2, id));
  };
  const up = (now: PointerEvent) => {
    if (now.pointerId !== e.pointerId) return;
    stop();
    if (!hover) return;
    const { drag, step } = hover.end();
    void dropTab(id, drag, step, now.clientX, now.clientY).then((x) => {
      if (x !== null) moveTab(id, placeFor(x, id));
    });
  };
  const cancel = () => {
    stop();
    if (!hover) return;
    const { drag, step } = hover.end();
    void api.tabCancel(drag, step).catch(fail);
  };
  const key = (now: KeyboardEvent) => {
    if (now.key !== "Escape" || !moved) return;
    now.preventDefault();
    now.stopPropagation();
    cancel();
  };
  window.addEventListener("pointermove", move, true);
  window.addEventListener("pointerup", up, true);
  window.addEventListener("pointercancel", cancel, true);
  window.addEventListener("keydown", key, true);
}

/** Accepts tabs that are dragged here from this window or another one. */
export async function receiveTabs() {
  const window = getCurrentWebviewWindow();
  await window.listen<number | null>("tab-hover", ({ payload: x }) => {
    target.value = x === null ? null : placeFor(x, dragged.peek()?.id);
  });
  await window.listen<{ handoff: unknown; x: number }>("tab-drop", ({ payload: { handoff, x } }) => {
    target.value = null;
    void receiveTab(handoff, placeFor(x)).catch(fail);
  });
}

function openTabMenu(e: MouseEvent, { id }: Tab) {
  e.preventDefault();
  const list = tabs.peek();
  const alone = list.length === 1;
  openAt(e.clientX, e.clientY, [
    { label: t("newTab"), icon: "add", keys: "Ctrl+T", run: () => newTab() },
    { label: t("duplicateTab"), icon: "copy", run: () => duplicateTab(id) },
    { label: t("tabToNewWindow"), icon: "newWindow", run: () => tabToNewWindow(id), disabled: alone },
    { label: t("closeTab"), icon: "close", keys: "Ctrl+W", run: () => closeTab(id), line: true },
    { label: t("closeOtherTabs"), run: () => closeOtherTabs(id), disabled: alone },
    { label: t("closeRightTabs"), run: () => closeOtherTabs(id, true), disabled: list.at(-1)?.id === id },
    {
      label: t("reopenTab"), icon: "undo", keys: "Ctrl+Shift+T", run: () => reopenTab(), disabled: !canReopenTab(),
      line: true,
    },
  ]);
}

export function TabBar() {
  const list = useRef<HTMLDivElement>(null);
  const [overflows, setOverflows] = useState(false);
  const drag = dragged.value;
  const at = target.value;

  useLayoutEffect(() => {
    const el = list.current!;
    const check = () => setOverflows(el.scrollWidth > el.clientWidth + 1);
    const observer = new ResizeObserver(check);
    observer.observe(el);
    check();
    return () => observer.disconnect();
  }, [tabs.value.length]);

  useLayoutEffect(() => {
    list.current!.querySelector(".tab.on")?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [activeId.value, tabs.value.length, overflows]);

  // The order may just have changed, so this starts from the tab's new place.
  useLayoutEffect(() => {
    if (!drag || drag.out) return;
    const el = list.current!.querySelector<HTMLElement>(`[data-id="${drag.id}"]`);
    if (!el) return;
    el.style.transform = "";
    el.style.transform = `translateX(${drag.left - el.getBoundingClientRect().left}px)`;
    return () => {
      el.style.transform = "";
    };
  });

  const others = tabs.value.filter((x) => !drag || x.id !== drag.id);
  const before = at === null ? undefined : others[at]?.id;
  const scroll = (name: GlyphName, label: string, step: number) => (
    <button
      class="icon tab-scroll" tabIndex={-1} aria-label={label} title={label}
      onClick={() => list.current!.scrollBy({ left: step * 240, behavior: "smooth" })}
    >
      <Glyph name={name} />
    </button>
  );
  return (
    <div class="tabs">
      {overflows && scroll("left", t("scrollTabsLeft"), -1)}
      <div
        ref={list}
        class="tablist"
        role="tablist"
        onWheel={(e) => {
          list.current!.scrollLeft += e.deltaY;
        }}
      >
        {tabs.value.map((x) => {
          const name = tabTitle(x);
          const state = `${x.id === activeId.value ? " on" : ""}${
            drag?.id === x.id ? (drag.out ? " out" : " moving") : ""
          }${at !== null && x.id === before ? " before" : ""}${
            at !== null && before === undefined && x === others.at(-1) ? " after" : ""
          }`;
          return (
            <div
              key={x.id} class={`tab${state}`} data-id={x.id}
              onPointerDown={(e) => startDrag(e, x)}
              onContextMenu={(e) => openTabMenu(e, x)}
            >
              <button
                role="tab"
                aria-selected={x.id === activeId.value}
                data-tab={x.id}
                title={x.query ? name : x.place?.display || name}
                onClick={() => (activeId.value = x.id)}
                onMouseDown={(e) => e.button === 1 && e.preventDefault()}
                onAuxClick={(e) => e.button === 1 && closeTab(x.id)}
              >
                {x.scan?.status === "running" || x.search?.running ? (
                  <span class="spinner" role="img" aria-label={t(x.search?.running ? "searching" : "scanning")} />
                ) : x.query ? (
                  <Glyph name="search" />
                ) : (
                  <FileIcon icon={x.place ? placeIcon(x.place) : { kind: onDrives(x) ? "pc" : "folder" }} />
                )}
                <span class="text">{name}</span>
              </button>
              <button class="close" aria-label={t("closeTab")} title={`${t("closeTab")} (Ctrl+W)`} onClick={() => closeTab(x.id)}>
                <Glyph name="close" />
              </button>
            </div>
          );
        })}
      </div>
      {overflows && scroll("right", t("scrollTabsRight"), 1)}
      <button id="new-tab" class="icon" aria-label={t("newTab")} title={`${t("newTab")} (Ctrl+T)`} onClick={() => void newTab()}>
        <Glyph name="add" />
      </button>
      <div class="drag" data-tauri-drag-region />
      <WindowButtons />
    </div>
  );
}

function WindowButtons() {
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    const update = () => void getCurrentWindow().isMaximized().then(setMaximized, () => {});
    update();
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, []);
  const button = (icon: GlyphName, label: string, run: () => Promise<void>) => (
    <button class={`window-button ${icon}`} tabIndex={-1} aria-label={label} title={label} onClick={() => void run()}>
      <Glyph name={icon} />
    </button>
  );
  return (
    <div class="window-buttons">
      {button("minimize", t("minimize"), () => getCurrentWindow().minimize())}
      {button(maximized ? "restore" : "maximize", t(maximized ? "restore" : "maximize"), () =>
        getCurrentWindow().toggleMaximize(),
      )}
      {button("chromeClose", t("close"), () => getCurrentWindow().close())}
    </div>
  );
}
