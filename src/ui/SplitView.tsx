import { t } from "../i18n";
import { focusPane } from "../split";
import { activeId, analyzing, onAppFavorites, onDrives, tabs, tabTitle } from "../store";
import type { Tab } from "../store";
import { Analysis } from "./Analysis";
import { FileList } from "./FileList";
import { FileIcon, Glyph, placeIcon } from "./Icon";
import { Drives } from "./Places";
import { AppFavorites } from "./AppFavorites";
import { Splitter } from "./Splitter";
import { toggleExplorerPane } from "./commands";

/** Two tabs side by side. The toolbar, preview and assistant follow the active one. */
export function SplitView({ ids }: { ids: readonly [number, number] }) {
  return (
    <main class="main panes">
      {ids.map((id) => {
        const tab = tabs.value.find((x) => x.id === id);
        return tab && <Pane key={id} tab={tab} on={id === activeId.value} />;
      })}
    </main>
  );
}

/** The second tab in the place of the other panes, where it takes turns with them. */
export function ExplorerPane({ ids }: { ids: readonly [number, number] }) {
  const [first, second] = ids.map((id) => tabs.value.find((x) => x.id === id));
  return (
    <>
      <main class="main">{first && <Pane tab={first} on={first.id === activeId.value} />}</main>
      <aside id="explorer-pane" class="explorer-pane" aria-label={t("explorerPane")}>
        <Splitter size="aside" left />
        {second && <Pane tab={second} on={second.id === activeId.value} close={toggleExplorerPane} />}
      </aside>
    </>
  );
}

function Pane({ tab, on, close }: { tab: Tab; on: boolean; close?: () => void }) {
  const analysis = analyzing(tab);
  const title = tab.place ? tabTitle(tab) : "";
  return (
    <section
      class={on ? "pane on" : "pane"}
      aria-label={on ? title : `${t("otherPane")}: ${title}`}
      data-pane={tab.id}
      onMouseDownCapture={() => focusPane(tab.id)}
      onFocusCapture={() => focusPane(tab.id)}
    >
      <header class="pane-head" title={tab.place?.display ?? ""}>
        {onAppFavorites(tab) ? <Glyph name="tiles" /> : tab.place && <FileIcon icon={placeIcon(tab.place)} />}
        <span class="grow text">{title}</span>
        {close && (
          <button id="close-explorer" class="icon" aria-label={t("close")} title={t("close")} onClick={close}>
            <Glyph name="close" />
          </button>
        )}
      </header>
      <div class={`pane-body${analysis ? " split" : ""}${analysis && on ? " charted" : ""}`}>
        {onAppFavorites(tab) ? <AppFavorites /> : onDrives(tab) ? <Drives tab={tab} /> : <FileList key={`list-${tab.id}`} tab={tab} />}
        {analysis && on && <Analysis key={`analysis-${tab.id}`} tab={tab} />}
      </div>
    </section>
  );
}
