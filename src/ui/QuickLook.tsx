import { signal } from "@preact/signals";
import { useEffect, useLayoutEffect, useRef } from "preact/hooks";
import { api } from "../api";
import type { PathKey, Row } from "../api";
import { dateTime, number, sizeCell } from "../format";
import { t } from "../i18n";
import { position, stepSelected, STEPS } from "../quickLook";
import { focusPane } from "../split";
import { dialog, onDrives, openPreview, openRow, openWith, select, tabs } from "../store";
import { FileIcon, Glyph, rowIcon } from "./Icon";
import { useRow } from "./Details";
import { Viewer } from "./lazy";
import { cursorRow, genie, genieBack, iconIn } from "../motion";

/** The tab whose focused item is shown, while it stays in the folder it was opened in. */
const shown = signal<{ tab: number; path: PathKey } | null>(null);
/** The list that had the keyboard, which gets it back. */
let returnTo: HTMLElement | null = null;

/** Like Quick Look on a Mac: the focused item, large, over the window. Several selected items are shown one by one. */
export function openQuickLook(id: number, from?: HTMLElement) {
  const tab = tabs.peek().find((x) => x.id === id);
  if (!tab || tab.total === 0 || onDrives(tab)) return;
  if (!tab.selected.has(tab.cursor)) select(id, tab.cursor, "one");
  returnTo = from ?? document.getElementById("list");
  shown.value = { tab: id, path: tab.path };
}

/** Items that are not in the tab's list, such as search results gathered elsewhere, shown one by one. */
const listed = signal<{ tab: number; rows: Row[]; at: number } | null>(null);

/** Shows `rows[at]`, with the arrow keys moving through `rows`. */
export function openQuickLookList(tab: number, rows: Row[], at: number, from?: HTMLElement) {
  if (!rows.length) return;
  returnTo = from ?? (document.activeElement as HTMLElement | null);
  shown.value = null;
  listed.value = { tab, rows, at: Math.min(Math.max(at, 0), rows.length - 1) };
}

export const quickLookOn = (id: number) => shown.value?.tab === id;

/** The icon of the item shown, in the list it was opened from, which the sheet grows out of and goes back into. */
function origin(): Element | null {
  const row = cursorRow(returnTo) ?? returnTo;
  if (!row?.isConnected) return null;
  // Not a whole list, only one of its items.
  const { height } = row.getBoundingClientRect();
  return height > 0 && height <= 160 ? (iconIn(row) ?? row) : null;
}

/** Grows the sheet out of the item's icon each time it is shown. */
function useGenie(visible: boolean) {
  const backdrop = useRef<HTMLDivElement>(null);
  const sheet = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    if (!visible) return;
    const anims = genie(backdrop.current, sheet.current, origin());
    void anims[0]?.finished.then(() => anims.forEach((anim) => anim.cancel()), () => {});
  }, [visible]);
  return { backdrop, sheet };
}

export function closeQuickLook(refocus = true) {
  if (!shown.peek() && !listed.peek()) return;
  genieBack(document.querySelector(".quick-look"), document.querySelector(".quick-look-backdrop"), origin());
  shown.value = null;
  listed.value = null;
  if (refocus) (returnTo?.isConnected ? returnTo : document.getElementById("list"))?.focus();
  returnTo = null;
}

const halt = (e: Event) => {
  e.preventDefault();
  e.stopPropagation();
};

export function QuickLook() {
  return listed.value ? <ListLook /> : <TabLook />;
}

function ListLook() {
  const open = listed.value!;
  const row = open.rows[open.at];
  const gone = !tabs.value.some((x) => x.id === open.tab) || !!dialog.value;

  useEffect(() => {
    if (gone) closeQuickLook(!dialog.peek());
  }, [gone]);
  const { backdrop, sheet } = useGenie(!gone);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement;
      const typing = target instanceof HTMLInputElement || target instanceof HTMLButtonElement || target instanceof HTMLTextAreaElement ||
        target instanceof HTMLSelectElement || target.isContentEditable;
      // The picture's menu handles its own keys.
      if (target.closest(".menu, .view-query")) return;
      if (typing && e.key !== "Escape" || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
      if (e.key === " " || e.key === "Escape") {
        halt(e);
        closeQuickLook();
      } else if (e.key === "Enter") {
        halt(e);
        closeQuickLook();
        void openRow(open.tab, row);
      } else if (e.key in STEPS) {
        halt(e);
        const last = open.rows.length - 1;
        const step = STEPS[e.key];
        const at = step === "first" ? 0 : step === "last" ? last : Math.min(Math.max(open.at + (step === "next" ? 1 : -1), 0), last);
        listed.value = { ...open, at };
      }
    };
    addEventListener("keydown", onKey, true);
    return () => removeEventListener("keydown", onKey, true);
  }, [open, row]);

  if (gone) return null;
  const run = (action: () => unknown) => () => {
    closeQuickLook();
    void action();
  };
  return (
    <div ref={backdrop} class="quick-look-backdrop" onMouseDown={(e) => e.target === e.currentTarget && closeQuickLook()}>
      <section ref={sheet} class="quick-look" role="dialog" aria-label={t("quickLook")}>
        <header>
          <FileIcon icon={rowIcon(row)} />
          <div class="quick-look-title grow">
            <strong class="text" title={row.path}>{row.name}</strong>
            <small class="muted">{[sizeCell(row.size), dateTime(row.modified)].filter(Boolean).join(" · ")}</small>
          </div>
          <span id="quick-look-position" class="muted">{`${number(open.at + 1)} / ${number(open.rows.length)}`}</span>
          <button id="quick-look-open" class="icon" aria-label={t("open")} title={`${t("open")} (Enter)`}
            onClick={run(() => openRow(open.tab, row))}>
            <Glyph name="launch" />
          </button>
          <button id="quick-look-open-with" class="icon" aria-label={t("openWith")} title={t("openWith")}
            onClick={run(() => openWith(open.tab, row.path))}>
            <Glyph name="openWith" />
          </button>
          <button id="quick-look-close" class="icon" aria-label={t("close")} title={`${t("close")} (Space)`} onClick={() => closeQuickLook()}>
            <Glyph name="close" />
          </button>
        </header>
        <Viewer key={row.ext === "log" ? row.path : `${row.path}|${row.modified}`} row={row} tab={open.tab} quick />
      </section>
    </div>
  );
}

function TabLook() {
  const open = shown.value;
  const tab = open ? tabs.value.find((x) => x.id === open.tab) : undefined;
  const row = useRow(tab ? tab.listing : null, tab ? tab.cursor : null);
  // The key handler reads it when a key comes.
  const current = useRef(row);
  current.current = row;
  const gone = !!open && (!tab || tab.path !== open.path || tab.total === 0 || !!dialog.value);

  useEffect(() => {
    // A dialog keeps the keyboard.
    if (gone) closeQuickLook(!dialog.peek());
  }, [gone]);
  const { backdrop, sheet } = useGenie(!!open && !!tab && !gone);

  // Ahead of the list and the window's shortcuts, which would otherwise take these keys.
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      const tab = tabs.peek().find((x) => x.id === open.tab);
      const target = e.target as HTMLElement;
      const typing = target instanceof HTMLInputElement || target instanceof HTMLButtonElement || target instanceof HTMLTextAreaElement ||
        target instanceof HTMLSelectElement || target.isContentEditable;
      const ours = target === document.body || target.closest(".list, .quick-look") !== null;
      if (target.closest(".view-query")) return;
      if (!tab || typing && e.key !== "Escape" || !ours || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
      if (e.key === " " || e.key === "Escape") {
        halt(e);
        closeQuickLook();
      } else if (e.key === "Enter") {
        halt(e);
        closeQuickLook();
        // The shown item lags the cursor for a moment after a step.
        const seen = current.current;
        const { listing, cursor } = tab;
        const row = seen?.index === cursor ? Promise.resolve(seen)
          : listing === null ? Promise.resolve(undefined) : api.listPage(listing, cursor, 1, null).then(([found]) => found);
        void row.then((found) => found && openRow(tab.id, found), () => {});
      } else if (e.key in STEPS) {
        const list = returnTo?.isConnected ? returnTo : null;
        if (tab.selected.size > 1) {
          halt(e);
          select(tab.id, stepSelected(tab.selected, tab.cursor, STEPS[e.key]), "move");
        } else if (list && !list.contains(target)) {
          // The list knows how its items are laid out, so it takes the step.
          halt(e);
          list.focus();
          list.dispatchEvent(new KeyboardEvent("keydown", { key: e.key, bubbles: true, cancelable: true }));
        }
      }
    };
    addEventListener("keydown", onKey, true);
    return () => removeEventListener("keydown", onKey, true);
  }, [open]);

  if (!open || !tab || gone) return null;
  const at = position(tab.selected, tab.cursor, tab.total);
  const file = row !== null && !row.folder;
  const run = (action: () => unknown) => () => {
    closeQuickLook();
    void action();
  };
  return (
    <div ref={backdrop} class="quick-look-backdrop" onMouseDown={(e) => e.target === e.currentTarget && closeQuickLook()}>
      <section ref={sheet} class="quick-look" role="dialog" aria-label={t("quickLook")}>
        <header>
          {row && <FileIcon icon={rowIcon(row)} />}
          <div class="quick-look-title grow">
            <strong class="text">{row?.name ?? t("loading")}</strong>
            {row && (
              <small class="muted">
                {[row.folder ? null : sizeCell(row.size), dateTime(row.modified)].filter(Boolean).join(" · ")}
              </small>
            )}
          </div>
          {at && <span id="quick-look-position" class="muted">{`${number(at[0])} / ${number(at[1])}`}</span>}
          {row && (
            <button id="quick-look-open" class="icon" aria-label={t("open")} title={`${t("open")} (Enter)`}
              onClick={run(() => openRow(tab.id, row))}>
              <Glyph name="launch" />
            </button>
          )}
          {file && (
            <button id="quick-look-open-with" class="icon" aria-label={t("openWith")} title={t("openWith")}
              onClick={run(() => openWith(tab.id, row.path))}>
              <Glyph name="openWith" />
            </button>
          )}
          <button
            id="quick-look-pane" class="icon" aria-label={t("quickLookInPane")} title={t("quickLookInPane")}
            onClick={run(() => {
              focusPane(tab.id);
              select(tab.id, tab.cursor, "one");
              openPreview();
            })}
          >
            <Glyph name="preview" />
          </button>
          <button id="quick-look-close" class="icon" aria-label={t("close")} title={`${t("close")} (Space)`} onClick={() => closeQuickLook()}>
            <Glyph name="close" />
          </button>
        </header>
        {row ? <Viewer key={row.ext === "log" ? row.path : `${row.path}|${row.modified}`} row={row} tab={tab.id} quick /> : <p class="preview-empty muted">{t("loading")}</p>}
      </section>
    </div>
  );
}
