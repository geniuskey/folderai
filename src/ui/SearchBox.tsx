import { signal } from "@preact/signals";
import { useEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import { t } from "../i18n";
import { fail, getTab, notify, placeName, search, showSearch, THIS_PC } from "../store";
import type { Tab } from "../store";
import { Glyph } from "./Icon";
import { hasFilters, localToday, termLabel, terms, withoutTerm } from "./terms";

/** Searching starts this long after the last key. */
const PAUSE = 400;

/** The tab whose request in plain words is being read. */
export const interpreting = signal<number | null>(null);
/** The job that waits for the model, by tab. */
const waiting = new Map<number, number>();

/** Stops waiting for the model to read the tab's request. The search stays as it was. */
export function stopSmartSearch(id: number): boolean {
  const job = waiting.get(id);
  const reading = interpreting.peek() === id;
  if (job === undefined && !reading) return false;
  waiting.delete(id);
  if (reading) interpreting.value = null;
  if (job !== undefined) void api.jobCancel(job).catch(() => {});
  return true;
}

export function focusSearch() {
  const input = document.getElementById("search") as HTMLInputElement | null;
  input?.focus();
  input?.select();
}

/** Text that already has terms such as `ext:pdf` or `tag:name` is searched as it is. */
const special = (text: string) => hasFilters(text) || /(^|\s)[a-z]+:/i.test(text);

/**
 * Searches for what `text` describes, such as "big PDFs from last month".
 * Unless `force`, gives up and returns false when the request says nothing
 * besides names, so that it can be searched as it is.
 */
export async function smartSearch(id: number, text: string, force = false): Promise<boolean> {
  const request = text.trim();
  if (!request || special(request)) return false;
  stopSmartSearch(id);
  interpreting.value = id;
  let job: number | undefined;
  try {
    job = await api.agentStart();
    if (interpreting.peek() !== id) return true;
    waiting.set(id, job);
    const found = await api.searchInterpret(job, request, localToday(), force);
    // Stopped, or another request took its place.
    if (waiting.get(id) !== job || found.cancelled) return true;
    if (!found.understood && !force) return false;
    if (found.modelFailed) notify(t("smartFallback"));
    const tab = getTab(id);
    if (!tab) return true;
    if (found.everywhere && tab.path !== THIS_PC) await showSearch(id, THIS_PC, found.query);
    else await search(id, found.query);
  } catch (e) {
    fail(e);
  } finally {
    if (job !== undefined && waiting.get(id) === job) {
      waiting.delete(id);
      if (interpreting.peek() === id) interpreting.value = null;
    }
  }
  return true;
}

/** Must be keyed by tab. */
export function SearchBox({ tab }: { tab: Tab }) {
  const [text, setText] = useState(tab.query);
  const sent = useRef(tab.query);
  const timer = useRef(0);
  const label = t("searchIn", tab.place ? placeName(tab.place) : "");
  const busy = interpreting.value === tab.id;
  const smart = text.trim() !== "" && !special(text);

  useEffect(() => () => clearTimeout(timer.current), [tab.path]);

  // Follows changes that were not made here, such as going back.
  useEffect(() => {
    if (tab.query === sent.current) return;
    clearTimeout(timer.current);
    sent.current = tab.query;
    setText(tab.query);
  }, [tab.path, tab.query]);

  const send = (value: string) => {
    clearTimeout(timer.current);
    sent.current = value.trim();
    void search(tab.id, value);
  };
  /** Reads the text as a request, and otherwise searches for it as it is. */
  const ask = async (value: string, force: boolean) => {
    clearTimeout(timer.current);
    if (!(await smartSearch(tab.id, value, force))) send(value);
  };
  const clear = () => {
    setText("");
    send("");
  };
  return (
    <div class={smart ? "search smart" : "search"} role="search" aria-busy={busy}>
      <input
        id="search"
        type="text"
        aria-label={label}
        placeholder={label}
        title={`${t("searchHelp")} (Ctrl+F)\n${t("smartSearchHelp")} (Ctrl+Enter)`}
        value={text}
        spellcheck={false}
        onInput={(e) => {
          const { value } = e.currentTarget;
          setText(value);
          // What was being read is no longer what is asked.
          stopSmartSearch(tab.id);
          clearTimeout(timer.current);
          timer.current = window.setTimeout(() => send(value), PAUSE);
        }}
        onKeyDown={(e) => {
          // Enter also confirms text that is still being composed.
          if (e.isComposing || (e.key !== "Enter" && e.key !== "Escape")) return;
          e.preventDefault();
          // Stopping keeps the text to change it.
          if (e.key === "Escape" && stopSmartSearch(tab.id)) return;
          if (e.key === "Enter") void ask(e.currentTarget.value, e.ctrlKey);
          else clear();
          document.getElementById("list")?.focus();
        }}
      />
      {busy ? (
        <button class="icon smart" aria-label={t("stopInterpreting")} title={`${t("stopInterpreting")} (Esc)`} onClick={() => stopSmartSearch(tab.id)}>
          <Glyph name="stop" />
        </button>
      ) : smart && (
        <button class="icon smart" aria-label={t("smartSearch")} title={`${t("smartSearch")} (Ctrl+Enter)`} onClick={() => void ask(text, true)}>
          <Glyph name="smart" />
        </button>
      )}
      {text ? (
        <button class="icon" aria-label={t("clearSearch")} title={t("clearSearch")} onClick={clear}>
          <Glyph name="close" />
        </button>
      ) : (
        <span class="hint"><Glyph name="search" /></span>
      )}
    </div>
  );
}

/** The terms of a search as chips that can be removed one by one. */
export function SearchChips({ tab }: { tab: Tab }) {
  const found = terms(tab.query);
  if (!found.some((x) => x.kind !== "name")) return null;
  return (
    <div class="line filter-chips" role="group" aria-label={t("searchFilters")}>
      {found.map((term) => {
        const label = termLabel(term);
        const remove = t("removeFilter", label);
        return (
          <span key={`${term.start}-${term.value}`} class={`filter-chip ${term.kind}`}>
            <span class="text">{label}</span>
            <button class="icon" aria-label={remove} title={remove} onClick={() => void search(tab.id, withoutTerm(tab.query, term))}>
              <Glyph name="close" />
            </button>
          </span>
        );
      })}
    </div>
  );
}
