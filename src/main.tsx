import { render } from "preact";
import { api } from "./api";
import { receiveDrops } from "./drag";
import { hideSplash, removeSplash, splashError, splashStep } from "./splash";
import { errorText, loadLanguage, locale } from "./i18n";
import { asError, start, summonedAtStart } from "./store";
import "./styles.css";
// Before the first paint, so that the style sheet knows whether to animate.
import "./motion";
import { Shell } from "./ui/Shell";
import { focusSearch, followSummons } from "./ui/SearchBox";
import { OS } from "./os";
import { loadGlyphs, preloadIcon } from "./ui/Icon";
import { appTiles } from "./appFavorites";
import { receiveTabs } from "./ui/Tabs";

/** Favorite apps' icons, at the sizes their tiles show them, and the code of the page. */
function preloadAppFavorites() {
  const tiles = appTiles.peek();
  if (!tiles.length) return;
  void import("./ui/AppFavorites");
  for (const tile of tiles) {
    if (tile.kind === "app") preloadIcon({ kind: "app", value: tile.id }, 58);
    else {
      for (const app of tile.apps.slice(0, 4)) preloadIcon({ kind: "app", value: app.id }, 21);
      for (const app of tile.apps) preloadIcon({ kind: "app", value: app.id }, 58);
    }
  }
}

const root = document.getElementById("app")!;
document.documentElement.dataset.os = OS;
splashStep("boot");

// Other windows can hand over tabs as soon as this one has started.
Promise.all([receiveTabs().then(start), loadGlyphs()]).then(([covered]) => covered).then(
  (covered) => {
    render(<Shell />, root);
    if (covered) {
      // The window is still hidden, or was shown with this splash if it took too long.
      removeSplash();
    } else {
      // After the first paint, so the splash never uncovers an empty window.
      requestAnimationFrame(() => requestAnimationFrame(hideSplash));
    }
    void api.windowReady();
    requestIdleCallback(preloadAppFavorites);
    void receiveDrops();
    void followSummons();
    if (summonedAtStart) focusSearch();
  },
  async (e) => {
    // Startup may have failed before the language was loaded.
    await loadLanguage(locale.peek()).catch(() => {});
    const { code, detail } = asError(e);
    const text = `${errorText(code)} ${detail}`;
    if (!splashError(text)) root.textContent = text;
    void api.windowReady();
  },
);
