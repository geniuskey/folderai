import MarkdownIt from "markdown-it";
import type { ComponentChildren } from "preact";
import { useMemo } from "preact/hooks";
import temml from "temml";
import "temml/dist/Temml-Local.css";

type Token = ReturnType<InstanceType<typeof MarkdownIt>["parse"]>[number];
/** A piece of what the model wrote: text, or an element with what is in it. */
export type Node = string | {
  tag: "p" | "h" | "ul" | "ol" | "li" | "blockquote" | "table" | "thead" | "tbody" | "tr" | "th" | "td"
    | "strong" | "em" | "s" | "code" | "pre" | "br" | "hr" | "math";
  children: Node[];
  /** Where an ordered list starts. */
  start?: number;
  align?: "left" | "center" | "right";
  /** TeX on lines of its own. */
  display?: boolean;
};
type Element = Exclude<Node, string>;

const md = new MarkdownIt({ html: false, breaks: true, maxNesting: 32 });
// Indented lines and link definitions are far more often plain text here, and
// a line below text is a rule, not a heading.
md.disable(["code", "reference", "lheading"]);

// Names and paths are common in answers, so a backslash stays, as in
// D:\repo\.git, unless it is before a mark that would mean something.
md.inline.ruler.at("escape", (state, silent) => {
  if (state.src[state.pos] !== "\\" || !/[*$|`]/.test(state.src[state.pos + 1] ?? "")) return false;
  if (!silent) state.pending += state.src[state.pos + 1];
  state.pos += 2;
  return true;
});

/** The TeX that starts at a place in a line, and where it ends. */
function texAt(src: string, pos: number, max: number) {
  const open = ["$$", "\\[", "\\(", "$"].find((mark) => src.startsWith(mark, pos));
  if (!open) return null;
  const close = open === "\\[" ? "\\]" : open === "\\(" ? "\\)" : open;
  const from = pos + open.length;
  let end = src.indexOf(close, from);
  // An escaped dollar sign is part of the formula.
  while (open[0] === "$" && end > 0 && src[end - 1] === "\\") end = src.indexOf(close, end + 1);
  if (end < 0 || end + close.length > max) return null;
  const tex = src.slice(from, end);
  if (!tex.trim()) return null;
  // Not prices such as $5 and $10, or names such as $HOME/$USER and ~$a.docx.
  if (open === "$" && (/^\s|\s$/.test(tex) || /[\w~$]/.test(src[pos - 1] ?? "") || /[\w$]/.test(src[end + 1] ?? ""))) return null;
  return { tex: tex.trim(), end: end + close.length, display: open === "$$" || open === "\\[" };
}

md.inline.ruler.before("escape", "math", (state, silent) => {
  const found = texAt(state.src, state.pos, state.posMax);
  if (!found) return false;
  if (!silent) Object.assign(state.push("math", "", 0), { content: found.tex, markup: found.display ? "$$" : "$" });
  state.pos = found.end;
  return true;
});

// Formulas on lines of their own, whose lines may look like lists or rules.
md.block.ruler.before("fence", "math", (state, first, last, silent) => {
  const lineAt = (n: number) => state.src.slice(state.bMarks[n] + state.tShift[n], state.eMarks[n]).trimEnd();
  const open = lineAt(first).slice(0, 2);
  if (open !== "$$" && open !== "\\[") return false;
  const close = open === "$$" ? "$$" : "\\]";
  const lines: string[] = [];
  for (let n = first; n < last; n++) {
    if (n > first && lineAt(n) && state.sCount[n] < state.blkIndent) return false;
    const line = n === first ? lineAt(n).slice(2) : lineAt(n);
    const end = line.indexOf(close);
    if (end < 0) {
      lines.push(line);
      continue;
    }
    lines.push(line.slice(0, end));
    const tex = lines.join("\n").trim();
    if (!tex || line.slice(end + 2).trim()) return false;
    if (silent) return true;
    Object.assign(state.push("math", "", 0), { content: tex, markup: "$$", map: [first, n + 1] });
    state.line = n + 1;
    return true;
  }
  return false;
}, { alt: ["paragraph", "blockquote", "list"] });

const TAGS: Record<string, Element["tag"]> = {
  paragraph: "p", heading: "h", bullet_list: "ul", ordered_list: "ol", list_item: "li", blockquote: "blockquote",
  table: "table", thead: "thead", tbody: "tbody", tr: "tr", th: "th", td: "td", strong: "strong", em: "em", s: "s",
};

/** Whether marks are part of names, such as __init__.py or *.jpg,*.png. */
function isName(mark: string, children: Node[]) {
  const first = children[0];
  return mark[0] === "_" || (mark === "*" && typeof first === "string" && first[0] === ".");
}

function tree(tokens: Token[]): Node[] {
  const root: Node[] = [];
  const open: { token: Token; children: Node[] }[] = [];
  const add = (...nodes: Node[]) => {
    const into = open.at(-1)?.children ?? root;
    for (const node of nodes) {
      if (typeof node === "string" && typeof into.at(-1) === "string") into[into.length - 1] += node;
      else if (node !== "") into.push(node);
    }
  };
  for (const token of tokens) {
    const { type, content } = token;
    if (token.nesting === 1) open.push({ token, children: [] });
    else if (token.nesting === -1) {
      const { token: start, children } = open.pop()!;
      const tag = TAGS[type.replace(/_close$/, "")];
      if (type === "link_close") {
        // Links are not opened from here, so their address shows.
        const url = String(start.attrGet("href") ?? "");
        const same = children.length === 1 && typeof children[0] === "string" && url.endsWith(children[0]);
        add(...children, url && !same ? " (" + url + ")" : "");
      } else if (!tag || start.hidden) add(...children);
      else if (type === "em_close" || type === "strong_close") {
        if (isName(start.markup, children)) add(start.markup, ...children, start.markup);
        else add({ tag, children });
      } else {
        const node: Element = { tag, children };
        const align = /text-align:(left|center|right)/.exec(String(start.attrGet("style") ?? ""))?.[1];
        if (align) node.align = align as Element["align"];
        if (tag === "ol") node.start = Number(start.attrGet("start") ?? 1);
        add(node);
      }
    } else if (type === "inline") add(...tree(token.children ?? []));
    else if (type === "softbreak" || type === "hardbreak") add({ tag: "br", children: [] });
    else if (type === "hr") add({ tag: "hr", children: [] });
    else if (type === "code_inline") add({ tag: "code", children: [content] });
    else if (type === "math") add({ tag: "math", children: [content], display: token.markup === "$$" });
    else if (type === "fence") {
      const math = token.info.trim() === "math" && content.trim();
      add(math ? { tag: "math", children: [math], display: true } : { tag: "pre", children: [content.replace(/\n$/, "")] });
    } else add(content);
  }
  return root;
}

/** Markdown with tables and TeX, as models write it. Tags in it are plain text. */
export function parse(source: string): Node[] {
  let fenced = false;
  const lines = source.replaceAll("\r", "").split("\n").map((line) => {
    if (/^\s*```/.test(line)) fenced = !fenced;
    return fenced ? line : line.replace(/^(\s*)•(?=\s)/, "$1-");
  });
  return tree(md.parse(lines.join("\n"), {}));
}

/** MathML for TeX, or null if it is not valid. */
export function mathml(tex: string, display: boolean): string | null {
  try {
    // Without trust, TeX cannot make links, load pictures or set attributes.
    return temml.renderToString(tex, { displayMode: display, throwOnError: true, trust: false });
  } catch {
    return null;
  }
}

function Tex({ tex, display }: { tex: string; display: boolean }) {
  const html = useMemo(() => mathml(tex, display), [tex, display]);
  if (html === null) return <code>{tex}</code>;
  // Made by Temml, which escapes the text in it.
  return <span class={display ? "math display" : "math"} dangerouslySetInnerHTML={{ __html: html }} />;
}

const HOLDS = new Set<Element["tag"]>(["p", "h", "ul", "ol", "li", "blockquote", "table", "thead", "tbody", "tr", "th", "td", "pre"]);

/** Elements for the nodes, with the tail at the end of the last text. */
function show(nodes: Node[], tail?: ComponentChildren): ComponentChildren {
  const last = nodes.at(-1);
  const inside = typeof last === "object" && HOLDS.has(last.tag);
  return (
    <>
      {nodes.map((node, i) => {
        if (typeof node === "string") return node;
        const { tag: Tag, children, align, start } = node;
        const inner = () => show(children, inside && node === last ? tail : undefined);
        switch (Tag) {
          case "br": case "hr": return <Tag key={i} />;
          case "math": return <Tex key={i} tex={String(children[0])} display={!!node.display} />;
          case "h": return <p key={i}><strong>{inner()}</strong></p>;
          case "pre": return <pre key={i}><code>{inner()}</code></pre>;
          case "table": return <div key={i} class="table" tabIndex={0}><table>{inner()}</table></div>;
          case "ol": return <ol key={i} start={start}>{inner()}</ol>;
          case "th": case "td": return <Tag key={i} style={align && { textAlign: align }}>{inner()}</Tag>;
          default: return <Tag key={i}>{inner()}</Tag>;
        }
      })}
      {!inside && tail}
    </>
  );
}

/** What the model wrote, as elements. Nothing in it is ever taken as HTML. */
export function Markdown({ text, children }: { text: string; children?: ComponentChildren }) {
  const nodes = useMemo(() => parse(text), [text]);
  return <div class="answer">{show(nodes, children)}</div>;
}
