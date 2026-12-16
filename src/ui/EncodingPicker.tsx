import { signal } from "@preact/signals";
import type { TextEncoding } from "../api";
import { t } from "../i18n";
import { WINDOWS } from "../os";
import { editorEncodingName, encodingName, PREVIEW_ENCODINGS, UNICODE_ENCODINGS } from "../textEditing";

/**
 * The encoding the user chose to preview a file in, by WHATWG name or
 * `system`, kept while it is edited and followed when it is saved in another.
 */
export const previewEncoding = signal<{ path: string; name: string } | null>(null);

/** What the user chose for this file, if anything. */
export const chosenEncoding = (path: string) => {
  const chosen = previewEncoding.value;
  return chosen?.path === path ? chosen.name : undefined;
};

const isListed = (name: string) => PREVIEW_ENCODINGS.some(([, names]) => (names as readonly string[]).includes(name));

/** Shows what a preview was read as, and reads it again in another encoding. */
export function EncodingPicker({ id, path, detected }: { id?: string; path: string; detected: string }) {
  const chosen = chosenEncoding(path);
  const name = (encoding: string) => (encoding === "system" ? t("previewEncodingSystem") : encodingName(encoding));
  return (
    <select
      id={id} class="preview-encoding" aria-label={t("previewEncoding")} title={t("previewEncodingPick")}
      value={chosen ? detected : ""}
      onChange={(e) => (previewEncoding.value = e.currentTarget.value ? { path, name: e.currentTarget.value } : null)}
    >
      <option value="">{chosen ? t("previewEncodingAuto") : `${name(detected)} · ${t("previewEncodingAuto")}`}</option>
      {WINDOWS && <option value="system">{t("previewEncodingSystem")}</option>}
      {chosen && detected !== "system" && !isListed(detected) && <option value={detected}>{detected}</option>}
      {PREVIEW_ENCODINGS.map(([group, names]) => (
        <optgroup key={group} label={t(`enc_${group}`)}>
          {names.map((n) => <option key={n} value={n}>{name(n)}</option>)}
        </optgroup>
      ))}
    </select>
  );
}

/** An editor's encodings to save in: Unicode first, then the others by script; one not among them is kept, so it shows. */
export function EncodingOptions({ current }: { current: TextEncoding }) {
  const legacy = PREVIEW_ENCODINGS.filter(([group]) => group !== "unicode");
  const listed = UNICODE_ENCODINGS.includes(current) || isListed(current);
  return <>
    {!listed && <option value={current}>{editorEncodingName(current)}</option>}
    <optgroup label={t("enc_unicode")}>
      {UNICODE_ENCODINGS.map((id) => <option key={id} value={id}>{editorEncodingName(id)}</option>)}
    </optgroup>
    {legacy.map(([group, names]) => (
      <optgroup key={group} label={t(`enc_${group}`)}>
        {names.map((name) => <option key={name} value={name}>{editorEncodingName(name)}</option>)}
      </optgroup>
    ))}
  </>;
}
