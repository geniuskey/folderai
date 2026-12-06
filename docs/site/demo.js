import { find, nodes, root } from "./sample.js";

const $ = (id) => document.getElementById(id);
const TAU = Math.PI * 2;
const CENTER = 74;
const RING = 56;
const RINGS = 3;
const still = matchMedia("(prefers-reduced-motion: reduce)");
const size = (gb) => `${gb.toLocaleString("en", { maximumFractionDigits: 1 })} GB`;
const pct = (n) => n.toLocaleString("en", { style: "percent", maximumFractionDigits: 1 });
const ko = document.documentElement.lang === "ko";
const words = ko
  ? { up: "누르면 위로", slice: "조각을 누르세요", share: (p) => `이 보기의 ${p}`, modified: "수정", one: "확인할 파일 하나", ofRoot: (p) => `D:\\Work의 ${p}`, total: "파일 크기 합계", target: "목표" }
  : { up: "Click to go up", slice: "Click a slice", share: (p) => `${p} of this view`, modified: "Modified", one: "One file to check", ofRoot: (p) => `${p} of D:\\Work`, total: "Total file size", target: "Target" };

// Every slice has a fixed place on the full circle. Zooming only changes
// which part of that circle is shown.
(function place(n, x0) {
  n.x0 = x0;
  n.x1 = x0 + n.size / root.size;
  let at = x0;
  for (const c of n.children) {
    place(c, at);
    at = c.x1;
  }
})(root, 0);
root.children.forEach((branch, i) => {
  (function paint(n) {
    n.color = i + 1;
    n.children.forEach(paint);
  })(branch);
});

let focus = root;
let picked = null;
let view = { x0: 0, x1: 1, depth: 0 };
let running = 0;

const svg = $("rings");
const NS = "http://www.w3.org/2000/svg";
const paths = nodes.slice(1).map((n) => {
  const path = document.createElementNS(NS, "path");
  path.setAttribute("class", `slice c${n.color}`);
  path.setAttribute("fill-rule", "evenodd");
  path.addEventListener("click", () => choose(n));
  path.addEventListener("pointermove", () => label(n));
  svg.insertBefore(path, $("hub"));
  return path;
});
svg.addEventListener("pointerleave", () => label(picked ?? focus));

const point = (r, a) => `${(r * Math.sin(a)).toFixed(2)} ${(-r * Math.cos(a)).toFixed(2)}`;
const circle = (r) => `M0 ${-r}A${r} ${r} 0 1 1 0 ${r}A${r} ${r} 0 1 1 0 ${-r}Z`;

function draw() {
  const span = view.x1 - view.x0;
  nodes.slice(1).forEach((n, i) => {
    const a = Math.min(1, Math.max(0, (n.x0 - view.x0) / span));
    const b = Math.min(1, Math.max(0, (n.x1 - view.x0) / span));
    const level = n.depth - view.depth;
    const inner = CENTER + Math.max(0, level - 1) * RING + 2;
    const outer = CENTER + Math.min(RINGS, level) * RING;
    const path = paths[i];
    if (b - a < 0.0005 || outer - inner < 1) {
      path.setAttribute("d", "");
      return;
    }
    if (b - a > 0.9999) {
      path.setAttribute("d", circle(outer) + circle(inner));
    } else {
      // Equal gaps in pixels on both edges, so slices read as separate parts.
      const gap = (r) => Math.min(1.2 / r, (b - a) * TAU * 0.25);
      const [p, q] = [a * TAU, b * TAU];
      const large = b - a > 0.5 ? 1 : 0;
      path.setAttribute("d",
        `M${point(inner, p + gap(inner))}L${point(outer, p + gap(outer))}` +
        `A${outer} ${outer} 0 ${large} 1 ${point(outer, q - gap(outer))}` +
        `L${point(inner, q - gap(inner))}A${inner} ${inner} 0 ${large} 0 ${point(inner, p + gap(inner))}Z`);
    }
    path.style.fillOpacity = String(1 - Math.max(0, level - 1) * 0.2);
  });
}

function label(n) {
  $("hub-name").textContent = n.name.length > 17 ? `${n.name.slice(0, 16)}…` : n.name;
  $("hub-size").textContent = size(n.size);
  $("hub-note").textContent = n === focus ? (focus.parent ? words.up : words.slice) : words.share(pct(n.size / focus.size));
}

function trail(n) {
  return n ? [...trail(n.parent), n] : [];
}

function button(text, run, className) {
  const b = document.createElement("button");
  b.type = "button";
  b.textContent = text;
  if (className) b.className = className;
  b.addEventListener("click", run);
  return b;
}

function render() {
  $("crumbs").replaceChildren(...trail(focus).flatMap((n, i) => {
    const b = button(n.name, () => zoom(n));
    if (n === focus) b.setAttribute("aria-current", "location");
    return i ? ["\u203a", b] : [b];
  }));
  $("rows").replaceChildren(...focus.children.map((n) => {
    const item = document.createElement("li");
    const b = button("", () => choose(n), `row${isLit(n) ? " lit" : ""}`);
    const cell = (className, text) => {
      const span = document.createElement("span");
      span.className = className;
      span.textContent = text;
      return span;
    };
    const bar = cell("bar", "");
    const fill = document.createElement("i");
    fill.style.width = `${(n.size / focus.size) * 100}%`;
    fill.className = `c${n.color}`;
    bar.append(fill);
    b.append(cell(`dot c${n.color}`, ""), cell("name", n.name), bar, cell("pct", pct(n.size / focus.size)), cell("gb", size(n.size)));
    if (n === picked) b.setAttribute("aria-current", "true");
    item.append(b);
    return item;
  }));
  nodes.slice(1).forEach((n, i) => {
    paths[i].classList.toggle("lit", n === picked);
    paths[i].classList.toggle("dim", picked !== null && n !== picked);
  });
  $("hub").classList.toggle("up", focus.parent !== null);
  label(picked ?? focus);
}

/** The picked item, or the visible folder that contains it. */
const isLit = (n) => picked !== null && trail(picked).includes(n);

function zoom(n, keep = null) {
  const hadFocus = $("rows").contains(document.activeElement) || $("crumbs").contains(document.activeElement);
  focus = n;
  picked = keep;
  render();
  if (hadFocus) $("rows").querySelector("button")?.focus({ preventScroll: true });
  const from = { ...view };
  const to = { x0: n.x0, x1: n.x1, depth: n.depth };
  const run = ++running;
  const start = performance.now();
  (function step(now) {
    if (run !== running) return;
    const t = still.matches ? 1 : Math.min(1, Math.max(0, (now - start) / 620));
    const e = 1 - (1 - t) ** 4;
    for (const key of ["x0", "x1", "depth"]) view[key] = from[key] + (to[key] - from[key]) * e;
    draw();
    if (t < 1) requestAnimationFrame(step);
  })(start);
}

/** Folders with contents open. Anything else is selected in both places. */
function choose(n) {
  if (n.children.length) zoom(n);
  else zoom(n.parent, n);
}

$("hub").addEventListener("click", () => focus.parent && zoom(focus.parent));

// The picks and wording are scripted. Sizes and totals come from the sample,
// just as the app computes them instead of the model.
const answers = {
  big: () => ({
    text: ko
      ? ["가장 큰 하위 폴더인 ", root.children[0], ", ", root.children[1], "부터 보세요."]
      : ["Start with ", root.children[0], " and ", root.children[1], ". They are the largest subfolders here."],
    picks: root.children.slice(0, 5).map((n) => [n, ""]),
  }),
  old: () => {
    const old = nodes.filter((n) => !n.folder && n.date < "2023-12-01").sort((a, b) => b.size - a.size).slice(0, 4);
    return {
      text: ko
        ? ["이 큰 파일들은 3년 넘게 바뀌지 않았습니다. ", old[0], " 파일부터 검토하세요."]
        : ["These large files have not changed in over three years. Review ", old[0], " first."],
      picks: old.map((n) => [n, `${words.modified} ${n.date}`]),
    };
  },
  ten: () => ({
    text: ko
      ? ["", find("dataset.zip"), " 파일 하나가 목표보다 커서 빠르게 확인할 수 있습니다."]
      : ["", find("dataset.zip"), " is a single download above your target, so it is quick to review."],
    picks: [[find("dataset.zip"), words.one]],
    target: 10,
  }),
};

function pick(n) {
  zoom(n.parent ?? root, n);
}

function answer(key) {
  for (const b of document.querySelectorAll("[data-ask]")) b.setAttribute("aria-pressed", String(b.dataset.ask === key));
  const { text, picks, target } = answers[key]();
  const prose = document.createElement("p");
  prose.append(...text.map((part) => (typeof part === "string" ? part : button(part.name, () => pick(part), "chip"))));
  const list = document.createElement("ul");
  for (const [n, why] of picks) {
    const item = document.createElement("li");
    const b = button("", () => pick(n));
    const name = document.createElement("span");
    name.textContent = trail(n).slice(1).map((x) => x.name).join("\\");
    const gb = document.createElement("strong");
    gb.textContent = size(n.size);
    const note = document.createElement("small");
    note.textContent = why || words.ofRoot(pct(n.size / root.size));
    b.append(name, gb, note);
    item.append(b);
    list.append(item);
  }
  const total = document.createElement("p");
  total.className = "sum";
  total.textContent = `${words.total}: ${size(picks.reduce((s, [n]) => s + n.size, 0))}${target ? `. ${words.target}: ${size(target)}` : ""}`;
  $("reply").replaceChildren(prose, list, total);
}
for (const b of document.querySelectorAll("[data-ask]")) b.addEventListener("click", () => answer(b.dataset.ask));

render();
draw();
answer("old");
