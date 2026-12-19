import { signal } from "@preact/signals";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import { OS, shortcut } from "../os";
import { t } from "../i18n";
import {
  comparisons, selectedTabId, selectTab, panes, canReopenTab, closeOtherTabs, closeTab, copyPath, dropTab, duplicateTab, fail, favorites, inFolder, moveTab,
  newTab, newWindow, onAppFavorites, onDrives, openAssistant, physical, placeName, placeProperties, receiveTab, reload, reopenTab, serverOf, tabs,
  tabTitle, tabToNewWindow, THIS_PC, toggleFavorite,
} from "../store";
import type { Tab } from "../store";
import type { Item } from "./commands";
import { dropOn, FileIcon, Glyph, placeIcon } from "./Icon";
import type { GlyphName } from "./Icon";
import { openAt } from "./Menu";
import { togglePalette } from "./commands";
import { WorkspaceSwitcher } from "./Workspaces";
import { useFlip } from "../motion";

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
  [...document.querySelectorAll<HTMLElement>(".tablist .tab:not(.comparison-tab)")].filter((el) => Number(el.dataset.id) !== except);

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
  selectTab(id);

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

const reopenItem = (): Item => ({
  label: t("reopenTab"), icon: "undo", keys: "Ctrl+Shift+T", run: () => reopenTab(), disabled: !canReopenTab(), line: true,
});

/** For the given tab, which need not be the active one. `on` gets the focus back. */
function openTabMenu(x: number, y: number, tab: Tab, on?: HTMLElement) {
  const { id, path, place } = tab;
  const list = tabs.peek();
  const alone = list.length === 1 && !comparisons.peek().length;
  const pc = path === THIS_PC;
  const starred = favorites.peek().some((f) => f.path === path);
  openAt(x, y, [
    { label: t("newTab"), icon: "add", keys: "Ctrl+T", run: () => newTab() },
    { label: t("duplicateTab"), icon: "copy", run: () => duplicateTab(id) },
    { label: t("refresh"), icon: "refresh", run: () => reload(id, undefined, true) },
    { label: t("tabToNewWindow"), icon: "newWindow", run: () => tabToNewWindow(id), disabled: list.length === 1, line: true },
    { label: t("openNewWindow"), icon: "open", run: () => newWindow(path) },
    {
      label: t(starred ? "removeFavorite" : "addFavorite"), icon: starred ? "unpin" : "pin",
      run: () => toggleFavorite(path), disabled: pc, line: true,
    },
    { label: t("copyPath"), icon: "path", run: () => place && copyPath(place), disabled: pc || !place },
    {
      label: t("tidyFolder"), icon: "chat", disabled: !inFolder(tab),
      run: () => {
        selectTab(id);
        openAssistant();
      },
    },
    { label: t("properties"), icon: "wrench", run: () => place && placeProperties(place), disabled: !place },
    { label: t("closeTab"), icon: "close", keys: "Ctrl+W", run: () => closeTab(id), line: true },
    { label: t("closeOtherTabs"), run: () => closeOtherTabs(id), disabled: alone },
    { label: t("closeLeftTabs"), run: () => closeOtherTabs(id, "left"), disabled: list[0].id === id },
    { label: t("closeRightTabs"), run: () => closeOtherTabs(id, "right"), disabled: !comparisons.peek().length && list.at(-1)?.id === id },
    reopenItem(),
  ], undefined, on);
}

function openStripMenu(e: MouseEvent) {
  if ((e.target as Element).closest(".tab, .window-buttons")) return;
  e.preventDefault();
  openAt(e.clientX, e.clientY, [
    { label: t("newTab"), icon: "add", keys: "Ctrl+T", run: () => newTab() },
    { label: t("newWindow"), icon: "newWindow", keys: "Ctrl+N", run: () => newWindow() },
    reopenItem(),
    { label: t("palette"), icon: "palette", keys: "Ctrl+Shift+P", run: togglePalette, line: true },
  ]);
}

export function TabBar() {
  const list = useRef<HTMLDivElement>(null);
  const [overflows, setOverflows] = useState(false);
  const [maximized, setMaximized] = useState(false);
  const drag = dragged.value;
  const at = target.value;

  useEffect(() => {
    const update = () => void getCurrentWindow().isMaximized().then(setMaximized, () => {});
    update();
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, []);

  useLayoutEffect(() => {
    const el = list.current!;
    const check = () => setOverflows(el.scrollWidth > el.clientWidth + 1);
    const observer = new ResizeObserver(check);
    observer.observe(el);
    check();
    return () => observer.disconnect();
  }, [tabs.value.length, comparisons.value.length]);

  useLayoutEffect(() => {
    list.current!.querySelector(".tab.on")?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [selectedTabId.value, tabs.value.length, comparisons.value.length, overflows]);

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

  // The others make way for a tab dragged among them, and close up after one that is closed.
  useFlip(list, [...tabs.value, ...comparisons.value].map((x) => x.id).join(","), ".tab", (el) => el.dataset.id!, drag && !drag.out ? String(drag.id) : null);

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
    <div class={maximized ? "tabs maximized" : "tabs"} onContextMenu={openStripMenu}>
      <WorkspaceSwitcher />
      <span class="workspace-divider" aria-hidden="true" />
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
          const state = `${x.id === selectedTabId.value ? " on" : ""}${panes.value?.includes(x.id) ? " paired" : ""}${
            drag?.id === x.id ? (drag.out ? " out" : " moving") : ""
          }${at !== null && x.id === before ? " before" : ""}${
            at !== null && before === undefined && x === others.at(-1) ? " after" : ""
          }`;
          return (
            <div
              key={x.id} class={`tab${state}`} data-id={x.id}
              {...(x.place && inFolder(x) && !x.error ? dropOn(x.path, placeName(x.place)) : {})}
              onPointerDown={(e) => startDrag(e, x)}
              onContextMenu={(e) => {
                e.preventDefault();
                openTabMenu(e.clientX, e.clientY, x);
              }}
            >
              <button
                role="tab"
                aria-selected={x.id === selectedTabId.value}
                data-tab={x.id}
                title={x.query ? name : x.place?.display || name}
                onClick={(e) => {
                  selectTab(x.id);
                  // As in Explorer, a click leaves the keys to the files shown,
                  // so Ctrl+V pastes there. The keyboard stays on the tabs.
                  if (e.detail > 0) requestAnimationFrame(() => document.getElementById("list")?.focus());
                }}
                onKeyDown={(e) => {
                  if (e.key !== "ContextMenu" && !(e.key === "F10" && e.shiftKey)) return;
                  e.preventDefault();
                  e.stopPropagation();
                  const { left, bottom } = e.currentTarget.getBoundingClientRect();
                  openTabMenu(left, bottom, x, e.currentTarget);
                }}
                onMouseDown={(e) => e.button === 1 && e.preventDefault()}
                onAuxClick={(e) => e.button === 1 && closeTab(x.id)}
              >
                {x.scan?.status === "running" || x.search?.running ? (
                  <span class="spinner" role="img" aria-label={t(x.search?.running ? "searching" : "scanning")} />
                ) : onAppFavorites(x) ? (
                  <Glyph name="tiles" />
                ) : serverOf(x) !== null ? (
                  <Glyph name="network" />
                ) : x.query ? (
                  <Glyph name="search" />
                ) : (
                  <FileIcon icon={x.place ? placeIcon(x.place) : { kind: onDrives(x) ? "pc" : "folder" }} />
                )}
                <span class="text">{name}</span>
              </button>
              <button class="close" aria-label={t("closeTab")} title={`${t("closeTab")} (${shortcut("Ctrl+W")})`} onClick={() => closeTab(x.id)}>
                <Glyph name="close" />
              </button>
            </div>
          );
        })}
        {comparisons.value.map(({ id, files: pair, dirty, folders, merge }) => {
          const files = merge ? [pair[0], merge.base, pair[1]] : pair;
          const title = files.map(f => f.path.startsWith("\0") ? f.name : f.path).join(" ↔ ");
          const on = selectedTabId.value === id;
          return <div key={id} data-id={id} class={`tab comparison-tab${on ? " on" : ""}`}>
            <button role="tab" aria-selected={on} title={title} onClick={() => selectTab(id)}
              onMouseDown={e => e.button === 1 && e.preventDefault()} onAuxClick={e => e.button === 1 && closeTab(id)}>
              <Glyph name={folders ? "folder" : "compare"} />
              <span class="text">{dirty && "● "}{files.map(f => f.name).join(" ↔ ")}</span>
            </button>
            <button class="close" aria-label={t("closeTab")} title={`${t("closeTab")} (${shortcut("Ctrl+W")})`} onClick={() => closeTab(id)}>
              <Glyph name="close" />
            </button>
          </div>;
        })}
      </div>
      {overflows && scroll("right", t("scrollTabsRight"), 1)}
      <button id="new-tab" class="icon" aria-label={t("newTab")} title={`${t("newTab")} (${shortcut("Ctrl+T")})`} onClick={() => void newTab()}>
        <Glyph name="add" />
      </button>
      <div class="drag" data-tauri-drag-region />
      {OS === "windows" && <WindowButtons maximized={maximized} />}
    </div>
  );
}

function WindowButtons({ maximized }: { maximized: boolean }) {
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
