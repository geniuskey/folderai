import { useRef, useState } from "preact/hooks";
import { t } from "../i18n";
import { removeItem, saveItem, savedItems, updateItem } from "../savedItems";
import { currentWorkspace as current, fail, homeStop, newWorkspaceName, notify, openStops, openWorkspace } from "../store";
import type { Item } from "./commands";
import { Glyph } from "./Icon";
import { dropDown, openAt } from "./Menu";
import { NameEditor } from "./NameEditor";

type Workspace = Extract<typeof savedItems.value[number], { kind: "workspace" }>;

const sameName = (a: string, b: string) => a.localeCompare(b, undefined, { sensitivity: "accent" }) === 0;

const switchTo = (item: Workspace) => current.peek() !== item.key &&
  void openWorkspace(item.tabs, item.active, false, () => (current.value = item.key)).catch(fail);

/** Drawn for workspaces, 24×24 with round strokes, so each tells itself apart in one square. */
const ICONS: Record<string, string> = {
  briefcase: "M5 7h14a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V9a2 2 0 0 1 2-2z M8 7V5.5A1.5 1.5 0 0 1 9.5 4h5A1.5 1.5 0 0 1 16 5.5V7 M3 13h18",
  home: "M3 11l9-8 9 8 M5 9.5V20h14V9.5 M10 20v-5.5h4V20",
  bulb: "M9 18h6 M10 21h4 M12 3a6 6 0 0 0-3.5 10.9c.6.5 1 1.2 1 2.1h5c0-.9.4-1.6 1-2.1A6 6 0 0 0 12 3z",
  flask: "M9 3h6 M10 3v6l-5.5 9.5A1.7 1.7 0 0 0 6 21h12a1.7 1.7 0 0 0 1.5-2.5L14 9V3 M7 15h10",
  book: "M4 19V5a2 2 0 0 1 2-2h14v15H6a2 2 0 0 0-2 2 2 2 0 0 0 2 2h14v-4 M9 7h7",
  palette: "M12 3a9 9 0 1 0 0 18c1.1 0 1.7-.8 1.7-1.7 0-.5-.2-.9-.5-1.2-.3-.3-.5-.7-.5-1.2 0-.9.8-1.7 1.7-1.7H16a5 5 0 0 0 5-5c0-4-4-7.2-9-7.2z M7.5 11.5h.01 M10 7.5h.01 M14.5 7.5h.01",
  music: "M9 18V5l11-2v13 M3 18a3 3 0 1 0 6 0 3 3 0 1 0-6 0 M14 16a3 3 0 1 0 6 0 3 3 0 1 0-6 0",
  game: "M6 8h12a4 4 0 0 1 4 4v1a3.5 3.5 0 0 1-6.3 2.1L15 14H9l-.7 1.1A3.5 3.5 0 0 1 2 13v-1a4 4 0 0 1 4-4z M7.5 10v3.5 M5.75 11.75h3.5 M15.5 11h.01 M18 12.5h.01",
  rocket: "M12 2c3 2.5 4.5 6 4.5 10L14 16h-4l-2.5-4C7.5 8 9 4.5 12 2z M7.5 12 5 14.5V18l3-1.5 M16.5 12l2.5 2.5V18l-3-1.5 M10.5 19.5 12 22l1.5-2.5 M10.5 9a1.5 1.5 0 1 0 3 0 1.5 1.5 0 1 0-3 0",
  star: "M12 3l2.7 5.6 6.1.9-4.4 4.3 1 6.1L12 17l-5.4 2.9 1-6.1-4.4-4.3 6.1-.9z",
  wrench: "M14.5 3.5a5 5 0 0 0-4.8 6.4l-5.9 5.9a2 2 0 0 0 2.8 2.8l5.9-5.9a5 5 0 0 0 6.4-4.8l-3 3-2.4-.6-.6-2.4z",
  chart: "M4 20h16 M7 16v-5 M12 16V6 M17 16v-8",
  pencil: "M4 20l1-4L16 5a2.1 2.1 0 0 1 3 3L8 19z M14 7l3 3",
  camera: "M4 7h3l2-3h6l2 3h3a1 1 0 0 1 1 1v11a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V8a1 1 0 0 1 1-1z M8.5 13a3.5 3.5 0 1 0 7 0 3.5 3.5 0 1 0-7 0",
  film: "M5 4h14a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1z M8 4v16 M16 4v16 M4 8.5h4 M4 15.5h4 M16 8.5h4 M16 15.5h4",
  code: "M8 7l-5 5 5 5 M16 7l5 5-5 5 M14 4l-4 16",
  search: "M4 10a6 6 0 1 0 12 0 6 6 0 1 0-12 0 M14.5 14.5 20 20",
  laptop: "M6 5h12a1 1 0 0 1 1 1v9H5V6a1 1 0 0 1 1-1z M3 18h18 M5 15l-2 3 M19 15l2 3",
  box: "M3 7.5l9-4.5 9 4.5v9l-9 4.5-9-4.5z M3 7.5l9 4.5 9-4.5 M12 12v9 M7.5 5.25l9 4.5",
  lock: "M6 11h12a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1v-8a1 1 0 0 1 1-1z M8 11V7a4 4 0 0 1 8 0v4 M12 15v2",
  key: "M3 15a4 4 0 1 0 8 0 4 4 0 1 0-8 0 M10 12l9-9 M16 6l3 3 M13.5 8.5l2 2",
  pin: "M12 21s-7-6.2-7-11.5a7 7 0 0 1 14 0C19 14.8 12 21 12 21z M9.5 9.5a2.5 2.5 0 1 0 5 0 2.5 2.5 0 1 0-5 0",
  leaf: "M5 19C5 10 10 5 20 4c-1 10-6 15-15 15z M5 19l8-8",
  tree: "M12 2l6 8h-3l4 6H5l4-6H6z M12 16v6",
  wave: "M2 9c2.5-2 5-2 7.5 0s5 2 7.5 0 3.5-1.5 5-.5 M2 15c2.5-2 5-2 7.5 0s5 2 7.5 0 3.5-1.5 5-.5",
  flame: "M12 22a7 7 0 0 0 7-7c0-4-3-6-4-10-2 2-3 4-3 6-1-1-2-2-2-4-2 2-5 5-5 8a7 7 0 0 0 7 7z",
  bolt: "M13 2 4 14h7l-1 8 9-12h-7z",
  snow: "M12 2v20 M3.3 7l17.4 10 M3.3 17l17.4-10 M9 3.5l3 2 3-2 M9 20.5l3-2 3 2",
  sun: "M8 12a4 4 0 1 0 8 0 4 4 0 1 0-8 0 M12 2v2 M12 20v2 M2 12h2 M20 12h2 M4.9 4.9l1.4 1.4 M17.7 17.7l1.4 1.4 M4.9 19.1l1.4-1.4 M17.7 6.3l1.4-1.4",
  moon: "M20 14.5A8 8 0 1 1 9.5 4a6.5 6.5 0 0 0 10.5 10.5z",
  cup: "M4 8h13v6a5 5 0 0 1-5 5H9a5 5 0 0 1-5-5z M17 10h1.5a2.5 2.5 0 0 1 0 5H17 M8 2.5v3 M12 2.5v3",
  target: "M3 12a9 9 0 1 0 18 0 9 9 0 1 0-18 0 M7 12a5 5 0 1 0 10 0 5 5 0 1 0-10 0 M12 12h.01",
  trophy: "M7 4h10v5a5 5 0 0 1-10 0z M7 6H4c0 2 1 3.5 3 4 M17 6h3c0 2-1 3.5-3 4 M12 14v4 M8 21h8 M9 18h6",
  gift: "M3 8h18v4H3z M5 12h14v9H5z M12 8v13 M12 8C10 4 6.5 4 7.5 6.5S11 8 12 8 M12 8c2-4 5.5-4 4.5-1.5S13 8 12 8",
  heart: "M12 20s-8-4.8-8-10.5A4.5 4.5 0 0 1 12 7a4.5 4.5 0 0 1 8 2.5C20 15.2 12 20 12 20z",
  globe: "M3 12a9 9 0 1 0 18 0 9 9 0 1 0-18 0 M3 12h18 M12 3c2.5 2.5 3.5 5.5 3.5 9s-1 6.5-3.5 9 M12 3c-2.5 2.5-3.5 5.5-3.5 9s1 6.5 3.5 9",
};
const NAMES = Object.keys(ICONS);
/** A different color in every row and column of the picker. */
const COLORS = ["#2f7de1", "#1f9d6b", "#e08a00", "#d9483b", "#8a5cd6", "#0f9fb5"];
/** How many icons a row of the picker holds. */
const COLUMNS = 6;

function WorkspaceIcon({ name, size = 18 }: { name: string; size?: number }) {
  const at = NAMES.indexOf(name);
  return (
    <svg class="workspace-icon" width={size} height={size} viewBox="0 0 24 24" fill="none" aria-hidden="true"
      stroke={COLORS[(at + Math.floor(at / COLUMNS)) % COLORS.length]} stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
      <path d={ICONS[name]} />
    </svg>
  );
}

/** One that was saved without an icon, or with one that is gone, still gets the same one each time. */
const iconOf = (item: Workspace) =>
  item.icon && item.icon in ICONS ? item.icon : NAMES[[...item.key].reduce((sum, c) => sum + c.charCodeAt(0), 0) % NAMES.length];

const unusedIcon = (items: Workspace[]) => {
  const used = new Set(items.map(iconOf));
  return NAMES.find((icon) => !used.has(icon)) ?? NAMES[items.length % NAMES.length];
};

const workspaces = () => savedItems.value.filter((item): item is Workspace => item.kind === "workspace");

/** One square at the start of the tabs: the set of tabs this window works in, and the others to switch to. */
export function WorkspaceSwitcher() {
  // The workspace whose name is being edited, in the button's place.
  const [renaming, setRenaming] = useState<string | null>(null);
  const finished = useRef(false);
  const button = useRef<HTMLButtonElement>(null);
  const items = workspaces();
  const here = items.find((item) => item.key === current.value);
  const edited = items.find((item) => item.key === renaming);

  const rename = (key: string) => {
    finished.current = false;
    setRenaming(key);
  };
  // Enter moves the focus away as well, which would end the edit a second time.
  const done = (name: string | null) => {
    if (finished.current) return;
    finished.current = true;
    setRenaming(null);
    const named = name?.trim();
    if (!edited || !named || named === edited.name) return;
    if (items.some((item) => item.key !== edited.key && sameName(item.name, named))) return notify(t("workspaceNameTaken", named));
    updateItem(edited.key, { name: named });
  };
  const create = (fromTabs: boolean) => {
    try {
      const stops = fromTabs ? openStops() : { tabs: [homeStop()], active: 0 };
      const made = saveItem({ kind: "workspace", name: newWorkspaceName(), icon: unusedIcon(items), ...stops });
      if (fromTabs) current.value = made;
      else void openWorkspace(stops.tabs, 0, false, () => (current.value = made)).catch(fail);
      rename(made);
    } catch (error) { fail(error); }
  };
  const remove = (key: string) => {
    removeItem(key);
    if (current.peek() === key) current.value = null;
  };

  /** What can be done with one workspace, beside it in the list. */
  const actions = (item: Workspace): Item[] => {
    const open = item === here;
    return [
      ...(open ? [] : [
        { label: t("switchWorkspace"), icon: "open" as const, main: true, run: () => switchTo(item) },
        { label: t("addWorkspaceTabs"), icon: "newTab" as const, run: () => void openWorkspace(item.tabs, item.active, true).catch(fail) },
        { label: t("replaceWorkspace"), icon: "refresh" as const, run: () => updateItem(item.key, openStops()) },
      ]),
      { label: t("rename"), icon: "rename", run: () => rename(item.key), line: !open },
      { label: t("removeNamed"), icon: "trash", run: () => remove(item.key) },
    ];
  };

  const menuItems = (): Item[] => [
    ...items.map((item): Item => ({
      label: item.name, art: <WorkspaceIcon name={iconOf(item)} size={16} />, checked: item === here, keys: String(item.tabs.length),
      run: () => switchTo(item), sub: () => actions(item),
    })),
    { label: t("newWorkspace"), icon: "add", run: () => create(false), line: items.length > 0 },
    { label: t("saveWorkspace"), icon: "copy", run: () => create(true) },
    ...(here ? [{
      label: t("workspaceIcon"), art: <WorkspaceIcon name={iconOf(here)} size={16} />, grid: COLUMNS, line: true,
      sub: () => NAMES.map((icon): Item => ({
        label: icon, art: <WorkspaceIcon name={icon} size={20} />, checked: icon === iconOf(here), run: () => updateItem(here.key, { icon }),
      })),
    }] : []),
  ];

  if (edited) {
    return (
      <span class="workspace-button editing">
        <WorkspaceIcon name={iconOf(edited)} />
        <NameEditor key={edited.key} text={edited.name} whole done={done} />
      </span>
    );
  }
  return (
    <button
      ref={button} class="icon workspace-button" aria-haspopup="menu" title={here ? `${t("workspaces")}: ${here.name}` : t("workspaces")}
      aria-label={here ? `${t("workspaces")}: ${here.name}` : t("workspaces")}
      onClick={() => dropDown(button.current!, menuItems())}
      onContextMenu={(e) => {
        e.preventDefault();
        e.stopPropagation();
        openAt(e.clientX, e.clientY, menuItems(), undefined, button.current!);
      }}
      onKeyDown={(e) => {
        if (e.key !== "F2" || !here || e.altKey || e.ctrlKey) return;
        e.preventDefault();
        rename(here.key);
      }}
    >
      {here ? <WorkspaceIcon name={iconOf(here)} /> : <Glyph name="content" />}
    </button>
  );
}
