import { signal } from "@preact/signals";
import { useEffect, useLayoutEffect, useRef } from "preact/hooks";
import type { Row } from "../api";
import { t } from "../i18n";
import {
  askNewFolder, askRename, askTrash, clipboard, favorites, getTab, newTab, openRow, paste, reload, toClipboard,
  toggleFavorite,
} from "../store";

type Item = { label: string; keys?: string; run: () => unknown; disabled?: boolean };
const menu = signal<{ x: number; y: number; items: Item[] } | null>(null);

export function openMenu(e: MouseEvent, id: number, row: Row | null) {
  e.preventDefault();
  const one = getTab(id)?.selected.size === 1;
  const starred = row !== null && favorites.peek().some((f) => f.path === row.path);
  const items: Item[] = row
    ? [
        { label: t("open"), keys: "Enter", run: () => openRow(id, row) },
        ...(row.folder
          ? [
              { label: t("openNewTab"), run: () => newTab(row.path) },
              { label: t(starred ? "removeFavorite" : "addFavorite"), run: () => toggleFavorite(row.path) },
            ]
          : []),
        { label: t("cut"), keys: "Ctrl+X", run: () => toClipboard(id, "move") },
        { label: t("copy"), keys: "Ctrl+C", run: () => toClipboard(id, "copy") },
        { label: t("rename"), keys: "F2", run: () => askRename(id), disabled: !one },
        { label: t("trash"), keys: "Delete", run: () => askTrash(id) },
      ]
    : [
        { label: t("newFolder"), keys: "Ctrl+Shift+N", run: () => askNewFolder(id) },
        { label: t("paste"), keys: "Ctrl+V", run: () => paste(id), disabled: !clipboard.peek() },
        { label: t("refresh"), keys: "F5", run: () => reload(id) },
      ];
  menu.value = { x: e.clientX, y: e.clientY, items };
}

export function Menu() {
  const box = useRef<HTMLDivElement>(null);
  const open = menu.value;
  const close = () => {
    menu.value = null;
    document.getElementById("list")?.focus();
  };

  useLayoutEffect(() => {
    const el = box.current;
    if (!open || !el) return;
    el.style.left = `${Math.max(4, Math.min(open.x, innerWidth - el.offsetWidth - 4))}px`;
    el.style.top = `${Math.max(4, Math.min(open.y, innerHeight - el.offsetHeight - 4))}px`;
    el.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const outside = (e: Event) => {
      if (!box.current?.contains(e.target as Node)) menu.value = null;
    };
    window.addEventListener("mousedown", outside, true);
    window.addEventListener("blur", outside);
    return () => {
      window.removeEventListener("mousedown", outside, true);
      window.removeEventListener("blur", outside);
    };
  }, [open]);

  if (!open) return null;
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
        } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
          e.preventDefault();
          const all = [...box.current!.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")];
          const at = all.indexOf(document.activeElement as HTMLButtonElement);
          all[(at + (e.key === "ArrowDown" ? 1 : -1) + all.length) % all.length]?.focus();
        }
      }}
    >
      {open.items.map((item) => (
        <button
          key={item.label}
          role="menuitem"
          disabled={item.disabled}
          onClick={() => {
            close();
            void item.run();
          }}
        >
          <span>{item.label}</span>
          <kbd>{item.keys}</kbd>
        </button>
      ))}
    </div>
  );
}
