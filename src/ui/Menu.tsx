import { signal } from "@preact/signals";
import { useEffect, useLayoutEffect, useRef } from "preact/hooks";
import type { PathKey, Row } from "../api";
import { t } from "../i18n";
import {
  askTrash, clipboard, compress, copyPath, copyPaths, createFolder, createFolderIn, createTextFile, extract, fail, favorites, getTab, history,
  inFolder, isFixed, navigate, newTab, newWindow, openLocation, openRow, openTerminal, paste, placeAt, placeProperties, placeShellMenu, reload, shellMenu, showProperties, startRename,
  startRenamePlace, THIS_PC, toClipboard, toggleFavorite, undo,
} from "../store";
import type { Section } from "../store";
import { sortItems, viewItems } from "./commands";
import type { Item } from "./commands";
import { Glyph } from "./Icon";
import { tagItems } from "../tags";

type Open = {
  x: number;
  y: number;
  items: Item[];
  strip?: Item[];
  /** The button that toggles the menu. */
  anchor?: HTMLElement;
  /** What was clicked. It is marked, and gets the focus back. */
  on?: HTMLElement;
  closed?: () => void;
};
const menu = signal<Open | null>(null);

/** Opens a menu below its button, or closes it if it is already open. */
export function dropDown(anchor: HTMLElement, items: Item[]) {
  if (menu.peek()?.anchor === anchor) return close();
  const { left, bottom } = anchor.getBoundingClientRect();
  menu.value = { x: left, y: bottom + 4, items, anchor };
}

/** `closed` runs last, whether or not an item was chosen. */
export function openAt(x: number, y: number, items: Item[], closed?: () => void, on?: HTMLElement) {
  menu.value = { x, y, items, closed, on };
}

function historyItems(): Item[] {
  const { undo: last, redo: next } = history.peek();
  const items: Item[] = [];
  if (last) items.push({ label: t("undoOf", t(`change_${last}`)), icon: "undo", keys: "Ctrl+Z", run: () => undo(false) });
  if (next) items.push({ label: t("redoOf", t(`change_${next}`)), icon: "redo", keys: "Ctrl+Y", run: () => undo(true) });
  return items;
}

function folderItems(path: PathKey, id: number): Item[] {
  const starred = favorites.peek().some((f) => f.path === path);
  return [
    { label: t("openNewTab"), icon: "newTab", run: () => newTab(path) },
    { label: t("openNewWindow"), icon: "newWindow", run: () => newWindow(path) },
    { label: t("openTerminal"), icon: "terminal", run: () => openTerminal(id, path) },
    {
      label: t(starred ? "removeFavorite" : "addFavorite"), icon: starred ? "unpin" : "pin",
      run: () => toggleFavorite(path), line: true,
    },
  ];
}

/**
 * For a folder in the navigation pane. No keys are shown: those are for the
 * selection in the list.
 */
export async function openPlaceMenu(
  e: MouseEvent, id: number, path: PathKey, section: Section, branch?: { open: boolean; toggle: () => void },
) {
  if (e.target instanceof HTMLInputElement) return;
  e.preventDefault();
  const { clientX: x, clientY: y, shiftKey } = e;
  const on = (e.currentTarget as HTMLElement).querySelector<HTMLElement>(".place") ?? undefined;
  const place = await placeAt(path).catch(fail);
  if (!place) return;
  if (shiftKey) return placeShellMenu(id, place, section, x, y, true);
  const last: Item[] = [
    { label: t("properties"), icon: "wrench", run: () => placeProperties(place), line: true },
    { label: t("moreOptions"), icon: "more", run: () => placeShellMenu(id, place, section, x, y), line: true },
  ];
  const first: Item[] = [{ label: t("open"), icon: "open", run: () => navigate(id, path) }];
  if (branch) {
    first.unshift({
      label: t(branch.open ? "collapse" : "expand"), icon: branch.open ? "up" : "down", run: branch.toggle,
    });
  }
  if (path === THIS_PC) {
    first.push(
      { label: t("openNewTab"), icon: "newTab", run: () => newTab(path) },
      { label: t("openNewWindow"), icon: "newWindow", run: () => newWindow(path) },
    );
    menu.value = { x, y, on, items: [...first, ...last] };
    return;
  }
  const fixed = isFixed(place);
  menu.value = {
    x, y, on,
    strip: [
      { label: t("cut"), icon: "cut", run: () => toClipboard(id, "move", [path]), disabled: fixed },
      { label: t("copy"), icon: "copy", run: () => toClipboard(id, "copy", [path]), disabled: place.parent === null },
      { label: t("paste"), icon: "paste", run: () => paste(id, path), disabled: !clipboard.peek() },
      { label: t("rename"), icon: "rename", run: () => startRenamePlace(place, section), disabled: fixed },
      { label: t("trash"), icon: "trash", run: () => askTrash(id, [path]), disabled: fixed },
    ],
    items: [
      ...first,
      ...folderItems(path, id),
      { label: t("newFolder"), icon: "add", run: () => createFolderIn(id, path), line: true },
      { label: t("copyPath"), icon: "path", run: () => copyPath(place) },
      ...last,
    ],
  };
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
  const tab = getTab(id);
  if (!row) {
    const folder = tab !== undefined && inFolder(tab);
    menu.value = {
      ...at,
      items: [
        { label: t("newFolder"), icon: "add", keys: "Ctrl+Shift+N", run: () => createFolder(id), disabled: !folder },
        { label: t("newTextFile"), icon: "textFile", run: () => createTextFile(id), disabled: !folder },
        {
          label: t("paste"), icon: "paste", keys: "Ctrl+V", run: () => paste(id),
          disabled: !folder || !clipboard.peek(),
        },
        ...historyItems(),
        { label: t("openTerminal"), icon: "terminal", run: () => openTerminal(id), disabled: !folder, line: true },
        { label: t("refresh"), icon: "refresh", keys: "F5", run: () => reload(id, undefined, true) },
        ...(folder ? last : []),
      ],
    };
    return;
  }
  const one = tab?.selected.size === 1;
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
      ...(tab?.query && one
        ? [{ label: t("openLocation"), icon: "location" as const, run: () => openLocation(id, row.path).catch(fail) }]
        : []),
      ...(row.folder ? folderItems(row.path, id) : []),
      ...(one && !row.folder && row.ext === "zip"
        ? [{ label: t("extractAll"), icon: "archive" as const, run: () => extract(id, row.path), line: true }]
        : []),
      { label: t("compress"), icon: "archive", run: () => compress(id), line: row.folder || row.ext !== "zip" || !one },
      { label: t("copyPath"), icon: "path", keys: "Ctrl+Shift+C", run: () => copyPaths(id) },
      { label: t("tags"), icon: "tag", run: () => tagItems(id).then((items) => openAt(at.x, at.y, items), fail) },
      ...last,
    ],
  };
}

export const openSort = (anchor: HTMLElement, id: number) => dropDown(anchor, sortItems(id));
export const openView = (anchor: HTMLElement) => dropDown(anchor, viewItems());

function close() {
  const { anchor, on } = menu.peek() ?? {};
  menu.value = null;
  (anchor ?? on ?? document.getElementById("list"))?.focus();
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

  useLayoutEffect(() => {
    open?.on?.setAttribute("data-menu", "");
    return () => open?.on?.removeAttribute("data-menu");
  }, [open]);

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
  const icons = open.items.some((x) => x.icon || x.dot);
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
              title={item.keys ? `${item.label} (${item.keys})` : item.label} disabled={item.disabled} onClick={() => choose(item)}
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
            {icons && (
              <span class="mark">
                {item.icon ? <Glyph name={item.icon} /> : item.dot && <span class="tag-dot" style={{ background: item.dot }} />}
              </span>
            )}
            <span class={item.main ? "grow main-item" : "grow"}>{item.label}</span>
            <kbd>{item.keys}</kbd>
          </button>
        ))}
      </div>
    </div>
  );
}
