import type { ComponentChildren } from "preact";

/** A part of a line: plain, bold or code. */
export type Span = { text: string; bold?: boolean; code?: boolean };
export type Block =
  | { type: "text"; spans: Span[] }
  | { type: "heading"; spans: Span[] }
  | { type: "list"; ordered: boolean; items: Span[][] }
  | { type: "code"; text: string };

/** `**bold**` and `` `code` ``. Marks without their other half stay as they are. */
export function spans(line: string): Span[] {
  const found: Span[] = [];
  const add = (span: Span) => {
    const last = found.at(-1);
    if (last && !last.bold && !last.code && !span.bold && !span.code) last.text += span.text;
    else if (span.text) found.push(span);
  };
  let rest = line;
  while (rest) {
    const at = rest.search(/`|\*\*/);
    if (at < 0) {
      add({ text: rest });
      break;
    }
    const mark = rest[at] === "`" ? "`" : "**";
    const end = rest.indexOf(mark, at + mark.length);
    if (end <= at + mark.length) {
      add({ text: rest.slice(0, at + mark.length) });
      rest = rest.slice(at + mark.length);
      continue;
    }
    add({ text: rest.slice(0, at) });
    const text = rest.slice(at + mark.length, end);
    found.push(mark === "`" ? { text, code: true } : { text, bold: true });
    rest = rest.slice(end + mark.length);
  }
  return found;
}

/**
 * The little of Markdown that models use in short answers: paragraphs,
 * lists, headings, bold, code and fenced code. Anything else is plain text.
 * A fence that is still open, as in text that is being written, runs to the end.
 */
export function blocks(source: string): Block[] {
  const found: Block[] = [];
  let code: string[] | null = null;
  for (const raw of source.replaceAll("\r", "").split("\n")) {
    const line = raw.trimEnd();
    if (line.trimStart().startsWith("```")) {
      if (code) found.push({ type: "code", text: code.join("\n") });
      code = code ? null : [];
      continue;
    }
    if (code) {
      code.push(raw);
      continue;
    }
    const last = found.at(-1);
    const item = /^\s*(?:([-*•])|(\d+)[.)])\s+(.*)$/.exec(line);
    const heading = /^#{1,6}\s+(.*)$/.exec(line);
    if (!line.trim()) {
      // A blank line ends a paragraph, but a list may go on after it.
      if (last?.type === "text") found.push({ type: "text", spans: [] });
    } else if (item) {
      const ordered = item[2] !== undefined;
      const open = last?.type === "text" && !last.spans.length ? found.at(-2) : last;
      if (open?.type === "list" && open.ordered === ordered) {
        if (open !== last) found.pop();
        open.items.push(spans(item[3]));
      } else found.push({ type: "list", ordered, items: [spans(item[3])] });
    } else if (heading) {
      found.push({ type: "heading", spans: spans(heading[1].replace(/\s+#+$/, "")) });
    } else if (last?.type === "text" && last.spans.length) {
      last.spans.push({ text: "\n" }, ...spans(line.trim()));
    } else {
      if (last?.type === "text") found.pop();
      found.push({ type: "text", spans: spans(line.trim()) });
    }
  }
  if (code) found.push({ type: "code", text: code.join("\n") });
  return found.filter((b) => b.type !== "text" || b.spans.length);
}

function Spans({ spans }: { spans: Span[] }) {
  return (
    <>
      {spans.map(({ text, bold, code }, i) =>
        code ? <code key={i}>{text}</code> : bold ? <strong key={i}>{text}</strong> : text === "\n" ? <br key={i} /> : text)}
    </>
  );
}

/** What the model wrote, as elements. Nothing in it is ever taken as HTML. */
export function Markdown({ text, children }: { text: string; children?: ComponentChildren }) {
  const all = blocks(text);
  return (
    <div class="answer">
      {all.map((block, i) => {
        const tail = i === all.length - 1 ? children : null;
        if (block.type === "code") return <pre key={i}><code>{block.text}</code>{tail}</pre>;
        if (block.type === "heading") return <p key={i}><strong><Spans spans={block.spans} /></strong>{tail}</p>;
        if (block.type === "text") return <p key={i}><Spans spans={block.spans} />{tail}</p>;
        const items = block.items.map((item, n) => (
          <li key={n}><Spans spans={item} />{n === block.items.length - 1 && tail}</li>
        ));
        return block.ordered ? <ol key={i}>{items}</ol> : <ul key={i}>{items}</ul>;
      })}
      {!all.length && children}
    </div>
  );
}
