import { useRef } from "preact/hooks";
import { t } from "../i18n";
import { layout, setLayout } from "../layout";
import type { Widths } from "../layout";

const MIN = 80;

/** Drag handle on the right or left edge of its parent, which must be positioned. */
/** `onFit` runs on a double click, which sizes a column to what it holds. */
/** `value` and `onResize` keep the width elsewhere than in the layout under `size`. */
export function Splitter({ size, left = false, onFit, value, onResize }: {
  size: keyof Widths; left?: boolean; onFit?: () => void; value?: number; onResize?: (width: number) => void;
}) {
  const way = left ? -1 : 1;
  const drag = useRef<{ x: number; width: number } | null>(null);
  // CSS may be limiting the saved width, so always start from the real one.
  const width = (el: HTMLElement) => el.parentElement!.getBoundingClientRect().width;
  const resize = (px: number) => {
    const to = Math.round(Math.max(MIN, Math.min(innerWidth, px)));
    if (onResize) onResize(to);
    else setLayout({ [size]: to });
  };
  return (
    <div
      class={left ? "splitter left" : "splitter"}
      role="separator"
      aria-orientation="vertical"
      aria-label={t("resize")}
      aria-valuenow={value ?? layout.value[size]}
      aria-valuemin={MIN}
      tabIndex={0}
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        e.preventDefault();
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current = { x: e.clientX, width: width(e.currentTarget) };
      }}
      onPointerMove={(e) => drag.current && resize(drag.current.width + way * (e.clientX - drag.current.x))}
      onLostPointerCapture={() => (drag.current = null)}
      onDblClick={onFit}
      onKeyDown={(e) => {
        if ((e.key !== "ArrowLeft" && e.key !== "ArrowRight") || e.altKey || e.ctrlKey) return;
        e.preventDefault();
        e.stopPropagation();
        resize(width(e.currentTarget) + way * (e.key === "ArrowLeft" ? -10 : 10));
      }}
    />
  );
}
