import { useLayoutEffect, useRef, useState } from "preact/hooks";
import { t } from "../i18n";
import { Glyph } from "./Icon";
import { DATES, SIZES, emptyFilters, extensions, filterQuery, readFilters, validRange } from "./filterQuery";
import type { Filters, Interval } from "./filterQuery";
import { dateLabel, sizeLabel } from "./terms";

const GROUPS = [
  ["filterDocuments", "pdf,hwp,hwpx,doc,docx,odt,txt,rtf"],
  ["filterSheets", "xlsx,xls,csv,ods"],
  ["filterPictures", "jpg,jpeg,png,webp,heic,gif,bmp,tif,tiff"],
] as const;

type Props = {
  text: string;
  scope: string;
  close: () => void;
  apply: (query: string) => void;
};

function RangeInputs({ field, value, change }: {
  field: "modified" | "size"; value: Interval; change: (value: Interval) => void;
}) {
  const date = field === "modified";
  return (
    <>
      {(["min", "max"] as const).map((end) => (
        <label key={end}>
          {t(date ? end === "min" ? "filterStart" : "filterEnd" : end === "min" ? "filterSmallest" : "filterLargest")}
          <input id={`filter-${field}-${end}`} spellcheck={false} value={value[end]}
            {...(date ? { type: "date" as const, min: "0001-01-01", max: "9999-12-31" }
              : { type: "text" as const, placeholder: end === "min" ? "1 MB" : "2.5 GB" })}
            onInput={(e) => change({ ...value, [end]: e.currentTarget.value })} />
        </label>
      ))}
    </>
  );
}

const choice = (v: string) => v === "custom" ? { min: "", max: "" } : v;

/** Work on a draft. In particular, a content search doesn't start with
 * each letter of the phrase, or if the user dismisses the picker. */
export function SearchFilters({ text, scope, close, apply }: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const first = useRef<HTMLInputElement>(null);
  const [draft, setDraft] = useState(() => readFilters(text));
  const change = (patch: Partial<Filters>) => setDraft((d) => ({ ...d, ...patch }));
  const files = draft.type !== "folder";
  const ext = extensions(draft.ext);
  const query = filterQuery(draft);
  const problem = draft.query.split('"').length % 2 === 0 ? "filterCloseQuote"
    : !validRange("modified", draft.modified) ? "filterDateProblem"
    : files && ext === null ? "filterBadExt"
    : files && !validRange("size", draft.size) ? "filterSizeProblem"
    : files && draft.content.includes('"') ? "filterBadPhrase" : null;
  useLayoutEffect(() => {
    const el = dialog.current!;
    const place = () => {
      const top = (document.getElementById("search")?.getBoundingClientRect().bottom ?? 60) + 6;
      el.style.top = top + "px";
      el.style.maxHeight = Math.max(0, window.innerHeight - top - 10) + "px";
    };
    place();
    window.addEventListener("resize", place);
    el.showModal();
    first.current?.focus();
    return () => {
      window.removeEventListener("resize", place);
      el.close();
    };
  }, []);

  return (
    <dialog id="search-filters" class="search-filters" ref={dialog} aria-labelledby="filters-title"
      onKeyDown={(e) => e.stopPropagation()}
      onContextMenu={(e) => e.stopPropagation()}
      onCancel={(e) => { e.preventDefault(); close(); }}
      onClick={(e) => {
        if (e.target !== e.currentTarget) return;
        const box = e.currentTarget.getBoundingClientRect();
        if (e.clientX < box.left || e.clientX > box.right || e.clientY < box.top || e.clientY > box.bottom) close();
      }}>
      <form onSubmit={(e) => { e.preventDefault(); if (!problem) apply(query); }}>
        <header>
          <strong id="filters-title">{t("searchFilters")}</strong>
          <span class="text muted" title={scope}>{scope}</span>
          <button type="button" class="icon" aria-label={t("close")} onClick={close}><Glyph name="close" /></button>
        </header>
        <div class="filter-fields">
          <label class="across">{t("filterQuery")}
            <input id="filter-query" ref={first} value={draft.query} spellcheck={false} placeholder={t("filterQueryHint")}
              onInput={(e) => change({ query: e.currentTarget.value })} />
          </label>
          <label>{t("type")}
            <select id="filter-type" value={draft.type} onChange={(e) => change({ type: e.currentTarget.value })}>
              <option value="">{t("filterAll")}</option>
              <option value="file">{t("chipFiles")}</option>
              <option value="folder">{t("chipFolders")}</option>
            </select>
          </label>
          <label>{t("modified")}
            <select id="filter-modified" value={typeof draft.modified === "string" ? draft.modified : "custom"}
              onChange={(e) => change({ modified: choice(e.currentTarget.value) })}>
              <option value="">{t("filterAny")}</option>
              {DATES.map((value) => <option key={value} value={value}>{dateLabel(value)}</option>)}
              <option value="custom">{t("filterCustom")}</option>
            </select>
          </label>
          {typeof draft.modified !== "string" &&
            <RangeInputs field="modified" value={draft.modified} change={(modified) => change({ modified })} />}
          {files && <>
            <label>{t("filterExt")}
              <input id="filter-ext" value={draft.ext} spellcheck={false} placeholder="pdf, hwp, docx"
                aria-invalid={ext === null} onInput={(e) => change({ ext: e.currentTarget.value })} />
            </label>
            <label>{t("size")}
              <select id="filter-size" value={typeof draft.size === "string" ? draft.size : "custom"}
                onChange={(e) => change({ size: choice(e.currentTarget.value) })}>
                <option value="">{t("filterAny")}</option>
                {SIZES.map((value) => <option key={value} value={value}>{sizeLabel(value)}</option>)}
                <option value="custom">{t("filterCustom")}</option>
              </select>
            </label>
            <div class="across filter-presets">
              {GROUPS.map(([label, list]) => (
                <button key={label} type="button" class="chip" title={list} aria-pressed={ext === list}
                  onClick={() => change({ ext: ext === list ? "" : list })}>{t(label)}</button>
              ))}
            </div>
            {typeof draft.size !== "string" && <>
              <RangeInputs field="size" value={draft.size} change={(size) => change({ size })} />
              <small class="across muted">{t("filterUnitHelp")}</small>
            </>}
            <label class="across">{t("filterContent")}
              <input id="filter-content" value={draft.content} spellcheck={false} placeholder={t("filterPhrase")}
                aria-invalid={draft.content.includes('"')} onInput={(e) => change({ content: e.currentTarget.value })} />
            </label>
          </>}
          {problem && <small class="across warning" role="alert">{t(problem)}</small>}
        </div>
        <footer>
          <button type="button" class="link" onClick={() => setDraft(emptyFilters(draft.query))}>{t("filterReset")}</button>
          <span class="grow" />
          <button type="button" class="standard" onClick={close}>{t("cancel")}</button>
          <button type="submit" class="primary" disabled={!!problem || (!text && !query)}>{t(text && !query ? "clearSearch" : "filterApply")}</button>
        </footer>
      </form>
    </dialog>
  );
}
