import { h } from "preact";
import type { ComponentType } from "preact";
import { useEffect, useState } from "preact/hooks";
import { loadLanguages } from "../i18n";
import { fail } from "../store";

/** A part of the window whose code is loaded the first time it is shown. */
function lazy<P extends object>(load: () => Promise<ComponentType<P>>): ComponentType<P> {
  let loaded: ComponentType<P> | null = null;
  let loading: Promise<unknown> | null = null;
  return function Lazy(props: P) {
    const [, setReady] = useState(false);
    useEffect(() => {
      if (loaded) return;
      let dropped = false;
      loading ??= load().then(
        (component) => (loaded = component),
        (e) => {
          loading = null;
          throw e;
        },
      );
      loading.then(() => !dropped && setReady(true), fail);
      return () => {
        dropped = true;
      };
    }, []);
    return loaded ? h(loaded, props) : null;
  };
}

export const Analysis = lazy(() => import("./Analysis").then((m) => m.Analysis));
export const AppFavorites = lazy(() => import("./AppFavorites").then((m) => m.AppFavorites));
export const Assistant = lazy(() => import("./Assistant").then((m) => m.Assistant));
export const Dialogs = lazy(() => import("./Dialogs").then((m) => m.Dialogs));
export const SettingsPane = lazy(() => import("./Dialogs").then((m) => m.SettingsPane));
export const Diagnosis = lazy(() => import("./Diagnosis").then((m) => m.Diagnosis));
/** Commands are found by their names in every language, not only the one in use. */
export const Palette = lazy(() => Promise.all([import("./Palette"), loadLanguages()]).then(([m]) => m.Palette));
export const PreviewPane = lazy(() => import("./Preview").then((m) => m.PreviewPane));
export const Viewer = lazy(() => import("./Preview").then((m) => m.Viewer));
export const FileCompare = lazy(() => import("./FileCompare").then(m => m.FileCompare));
export const FileMerge = lazy(() => import("./FileMerge").then(m => m.FileMerge));
export const FolderResults = lazy(() => import("./CompareResults").then(m => m.FolderResults));
