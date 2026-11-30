import { render } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";

type Row = { id: number; name: string; size: number };
const ROW = 28;
const PAGE = 100;

function List() {
  const [total, setTotal] = useState(0);
  const [top, setTop] = useState(0);
  const [, bump] = useState(0);
  const pages = useRef(new Map<number, Row[] | null>());
  const first = Math.max(0, Math.floor(top / ROW) - 5);
  const last = Math.min(total, first + 40);
  useEffect(() => {
    for (let p = Math.floor(first / PAGE); p <= Math.floor(Math.max(first, last - 1) / PAGE); p++) {
      if (pages.current.has(p)) continue;
      pages.current.set(p, null);
      void invoke<[number, Row[]]>("proto_rows", { offset: p * PAGE, limit: PAGE }).then(([n, rows]) => {
        pages.current.set(p, rows);
        setTotal(n);
        bump((v) => v + 1);
      });
    }
  }, [first, last]);
  const rows = [];
  for (let i = first; i < last; i++) {
    const r = pages.current.get(Math.floor(i / PAGE))?.[i % PAGE];
    rows.push(
      <div class="row" key={i} data-loaded={r ? "1" : "0"} style={{ position: "absolute", top: `${i * ROW}px`, height: `${ROW}px` }}>
        {r ? `${r.name} — ${r.size}` : "…"}
      </div>,
    );
  }
  return (
    <div id="list" style={{ height: "600px", width: "480px", overflow: "auto" }} onScroll={(e) => setTop(e.currentTarget.scrollTop)}>
      <div style={{ height: `${total * ROW}px`, position: "relative" }}>{rows}</div>
    </div>
  );
}

const pt = (r: number, a: number) => `${r * Math.sin(a)} ${-r * Math.cos(a)}`;

function Chart() {
  const [focus, setFocus] = useState(0);
  const arcs = [];
  for (let ring = 0; ring < 5; ring++) {
    const n = 12 * 2 ** ring;
    for (let i = 0; i < n; i++) {
      const a0 = (i / n) * 2 * Math.PI;
      const a1 = ((i + 1) / n) * 2 * Math.PI;
      const r0 = 50 + ring * 45;
      const r1 = r0 + 43;
      arcs.push(
        <path
          key={`${ring}-${i}`}
          class="arc"
          d={`M${pt(r0, a0)}L${pt(r1, a0)}A${r1} ${r1} 0 0 1 ${pt(r1, a1)}L${pt(r0, a1)}A${r0} ${r0} 0 0 0 ${pt(r0, a0)}`}
          fill={`hsl(${(i / n) * 360 + focus * 40} 45% ${45 + ring * 7}%)`}
          onClick={() => setFocus(focus + 1)}
        />,
      );
    }
  }
  return (
    <svg id="chart" data-focus={focus} viewBox="-280 -280 560 560" width="560" height="560">
      {arcs}
    </svg>
  );
}

render(
  <div style={{ display: "flex" }}>
    <List />
    <Chart />
  </div>,
  document.getElementById("app")!,
);
