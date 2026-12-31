import { signal } from "@preact/signals";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { useLayoutEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import { t } from "../i18n";
import { activeId, fail, getTab, notify, placeName, search, serverOf, settings, showSearch, tabs, THIS_PC } from "../store";
import type { Tab } from "../store";
import { DrivesArt, Glyph } from "./Icon";
import { SearchFilters } from "./SearchFilters";
import { editableTerms, hasFilters, localToday, looksInside, termLabel, withoutTerm } from "./terms";

/** Searching starts this long after the last key. */
const PAUSE = 400;

/** Each tab can interpret a request independently. */
export const interpreting = signal<ReadonlySet<number>>(new Set());
const waiting = new Map<number, { job?: number }>();

function finishRequest(id: number) {
  waiting.delete(id);
  interpreting.value = new Set(waiting.keys());
}

export function stopSmartSearch(id: number): boolean {
  const pending = waiting.get(id);
  if (!pending) return false;
  finishRequest(id);
  if (pending.job !== undefined) void api.jobCancel(pending.job).catch(() => {});
  return true;
}

/** The key that brings the app up from anywhere lands in the search box. */
export async function followSummons() {
  await getCurrentWebviewWindow().listen("summon", focusSearch);
}

export function focusSearch() {
  const input = document.getElementById("search") as HTMLInputElement | null;
  input?.focus();
  input?.select();
}

export async function searchAllDrives(id: number, text?: string) {
  const tab = getTab(id);
  if (!tab) return;
  stopSmartSearch(id);
  const query = text?.trim() ?? (tab.path === THIS_PC ? "" : tab.query);
  const opening = tab.path === THIS_PC ? (text === undefined ? undefined : search(id, query)) : showSearch(id, THIS_PC, query);
  focusSearch();
  await opening;
  if (activeId.peek() === id) focusSearch();
}

const SUGGESTED = "folderai.fullTextSuggested";

/** Says once, at the first search for what is in files, that they can be read ahead. */
function suggestFullText(text: string) {
  if (!looksInside(text) || settings.peek()?.fullText !== false || localStorage.getItem(SUGGESTED)) return;
  localStorage.setItem(SUGGESTED, "1");
  notify(t("fullTextSuggest"));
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
  const origin = getTab(id);
  if (!origin) return true;
  const pending: { job?: number } = {};
  waiting.set(id, pending);
  interpreting.value = new Set(waiting.keys());
  const current = () => waiting.get(id) === pending;
  const unsubscribe = tabs.subscribe(list => {
    const tab = list.find(tab => tab.id === id);
    if (current() && (!tab || tab.path !== origin.path || tab.query !== origin.query)) stopSmartSearch(id);
  });
  try {
    const job = await api.agentStart();
    if (!current()) {
      void api.jobCancel(job).catch(() => {});
      return true;
    }
    pending.job = job;
    const found = await api.searchInterpret(job, request, localToday(), force);
    if (!current() || found.cancelled) return true;
    unsubscribe();
    if (!found.understood && !force) return false;
    if (found.modelFailed) notify(t("smartFallback"));
    const tab = getTab(id);
    if (!tab) return true;
    if (found.everywhere && tab.path !== THIS_PC) await showSearch(id, THIS_PC, found.query);
    else await search(id, found.query);
  } catch (e) {
    if (current()) fail(e);
  } finally {
    unsubscribe();
    if (current()) finishRequest(id);
  }
  return true;
}

/** Must be keyed by tab. */
export function SearchBox({ tab }: { tab: Tab }) {
  const query = serverOf(tab) === null ? tab.query : "";
  const [text, setText] = useState(query);
  const [filters, setFilters] = useState(false);
  const sent = useRef(query);
  const timer = useRef(0);
  const everywhere = tab.path === THIS_PC;
  const label = everywhere ? t("allDrivesSearch") : t("searchIn", tab.place ? placeName(tab.place) : "");
  const busy = interpreting.value.has(tab.id);
  const smart = text.trim() !== "" && !special(text);

  useLayoutEffect(() => {
    setFilters(false);
    sent.current = query;
    setText(query);
    return () => clearTimeout(timer.current);
  }, [tab.path]);

  // Follows changes that were not made here, such as going back.
  useLayoutEffect(() => {
    if (query === sent.current) return;
    clearTimeout(timer.current);
    sent.current = query;
    setText(query);
  }, [tab.path, tab.query]);

  const send = (value: string) => {
    clearTimeout(timer.current);
    sent.current = value.trim();
    void search(tab.id, value);
    suggestFullText(value);
  };
  const input = (value: string, composing: boolean) => {
    setText(value);
    stopSmartSearch(tab.id);
    clearTimeout(timer.current);
    if (!composing) timer.current = window.setTimeout(() => send(value), PAUSE);
  };
  const editFilters = () => {
    clearTimeout(timer.current);
    stopSmartSearch(tab.id);
    setFilters(true);
  };
  const dismissFilters = () => {
    setFilters(false);
    // Opening the picker paused a pending keystroke search. Resume that
    // search on dismissal without submitting anything from the draft.
    if (text.trim() !== sent.current) input(text, false);
  };
  /** Reads the text as a request, and otherwise searches for it as it is. */
  const ask = async (value: string, force: boolean) => {
    clearTimeout(timer.current);
    if (!(await smartSearch(tab.id, value, force))) send(value);
  };
  const clear = () => {
    stopSmartSearch(tab.id);
    setText("");
    send("");
  };
  const all = () => {
    clearTimeout(timer.current);
    void searchAllDrives(tab.id, text).catch(fail);
  };
  return (
    <>
    <div class={smart ? "search smart" : "search"} role="search" aria-busy={busy}>
      <input
        id="search"
        type="text"
        aria-label={label}
        placeholder={label}
        title={`${t("searchHelp")} (Ctrl+F)\n${t("smartSearchHelp")} (Ctrl+Enter)`}
        value={text}
        spellcheck={false}
        onCompositionStart={() => clearTimeout(timer.current)}
        onCompositionEnd={(e) => input(e.currentTarget.value, false)}
        onInput={(e) => input(e.currentTarget.value, e.isComposing)}
        onKeyDown={(e) => {
          if (!e.isComposing && e.altKey && e.key === "ArrowDown") {
            e.preventDefault();
            e.stopPropagation();
            editFilters();
            return;
          }
          if (!e.isComposing && (e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === "f") {
            e.preventDefault();
            e.stopPropagation();
            all();
            return;
          }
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
    <button id="edit-filters" class="icon" type="button" aria-label={t("searchFilters")}
      title={`${t("searchFilters")} (Alt+↓)`} aria-haspopup="dialog" aria-expanded={filters} onClick={editFilters}>
      <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d="M1.5 3h13L9.3 8.7v4l-2.6 1.4V8.7Z" />
      </svg>
    </button>
    {filters && <SearchFilters text={text} scope={label} close={dismissFilters} apply={(value) => {
      setFilters(false);
      setText(value);
      send(value);
      requestAnimationFrame(() => document.getElementById("list")?.focus());
    }} />}
    <button class={everywhere ? "all-drives on" : "all-drives"} type="button"
      aria-pressed={everywhere} aria-label={t("allDrives")} title={`${t("allDrivesSearch")} (Ctrl+Shift+F)`} onClick={all}>
      <DrivesArt />
    </button>
    </>
  );
}

/** The terms of a search as chips that can be removed one by one. */
export function SearchChips({ tab }: { tab: Tab }) {
  const found = editableTerms(tab.query);
  if (!found.some((x) => x.kind !== "name")) return null;
  return (
    <div class="line filter-chips" role="group" aria-label={t("searchFilters")}>
      {found.map((term) => {
        const label = termLabel(term);
        const remove = t("removeFilter", label);
        return (
          <span key={`${term.start}-${term.value}`} class={`filter-chip ${term.kind}`}>
            <span class="text" title={label}>{label}</span>
            <button class="icon" aria-label={remove} title={remove} onClick={() => void search(tab.id, withoutTerm(tab.query, term))}>
              <Glyph name="close" />
            </button>
          </span>
        );
      })}
    </div>
  );
}
