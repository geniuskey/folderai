import { t } from "../i18n";
import { focusPane } from "../split";
import { activeId, analyzing, onAppFavorites, onDrives, tabs, tabTitle } from "../store";
import type { Tab } from "../store";
import { Analysis } from "./Analysis";
import { FileList } from "./FileList";
import { FileIcon, Glyph, placeIcon } from "./Icon";
import { Drives } from "./Places";
import { AppFavorites } from "./AppFavorites";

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

function Pane({ tab, on }: { tab: Tab; on: boolean }) {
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
        <span class="text">{title}</span>
      </header>
      <div class={`pane-body${analysis ? " split" : ""}${analysis && on ? " charted" : ""}`}>
        {onAppFavorites(tab) ? <AppFavorites /> : onDrives(tab) ? <Drives tab={tab} /> : <FileList key={`list-${tab.id}`} tab={tab} />}
        {analysis && on && <Analysis key={`analysis-${tab.id}`} tab={tab} />}
      </div>
    </section>
  );
}
