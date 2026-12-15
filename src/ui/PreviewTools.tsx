import { useEffect, useRef, useState } from "preact/hooks";
import type { RefObject } from "preact";
import { api } from "../api";
import { errorText, locale, t } from "../i18n";
import { asError, fail, getTab, notify, openSettings, settings } from "../store";
import { Glyph } from "./Icon";
import { terms } from "./terms";

export function copyPreview(text: string) {
  void navigator.clipboard.writeText(text).then(() => notify(t("viewCopied")), fail);
}

export function useFind(tab?: number) {
  const initial = tab === undefined ? "" : terms(getTab(tab)?.query ?? "").find(term => term.kind === "content")?.value ?? "";
  const [open, setOpen] = useState(!!initial);
  const [query, change] = useState(initial);
  const [at, jump] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  function search(value: string) {
    change(value);
    jump(0);
  }
  function close() {
    input.current?.closest(".preview-view")?.querySelector<HTMLButtonElement>(".view-find")?.focus();
    search("");
    setOpen(false);
  }
  const label = t("viewFind");
  const button = <button class="icon view-find" title={label + " (Ctrl+F)"} aria-label={label} aria-expanded={open}
    onClick={() => {
      setOpen(true);
      requestAnimationFrame(() => { input.current?.focus(); input.current?.select(); });
    }}><Glyph name="search" /></button>;
  function bar(count: number, busy = false) {
    const step = (n: number) => count && jump((at + count + n) % count);
    return open && <div class="preview-bar view-query">
      <input ref={input} type="text" value={query} aria-label={label} placeholder={label}
        onInput={e => search(e.currentTarget.value)} onKeyDown={e => {
          if (e.isComposing || !["Escape", "Enter"].includes(e.key)) return;
          e.preventDefault();
          e.stopPropagation();
          if (e.key === "Escape") close();
          else step(e.shiftKey ? -1 : 1);
        }} />
      <small role="status">{busy ? "…" : query && (count ? (at + 1) + "/" + count + (count === 2000 ? "+" : "") : "0")}</small>
      <button class="icon" disabled={!count} aria-label={t("viewPrev")} onClick={() => step(-1)}>↑</button>
      <button class="icon" disabled={!count} aria-label={t("viewNext")} onClick={() => step(1)}>↓</button>
      <button class="icon" aria-label={t("close")} onClick={close}>×</button>
    </div>;
  }
  return { query, at, button, bar, jump };
}

// Collect matches across adjacent syntax tokens without changing the rendered HTML.
function ranges(root: HTMLElement, query: string): Range[] {
  const result: Range[] = [];
  const re = new RegExp(query.replace(/[.*+?^$()|[\]\\]/g, "\\$&"), "gi");
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  let text = "";
  const nodes: { node: Node; start: number }[] = [];
  let block: Element | null = null;
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (!node.nodeValue || node.parentElement?.closest("button")) continue;
    const next = node.parentElement?.closest(".l,p,li,td,th,div,pre,h1,h2,h3,h4,h5,h6") ?? null;
    if (next !== block) text += "\n";
    block = next;
    nodes.push({ node, start: text.length });
    text += node.nodeValue;
  }
  let i = 0;
  const locate = (pos: number) => {
    while (i + 1 < nodes.length && nodes[i + 1].start <= pos) i++;
    return nodes[i];
  };
  for (const match of text.matchAll(re)) {
    const range = new Range();
    const start = locate(match.index);
    const end = locate(match.index + match[0].length - 1);
    range.setStart(start.node, match.index - start.start);
    range.setEnd(end.node, match.index + match[0].length - end.start);
    result.push(range);
    if (result.length === 2000) break;
  }
  return result;
}

export function useDocumentFind(root: RefObject<HTMLElement | null>, version: unknown, tab?: number) {
  const find = useFind(tab);
  const [hits, setHits] = useState<Range[]>([]);
  const { query, at, jump } = find;
  useEffect(() => {
    const element = root.current;
    jump(0);
    setHits([]);
    if (!element || !query) return;
    const timer = setTimeout(() => setHits(ranges(element, query)), 100);
    return () => clearTimeout(timer);
  }, [query, version]);
  useEffect(() => {
    const hit = hits[at];
    const host = root.current;
    if (!hit || !host) return;
    const name = host.closest(".quick-look") ? "quick-hit" : "pane-hit";
    hit.startContainer.parentElement?.scrollIntoView({ block: "nearest", inline: "nearest" });
    const rect = hit.getBoundingClientRect();
    const box = host.getBoundingClientRect();
    host.scrollTop += rect.top - box.top - box.height / 2;
    if (rect.right > box.right || rect.left < box.left) host.scrollLeft += rect.left - box.left - 20;
    if (typeof Highlight === "undefined") {
      const selection = window.getSelection();
      selection?.removeAllRanges();
      selection?.addRange(hit);
      return () => { if (selection?.rangeCount && selection.getRangeAt(0) === hit) selection.removeAllRanges(); };
    }
    CSS.highlights.set(name, new Highlight(...hits));
    CSS.highlights.set(name + "-current", new Highlight(hit));
    return () => {
      CSS.highlights.delete(name);
      CSS.highlights.delete(name + "-current");
    };
  }, [hits, at]);
  return { button: find.button, bar: find.bar(hits.length), query };
}

export function AiTools({ text }: { text: string | (() => Promise<string>) }) {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [answer, setAnswer] = useState("");
  const [error, setError] = useState("");
  const [lang, setLang] = useState(locale.value);
  const ai = settings.value?.ai;
  async function ask(translate: boolean) {
    setBusy(true);
    setAnswer("");
    setError("");
    try {
      const source = typeof text === "string" ? text : await text();
      const excerpt = Array.from(source.slice(0, 16001)).slice(0, 8000).join("");
      if (!excerpt.trim()) return setError(t("previewUnavailable"));
      setAnswer(await api.previewAi(excerpt, translate, lang === "ko"));
    } catch (e) {
      setError(errorText(asError(e).code));
    } finally {
      setBusy(false);
    }
  }
  return <>
    <button class="link view-ai" aria-expanded={open} onClick={() => setOpen(!open)}>AI</button>
    {open && <section class="view-ai-panel">
      {ai?.enabled && ai.sendContents ? <>
        <small class="muted">{t("viewAiHint")}</small>
        <div class="view-actions">
          <select value={lang} aria-label={t("viewTranslate")} onChange={e => setLang(e.currentTarget.value === "ko" ? "ko" : "en")}>
            <option value="ko">{t("viewKorean")}</option><option value="en">{t("viewEnglish")}</option>
          </select>
          <button class="standard" disabled={busy} onClick={() => void ask(false)}>{t("viewSummary")}</button>
          <button class="standard" disabled={busy} onClick={() => void ask(true)}>{t("viewTranslate")}</button>
        </div>
        {busy && <span role="status">{t("loading")}</span>}
        {error && <span role="alert">{error}</span>}
        {answer && <><button class="link" onClick={() => copyPreview(answer)}>{t("copy")}</button>
          <div class="view-answer" aria-label={t("viewResult")}>{answer}</div></>}
      </> : <>{t("viewAiOff")} <button class="link" onClick={() => openSettings("ai")}>{t("aiOpenSettings")}</button></>}
    </section>}
  </>;
}
