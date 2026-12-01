import { useLayoutEffect, useRef } from "preact/hooks";
import { t } from "../i18n";

type Props = {
  text: string;
  /** Starts with everything selected, not just what is before the extension. */
  whole: boolean;
  /** Gets `null` to keep the old name. Leaving the field keeps the new one. */
  done: (name: string | null, entered?: boolean) => unknown;
};

/** Edits a name in place. */
export function NameEditor({ text, whole, done }: Props) {
  const input = useRef<HTMLInputElement>(null);
  useLayoutEffect(() => {
    const el = input.current!;
    el.focus();
    const dot = whole ? -1 : text.lastIndexOf(".");
    el.setSelectionRange(0, dot > 0 ? dot : text.length);
  }, []);
  return (
    <input
      id="name-input"
      ref={input}
      aria-label={t("rename")}
      defaultValue={text}
      spellcheck={false}
      onBlur={(e) => void done(e.currentTarget.value)}
      onKeyDown={(e) => {
        // Enter also confirms text that is still being composed.
        if (e.isComposing || (e.key !== "Enter" && e.key !== "Escape")) return;
        e.preventDefault();
        e.stopPropagation();
        void done(e.key === "Enter" ? e.currentTarget.value : null, true);
        document.getElementById("list")?.focus();
      }}
    />
  );
}
