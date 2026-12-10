import { useState } from "preact/hooks";
import { t } from "../i18n";
import { saveItem } from "../savedItems";
import { fail, notify } from "../store";

export function SaveItem({ item }: { item: Parameters<typeof saveItem>[0] }) {
  const [open, setOpen] = useState(false);
  const [name, setName] = useState(item.name);
  const label = t(item.kind === "search" ? "saveSearch" : item.kind === "workspace" ? "saveWorkspace" : "saveRecipe");
  return <span class="save-item">
    <button type="button" class="standard" title={label} aria-label={label} aria-expanded={open}
      onClick={() => setOpen(!open)}>{item.kind === "search" ? "☆" : label}</button>
    {open && <form onSubmit={e => {
      e.preventDefault();
      if (!name.trim()) return;
      try {
        saveItem({ ...item, name: name.trim() });
        setOpen(false);
        notify(name.trim() + " ✓");
      } catch (error) { fail(error); }
    }}>
      <input autoFocus aria-label={t("savedName")} value={name} onFocus={e => e.currentTarget.select()}
        onInput={e => setName(e.currentTarget.value)} onKeyDown={e => {
          if (e.key === "Escape") { e.stopPropagation(); setOpen(false); }
        }} />
      <button class="standard" disabled={!name.trim()}>{t("saveNamed")}</button>
    </form>}
  </span>;
}
