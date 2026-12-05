/** What the text preview colors a file as. `lang` is a highlight.js name or alias. */
export type Guess = { lang: string | null; auto: boolean };

export type Code = { html: string; lines: number; language: string | null; languageId: string | null };

/** Detecting a language reads the whole text with every grammar, so only short ones. */
export const AUTO_LIMIT = 64 * 1024;

export const AUTO_LANGUAGES = [
  "bash", "cpp", "csharp", "css", "diff", "dockerfile", "dos", "go", "ini", "java", "javascript", "json", "makefile",
  "php", "powershell", "python", "ruby", "rust", "sql", "typescript", "xml", "yaml",
];

const BY_EXT: Record<string, string> = {
  ps1: "powershell", psm1: "powershell", psd1: "powershell", bat: "dos", cmd: "dos",
  vue: "xml", svelte: "xml", xaml: "xml", svg: "xml", csproj: "xml", vbproj: "xml", fsproj: "xml", vcxproj: "xml",
  htm: "html", xhtml: "xml",
  props: "xml", targets: "xml", resx: "xml", config: "xml", manifest: "xml", plist: "xml", nuspec: "xml", xsd: "xml",
  xsl: "xml", xslt: "xml", wsdl: "xml", rss: "xml", atom: "xml", kml: "xml",
  tsx: "typescript", mts: "typescript", cts: "typescript", jsx: "javascript", mjs: "javascript", cjs: "javascript",
  jsonc: "json", json5: "json", webmanifest: "json", har: "json", ipynb: "json",
  toml: "ini", cfg: "ini", conf: "ini", inf: "ini", reg: "ini", editorconfig: "ini", url: "ini", desktop: "ini",
  gitattributes: "ini", gitconfig: "ini", gitignore: "gitignore", dockerignore: "gitignore",
  gradle: "gradle", cmake: "cmake", mk: "makefile", mak: "makefile", log: "log", env: "bash",
  h: "cpp", hh: "cpp", hpp: "cpp", hxx: "cpp", inl: "cpp", ino: "cpp", cu: "cpp",
  vbs: "vbscript", bas: "vbnet", frm: "vbnet", pyw: "python", pyi: "python", properties: "properties",
  tex: "latex", sty: "latex", bib: "latex", sv: "verilog", svh: "verilog",
};

const BY_NAME: Record<string, string> = {
  dockerfile: "dockerfile", containerfile: "dockerfile", makefile: "makefile", gnumakefile: "makefile",
  "cmakelists.txt": "cmake", ".gitignore": "gitignore", ".dockerignore": "gitignore", ".npmignore": "gitignore",
  ".prettierignore": "gitignore", ".eslintignore": "gitignore", ".gitattributes": "ini", ".gitconfig": "ini",
  ".gitmodules": "ini", ".editorconfig": "ini", ".npmrc": "ini", ".env": "bash", ".bashrc": "bash",
  ".bash_profile": "bash", ".zshrc": "bash", ".profile": "bash", pkgbuild: "bash", gemfile: "ruby", rakefile: "ruby",
  vagrantfile: "ruby", podfile: "ruby", jenkinsfile: "groovy", "go.mod": "go", "cargo.lock": "ini",
};

const PLAIN = new Set(["txt", "text", "csv", "tsv", "nfo", "srt", "vtt", "sub", "rst"]);

const SHEBANG: [RegExp, string][] = [
  [/python/, "python"], [/node|deno|bun/, "javascript"], [/perl/, "perl"], [/ruby/, "ruby"], [/php/, "php"],
  [/pwsh|powershell/, "powershell"], [/\b(ba|z|k|da)?sh\b/, "bash"],
];

export function guessLanguage(name: string, ext: string, text: string): Guess {
  const lower = name.toLowerCase();
  const named = BY_NAME[lower] ?? (lower.startsWith("dockerfile") ? "dockerfile" : lower.startsWith(".env.") ? "bash" : null);
  if (named) return { lang: named, auto: false };
  if (text.startsWith("#!")) {
    const line = text.slice(0, text.indexOf("\n") >>> 0);
    const found = SHEBANG.find(([re]) => re.test(line));
    if (found) return { lang: found[1], auto: false };
  }
  if (BY_EXT[ext]) return { lang: BY_EXT[ext], auto: false };
  if (PLAIN.has(ext)) return { lang: null, auto: false };
  return { lang: ext || null, auto: true };
}

const ENTITIES: Record<string, string> = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#x27;" };

export const escapeHtml = (text: string) => text.replace(/[&<>"']/g, (c) => ENTITIES[c]);

export const normalize = (text: string) => text.replace(/\r\n?/g, "\n");

/** These formats share a grammar but have distinct preview colors. */
export function previewLanguage(code: Code, filename: string, ext: string): string | undefined {
  if (code.languageId === "xml" && (ext === "htm" || ext === "html")) return "html";
  if (code.languageId === "ini" && (ext === "toml" || filename.toLowerCase() === "cargo.lock")) return "toml";
  return code.languageId ?? undefined;
}

/**
 * One `div` per line, for numbering them. A span that goes on over a line
 * break, such as a block comment, is closed and opened again around it.
 */
export function toLines(html: string): { html: string; lines: number } {
  const out: string[] = [];
  const open: string[] = [];
  let line = "";
  for (const part of html.split(/(<span[^>]*>|<\/span>|\n)/)) {
    if (part === "\n") {
      out.push(line + "</span>".repeat(open.length));
      line = open.join("");
    } else {
      if (part.startsWith("<span")) open.push(part);
      else if (part === "</span>") open.pop();
      line += part;
    }
  }
  out.push(line + "</span>".repeat(open.length));
  return { html: out.map((l) => `<div class="l">${l}</div>`).join(""), lines: out.length };
}

export const plainCode = (text: string): Code => ({
  ...toLines(escapeHtml(normalize(text))), language: null, languageId: null,
});
