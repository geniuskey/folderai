import hljs from "highlight.js";
import type { LanguageFn } from "highlight.js";
import { AUTO_LANGUAGES, AUTO_LIMIT, normalize, plainCode, toLines, widest } from "./highlight";
import type { Code, Guess } from "./highlight";

const log: LanguageFn = () => ({
  name: "Log",
  contains: [
    { scope: "meta", begin: /\b\d{4}[-/.]\d{2}[-/.]\d{2}(?:[T ]\d{1,2}:\d{2}(?::\d{2})?(?:[.,]\d+)?(?:Z|[+-]\d{2}:?\d{2})?)?/ },
    { scope: "meta", begin: /\b\d{1,2}:\d{2}:\d{2}(?:[.,]\d+)?\b/ },
    { scope: "log-error", begin: /\b(?:FATAL|CRITICAL|CRIT|SEVERE|ERROR|ERR|FAIL(?:ED|URE)?|EXCEPTION|Exception)\b/ },
    { scope: "log-warn", begin: /\b(?:WARNING|WARN)\b/ },
    { scope: "log-info", begin: /\b(?:INFO|NOTICE)\b/ },
    { scope: "comment", begin: /\b(?:DEBUG|TRACE|VERBOSE)\b/ },
    hljs.QUOTE_STRING_MODE,
    { scope: "number", begin: /\b0x[0-9a-fA-F]+\b|\b\d+(?:\.\d+)?\b/ },
  ],
});

const gitignore: LanguageFn = () => ({
  name: "Ignore",
  contains: [
    hljs.HASH_COMMENT_MODE,
    { scope: "keyword", begin: /^!/ },
    { scope: "built_in", begin: /\*\*?|\?/ },
  ],
});

hljs.registerLanguage("log", log);
hljs.registerLanguage("gitignore", gitignore);

const languageIds = new Map(hljs.listLanguages().map((id) => [hljs.getLanguage(id), id]));

function colored(value: string, lang: string, source: string): Code {
  const grammar = hljs.getLanguage(lang);
  return { ...toLines(value), cols: widest(source), language: grammar?.name ?? lang, languageId: languageIds.get(grammar) ?? lang };
}

function highlight(text: string, { lang, auto }: Guess): Code {
  const source = normalize(text);
  const known = lang ? hljs.getLanguage(lang) : undefined;
  if (known && lang !== "plaintext") {
    const { value } = hljs.highlight(source, { language: lang!, ignoreIllegals: true });
    return colored(value, lang!, source);
  }
  if (auto && source.length <= AUTO_LIMIT) {
    const found = hljs.highlightAuto(source, AUTO_LANGUAGES);
    if (found.language && found.relevance >= 10) {
      return colored(found.value, found.language, source);
    }
  }
  return plainCode(text);
}

self.onmessage = (e: MessageEvent<{ text: string; guess: Guess }>) => {
  self.postMessage(highlight(e.data.text, e.data.guess));
};
