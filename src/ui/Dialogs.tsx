import { listen } from "@tauri-apps/api/event";
import type { ComponentChildren } from "preact";
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { api } from "../api";
import { DEFAULT_RULE, plan, splitStem, TOKENS } from "../batchRename";
import type { Casing, Order, Rule, Token } from "../batchRename";
import type {
  Failure, IndexStatus, Issue, McpActivity, OcrReading, PathKey, PlanItem, PreviewKind, Rule as FolderRule, RulePlan, RuleRun, SemanticStatus, Settings, Side, SyncPlan,
} from "../api";
import { Modal } from "./Modal";
import { FolderPicker } from "./FolderPicker";
import { MergePicker } from "./MergePicker";
import { confirmSync, firstChoices, picksOf, syncTotals } from "../folderCompare";
import { bytes, dateTime, number } from "../format";
import { errorText, locale, t } from "../i18n";
import type { Key } from "../i18n";
import { DEFAULTS, layout, setLayout, TOOL_GROUP_NAMES } from "../layout";
import type { Layout } from "../layout";
import { claudeCodeCommand, claudeDesktopConfig } from "../mcp";
import { autoLoadModels, folderLines, fullPath, mergeSettings, readingMatches } from "../settings";
import { DEFAULT_TYPES, defaultsByKind, KINDS, parseExtensions, withType } from "../preview";
import { isComplete, newRule, ruleName, shortPath } from "../rules";
import { FileIcon, Glyph } from "./Icon";
import type { GlyphName } from "./Icon";
import { Splitter } from "./Splitter";
import { UpdateSection } from "./Update";
import {
  active, addNetworkLocation, analyzing, applyViewToAll, drives, asError, clearRecent, closeSettings, confirmBatchRename, confirmPlan, confirmUndo, dialog, discardPlan,
  fail, flatpakEdition, inFolder, portable, resetFolderView, ruleDraft, saveSettings, settings, storeEdition, tabTitle, undoRuleRun,
} from "../store";
import type { Dialog, SettingsPage } from "../store";
import { MAC, WINDOWS } from "../os";
import { typedServer } from "../network";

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
    case "clearRecent":
      return <ClearRecentDialog />;
    case "networkLocation":
      return <NetworkLocationDialog />;
    case "batchRename":
      return <BatchRenameDialog d={d} />;
    case "compareFolders":
      return <FolderPicker initial={d} close={close} />;
    case "mergeFiles":
      return <MergePicker initial={d} close={close} />;
    case "sync":
      return <SyncDialog token={d.token} plan={d.plan} />;
  }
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
          {i.conflict && !i.replaceable && <span class="badge">{t(i.merges ? "folderMerge" : "folderConflict")}</span>}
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
  const focusDelete = d.permanent && d.plan.items.length > 0;
  return (
    <Modal
      title={t(d.permanent ? "deleteTitle" : "trashTitle")}
      onCancel={cancel}
      actions={
        <>
          <button class="standard" autofocus={!focusDelete} onClick={cancel}>{t("cancel")}</button>
          <button
            id="confirm"
            class="danger"
            autofocus={focusDelete}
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
            {conflicts.some((i) => i.replaceable || i.merges) && (
              <button id="replace" class="danger" onClick={() => run("replace")}>
                {t(conflicts.some((i) => i.merges) ? "replaceAndMerge" : "replaceFiles")}
              </button>
            )}
          </>
        ) : (
          <>
            <button class="standard" autofocus onClick={cancel}>{t("cancel")}</button>
            <button id="confirm" class={plan.deletesSources ? "danger" : "primary"} onClick={() => run("skip")}>{t("continue")}</button>
          </>
        )
      }
    >
      {plan.recyclesSources && (
        <>
          <p>{t(plan.deletesSources ? "crossVolumeDeleteText" : "crossVolumeText")}</p>
          <Items items={plan.items} />
        </>
      )}
      {conflicts.length > 0 && (
        <>
          <p>{t("conflictText", number(conflicts.length))}</p>
          <Items items={conflicts} />
          {plan.replacedInside.length > 0 && (
            <>
              <p>{t("mergeText", number(plan.replacedInside.length))}</p>
              <Items items={plan.replacedInside} />
            </>
          )}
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
    api.scanIssues(d.scan, d.node, rows.length, 200).then((next) => setRows((r) => [...r, ...next]), () => {});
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

function ClearRecentDialog() {
  return (
    <Modal
      title={t("clearRecent")}
      onCancel={close}
      actions={<>
        <button class="standard" autofocus onClick={close}>{t("cancel")}</button>
        <button id="confirm" class="danger" onClick={() => { close(); void clearRecent().catch(fail); }}>{t("clear")}</button>
      </>}
    >
      <p>{t("clearRecentConfirm")}</p>
    </Modal>
  );
}

/** Drive letters not in use, from Z down as Explorer offers them. */
const freeLetters = () => {
  const used = new Set(drives.peek().map((d) => d.path[0]?.toUpperCase()));
  return [..."ZYXWVUTSRQPONMLKJIHGFED"].filter((l) => !used.has(l));
};

/** A shared folder or WebDAV site. Windows asks for the password and keeps it; the app never sees it. */
function NetworkLocationDialog() {
  const [input, setInput] = useState("");
  const [letter, setLetter] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [connecting, setConnecting] = useState(false);
  const letters = useMemo(freeLetters, []);
  const server = typedServer(input) !== null;
  const connect = async () => {
    setConnecting(true);
    setError(null);
    try {
      await addNetworkLocation(input, server ? null : letter || null);
    } catch (e) {
      const { code, detail } = asError(e);
      if (code !== "cancelled") setError(code === "webClient" ? errorText(code) : `${errorText(code)} ${detail}`);
    } finally {
      setConnecting(false);
    }
  };
  return (
    <Modal
      title={t("addNetworkLocation")}
      class="network-location"
      onCancel={close}
      actions={<>
        <button class="standard" onClick={close}>{t("cancel")}</button>
        <button id="confirm" class="primary" disabled={!input.trim() || connecting} onClick={() => void connect()}>{t("connect")}</button>
      </>}
    >
      <form class="batch-rules" onSubmit={(e) => { e.preventDefault(); if (input.trim() && !connecting) void connect(); }}>
        <label class="batch-pattern"><span>{t(WINDOWS ? "networkAddress" : "shareAddress")}</span>
          <input autofocus spellcheck={false} value={input} onInput={(e) => setInput(e.currentTarget.value)}
            placeholder={WINDOWS ? String.raw`https://example.com/dav  ·  \\server\share` : String.raw`smb://server/share  ·  \\server\share`} />
        </label>
        {WINDOWS && (
          <label><span>{t("driveLetter")}</span>
            <select disabled={server} value={server ? "" : letter} onChange={(e) => setLetter(e.currentTarget.value)}>
              <option value="">{t("noDriveLetter")}</option>
              {letters.map((l) => <option key={l} value={l}>{`${l}:`}</option>)}
            </select>
          </label>
        )}
        <p class="muted">{t(WINDOWS ? "networkLocationHelp" : MAC ? "shareHelpMac" : "shareHelpLinux")}</p>
      </form>
      {error && <p class="warning" role="alert">{error}</p>}
    </Modal>
  );
}

/** What "Restore defaults" sets on each page, as in the core. */
const DATE_FORMATS = ["YYYY-MM-DD", "YYYYMMDD", "YYYY-MM-DD HH.mm.ss", "YYYYMMDD_HHmmss", "YY.MM.DD"];
const ORDERS: Order[] = ["list", "name", "modified", "created"];
const CASINGS: Casing[] = ["keep", "lower", "upper", "title"];

/** Names follow a pattern, shown for every item as it is typed. Any of them can also be typed by hand. */
function BatchRenameDialog({ d }: { d: Of<"batchRename"> }) {
  const [rule, setRule] = useState<Rule>(DEFAULT_RULE);
  const [typed, setTyped] = useState<ReadonlyMap<PathKey, string>>(new Map());
  const [limit, setLimit] = useState(200);
  const pattern = useRef<HTMLInputElement>(null);
  const formats = useId();
  const planned = useMemo(() => plan(d.items, rule, typed), [d.items, rule, typed]);
  const changes = planned.filter((item) => item.changed);
  const blocked = planned.some((item) => item.problem);
  const set = <K extends keyof Rule>(key: K, value: Rule[K]) => setRule((now) => ({ ...now, [key]: value }));
  const whole = (text: string, min: number, max: number, fallback: number) => {
    const value = Number.parseInt(text, 10);
    return Number.isNaN(value) ? fallback : Math.min(max, Math.max(min, value));
  };
  const insert = (token: Token) => {
    const input = pattern.current;
    if (!input) return;
    const text = `{${token}}`;
    const from = input.selectionStart ?? input.value.length;
    const to = input.selectionEnd ?? from;
    set("template", input.value.slice(0, from) + text + input.value.slice(to));
    requestAnimationFrame(() => {
      input.focus();
      input.setSelectionRange(from + text.length, from + text.length);
    });
  };
  const edit = (path: PathKey, name: string | null) => setTyped((now) => {
    const next = new Map(now);
    if (name === null) next.delete(path);
    else next.set(path, name);
    return next;
  });
  return (
    <Modal
      title={t("batchTitle")}
      class="batch-rename"
      onCancel={close}
      actions={<>
        <button class="standard" onClick={close}>{t("cancel")}</button>
        <button id="confirm" class="primary" disabled={blocked || !changes.length}
          onClick={() => void confirmBatchRename(d.tab, changes.map((item) => ({ path: item.source.path, name: item.name })))}>
          {t("batchApply", number(changes.length))}
        </button>
      </>}
    >
      <div class="batch-rules">
        <label><span>{t("batchPrefix")}</span>
          <input autofocus spellcheck={false} value={rule.prefix} onInput={(e) => set("prefix", e.currentTarget.value)} />
        </label>
        <label><span>{t("batchSuffix")}</span>
          <input spellcheck={false} value={rule.suffix} onInput={(e) => set("suffix", e.currentTarget.value)} />
        </label>
        <label class="batch-pattern">
          <span>{t("batchPattern")}</span>
          <input ref={pattern} spellcheck={false} value={rule.template} onInput={(e) => set("template", e.currentTarget.value)} />
        </label>
        <div class="batch-tokens" role="group" aria-label={t("batchPattern")}>
          {TOKENS.map((token) => (
            <button key={token} class="standard" onMouseDown={(e) => e.preventDefault()} onClick={() => insert(token)}>
              <code>{`{${token}}`}</code>{t(`token_${token}`)}
            </button>
          ))}
        </div>
        <p class="muted">{t("batchPatternHelp")}</p>
        <label><span>{t("batchFind")}</span>
          <input spellcheck={false} value={rule.find} onInput={(e) => set("find", e.currentTarget.value)} />
        </label>
        <label><span>{t("batchReplace")}</span>
          <input spellcheck={false} value={rule.replace} onInput={(e) => set("replace", e.currentTarget.value)} />
        </label>
        <label class="check">
          <input type="checkbox" checked={rule.matchCase} onChange={(e) => set("matchCase", e.currentTarget.checked)} />
          {t("batchMatchCase")}
        </label>
        <label><span>{t("batchStart")}</span>
          <input type="number" min={0} value={rule.start}
            onInput={(e) => set("start", whole(e.currentTarget.value, 0, 1e9, rule.start))} />
        </label>
        <label><span>{t("batchDigits")}</span>
          <input type="number" min={1} max={10} value={rule.digits}
            onInput={(e) => set("digits", whole(e.currentTarget.value, 1, 10, rule.digits))} />
        </label>
        <label><span>{t("batchOrder")}</span>
          <select value={rule.order} onChange={(e) => set("order", e.currentTarget.value as Order)}>
            {ORDERS.map((order) => <option key={order} value={order}>{t(`order_${order}`)}</option>)}
          </select>
        </label>
        <label><span>{t("batchDateFormat")}</span>
          <input list={formats} spellcheck={false} value={rule.dateFormat} onInput={(e) => set("dateFormat", e.currentTarget.value)} />
          <datalist id={formats}>{DATE_FORMATS.map((format) => <option key={format} value={format} />)}</datalist>
        </label>
        <label><span>{t("batchCase")}</span>
          <select value={rule.casing} onChange={(e) => set("casing", e.currentTarget.value as Casing)}>
            {CASINGS.map((casing) => <option key={casing} value={casing}>{t(`case_${casing}`)}</option>)}
          </select>
        </label>
      </div>
      <p id="batch-summary">{t("batchPreview", number(planned.length), number(changes.length))} <span class="muted">{t("batchTypedHelp")}</span></p>
      <ul class="batch-preview" aria-describedby="batch-summary">
        <li class="batch-head muted" aria-hidden="true"><span /><span>{t("batchOriginal")}</span><span /><span>{t("batchNew")}</span></li>
        {planned.slice(0, limit).map(({ source, name, changed, problem }) => (
          <li key={source.path} class={changed ? undefined : "same"}>
            <FileIcon icon={source.folder ? { kind: "folder" } : { kind: "file", value: splitStem(source.name, false)[1].slice(1).toLowerCase() }}
              size={16} loading="lazy" />
            <span class="path" title={source.path}>{source.name}</span>
            <Glyph name="forward" />
            <input spellcheck={false} value={name} aria-label={`${t("batchNew")}: ${source.name}`} aria-invalid={!!problem}
              title={problem ? t(`naming_${problem}`) : undefined}
              onInput={(e) => edit(source.path, e.currentTarget.value)} />
            {typed.has(source.path)
              ? <button class="icon" title={t("batchReset")} aria-label={t("batchReset")} onClick={() => edit(source.path, null)}><Glyph name="undo" /></button>
              : <span />}
            {problem && <span class="badge">{t(`naming_${problem}`)}</span>}
          </li>
        ))}
        {planned.length > limit && (
          <li>
            <button class="link" onClick={() => setLimit(limit + 1000)}>{t("showMore", number(planned.length - limit))}</button>
          </li>
        )}
      </ul>
    </Modal>
  );
}

const PAGES = {
  general: {
    saved: { language: "system", start: "home", singleClick: false, confirmTrash: false, tray: true, autostart: false, winE: false, hotkey: "Alt+Space", autoUpdate: true },
    view: {},
  },
  view: {
    saved: {
      showHidden: false, showSystem: false, fullPathTitle: false, expandToFolder: false, driveLetters: true,
      hideEmptyDrives: true, colorSpecial: false, tooltips: true, iconsOnly: false, statusBar: true, motion: "system", hardwareAcceleration: false, typeToSearch: false,
      spaceQuickLook: true, gitStatus: true,
    },
    view: {
      compact: DEFAULTS.compact, sidebar: DEFAULTS.sidebar, checkboxes: DEFAULTS.checkboxes,
      extensions: DEFAULTS.extensions, columns: DEFAULTS.columns, hiddenToolGroups: DEFAULTS.hiddenToolGroups,
      twoLineToolbar: DEFAULTS.twoLineToolbar,
    },
  },
  search: {
    saved: {
      searchSubfolders: true, searchContents: false, fullText: false, fullTextFolders: [], fullTextSeen: false, searchIndex: true, indexSkipDrives: [],
      indexExclude: [
        "$Recycle.Bin", "System Volume Information", "node_modules", ".pnpm-store", ".git", "venv", ".venv",
        "site-packages", "__pycache__", "target", ".gradle", ".cache",
      ],
      sizeRecords: true, sizeAlerts: true,
    },
    view: {},
  },
  preview: { saved: { preview: { types: {}, sniffText: true } }, view: {} },
  ai: null,
  rules: { saved: { ruleAlerts: true }, view: {} },
} satisfies Record<string, { saved: Partial<Settings>; view: Partial<Layout> } | null>;
type Page = keyof typeof PAGES;
const PAGE_NAMES: Record<Page, Key> = {
  general: "pageGeneral", view: "pageView", search: "pageSearch", preview: "pagePreview", ai: "pageAi", rules: "pageRules",
};

type Flags<T> = { [K in keyof T]-?: T[K] extends boolean ? K : never }[keyof T];

function SettingsCard({ title, icon, children }: { title: Key; icon: GlyphName | "folder"; children: ComponentChildren }) {
  const heading = useId();
  return (
    <section class="settings-card" aria-labelledby={heading}>
      <header>
        <span class="settings-card-icon">
          {icon === "folder" ? <FileIcon icon={{ kind: "folder" }} size={20} /> : <Glyph name={icon} />}
        </span>
        <h3 id={heading}>{t(title)}</h3>
      </header>
      <div class="settings-card-body">{children}</div>
    </section>
  );
}

function FolderViewCard() {
  const tab = active();
  return (
    <SettingsCard title="groupFolderView" icon="folder">
      {tab && inFolder(tab) && !analyzing(tab) ? (
        <>
          <strong class="text" title={tab.path}>{tabTitle(tab)}</strong>
          <p>{t("folderViewCurrent", t(`view_${tab.view}`))}</p>
          <small>{t("folderViewApplyHelp")}</small>
          <div class="inline">
            <button class="standard" onClick={() => applyViewToAll(tab.id)}>{t("viewToAll")}</button>
            <button class="standard" onClick={() => void resetFolderView(tab.id).catch(fail)}>{t("viewReset")}</button>
          </div>
        </>
      ) : <small>{t("folderViewUnavailable")}</small>}
    </SettingsCard>
  );
}

/** The settings, in the place of the panes beside the list. Nothing applies until they are saved. */
export function SettingsPane({ page: first }: { page?: SettingsPage }) {
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState("");
  const close = () => { if (!saving) closeSettings(); };
  const [page, setPage] = useState<Page>(first ?? "general");
  const [opened] = useState<Settings>(settings.peek()!);
  const [draft, setDraft] = useState<Settings>(opened);
  const saved = settings.value ?? opened;
  const [view, setView] = useState<Partial<Layout>>({});
  const [models, setModels] = useState<string[]>([]);
  const [message, setMessage] = useState("");
  const pageBody = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (pageBody.current) pageBody.current.scrollTop = 0;
  }, [page]);
  const ai = (change: Partial<Settings["ai"]>) => setDraft((s) => ({ ...s, ai: { ...s.ai, ...change } }));
  const mcp = (change: Partial<Settings["mcp"]>) => setDraft((s) => ({ ...s, mcp: { ...s.mcp, ...change } }));
  const showError = (message: string, field?: string) => {
    setSaveError(message);
    if (field) {
      setPage(field === "full-text-folders" ? "search" : "ai");
      requestAnimationFrame(() => {
        const item = document.getElementById(field);
        item?.scrollIntoView({ block: "nearest" });
        item?.focus();
      });
    }
  };
  async function save() {
    if (saving) return;
    const indexExclude = draft.indexExclude.map((x) => x.trim()).filter(Boolean);
    const semanticFolders = folderLines(draft.ai.semanticFolders, WINDOWS);
    const fullTextFolders = folderLines(draft.fullTextFolders, WINDOWS);
    for (const [id, paths] of [["full-text", fullTextFolders], ["semantic", semanticFolders]] as const) {
      const bad = paths.find((path) => !fullPath(path, WINDOWS));
      if (bad) return showError(t("invalidFolderPath", bad), `${id}-folders`);
    }
    const ai = { ...draft.ai, semanticFolders };
    setSaving(true);
    setSaveError("");
    try {
      await saveSettings(mergeSettings(opened, { ...draft, indexExclude, fullTextFolders, ai }, settings.peek()!));
      setLayout(view);
      closeSettings();
    } catch (e) {
      const { code } = asError(e);
      showError(problemText(e), code === "aiEndpoint" ? "ai-endpoint" : code === "aiHeader" ? "ai-headers" : undefined);
    } finally {
      setSaving(false);
    }
  }
  const defaults = PAGES[page];

  const loads = useRef(0);
  const scheduled = useRef(0);
  const [loadingModels, setLoadingModels] = useState(false);
  async function loadModels() {
    window.clearTimeout(scheduled.current);
    const load = ++loads.current;
    setLoadingModels(true);
    setMessage(t("loading"));
    try {
      const found = await api.aiModels(draft.ai.endpoint, draft.ai.headers);
      if (load !== loads.current) return;
      setModels(found);
      setMessage(t("aiModelsFound", found.length));
      setDraft((s) => (s.ai.model || !found[0] ? s : { ...s, ai: { ...s.ai, model: found[0] } }));
    } catch (e) {
      if (load === loads.current) setMessage(problemText(e));
    } finally {
      if (load === loads.current) setLoadingModels(false);
    }
  }

  // Invalidate a previous response immediately, including during the debounce.
  const loadOn = page === "ai" && draft.ai.enabled;
  const automatic = autoLoadModels(draft.ai, saved.ai);
  useLayoutEffect(() => {
    setModels([]);
    setLoadingModels(false);
    setMessage("");
    if (loadOn && automatic && draft.ai.endpoint.trim()) scheduled.current = window.setTimeout(() => void loadModels(), 400);
    return () => {
      loads.current++;
      window.clearTimeout(scheduled.current);
    };
  }, [loadOn, automatic, draft.ai.endpoint, draft.ai.headers]);
  // A saved model stays selectable while the endpoint does not list it.
  const choices = draft.ai.model && !models.includes(draft.ai.model) ? [draft.ai.model, ...models] : models;
  const vision = draft.ai.visionModel;
  const visionChoices = vision && !models.includes(vision) ? [vision, ...models] : models;
  const embedding = draft.ai.embeddingModel;
  const embeddingChoices = embedding && !models.includes(embedding) ? [embedding, ...models] : models;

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
    <div role="radiogroup" aria-label={t(label)} class="settings-options">
      {[false, true].map((value) => (
        <label key={String(value)} class="check">
          <input
            type="radio" name={key} value={String(value)} checked={draft[key] === value}
            onChange={() => setDraft((s) => ({ ...s, [key]: value }))}
          />
          {t(value ? on : off)}
        </label>
      ))}
    </div>
  );

  const actions = (
        <>
          {saveError && <p class="warning settings-error" role="alert">{saveError}</p>}
          {defaults && (
            <button
              id="restore-defaults"
              disabled={saving}
              class="standard"
              onClick={() => {
                setSaveError("");
                setDraft((s) => ({ ...s, ...defaults.saved }) as Settings);
                setView((v) => ({ ...v, ...defaults.view }));
              }}
            >
              {t("restoreDefaults")}
            </button>
          )}
          <span class="grow" />
          <button class="standard" disabled={saving} onClick={close}>{t("cancel")}</button>
          <button id="save-settings" class="primary" disabled={saving} onClick={() => void save()}>
            {t(saving ? "savingSettings" : "save")}
          </button>
        </>
  );

  return (
    <aside
      class="settings-pane"
      aria-busy={saving}
      onInput={() => saveError && setSaveError("")}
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
        <button class="icon" disabled={saving} aria-label={t("close")} title={t("close")} onClick={close}><Glyph name="close" /></button>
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
      <div ref={pageBody} id="settings-page" role="tabpanel" inert={saving} aria-labelledby={`page-${page}`}>
        {page === "general" && (
          <>
            <SettingsCard title="groupStartup" icon="folder">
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
            </SettingsCard>
            <SettingsCard title="groupFileActions" icon="open">
              {choice("singleClick", "clickItems", "doubleClick", "singleClick")}
              {option("confirmTrash")}
            </SettingsCard>
            <SettingsCard title={WINDOWS ? "groupWindowsIntegration" : "groupSystemIntegration"} icon="monitor">
              {option("tray")}
              <small>{t("trayHelp")}</small>
              {!WINDOWS && !import.meta.env.DEV && !flatpakEdition.value && option("autostart", "autostartUnix")}
              {WINDOWS && !import.meta.env.DEV && !portable.value && (
                <>
                  {option("autostart")}
                  {!storeEdition.value && (
                    <>
                      {option("winE")}
                      <small>{t("winEHelp")}</small>
                    </>
                  )}
                </>
              )}
              <HotkeyPick value={draft.hotkey} change={(hotkey) => setDraft((s) => ({ ...s, hotkey }))} />
            </SettingsCard>
            <SettingsCard title="updates" icon="refresh">
              <UpdateSection>{option("autoUpdate")}</UpdateSection>
            </SettingsCard>
          </>
        )}
        {page === "view" && (
          <>
            <FolderViewCard />
            <SettingsCard title="groupFiles" icon="details">
              {viewOption("compact", "compact")}
              {viewOption("checkboxes", "itemCheckboxes")}
              {viewOption("extensions", "extensions")}
              {option("showHidden")}
              {option("showSystem", "showSystem", !draft.showHidden)}
              {option("colorSpecial")}
              {option("tooltips")}
              {option("iconsOnly")}
              {option("gitStatus")}
            </SettingsCard>
            <SettingsCard title="groupWindow" icon="newWindow">
              {viewOption("sidebar", "navigation")}
              {option("expandToFolder")}
              {option("fullPathTitle")}
              {option("statusBar")}
              {option("driveLetters")}
              {option("hideEmptyDrives")}
              <label for="motion">{t("motion")}</label>
              <select
                id="motion"
                value={draft.motion}
                onChange={(e) => setDraft({ ...draft, motion: e.currentTarget.value as Settings["motion"] })}
              >
                <option value="system">{t("motionSystem")}</option>
                <option value="on">{t("motionOn")}</option>
                <option value="off">{t("motionOff")}</option>
              </select>
              {WINDOWS && (
                <>
                  {option("hardwareAcceleration")}
                  <small>{t("hardwareAccelerationHelp")}</small>
                </>
              )}
            </SettingsCard>
            <SettingsCard title="toolbarGroups" icon="palette">
              {viewOption("twoLineToolbar", "twoLineToolbar")}
              {TOOL_GROUP_NAMES.map((group) => (
                <label key={group} class="check">
                  <input
                    id={`tool-group-${group}`} type="checkbox" checked={!(view.hiddenToolGroups ?? layout.value.hiddenToolGroups).includes(group)}
                    onChange={(e) => {
                      const on = e.currentTarget.checked;
                      setView((v) => {
                        const hidden = (v.hiddenToolGroups ?? layout.peek().hiddenToolGroups).filter((x) => x !== group);
                        return { ...v, hiddenToolGroups: on ? hidden : [...hidden, group] };
                      });
                    }}
                  />
                  {t(group)}
                </label>
              ))}
              <small class="muted">{t("toolbarHelp")}</small>
            </SettingsCard>
            <SettingsCard title="whenTyping" icon="text">
              {choice("typeToSearch", "whenTyping", "typeSelects", "typeSearches")}
              {option("spaceQuickLook")}
              <small>{t("spaceQuickLookHelp")}</small>
            </SettingsCard>
          </>
        )}
        {page === "search" && (
          <>
            <SettingsCard title="groupSearchScope" icon="search">
              {option("searchSubfolders")}
              {option("searchContents")}
              <small>{t("searchContentsHelp")}</small>
            </SettingsCard>
            <SettingsCard title="groupFullText" icon="text">
              {option("fullText")}
              <small>{t("fullTextHelp")}</small>
              <fieldset class="dependent" disabled={!draft.fullText}>
                {WINDOWS && (
                  <>
                    {option("fullTextSeen")}
                    <small>{t("fullTextSeenHelp")}</small>
                    {draft.fullText && draft.fullTextSeen && <SeenLanguage />}
                  </>
                )}
                <KeptFolders
                  id="full-text" label="fullTextFolders" help="fullTextFoldersHelp"
                  value={draft.fullTextFolders} change={(fullTextFolders) => setDraft((s) => ({ ...s, fullTextFolders }))}
                  load={api.fullTextStatus} cancel={api.fullTextCancel} enabled={draft.fullText}
                  update={saved.fullText && readingMatches(draft, saved, "fullText", WINDOWS) ? api.fullTextUpdate : undefined}
                  count={(s) => `${t("fullTextCount", number(s.files), bytes(s.size))}${s.full ? ` · ${t("fullTextFull")}` : ""}`}
                />
              </fieldset>
            </SettingsCard>
            <SettingsCard title="groupSearchIndex" icon="list">
              {option("searchIndex")}
              <small>{t("searchIndexHelp")}</small>
              <fieldset class="dependent" disabled={!draft.searchIndex}>
                <IndexState
                  skip={draft.indexSkipDrives}
                  change={(indexSkipDrives) => setDraft((s) => ({ ...s, indexSkipDrives }))}
                />
                <ExcludeList value={draft.indexExclude} change={(indexExclude) => setDraft((s) => ({ ...s, indexExclude }))} />
              </fieldset>
            </SettingsCard>
            <SettingsCard title="groupSizeRecords" icon="history">
              <fieldset class="dependent" disabled={!draft.searchIndex}>
                {option("sizeRecords")}
                <small>{t("sizeRecordsHelp")}</small>
                {option("sizeAlerts", "sizeAlerts", !draft.sizeRecords)}
                <small>{t("sizeAlertsHelp")}</small>
                <ClearRecords />
              </fieldset>
            </SettingsCard>
            <SettingsCard title="groupSearchHelp" icon="info">
              <small>{t("searchHelp")}</small>
              <small>{t("searchSyntax")}</small>
            </SettingsCard>
          </>
        )}
        {page === "rules" && (
          <>
            <RulesPage />
            <SettingsCard title="groupRuleAlerts" icon="info">
              {option("ruleAlerts")}
              <small>{t("ruleAlertsHelp")}</small>
            </SettingsCard>
          </>
        )}
        {page === "preview" && (
          <PreviewPage value={draft.preview} change={(preview) => setDraft((s) => ({ ...s, preview }))} />
        )}
        {page === "ai" && (
          <>
            <SettingsCard title="groupAiConnection" icon="network">
              {box("ai-enabled", "aiEnable", draft.ai.enabled, (enabled) => ai({ enabled }))}
              <fieldset class="dependent" disabled={!draft.ai.enabled}>
                <label for="ai-endpoint">{t("aiEndpoint")}</label>
                <input
                  id="ai-endpoint" value={draft.ai.endpoint} spellcheck={false}
                  onInput={(e) => ai({ endpoint: e.currentTarget.value })}
                />
                <small>{t("aiEndpointHelp")}</small>
                <label for="ai-headers">{t("aiHeaders")}</label>
                <textarea
                  id="ai-headers" class="secret" rows={2} value={draft.ai.headers} spellcheck={false}
                  placeholder="Authorization: Bearer …" onInput={(e) => ai({ headers: e.currentTarget.value })}
                />
                <small>{t("aiHeadersHelp")}</small>
                {loadOn && !automatic && <small class="warning">{t("aiHeadersReview")}</small>}
                <label for="ai-model">{t("aiModel")}</label>
                <div class="inline">
                  <select id="ai-model" value={draft.ai.model} onChange={(e) => ai({ model: e.currentTarget.value })}>
                    {!choices.length && <option value="">{t("aiNoModels")}</option>}
                    {choices.map((m) => <option key={m} value={m}>{m}</option>)}
                  </select>
                  <button id="load-models" class="standard" disabled={loadingModels || !draft.ai.endpoint.trim()}
                    onClick={() => void loadModels()}>{t("aiLoadModels")}</button>
                </div>
              </fieldset>
              {message && <p id="settings-message" role="status">{message}</p>}
            </SettingsCard>
            <SettingsCard title="groupAiPrivacy" icon="shield">
              <fieldset class="dependent" disabled={!draft.ai.enabled}>
                {box("ai-send-contents", "aiSendContents", draft.ai.sendContents, (sendContents) => ai({ sendContents }))}
                <small>{t("aiSendContentsHelp")}</small>
                {box("ai-send-images", "aiSendImages", draft.ai.sendImages, (sendImages) => ai({ sendImages }))}
                <small>{t("aiSendImagesHelp")}</small>
                <fieldset class="dependent" disabled={!draft.ai.sendImages}>
                  <label for="ai-vision-model">{t("aiVisionModel")}</label>
                  <select
                    id="ai-vision-model" value={vision}
                    onChange={(e) => ai({ visionModel: e.currentTarget.value })}
                  >
                    <option value="">{t("aiVisionSame")}</option>
                    {visionChoices.map((m) => <option key={m} value={m}>{m}</option>)}
                  </select>
                  <small>{t("aiVisionModelHelp")}</small>
                </fieldset>
                <div class="scope">
                  <strong>{t("aiScope")}</strong>
                  <p>{t("aiScopeText")}</p>
                </div>
              </fieldset>
            </SettingsCard>
            <SettingsCard title="groupSemantic" icon="search">
              <fieldset class="dependent" disabled={!draft.ai.enabled}>
                {box("ai-semantic", "semanticEnable", draft.ai.semantic, (semantic) => ai({ semantic }))}
                <small>{t("semanticHelp")}</small>
                <fieldset class="dependent" disabled={!draft.ai.semantic}>
                  <label for="ai-embedding-model">{t("embeddingModel")}</label>
                  <select
                    id="ai-embedding-model" value={embedding}
                    onChange={(e) => ai({ embeddingModel: e.currentTarget.value })}
                  >
                    <option value="">{t("embeddingModelNone")}</option>
                    {embeddingChoices.map((m) => <option key={m} value={m}>{m}</option>)}
                  </select>
                  <small>{t("embeddingModelHelp")}</small>
                </fieldset>
              </fieldset>
              <KeptFolders
                id="semantic" label="semanticFolders" help="semanticFoldersHelp"
                value={draft.ai.semanticFolders} change={(semanticFolders) => ai({ semanticFolders })}
                enabled={draft.ai.enabled && draft.ai.semantic} needsModel={!embedding.trim()}
                update={readingMatches(draft, saved, "semantic", WINDOWS) ? api.semanticUpdate : undefined}
                load={api.semanticStatus} cancel={api.semanticCancel} clear={api.semanticClear}
                count={(s) => t("semanticCount", number(s.files), number(s.chunks))}
              />
            </SettingsCard>
            <SettingsCard title="groupMcp" icon="network">
              {box("mcp-enabled", "mcpEnable", draft.mcp.enabled, (enabled) => mcp({ enabled }))}
              <small>{t("mcpEnableHelp")}</small>
              <fieldset class="dependent" disabled={!draft.mcp.enabled}>
                {box("mcp-allow-changes", "mcpAllowChanges", draft.mcp.allowChanges, (allowChanges) => mcp({ allowChanges }))}
                <small>{t("mcpAllowChangesHelp")}</small>
                {box("mcp-send-contents", "mcpSendContents", draft.mcp.sendContents, (sendContents) => mcp({ sendContents }))}
                <small>{t("mcpSendContentsHelp")}</small>
                <McpSetup />
              </fieldset>
            </SettingsCard>
          </>
        )}
      </div>
      <div class="actions">{actions}</div>
    </aside>
  );
}

/** The language of the words that can be read in pictures, and what to do about one that cannot. */
function SeenLanguage() {
  const [reading, setReading] = useState<OcrReading | null>(null);
  useEffect(() => {
    const read = () => void api.ocrReading().then(setReading, () => {});
    read();
    // The user may come back from adding a language in Windows' settings.
    window.addEventListener("focus", read);
    return () => window.removeEventListener("focus", read);
  }, []);
  if (!reading) return null;
  const { language, missing } = reading;
  const name = (tag: string) => new Intl.DisplayNames([locale.value], { type: "language" }).of(tag) ?? tag;
  return (
    <p id="seen-language" class="muted" role="status">
      {language ? t("seenLanguage", name(language)) : t("seenNone")}
      {(missing || !language) && ` ${t("seenMissing", name(missing ?? locale.value))}`}
    </p>
  );
}

type Reading = Omit<SemanticStatus, "chunks">;

/**
 * Folders whose files are read ahead of searches, one per line, and how far
 * reading them has come. Blank lines are dropped on save. Without `update`,
 * it starts once it is saved.
 */
function KeptFolders<S extends Reading>({ id, label, help, value, change, enabled, needsModel, load, count, update, cancel, clear }: {
  id: string; label: Key; help: Key;
  enabled: boolean; needsModel?: boolean;
  value: PathKey[]; change: (next: PathKey[]) => void;
  load: () => Promise<S>; count: (status: S) => string;
  update?: () => Promise<void>; cancel: () => Promise<void>; clear?: () => Promise<void>;
}) {
  const [status, setStatus] = useState<S | null>(null);
  const [cleared, setCleared] = useState(false);
  const [pending, setPending] = useState(false);
  const [failure, setFailure] = useState("");
  const [readError, setReadError] = useState("");
  useEffect(() => {
    if (pending || (!enabled && !clear)) return;
    let live = true;
    let timer = 0;
    async function read() {
      let running = false;
      try {
        const next = await load();
        if (!live) return;
        setStatus(next);
        running = next.running;
        if (running || next.files || next.updated !== null) setCleared(false);
        setReadError("");
      } catch (e) {
        if (live) setReadError(problemText(e));
      }
      if (live && (enabled || running)) timer = window.setTimeout(read, running ? 800 : 5000);
    }
    void read();
    return () => { live = false; window.clearTimeout(timer); };
  }, [enabled, pending, load, clear]);
  async function act(run: () => Promise<void>) {
    if (pending) return;
    setPending(true);
    setFailure("");
    try {
      await run();
      setCleared(run === clear);
      setStatus(null);
    } catch (e) {
      setFailure(problemText(e));
    } finally {
      setPending(false);
    }
  }
  const tab = active();
  const here = tab && inFolder(tab) ? tab.path : "";
  const folders = folderLines(value, WINDOWS);
  const added = folderLines([...folders, here], WINDOWS);
  const problem = failure || readError;
  const ready = enabled && !needsModel && update;
  const hasData = status && (status.files > 0 || status.updated !== null || status.running || status.error);
  if (!enabled && !(clear && (hasData || problem || cleared || pending))) return null;
  const state = !status
    ? t("loading")
    : status.running
      ? status.total ? t("semanticRunning", number(status.done), number(status.total), status.current) : t("indexScanning")
      : status.error
        ? t("semanticFailed", `${errorText(status.error.code)} ${status.error.detail}`)
        : status.updated === null
          ? status.files ? count(status) : t("semanticNever")
          : `${count(status)} · ${t("semanticUpdated", dateTime(status.updated))}`;
  return (
    <>
      {enabled && <>
        <div class="inline">
          <label for={`${id}-folders`}>{t(label)}</label>
          <span class="grow" />
          {here && <button id={`${id}-add`} class="standard" title={here} disabled={added.length === folders.length}
            onClick={() => change(added)}>{t("addCurrentFolder")}</button>}
        </div>
        <textarea
          id={`${id}-folders`} rows={3} spellcheck={false} value={value.join("\n")}
          placeholder={update ? status?.folders.join("\n") : undefined}
          onInput={(e) => change(e.currentTarget.value.split("\n"))}
        />
        <small class="muted">{t(help)}</small>
      </>}
      {problem && <p class="warning" role="alert">{problem}</p>}
      {enabled && !ready && <small class="muted">{t(needsModel ? "semanticNeedModel" : "startsOnSave")}</small>}
      <p id={`${id}-state`} class="reading-state muted" role="status">
        {pending ? t("loading") : cleared ? t("semanticCleared") : (ready || hasData) && !readError ? state : ""}
      </p>
      {status?.running && status.total > 0 && <progress max={status.total} value={status.done} aria-label={t(label)} />}
      <div class="inline">
        {status?.running ? (
          <button class="standard" disabled={pending} onClick={() => void act(cancel)}>{t("semanticCancel")}</button>
        ) : ready && (
          <button id={`${id}-update`} class="standard" disabled={pending} onClick={() => void act(ready)}>{t("semanticUpdate")}</button>
        )}
        {clear && (hasData || problem) && <button id={`${id}-clear`} class="standard" disabled={pending}
          onClick={() => void act(clear)}>{t("semanticClear")}</button>}
      </div>
    </>
  );
}

/** Copies how to add FolderAI to Claude, and shows what agents did lately. */
function McpSetup() {
  const [exe, setExe] = useState("");
  const [copied, setCopied] = useState(false);
  const [activity, setActivity] = useState<McpActivity[]>([]);
  useEffect(() => {
    void api.mcpExe().then(setExe, () => {});
    const read = () => api.mcpActivity().then(setActivity, () => {});
    void read();
    const stop = listen("mcp-activity", () => void read());
    return () => void stop.then((unlisten) => unlisten());
  }, []);
  const copy = (text: string) => void navigator.clipboard.writeText(text).then(() => setCopied(true), fail);
  return (
    <>
      <div class="inline">
        <button id="mcp-copy-code" class="standard" disabled={!exe} onClick={() => copy(claudeCodeCommand(exe))}>{t("mcpCopyClaudeCode")}</button>
        <button id="mcp-copy-desktop" class="standard" disabled={!exe} onClick={() => copy(claudeDesktopConfig(exe))}>{t("mcpCopyClaudeDesktop")}</button>
        {copied && <small class="muted" role="status">{t("mcpCopied")}</small>}
      </div>
      <small class="muted">{t("mcpCopyHelp")}</small>
      <strong>{t("mcpActivity")}</strong>
      {activity.length ? (
        <ul id="mcp-activity" class="index-state muted">
          {activity.map((a) => (
            <li key={`${a.at}-${a.tool}-${a.args}`} title={a.error ?? undefined}>
              {dateTime(a.at)} · <code>{a.tool}</code> {a.args}{!a.ok && ` · ${t("mcpFailed", a.error ?? "")}`}
            </li>
          ))}
        </ul>
      ) : <small class="muted">{t("mcpNoActivity")}</small>}
    </>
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

const ACTS = ["move", "rename", "tag"] as const;
const SHOWN_STEPS = 50;

const fileName = (path: PathKey) => path.slice(Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/")) + 1);

/** The folder rules and what they did. Changes to rules are saved at once, apart from the settings. */
function RulesPage() {
  const [rules, setRules] = useState<FolderRule[]>([]);
  const [log, setLog] = useState<RuleRun[]>([]);
  const [editing, setEditing] = useState<FolderRule | null>(null);
  const [message, setMessage] = useState("");
  const load = () => api.rulesList().then(({ rules, log }) => {
    setRules(rules);
    setLog(log);
  }, (e) => setMessage(problemText(e)));
  const act = (run: () => Promise<unknown>) => void run().then(load, (e) => setMessage(problemText(e)));
  useEffect(() => {
    void load();
    const stop = listen("rules-done", () => void load());
    return () => void stop.then((unlisten) => unlisten());
  }, []);
  const asked = ruleDraft.value;
  useEffect(() => {
    if (!asked) return;
    const tab = active();
    setEditing(newRule(asked.folder ?? (tab && inFolder(tab) ? tab.path : ""), asked));
    ruleDraft.value = null;
  }, [asked]);
  const runNow = (rule: FolderRule) => act(async () => {
    const run = await api.rulesRun(rule.id);
    setMessage(run ? `${run.name}: ${t(`ruleDid_${run.act}`, number(run.items.length))}${run.failed ? ` · ${t("ruleFailed", number(run.failed))}` : ""}` : t("ruleRanNothing"));
  });

  return (
    <>
      <SettingsCard title="groupRules" icon="list">
        <small>{t("rulesHelp")}</small>
        {editing ? (
          <RuleEditor
            rule={editing}
            done={(saved) => {
              setEditing(null);
              if (saved) void load();
            }}
          />
        ) : (
          <>
            {rules.length === 0 && <small class="muted">{t("rulesNone")}</small>}
            <ul id="rules" class="rules">
              {rules.map((rule) => (
                <li key={rule.id}>
                  <label class="check">
                    <input
                      type="checkbox" checked={rule.enabled} aria-label={t("ruleEnabled")}
                      onChange={(e) => {
                        const enabled = e.currentTarget.checked;
                        act(() => api.rulesSave({ ...rule, enabled }));
                      }}
                    />
                    <span class="text" title={rule.folder}>
                      <strong>{rule.name}</strong>
                      <small class="muted">{fileName(rule.folder) || rule.folder} · {rule.query} → {rule.target}</small>
                    </span>
                  </label>
                  <span class="grow" />
                  <button class="standard" onClick={() => runNow(rule)}>{t("ruleRunNow")}</button>
                  <button class="standard" onClick={() => setEditing(rule)}>{t("edit")}</button>
                  <button
                    class="icon" aria-label={t("ruleDelete")} title={t("ruleDelete")}
                    onClick={() => act(() => api.rulesDelete(rule.id))}
                  >
                    <Glyph name="trash" />
                  </button>
                </li>
              ))}
            </ul>
            <div class="inline">
              <button id="rule-new" class="standard" onClick={() => (ruleDraft.value = {})}>{t("ruleNew")}</button>
            </div>
          </>
        )}
        {message && <p role="status">{message}</p>}
      </SettingsCard>
      <SettingsCard title="groupRuleLog" icon="history">
        {log.length === 0 ? <small class="muted">{t("ruleLogEmpty")}</small> : (
          <ul id="rule-log" class="rule-log">
            {log.map((run) => (
              <li key={run.id}>
                <details>
                  <summary>
                    <span class="muted">{dateTime(run.atMs)}</span> <strong>{run.name}</strong>{" "}
                    {t(`ruleDid_${run.act}`, number(run.items.length))}
                    {run.failed > 0 && ` · ${t("ruleFailed", number(run.failed))}`}
                    {run.undone && ` · ${t("ruleUndone")}`}
                  </summary>
                  <ul class="targets">
                    {run.items.slice(0, SHOWN_STEPS).map(([from, to]) => (
                      <li key={from}>
                        <span class="path" title={from}>{fileName(from)}</span>
                        <span class="path" title={to}>{run.tag ?? shortPath(to, from.slice(0, from.length - fileName(from).length))}</span>
                      </li>
                    ))}
                    {run.items.length > SHOWN_STEPS && <li>+{number(run.items.length - SHOWN_STEPS)}</li>}
                  </ul>
                </details>
                {!run.undone && (run.history !== null || run.tag !== null) && (
                  <button class="standard" onClick={() => act(() => undoRuleRun(run.id))}>{t("undo")}</button>
                )}
              </li>
            ))}
          </ul>
        )}
      </SettingsCard>
    </>
  );
}

function problemText(e: unknown) {
  const { code, detail } = asError(e);
  return `${errorText(code)} ${detail}`.trim();
}

/** Shows what the rule would do with the files that are there now, before it is saved. */
function RuleEditor({ rule, done }: { rule: FolderRule; done: (saved: boolean) => void }) {
  const [draft, setDraft] = useState(rule);
  const [plan, setPlan] = useState<RulePlan | null>(null);
  const [problem, setProblem] = useState("");
  const change = (part: Partial<FolderRule>) => setDraft((r) => ({ ...r, ...part }));
  const named = { ...draft, name: ruleName(draft) };
  const complete = isComplete(draft);
  useEffect(() => {
    setPlan(null);
    setProblem("");
    if (!complete) return;
    let live = true;
    const timer = window.setTimeout(() => {
      api.rulesPreview(named).then((p) => live && setPlan(p), (e) => live && setProblem(problemText(e)));
    }, 400);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [JSON.stringify(named)]);
  const field = (id: string, label: Key, key: "name" | "folder" | "query" | "target", hint?: string) => (
    <>
      <label for={id}>{t(label)}</label>
      <input
        id={id} value={draft[key]} placeholder={hint} spellcheck={false}
        onInput={(e) => change({ [key]: e.currentTarget.value })}
      />
    </>
  );
  return (
    <div class="rule-editor">
      {field("rule-name", "ruleName", "name", ruleName({ ...draft, name: "" }))}
      {field("rule-folder", "ruleFolder", "folder")}
      {field("rule-query", "ruleQuery", "query", t("ruleQueryExample"))}
      <small class="muted">{t("ruleQueryHelp")}</small>
      <label for="rule-act">{t("ruleAct")}</label>
      <select id="rule-act" value={draft.act} onChange={(e) => change({ act: e.currentTarget.value as FolderRule["act"] })}>
        {ACTS.map((a) => <option key={a} value={a}>{t(`ruleAct_${a}`)}</option>)}
      </select>
      {field("rule-target", `ruleTarget_${draft.act}`, "target", t(`ruleTargetHint_${draft.act}`))}
      {draft.act === "move" && <small class="muted">{t("ruleTargetHelp")}</small>}
      {draft.act !== "tag" && <small class="muted">{t("rulePlaceholders")}</small>}
      <label for="rule-wait">{t("ruleWait")}</label>
      <input
        id="rule-wait" type="number" min={0} max={10080} value={draft.waitMinutes}
        onInput={(e) => change({ waitMinutes: Math.max(0, Math.floor(e.currentTarget.valueAsNumber || 0)) })}
      />
      <small class="muted">{t("ruleWaitHelp")}</small>
      <label class="check">
        <input type="checkbox" checked={draft.enabled} onChange={(e) => change({ enabled: e.currentTarget.checked })} />
        {t("ruleEnabled")}
      </label>
      <div id="rule-preview" class="rule-preview" role="status">
        <strong>{t("rulePreview")}</strong>
        {problem ? <p class="warning">{problem}</p> : !complete ? <small class="muted">{t("rulePreviewEmpty")}</small> : !plan ? <small class="muted">{t("loading")}</small> : (
          <>
            <small class="muted">
              {plan.steps.length ? t("rulePreviewCount", number(plan.steps.length)) : t("rulePreviewNone")}
              {plan.waiting > 0 && ` ${t("ruleWaiting", number(plan.waiting))}`}
            </small>
            <ul class="targets">
              {plan.steps.slice(0, SHOWN_STEPS).map((s) => (
                <li key={s.path}>
                  <span class="path" title={s.path}>{fileName(s.path)}</span>
                  <span class="path" title={s.target}>
                    {draft.act === "tag" ? draft.target : shortPath(s.target, draft.folder)}
                    {s.renumbered && <span class="badge">{t("agentRenumbered")}</span>}
                  </span>
                </li>
              ))}
              {plan.steps.length > SHOWN_STEPS && <li>+{number(plan.steps.length - SHOWN_STEPS)}</li>}
            </ul>
            <Failures list={plan.failures} />
          </>
        )}
      </div>
      <div class="inline">
        <span class="grow" />
        <button class="standard" onClick={() => done(false)}>{t("cancel")}</button>
        <button
          id="rule-save" class="primary" disabled={!complete}
          onClick={() => void api.rulesSave(named).then(() => done(true), (e) => setProblem(problemText(e)))}
        >
          {t("ruleSave")}
        </button>
      </div>
    </div>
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
      <SettingsCard title="groupPreviewBehavior" icon="preview">
        <label class="check">
          <input
            id="option-sniffText" type="checkbox" checked={value.sniffText}
            onChange={(e) => change({ ...value, sniffText: e.currentTarget.checked })}
          />
          {t("previewSniff")}
        </label>
        <small>{t("previewThumbHelp")}</small>
      </SettingsCard>
      <SettingsCard title="previewTypes" icon="extensions">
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
        <details class="preview-defaults">
          <summary>{t("previewBuiltIn")}</summary>
          <ul>
            {defaultsByKind().map(([k, exts]) => (
              <li key={k}><strong>{t(`kind_${k}`)}</strong> {exts.join(", ")}</li>
            ))}
          </ul>
        </details>
      </SettingsCard>
    </>
  );
}

const ARROW: Record<Side, string> = { right: "→", left: "←" };

/** Every step of a sync before it runs. Conflicts wait for the user to pick a side. */
export function SyncDialog({ token, plan }: { token: number; plan: SyncPlan }) {
  const [choices, setChoices] = useState(() => firstChoices(plan));
  const [limit, setLimit] = useState(200);
  const totals = syncTotals(plan, choices);
  const picks = picksOf(choices);
  const conflicts = plan.steps.filter((s) => s.conflict).length;
  const cancel = () => discardPlan(token);
  const choose = (i: number, to: Side | null) => setChoices(choices.map((c, j) => (j === i ? to : c)));
  const all = (on: boolean) => setChoices(plan.steps.map((s, i) => (s.conflict ? choices[i] : on ? s.to[0] : null)));
  return (
    <Modal
      title={t(`sync_${plan.direction}`)}
      class="sync-preview"
      onCancel={cancel}
      actions={
        <>
          <button class="standard" autofocus onClick={cancel}>{t("cancel")}</button>
          <button id="confirm" class="primary" disabled={!picks.length} onClick={() => void confirmSync(token, picks)}>
            {t("syncRun", number(picks.length))}
          </button>
        </>
      }
    >
      <ul class="sync-totals">
        {(["copy", "replace", "remove"] as const).map((action) => (
          <li key={action} data-action={action}>
            <strong>{t(`syncAction_${action}`)}</strong> {t("syncCount", number(totals[action].count), bytes(totals[action].bytes))}
          </li>
        ))}
      </ul>
      <p class="muted">{t("syncSafety")}</p>
      {conflicts > 0 && <p>{t("syncConflicts", number(conflicts))}</p>}
      {plan.online > 0 && <p class="muted">{t("syncOnline", number(plan.online))}</p>}
      {plan.leftOut.length > 0 && <p class="muted" title={plan.leftOut.join("\n")}>{t("syncLeftOut", number(plan.leftOut.length))}</p>}
      <p class="sync-all">
        <button class="link" onClick={() => all(true)}>{t("selectAll")}</button>
        <button class="link" onClick={() => all(false)}>{t("selectNone")}</button>
      </p>
      <ul class="targets sync-steps">
        {plan.steps.slice(0, limit).map((step, i) => {
          const to = choices[i];
          const size = to ? step.sizes[step.action === "remove" ? (to === "left" ? 0 : 1) : to === "left" ? 1 : 0] : null;
          return (
            <li key={step.path} data-action={step.action} class={to ? "" : "off"}>
              {step.conflict ? (
                <select
                  aria-label={step.path} value={to ?? ""}
                  onChange={(e) => choose(i, (e.currentTarget.value || null) as Side | null)}
                >
                  <option value="">{t("syncSkip")}</option>
                  {step.to.map((side) => <option key={side} value={side}>{t(side === "right" ? "syncUseLeft" : "syncUseRight")}</option>)}
                </select>
              ) : (
                <input type="checkbox" aria-label={step.path} checked={to !== null} onChange={(e) => choose(i, e.currentTarget.checked ? step.to[0] : null)} />
              )}
              <span class="arrow" aria-hidden="true">{ARROW[to ?? step.to[0]]}</span>
              <span class="path" title={step.path}>{step.path}{step.folder ? "\\" : ""}</span>
              <span class="badge">{t(step.conflict ? "syncConflict" : `syncAction_${step.action}`)}</span>
              {step.partial && <span class="badge">{t("syncPartial")}</span>}
              <span class="muted">{size === null ? "" : bytes(size)}</span>
            </li>
          );
        })}
        {plan.steps.length > limit && (
          <li>
            <button class="link" onClick={() => setLimit(limit + 1000)}>{t("showMore", number(plan.steps.length - limit))}</button>
          </li>
        )}
      </ul>
    </Modal>
  );
}
