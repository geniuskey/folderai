import { toggleCompare } from "../folderCompare";
import { t } from "../i18n";
import { focusPane, toggleSplit } from "../split";
import { activeId, analyzing, comparing, onAppFavorites, onDrives, serverOf, tabs, tabTitle } from "../store";
import type { Tab } from "../store";
import { FileList } from "./FileList";
import { FileIcon, Glyph, placeIcon } from "./Icon";
import { Drives, Shares } from "./Places";
import { Analysis, AppFavorites } from "./lazy";
import { CompareBar } from "./FolderCompare";
import { Splitter } from "./Splitter";

/** The second tab in the place of the other panes, where it takes turns with them. */
export function SplitView({ ids }: { ids: readonly [number, number] }) {
  const [first, second] = ids.map((id) => tabs.value.find((x) => x.id === id));
  return (
    <>
      <main class={comparing.value ? "main compared" : "main"}>
        <CompareBar />
        {first && <Pane tab={first} on={first.id === activeId.value} />}
      </main>
      <aside id="explorer-pane" class="explorer-pane" aria-label={t("splitView")}>
        <Splitter size="aside" left />
        {second && <Pane tab={second} on={second.id === activeId.value} close={toggleSplit} other />}
      </aside>
    </>
  );
}

/** `other` is the pane on the right, whose columns are sized apart from the first's. */
function Pane({ tab, on, close, other = false }: { tab: Tab; on: boolean; close?: () => void; other?: boolean }) {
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
          <button
            id="toggle-compare" class="icon" aria-pressed={comparing.value !== null}
            aria-label={t("compareFolders")} title={`${t("compareFolders")} (Ctrl+Shift+\\)`} onClick={() => void toggleCompare()}
          >
            <Glyph name="compare" />
          </button>
        )}
        {close && (
          <button id="close-explorer" class="icon" aria-label={t("close")} title={t("close")} onClick={close}>
            <Glyph name="close" />
          </button>
        )}
      </header>
      <div class={`pane-body${analysis ? " split" : ""}${analysis && on ? " charted" : ""}`}>
        {onAppFavorites(tab) ? <AppFavorites on={on} /> : onDrives(tab) ? <Drives tab={tab} />
          : serverOf(tab) !== null ? <Shares tab={tab} host={serverOf(tab)!} /> : <FileList key={`list-${tab.id}`} tab={tab} other={other} />}
        {analysis && on && <Analysis key={`analysis-${tab.id}`} tab={tab} />}
      </div>
    </section>
  );
}
