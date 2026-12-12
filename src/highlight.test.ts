import hljs from "highlight.js";
import { describe, expect, it, vi } from "vitest";
import { AUTO_LANGUAGES, escapeHtml, guessLanguage, plainCode, previewLanguage, toLines, widest } from "./highlight";
import type { Code, Guess } from "./highlight";

const lang = (name: string, text = "") => {
  const dot = name.lastIndexOf(".");
  return guessLanguage(name, dot > 0 ? name.slice(dot + 1).toLowerCase() : "", text).lang;
};

describe("highlighting", () => {
  it("knows languages by extension, file name and shebang", () => {
    expect(lang("a.ps1")).toBe("powershell");
    expect(lang("run.CMD")).toBe("dos");
    expect(lang("App.tsx")).toBe("typescript");
    expect(lang("App.vue")).toBe("xml");
    expect(lang("Cargo.toml")).toBe("ini");
    expect(lang("main.rs")).toBe("rs");
    expect(lang("Dockerfile")).toBe("dockerfile");
    expect(lang("Dockerfile.dev")).toBe("dockerfile");
    expect(lang("CMakeLists.txt")).toBe("cmake");
    expect(lang(".gitignore")).toBe("gitignore");
    expect(lang(".env.local")).toBe("bash");
    expect(lang("deploy", "#!/usr/bin/env python3\nprint(1)")).toBe("python");
    expect(lang("notes.txt")).toBeNull();
    expect(guessLanguage("notes.txt", "txt", "").auto).toBe(false);
    expect(guessLanguage("LICENSE", "", "").auto).toBe(true);
  });

  it("maps only to languages that exist", () => {
    const names = ["a.ps1", "a.bat", "a.vue", "a.tsx", "a.toml", "a.gradle", "a.cmake", "a.vbs", "a.bas", "a.tex", "a.sv",
      "a.properties", "a.h", "Makefile", "Jenkinsfile", "Gemfile", "go.mod", "a.rs", "a.py", "a.cs", "a.yml", "a.md"];
    for (const name of names) expect(hljs.getLanguage(lang(name)!), name).toBeDefined();
    for (const name of AUTO_LANGUAGES) expect(hljs.getLanguage(name), name).toBeDefined();
  });

  it("numbers lines, keeping spans that go over a line break", () => {
    const { value } = hljs.highlight("a = 1 /* x\ny */\n", { language: "javascript" });
    const { html, lines } = toLines(value);
    expect(lines).toBe(3);
    const divs = html.match(/<div class="l">.*?<\/div>/g)!;
    expect(divs).toHaveLength(3);
    for (const d of divs) expect(d.match(/<span/g)?.length ?? 0).toBe(d.match(/<\/span>/g)?.length ?? 0);
    expect(divs[1]).toContain('<span class="hljs-comment">y */</span>');
  });

  it("puts lines in blocks that carry on the numbering", () => {
    const { html, lines } = toLines(Array.from({ length: 450 }, (_, i) => i).join("\n"));
    expect(lines).toBe(450);
    expect(html.match(/<div class="c"/g)).toHaveLength(3);
    expect(html).toContain('<div class="c" style="--n:50"><div class="l" style="counter-reset:line 400">400</div>');
    expect(widest("ab\n\tcd")).toBe(6);
  });

  it("escapes plain text", () => {
    expect(escapeHtml(`<a href="x">&'`)).toBe("&lt;a href=&quot;x&quot;&gt;&amp;&#x27;");
    expect(plainCode("a\r\n<b>")).toEqual({
      html: '<div class="c" style="--n:2"><div class="l">a</div><div class="l">&lt;b&gt;</div></div>', lines: 2, cols: 3,
      language: null, languageId: null,
    });
  });

  it("routes aliases and shared grammars to their preview palettes", async () => {
    const worker = {
      onmessage: null as ((message: { data: { text: string; guess: Guess } }) => void) | null,
      postMessage: vi.fn<(code: Code) => void>(),
    };
    vi.stubGlobal("self", worker);
    try {
      await import("./highlight.worker");
      const preview = (name: string, ext: string, text: string) => {
        worker.onmessage!({ data: { text, guess: guessLanguage(name, ext, text) } });
        return previewLanguage(worker.postMessage.mock.lastCall![0], name, ext);
      };
      expect(preview("main.rs", "rs", "fn main() {}")).toBe("rust");
      expect(preview("main.js", "js", "const n = 1;")).toBe("javascript");
      expect(preview("settings.yml", "yml", "enabled: true")).toBe("yaml");
      expect(preview("index.htm", "htm", '<a href="/">Home</a>')).toBe("html");
      expect(preview("settings.xml", "xml", '<setting name="home"/>')).toBe("xml");
      expect(preview("Cargo.lock", "lock", "[[package]]")).toBe("toml");
      expect(preview("settings.ini", "ini", "[General]")).toBe("ini");
      expect(preview("notes.txt", "txt", "simple content")).toBeUndefined();
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
