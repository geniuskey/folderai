import { listen } from "@tauri-apps/api/event";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { number } from "../format";
import { t } from "../i18n";
import { isTagChange } from "../mcp";
import type { McpChange } from "../mcp";
import type { Tab } from "../store";
import { fail } from "../store";
import {
  loadTags, MAX_MEMO, memoPrompt, newTag, renameTag, saveMemo, showTag, TAG_HEX, tagColor, tagList, tagMenuItems, refreshTags, tagOf,
  tagPrompt,
} from "../tags";
import { Glyph } from "./Icon";
import { openAt } from "./Menu";

export function TagDot({ color }: { color: string }) {
  return <span class="tag-dot" style={{ background: color }} aria-hidden="true" />;
}

/** Colored dots after a name, as Explorer and Finder show them. */
export function TagDots({ names }: { names?: string[] }) {
  if (!names?.length) return null;
  return (
    <span class="tag-dots" title={names.join(", ")}>
      {names.slice(0, 3).map((name) => <TagDot key={name} color={TAG_HEX[tagColor(name)]} />)}
    </span>
  );
}

export function TagNames({ names }: { names?: string[] }) {
  return (
    <>
      {names?.map((name) => (
        <span key={name} class="tag-name"><TagDot color={TAG_HEX[tagColor(name)]} />{name}</span>
      ))}
    </>
  );
}

/** The tags in the navigation pane. Each opens a list of its items. */
export function TagsSection({ tab }: { tab: Tab }) {
  useEffect(() => {
    loadTags().catch(() => {});
    const stop = listen<McpChange>("mcp-changed", ({ payload }) => {
      if (isTagChange(payload.tool)) void refreshTags().catch(() => {});
    });
    return () => void stop.then((unlisten) => unlisten());
  }, []);
  const shown = tagOf(tab.query);
  const tags = tagList.value;
  if (!tags.length) return null;
  return (
    <>
      <hr />
      <ul id="tags" aria-label={t("tags")}>
        {tags.map((tag) => {
          const on = shown !== null && shown.toLowerCase() === tag.name.toLowerCase();
          return (
            <li key={tag.name}>
              <div
                class={on ? "entry on" : "entry"}
                onContextMenu={(e) => {
                  e.preventDefault();
                  const target = e.currentTarget.querySelector<HTMLElement>(".place") ?? undefined;
                  openAt(e.clientX, e.clientY, tagMenuItems(tab.id, tag), undefined, target);
                }}
              >
                <button
                  class="place" aria-current={on ? "page" : undefined}
                  title={`${tag.name} (${number(tag.count)})`} onClick={() => void showTag(tab.id, tag.name).catch(fail)}
                >
                  <span class="tag-icon"><TagDot color={TAG_HEX[tag.color]} /></span>
                  <span class="text">{tag.name}</span>
                  <span class="tag-count">{number(tag.count)}</span>
                </button>
              </div>
            </li>
          );
        })}
      </ul>
    </>
  );
}

/** Names a new tag for the items it was opened for, or renames one. */
export function TagPrompt() {
  const open = tagPrompt.value;
  const ref = useRef<HTMLDialogElement>(null);
  const [name, setName] = useState("");

  useLayoutEffect(() => {
    const el = ref.current;
    if (!open || !el) return;
    setName(open.rename ?? "");
    el.showModal();
    return () => {
      el.close();
      document.getElementById("list")?.focus();
    };
  }, [open]);

  if (!open) return null;
  const close = () => (tagPrompt.value = null);
  const save = () => {
    const text = name.trim();
    if (!text) return;
    close();
    void (open.rename !== undefined ? renameTag(open.rename, text) : newTag(text, open.paths));
  };
  return (
    <dialog
      ref={ref}
      aria-labelledby="tag-title"
      onKeyDown={(e) => e.stopPropagation()}
      onCancel={(e) => {
        e.preventDefault();
        close();
      }}
    >
      <h2 id="tag-title"><Glyph name="tag" /> {t(open.rename !== undefined ? "renameTag" : "newTag")}</h2>
      <form
        id="tag-form"
        class="body form"
        onSubmit={(e) => {
          e.preventDefault();
          save();
        }}
      >
        <input
          type="text" aria-label={t("tagName")} placeholder={t("tagName")} maxLength={40} value={name} autofocus
          spellcheck={false} onInput={(e) => setName(e.currentTarget.value)}
        />
      </form>
      <div class="actions">
        <button class="standard" type="button" onClick={close}>{t("cancel")}</button>
        <button class="primary" type="submit" form="tag-form" disabled={!name.trim()}>{t("ok")}</button>
      </div>
    </dialog>
  );
}

/** Marks an item that has a memo. The memo shows on hover. */
export function MemoMark({ memo }: { memo?: string }) {
  if (!memo) return null;
  return <span class="memo-mark" title={memo} aria-label={t("memo")}><Glyph name="memo" /></span>;
}

/** Writes the memo of one item. Saving it blank takes it away. */
export function MemoPrompt() {
  const open = memoPrompt.value;
  const ref = useRef<HTMLDialogElement>(null);
  const [text, setText] = useState("");

  useLayoutEffect(() => {
    const el = ref.current;
    if (!open || !el) return;
    setText(open.text);
    el.showModal();
    return () => {
      el.close();
      document.getElementById("list")?.focus();
    };
  }, [open]);

  if (!open) return null;
  const close = () => (memoPrompt.value = null);
  const save = () => {
    close();
    if (text.trim() !== open.text.trim()) void saveMemo(open.path, text);
  };
  return (
    <dialog
      ref={ref}
      aria-labelledby="memo-title"
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
          e.preventDefault();
          save();
        }
      }}
      onCancel={(e) => {
        e.preventDefault();
        close();
      }}
    >
      <h2 id="memo-title"><Glyph name="memo" /> {t("memo")}</h2>
      <form
        id="memo-form"
        class="body form"
        onSubmit={(e) => {
          e.preventDefault();
          save();
        }}
      >
        <textarea
          class="memo-text" aria-label={t("memo")} placeholder={t("memoPlaceholder")} maxLength={MAX_MEMO} rows={6} value={text}
          autofocus onInput={(e) => setText(e.currentTarget.value)}
        />
      </form>
      <div class="actions">
        {open.text && (
          <button class="standard" type="button" onClick={() => (close(), void saveMemo(open.path, ""))}>{t("memoDelete")}</button>
        )}
        <button class="standard" type="button" onClick={close}>{t("cancel")}</button>
        <button class="primary" type="submit" form="memo-form" title="Ctrl+Enter">{t("save")}</button>
      </div>
    </dialog>
  );
}
