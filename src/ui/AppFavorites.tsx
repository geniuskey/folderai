import { useEffect, useId, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { InstalledApp } from "../api";
import { addAppPin, appsIn, appTileKey, appTiles, moveAppTile, nameAppFolder, removeAppTile, sortAppTiles } from "../appFavorites";
import type { AppFolder, AppTile } from "../appFavorites";
import { follow, scrollNear } from "../drag";
import { errorText, t } from "../i18n";
import { asError, fail } from "../store";
import type { Item } from "./commands";
import { FileIcon, Glyph } from "./Icon";
import { dropDown, openAt } from "./Menu";

function AppPicker({ add, close }: { add: (app: InstalledApp) => void; close: () => void }) {
  const [catalog, setCatalog] = useState<InstalledApp[] | null>(null);
  const [filter, setFilter] = useState("");
  const [error, setError] = useState("");
  const [revision, setRevision] = useState(0);
  const [active, setActive] = useState<string | null>(null);
  const search = useRef<HTMLInputElement>(null);
  const activeOption = useRef<HTMLLIElement>(null);
  const listId = useId();
  useLayoutEffect(() => {
    search.current?.focus();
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
    <section class="app-picker" aria-label={t("appCatalog")}>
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

type Drop = { tile: AppTile; index: number; place: "before" | "after" | "inside" };

export function AppFavorites() {
  const [folderId, setFolder] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState(false);
  const [naming, setNaming] = useState<{ name: string; id?: string } | null>(null);
  const [drop, setDrop] = useState<Drop | null>(null);
  const panel = useRef<HTMLElement>(null);
  const addButton = useRef<HTMLButtonElement>(null);
  const skipClick = useRef(false);
  const items = appTiles.value;
  const folders = items.filter((item): item is AppFolder => item.kind === "folder");
  const folder = folders.find((item) => item.id === folderId);
  const here = folder?.id ?? null;
  const tiles = appsIn(items, here);

  const closePicker = () => {
    setAdding(false);
    addButton.current?.focus();
  };

  const openFolder = (id: string | null) => {
    setAdding(false);
    setNaming(null);
    setFolder(id);
  };

  function tileMenu(tile: AppTile, index: number): Item[] {
    const destinations = folders.filter((item) => item.id !== here);
    return [
      ...(tile.kind === "folder" ? [
        { label: t("open"), icon: "open" as const, run: () => openFolder(tile.id) },
        { label: t("rename"), icon: "rename" as const, run: () => setNaming({ id: tile.id, name: tile.name }) },
      ] : []),
      { label: t("appEarlier"), disabled: index === 0, run: () => moveAppTile(tile, here, here, index - 1) },
      { label: t("appLater"), disabled: index === tiles.length - 1, run: () => moveAppTile(tile, here, here, index + 1) },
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

  function startMove(e: MouseEvent, tile: AppTile, index: number) {
    if (!editing || e.button !== 0) return;
    let over: Drop | null = null;
    follow(e, {
      drag: () => (skipClick.current = true),
      move: (event) => {
        const { clientX: x, clientY: y } = event;
        if (panel.current) scrollNear(panel.current, x, y);
        const at = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-app-tile]");
        const target = at && panel.current?.contains(at) ? Number(at.dataset.appTile) : index;
        const item = tiles[target];
        if (!at || !item || target === index) {
          over = null;
        } else {
          const bounds = at.getBoundingClientRect();
          const fraction = (x - bounds.left) / bounds.width;
          const inside = tile.kind === "app" && item.kind === "folder" && fraction > 0.22 && fraction < 0.78;
          over = { tile: item, index: target, place: inside ? "inside" : fraction < 0.5 ? "before" : "after" };
        }
        setDrop(over);
      },
      end: (dragged) => {
        setDrop(null);
        if (!dragged) return;
        window.setTimeout(() => { skipClick.current = false; }, 0);
        if (!over || !document.hasFocus()) return;
        if (over.place === "inside") moveAppTile(tile, here, over.tile.id);
        else {
          const insert = over.index + Number(over.place === "after") - Number(index < over.index);
          if (insert !== index) moveAppTile(tile, here, here, insert);
        }
      },
    });
  }

  return (
    <section ref={panel} class="app-favorites" aria-label={t("appFavorites")} onKeyDown={(e) => {
      if (e.isComposing || e.key !== "Escape") return;
      if (naming) setNaming(null);
      else if (adding) closePicker();
      else if (editing) setEditing(false);
      else if (folder) openFolder(null);
      else return;
      e.preventDefault();
      e.stopPropagation();
    }}>
      <header class="app-home-head">
        {folder && <button class="icon" aria-label={t("back")} title={t("back")} onClick={() => openFolder(null)}><Glyph name="back" /></button>}
        <h1 class="text">{folder?.name ?? t("appFavorites")}</h1>
        <div class="app-home-actions">
          <button ref={addButton} class="primary" aria-expanded={adding} onClick={() => setAdding(!adding)}><Glyph name="add" />{t("appAdd")}</button>
          {!folder && <button class="standard" onClick={() => setNaming({ name: "" })}>{t("newFolder")}</button>}
          <button class="standard" aria-haspopup="menu" disabled={tiles.length < 2} onClick={(e) => dropDown(e.currentTarget, [
            { label: `${t("name")} (${t("ascending")})`, icon: "up", run: () => sortAppTiles(here, false) },
            { label: `${t("name")} (${t("descending")})`, icon: "down", run: () => sortAppTiles(here, true) },
          ])}><Glyph name="sort" />{t("sort")}</button>
          <button class="standard" aria-pressed={editing} onClick={() => setEditing(!editing)}>{t(editing ? "appDone" : "appArrange")}</button>
        </div>
      </header>
      {naming && (
        <form class="app-folder-form" onSubmit={(e) => {
          e.preventDefault();
          const name = naming.name.trim();
          if (!name) return;
          nameAppFolder(name, naming.id);
          setNaming(null);
        }}>
          <input aria-label={t("appFolderName")} placeholder={t("appFolderName")} value={naming.name} autoFocus maxLength={80}
            onInput={(e) => setNaming({ ...naming, name: e.currentTarget.value })} />
          <button class="standard" type="submit" disabled={!naming.name.trim()}>{t("save")}</button>
          <button class="standard" type="button" onClick={() => setNaming(null)}>{t("cancel")}</button>
        </form>
      )}
      {adding && <AppPicker add={(item) => addAppPin(item, here)} close={closePicker} />}
      {editing && <p class="app-home-hint muted">{t("appArrangeHelp")}</p>}
      {!tiles.length ? (
        <div class="app-home-empty"><Glyph name={folder ? "open" : "tiles"} /><p>{t(folder ? "appFolderEmpty" : "appEmpty")}</p></div>
      ) : (
        <ul class="app-tile-grid">
          {tiles.map((tile, index) => (
            <li key={appTileKey(tile)} data-app-tile={index} data-target={drop?.index === index ? drop.place : undefined}>
              <button class={`app-tile${editing ? " arranging" : ""}`} title={tile.name}
                aria-haspopup={editing ? "menu" : undefined}
                onMouseDown={(e) => startMove(e, tile, index)}
                onContextMenu={(e) => {
                  e.preventDefault();
                  openAt(e.clientX, e.clientY, tileMenu(tile, index), undefined, e.currentTarget);
                }}
                onKeyDown={(e) => {
                  if (e.key !== "ContextMenu" && !(e.key === "F10" && e.shiftKey)) return;
                  e.preventDefault();
                  e.stopPropagation();
                  dropDown(e.currentTarget, tileMenu(tile, index));
                }}
                onClick={(e) => {
                  if (skipClick.current) return;
                  if (editing) dropDown(e.currentTarget, tileMenu(tile, index));
                  else if (tile.kind === "folder") openFolder(tile.id);
                  else void api.launchInstalledApp(tile.id).catch(fail);
                }}>
                <span class="app-tile-art">
                  {tile.kind === "app" ? <FileIcon icon={{ kind: "app", value: tile.id }} size={38} /> : (
                    <span class="app-folder-icons">
                      {tile.apps.slice(0, 9).map((app) => <FileIcon key={app.id} icon={{ kind: "app", value: app.id }} size={15} />)}
                    </span>
                  )}
                </span>
                <span class="app-tile-label">{tile.name}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
