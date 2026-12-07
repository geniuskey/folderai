import { LANGUAGES, messages } from "../i18n";
import type { Key } from "../i18n";

export type Found = {
  id: string;
  names: string[];
  /** Only found by letters in a row: scattered ones are in almost any path. */
  path?: string;
  /** Must not be run by accident, so it is never suggested on weak grounds. */
  risky?: boolean;
};

/** The text in every language loaded, so that it can be found in any of them. */
export const inAll = (key: Key, arg?: Key) =>
  LANGUAGES.flatMap((language) => messages.value[language] ?? []).map((m) => m[key].replace("{0}", arg ? m[arg] : ""));

const INITIALS = "ㄱㄲㄴㄷㄸㄹㅁㅂㅃㅅㅆㅇㅈㅉㅊㅋㅌㅍㅎ";
/** Korean keyboards join some consonants typed in a row. */
const JOINED: Record<string, string> = {
  ㄳ: "ㄱㅅ", ㄵ: "ㄴㅈ", ㄶ: "ㄴㅎ", ㄺ: "ㄹㄱ", ㄻ: "ㄹㅁ", ㄼ: "ㄹㅂ", ㄽ: "ㄹㅅ", ㄾ: "ㄹㅌ", ㄿ: "ㄹㅍ", ㅀ: "ㄹㅎ", ㅄ: "ㅂㅅ",
};

const fold = (text: string) => text.normalize("NFC").toLowerCase();

/** A consonant also stands for any syllable that starts with it. */
function same(typed: string | undefined, char: string) {
  if (typed === char) return true;
  const syllable = char.charCodeAt(0) - 0xac00;
  return syllable >= 0 && syllable < 11172 && typed === INITIALS[Math.floor(syllable / 588)];
}

/** Spaces in the text may be left out. */
function startsAt(text: string, word: string, from: number) {
  let at = from;
  for (let i = 0; i < word.length; i++, at++) {
    while (text[at] === " ") at++;
    if (at >= text.length || !same(word[i], text[at])) return false;
  }
  return true;
}

/** From a match at the start (4) to one of scattered letters (1) or none (0). */
function rate(text: string, word: string, scattered: boolean) {
  if (startsAt(text, word, 0)) return 4;
  let best = 0;
  for (let i = 1; i < text.length && best < 3; i++) {
    if (startsAt(text, word, i)) best = /[\p{L}\p{N}]/u.test(text[i - 1]) ? 2 : 3;
  }
  if (best || !scattered) return best;
  let found = 0;
  for (let i = 0; i < text.length; i++) if (same(word[found], text[i])) found++;
  return found === word.length ? 1 : 0;
}

/** Those that match every word, the best first. */
export function find<T extends Found>(query: string, all: T[]): T[] {
  const phrase = fold(query).trim().replace(/\s+/g, " ");
  const words = phrase.replace(/[ㄳ-ㅄ]/g, (c) => JOINED[c] ?? c).split(" ").filter(Boolean);
  const score = ({ names, path, risky }: T) => {
    const inPath = words.map((word) => (path ? rate(fold(path), word, false) : 0));
    // All the words count against one name, so that two names cannot add up.
    const best = Math.max(0, ...names.map(fold).map((text) => {
      const rates = words.map((word, i) => Math.max(rate(text, word, !risky), inPath[i]));
      // Words typed as the name begins outrank the same words found apart.
      return rates.includes(0) ? 0 : rates.reduce((sum, x) => sum + x, text.startsWith(phrase) ? 0.5 : 0);
    }));
    return best && best - (risky ? 0.5 : 0);
  };
  return all.map((entry) => ({ entry, score: score(entry) }))
    .filter((x) => x.score > 0)
    .sort((a, b) => b.score - a.score)
    .map((x) => x.entry);
}

const KEPT = 5;

export const remember = (used: string[], id: string) => [id, ...used.filter((x) => x !== id)].slice(0, KEPT);

/** Puts those used last first. */
export function recentFirst<T extends Found>(used: string[], all: T[]): T[] {
  const recent = used.flatMap((id) => all.filter((x) => x.id === id && !x.risky));
  return [...recent, ...all.filter((x) => !recent.includes(x))];
}

/** Anything else could also be the name of a program. */
export const looksLikePath = (text: string) => /^"?(([a-z]:|~|%[^%]+%)([\\/]|"?$)|\\\\)/i.test(text.trim());
