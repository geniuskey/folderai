import type { RefObject } from "preact";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { InstalledApp } from "../api";
import { addAppPin, appsIn, appTileKey, appTiles, groupAppTiles, moveAppTile, removeAppTile, renameAppFolder, sortAppTiles } from "../appFavorites";
import type { AppFolder, AppTile } from "../appFavorites";
import { follow, scrollNear } from "../drag";
import { errorText, t } from "../i18n";
import { asError, fail } from "../store";
import type { Item } from "./commands";
import { FileIcon, Glyph } from "./Icon";
import { dropDown, openAt } from "./Menu";

type PickerProps = {
  add: (app: InstalledApp) => void;
  close: () => void;
  dismiss: () => void;
  opener: RefObject<HTMLElement | null>;
};

function AppPicker({ add, close, dismiss, opener }: PickerProps) {
  const [catalog, setCatalog] = useState<InstalledApp[] | null>(null);
  const [filter, setFilter] = useState("");
  const [error, setError] = useState("");
  const [revision, setRevision] = useState(0);
  const [active, setActive] = useState<string | null>(null);
  const box = useRef<HTMLElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const activeOption = useRef<HTMLLIElement>(null);
  const listId = useId();
  useLayoutEffect(() => {
    search.current?.focus();
  }, []);
  useEffect(() => {
    const away = (e: PointerEvent) => {
      const target = e.target as Node;
      if (!box.current?.contains(target) && !opener.current?.contains(target)) dismiss();
    };
    document.addEventListener("pointerdown", away, true);
    return () => document.removeEventListener("pointerdown", away, true);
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
    <section ref={box} class="app-picker" aria-label={t("appCatalog")}>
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
        <button class="icon" title={t("close")} aria-label={t("close")} onClick={close}><Glyph name="close" /></button>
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
    </section>
  );
}

type Drop = { folder: string | null; index: number; place: "before" | "after" | "inside" };
type Ghost = { tile: AppTile; x: number; y: number };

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

  const openFolder = (id: string | null) => {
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
      { label: t("appEarlier"), disabled: index === 0, run: () => moveAppTile(tile, here, here, index - 1) },
      { label: t("appLater"), disabled: index === count - 1, run: () => moveAppTile(tile, here, here, index + 1) },
      ...(tile.kind === "app" && (here !== null || destinations.length > 0) ? [{
        label: t("appMove"), line: true,
        sub: () => [
          ...(here !== null ? [{ label: t("appToRoot"), run: () => moveAppTile(tile, here, null) }] : []),
          ...destinations.map((item) => ({ label: item.name, run: () => moveAppTile(tile, here, item.id) })),
        ],
      }] : []),
      { label: t(tile.kind === "app" ? "appRemove" : "appDeleteFolder"), line: true, run: () => removeAppTile(tile, here) },
    ];
  }

  /** An app dragged out of an open folder lands on the home screen, where the drag goes on. */
  function startMove(e: MouseEvent, tile: AppTile, start: number, from: string | null) {
    if (e.button !== 0) return;
    const art = (e.currentTarget as HTMLElement).querySelector(".app-tile-art")?.getBoundingClientRect();
    const offset = { x: e.clientX - (art?.left ?? e.clientX), y: e.clientY - (art?.top ?? e.clientY) };
    let [index, here] = [start, from];
    let over: Drop | null = null;
    follow(e, {
      drag: () => (skipClick.current = true),
      move: (event) => {
        const { clientX: x, clientY: y } = event;
        setGhost({ tile, x: x - offset.x, y: y - offset.y });
        const hit = document.elementFromPoint(x, y);
        if (here !== null && !sheet.current?.contains(hit)) {
          moveAppTile(tile, here, null);
          here = null;
          index = appTiles.peek().length - 1;
          setAdding(false);
          setOpen(null);
        }
        const scroller = here === null ? home.current : sheet.current;
        if (scroller) scrollNear(scroller, x, y);
        const at = hit?.closest<HTMLElement>("[data-app-tile]");
        const inGrid = at?.closest<HTMLElement>("[data-app-grid]")?.dataset.appGrid === (here ?? "");
        const target = at && inGrid ? Number(at.dataset.appTile) : -1;
        const item = appsIn(appTiles.peek(), here)[target];
        if (!at || !item || target === index) {
          over = null;
        } else {
          const bounds = at.getBoundingClientRect();
          const center = at.querySelector(".app-tile-art")?.getBoundingClientRect();
          const inside = here === null && tile.kind === "app" && !!center &&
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
        const target = appsIn(appTiles.peek(), here)[over.index];
        if (!target) return;
        if (over.place === "inside") {
          if (target.kind === "folder") moveAppTile(tile, null, target.id);
          else if (tile.kind === "app") groupAppTiles(tile, target, t("newFolder"));
        } else {
          const insert = over.index + Number(over.place === "after") - Number(index < over.index);
          if (insert !== index) moveAppTile(tile, here, here, insert);
        }
      },
    });
  }

  const grid = (here: string | null) => (
    <ul class="app-tile-grid" data-app-grid={here ?? ""}>
      {appsIn(items, here).map((tile, index) => (
        <li key={appTileKey(tile)} data-app-tile={index}
          data-target={drop?.folder === here && drop.index === index ? drop.place : undefined}>
          <button class={ghost && appTileKey(ghost.tile) === appTileKey(tile) ? "app-tile lifted" : "app-tile"}
            title={tile.name} data-key={appTileKey(tile)}
            onMouseDown={(e) => startMove(e, tile, index, here)}
            onContextMenu={(e) => {
              e.preventDefault();
              openAt(e.clientX, e.clientY, tileMenu(tile, index, here), undefined, e.currentTarget);
            }}
            onKeyDown={(e) => {
              if (e.key !== "ContextMenu" && !(e.key === "F10" && e.shiftKey)) return;
              e.preventDefault();
              e.stopPropagation();
              dropDown(e.currentTarget, tileMenu(tile, index, here));
            }}
            onClick={() => {
              if (skipClick.current) return;
              if (tile.kind === "folder") openFolder(tile.id);
              else void api.launchInstalledApp(tile.id).catch(fail);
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
      if (e.isComposing || e.key !== "Escape") return;
      if (adding) closePicker();
      else if (folder) openFolder(null);
      else return;
      e.preventDefault();
      e.stopPropagation();
    }}>
      <div ref={home} class="app-home" inert={!!folder}>
        <header class="app-home-head">
          <h1 class="text">{t("appFavorites")}</h1>
          <div class="app-home-actions">
            <button ref={folder ? undefined : addButton} class="primary" aria-expanded={adding && !folder} onClick={() => setAdding(!adding)}>
              <Glyph name="add" />{t("appAdd")}
            </button>
            <button class="standard" aria-haspopup="menu" disabled={items.length < 2} onClick={(e) => sortMenu(e.currentTarget, null)}>
              <Glyph name="sort" />{t("sort")}
            </button>
          </div>
        </header>
        {adding && !folder && (
          <AppPicker add={(item) => addAppPin(item, null)} close={closePicker} dismiss={() => setAdding(false)} opener={addButton} />
        )}
        {items.length > 1 && <p class="app-home-hint muted">{t("appArrangeHelp")}</p>}
        {items.length ? grid(null) : <div class="app-home-empty"><Glyph name="tiles" /><p>{t("appEmpty")}</p></div>}
      </div>
      {folder && (
        <div ref={backdrop} class="app-folder-backdrop" onClick={(e) => {
          if (e.target === e.currentTarget && !skipClick.current) openFolder(null);
        }}>
          <section ref={sheet} class="app-folder-sheet" role="dialog" aria-modal="true" aria-label={folder.name}>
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
              <button ref={addButton} class="icon" title={t("appAdd")} aria-label={t("appAdd")} aria-expanded={adding}
                onClick={() => setAdding(!adding)}><Glyph name="add" /></button>
              <button class="icon" title={t("sort")} aria-label={t("sort")} aria-haspopup="menu" disabled={folder.apps.length < 2}
                onClick={(e) => sortMenu(e.currentTarget, folder.id)}><Glyph name="sort" /></button>
              <button class="icon" title={t("close")} aria-label={t("close")} onClick={() => openFolder(null)}><Glyph name="close" /></button>
            </header>
            {adding && (
              <AppPicker add={(item) => addAppPin(item, folder.id)} close={closePicker} dismiss={() => setAdding(false)} opener={addButton} />
            )}
            {grid(folder.id)}
          </section>
        </div>
      )}
      {ghost && (
        <div class="app-tile-ghost" style={{ left: `${ghost.x}px`, top: `${ghost.y}px` }}><TileArt tile={ghost.tile} /></div>
      )}
    </section>
  );
}
