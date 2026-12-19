import { useState } from "preact/hooks";
import { api, type ComparedFile } from "../api";
import { errorText, t } from "../i18n";
import { WINDOWS } from "../os";
import { asError, dialog, openComparison, type ComparisonTab, type Dialog } from "../store";
import { Modal } from "./Modal";

type Initial = Extract<Dialog, { type: "mergeFiles" }>;
type Into = NonNullable<ComparisonTab["merge"]>["into"];

async function fileAt(typed: string): Promise<ComparedFile> {
  const path = typed.trim();
  const info = await api.itemInfo(path);
  const name = path.split(WINDOWS ? /[\\/]/ : "/").at(-1)!;
  const dot = name.lastIndexOf(".");
  return { path, name, ext: dot > 0 ? name.slice(dot + 1).toLowerCase() : "", modified: info.modified, bytes: info.size ?? undefined };
}

/** Asks for two files and the version both came from, and for which of the three the merged text is saved in place of. */
export function MergePicker({ initial, close }: { initial: Initial; close: () => void }) {
  const [paths, setPaths] = useState({ left: initial.left, base: initial.base, right: initial.right });
  const [into, setInto] = useState<Into>("left");
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState("");
  const typed = [paths.left, paths.base, paths.right].map(path => path.trim());
  const ready = typed.every(Boolean) && !checking;
  const submit = async () => {
    if (!ready) return;
    if (new Set(typed.map(path => (WINDOWS ? path.toLowerCase() : path))).size < 3) return setError(t("mergeDistinct"));
    setChecking(true);
    try {
      const [left, base, right] = await Promise.all(typed.map(fileAt));
      if (dialog.peek() !== initial) return;
      close();
      openComparison([left, right], undefined, { base, into });
    } catch (e) {
      const { code, detail } = asError(e);
      setError(`${errorText(code)} ${detail}`.trim());
      setChecking(false);
    }
  };
  const field = (key: Into, label: string, focus: boolean) => <>
    <label for={`merge-${key}`}>{label}</label>
    <input id={`merge-${key}`} value={paths[key]} spellcheck={false} required disabled={checking} autoFocus={focus}
      onInput={e => { setError(""); setPaths({ ...paths, [key]: e.currentTarget.value }); }} />
  </>;
  const empty = (["left", "base", "right"] as const).find(key => !initial[key]);
  return <Modal title={t("mergeTitle")} onCancel={close} actions={<>
    <button class="primary" form="merge-path-form" disabled={!ready}>{checking ? t("loading") : t("mergeStart")}</button>
    <button class="standard" onClick={close}>{t("cancel")}</button>
  </>}>
    <form class="form" id="merge-path-form" onSubmit={e => { e.preventDefault(); void submit(); }}>
      <p class="muted">{t("mergeHint")}</p>
      {field("left", t("mergeLeft"), empty === "left")}
      {field("base", t("mergeBase"), empty === "base")}
      {field("right", t("mergeRight"), empty === "right")}
      <label for="merge-into">{t("mergeInto")}</label>
      <select id="merge-into" value={into} disabled={checking} onChange={e => setInto(e.currentTarget.value as Into)}>
        <option value="left">{t("mergeLeft")}</option>
        <option value="right">{t("mergeRight")}</option>
        <option value="base">{t("mergeBase")}</option>
      </select>
      {error && <span class="warning" role="alert">{error}</span>}
    </form>
  </Modal>;
}
