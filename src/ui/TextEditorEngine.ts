import * as monaco from "monaco-editor";
import EditorWorker from "monaco-editor/esm/vs/editor/editor.worker?worker";
import CssWorker from "monaco-editor/esm/vs/language/css/css.worker?worker";
import HtmlWorker from "monaco-editor/esm/vs/language/html/html.worker?worker";
import JsonWorker from "monaco-editor/esm/vs/language/json/json.worker?worker";
import TypeScriptWorker from "monaco-editor/esm/vs/language/typescript/ts.worker?worker";
import type { Row } from "../api";
import { guessLanguage, normalize } from "../highlight";

self.MonacoEnvironment = {
  getWorker(_id, language) {
    switch (language) {
      case "css": case "less": case "scss": return new CssWorker();
      case "html": case "handlebars": case "razor": return new HtmlWorker();
      case "json": return new JsonWorker();
      case "typescript": case "javascript": return new TypeScriptWorker();
      default: return new EditorWorker();
    }
  },
};

export function createEditor(host: HTMLElement, row: Row, contents: string, wrap: boolean, label: string) {
  const guessed = guessLanguage(row.name, row.ext, contents).lang;
  const languages = monaco.languages.getLanguages();
  const filename = row.name.toLowerCase();
  const language = languages.find((mode) => mode.filenames?.some((name) => name.toLowerCase() === filename))
    ?? languages.find((mode) => mode.extensions?.includes(`.${row.ext}`))
    ?? languages.find((mode) => mode.id === guessed || mode.aliases?.some((name) => name.toLowerCase() === guessed));
  const model = monaco.editor.createModel(normalize(contents), language?.id ?? "plaintext");
  model.setEOL(monaco.editor.EndOfLineSequence.LF);
  const dark = matchMedia("(prefers-color-scheme: dark)");
  const syncTheme = () => monaco.editor.setTheme(dark.matches ? "vs-dark" : "vs");
  syncTheme();
  dark.addEventListener("change", syncTheme);
  const editor = monaco.editor.create(host, {
    model,
    ariaLabel: label,
    automaticLayout: true,
    fontFamily: "Cascadia Mono, Consolas, monospace",
    fontSize: 12,
    lineNumbersMinChars: 3,
    lineDecorationsWidth: 6,
    folding: false,
    glyphMargin: false,
    overviewRulerLanes: 0,
    minimap: { enabled: false },
    mouseWheelZoom: true,
    // Alt with a drag selects a block, as in Notepad++; Ctrl with a click adds a cursor.
    multiCursorModifier: "ctrlCmd",
    scrollBeyondLastLine: false,
    tabCompletion: "on",
    wordWrap: wrap ? "on" : "off",
    fixedOverflowWidgets: true,
  });
  return {
    editor, model, language: language?.aliases?.[0] ?? language?.id,
    dispose() {
      dark.removeEventListener("change", syncTheme);
      editor.dispose();
      model.dispose();
    },
  };
}
