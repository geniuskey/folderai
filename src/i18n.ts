import { computed, signal } from "@preact/signals";
import type ko from "./locales/ko";

export const LANGUAGES = ["ko", "en"] as const;
export type Language = (typeof LANGUAGES)[number];
export type Key = keyof typeof ko;
type Messages = Record<Key, string>;

const sources: Record<Language, () => Promise<{ default: Messages }>> = {
  ko: () => import("./locales/ko"),
  en: () => import("./locales/en"),
};

/** Only the language in use is loaded at startup; the palette, which finds commands in any, loads the rest. */
export const messages = signal<Partial<Record<Language, Messages>>>({});
export const locale = signal<Language>("en");
const table = computed(() => messages.value[locale.value]);

export async function loadLanguage(language: Language) {
  if (messages.peek()[language]) return;
  const { default: loaded } = await sources[language]();
  messages.value = { ...messages.peek(), [language]: loaded };
}

export const loadLanguages = () => Promise.all(LANGUAGES.map(loadLanguage));

/** The key itself until the language is loaded. */
export function t(key: Key, ...args: (string | number)[]): string {
  return (table.value?.[key] ?? key).replace(/\{(\d)\}/g, (_, i) => String(args[Number(i)] ?? ""));
}

export function errorText(code: string): string {
  const key = `err_${code}`;
  return t(table.value && key in table.value ? (key as Key) : "err_io");
}
