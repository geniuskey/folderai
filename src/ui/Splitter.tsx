import { useRef } from "preact/hooks";
import { t } from "../i18n";
import { layout, setLayout } from "../layout";
import type { Layout } from "../layout";

const MIN = 80;

/** Drag handle on the right edge of its parent, which must be positioned. */
export function Splitter({ size }: { size: Exclude<keyof Layout, "view" | "chart"> }) {
  const drag = useRef<{ x: number; width: number } | null>(null);
  // CSS may be limiting the saved width, so always start from the real one.
  const width = (el: HTMLElement) => el.parentElement!.getBoundingClientRect().width;
  const resize = (px: number) => setLayout({ [size]: Math.round(Math.max(MIN, Math.min(innerWidth, px))) });
  return (
    <div
      class="splitter"
      role="separator"
      aria-orientation="vertical"
      aria-label={t("resize")}
      aria-valuenow={layout.value[size]}
      aria-valuemin={MIN}
      tabIndex={0}
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        e.preventDefault();
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current = { x: e.clientX, width: width(e.currentTarget) };
      }}
      onPointerMove={(e) => drag.current && resize(drag.current.width + e.clientX - drag.current.x)}
      onLostPointerCapture={() => (drag.current = null)}
      onKeyDown={(e) => {
        if ((e.key !== "ArrowLeft" && e.key !== "ArrowRight") || e.altKey || e.ctrlKey) return;
        e.preventDefault();
        e.stopPropagation();
        resize(width(e.currentTarget) + (e.key === "ArrowLeft" ? -10 : 10));
      }}
    />
  );
}
