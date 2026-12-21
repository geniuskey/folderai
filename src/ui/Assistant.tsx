import { signal } from "@preact/signals";
import { Fragment } from "preact";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { AgentEvent, AgentReply, Batch, Draft, PathKey, PlanStep, Step } from "../api";
import { bytes, number } from "../format";
import { errorText, locale, t } from "../i18n";
import {
  askAgent, clearChat, compactChat, decideAgent, openRules, openSettings, inFolder, navigate, patch, placeName, setAutoApply, settings,
  stopAgent, tickAgent, toggleAssistant,
} from "../store";
import type { Message, Tab } from "../store";
import { FileIcon, Glyph } from "./Icon";
import { Markdown } from "./markdown";
import { lastPart, stepGroups } from "./proposal";
import type { Group } from "./proposal";
import { SaveItem } from "./SaveItem";
import { removeItem, savedItems } from "../savedItems";
import { Splitter } from "./Splitter";

/** How many steps of a group show at first. */
const SHOWN = 20;
const EXAMPLES = ["agentExample1", "agentExample2", "agentExample3", "agentExample4"] as const;
/** Folders whose suggested requests are remembered. */
const MAX_STARTERS = 50;
/** Requests that suit a folder, by language and folder, the latest last. */
const starters = signal<ReadonlyMap<string, string[]>>(new Map());

function useStarters(path: PathKey, ready: boolean): string[] {
  const korean = locale.value === "ko";
  const key = `${korean ? "ko" : "en"}|${path}`;
  useEffect(() => {
    if (!ready || starters.peek().has(key)) return;
    const keep = (list: string[]) => {
      const next = new Map(starters.peek()).set(key, list);
      for (const old of next.keys()) {
        if (next.size <= MAX_STARTERS) break;
        next.delete(old);
      }
      starters.value = next;
    };
    api.agentSuggest(path, korean).then(keep, () => keep([]));
  }, [key, ready]);
  const found = starters.value.get(key);
  return found?.length ? found : EXAMPLES.map((k) => t(k));
}

/** Whether a request can be sent from this tab. While the assistant works, it waits its turn. */
function usable(tab: Tab, on: boolean) {
  return on && inFolder(tab) && !tab.error;
}

/** Must be keyed by tab. Files dropped on it are only attached. */
export function Assistant({ tab }: { tab: Tab }) {
  const on = settings.value?.ai.enabled === true;
  return (
    <aside id="assistant" class="assistant" aria-label={t("assistant")} data-attach="">
      <Splitter size="aside" left />
      <header>
        <Glyph name="chat" />
        <strong class="grow">{t("assistant")}</strong>
        <button
          id="compact-chat" class="icon" aria-label={t("compactChat")} title={`${t("compactChat")} (/compact)`}
          disabled={!tab.chat.length || !!tab.agent} onClick={() => void compactChat(tab.id)}
        >
          <Glyph name="chat" />
        </button>
        <button
          id="new-chat" class="icon" aria-label={t("newChat")} title={`${t("newChat")} (/clear)`} disabled={!tab.chat.length}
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
      <Prompt key={tab.id} tab={tab} on={on} />
    </aside>
  );
}

function Log({ tab, on }: { tab: Tab; on: boolean }) {
  const box = useRef<HTMLDivElement>(null);
  // Follows what is being added, unless the user has scrolled up to read.
  const follows = useRef(true);
  const { summary } = tab;
  const last = tab.chat.at(-1);
  const examples = useStarters(tab.path, on && inFolder(tab) && !tab.chat.length);
  useLayoutEffect(() => {
    follows.current = true;
  }, [last?.id]);
  useLayoutEffect(() => {
    if (follows.current) box.current!.scrollTop = box.current!.scrollHeight;
  });
  return (
    <div
      ref={box} class="chat" role="log" aria-live="polite" tabIndex={0}
      onScroll={(e) => {
        const { scrollHeight, scrollTop, clientHeight } = e.currentTarget;
        follows.current = scrollHeight - scrollTop - clientHeight < 48;
      }}
    >
      {!on && (
        <div class="intro">
          <p>{t("agentOff")}</p>
          <button class="standard" onClick={() => openSettings("ai")}>
            {t("aiOpenSettings")}
          </button>
        </div>
      )}
      {on && !tab.chat.length && (
        <div class="intro">
          <p>{t("agentIntro")}</p>
          {examples.map((text) => (
            <button key={text} class="standard" disabled={!usable(tab, on)} onClick={() => void askAgent(tab.id, text)}>
              {text}
            </button>
          ))}
        </div>
      )}
      {summary && !tab.chat.some((m) => m.id === summary.upTo) && <Compacted text={summary.text} />}
      {tab.chat.map((m) => (
        <Fragment key={m.id}>
          <Exchange tab={tab} message={m} on={on} last={m === last} />
          {summary?.upTo === m.id && summary.root === m.root && <Compacted text={summary.text} />}
        </Fragment>
      ))}
      {tab.compacting && (last?.reply || last?.error) && (
        <p class="thinking muted"><span class="spinner" /><span class="text">{t("agentCompacting")}</span></p>
      )}
    </div>
  );
}

function Compacted({ text }: { text: string }) {
  return (
    <details class="compacted">
      <summary class="muted">{t("agentCompacted")}</summary>
      <p>{text}</p>
    </details>
  );
}

function Exchange({ tab, message: m, on, last }: { tab: Tab; message: Message; on: boolean; last: boolean }) {
  const { reply, error } = m;
  const agent = !reply && !error ? tab.agent : null;
  const ready = last && usable(tab, on) && !tab.agent;
  const applied = reply?.batches.some((b) => !b.declined && b.done > 0);
  return (
    <div class="message">
      <p class="asked">{m.user}</p>
      <Events trail={reply?.trail ?? agent?.trail ?? []} batches={reply?.batches} />
      {agent && (
        <>
          {agent.writing && <Markdown text={agent.writing}><span class="caret" /></Markdown>}
          {agent.plan.length > 0 && <Plan plan={agent.plan} />}
          {agent.pending ? (
            <Proposal tab={tab} plan={agent.pending} off={agent.off} />
          ) : !agent.writing && (
            <p class="thinking muted">
              <span class="spinner" />
              <span class="text">
                {tab.compacting ? t("agentCompacting") : agent.current ? t("agentLooking", agent.current) : t("agentThinking")}
              </span>
            </p>
          )}
        </>
      )}
      {error && (
        <p class={error.code === "cancelled" ? "muted" : "warning"} role="alert">
          {errorText(error.code)} {error.code !== "cancelled" && <small>{error.detail}</small>}
        </p>
      )}
      {reply && (
        <>
          {reply.text && <Markdown text={reply.text} />}
          {reply.links.length > 0 && (
            <ul class="links">
              {reply.links.map((link) => (
                <li key={link.path}>
                  <button
                    class="link" title={link.path}
                    onClick={() => void navigate(tab.id, link.folder, { select: [link.path] })}
                  >
                    <FileIcon icon={link.kind === "dir" ? { kind: "folder" } : { kind: "path", value: link.path }} />
                    <span class="text">{link.name}</span>
                  </button>
                </li>
              ))}
            </ul>
          )}
          {reply.plan.length > 0 && <Plan plan={reply.plan} />}
          {reply.rule && (
            <div class="agent-rule">
              <strong>{t("agentRule")}</strong>
              <p><code>{reply.rule.query}</code> → <code>{reply.rule.target}</code></p>
              <button class="standard" onClick={() => openRules(reply.rule)}>{t("agentRuleOpen")}</button>
            </div>
          )}
          {reply.proposed && <p class="muted">{t("agentNothing")}</p>}
          {reply.rejected.length > 0 && (
            <details>
              <summary>{t("agentRejected", number(reply.rejected.length))}</summary>
              <Failures failures={reply.rejected} />
            </details>
          )}
          {applied && <SaveItem item={{ kind: "recipe", prompt: m.user, name: m.user.slice(0, 60) }} />}
          {reply.choices.length > 0 && (
            <div class="choices">
              {reply.choices.map((c) => (
                <button key={c} class="standard" disabled={!ready} onClick={() => void askAgent(tab.id, c)}>{c}</button>
              ))}
            </div>
          )}
          {last && reply.next.length > 0 && (
            <div class="next" role="group" aria-label={t("agentNext")}>
              {reply.next.map((c) => (
                <button key={c} class="chip" disabled={!ready} onClick={() => void askAgent(tab.id, c)}>{c}</button>
              ))}
            </div>
          )}
        </>
      )}
    </div>
  );
}

function Failures({ failures }: { failures: AgentReply["rejected"] }) {
  return (
    <ul class="targets failures">
      {failures.slice(0, 100).map((f, i) => (
        <li key={i}>
          <span class="path" title={f.path}>{f.path}</span>
          <span title={f.error.detail}>{errorText(f.error.code)}</span>
        </li>
      ))}
    </ul>
  );
}

type Look = Extract<AgentEvent, { type: "look" }>;
type Made = Extract<AgentEvent, { type: "changes" }>;

/** What the assistant said and did, in order. Looks in a row share a list. */
function Events({ trail, batches }: { trail: AgentEvent[]; batches?: Batch[] }) {
  const parts: (Exclude<AgentEvent, Look> | Look[])[] = [];
  for (const event of trail) {
    const last = parts.at(-1);
    if (event.type !== "look") parts.push(event);
    else if (Array.isArray(last)) last.push(event);
    else parts.push([event]);
  }
  return (
    <>
      {parts.map((part, i) =>
        Array.isArray(part) ? <Looks key={i} looks={part} />
        : part.type === "say" ? <Markdown key={i} text={part.text} />
        : <Outcome key={i} made={part} batch={batches?.[part.batch]} />)}
    </>
  );
}

function Looks({ looks }: { looks: Look[] }) {
  return (
    <ol class="steps trail">
      {looks.map(({ action, target, found }, i) => {
        const name = target || t("openFolder");
        const count = found === null || action === "peek" || action === "read" ? ""
          : action === "survey" || action === "about" || action === "skim" ? t("files", number(found))
          : action === "view" ? t("viewedPictures", number(found))
          : action === "trend" ? t("trendRecords", number(found))
          : number(found);
        return (
          <li key={i} class="text" title={target}>
            {t(`look_${action}`, name)}
            {count && <span class="muted"> ({count})</span>}
          </li>
        );
      })}
    </ol>
  );
}

/** What became of suggested changes. With the `batch`, it opens to show them. */
function Outcome({ made, batch }: { made: Made; batch?: Batch }) {
  const text = made.declined ? t("agentDeclined", number(made.steps)) : t("agentApplied", number(made.done));
  const failed = made.failed > 0 && <span class="failed"> {t("agentFailed", number(made.failed))}</span>;
  const state = made.declined ? "declined" : "applied";
  if (!batch) return <p class="outcome" data-state={state} role="status">{text}{failed}</p>;
  const { plan, picked, failures } = batch;
  const off = new Set(plan.steps.flatMap((_, i) => (batch.declined || picked.includes(i) ? [] : [i])));
  return (
    <details class="proposal" data-state={state}>
      <summary class="outcome">{text}{failed}</summary>
      <div class="groups">
        {stepGroups(plan).map((group) => <Steps key={group.key} group={group} plan={plan} off={off} />)}
      </div>
      {failures.length > 0 && <Failures failures={failures} />}
    </details>
  );
}

function Plan({ plan }: { plan: PlanStep[] }) {
  const next = plan.findIndex((p) => !p.done);
  return (
    <section class="plan" aria-label={t("agentPlan")}>
      <strong>{t("agentPlan")}</strong>
      <ul>
        {plan.map(({ step, done }, i) => (
          <li key={i} class={done ? "done" : i === next ? "current" : undefined}>
            <input type="checkbox" checked={done} disabled tabIndex={-1} aria-hidden="true" />
            <span>{step}</span>
          </li>
        ))}
      </ul>
    </section>
  );
}

/** Changes that wait for the user: the assistant goes on once they decide. */
function Proposal({ tab, plan, off: unticked }: { tab: Tab; plan: Draft; off: number[] }) {
  const { steps } = plan;
  const off = new Set(unticked);
  const picked = steps.filter((_, i) => !off.has(i));
  const trashed = picked.filter((s) => s.op === "trash").length;
  const turn = (indices: number[], on: boolean) => tickAgent(tab.id, indices, on);
  return (
    <section class="proposal" data-state="open" aria-label={t("agentChanges", number(steps.length))}>
      <label class="check">
        <Tick all={steps.length} on={picked.length} disabled={false} change={(on) => turn(steps.map((_, i) => i), on)} />
        <strong>{t("agentChanges", number(steps.length))}</strong>
      </label>
      <div class="groups">
        {stepGroups(plan).map((group) => <Steps key={group.key} group={group} plan={plan} off={off} turn={turn} />)}
      </div>
      {plan.recyclesSources && <p class="warning">{t("agentCrossVolume")}</p>}
      <footer>
        <button class="apply primary" disabled={!picked.length} onClick={() => decideAgent(tab.id, true)}>
          {trashed ? t("agentApplyTrash", number(picked.length), number(trashed)) : t("agentApply", number(picked.length))}
        </button>
        <button class="dismiss standard" onClick={() => decideAgent(tab.id, false)}>{t("agentDismiss")}</button>
      </footer>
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

/** Without `turn`, they only show what was decided. */
function Steps({ group, plan, off, turn }: {
  group: Group; plan: Draft; off: ReadonlySet<number>; turn?: (indices: number[], on: boolean) => void;
}) {
  const [limit, setLimit] = useState(SHOWN);
  const { indices, trash, folder } = group;
  const name = trash ? t("change_trash") : folder || t("openFolder");
  return (
    <div class={trash ? "group trash" : "group"}>
      <label class="check">
        <Tick
          all={indices.length} on={indices.filter((i) => !off.has(i)).length} disabled={!turn}
          change={(on) => turn?.(indices, on)}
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
              <Tick all={1} on={off.has(i) ? 0 : 1} disabled={!turn} change={(on) => turn?.([i], on)} />
              <Change step={plan.steps[i]} />
            </label>
            {plan.steps[i].op === "write" && (
              <details class="written">
                <summary class="muted">{t("agentShowText")}</summary>
                <pre>{plan.steps[i].text}</pre>
              </details>
            )}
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
  if (op === "create" || op === "write") {
    return (
      <>
        <span class="text">{name}</span>
        <span class="badge">{t(op === "create" ? "newFolder" : "newFile")}</span>
        {renumbered && <span class="badge">{t("agentRenumbered")}</span>}
        {op === "write" && size !== null && <span class="muted">{bytes(size)}</span>}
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
  const { id, agent, prompt, chat, queued } = tab;
  const auto = settings.value?.ai.autoApply === true;
  const ready = usable(tab, on);
  const [previewKey, setPreviewKey] = useState<string | null>(null);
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
      {queued.length > 0 && (
        <div class="scope-line attached queued" role="group" aria-label={t("agentQueued")}>
          {queued.map(({ text }, i) => (
            <span key={i} class="scope-chip" title={text}>
              <span class="text">{text}</span>
              <button
                type="button" aria-label={t("agentDetach", text)} title={t("agentDetach", text)}
                onClick={() => patch(id, { queued: queued.filter((_, n) => n !== i) })}
              >
                <Glyph name="close" />
              </button>
            </span>
          ))}
        </div>
      )}
      {savedItems.value.some(item => item.kind === "recipe") && <details>
        <summary>{t("savedRecipes")}</summary>
        {savedItems.value.map(item => item.kind === "recipe" && <div key={item.key}>
          <button type="button" class="standard" disabled={!ready} title={item.prompt} onClick={() => {
            if (prompt.length) setPreviewKey(item.key);
            else { patch(id, { prompt: item.prompt }); setPreviewKey(null); }
          }}>{item.name}</button>
          <button type="button" aria-label={t("removeNamed") + " " + item.name} onClick={() => removeItem(item.key)}>×</button>
          {previewKey === item.key && <div>
            <p>{item.prompt}</p>
            <button type="button" class="standard" disabled={!ready} onClick={() => {
              patch(id, { prompt: item.prompt });
              setPreviewKey(null);
            }}>{t("replacePrompt")}</button>
            <button type="button" class="standard" onClick={() => setPreviewKey(null)}>{t("cancel")}</button>
          </div>}
        </div>)}
      </details>}
      <textarea
        id="prompt" rows={3} maxLength={2000} value={prompt} disabled={!on} aria-label={t("agentPrompt")}
        placeholder={t(inFolder(tab) ? "agentPrompt" : "agentNoFolder")}
        onInput={(e) => patch(id, { prompt: e.currentTarget.value })}
        onKeyDown={(e) => {
          // Enter also confirms text that is still being composed.
          if (e.isComposing) return;
          if (e.key === "Escape") {
            if (agent) stopAgent(id);
            else document.getElementById("list")?.focus();
          }
          const asked = chat.at(-1)?.user;
          if (e.key === "ArrowUp" && !prompt && asked) {
            e.preventDefault();
            patch(id, { prompt: asked });
          }
          if (e.key !== "Enter" || e.shiftKey) return;
          e.preventDefault();
          send();
        }}
      />
      <footer>
        <button
          id="agent-mode" type="button" class="link grow" aria-pressed={auto} disabled={!on}
          title={`${t("agentModeHelp")} (/auto)`} onClick={() => void setAutoApply(!auto)}
        >
          {t(auto ? "agentAuto" : "agentAsk")}
        </button>
        {agent && <button id="agent-stop" type="button" class="standard" title="Esc" onClick={() => stopAgent(id)}>{t("cancel")}</button>}
        <button id="agent-send" class="primary" disabled={!ready || !prompt.trim()}>{t(agent ? "agentQueue" : "agentSend")}</button>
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
  if (!selected.size || !inFolder(tab)) {
    return <div class="scope-line muted" title={t("agentDropHint")}>{t("agentWholeFolder")}</div>;
  }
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
