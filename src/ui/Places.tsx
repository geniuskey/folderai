import { useEffect, useRef, useState } from "preact/hooks";
import type { Drive, PathKey, Row } from "../api";
import { dragFiles, follow } from "../drag";
import { bytes } from "../format";
import { t } from "../i18n";
import { layout } from "../layout";
import {
  activeId, askClearRecent, askTrash, driveName, endRenamePlace, favorites, foldersChanged, goBack, moveFavorite, navigate, newTab, placeName, renamingPlace,
  fail, isFixed, isRecent, onAppFavorites, showAppFavorites, showRecent, newWindow, notify, placeAt, placeProperties, reveal, settings, shownDrives, subfolders, THIS_PC, toggleFavorite,
} from "../store";
import type { Section, Tab } from "../store";
import { dropOn, FileIcon, Glyph, placeIcon, rowIcon } from "./Icon";
import type { Icon } from "./Icon";
import { openAt, openComputerMenu, openPlaceMenu, sidebarVisibilityItems } from "./Menu";
import { NameEditor } from "./NameEditor";
import { Splitter } from "./Splitter";
import { removeItem, savedItems } from "../savedItems";
import { showSearch } from "../store";
import { TagsSection } from "./Tags";

function focusNext(e: KeyboardEvent, selector: string, step: number) {
  const all = [...(e.currentTarget as HTMLElement).querySelectorAll<HTMLElement>(selector)];
  const at = all.indexOf(document.activeElement as HTMLElement);
  all[Math.max(0, Math.min(all.length - 1, at + step))]?.focus();
  e.preventDefault();
  e.stopPropagation();
}

/** Takes the place of a folder's button while its name is being edited. */
function editor(path: PathKey, section: Section, icon: Icon) {
  const edit = renamingPlace.value;
  if (edit?.place.path !== path || edit.section !== section) return null;
  return (
    <span class="place">
      <FileIcon icon={icon} />
      <NameEditor key={edit.text} text={edit.text} whole done={endRenamePlace} />
    </span>
  );
}

function SavedSearch({ item, tab }: { item: Extract<typeof savedItems.value[number], { kind: "search" }>; tab: Tab }) {
  const [place, setPlace] = useState<Awaited<ReturnType<typeof placeAt>> | null>(null);
  useEffect(() => {
    if (item.folder || item.path === THIS_PC) return;
    let active = true;
    void placeAt(item.path).then(result => { if (active) setPlace(result); }).catch(() => {});
    return () => { active = false; };
  }, [item.path, item.folder]);
  const folder = item.path === THIS_PC ? t("thisPc") : item.folder || (place && placeName(place));
  return <button class="place" title={[item.query, item.display || place?.display || folder].filter(Boolean).join("\n")}
    onClick={() => void showSearch(tab.id, item.path, item.query).catch(fail)}>
    <Glyph name="search" /><span class="text">{item.name}{folder && ` · ${folder}`}</span>
  </button>;
}

export function Sidebar({ tab }: { tab: Tab }) {
  const { showRecentShortcut, showAppFavoritesShortcut, showThisPc, showTags } = layout.value;
  return (
    <div class="sidebar">
      <nav
        aria-label={t("navigation")}
        tabIndex={-1}
        onContextMenu={(e) => {
          if (e.defaultPrevented || e.target instanceof HTMLInputElement) return;
          e.preventDefault();
          openAt(e.clientX, e.clientY, sidebarVisibilityItems(), undefined, e.currentTarget);
        }}
        onKeyDown={(e) => {
          if (e.altKey || e.ctrlKey || e.target instanceof HTMLInputElement) return;
          if (e.key === "ArrowDown") focusNext(e, "button.place", 1);
          else if (e.key === "ArrowUp") focusNext(e, "button.place", -1);
          else if (e.key === "Home") focusNext(e, "button.place", -Infinity);
          else if (e.key === "End") focusNext(e, "button.place", Infinity);
        }}
      >
        <ul id="recent">
          {showRecentShortcut && <li>
            <div class={isRecent(tab.query) ? "entry on" : "entry"}>
              <button
                class="place" aria-current={isRecent(tab.query) ? "page" : undefined}
                onClick={() => void showRecent(tab.id).catch(fail)}
                onContextMenu={(e) => {
                  e.preventDefault();
                  openAt(e.clientX, e.clientY, [
                    { label: t("open"), icon: "open", main: true, run: () => showRecent(tab.id).catch(fail) },
                    { label: t("clearRecent"), icon: "history", run: askClearRecent, line: true },
                  ], undefined, e.currentTarget);
                }}
              >
                <span class="glyph-icon"><Glyph name="history" /></span>
                <span class="text">{t("recentItems")}</span>
              </button>
            </div>
          </li>}
          {showAppFavoritesShortcut && <li>
            <div class={onAppFavorites(tab) ? "entry on" : "entry"}>
              <button class="place" aria-current={onAppFavorites(tab) ? "page" : undefined}
                onClick={() => void showAppFavorites(tab.id).catch(fail)}>
                <span class="glyph-icon"><Glyph name="tiles" /></span>
                <span class="text">{t("appFavorites")}</span>
              </button>
            </div>
          </li>}
        </ul>
        <ul id="favorites" aria-label={t("favorites")}>
          {savedItems.value.map(item => item.kind === "search" && (
            <li key={item.key}><div class="entry">
              <SavedSearch item={item} tab={tab} />
              <button class="pin" title={t("removeFavorite")} aria-label={t("removeFavorite") + " " + item.name} onClick={() => removeItem(item.key)}><Glyph name="pinnedFill" /><Glyph name="pinned" /></button>
            </div></li>
          ))}
          {favorites.value.map((f, i) => (
            <Branch key={f.path} tab={tab} path={f.path} name={placeName(f)} icon={placeIcon(f)} level={0} section="favorites" favorite={i} title={f.display} />
          ))}
        </ul>
        {showThisPc && <>
          <hr />
          <ul id="drives">
            <Branch tab={tab} path={THIS_PC} name={t("thisPc")} icon={{ kind: "pc", folder: true }} level={0} />
          </ul>
        </>}
        {showTags && <TagsSection tab={tab} />}
      </nav>
      <Splitter size="side" />
    </div>
  );
}

/** Dragging a favorite moves it among the others. */
function dragFavorite(e: MouseEvent, path: PathKey, dragged: () => void) {
  const list = document.getElementById("favorites")!;
  const entry = (e.currentTarget as HTMLElement).closest(".entry")!;
  let before: PathKey | null | undefined;
  const hide = () => {
    before = undefined;
    list.removeAttribute("data-insert");
  };
  follow(e, {
    drag() {
      dragged();
      entry.setAttribute("data-moving", "");
      return true;
    },
    move({ clientX: x, clientY: y }) {
      const items = [...list.querySelectorAll("[data-favorite]")].map((el) => el.parentElement!.getBoundingClientRect());
      const box = list.getBoundingClientRect();
      if (!items.length || x < box.left || x > box.right || y < box.top - 16 || y > box.bottom + 16) return hide();
      const index = items.filter((b) => (b.top + b.bottom) / 2 < y).length;
      before = favorites.peek()[index]?.path ?? null;
      const line = index > 0 ? items[index - 1].bottom : items[0].top;
      list.style.setProperty("--insert", `${line - box.top}px`);
      list.setAttribute("data-insert", "");
    },
    end() {
      entry.removeAttribute("data-moving");
      const to = before;
      hide();
      if (to !== undefined) void moveFavorite(path, to);
    },
  });
}

async function trashPlace(id: number, path: PathKey, permanent: boolean) {
  const place = await placeAt(path).catch(fail);
  if (!place) return;
  if (isFixed(place)) notify(t("fixedPlace"));
  else askTrash(id, [path], permanent);
}

type BranchProps = {
  tab: Tab; path: PathKey; name: string; icon: Icon; level: number; drive?: Drive;
  section?: Section;
  title?: string;
  /** Its place among the favorites, when it is one rather than a folder inside one. */
  favorite?: number;
};

function Branch({ tab, path, name, icon, level, drive, section = "tree", favorite, title = name }: BranchProps) {
  const used = drive?.total && drive.free !== null ? 1 - drive.free / drive.total : null;
  const pc = path === THIS_PC;
  const [open, setOpen] = useState(pc);
  const [folders, setFolders] = useState<Row[] | null>(null);
  const changed = foldersChanged.value;
  const here = path === tab.path;
  const expandable = pc || folders === null || folders.length > 0;
  const entry = useRef<HTMLDivElement>(null);
  const skipClick = useRef(false);
  // Only the tree under This PC follows the folder that is open.
  const tree = section === "tree";
  const follows = tree && (settings.value?.expandToFolder ?? false);
  // Drives stay put, and so do favorites.
  const movable = level >= (tree ? 2 : 1);
  const above = !here && (pc || (tab.place?.crumbs.some((c) => c.path === path) ?? false));
  const asked = reveal.value;

  useEffect(() => {
    if (follows && above) setOpen(true);
  }, [follows, above, tab.path]);

  useEffect(() => {
    if (follows && here) entry.current!.scrollIntoView({ block: "nearest" });
  }, [follows, here]);

  // Ctrl+Shift+E opens the way down to this folder, whatever the setting.
  useEffect(() => {
    if (!asked || !tree) return;
    if (above) setOpen(true);
    if (!here) return;
    // The folders above it may have only just opened.
    const timer = window.setTimeout(() => {
      entry.current?.scrollIntoView({ block: "nearest" });
      entry.current?.querySelector<HTMLElement>("button.place")?.focus();
    }, 50);
    return () => clearTimeout(timer);
  }, [asked]);

  useEffect(() => {
    if (!open || pc) return;
    let dropped = false;
    subfolders(path).then(
      (found) => !dropped && setFolders(found),
      () => !dropped && setFolders([]),
    );
    return () => {
      dropped = true;
    };
  }, [open, path, changed]);

  return (
    <li>
      <div
        ref={entry}
        class={here ? "entry on" : "entry"} data-favorite={favorite}
        style={{ paddingLeft: `${level * 14}px` }}
        onContextMenu={(e) => {
          const branch = expandable ? { open, toggle: () => setOpen(!open) } : undefined;
          void openPlaceMenu(e, tab.id, path, section, branch);
        }}
        {...dropOn(path, name)}
      >
        <button
          class="expand" tabIndex={-1} disabled={!expandable}
          aria-label={`${t(open ? "collapse" : "expand")}: ${name}`}
          onClick={() => setOpen(!open)}
        >
          {expandable && <Glyph name={open ? "down" : "right"} />}
        </button>
        {editor(path, section, icon) ?? (
          <button
            class="place" title={used === null ? title : `${name}
${t("freeOf", bytes(drive!.free!), bytes(drive!.total!))}`}
            aria-expanded={expandable ? open : undefined}
            aria-current={here ? "page" : undefined}
            onMouseDown={(e) => {
              skipClick.current = false;
              if (favorite !== undefined) {
                if (e.button === 0) dragFavorite(e, path, () => (skipClick.current = true));
                return;
              }
              if (!movable || (e.button !== 0 && e.button !== 2)) return;
              const drag = () => {
                void dragFiles([path]);
                return false;
              };
              follow(e, { drag, end: () => {} });
            }}
            onClick={() => !skipClick.current && void navigate(tab.id, path)}
            onAuxClick={(e) => e.button === 1 && void newTab(path)}
            onDblClick={() => expandable && setOpen(true)}
            onKeyDown={(e) => {
              if (e.key === "Delete" && !e.altKey && !e.ctrlKey && movable) {
                e.preventDefault();
                e.stopPropagation();
                void trashPlace(tab.id, path, e.shiftKey);
                return;
              }
              if (e.altKey || e.ctrlKey) return;
              // As in Explorer: Right opens a folder, then goes into it; Left closes it, then goes up.
              const item = e.currentTarget.closest("li")!;
              const handled = () => {
                e.preventDefault();
                e.stopPropagation();
              };
              if (e.key === "ArrowRight" && expandable) {
                handled();
                if (!open) setOpen(true);
                else item.querySelector<HTMLElement>(":scope > ul > li > .entry button.place")?.focus();
              } else if (e.key === "ArrowLeft") {
                handled();
                if (open && expandable) setOpen(false);
                else item.parentElement?.closest("li")?.querySelector<HTMLElement>(":scope > .entry button.place")?.focus();
              } else if ((e.code === "NumpadAdd" || e.code === "NumpadSubtract") && expandable) {
                handled();
                setOpen(e.code === "NumpadAdd");
              }
            }}
          >
            <FileIcon icon={icon} />
            <span class="text">{name}</span>
            {used !== null && (
              <span class={used > 0.9 ? "usage side full" : "usage side"} aria-hidden="true">
                <i style={{ width: `${used * 100}%` }} />
              </span>
            )}
          </button>
        )}
        {favorite !== undefined && (
          <button
            class="pin" aria-label={`${t("removeFavorite")}: ${name}`} title={t("removeFavorite")}
            onClick={() => void toggleFavorite(path)}
          >
            <Glyph name="pinnedFill" /><Glyph name="pinned" />
          </button>
        )}
      </div>
      {open && (
        <ul>
          {pc
            ? shownDrives().map((d) => (
                <Branch
                  key={d.path} tab={tab} path={d.path} name={driveName(d)} level={level + 1} drive={d}
                  icon={placeIcon({ path: d.path, known: null, parent: null })}
                />
              ))
            : folders?.map((f) => (
                <Branch key={f.path} tab={tab} path={f.path} name={f.name} icon={rowIcon(f)} level={level + 1} section={section} />
              ))}
        </ul>
      )}
    </li>
  );
}

/** Explorer's "This PC" page. */
export function Drives({ tab }: { tab: Tab }) {
  return (
    <section
      id={activeId.value === tab.id ? "list" : undefined}
      class="this-pc"
      tabIndex={-1}
      aria-label={t("thisPc")}
      onContextMenu={(e) => openComputerMenu(e, tab.id)}
      onKeyDown={(e) => {
        if (e.altKey || e.ctrlKey) return;
        if (e.key === "ArrowRight" || e.key === "ArrowDown") focusNext(e, ".drive", 1);
        else if (e.key === "ArrowLeft" || e.key === "ArrowUp") focusNext(e, ".drive", -1);
        else if (e.key === "Backspace") void goBack(tab.id);
      }}
    >
      <h2>{t("drivesGroup")} <span class="muted">({shownDrives().length})</span></h2>
      <div class="drive-grid">
        {shownDrives().map((d) => {
          const used = d.total && d.free !== null ? 1 - d.free / d.total : null;
          const open = (e?: MouseEvent) =>
            void (e?.altKey ? placeAt(d.path).then(placeProperties) : e?.ctrlKey ? newWindow(d.path) : navigate(tab.id, d.path));
          return (
            <button
              key={d.path}
              class="drive"
              data-drive={d.path}
              {...dropOn(d.path, driveName(d))}
              onDblClick={open}
              // Like Explorer, a mouse click only selects. Enter has no click count.
              onClick={(e) => e.detail === 0 && open()}
              onAuxClick={(e) => e.button === 1 && void newTab(d.path)}
              onContextMenu={(e) => void openPlaceMenu(e, tab.id, d.path, "tree")}
            >
              <FileIcon icon={placeIcon({ path: d.path, known: null, parent: null })} size={48} />
              <span class="drive-info">
                <span class="text">{driveName(d)}</span>
                {used !== null && (
                  <>
                    <span class={used > 0.9 ? "usage full" : "usage"} aria-hidden="true">
                      <i style={{ width: `${used * 100}%` }} />
                    </span>
                    <small>{t("freeOf", bytes(d.free!), bytes(d.total!))}</small>
                  </>
                )}
              </span>
            </button>
          );
        })}
      </div>
    </section>
  );
}
