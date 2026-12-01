import { useLayoutEffect, useRef, useState } from "preact/hooks";
import type { Draft, Step } from "../api";
import { bytes, number } from "../format";
import { errorText, t } from "../i18n";
import {
  applyDraft, askAgent, busy, clearChat, dialog, dismissDraft, inFolder, patch, patchMessage, placeName, settings,
  stopAgent, toggleAssistant,
} from "../store";
import type { Message, Tab } from "../store";
import { FileIcon, Glyph } from "./Icon";
import { lastPart, stepGroups } from "./proposal";
import type { Group } from "./proposal";
import { Splitter } from "./Splitter";

/** How many steps of a group show at first. */
const SHOWN = 20;

/** Must be keyed by tab. Files dropped on it are only attached. */
export function Assistant({ tab }: { tab: Tab }) {
  const on = settings.value?.ai.enabled === true;
  return (
    <aside id="assistant" class="assistant" aria-label={t("assistant")} data-attach="">
      <Splitter size="chat" left />
      <header>
        <Glyph name="chat" />
        <strong class="grow">{t("assistant")}</strong>
        <button
          id="new-chat" class="icon" aria-label={t("newChat")} title={t("newChat")} disabled={!tab.chat.length}
          onClick={() => clearChat(tab.id)}
        >
          <Glyph name="add" />
        </button>
        <button
          id="close-assistant" class="icon" aria-label={t("close")} title={`${t("close")} (Ctrl+I)`}
          onClick={toggleAssistant}
        >
          <Glyph name="close" />
        </button>
      </header>
      <Log tab={tab} on={on} />
      <Prompt tab={tab} on={on} />
    </aside>
  );
}

function Log({ tab, on }: { tab: Tab; on: boolean }) {
  const box = useRef<HTMLDivElement>(null);
  const last = tab.chat.at(-1);
  useLayoutEffect(() => {
    // An answer starts with what it says, even if its suggestions are long.
    box.current!.querySelector(".message:last-child")?.scrollIntoView({ block: last?.reply ? "start" : "end" });
  }, [last?.id, last?.reply, last?.error]);
  return (
    <div ref={box} class="chat" role="log" aria-live="polite" tabIndex={0}>
      {!on && (
        <div class="intro">
          <p>{t("agentOff")}</p>
          <button class="standard" onClick={() => (dialog.value = { type: "settings", page: "ai" })}>
            {t("aiOpenSettings")}
          </button>
        </div>
      )}
      {on && !tab.chat.length && (
        <div class="intro">
          <p>{t("agentIntro")}</p>
          {(["agentExample1", "agentExample2", "agentExample3", "agentExample4"] as const).map((k) => (
            <button key={k} class="standard" disabled={!inFolder(tab)} onClick={() => void askAgent(tab.id, t(k))}>
              {t(k)}
            </button>
          ))}
        </div>
      )}
      {tab.chat.map((m) => <Exchange key={m.id} tab={tab} message={m} />)}
    </div>
  );
}

function Exchange({ tab, message: m }: { tab: Tab; message: Message }) {
  const { reply, error } = m;
  return (
    <div class="message">
      <p class="asked">{m.user}</p>
      {m.state === "waiting" && (
        <p class="thinking muted">
          <span class="spinner" />
          <span class="text">{tab.agent?.current ? t("agentLooking", tab.agent.current) : t("agentThinking")}</span>
        </p>
      )}
      {error && (
        <p class={error.code === "cancelled" ? "muted" : "warning"} role="alert">
          {errorText(error.code)} {error.code !== "cancelled" && <small>{error.detail}</small>}
        </p>
      )}
      {reply && (
        <>
          {reply.looked.length > 0 && (
            <p class="looked muted text" title={reply.looked.join("\n")}>
              {t("agentLooked", reply.looked.map((x) => x || t("openFolder")).join(", "))}
            </p>
          )}
          {reply.text && <p class="answer">{reply.text}</p>}
          {reply.draft && <Proposal tab={tab} message={m} plan={reply.draft.plan} />}
          {reply.proposed && !reply.draft && <p class="muted">{t("agentNothing")}</p>}
          {reply.rejected.length > 0 && (
            <details>
              <summary>{t("agentRejected", number(reply.rejected.length))}</summary>
              <ul class="targets failures">
                {reply.rejected.slice(0, 100).map((f, i) => (
                  <li key={i}>
                    <span class="path" title={f.path}>{f.path}</span>
                    <span title={f.error.detail}>{errorText(f.error.code)}</span>
                  </li>
                ))}
              </ul>
            </details>
          )}
        </>
      )}
    </div>
  );
}

function Proposal({ tab, message: m, plan }: { tab: Tab; message: Message; plan: Draft }) {
  const { steps } = plan;
  const open = m.state === "open";
  const off = new Set(m.off);
  const picked = steps.flatMap((_, i) => (off.has(i) ? [] : [i]));
  const trashed = picked.filter((i) => steps[i].op === "trash").length;
  const turn = (indices: number[], on: boolean) => {
    for (const i of indices) {
      if (on) off.delete(i);
      else off.add(i);
    }
    patchMessage(tab.id, m.id, { off: [...off] });
  };
  return (
    <section class="proposal" data-state={m.state} aria-label={t("agentChanges", number(steps.length))}>
      <label class="check">
        <Tick all={steps.length} on={picked.length} disabled={!open} change={(on) => turn(steps.map((_, i) => i), on)} />
        <strong>{t("agentChanges", number(steps.length))}</strong>
      </label>
      <div class="groups">
        {stepGroups(plan).map((group) => (
          <Steps key={group.key} group={group} plan={plan} off={off} open={open} turn={turn} />
        ))}
      </div>
      {plan.recyclesSources && <p class="warning">{t("agentCrossVolume")}</p>}
      {open ? (
        <footer>
          <button class="apply primary" disabled={!picked.length || busy.value} onClick={() => void applyDraft(tab.id, m.id)}>
            {trashed ? t("agentApplyTrash", number(picked.length), number(trashed)) : t("agentApply", number(picked.length))}
          </button>
          <button class="dismiss standard" onClick={() => dismissDraft(tab.id, m.id)}>{t("agentDismiss")}</button>
        </footer>
      ) : (
        <p class="outcome" role="status">
          {m.state === "applied" ? t("agentApplied", number(m.done)) : t(m.state === "running" ? "working" : "agentDismissed")}
        </p>
      )}
    </section>
  );
}

function Tick({ all, on, disabled, label, change }: {
  all: number; on: number; disabled: boolean; label?: string; change: (on: boolean) => void;
}) {
  return (
    <input
      type="checkbox" aria-label={label} checked={on === all} disabled={disabled}
      ref={(el) => {
        if (el) el.indeterminate = on > 0 && on < all;
      }}
      onChange={(e) => change(e.currentTarget.checked)}
    />
  );
}

function Steps({ group, plan, off, open, turn }: {
  group: Group; plan: Draft; off: ReadonlySet<number>; open: boolean; turn: (indices: number[], on: boolean) => void;
}) {
  const [limit, setLimit] = useState(SHOWN);
  const { indices, trash, folder } = group;
  const name = trash ? t("change_trash") : folder || t("openFolder");
  return (
    <div class={trash ? "group trash" : "group"}>
      <label class="check">
        <Tick
          all={indices.length} on={indices.filter((i) => !off.has(i)).length} disabled={!open}
          change={(on) => turn(indices, on)}
        />
        {trash ? <Glyph name="trash" /> : <FileIcon icon={{ kind: "folder" }} />}
        <strong class="text" title={name}>{name}</strong>
        {plan.newFolders.includes(folder) && !trash && <span class="badge">{t("newFolder")}</span>}
        <span class="muted">{number(indices.length)}</span>
      </label>
      <ul>
        {indices.slice(0, limit).map((i) => (
          <li key={i}>
            <label class="check">
              <Tick all={1} on={off.has(i) ? 0 : 1} disabled={!open} change={(on) => turn([i], on)} />
              <Change step={plan.steps[i]} />
            </label>
          </li>
        ))}
      </ul>
      {indices.length > limit && (
        <button class="link" onClick={() => setLimit(limit + 500)}>
          {t("showMore", number(indices.length - limit))}
        </button>
      )}
    </div>
  );
}

function Change({ step }: { step: Step }) {
  const { op, from, name, size, renumbered, files } = step;
  if (op === "create") {
    return (
      <>
        <span class="text">{name}</span>
        <span class="badge">{t("newFolder")}</span>
      </>
    );
  }
  const renamed = op === "move" && lastPart(from) !== name;
  return (
    <>
      <span class="change" title={renamed ? `${from} → ${name}` : from}>
        <span class={renamed ? "text muted" : "text"}>{from}</span>
        {renamed && <span class="text">→ {name}</span>}
      </span>
      {renumbered && <span class="badge">{t("agentRenumbered")}</span>}
      {files !== null && <span class="badge">{t("files", number(files))}</span>}
      {op === "trash" && size !== null && <span class="muted">{bytes(size)}</span>}
    </>
  );
}

function Prompt({ tab, on }: { tab: Tab; on: boolean }) {
  const { id, agent, attached, prompt } = tab;
  const ready = on && inFolder(tab) && !tab.error && !agent;
  const send = () => ready && void askAgent(id, prompt);
  return (
    <form
      class="prompt"
      onSubmit={(e) => {
        e.preventDefault();
        send();
      }}
    >
      <Scope tab={tab} />
      <textarea
        id="prompt" rows={3} maxLength={2000} value={prompt} disabled={!on} aria-label={t("agentPrompt")}
        placeholder={t(inFolder(tab) ? "agentPrompt" : "agentNoFolder")}
        onInput={(e) => patch(id, { prompt: e.currentTarget.value })}
        onKeyDown={(e) => {
          // Enter also confirms text that is still being composed.
          if (e.isComposing) return;
          if (e.key === "Escape") document.getElementById("list")?.focus();
          if (e.key !== "Enter" || e.shiftKey) return;
          e.preventDefault();
          send();
        }}
      />
      <footer>
        <small class="grow">{attached.length ? "" : t("agentDropHint")}</small>
        {agent ? (
          <button id="agent-stop" type="button" class="standard" onClick={() => stopAgent(id)}>{t("cancel")}</button>
        ) : (
          <button id="agent-send" class="primary" disabled={!ready || !prompt.trim()}>{t("agentSend")}</button>
        )}
      </footer>
    </form>
  );
}

/** What the assistant may change. */
function Scope({ tab }: { tab: Tab }) {
  const { id, attached, selected, onlySelected } = tab;
  if (attached.length) {
    return (
      <div class="scope-line attached">
        {attached.map((p) => (
          <span key={p.path} class="scope-chip" data-path={p.path} title={p.display}>
            <FileIcon icon={{ kind: "path", value: p.path }} />
            <span class="text">{placeName(p)}</span>
            <button
              type="button" aria-label={t("agentDetach", p.name)} title={t("agentDetach", p.name)}
              onClick={() => patch(id, { attached: attached.filter((a) => a.path !== p.path) })}
            >
              <Glyph name="close" />
            </button>
          </span>
        ))}
      </div>
    );
  }
  if (!selected.size || !inFolder(tab)) return <div class="scope-line muted">{t("agentWholeFolder")}</div>;
  return (
    <label class="scope-line check">
      <input
        id="only-selected" type="checkbox" checked={onlySelected}
        onChange={(e) => patch(id, { onlySelected: e.currentTarget.checked })}
      />
      {t("agentOnlySelected", number(selected.size))}
    </label>
  );
}
