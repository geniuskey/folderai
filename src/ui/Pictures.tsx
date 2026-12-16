import { useState } from "preact/hooks";
import type { ComparedFile } from "../api";
import { t } from "../i18n";
import { previewSource } from "../preview";

export function Pictures({ rows }: { rows: ComparedFile[] }) {
  const [overlap, toggle] = useState(false);
  const [blend, setBlend] = useState(false);
  const [zoom, scale] = useState(100);
  const [split, slide] = useState(50);
  const [broken, fail] = useState(false);
  return <>
    <div class="view-actions">
      <button class="standard" onClick={() => { setBlend(false); toggle(!overlap); }}>{t(overlap ? "viewSide" : "viewOverlap")}</button>
      <button class="standard" aria-pressed={blend} onClick={() => { toggle(true); setBlend(!blend); }}>{t("compareBlend")}</button>
      <input class="grow" type="range" aria-label={t("viewZoom")} min="100" max="500" step="10" value={zoom}
        onInput={e => scale(e.currentTarget.valueAsNumber)} />{zoom}%
    </div>
    <div class="view-pair-names">{rows.map(row => <span key={row.path} title={row.path} class="text">{row.name}</span>)}</div>
    {broken && <p role="alert">{t("previewUnavailable")}</p>}
    {!overlap ? <div class="view-twins">{rows.map(row =>
      <div key={row.path} tabIndex={0} onScroll={e => {
        const box = e.currentTarget;
        const other = (box.nextElementSibling ?? box.previousElementSibling) as HTMLElement;
        other.scrollTo(box.scrollLeft, box.scrollTop);
      }}>
        <img alt={row.name} src={previewSource("image", row.path, String(row.modified))}
          style={{ width: zoom + "%", height: zoom + "%" }} onError={() => fail(true)} />
      </div>)}</div> :
    <div class={blend ? "view-pair blend" : "view-pair"} tabIndex={0}>
      <div style={{ width: zoom + "%", height: zoom + "%" }}>
        {rows.map((row, i) => <div key={row.path} style={{
          width: "100%", left: 0,
          clipPath: i && !blend ? "inset(0 0 0 " + split + "%)" : "",
        }}><img alt={row.name} src={previewSource("image", row.path, String(row.modified))} onError={() => fail(true)} /></div>)}
        {!blend && <i style={{ left: split + "%" }} />}
      </div>
    </div>}
    {overlap && !blend && <input type="range" aria-label={t("viewDivider")} value={split} min="0" max="100"
      onInput={e => slide(e.currentTarget.valueAsNumber)} />}
  </>;
}
