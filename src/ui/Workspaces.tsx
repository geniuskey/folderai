import { useRef, useState } from "preact/hooks";
import { t } from "../i18n";
import { useFold } from "../motion";
import { removeItem, saveItem, savedItems, updateItem } from "../savedItems";
import { fail, notify, openWorkspace, tabTitle, tabs, THIS_PC } from "../store";
import type { Tab } from "../store";
import { Glyph } from "./Icon";
import { openAt, sidebarVisibilityItems } from "./Menu";
import { NameEditor } from "./NameEditor";

type Workspace = Extract<typeof savedItems.value[number], { kind: "workspace" }>;

/** The tabs that are open now, to be kept under a name. */
function openTabs(tab: Tab) {
  return {
    tabs: tabs.value.map(({ path, query }) => ({ path, query })),
    active: Math.max(0, tabs.value.findIndex(({ id }) => id === tab.id)),
  };
}

/** Each tab of a workspace on a line of its own, for its tooltip. */
const outline = (item: Workspace) =>
  [item.name, ...item.tabs.map(({ path, query }) => (path === THIS_PC ? t("thisPc") : path) + (query ? ` · ${query}` : ""))].join("\n");

/** Saved sets of tabs in the navigation pane, under a heading like Network's. */
export function WorkspacesSection({ tab }: { tab: Tab }) {
  const [open, setOpen] = useState(true);
  // The workspace whose name is being edited, or "" for one being saved.
  const [editing, setEditing] = useState<string | null>(null);
  const finished = useRef(false);
  const items = savedItems.value.filter((item): item is Workspace => item.kind === "workspace");
  const expandable = items.length > 0 || editing !== null;
  const shown = open && expandable;
  const fold = useFold<HTMLUListElement>(shown);

  const startSaving = () => {
    finished.current = false;
    setOpen(true);
    setEditing("");
  };
  const startRenaming = (key: string) => {
    finished.current = false;
    setEditing(key);
  };
  // Enter moves the focus away as well, which would end the edit a second time.
  const done = (name: string | null) => {
    if (finished.current) return;
    finished.current = true;
    const key = editing;
    setEditing(null);
    const named = name?.trim();
    if (key === null || !named) return;
    try {
      if (key === "") {
        saveItem({ kind: "workspace", name: named, ...openTabs(tab) });
        notify(named + " ✓");
      } else updateItem(key, { name: named });
    } catch (error) { fail(error); }
  };

  const headMenu = (e: MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    openAt(e.clientX, e.clientY, [
      ...(expandable ? [{ label: t(shown ? "collapse" : "expand"), icon: shown ? "up" as const : "down" as const, run: () => setOpen(!shown) }] : []),
      { label: t("saveWorkspace"), icon: "add", run: startSaving },
      ...sidebarVisibilityItems().map((item, i) => (i ? item : { ...item, line: true })),
    ], undefined, (e.currentTarget as HTMLElement).querySelector<HTMLElement>(".place") ?? undefined);
  };

  const itemMenu = (e: MouseEvent, item: Workspace) => {
    e.preventDefault();
    e.stopPropagation();
    openAt(e.clientX, e.clientY, [
      { label: t("open"), icon: "open", main: true, run: () => openWorkspace(item.tabs, item.active).catch(fail) },
      { label: t("rename"), icon: "rename", run: () => startRenaming(item.key), line: true },
      { label: t("replaceWorkspace"), icon: "refresh", run: () => updateItem(item.key, openTabs(tab)) },
      { label: t("removeNamed"), icon: "trash", run: () => removeItem(item.key), line: true },
    ], undefined, (e.currentTarget as HTMLElement).querySelector<HTMLElement>(".place") ?? undefined);
  };

  const editor = (text: string) => (
    <span class="place">
      <span class="glyph-icon"><Glyph name="content" /></span>
      <NameEditor key={editing} text={text} whole done={done} />
    </span>
  );

  return (
    <>
      <hr />
      <ul id="workspaces" aria-label={t("workspaces")}>
        <li>
          <div class="entry" onContextMenu={headMenu}>
            <button class={shown ? "expand open" : "expand"} tabIndex={-1} disabled={!expandable} aria-label={`${t(shown ? "collapse" : "expand")}: ${t("workspaces")}`}
              onClick={() => setOpen(!shown)}>
              {expandable && <Glyph name="right" />}
            </button>
            <button class="place" title={t("workspaces")} aria-expanded={expandable ? shown : undefined}
              onClick={() => (expandable ? setOpen(!shown) : startSaving())}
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
              <span class="glyph-icon"><Glyph name="content" /></span>
              <span class="text">{t("workspaces")}</span>
            </button>
            <button class="pin add" title={t("saveWorkspace")} aria-label={t("saveWorkspace")} onClick={startSaving}>
              <Glyph name="add" />
            </button>
          </div>
          {fold.shown && (
            <ul ref={fold.ref} inert={fold.closing}>
              {editing === "" && <li><div class="entry">{editor(tabTitle(tab))}</div></li>}
              {items.map((item) => (
                <li key={item.key}>
                  <div class="entry" onContextMenu={(e) => itemMenu(e, item)}>
                    {editing === item.key ? editor(item.name) : <>
                      <button class="place" title={outline(item)}
                        onClick={() => void openWorkspace(item.tabs, item.active).catch(fail)}
                        onKeyDown={(e) => {
                          if (e.key !== "F2" || e.altKey || e.ctrlKey) return;
                          e.preventDefault();
                          e.stopPropagation();
                          startRenaming(item.key);
                        }}>
                        <span class="glyph-icon"><Glyph name="content" /></span>
                        <span class="text">{item.name}</span>
                        <span class="tab-count" aria-label={t("workspaceTabs", item.tabs.length)}>{item.tabs.length}</span>
                      </button>
                      <button class="pin remove" title={t("removeNamed")} aria-label={`${t("removeNamed")} ${item.name}`}
                        onClick={() => removeItem(item.key)}>
                        <Glyph name="close" />
                      </button>
                    </>}
                  </div>
                </li>
              ))}
            </ul>
          )}
        </li>
      </ul>
    </>
  );
}
