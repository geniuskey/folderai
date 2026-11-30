import type { ComponentChildren } from "preact";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Failure, Issue, PlanItem, Settings } from "../api";
import { bytes, number } from "../format";
import { errorText, t } from "../i18n";
import type { Key } from "../i18n";
import { asError, confirmPlan, dialog, discardPlan, saveSettings, settings } from "../store";
import type { Dialog } from "../store";

type Of<T extends Dialog["type"]> = Extract<Dialog, { type: T }>;
const close = () => (dialog.value = null);

export function Dialogs() {
  const d = dialog.value;
  if (!d) return null;
  switch (d.type) {
    case "settings":
      return <SettingsDialog />;
    case "name":
      return <NameDialog d={d} />;
    case "trash":
      return <TrashDialog d={d} />;
    case "paste":
      return <PasteDialog d={d} />;
    case "report":
      return <ReportDialog d={d} />;
    case "issues":
      return <IssuesDialog d={d} />;
  }
}

/** Native modal: keeps focus inside, and Escape always means cancel. */
function Modal(props: { title: string; onCancel: () => void; children: ComponentChildren; actions: ComponentChildren }) {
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

function TrashDialog({ d }: { d: Of<"trash"> }) {
  const cancel = () => discardPlan(d.token);
  return (
    <Modal
      title={t("trashTitle")}
      onCancel={cancel}
      actions={
        <>
          <button autofocus onClick={cancel}>{t("cancel")}</button>
          <button
            id="confirm"
            class="danger"
            disabled={d.plan.items.length === 0}
            onClick={() => void confirmPlan(d.token, "skip", false)}
          >
            {t("trashConfirm")}
          </button>
        </>
      }
    >
      <p>{t("trashText", number(d.plan.items.length))}</p>
      <Items items={d.plan.items} />
      <Failures list={d.plan.rejected} />
    </Modal>
  );
}

function PasteDialog({ d }: { d: Of<"paste"> }) {
  const { plan, token } = d;
  const conflicts = plan.items.filter((i) => i.conflict);
  const cancel = () => discardPlan(token);
  const run = (how: "skip" | "keepBoth" | "replace") => void confirmPlan(token, how, plan.mode === "move");
  return (
    <Modal
      title={t("pasteTitle")}
      onCancel={cancel}
      actions={
        conflicts.length > 0 ? (
          <>
            <button autofocus onClick={cancel}>{t("cancel")}</button>
            <button id="skip" onClick={() => run("skip")}>{t("skipConflicts")}</button>
            <button id="keep-both" onClick={() => run("keepBoth")}>{t("keepBoth")}</button>
            {conflicts.some((i) => i.replaceable) && (
              <button id="replace" class="danger" onClick={() => run("replace")}>{t("replaceFiles")}</button>
            )}
          </>
        ) : (
          <>
            <button autofocus onClick={cancel}>{t("cancel")}</button>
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

function NameDialog({ d }: { d: Of<"name"> }) {
  const [name, setName] = useState(d.initial);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    const el = input.current!;
    el.focus();
    // Like Explorer, leave a file's extension out of the selection.
    const dot = d.stem ? d.initial.lastIndexOf(".") : -1;
    el.setSelectionRange(0, dot > 0 ? dot : d.initial.length);
  }, []);
  async function submit(e: Event) {
    e.preventDefault();
    if (saving) return;
    setSaving(true);
    try {
      await d.submit(name);
      if (dialog.peek() === d) close();
    } catch (err) {
      setError(errorText(asError(err).code));
      setSaving(false);
    }
  }
  return (
    <Modal
      title={d.title}
      onCancel={close}
      actions={
        <>
          <button type="button" onClick={close}>{t("cancel")}</button>
          <button id="confirm" class="primary" form="name-form" disabled={saving || !name}>{t("ok")}</button>
        </>
      }
    >
      <form id="name-form" onSubmit={(e) => void submit(e)}>
        <label for="name-input">{t("nameLabel")}</label>
        <input id="name-input" ref={input} value={name} onInput={(e) => setName(e.currentTarget.value)} />
        {error && <p class="warning" role="alert">{error}</p>}
      </form>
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

function SettingsDialog() {
  const [draft, setDraft] = useState<Settings>(settings.peek()!);
  const [models, setModels] = useState<string[]>([]);
  const [message, setMessage] = useState("");
  const ai = (change: Partial<Settings["ai"]>) => setDraft((s) => ({ ...s, ai: { ...s.ai, ...change } }));
  const problem = (e: unknown) => {
    const { code, detail } = asError(e);
    setMessage(`${errorText(code)} ${detail}`);
  };

  async function loadModels() {
    setMessage(t("loading"));
    try {
      const found = await api.aiModels(draft.ai.endpoint);
      setModels(found);
      setMessage(t("aiModelsFound", found.length));
      if (!draft.ai.model && found[0]) ai({ model: found[0] });
    } catch (e) {
      problem(e);
    }
  }

  return (
    <Modal
      title={t("settings")}
      onCancel={close}
      actions={
        <>
          <button onClick={close}>{t("cancel")}</button>
          <button
            id="save-settings"
            class="primary"
            onClick={() => {
              // Favorites may have changed while this was open.
              void saveSettings({ ...draft, favorites: settings.peek()!.favorites }).then(close, problem);
            }}
          >
            {t("save")}
          </button>
        </>
      }
    >
      <div class="form">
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
        <label class="check">
          <input
            id="show-hidden" type="checkbox" checked={draft.showHidden}
            onChange={(e) => setDraft({ ...draft, showHidden: e.currentTarget.checked })}
          />
          {t("showHidden")}
        </label>
        <hr />
        <label class="check">
          <input
            id="ai-enabled" type="checkbox" checked={draft.ai.enabled}
            onChange={(e) => ai({ enabled: e.currentTarget.checked })}
          />
          {t("aiEnable")}
        </label>
        <label for="ai-endpoint">{t("aiEndpoint")}</label>
        <input
          id="ai-endpoint" value={draft.ai.endpoint} spellcheck={false}
          onInput={(e) => ai({ endpoint: e.currentTarget.value })}
        />
        <small class="muted">{t("aiEndpointHelp")}</small>
        <label for="ai-model">{t("aiModel")}</label>
        <div class="inline">
          <input
            id="ai-model" list="models" value={draft.ai.model} spellcheck={false}
            onInput={(e) => ai({ model: e.currentTarget.value })}
          />
          <datalist id="models">{models.map((m) => <option key={m} value={m} />)}</datalist>
          <button id="load-models" onClick={() => void loadModels()}>{t("aiLoadModels")}</button>
        </div>
        {message && <p id="settings-message" role="status">{message}</p>}
        <div class="scope">
          <strong>{t("aiScope")}</strong>
          <p>{t("aiScopeText")}</p>
        </div>
      </div>
    </Modal>
  );
}
