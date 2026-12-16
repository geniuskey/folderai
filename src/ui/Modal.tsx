import type { ComponentChildren } from "preact";
import { useLayoutEffect, useRef } from "preact/hooks";

/** Native modal: keeps focus inside, and Escape always means cancel. */
export function Modal(props: {
  title: string; class?: string; onCancel: () => void; children: ComponentChildren; actions: ComponentChildren;
}) {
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
      class={props.class}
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
