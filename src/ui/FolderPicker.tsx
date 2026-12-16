import { useEffect, useState } from "preact/hooks";
import { api, type CompareOptions } from "../api";
import { comparePaths } from "../folderCompare";
import { errorText, t } from "../i18n";
import { asError, dialog, fail, favorites, inFolder, tabs, type Dialog } from "../store";
import { Modal } from "./Modal";

type Initial = Extract<Dialog, { type: "compareFolders" }>;

export function FolderPicker({ initial, close }: { initial: Initial; close: () => void }) {
  const [left, setLeft] = useState(initial.left);
  const [right, setRight] = useState(initial.right);
  const [by, setBy] = useState<CompareOptions["by"]>("content");
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState("");
  const [typed, setTyped] = useState("");
  const [matches, setMatches] = useState<string[]>([]);
  const paths = new Set([...tabs.value.filter(inFolder), ...favorites.value].map(x => x.path).concat(matches));

  useEffect(() => {
    if (!typed) return;
    let live = true;
    const timer = setTimeout(() => {
      void api.completePath(typed, null).then(items => {
        if (live) setMatches(items.filter(x => x.folder).map(x => x.text));
      }, () => {});
    }, 150);
    return () => { live = false; clearTimeout(timer); };
  }, [typed]);

  const ready = left.trim() && right.trim() && !checking;
  const submit = async () => {
    if (!ready) return;
    setChecking(true);
    try {
      const roots = await api.compareRoots(left, right);
      if (dialog.peek() !== initial) return;
      close();
      void comparePaths(...roots, by).catch(fail);
    } catch (e) {
      const { code, detail } = asError(e);
      setError(code === "intoItself" ? t("compareChoose") : `${errorText(code)} ${detail}`.trim());
      setChecking(false);
    }
  };
  const field = (id: string, label: string, value: string, set: (path: string) => void, focus: boolean) => <>
    <label for={id}>{label}</label>
    <input id={id} list="compare-paths" value={value} spellcheck={false} required disabled={checking} autoFocus={focus}
      onFocus={() => { setMatches([]); setTyped(value); }}
      onInput={e => { setError(""); set(e.currentTarget.value); setTyped(e.currentTarget.value); setMatches([]); }} />
  </>;
  return <Modal title={t("compareFolders")} onCancel={close} actions={<>
    <button class="primary" form="compare-path-form" disabled={!ready}>{checking ? t("loading") : t("compareStart")}</button>
    <button class="standard" onClick={close}>{t("cancel")}</button>
  </>}>
    <form class="form" id="compare-path-form" onSubmit={e => { e.preventDefault(); void submit(); }}>
      <p class="muted">{t("comparePathHint")}</p>
      {field("compare-left", t("compareLeftFolder"), left, setLeft, !initial.left)}
      {field("compare-right", t("compareRightFolder"), right, setRight, !!initial.left)}
      <datalist id="compare-paths">
        {[...paths].filter(path => path && !path.startsWith("\0")).map(path => <option key={path} value={path} />)}
      </datalist>
      <label for="compare-method">{t("compareBy")}</label>
      <select id="compare-method" value={by} disabled={checking}
        onChange={e => setBy(e.currentTarget.value === "time" ? "time" : "content")}>
        <option value="content">{t("compareByContent")}</option>
        <option value="time">{t("compareByTime")}</option>
      </select>
      {error && <span class="warning" role="alert">{error}</span>}
    </form>
  </Modal>;
}
