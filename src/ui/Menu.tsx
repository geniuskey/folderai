import { signal } from "@preact/signals";
import { useEffect, useLayoutEffect, useRef } from "preact/hooks";
import type { Row } from "../api";
import { t } from "../i18n";
import {
  askTrash, clipboard, createFolder, favorites, getTab, history, newTab, openRow, paste, reload, shellMenu, showProperties,
  startRename, toClipboard,
  toggleFavorite, undo,
} from "../store";
import { sortItems, viewItems } from "./commands";
import type { Item } from "./commands";
import { Glyph } from "./Icon";

type Open = { x: number; y: number; items: Item[]; strip?: Item[]; anchor?: HTMLElement; closed?: () => void };
const menu = signal<Open | null>(null);

/** Opens a menu below its button, or closes it if it is already open. */
export function dropDown(anchor: HTMLElement, items: Item[]) {
  if (menu.peek()?.anchor === anchor) return close();
  const { left, bottom } = anchor.getBoundingClientRect();
  menu.value = { x: left, y: bottom + 4, items, anchor };
}

/** `closed` runs last, whether or not an item was chosen. */
export function openAt(x: number, y: number, items: Item[], closed: () => void) {
  menu.value = { x, y, items, closed };
}

function historyItems(): Item[] {
  const { undo: last, redo: next } = history.peek();
  const items: Item[] = [];
  if (last) items.push({ label: t("undoOf", t(`change_${last}`)), icon: "undo", keys: "Ctrl+Z", run: () => undo(false) });
  if (next) items.push({ label: t("redoOf", t(`change_${next}`)), icon: "redo", keys: "Ctrl+Y", run: () => undo(true) });
  return items;
}

export function openMenu(e: MouseEvent, id: number, row: Row | null) {
  e.preventDefault();
  const at = { x: e.clientX, y: e.clientY };
  // As in Explorer, Shift goes straight to the full menu.
  if (e.shiftKey) return void shellMenu(id, at.x, at.y, true);
  const last: Item[] = [
    { label: t("properties"), icon: "wrench", keys: "Alt+Enter", run: () => showProperties(id), line: true },
    { label: t("moreOptions"), icon: "more", keys: "Shift+F10", run: () => shellMenu(id, at.x, at.y), line: true },
  ];
  if (!row) {
    menu.value = {
      ...at,
      items: [
        { label: t("newFolder"), icon: "add", keys: "Ctrl+Shift+N", run: () => createFolder(id) },
        { label: t("paste"), icon: "paste", keys: "Ctrl+V", run: () => paste(id), disabled: !clipboard.peek() },
        ...historyItems(),
        { label: t("refresh"), icon: "refresh", keys: "F5", run: () => reload(id), line: true },
        ...last,
      ],
    };
    return;
  }
  const one = getTab(id)?.selected.size === 1;
  const starred = favorites.peek().some((f) => f.path === row.path);
  const forFolder: Item[] = [
    { label: t("openNewTab"), icon: "newTab", run: () => newTab(row.path) },
    {
      label: t(starred ? "removeFavorite" : "addFavorite"), icon: starred ? "unpin" : "pin",
      run: () => toggleFavorite(row.path), line: true,
    },
  ];
  menu.value = {
    ...at,
    strip: [
      { label: t("cut"), icon: "cut", keys: "Ctrl+X", run: () => toClipboard(id, "move") },
      { label: t("copy"), icon: "copy", keys: "Ctrl+C", run: () => toClipboard(id, "copy") },
      { label: t("rename"), icon: "rename", keys: "F2", run: () => startRename(id), disabled: !one },
      { label: t("trash"), icon: "trash", keys: "Delete", run: () => askTrash(id) },
    ],
    items: [
      { label: t("open"), icon: "open", keys: "Enter", run: () => openRow(id, row) },
      ...(row.folder ? forFolder : []),
      ...last,
    ],
  };
}

export const openSort = (anchor: HTMLElement, id: number) => dropDown(anchor, sortItems(id));
export const openView = (anchor: HTMLElement) => dropDown(anchor, viewItems());

function close() {
  const anchor = menu.peek()?.anchor;
  menu.value = null;
  (anchor ?? document.getElementById("list"))?.focus();
}

export function Menu() {
  const box = useRef<HTMLDivElement>(null);
  const open = menu.value;

  useLayoutEffect(() => {
    const el = box.current;
    if (!open || !el) return;
    el.style.left = `${Math.max(4, Math.min(open.x, innerWidth - el.offsetWidth - 4))}px`;
    el.style.top = `${Math.max(4, Math.min(open.y, innerHeight - el.offsetHeight - 4))}px`;
    // Never start on the strip: Enter must not cut or delete by accident.
    el.querySelector<HTMLButtonElement>(".items button:not(:disabled)")?.focus();
  }, [open]);

  useLayoutEffect(() => open?.closed, [open]);

  useEffect(() => {
    if (!open) return;
    const outside = (e: Event) => {
      const within = (el?: HTMLElement | null) => e.type !== "blur" && el?.contains(e.target as Node);
      if (!within(box.current) && !within(open.anchor)) menu.value = null;
    };
    window.addEventListener("mousedown", outside, true);
    window.addEventListener("blur", outside);
    return () => {
      window.removeEventListener("mousedown", outside, true);
      window.removeEventListener("blur", outside);
    };
  }, [open]);

  if (!open) return null;
  const choose = (item: Item) => {
    close();
    void item.run();
  };
  const checks = open.items.some((x) => x.checked !== undefined);
  const icons = open.items.some((x) => x.icon);
  return (
    <div
      ref={box}
      class="menu"
      role="menu"
      onContextMenu={(e) => e.preventDefault()}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Escape" || e.key === "Tab") {
          e.preventDefault();
          close();
          return;
        }
        const step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[e.key];
        if (!step) return;
        e.preventDefault();
        const all = [...box.current!.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")];
        const at = all.indexOf(document.activeElement as HTMLButtonElement);
        all[(at + step + all.length) % all.length]?.focus();
      }}
    >
      {open.strip && (
        <div class="strip">
          {open.strip.map((item) => (
            <button
              key={item.label} class="icon" role="menuitem" aria-label={item.label}
              title={`${item.label} (${item.keys})`} disabled={item.disabled} onClick={() => choose(item)}
            >
              <Glyph name={item.icon!} />
            </button>
          ))}
        </div>
      )}
      <div class="items">
        {open.items.map((item) => (
          <button
            key={item.label}
            class={item.line ? "lined" : ""}
            role={item.checked === undefined ? "menuitem" : "menuitemcheckbox"}
            aria-checked={item.checked}
            disabled={item.disabled}
            onClick={() => choose(item)}
          >
            {checks && <span class="mark">{item.checked && <Glyph name="check" />}</span>}
            {icons && <span class="mark">{item.icon && <Glyph name={item.icon} />}</span>}
            <span class={item.main ? "grow main-item" : "grow"}>{item.label}</span>
            <kbd>{item.keys}</kbd>
          </button>
        ))}
      </div>
    </div>
  );
}
