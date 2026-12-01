import { useEffect, useRef, useState } from "preact/hooks";
import { t } from "../i18n";
import { placeName, search } from "../store";
import type { Tab } from "../store";
import { Glyph } from "./Icon";

/** Searching starts this long after the last key. */
const PAUSE = 400;

export function focusSearch() {
  const input = document.getElementById("search") as HTMLInputElement | null;
  input?.focus();
  input?.select();
}

/** Must be keyed by tab. */
export function SearchBox({ tab }: { tab: Tab }) {
  const [text, setText] = useState(tab.query);
  const sent = useRef(tab.query);
  const timer = useRef(0);
  const label = t("searchIn", tab.place ? placeName(tab.place) : "");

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
  const clear = () => {
    setText("");
    send("");
  };
  return (
    <div class="search" role="search">
      <input
        id="search"
        type="text"
        aria-label={label}
        placeholder={label}
        title={`${t("searchHelp")} (Ctrl+F)`}
        value={text}
        spellcheck={false}
        onInput={(e) => {
          const { value } = e.currentTarget;
          setText(value);
          clearTimeout(timer.current);
          timer.current = window.setTimeout(() => send(value), PAUSE);
        }}
        onKeyDown={(e) => {
          // Enter also confirms text that is still being composed.
          if (e.isComposing || (e.key !== "Enter" && e.key !== "Escape")) return;
          e.preventDefault();
          if (e.key === "Enter") send(e.currentTarget.value);
          else clear();
          document.getElementById("list")?.focus();
        }}
      />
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
