import type { ComponentChildren } from "preact";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Failure, IndexStatus, Issue, PathKey, PlanItem, PreviewKind, Settings } from "../api";
import { bytes, number } from "../format";
import { errorText, t } from "../i18n";
import type { Key } from "../i18n";
import { DEFAULTS, layout, setLayout } from "../layout";
import type { Layout } from "../layout";
import { DEFAULT_TYPES, defaultsByKind, KINDS, parseExtensions, withType } from "../preview";
import { toolChoices } from "./commands";
import { Glyph } from "./Icon";
import { Splitter } from "./Splitter";
import { UpdateSection } from "./Update";
import { asError, closeSettings, confirmPlan, confirmUndo, dialog, discardPlan, portable, saveSettings, settings } from "../store";
import type { Dialog, SettingsPage } from "../store";

type Of<T extends Dialog["type"]> = Extract<Dialog, { type: T }>;
const close = () => (dialog.value = null);

export function Dialogs() {
  const d = dialog.value;
  if (!d) return null;
  switch (d.type) {
    case "trash":
      return <TrashDialog d={d} />;
    case "paste":
      return <PasteDialog d={d} />;
    case "undo":
      return <UndoDialog d={d} />;
    case "report":
      return <ReportDialog d={d} />;
    case "issues":
      return <IssuesDialog d={d} />;
  }
}

/** Native modal: keeps focus inside, and Escape always means cancel. */
function Modal(props: {
  title: string; class?: string; onCancel: () => void; children: ComponentChildren; actions: ComponentChildren;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  // Layout effects run with the update itself. A late focus change could take
  // focus from whatever the user did right after closing the dialog.
  useLayoutEffect(() => {
    const el = ref.current!;
    el.showModal();
    return () => {
      el.close();
      document.getElementById("list")?.focus();
    };
  }, []);
  return (
    <dialog
      ref={ref}
      class={props.class}
      aria-labelledby="dialog-title"
      onKeyDown={(e) => e.stopPropagation()}
      onCancel={(e) => {
        e.preventDefault();
        props.onCancel();
      }}
    >
      <h2 id="dialog-title">{props.title}</h2>
      <div class="body">{props.children}</div>
      <div class="actions">{props.actions}</div>
    </dialog>
  );
}

function shown(path: string): string {
  return path.startsWith("\0") ? "…" : path;
}

function Items({ items }: { items: PlanItem[] }) {
  const [limit, setLimit] = useState(200);
  return (
    <ul class="targets">
      {items.slice(0, limit).map((i) => (
        <li key={i.path}>
          <span class="path" title={shown(i.path)}>{i.path.startsWith("\0") ? i.name : i.path}</span>
          <span class="muted">{i.size === null ? t(i.kind === "link" ? "link" : "folder") : bytes(i.size)}</span>
          {i.conflict && !i.replaceable && <span class="badge">{t("folderConflict")}</span>}
        </li>
      ))}
      {items.length > limit && (
        <li>
          <button class="link" onClick={() => setLimit(limit + 1000)}>
            {t("showMore", number(items.length - limit))}
          </button>
        </li>
      )}
    </ul>
  );
}

function Failures({ list }: { list: Failure[] }) {
  if (!list.length) return null;
  return (
    <ul class="targets failures">
      {list.slice(0, 500).map((f, i) => (
        <li key={i}>
          <span class="path" title={f.path}>{f.path}</span>
          <span title={f.error.detail}>{errorText(f.error.code)}</span>
        </li>
      ))}
      {list.length > 500 && <li>+{number(list.length - 500)}</li>}
    </ul>
  );
}

/** Undoing a copy, or redoing a deletion, sends items to the Recycle Bin. */
function UndoDialog({ d }: { d: Of<"undo"> }) {
  const { recycles, kind } = d.preview;
  const [limit, setLimit] = useState(200);
  return (
    <Modal
      title={t(d.redo ? "redoOf" : "undoOf", t(`change_${kind}`))}
      onCancel={close}
      actions={
        <>
          <button class="standard" autofocus onClick={close}>{t("cancel")}</button>
          <button id="confirm" class="danger" onClick={() => void confirmUndo(d.preview, d.redo)}>
            {t("trashConfirm")}
          </button>
        </>
      }
    >
      <p>{t("trashText", number(recycles.length))}</p>
      <ul class="targets">
        {recycles.slice(0, limit).map((path) => (
          <li key={path}><span class="path" title={shown(path)}>{shown(path)}</span></li>
        ))}
        {recycles.length > limit && (
          <li>
            <button class="link" onClick={() => setLimit(limit + 1000)}>
              {t("showMore", number(recycles.length - limit))}
            </button>
          </li>
        )}
      </ul>
    </Modal>
  );
}

function TrashDialog({ d }: { d: Of<"trash"> }) {
  const cancel = () => discardPlan(d.token);
  return (
    <Modal
      title={t(d.permanent ? "deleteTitle" : "trashTitle")}
      onCancel={cancel}
      actions={
        <>
          <button class="standard" autofocus onClick={cancel}>{t("cancel")}</button>
          <button
            id="confirm"
            class="danger"
            disabled={d.plan.items.length === 0}
            onClick={() => void confirmPlan(d, "skip")}
          >
            {t(d.permanent ? "deleteConfirm" : "trashConfirm")}
          </button>
        </>
      }
    >
      <p>{t(d.permanent ? "deleteText" : "trashText", number(d.plan.items.length))}</p>
      <Items items={d.plan.items} />
      <Failures list={d.plan.rejected} />
    </Modal>
  );
}

function PasteDialog({ d }: { d: Of<"paste"> }) {
  const { plan } = d;
  const conflicts = plan.items.filter((i) => i.conflict);
  const cancel = () => discardPlan(d.token);
  const run = (how: "skip" | "keepBoth" | "replace") => void confirmPlan(d, how);
  return (
    <Modal
      title={t("pasteTitle")}
      onCancel={cancel}
      actions={
        conflicts.length > 0 ? (
          <>
            <button class="standard" autofocus onClick={cancel}>{t("cancel")}</button>
            <button id="skip" class="standard" onClick={() => run("skip")}>{t("skipConflicts")}</button>
            <button id="keep-both" class="standard" onClick={() => run("keepBoth")}>{t("keepBoth")}</button>
            {conflicts.some((i) => i.replaceable) && (
              <button id="replace" class="danger" onClick={() => run("replace")}>{t("replaceFiles")}</button>
            )}
          </>
        ) : (
          <>
            <button class="standard" autofocus onClick={cancel}>{t("cancel")}</button>
            <button id="confirm" class="primary" onClick={() => run("skip")}>{t("continue")}</button>
          </>
        )
      }
    >
      {plan.recyclesSources && (
        <>
          <p>{t("crossVolumeText")}</p>
          <Items items={plan.items} />
        </>
      )}
      {conflicts.length > 0 && (
        <>
          <p>{t("conflictText", number(conflicts.length))}</p>
          <Items items={conflicts} />
          <p class="muted">{t("replaceHelp")}</p>
        </>
      )}
      <Failures list={plan.rejected} />
    </Modal>
  );
}

function ReportDialog({ d }: { d: Of<"report"> }) {
  const { done, skipped, failures } = d.report;
  return (
    <Modal
      title={t("resultTitle")}
      onCancel={close}
      actions={<button id="confirm" class="primary" autofocus onClick={close}>{t("ok")}</button>}
    >
      <p id="report">{t("resultDone", number(done), number(skipped), number(failures.length))}</p>
      <Failures list={failures} />
    </Modal>
  );
}

function IssuesDialog({ d }: { d: Of<"issues"> }) {
  const [rows, setRows] = useState<{ issue: Issue; path: string }[]>([]);
  const load = () =>
    api.scanIssues(d.scan, rows.length, 200).then((next) => setRows((r) => [...r, ...next]), () => {});
  useEffect(() => void load(), []);
  return (
    <Modal
      title={t("issuesTitle")}
      onCancel={close}
      actions={<button class="primary" autofocus onClick={close}>{t("close")}</button>}
    >
      <ul id="issues" class="targets">
        {rows.map((r, i) => (
          <li key={i} data-issue={r.issue}>
            <span class="path" title={r.path}>{r.path}</span>
            <span>{t(`issue_${r.issue}` as Key)}</span>
          </li>
        ))}
        {rows.length > 0 && rows.length < d.total && (
          <li>
            <button class="link" onClick={() => void load()}>{t("showMore", number(d.total - rows.length))}</button>
          </li>
        )}
      </ul>
    </Modal>
  );
}

/** What "Restore defaults" sets on each page, as in the core. */
const PAGES = {
  general: {
    saved: { language: "system", start: "home", singleClick: false, confirmTrash: false, tray: true, autostart: false, winE: false, hotkey: "Alt+Space", autoUpdate: true },
    view: {},
  },
  view: {
    saved: {
      showHidden: false, showSystem: false, fullPathTitle: false, expandToFolder: false, driveLetters: true,
      hideEmptyDrives: true, colorSpecial: false, tooltips: true, iconsOnly: false, statusBar: true, typeToSearch: false,
    },
    view: {
      compact: DEFAULTS.compact, sidebar: DEFAULTS.sidebar, checkboxes: DEFAULTS.checkboxes,
      extensions: DEFAULTS.extensions, columns: DEFAULTS.columns, hiddenTools: DEFAULTS.hiddenTools,
      twoLineToolbar: DEFAULTS.twoLineToolbar,
    },
  },
  search: {
    saved: {
      searchSubfolders: true, searchContents: false, searchIndex: true, indexSkipDrives: [],
      indexExclude: ["$Recycle.Bin", "System Volume Information"], sizeRecords: true,
    },
    view: {},
  },
  preview: { saved: { preview: { types: {}, sniffText: true } }, view: {} },
  ai: null,
} satisfies Record<string, { saved: Partial<Settings>; view: Partial<Layout> } | null>;
type Page = keyof typeof PAGES;
const PAGE_NAMES: Record<Page, Key> = {
  general: "pageGeneral", view: "pageView", search: "pageSearch", preview: "pagePreview", ai: "pageAi",
};

type Flags<T> = { [K in keyof T]-?: T[K] extends boolean ? K : never }[keyof T];

/** The settings, in the place of the panes beside the list. Nothing applies until they are saved. */
export function SettingsPane({ page: first }: { page?: SettingsPage }) {
  const close = closeSettings;
  const [page, setPage] = useState<Page>(first ?? "general");
  const [draft, setDraft] = useState<Settings>(settings.peek()!);
  const [view, setView] = useState<Partial<Layout>>({});
  const [models, setModels] = useState<string[]>([]);
  const [message, setMessage] = useState("");
  const ai = (change: Partial<Settings["ai"]>) => setDraft((s) => ({ ...s, ai: { ...s.ai, ...change } }));
  const problem = (e: unknown) => {
    const { code, detail } = asError(e);
    setPage("ai");
    setMessage(`${errorText(code)} ${detail}`);
  };
  const defaults = PAGES[page];

  const loads = useRef(0);
  async function loadModels() {
    const load = ++loads.current;
    setMessage(t("loading"));
    try {
      const found = await api.aiModels(draft.ai.endpoint);
      if (load !== loads.current) return;
      setModels(found);
      setMessage(t("aiModelsFound", found.length));
      setDraft((s) => (s.ai.model || !found[0] ? s : { ...s, ai: { ...s.ai, model: found[0] } }));
    } catch (e) {
      if (load === loads.current) problem(e);
    }
  }

  // While the address is being typed, it is asked only once typing pauses.
  const loadOn = page === "ai" && draft.ai.enabled;
  useEffect(() => {
    if (!loadOn) return;
    const timer = window.setTimeout(() => void loadModels(), 400);
    return () => window.clearTimeout(timer);
  }, [loadOn, draft.ai.endpoint]);
  // A saved model stays selectable while the endpoint does not list it.
  const choices = draft.ai.model && !models.includes(draft.ai.model) ? [draft.ai.model, ...models] : models;
  const vision = draft.ai.visionModel;
  const visionChoices = vision && !models.includes(vision) ? [vision, ...models] : models;

  const box = (id: string, label: Key, checked: boolean, change: (on: boolean) => void, disabled = false) => (
    <label class="check">
      <input
        id={id} type="checkbox" checked={checked} disabled={disabled}
        onChange={(e) => change(e.currentTarget.checked)}
      />
      {t(label)}
    </label>
  );
  const option = (key: Flags<Settings> & Key, label: Key = key, disabled = false) =>
    box(`option-${key}`, label, draft[key], (on) => setDraft((s) => ({ ...s, [key]: on })), disabled);
  const viewOption = (key: Flags<Layout>, label: Key) =>
    box(`option-${key}`, label, view[key] ?? layout.peek()[key], (on) => setView((v) => ({ ...v, [key]: on })));
  const choice = (key: "singleClick" | "typeToSearch", label: Key, off: Key, on: Key) => (
    <fieldset>
      <legend>{t(label)}</legend>
      {[false, true].map((value) => (
        <label key={String(value)} class="check">
          <input
            type="radio" name={key} value={String(value)} checked={draft[key] === value}
            onChange={() => setDraft((s) => ({ ...s, [key]: value }))}
          />
          {t(value ? on : off)}
        </label>
      ))}
    </fieldset>
  );

  const actions = (
        <>
          {defaults && (
            <button
              id="restore-defaults"
              class="standard"
              onClick={() => {
                setDraft((s) => ({ ...s, ...defaults.saved }) as Settings);
                setView((v) => ({ ...v, ...defaults.view }));
              }}
            >
              {t("restoreDefaults")}
            </button>
          )}
          <span class="grow" />
          <button class="standard" onClick={close}>{t("cancel")}</button>
          <button
            id="save-settings"
            class="primary"
            onClick={() => {
              // Favorites may have changed while this was open.
              const indexExclude = draft.indexExclude.map((x) => x.trim()).filter(Boolean);
              void saveSettings({ ...draft, indexExclude, favorites: settings.peek()!.favorites }).then(() => {
                setLayout(view);
                close();
              }, problem);
            }}
          >
            {t("save")}
          </button>
        </>
  );

  return (
    <aside
      class="settings-pane"
      aria-labelledby="settings-title"
      onKeyDown={(e) => {
        // Typing here must not reach the list's keys, and Escape leaves as it did the dialog.
        e.stopPropagation();
        if (e.key === "Escape" && !(e.target instanceof HTMLSelectElement)) close();
      }}
    >
      <Splitter size="aside" left />
      <header>
        <Glyph name="settings" />
        <h2 id="settings-title">{t("settings")}</h2>
        <span class="grow" />
        <button class="icon" aria-label={t("close")} title={t("close")} onClick={close}><Glyph name="close" /></button>
      </header>
      <div
        class="pages"
        role="tablist"
        onKeyDown={(e) => {
          const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
          if (!step) return;
          e.preventDefault();
          const all = Object.keys(PAGES) as Page[];
          const next = all[(all.indexOf(page) + step + all.length) % all.length];
          setPage(next);
          document.getElementById(`page-${next}`)?.focus();
        }}
      >
        {(Object.keys(PAGES) as Page[]).map((name) => (
          <button
            key={name} id={`page-${name}`} role="tab" aria-selected={name === page} aria-controls="settings-page"
            tabIndex={name === page ? 0 : -1} onClick={() => setPage(name)}
          >
            {t(PAGE_NAMES[name])}
          </button>
        ))}
      </div>
      <div id="settings-page" class="form" role="tabpanel" aria-labelledby={`page-${page}`}>
        {page === "general" && (
          <>
            <label for="language">{t("language")}</label>
            <select
              id="language"
              value={draft.language}
              onChange={(e) => setDraft({ ...draft, language: e.currentTarget.value as Settings["language"] })}
            >
              <option value="system">{t("langSystem")}</option>
              <option value="ko">한국어</option>
              <option value="en">English</option>
            </select>
            <label for="start">{t("startWith")}</label>
            <select
              id="start"
              value={draft.start}
              onChange={(e) => setDraft({ ...draft, start: e.currentTarget.value as Settings["start"] })}
            >
              <option value="home">{t("startHome")}</option>
              <option value="computer">{t("thisPc")}</option>
              <option value="restore">{t("startRestore")}</option>
            </select>
            {choice("singleClick", "clickItems", "doubleClick", "singleClick")}
            {option("confirmTrash")}
            {option("tray")}
            <small class="muted">{t("trayHelp")}</small>
            {!portable.value && option("autostart")}
            {!portable.value && option("winE")}
            {!portable.value && <small class="muted">{t("winEHelp")}</small>}
            <HotkeyPick value={draft.hotkey} change={(hotkey) => setDraft((s) => ({ ...s, hotkey }))} />
            <UpdateSection>{option("autoUpdate")}</UpdateSection>
          </>
        )}
        {page === "view" && (
          <>
            <fieldset>
              <legend>{t("groupFiles")}</legend>
              {viewOption("compact", "compact")}
              {viewOption("checkboxes", "itemCheckboxes")}
              {viewOption("extensions", "extensions")}
              {option("showHidden")}
              {option("showSystem", "showSystem", !draft.showHidden)}
              {option("colorSpecial")}
              {option("tooltips")}
              {option("iconsOnly")}
            </fieldset>
            <fieldset>
              <legend>{t("groupWindow")}</legend>
              {viewOption("sidebar", "navigation")}
              {viewOption("twoLineToolbar", "twoLineToolbar")}
              {option("expandToFolder")}
              {option("fullPathTitle")}
              {option("statusBar")}
              {option("driveLetters")}
              {option("hideEmptyDrives")}
            </fieldset>
            {choice("typeToSearch", "whenTyping", "typeSelects", "typeSearches")}
            <fieldset class="tool-choices">
              <legend>{t("toolbarButtons")}</legend>
              {toolChoices().map(({ tool, label }) => {
                const hidden = view.hiddenTools ?? layout.peek().hiddenTools;
                return (
                  <label key={tool} class="check">
                    <input
                      id={`tool-${tool}`} type="checkbox" checked={!hidden.includes(tool)}
                      onChange={(e) => {
                        const rest = hidden.filter((x) => x !== tool);
                        setView((v) => ({ ...v, hiddenTools: e.currentTarget.checked ? rest : [...rest, tool] }));
                      }}
                    />
                    {label}
                  </label>
                );
              })}
              <small class="muted">{t("toolbarHelp")}</small>
            </fieldset>
          </>
        )}
        {page === "search" && (
          <>
            {option("searchSubfolders")}
            {option("searchContents")}
            <small class="muted">{t("searchContentsHelp")}</small>
            {option("searchIndex")}
            <small class="muted">{t("searchIndexHelp")}</small>
            <fieldset class="dependent" disabled={!draft.searchIndex}>
              <IndexState
                skip={draft.indexSkipDrives}
                change={(indexSkipDrives) => setDraft((s) => ({ ...s, indexSkipDrives }))}
              />
              <ExcludeList value={draft.indexExclude} change={(indexExclude) => setDraft((s) => ({ ...s, indexExclude }))} />
              {option("sizeRecords")}
              <small class="muted">{t("sizeRecordsHelp")}</small>
              <ClearRecords />
            </fieldset>
            <small class="muted">{t("searchHelp")}</small>
            <small class="muted">{t("searchSyntax")}</small>
          </>
        )}
        {page === "preview" && (
          <PreviewPage value={draft.preview} change={(preview) => setDraft((s) => ({ ...s, preview }))} />
        )}
        {page === "ai" && (
          <>
            {box("ai-enabled", "aiEnable", draft.ai.enabled, (enabled) => ai({ enabled }))}
            <fieldset class="dependent" disabled={!draft.ai.enabled}>
              <label for="ai-endpoint">{t("aiEndpoint")}</label>
              <input
                id="ai-endpoint" value={draft.ai.endpoint} spellcheck={false}
                onInput={(e) => ai({ endpoint: e.currentTarget.value })}
              />
              <small class="muted">{t("aiEndpointHelp")}</small>
              <label for="ai-model">{t("aiModel")}</label>
              <div class="inline">
                <select id="ai-model" value={draft.ai.model} onChange={(e) => ai({ model: e.currentTarget.value })}>
                  {!choices.length && <option value="">{t("aiNoModels")}</option>}
                  {choices.map((m) => <option key={m} value={m}>{m}</option>)}
                </select>
                <button id="load-models" class="standard" onClick={() => void loadModels()}>{t("aiLoadModels")}</button>
              </div>
              {box("ai-send-contents", "aiSendContents", draft.ai.sendContents, (sendContents) => ai({ sendContents }))}
              <small class="muted">{t("aiSendContentsHelp")}</small>
              {box("ai-send-images", "aiSendImages", draft.ai.sendImages, (sendImages) => ai({ sendImages }))}
              <small class="muted">{t("aiSendImagesHelp")}</small>
              <fieldset class="dependent" disabled={!draft.ai.sendImages}>
                <label for="ai-vision-model">{t("aiVisionModel")}</label>
                <select
                  id="ai-vision-model" value={vision}
                  onChange={(e) => ai({ visionModel: e.currentTarget.value })}
                >
                  <option value="">{t("aiVisionSame")}</option>
                  {visionChoices.map((m) => <option key={m} value={m}>{m}</option>)}
                </select>
                <small class="muted">{t("aiVisionModelHelp")}</small>
              </fieldset>
              <div class="scope">
                <strong>{t("aiScope")}</strong>
                <p>{t("aiScopeText")}</p>
              </div>
            </fieldset>
          </>
        )}
        {message && page === "ai" && <p id="settings-message" role="status">{message}</p>}
      </div>
      <div class="actions">{actions}</div>
    </aside>
  );
}

/** Which extensions are previewed how. Changes stay in the draft until saved. */
const SUGGESTED_EXCLUDES = ["node_modules", ".git", "target"];

/** One folder per line; blank lines stay while typing and are dropped on save. */
function ExcludeList({ value, change }: { value: string[]; change: (next: string[]) => void }) {
  const has = (name: string) => value.some((x) => x.trim().toLowerCase() === name);
  return (
    <>
      <label for="index-exclude">{t("indexExclude")}</label>
      <textarea
        id="index-exclude" rows={4} spellcheck={false} value={value.join("\n")}
        onInput={(e) => change(e.currentTarget.value.split("\n"))}
      />
      <div class="inline">
        {SUGGESTED_EXCLUDES.filter((name) => !has(name)).map((name) => (
          <button key={name} class="chip" onClick={() => change([...value.filter((x) => x.trim()), name])}>+ {name}</button>
        ))}
      </div>
      <small class="muted">{t("indexExcludeHelp")}</small>
    </>
  );
}

/** How far each drive's name index has come, while the settings are open,
 *  and whether each is to be indexed. */
const HOTKEYS = ["Alt+Space", "Ctrl+Alt+Space", "Ctrl+Alt+F", ""];

function HotkeyPick({ value, change }: { value: string; change: (next: string) => void }) {
  const [ok, setOk] = useState(true);
  const saved = settings.value?.hotkey;
  useEffect(() => {
    let live = true;
    api.hotkeyOk().then((o) => live && setOk(o), () => {});
    return () => {
      live = false;
    };
  }, [saved]);
  const choices = HOTKEYS.includes(value) ? HOTKEYS : [value, ...HOTKEYS];
  return (
    <>
      <label for="hotkey">{t("hotkey")}</label>
      <select id="hotkey" value={value} onChange={(e) => change(e.currentTarget.value)}>
        {choices.map((k) => <option key={k} value={k}>{k || t("hotkeyOff")}</option>)}
      </select>
      <small class="muted">{!ok && value === saved && value ? t("hotkeyTaken", value) : t("hotkeyHelp")}</small>
    </>
  );
}

function ClearRecords() {
  const [cleared, setCleared] = useState(false);
  return (
    <div class="inline">
      <button class="standard" disabled={cleared} onClick={() => void api.trendClear().then(() => setCleared(true), () => {})}>
        {t("sizeRecordsClear")}
      </button>
      {cleared && <small class="muted">{t("sizeRecordsCleared")}</small>}
    </div>
  );
}

function IndexState({ skip, change }: { skip: PathKey[]; change: (next: PathKey[]) => void }) {
  const [status, setStatus] = useState<IndexStatus | null>(null);
  useEffect(() => {
    let live = true;
    const read = () => api.indexStatus().then((s) => live && setStatus(s)).catch(() => {});
    void read();
    const timer = window.setInterval(read, 1000);
    return () => {
      live = false;
      clearInterval(timer);
    };
  }, []);
  if (!status?.enabled || !status.drives.length) return null;
  const KEYS = {
    ready: "indexReady", building: "indexBuilding", loading: "indexLoading", failed: "indexFailed", off: "indexOff",
  } as const;
  const same = (a: string) => (b: string) => a.toLowerCase() === b.toLowerCase();
  return (
    <ul class="index-state muted">
      {status.drives.map((d) => (
        <li key={d.root}>
          <label class="check">
            <input
              type="checkbox" checked={!skip.some(same(d.root))}
              onChange={(e) => change(e.currentTarget.checked ? skip.filter((x) => !same(d.root)(x)) : [...skip, d.root])}
            />
            {t(KEYS[d.state], d.root, number(d.entries))}
          </label>
        </li>
      ))}
    </ul>
  );
}

function PreviewPage({ value, change }: { value: Settings["preview"]; change: (next: Settings["preview"]) => void }) {
  const [exts, setExts] = useState("");
  const [kind, setKind] = useState<PreviewKind>("text");
  const parsed = parseExtensions(exts);
  const set = (ext: string, to: PreviewKind | null) => change(withType(value, ext, to, true));
  const add = () => {
    change(parsed.reduce((s, ext) => withType(s, ext, kind, true), value));
    setExts("");
  };
  const custom = Object.entries(value.types).sort(([a], [b]) => a.localeCompare(b));
  const kindSelect = (id: string, current: PreviewKind, onChange: (k: PreviewKind) => void, label?: string) => (
    <select id={id} aria-label={label} value={current} onChange={(e) => onChange(e.currentTarget.value as PreviewKind)}>
      {KINDS.map((k) => <option key={k} value={k}>{t(`kind_${k}`)}</option>)}
    </select>
  );
  return (
    <>
      <label class="check">
        <input
          id="option-sniffText" type="checkbox" checked={value.sniffText}
          onChange={(e) => change({ ...value, sniffText: e.currentTarget.checked })}
        />
        {t("previewSniff")}
      </label>
      <fieldset>
        <legend>{t("previewTypes")}</legend>
        <small class="muted">{t("previewTypesHelp")}</small>
        <form
          class="inline preview-add"
          onSubmit={(e) => {
            e.preventDefault();
            if (parsed.length) add();
          }}
        >
          <input
            id="preview-exts" aria-label={t("previewExtensions")} placeholder={t("previewExtensionsHint")}
            value={exts} spellcheck={false} onInput={(e) => setExts(e.currentTarget.value)}
          />
          {kindSelect("preview-add-kind", kind, setKind, t("preview"))}
          <button id="preview-add" class="standard" type="submit" disabled={!parsed.length}>{t("previewAdd")}</button>
        </form>
        {custom.length === 0 ? (
          <small class="muted">{t("previewNoCustom")}</small>
        ) : (
          <ul id="preview-types" class="preview-types">
            {custom.map(([ext, to]) => (
              <li key={ext}>
                <span class="text">.{ext}</span>
                {DEFAULT_TYPES[ext] && <small class="muted">{t("previewDefault", t(`kind_${DEFAULT_TYPES[ext]}`))}</small>}
                <span class="grow" />
                {kindSelect(`preview-type-${ext}`, to, (k) => set(ext, k), t("previewAs", ext))}
                <button
                  class="icon" aria-label={t("previewRemove", ext)} title={t("previewRemove", ext)}
                  onClick={() => set(ext, null)}
                >
                  <Glyph name="close" />
                </button>
              </li>
            ))}
          </ul>
        )}
      </fieldset>
      <details class="preview-defaults">
        <summary>{t("previewBuiltIn")}</summary>
        <ul>
          {defaultsByKind().map(([k, exts]) => (
            <li key={k}><strong>{t(`kind_${k}`)}</strong> {exts.join(", ")}</li>
          ))}
        </ul>
      </details>
      <small class="muted">{t("previewThumbHelp")}</small>
    </>
  );
}
