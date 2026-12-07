import { useEffect, useId, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { InstalledApp } from "../api";
import { addAppPin, appsIn, appTileKey, appTiles, groupAppTiles, moveAppTiles, removeAppTiles, renameAppFolder, sortAppTiles } from "../appFavorites";
import type { AppFolder, AppTile } from "../appFavorites";
import { follow, scrollNear } from "../drag";
import { errorText, t } from "../i18n";
import { asError, fail } from "../store";
import type { Item } from "./commands";
import { FileIcon, Glyph } from "./Icon";
import { dropDown, openAt } from "./Menu";

/** Adds installed apps to the home screen or a folder; it stays open so several can be added in a row. */
function AppPicker({ add, close }: { add: (app: InstalledApp) => void; close: () => void }) {
  const [catalog, setCatalog] = useState<InstalledApp[] | null>(null);
  const [filter, setFilter] = useState("");
  const [error, setError] = useState("");
  const [revision, setRevision] = useState(0);
  const [active, setActive] = useState<string | null>(null);
  const dialog = useRef<HTMLDialogElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const activeOption = useRef<HTMLLIElement>(null);
  const listId = useId();
  const titleId = useId();
  useLayoutEffect(() => {
    const el = dialog.current!;
    el.showModal();
    search.current?.focus();
    return () => el.close();
  }, []);
  useEffect(() => {
    let alive = true;
    void api.installedApps(revision > 0).then(
      (items) => {
        if (alive) setCatalog(items.sort((a, b) => a.name.localeCompare(b.name)));
      },
      (e) => {
        if (!alive) return;
        const { code, detail } = asError(e);
        setError([errorText(code), detail].filter(Boolean).join(" "));
      },
    );
    return () => { alive = false; };
  }, [revision]);
  const pinned = new Set(appTiles.value.flatMap((item) => item.kind === "app" ? [item.id] : item.apps.map((app) => app.id)));
  const match = filter.trim().toLocaleLowerCase();
  const found = catalog?.filter((app) => !pinned.has(app.id) && app.name.toLocaleLowerCase().includes(match));
  const selected = found?.findIndex((app) => app.id === active) ?? -1;
  const optionId = (index: number) => `${listId}-${index}`;
  useLayoutEffect(() => {
    activeOption.current?.scrollIntoView({ block: "nearest" });
  }, [active, selected]);

  const choose = (app: InstalledApp) => {
    add(app);
    setActive(null);
    search.current?.focus();
  };
  return (
    <dialog ref={dialog} class="app-picker" aria-labelledby={titleId}
      onKeyDown={(e) => e.stopPropagation()}
      onCancel={(e) => {
        e.preventDefault();
        close();
      }}
      onClick={(e) => {
        if (e.target !== e.currentTarget) return;
        const box = e.currentTarget.getBoundingClientRect();
        if (e.clientX < box.left || e.clientX > box.right || e.clientY < box.top || e.clientY > box.bottom) close();
      }}>
      <h2 id={titleId}>{t("appAdd")}</h2>
      <div class="body">
        <header>
          <input ref={search} type="text" role="combobox" aria-autocomplete="list" autocomplete="off" spellcheck={false}
            aria-label={t("appFilter")} placeholder={t("appFilter")} value={filter}
            aria-expanded={!!found?.length} aria-controls={found?.length ? listId : undefined}
            aria-activedescendant={selected >= 0 ? optionId(selected) : undefined}
            onInput={(e) => {
              setFilter(e.currentTarget.value);
              setActive(null);
            }}
            onKeyDown={(e) => {
              if (e.isComposing || !found?.length) return;
              if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                e.preventDefault();
                const down = e.key === "ArrowDown";
                setActive((previous) => {
                  const at = found.findIndex((app) => app.id === previous);
                  const next = down ? Math.min(at + 1, found.length - 1)
                    : at < 0 ? found.length - 1 : Math.max(at - 1, 0);
                  return found[next].id;
                });
              } else if (e.key === "Enter" && selected >= 0) {
                e.preventDefault();
                choose(found[selected]);
              }
            }} />
          <button class="icon" title={t("refresh")} aria-label={t("refresh")} onClick={() => {
            setError("");
            setCatalog(null);
            setActive(null);
            setRevision((next) => next + 1);
          }}><Glyph name="refresh" /></button>
        </header>
        {error ? <p role="alert">{error}</p> : !found ? <p role="status">{t("loading")}</p> : !found.length ? (
          <p role="status">{t("appNoMatches")}</p>
        ) : (
          <ul id={listId} role="listbox" aria-label={t("appCatalog")}>
            {found.map((app, index) => (
              <li key={app.id} id={optionId(index)} role="option" aria-selected={index === selected} title={app.name}
                ref={index === selected ? activeOption : undefined}
                onMouseDown={(e) => e.preventDefault()} onClick={() => choose(app)}>
                <FileIcon icon={{ kind: "app", value: app.id }} size={22} loading="lazy" />
                <span class="text">{app.name}</span><Glyph name="add" />
              </li>
            ))}
          </ul>
        )}
      </div>
      <div class="actions">
        <button class="primary" onClick={close}>{t("close")}</button>
      </div>
    </dialog>
  );
}

type Drop = { folder: string | null; index: number; place: "before" | "after" | "inside" };
type Ghost = { tiles: AppTile[]; x: number; y: number };
type Selection = { folder: string | null; keys: Set<string> };
type Rect = { left: number; top: number; width: number; height: number };

const NONE: Selection = { folder: null, keys: new Set() };

function TileArt({ tile }: { tile: AppTile }) {
  return (
    <span class={`app-tile-art ${tile.kind}`}>
      {tile.kind === "app" ? <FileIcon icon={{ kind: "app", value: tile.id }} size={58} /> : tile.apps.slice(0, 4).map((app) => (
        <FileIcon key={app.id} icon={{ kind: "app", value: app.id }} size={21} />
      ))}
    </span>
  );
}

/** The sheet grows out of the folder's icon, its height running ahead of its width, and the backdrop and contents fade in. */
function genie(backdrop: HTMLElement | null, sheet: HTMLElement | null, from: Element | null | undefined): Animation[] {
  if (!backdrop || !sheet || !from || matchMedia("(prefers-reduced-motion: reduce)").matches) return [];
  const a = from.getBoundingClientRect();
  const b = sheet.getBoundingClientRect();
  if (!a.width || !a.height || !b.width || !b.height) return [];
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
  frames[0].backgroundColor = icon.backgroundColor;
  frames[steps].backgroundColor = page.backgroundColor;
  const timing: KeyframeAnimationOptions = { duration: 420, easing: "cubic-bezier(0.3, 0.7, 0.2, 1)", fill: "both" };
  return [
    sheet.animate(frames, timing),
    backdrop.animate({ opacity: [0, 1] }, timing),
    ...Array.from(sheet.children, (child) => child.animate([{ opacity: 0 }, { opacity: 0, offset: 0.4 }, { opacity: 1 }], timing)),
  ];
}

function sortMenu(button: HTMLElement, here: string | null) {
  dropDown(button, [
    { label: `${t("name")} (${t("ascending")})`, icon: "up", run: () => sortAppTiles(here, false) },
    { label: `${t("name")} (${t("descending")})`, icon: "down", run: () => sortAppTiles(here, true) },
  ]);
}

export function AppFavorites() {
  const [openId, setOpen] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const [drop, setDrop] = useState<Drop | null>(null);
  const [ghost, setGhost] = useState<Ghost | null>(null);
  const [selection, setSelection] = useState<Selection>(NONE);
  const [band, setBand] = useState<Rect | null>(null);
  const anchor = useRef<string | null>(null);
  const panel = useRef<HTMLElement>(null);
  const home = useRef<HTMLDivElement>(null);
  const backdrop = useRef<HTMLDivElement>(null);
  const sheet = useRef<HTMLElement>(null);
  const addButton = useRef<HTMLButtonElement>(null);
  const skipClick = useRef(false);
  const motion = useRef<Animation[]>([]);
  const closing = useRef(false);
  const items = appTiles.value;
  const folders = items.filter((item): item is AppFolder => item.kind === "folder");
  const folder = folders.find((item) => item.id === openId);
  const folderArt = (id: string) => home.current?.querySelector(`[data-key="folder:${id}"] .app-tile-art`);

  useLayoutEffect(() => {
    closing.current = false;
    if (!folder) return;
    sheet.current?.querySelector<HTMLElement>(".app-tile")?.focus();
    const anims = genie(backdrop.current, sheet.current, folderArt(folder.id));
    motion.current = anims;
    void anims[0]?.finished.then(() => {
      if (!closing.current) anims.forEach((anim) => anim.cancel());
    }, () => {});
  }, [folder?.id]);

  const closePicker = () => {
    setAdding(false);
    addButton.current?.focus();
  };

  const chosenIn = (here: string | null) =>
    selection.folder === here ? appsIn(items, here).filter((tile) => selection.keys.has(appTileKey(tile))) : [];
  const select = (here: string | null, keys: Iterable<string>) => setSelection({ folder: here, keys: new Set(keys) });
  const clearSelection = () => {
    anchor.current = null;
    setSelection(NONE);
  };

  const openFolder = (id: string | null) => {
    clearSelection();
    if (id !== null) {
      setAdding(false);
      setOpen(id);
      return;
    }
    if (openId === null || closing.current) return;
    closing.current = true;
    backdrop.current?.setAttribute("inert", "");
    const done = () => {
      setAdding(false);
      setOpen(null);
      window.setTimeout(() => panel.current?.querySelector<HTMLElement>(`[data-key="folder:${openId}"]`)?.focus(), 0);
    };
    let anims = motion.current;
    if (!anims.some((anim) => anim.playState === "running")) {
      anims.forEach((anim) => anim.cancel());
      anims = genie(backdrop.current, sheet.current, folderArt(openId));
    }
    motion.current = anims;
    if (!anims.length) return done();
    anims.forEach((anim) => anim.reverse());
    void anims[0].finished.then(done, done);
  };

  function tileMenu(tile: AppTile, index: number, here: string | null): Item[] {
    const count = appsIn(items, here).length;
    const destinations = folders.filter((item) => item.id !== here);
    return [
      ...(tile.kind === "folder" ? [{ label: t("open"), icon: "open" as const, run: () => openFolder(tile.id) }] : []),
      { label: t("appEarlier"), disabled: index === 0, run: () => moveAppTiles([tile], here, here, index - 1) },
      { label: t("appLater"), disabled: index === count - 1, run: () => moveAppTiles([tile], here, here, index + 1) },
      ...(tile.kind === "app" && (here !== null || destinations.length > 0) ? [{
        label: t("appMove"), line: true,
        sub: () => [
          ...(here !== null ? [{ label: t("appToRoot"), run: () => moveAppTiles([tile], here, null) }] : []),
          ...destinations.map((item) => ({ label: item.name, run: () => moveAppTiles([tile], here, item.id) })),
        ],
      }] : []),
      { label: t(tile.kind === "app" ? "appRemove" : "appDeleteFolder"), line: true, run: () => removeAppTiles([tile], here) },
    ];
  }

  function selectionMenu(chosen: AppTile[], here: string | null): Item[] {
    const apps = chosen.filter((tile) => tile.kind === "app");
    const destinations = folders.filter((item) => item.id !== here && !chosen.includes(item));
    const done = (run: () => unknown) => () => {
      run();
      clearSelection();
    };
    return [
      ...(here === null ? [{ label: t("appGroupSelected"), icon: "folder" as const, run: done(() => groupAppTiles(chosen, t("newFolder"))) }] : []),
      ...(apps.length && (here !== null || destinations.length > 0) ? [{
        label: t("appMove"),
        sub: () => [
          ...(here !== null ? [{ label: t("appToRoot"), run: done(() => moveAppTiles(apps, here, null)) }] : []),
          ...destinations.map((item) => ({ label: item.name, run: done(() => moveAppTiles(apps, here, item.id)) })),
        ],
      }] : []),
      { label: `${t("appRemove")} (${apps.length})`, line: true, disabled: !apps.length, run: done(() => removeAppTiles(apps, here)) },
    ];
  }

  function menuFor(tile: AppTile, index: number, here: string | null): Item[] {
    const chosen = chosenIn(here);
    if (chosen.length > 1 && chosen.includes(tile)) return selectionMenu(chosen, here);
    clearSelection();
    return tileMenu(tile, index, here);
  }

  /** Dragging across empty space selects the tiles it touches, on top of the selection with Ctrl. */
  function startBand(e: MouseEvent, here: string | null) {
    if (e.button !== 0 || (e.target as Element).closest(".app-tile, button, input, header")) return;
    e.preventDefault();
    const scroller = e.currentTarget as HTMLElement;
    const keep = e.ctrlKey || e.metaKey ? chosenIn(here).map(appTileKey) : [];
    const [x0, y0, scroll0] = [e.clientX, e.clientY, scroller.scrollTop];
    follow(e, {
      drag: () => (skipClick.current = true),
      move: ({ clientX: x, clientY: y }) => {
        scrollNear(scroller, x, y);
        const top = y0 - (scroller.scrollTop - scroll0);
        const rect = { left: Math.min(x0, x), top: Math.min(top, y), width: Math.abs(x - x0), height: Math.abs(y - top) };
        setBand(rect);
        const touched = Array.from(scroller.querySelectorAll<HTMLElement>(`[data-app-grid="${here ?? ""}"] .app-tile`)).flatMap((el) => {
          const b = el.getBoundingClientRect();
          const hit = b.right > rect.left && b.left < rect.left + rect.width && b.bottom > rect.top && b.top < rect.top + rect.height;
          return hit && el.dataset.key ? [el.dataset.key] : [];
        });
        select(here, [...keep, ...touched]);
      },
      end: (dragged) => {
        setBand(null);
        if (dragged) window.setTimeout(() => { skipClick.current = false; }, 0);
        else if (!keep.length) clearSelection();
      },
    });
  }

  function clickTile(e: MouseEvent, tile: AppTile, index: number, here: string | null) {
    const key = appTileKey(tile);
    const keys = selection.folder === here ? selection.keys : new Set<string>();
    if (e.shiftKey) {
      const list = appsIn(items, here);
      const at = list.findIndex((item) => appTileKey(item) === anchor.current);
      const from = at < 0 ? index : at;
      const range = list.slice(Math.min(from, index), Math.max(from, index) + 1).map(appTileKey);
      if (anchor.current === null) anchor.current = key;
      return select(here, e.ctrlKey || e.metaKey ? [...keys, ...range] : range);
    }
    if (e.ctrlKey || e.metaKey) {
      anchor.current = key;
      const next = new Set(keys);
      if (!next.delete(key)) next.add(key);
      return select(here, next);
    }
    clearSelection();
    if (tile.kind === "folder") openFolder(tile.id);
    else void api.launchInstalledApp(tile.id).catch(fail);
  }

  /** Apps dragged out of an open folder land on the home screen, where the drag goes on. */
  function startMove(e: MouseEvent, tile: AppTile, from: string | null) {
    if (e.button !== 0 || e.shiftKey || e.ctrlKey || e.metaKey) return;
    const art = (e.currentTarget as HTMLElement).querySelector(".app-tile-art")?.getBoundingClientRect();
    const offset = { x: e.clientX - (art?.left ?? e.clientX), y: e.clientY - (art?.top ?? e.clientY) };
    const chosen = chosenIn(from);
    const moving = chosen.includes(tile) ? [tile, ...chosen.filter((item) => item !== tile)] : [tile];
    const keys = new Set(moving.map(appTileKey));
    const apps = moving.every((item) => item.kind === "app");
    let here = from;
    let over: Drop | null = null;
    follow(e, {
      drag: () => {
        skipClick.current = true;
        if (moving.length === 1) clearSelection();
        return true;
      },
      move: (event) => {
        const { clientX: x, clientY: y } = event;
        setGhost({ tiles: moving, x: x - offset.x, y: y - offset.y });
        const hit = document.elementFromPoint(x, y);
        if (here !== null && !sheet.current?.contains(hit)) {
          moveAppTiles(moving, here, null);
          here = null;
          setAdding(false);
          setOpen(null);
          if (moving.length > 1) select(null, keys);
        }
        const scroller = here === null ? home.current : sheet.current;
        if (scroller) scrollNear(scroller, x, y);
        const at = hit?.closest<HTMLElement>("[data-app-tile]");
        const inGrid = at?.closest<HTMLElement>("[data-app-grid]")?.dataset.appGrid === (here ?? "");
        const target = at && inGrid ? Number(at.dataset.appTile) : -1;
        const item = appsIn(appTiles.peek(), here)[target];
        if (!at || !item || keys.has(appTileKey(item))) {
          over = null;
        } else {
          const bounds = at.getBoundingClientRect();
          const center = at.querySelector(".app-tile-art")?.getBoundingClientRect();
          const inside = here === null && apps && !!center &&
            Math.abs(x - center.left - center.width / 2) < center.width * 0.3 &&
            Math.abs(y - center.top - center.height / 2) < center.height * 0.3;
          over = { folder: here, index: target, place: inside ? "inside" : x < bounds.left + bounds.width / 2 ? "before" : "after" };
        }
        setDrop(over);
      },
      end: (dragged) => {
        setDrop(null);
        setGhost(null);
        if (!dragged) return;
        window.setTimeout(() => { skipClick.current = false; }, 0);
        if (!over || !document.hasFocus()) return;
        const list = appsIn(appTiles.peek(), here);
        const target = list[over.index];
        if (!target) return;
        if (over.place === "inside") {
          if (target.kind === "folder") moveAppTiles(moving, null, target.id);
          else groupAppTiles(moving, t("newFolder"), target);
          clearSelection();
        } else {
          const slot = over.index + Number(over.place === "after");
          const before = list.slice(0, slot).filter((item) => keys.has(appTileKey(item))).length;
          moveAppTiles(moving, here, here, slot - before);
        }
      },
    });
  }

  const grid = (here: string | null) => (
    <ul class="app-tile-grid" data-app-grid={here ?? ""}>
      {appsIn(items, here).map((tile, index) => (
        <li key={appTileKey(tile)} data-app-tile={index}
          data-target={drop?.folder === here && drop.index === index ? drop.place : undefined}>
          <button class={ghost?.tiles.includes(tile) ? "app-tile lifted" : "app-tile"}
            title={tile.name} data-key={appTileKey(tile)}
            data-selected={selection.folder === here && selection.keys.has(appTileKey(tile)) || undefined}
            onMouseDown={(e) => startMove(e, tile, here)}
            onContextMenu={(e) => {
              e.preventDefault();
              openAt(e.clientX, e.clientY, menuFor(tile, index, here), undefined, e.currentTarget);
            }}
            onKeyDown={(e) => {
              if (e.key !== "ContextMenu" && !(e.key === "F10" && e.shiftKey)) return;
              e.preventDefault();
              e.stopPropagation();
              dropDown(e.currentTarget, menuFor(tile, index, here));
            }}
            onClick={(e) => {
              if (!skipClick.current) clickTile(e, tile, index, here);
            }}>
            <TileArt tile={tile} />
            <span class="app-tile-label">{tile.name}</span>
          </button>
        </li>
      ))}
    </ul>
  );

  return (
    <section ref={panel} class="app-favorites" aria-label={t("appFavorites")} onKeyDown={(e) => {
      if (e.isComposing) return;
      if (e.key === "a" && (e.ctrlKey || e.metaKey) && !(e.target as Element).closest("input")) {
        const here = folder?.id ?? null;
        select(here, appsIn(items, here).map(appTileKey));
      } else if (e.key !== "Escape") return;
      else if (selection.keys.size) clearSelection();
      else if (folder) openFolder(null);
      else return;
      e.preventDefault();
      e.stopPropagation();
    }}>
      <div ref={home} class="app-home" inert={!!folder} onMouseDown={(e) => startBand(e, null)}>
        <header class="app-home-head">
          <h1 class="text">{t("appFavorites")}</h1>
          <div class="app-home-actions">
            <button ref={folder ? undefined : addButton} class="primary" aria-haspopup="dialog" onClick={() => setAdding(true)}>
              <Glyph name="add" />{t("appAdd")}
            </button>
            <button class="standard" aria-haspopup="menu" disabled={items.length < 2} onClick={(e) => sortMenu(e.currentTarget, null)}>
              <Glyph name="sort" />{t("sort")}
            </button>
          </div>
        </header>
        {items.length > 1 && <p class="app-home-hint muted">{t("appArrangeHelp")}</p>}
        {items.length ? grid(null) : <div class="app-home-empty"><Glyph name="tiles" /><p>{t("appEmpty")}</p></div>}
      </div>
      {folder && (
        <div ref={backdrop} class="app-folder-backdrop" onClick={(e) => {
          if (e.target === e.currentTarget && !skipClick.current) openFolder(null);
        }}>
          <section ref={sheet} class="app-folder-sheet" role="dialog" aria-modal="true" aria-label={folder.name}
            onMouseDown={(e) => startBand(e, folder.id)}>
            <header class="app-home-head">
              <input key={folder.id} class="app-folder-name" aria-label={t("appFolderName")} defaultValue={folder.name} maxLength={80}
                spellcheck={false}
                onKeyDown={(e) => {
                  if (e.key === "Enter") e.currentTarget.blur();
                }}
                onBlur={(e) => {
                  const name = e.currentTarget.value.trim();
                  if (name && name !== folder.name) renameAppFolder(folder.id, name);
                  else e.currentTarget.value = folder.name;
                }} />
              <button ref={addButton} class="icon" title={t("appAdd")} aria-label={t("appAdd")} aria-haspopup="dialog"
                onClick={() => setAdding(true)}><Glyph name="add" /></button>
              <button class="icon" title={t("sort")} aria-label={t("sort")} aria-haspopup="menu" disabled={folder.apps.length < 2}
                onClick={(e) => sortMenu(e.currentTarget, folder.id)}><Glyph name="sort" /></button>
              <button class="icon" title={t("close")} aria-label={t("close")} onClick={() => openFolder(null)}><Glyph name="close" /></button>
            </header>
            {grid(folder.id)}
          </section>
        </div>
      )}
      {adding && <AppPicker add={(item) => addAppPin(item, folder?.id ?? null)} close={closePicker} />}
      {ghost && (
        <div class="app-tile-ghost" style={{ left: `${ghost.x}px`, top: `${ghost.y}px` }}>
          <TileArt tile={ghost.tiles[0]} />
          {ghost.tiles.length > 1 && <span class="app-tile-count">{ghost.tiles.length}</span>}
        </div>
      )}
      {band && (
        <div class="band app-band"
          style={{ left: `${band.left}px`, top: `${band.top}px`, width: `${band.width}px`, height: `${band.height}px` }} />
      )}
    </section>
  );
}
