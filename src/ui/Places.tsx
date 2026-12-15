import { useEffect, useRef, useState } from "preact/hooks";
import type { Drive, FavoriteGroup, PathKey, Place, Row } from "../api";
import { dragFiles, favoriteSpot, follow, showFavoriteDrop } from "../drag";
import { isGroup } from "../favorites";
import type { Spot } from "../favorites";
import { bytes } from "../format";
import { MAC, WINDOWS } from "../os";
import { errorText, t } from "../i18n";
import { layout } from "../layout";
import { mergeShares, networkName, networkTree, sameNetworkPath, smbLocation, type NetworkServer, type ServerShare } from "../network";
import {
  activeId, askClearRecent, askNetworkLocation, asError, connectShare, listShares, serverOf, drives, networkPaths, openNetwork, refreshNetwork, serverAddress, askTrash, driveName, endRenameGroup, endRenamePlace, favorites, foldersChanged, goBack, moveFavoriteGroup, navigate, newFavoriteGroup,
  newTab, placeFavorites, placeName, renamingGroup, renamingPlace, ungroupFavorites, fail, isFixed, isRecent, onAppFavorites, showAppFavorites, showRecent, newWindow, notify, placeAt, placeProperties, reveal, settings, shownDrives, subfolders, THIS_PC, toggleFavorite,
} from "../store";
import type { Section, Tab } from "../store";
import { dropOn, FileIcon, Glyph, GroupArt, placeIcon, rowIcon } from "./Icon";
import type { Icon } from "./Icon";
import { networkItems, openAt, openComputerMenu, openNetworkMenu, openPlaceMenu, sidebarVisibilityItems } from "./Menu";
import { NameEditor } from "./NameEditor";
import { Splitter } from "./Splitter";
import { TagsSection } from "./Tags";
import { useFold } from "../motion";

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

export function Sidebar({ tab }: { tab: Tab }) {
  const { showRecentShortcut, showAppFavoritesShortcut, showThisPc, showNetwork, showTags } = layout.value;
  return (
    <div class="sidebar">
      <nav
        aria-label={t("navigation")}
        tabIndex={-1}
        onContextMenu={(e) => {
          if (e.defaultPrevented || e.target instanceof HTMLInputElement) return;
          e.preventDefault();
          openAt(e.clientX, e.clientY, [
            { label: t("newFavoriteGroup"), icon: "add", run: () => newFavoriteGroup([]) },
            ...sidebarVisibilityItems().map((item, i) => (i ? item : { ...item, line: true })),
          ], undefined, e.currentTarget);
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
        <FavoritesSection tab={tab} />
        {showThisPc && <>
          <hr />
          <ul id="drives">
            <Branch tab={tab} path={THIS_PC} name={t("thisPc")} icon={{ kind: "pc", folder: true }} level={0} />
          </ul>
        </>}
        {showNetwork && <NetworkSection tab={tab} />}
        {showTags && <TagsSection tab={tab} />}
      </nav>
      <Splitter size="side" />
    </div>
  );
}

const placeOf = (path: PathKey) => favorites.value.find((f) => f.path === path);

/** The favorites under a heading of their own, which folds like Network's. */
function FavoritesSection({ tab }: { tab: Tab }) {
  const [open, setOpen] = useState(true);
  const items = settings.value?.favorites ?? [];
  const expandable = items.length > 0;
  const shown = open && expandable;
  const fold = useFold<HTMLUListElement>(shown);
  const addGroup = () => {
    setOpen(true);
    void newFavoriteGroup([]);
  };
  return (
    <ul id="favorite-places" aria-label={t("favorites")}>
      <li>
        <div class="entry" onContextMenu={(e) => {
          e.preventDefault();
          e.stopPropagation();
          openAt(e.clientX, e.clientY, [
            ...(expandable ? [{ label: t(shown ? "collapse" : "expand"), icon: shown ? "up" as const : "down" as const, run: () => setOpen(!shown) }] : []),
            { label: t("newFavoriteGroup"), icon: "add", run: addGroup },
            ...sidebarVisibilityItems().map((item, i) => (i ? item : { ...item, line: true })),
          ], undefined, e.currentTarget.querySelector<HTMLElement>(".place") ?? undefined);
        }}>
          <button class={shown ? "expand open" : "expand"} tabIndex={-1} disabled={!expandable} aria-label={`${t(shown ? "collapse" : "expand")}: ${t("favorites")}`}
            onClick={() => setOpen(!shown)}>
            {expandable && <Glyph name="right" />}
          </button>
          <button class="place" title={t("favorites")} aria-expanded={expandable ? shown : undefined}
            onClick={() => expandable && setOpen(!shown)}
            onKeyDown={(e) => {
              if (e.altKey || e.ctrlKey) return;
              if (e.key === "ArrowRight" && expandable) {
                if (!shown) setOpen(true);
                else e.currentTarget.closest("li")!.querySelector<HTMLElement>(":scope > ul > li > .entry button.place")?.focus();
              } else if (e.key === "ArrowLeft" && shown) setOpen(false);
              else return;
              e.preventDefault();
              e.stopPropagation();
            }}
          >
            <span class="glyph-icon"><Glyph name="pinned" /></span>
            <span class="text">{t("favorites")}</span>
          </button>
          <button class="pin add" title={t("newFavoriteGroup")} aria-label={t("newFavoriteGroup")} onClick={addGroup}>
            <Glyph name="add" />
          </button>
        </div>
        {fold.shown && (
          <ul ref={fold.ref} id="favorites" data-count={items.length} inert={fold.closing}>
            {items.map((f, i) => {
              if (isGroup(f)) return <GroupBranch key={`group-${i}`} tab={tab} group={f} at={i} />;
              const place = placeOf(f);
              return place && <Favorite key={f} tab={tab} place={place} spot={{ group: null, index: i }} />;
            })}
          </ul>
        )}
      </li>
    </ul>
  );
}

function Favorite({ tab, place, spot }: { tab: Tab; place: Place; spot: Spot }) {
  return (
    <Branch tab={tab} path={place.path} name={placeName(place)} icon={placeIcon(place)} level={spot.group === null ? 1 : 2}
      section="favorites" favorite={spot} title={place.display} />
  );
}

/** Dragging a favorite moves it among the others, or into a group. */
function dragFavorite(e: MouseEvent, what: { path: PathKey } | { group: number }, dragged: () => void) {
  const list = document.getElementById("favorites")!;
  const entry = (e.currentTarget as HTMLElement).closest(".entry")!;
  const group = "group" in what;
  let to: Spot | undefined;
  const hide = () => {
    to = undefined;
    showFavoriteDrop(null);
  };
  follow(e, {
    drag() {
      dragged();
      entry.setAttribute("data-moving", "");
      return true;
    },
    move({ clientX: x, clientY: y }) {
      const box = list.getBoundingClientRect();
      if (x < box.left || x > box.right || y < box.top - 16 || y > box.bottom + 16) return hide();
      const drop = favoriteSpot(y, { between: true, group });
      if (!drop) return hide();
      to = drop.spot;
      showFavoriteDrop(drop);
    },
    end() {
      entry.removeAttribute("data-moving");
      const spot = to;
      hide();
      if (spot === undefined) return;
      if ("group" in what) void moveFavoriteGroup(what.group, spot.index);
      else void placeFavorites([what.path], spot);
    },
  });
}

/** A named group of favorites. */
function GroupBranch({ tab, group, at }: { tab: Tab; group: FavoriteGroup; at: number }) {
  const [open, setOpen] = useState(true);
  const skipClick = useRef(false);
  const expandable = group.folders.length > 0;
  const shown = open && expandable;
  const fold = useFold<HTMLUListElement>(shown);
  const menu = (e: MouseEvent) => {
    if (e.target instanceof HTMLInputElement) return;
    e.preventDefault();
    e.stopPropagation();
    openAt(e.clientX, e.clientY, [
      ...(expandable ? [{ label: t(shown ? "collapse" : "expand"), icon: shown ? "up" as const : "down" as const, run: () => setOpen(!shown) }] : []),
      { label: t("rename"), icon: "rename", run: () => (renamingGroup.value = at) },
      { label: t("ungroupFavorites"), icon: "folder", run: () => ungroupFavorites(at) },
      { label: t("newFavoriteGroup"), icon: "add", run: () => newFavoriteGroup([]), line: true },
    ], undefined, e.currentTarget as HTMLElement);
  };
  return (
    <li>
      <div class="entry favorite-group" style={{ paddingLeft: "14px" }} data-favorite="" data-index={at} data-folders={group.folders.length} onContextMenu={menu}>
        <button class={shown ? "expand open" : "expand"} tabIndex={-1} disabled={!expandable} aria-label={`${t(shown ? "collapse" : "expand")}: ${group.name}`}
          onClick={() => setOpen(!shown)}>
          {expandable && <Glyph name="right" />}
        </button>
        {renamingGroup.value === at ? (
          <span class="place">
            <GroupArt />
            <NameEditor key={group.name} text={group.name} whole done={endRenameGroup} />
          </span>
        ) : (
          <button class="place" title={group.name} aria-expanded={expandable ? shown : undefined}
            onMouseDown={(e) => {
              skipClick.current = false;
              if (e.button === 0) dragFavorite(e, { group: at }, () => (skipClick.current = true));
            }}
            onClick={() => !skipClick.current && setOpen(!shown)}
            onKeyDown={(e) => {
              if (e.altKey || e.ctrlKey) return;
              if (e.key === "F2") renamingGroup.value = at;
              else if (e.key === "ArrowRight" && expandable) {
                if (!shown) setOpen(true);
                else e.currentTarget.closest("li")!.querySelector<HTMLElement>(":scope > ul > li > .entry button.place")?.focus();
              } else if (e.key === "ArrowLeft" && shown) setOpen(false);
              else return;
              e.preventDefault();
              e.stopPropagation();
            }}
          >
            <GroupArt />
            <span class="text">{group.name}</span>
          </button>
        )}
      </div>
      {fold.shown && (
        <ul ref={fold.ref} class="group-items" inert={fold.closing}>
          {group.folders.map((path, j) => {
            const place = placeOf(path);
            return place && <Favorite key={path} tab={tab} place={place} spot={{ group: at, index: j }} />;
          })}
        </ul>
      )}
    </li>
  );
}

/**
 * Shared folders and WebDAV sites reached by their own addresses, such as
 * `\\192.168.0.10\share` or `smb://192.168.0.10/share`, kept apart from the
 * favorites as Explorer keeps its network locations. Nothing here is asked
 * of a server until it is opened.
 */
function NetworkSection({ tab }: { tab: Tab }) {
  const [open, setOpen] = useState(true);
  const places = settings.value?.network ?? [];
  const mounted = !WINDOWS && !MAC && Object.entries(networkPaths.value)
    .find(([, path]) => tab.path === path || tab.place?.crumbs.some((c) => c.path === path));
  const host = serverOf(tab) ?? smbLocation(mounted ? mounted[0] : tab.path)?.host ?? null;
  const items = MAC ? places : networkTree(places, host);
  const asked = reveal.value;
  useEffect(() => { if (host) setOpen(true); }, [host, asked]);
  // A share can be mounted or let go of elsewhere, as in Finder.
  useEffect(() => void refreshNetwork(), [places.join("\n"), drives.value]);
  const expandable = items.length > 0;
  const shown = open && expandable;
  const fold = useFold<HTMLUListElement>(shown);
  const branch = expandable ? { open: shown, toggle: () => setOpen(!shown) } : undefined;
  return (
    <>
      <hr />
      <ul id="network" aria-label={t("network")}>
        <li>
          <div class="entry" onContextMenu={(e) => {
            e.preventDefault();
            e.stopPropagation();
            openAt(e.clientX, e.clientY, networkItems(branch), undefined, e.currentTarget.querySelector<HTMLElement>(".place") ?? undefined);
          }}>
            <button class={shown ? "expand open" : "expand"} tabIndex={-1} disabled={!expandable} aria-label={`${t(shown ? "collapse" : "expand")}: ${t("network")}`}
              onClick={() => setOpen(!shown)}>
              {expandable && <Glyph name="right" />}
            </button>
            <button class="place" title={t("network")} aria-expanded={expandable ? shown : undefined}
              onClick={() => (expandable ? setOpen(!shown) : askNetworkLocation())}
              onKeyDown={(e) => {
                if (e.altKey || e.ctrlKey) return;
                if (e.key === "ArrowRight" && expandable) {
                  if (!shown) setOpen(true);
                  else e.currentTarget.closest("li")!.querySelector<HTMLElement>(":scope > ul > li > .entry button.place")?.focus();
                } else if (e.key === "ArrowLeft" && shown) setOpen(false);
                else return;
                e.preventDefault();
                e.stopPropagation();
              }}
            >
              <span class="glyph-icon"><Glyph name="network" /></span>
              <span class="text">{t("network")}</span>
            </button>
            <button class="pin add" title={t("addNetworkLocation")} aria-label={t("addNetworkLocation")} onClick={askNetworkLocation}>
              <Glyph name="add" />
            </button>
          </div>
          {fold.shown && (
            <ul ref={fold.ref} inert={fold.closing}>
              {items.map((item) => typeof item === "string"
                ? <NetworkPlace key={item} tab={tab} address={item} />
                : <ServerBranch key={item.host.toLowerCase()} tab={tab} server={item} active={host?.toLowerCase() === item.host.toLowerCase()} />)}
            </ul>
          )}
        </li>
      </ul>
    </>
  );
}

/** Listing the server never opens all the shares. Each share is a regular folder branch. */
function ServerBranch({ tab, server, active }: { tab: Tab; server: NetworkServer; active: boolean }) {
  const { host, saved, folders } = server;
  const address = saved ?? serverAddress(host);
  const here = serverOf(tab)?.toLowerCase() === host.toLowerCase();
  const asked = reveal.value;
  const followFolder = active && settings.value?.expandToFolder;
  const [open, setOpen] = useState(here || !!followFolder);
  const [listed, setListed] = useState<ServerShare[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const fold = useFold<HTMLUListElement>(open);
  const toggle = () => {
    if (open) {
      setListed(null);
      setError(null);
    }
    setOpen(!open);
  };
  useEffect(() => {
    if (here || followFolder) setOpen(true);
  }, [here, followFolder, tab.path]);
  useEffect(() => {
    if (active && asked) setOpen(true);
  }, [asked]);
  // Keep the same children when entering a share from the server listing.
  useEffect(() => {
    if (!open) return;
    if (here) {
      setListed(tab.shares ?? null);
      setError(tab.error ? errorText(tab.error.code) : null);
      return;
    }
    if (listed || error) return;
    let live = true;
    listShares(host).then(
      (found) => { if (live && "list" in found) setListed(found.list); },
      (e) => { if (live) setError(errorText(asError(e).code)); },
    );
    return () => { live = false; };
  }, [open, here, host, listed, error, tab.shares, tab.error]);
  const shares = mergeShares(folders, listed ?? []);
  const status = error ?? (listed === null ? t("loading") : !shares.length ? t("noShares") : null);
  return (
    <li>
      <div class={here ? "entry on" : "entry"} style={{ paddingLeft: "14px" }}
        onContextMenu={(e) => openNetworkMenu(e, tab.id, address, { open, toggle })}>
        <button class={open ? "expand open" : "expand"} tabIndex={-1} aria-label={t(open ? "collapse" : "expand") + ": " + host}
          onClick={toggle}><Glyph name="right" /></button>
        <button class="place" title={address} aria-expanded={open} aria-current={here ? "page" : undefined}
          onClick={() => { setOpen(true); void openNetwork(tab.id, address); }}
          onAuxClick={(e) => e.button === 1 && void openNetwork(tab.id, address, "tab")}
          onKeyDown={(e) => {
            if (e.altKey || e.ctrlKey) return;
            const item = e.currentTarget.closest("li")!;
            if (e.key === "ArrowRight") {
              if (!open) toggle();
              else item.querySelector<HTMLElement>(":scope > ul > li > .entry button.place")?.focus();
            } else if (e.key === "ArrowLeft") {
              if (open) toggle();
              else item.parentElement?.closest("li")?.querySelector<HTMLElement>(":scope > .entry button.place")?.focus();
            } else return;
            e.preventDefault();
            e.stopPropagation();
          }}>
          <span class="glyph-icon"><Glyph name="network" /></span>
          <span class="text">{host}</span>
        </button>
      </div>
      {fold.shown && (
        <ul ref={fold.ref} inert={fold.closing}>
          {shares.map((s) => <NetworkPlace key={s.address} tab={tab} address={s.address} share={s.name} />)}
          {status && <li class="muted network-status" role="status">{status}</li>}
        </ul>
      )}
    </li>
  );
}

/** A location under Network: its folders once it is mounted, and only its name before. */
function NetworkPlace({ tab, address, share }: { tab: Tab; address: string; share?: string }) {
  const [expand, setExpand] = useState(false);
  const path = networkPaths.value[address] ?? (WINDOWS ? address : null);
  const name = share ?? networkName(address);
  const level = share ? 2 : 1;
  if (path) {
    return <Branch tab={tab} path={path} name={name} icon={{ kind: "folder" }} level={level} section="network" title={address} network={address} initiallyOpen={expand} />;
  }
  const mount = () => void openNetwork(tab.id, address);
  return (
    <li>
      <div class="entry" style={{ paddingLeft: level * 14 }} onContextMenu={(e) => openNetworkMenu(e, tab.id, address)}>
        <button class="expand" tabIndex={-1} aria-label={`${t("expand")}: ${name}`}
          onClick={() => { setExpand(true); void connectShare(address).catch(fail); }}>
          <Glyph name="right" />
        </button>
        <button class="place" title={address} onClick={mount} onAuxClick={(e) => e.button === 1 && void openNetwork(tab.id, address, "tab")}>
          {share ? <FileIcon icon={{ kind: "folder" }} /> : <span class="glyph-icon"><Glyph name="network" /></span>}
          <span class="text">{name}</span>
        </button>
      </div>
    </li>
  );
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
  favorite?: Spot;
  /** The address of a location under Network, when it is one rather than a folder inside one. */
  network?: string;
  initiallyOpen?: boolean;
};

function Branch({ tab, path, name, icon, level, drive, section = "tree", favorite, network, title = name, initiallyOpen }: BranchProps) {
  const used = drive?.total && drive.free !== null ? 1 - drive.free / drive.total : null;
  const pc = path === THIS_PC;
  const [open, setOpen] = useState(initiallyOpen ?? pc);
  const [folders, setFolders] = useState<Row[] | null>(null);
  const changed = foldersChanged.value;
  const here = pc ? tab.path === THIS_PC && !tab.query : section === "network" ? sameNetworkPath(path, tab.path) : path === tab.path;
  const expandable = pc || folders === null || folders.length > 0;
  const entry = useRef<HTMLDivElement>(null);
  const skipClick = useRef(false);
  const fold = useFold<HTMLUListElement>(open);
  const tree = section === "tree" || section === "network";
  const follows = tree && (settings.value?.expandToFolder ?? false);
  // Drives stay put, and so do favorites and network locations.
  const movable = favorite === undefined && network === undefined && level >= (tree ? 2 : 1);
  const above = !here && (pc ? !!tab.path && !smbLocation(tab.path)
    : tab.place?.crumbs.some((c) => section === "network" ? sameNetworkPath(c.path, path) : c.path === path));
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
    const read = network && WINDOWS ? connectShare(network).then(subfolders) : subfolders(path);
    read.then(
      (found) => !dropped && setFolders(found),
      (e) => {
        if (dropped) return;
        if (section !== "network") return setFolders([]);
        setOpen(false);
        setFolders(null);
        if (asError(e).code !== "cancelled") fail(e);
      },
    );
    return () => {
      dropped = true;
    };
  }, [open, path, changed, network, section]);

  return (
    <li>
      <div
        ref={entry}
        class={here ? "entry on" : "entry"}
        data-favorite={favorite && ""} data-group={favorite?.group ?? undefined} data-index={favorite?.index}
        style={{ paddingLeft: `${level * 14}px` }}
        onContextMenu={(e) => {
          const branch = expandable ? { open, toggle: () => setOpen(!open) } : undefined;
          if (network !== undefined) openNetworkMenu(e, tab.id, network, branch);
          else void openPlaceMenu(e, tab.id, path, section, branch);
        }}
        {...dropOn(path, name)}
      >
        <button
          class={open ? "expand open" : "expand"} tabIndex={-1} disabled={!expandable}
          aria-label={`${t(open ? "collapse" : "expand")}: ${name}`}
          onClick={() => setOpen(!open)}
        >
          {expandable && <Glyph name="right" />}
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
                if (e.button === 0) dragFavorite(e, { path }, () => (skipClick.current = true));
                return;
              }
              if (!movable || (e.button !== 0 && e.button !== 2)) return;
              const drag = () => {
                void dragFiles([path]);
                return false;
              };
              follow(e, { drag, end: () => {} });
            }}
            // A share may have been let go of since: opening it mounts it again.
            onClick={() => !skipClick.current && void (network !== undefined ? openNetwork(tab.id, network) : navigate(tab.id, path))}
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
            {network !== undefined && level === 1 ? <span class="glyph-icon"><Glyph name="network" /></span> : <FileIcon icon={icon} />}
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
      {fold.shown && (
        <ul ref={fold.ref} inert={fold.closing}>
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
