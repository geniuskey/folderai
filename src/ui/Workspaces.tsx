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

const workspaces = () => savedItems.value.filter((item): item is Workspace => item.kind === "workspace");

/** At the start of the tabs, as in Edge: the set of tabs this window works in, and the others to switch to. */
export function WorkspaceSwitcher() {
  const [renaming, setRenaming] = useState(false);
  const finished = useRef(false);
  const button = useRef<HTMLButtonElement>(null);
  const items = workspaces();
  const here = items.find((item) => item.key === current.value);

  const rename = () => {
    finished.current = false;
    setRenaming(true);
  };
  // Enter moves the focus away as well, which would end the edit a second time.
  const done = (name: string | null) => {
    if (finished.current) return;
    finished.current = true;
    setRenaming(false);
    const named = name?.trim();
    if (!here || !named || named === here.name) return;
    if (items.some((item) => item.key !== here.key && sameName(item.name, named))) return notify(t("workspaceNameTaken", named));
    updateItem(here.key, { name: named });
  };
  const create = (fromTabs: boolean) => {
    try {
      const stops = fromTabs ? openStops() : { tabs: [homeStop()], active: 0 };
      const made = saveItem({ kind: "workspace", name: newWorkspaceName(), ...stops });
      if (fromTabs) current.value = made;
      else void openWorkspace(stops.tabs, 0, false, () => (current.value = made)).catch(fail);
      rename();
    } catch (error) { fail(error); }
  };

  const menuItems = (): Item[] => {
    const others = items.filter((item) => item !== here);
    return [
      ...items.map((item): Item => ({
        label: item.name, checked: item === here, keys: String(item.tabs.length), run: () => switchTo(item),
      })),
      { label: t("newWorkspace"), icon: "add", run: () => create(false), line: items.length > 0 },
      { label: t("saveWorkspace"), icon: "copy", run: () => create(true) },
      ...(others.length ? [{
        label: t("addWorkspaceTabs"), icon: "newTab" as const,
        sub: () => others.map((item): Item => ({ label: item.name, run: () => void openWorkspace(item.tabs, item.active, true).catch(fail) })),
      }] : []),
      ...(here ? [
        { label: t("rename"), icon: "rename" as const, run: rename, line: true },
        { label: t("removeNamed"), icon: "trash" as const, run: () => {
          removeItem(here.key);
          current.value = null;
        } },
      ] : []),
    ];
  };

  if (renaming && here) {
    return (
      <span class="workspace-button editing">
        <Glyph name="content" />
        <NameEditor key={here.key} text={here.name} whole done={done} />
      </span>
    );
  }
  const label = here?.name ?? t("workspaces");
  return (
    <button
      ref={button} class="workspace-button" aria-haspopup="menu" title={here ? `${t("workspaces")}: ${here.name}` : t("workspaces")}
      onClick={() => dropDown(button.current!, menuItems())}
      onContextMenu={(e) => {
        e.preventDefault();
        e.stopPropagation();
        openAt(e.clientX, e.clientY, menuItems(), undefined, button.current!);
      }}
      onKeyDown={(e) => {
        if (e.key !== "F2" || !here || e.altKey || e.ctrlKey) return;
        e.preventDefault();
        rename();
      }}
    >
      <Glyph name="content" />
      {here && <span class="text">{label}</span>}
      <Glyph name="down" />
    </button>
  );
}
