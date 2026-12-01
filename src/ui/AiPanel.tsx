import type { Answer, Pick } from "../api";
import { bytes, dateTime, number } from "../format";
import { errorText, t } from "../i18n";
import { ask, dialog, patch, settings, showAnswerItem } from "../store";
import type { Tab } from "../store";

export function AiPanel({ tab }: { tab: Tab }) {
  if (!settings.value?.ai.enabled) {
    return (
      <div class="ai off">
        <span>{t("aiOff")}</span>
        <button class="link" onClick={() => (dialog.value = { type: "settings", page: "ai" })}>{t("aiOpenSettings")}</button>
      </div>
    );
  }
  return (
    <div class="ai">
      <form
        onSubmit={(e) => {
          e.preventDefault();
          void ask(tab.id, tab.question);
        }}
      >
        <label for="question">{t("ask")}</label>
        <input
          id="question"
          value={tab.question}
          maxLength={500}
          placeholder={t("askPlaceholder")}
          onInput={(e) => patch(tab.id, { question: e.currentTarget.value })}
        />
        <button class="primary" disabled={tab.asking || !tab.focus || !tab.question.trim()}>{t("send")}</button>
      </form>
      {!tab.answer && !tab.asking && !tab.aiError && (
        <div class="examples">
          {(["example1", "example2", "example3"] as const).map((k) => (
            <button key={k} class="standard" disabled={!tab.focus} onClick={() => void ask(tab.id, t(k))}>{t(k)}</button>
          ))}
        </div>
      )}
      <div id="answer" aria-live="polite">
        {tab.asking && <p class="muted">{t("thinking")}</p>}
        {tab.aiError && (
          <p class="warning" role="alert">
            {errorText(tab.aiError.code)} <small>{tab.aiError.detail}</small>
          </p>
        )}
        {tab.answer && <AnswerView tab={tab} answer={tab.answer} />}
      </div>
    </div>
  );
}

function AnswerView({ tab, answer }: { tab: Tab; answer: Answer }) {
  if (answer.scan !== tab.scan?.scan) return <p class="muted">{t("aiOutdated")}</p>;
  if (answer.candidates.length === 0) return <p>{t("aiNoCandidates")}</p>;
  const show = (id: number) => void showAnswerItem(tab.id, answer.scan, id);
  const nameOf = (id: number) => answer.candidates.find((c) => c.item.id === id)?.item.name ?? "";
  const item = (p: Pick) => (
    <li key={p.item.id}>
      <button
        class={`pick${tab.node?.id === p.item.id ? " selected" : ""}`}
        data-id={p.item.id}
        onClick={() => show(p.item.id)}
      >
        <span class="path" title={p.relative}>{p.relative}</span>
        <strong>{bytes(p.item.size)}</strong>
        <span class="muted">{p.reason ?? dateTime(p.item.modified)}</span>
      </button>
    </li>
  );
  return (
    <>
      {(answer.partial || answer.stale) && (
        <p class="warning">
          {answer.partial && t("aiPartial")} {answer.stale && t("aiStale")}
        </p>
      )}
      {answer.text ? (
        <p class="prose">
          {answer.text.map((part, i) =>
            part.type === "text" ? (
              part.text
            ) : (
              <button key={i} class="chip" data-id={part.id} onClick={() => show(part.id)}>{nameOf(part.id)}</button>
            ),
          )}
        </p>
      ) : (
        <p class="muted">{t("aiWithheld")}</p>
      )}
      {answer.picks.length > 0 ? (
        <>
          <ul class="picks">{answer.picks.map(item)}</ul>
          <p class="muted" title={t("sizeSumHelp")}>
            {t("aiPicked", bytes(answer.pickedBytes))}
            {answer.targetBytes !== null && ` · ${t("aiTarget", bytes(answer.targetBytes))}`}
          </p>
        </>
      ) : (
        <p class="muted">{t("aiNoPicks")}</p>
      )}
      {answer.rejected > 0 && <p class="muted">{t("aiRejected", answer.rejected)}</p>}
      <details>
        <summary>{t("aiCandidates", number(answer.candidates.length))}</summary>
        <ul class="picks">{answer.candidates.map(item)}</ul>
      </details>
    </>
  );
}
