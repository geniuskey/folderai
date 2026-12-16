import { useEffect, useState } from "preact/hooks";
import type { ComponentChildren } from "preact";
import { api } from "../api";
import type { ItemInfo, PathKey, Property, Row } from "../api";
import { bytes, dateTime, number, sizeCell, typeName } from "../format";
import { t } from "../i18n";
import type { Key } from "../i18n";
import { inFolder, onDrives, placeName, shownDrives, tabTitle } from "../store";
import type { Tab } from "../store";
import { toggleDetails } from "./commands";
import { FileIcon, Glyph, placeIcon, rowIcon } from "./Icon";
import { Splitter } from "./Splitter";
import { RowThumb } from "./Thumb";
import { shortcut } from "../os";

/** Arrow keys move quickly through a list, so wait for them to settle. */
const SETTLE = 60;

/** The row at a position in a listing, once the position has settled. */
export function useRow(listing: number | null, index: number | null): Row | null {
  const [loaded, setLoaded] = useState<{ listing: number; row: Row } | null>(null);
  useEffect(() => {
    if (listing === null || index === null) return setLoaded(null);
    let dropped = false;
    const timer = setTimeout(() => {
      api.listPage(listing, index, 1, null).then(
        ([row]) => !dropped && setLoaded(row ? { listing, row } : null),
        () => {
          // The listing was replaced, and the new one comes with its own row.
        },
      );
    }, SETTLE);
    return () => {
      dropped = true;
      clearTimeout(timer);
    };
  }, [listing, index]);
  // The previous preview's controls must not act on the old file while
  // the new selection is waiting for its row.
  return loaded?.listing === listing && loaded.row.index === index ? loaded.row : null;
}

/** At most this many selected rows are read to add up their sizes. */
const SIZE_LIMIT = 5000;

/** Like Explorer, the total size when only files are selected. */
export function useSelectedSize(tab: Tab): number | null {
  const [total, setTotal] = useState<number | null>(null);
  const { listing, selected } = tab;
  useEffect(() => {
    setTotal(null);
    if (listing === null || selected.size === 0 || selected.size > SIZE_LIMIT) return;
    let dropped = false;
    const timer = setTimeout(async () => {
      const runs: [number, number][] = [];
      for (const i of [...selected].sort((a, b) => a - b)) {
        const last = runs.at(-1);
        if (last && last[0] + last[1] === i) last[1]++;
        else runs.push([i, 1]);
      }
      try {
        const rows = (await Promise.all(runs.map(([at, n]) => api.listPage(listing, at, n, null)))).flat();
        let sum = 0;
        for (const row of rows) {
          if (row.folder || row.size.state !== "known") return;
          sum += row.size.bytes;
        }
        if (!dropped) setTotal(sum);
      } catch {
        // The listing was replaced, and the selection with it.
      }
    }, 100);
    return () => {
      dropped = true;
      clearTimeout(timer);
    };
  }, [listing, selected]);
  return total;
}

/** What Windows knows of an item, fetched again when it changes. `properties` take longer. */
function useInfo(path: PathKey | null, version: unknown, properties: boolean) {
  const [info, setInfo] = useState<ItemInfo | null>(null);
  const [props, setProps] = useState<Property[]>([]);
  useEffect(() => {
    setInfo(null);
    setProps([]);
    if (path === null) return;
    let dropped = false;
    api.itemInfo(path).then((found) => !dropped && setInfo(found), () => {});
    if (properties) api.itemProperties(path).then((found) => !dropped && setProps(found), () => {});
    return () => {
      dropped = true;
    };
  }, [path, version]);
  return { info, props };
}

/** Explorer's details pane: what the selection is, or the folder if nothing is selected. Keyed by tab. */
export function DetailsPane({ tab }: { tab: Tab }) {
  const one = tab.selected.size === 1 && !onDrives(tab) ? [...tab.selected][0] : null;
  const row = useRow(tab.listing, one);
  const shown = one === null ? null : row;
  return (
    <aside id="details-pane" class="preview-pane details-pane" aria-label={t("detailsPane")}>
      <Splitter size="aside" left />
      <header>
        <Glyph name="info" />
        <strong class="grow text">{t("detailsPane")}</strong>
        <button
          id="close-details" class="icon" aria-label={t("close")} title={`${t("close")} (${shortcut("Alt+Shift+P")})`} onClick={toggleDetails}
        >
          <Glyph name="close" />
        </button>
      </header>
      <div class="details-body">
        {shown ? (
          <ItemDetails key={shown.path} row={shown} />
        ) : tab.selected.size > 1 ? (
          <ManyDetails tab={tab} />
        ) : (
          <FolderDetails tab={tab} />
        )}
      </div>
    </aside>
  );
}

function Facts({ children }: { children: ComponentChildren }) {
  return <dl class="details-facts">{children}</dl>;
}

/** Nothing for a value that is not known. */
function Fact({ label, value }: { label: string; value: string | null | undefined }) {
  if (!value) return null;
  return (
    <>
      <dt>{label}</dt>
      <dd title={value}>{value}</dd>
    </>
  );
}

const fact = (key: Key, value: string | null | undefined) => <Fact key={key} label={t(key)} value={value} />;

/** Paths that cannot be shown as text are left out. */
const shownPath = (path: PathKey | null) => (path && !path.startsWith("\0") ? path : null);

function ItemDetails({ row }: { row: Row }) {
  const { info, props } = useInfo(row.path, row.modified, true);
  const attributes = info?.attributes.map((a) => t(`attr_${a}`)).join(", ");
  return (
    <>
      <div class="details-hero">
        {row.folder ? <FileIcon icon={rowIcon(row)} size={96} /> : <RowThumb row={row} size={96} />}
        <strong class="details-name">{row.name}</strong>
        <span class="muted">{typeName(row)}</span>
      </div>
      <Facts>
        {fact("memo", row.memo)}
        {fact("modified", dateTime(row.modified))}
        {!row.folder && fact("size", sizeCell(row.size))}
        {fact("created", info && dateTime(info.created))}
        {fact("accessed", info && dateTime(info.accessed))}
        {fact("attributes", attributes)}
        {fact("linkTarget", shownPath(info?.target ?? null))}
        {props.map((p) => <Fact key={p.name} label={p.label} value={p.value} />)}
      </Facts>
    </>
  );
}

function ManyDetails({ tab }: { tab: Tab }) {
  const total = useSelectedSize(tab);
  return (
    <>
      <div class="details-hero">
        <span class="details-many" aria-hidden="true"><Glyph name="checkboxes" /></span>
        <strong class="details-name">{t("selectedCount", number(tab.selected.size))}</strong>
      </div>
      <Facts>{fact("size", total === null ? null : bytes(total))}</Facts>
    </>
  );
}

/** The open folder, or This PC, or a search. */
function FolderDetails({ tab }: { tab: Tab }) {
  const folder = inFolder(tab);
  const { info } = useInfo(folder ? tab.path : null, tab.listing, false);
  const { place } = tab;
  if (!place) return null;
  const pc = onDrives(tab);
  return (
    <>
      <div class="details-hero">
        <FileIcon icon={placeIcon(place)} size={96} />
        <strong class="details-name">{tab.query ? tabTitle(tab) : placeName(place)}</strong>
        <span class="muted">{t("itemCount", number(pc ? shownDrives().length : tab.total))}</span>
      </div>
      {folder && (
        <Facts>
          {fact("modified", info && dateTime(info.modified))}
          {fact("created", info && dateTime(info.created))}
          {fact("location", shownPath(place.parent))}
        </Facts>
      )}
    </>
  );
}
