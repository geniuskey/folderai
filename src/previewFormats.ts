import MarkdownIt from "markdown-it";

export function markdownHtml(text: string, base: string) {
  const md = new MarkdownIt({ html: false, maxNesting: 32 });
  // No navigation, embedded HTML or network fetches. Only sibling image assets
  // reached through the same restricted preview protocol as local HTML pages.
  md.renderer.rules.link_open = () => '<span class="view-link">';
  md.renderer.rules.link_close = () => "</span>";
  md.renderer.rules.image = (tokens, i) => {
    const token = tokens[i];
    const alt = md.utils.escapeHtml(token.content);
    const src = String(token.attrGet("src") ?? "");
    const folder = new URL(".", base).href;
    if (!src || /^[\\/]|^[a-z][a-z0-9+.-]*:/i.test(src)) return alt;
    try {
      const url = new URL(src, base);
      if (url.href.startsWith(folder) && /\.(png|jpg|jpeg|jfif|gif|webp|bmp|ico|avif|svg)$/i.test(url.pathname)) {
        return '<img loading="lazy" alt="' + alt + '" src="' + md.utils.escapeHtml(url.href) + '">';
      }
    } catch { /* Leave malformed links as plain text. */ }
    return alt;
  };
  return md.render(text);
}

/** Parse HTML in an inert template. Never attach mail elements to the live page. */
export function mailText(mail: { text?: string; html?: string }) {
  if (mail.text?.trim() || !mail.html) return mail.text ?? "";
  const template = document.createElement("template");
  template.innerHTML = mail.html;
  const fragment = template.content;
  for (const hidden of fragment.querySelectorAll("script,style,head,title,template,noscript,iframe,object,svg")) hidden.remove();
  for (const block of fragment.querySelectorAll("br,p,div,li,tr,h1,h2,h3,h4,h5,h6")) block.after("\n");
  return (fragment.textContent ?? "").replace(/\n{3,}/g, "\n\n").trim();
}

export function hexDump(data: Uint8Array, offset: number) {
  const lines: string[] = [];
  for (let i = 0; i < data.length; i += 16) {
    const line = [...data.subarray(i, i + 16)];
    const hex = line.map(n => n.toString(16).padStart(2, "0")).join(" ").toUpperCase();
    const ascii = line.map(n => n >= 32 && n < 127 ? String.fromCharCode(n) : ".").join("");
    lines.push((offset + i).toString(16).toUpperCase().padStart(8, "0") + "  " + hex.padEnd(47) + "  " + ascii);
  }
  return lines.join("\n");
}

export function childPath(parent: string, key: string, array: boolean) {
  if (array) return parent + "[" + key + "]";
  return parent + (/^[A-Za-z_$][\w$]*$/.test(key) ? "." + key : "[" + JSON.stringify(key) + "]");
}

export function jsonHits(root: unknown, query: string) {
  const result: { path: string; text: string }[] = [];
  const needle = query.toLowerCase();
  function visit(value: unknown, path: string, key: string, depth: number) {
    if (depth > 128 || result.length >= 2000) return;
    const branch = value !== null && typeof value === "object";
    const text = branch ? (Array.isArray(value) ? "[…]" : "{…}") : typeof value === "bigint" ? String(value) : JSON.stringify(value);
    if (text.toLowerCase().includes(needle) || key.toLowerCase().includes(needle)) result.push({ path, text });
    if (branch) {
      for (const [name, child] of Object.entries(value)) {
        visit(child, childPath(path, name, Array.isArray(value)), name, depth + 1);
        if (result.length >= 2000) break;
      }
    }
  }
  if (query) visit(root, "$", "", 0);
  return result;
}
