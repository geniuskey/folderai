import { useState } from "preact/hooks";
import { bytes, signedBytes } from "../format";
import { locale, t } from "../i18n";
import { nearestPoint, sparkPaths, sparkPoints } from "../spark";
import type { SparkPoint } from "../spark";

const [W, H, PAD] = [56, 18, 3];
let sparks = 0;

/** "12월 3일 (수)" or "Wed, Dec 3", for a day as `2026-12-03`. */
function dayLabel(day: string): string {
  const [y, m, d] = day.split("-").map(Number);
  if (!y || !m || !d) return day;
  return new Date(Date.UTC(y, m - 1, d)).toLocaleDateString(locale.value, {
    month: "short", day: "numeric", weekday: "short", timeZone: "UTC",
  });
}

/** `i` is the place of the size pointed at, which stays when the points are worked out again. */
type Hover = { i: number; left: number; top: number; bottom: number };

/** A month of daily sizes of a folder. Pointing at it tells the size on each day that was recorded. */
export function Spark({ sizes, days }: { sizes: (number | null)[]; days: string[] }) {
  const [id] = useState(() => `spark-${++sparks}`);
  const [hover, setHover] = useState<Hover | null>(null);
  const points = sparkPoints(sizes, days, W, H);
  if (!points.length) return <span class="spark" />;
  const { line, area, gaps } = sparkPaths(points, H);
  const last = points[points.length - 1];
  const move = (e: PointerEvent) => {
    const box = (e.currentTarget as SVGSVGElement).getBoundingClientRect();
    const scale = box.width / (W + 2 * PAD);
    const point = nearestPoint(points, (e.clientX - box.left) / scale - PAD);
    setHover({ i: point.i, left: box.left + (point.x + PAD) * scale, top: box.top, bottom: box.bottom });
  };
  const at = hover ? points.findIndex((p) => p.i === hover.i) : -1;
  const shown: SparkPoint | undefined = points[at];
  const before = at > 0 ? points[at - 1] : undefined;
  const change = shown && before ? shown.size - before.size : null;
  const below = !!hover && hover.top < 90;
  return (
    <>
      <svg
        class="spark" width={W + 2 * PAD} height={H + 2 * PAD} viewBox={`${-PAD} ${-PAD} ${W + 2 * PAD} ${H + 2 * PAD}`}
        role="img" aria-label={`${t("monthTrend")}: ${bytes(points[0].size)} → ${bytes(last.size)}`}
        onPointerMove={move} onPointerLeave={() => setHover(null)}
      >
        <defs>
          <linearGradient id={id} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0" stop-color="currentColor" stop-opacity="0.3" />
            <stop offset="1" stop-color="currentColor" stop-opacity="0" />
          </linearGradient>
        </defs>
        <line class="base" x1={0} y1={H + 0.5} x2={W} y2={H + 0.5} />
        <path class="area" d={area} fill={`url(#${id})`} />
        {gaps && <path class="gap" d={gaps} />}
        <path class="line" d={line} />
        {shown ? (
          <>
            <line class="guide" x1={shown.x} y1={-PAD} x2={shown.x} y2={H + PAD} />
            <circle class="dot" cx={shown.x} cy={shown.y} r={2.75} />
          </>
        ) : (
          <circle class="end" cx={last.x} cy={last.y} r={1.75} />
        )}
      </svg>
      {hover && shown && (
        <div
          class={`tip spark-tip${below ? " below" : ""}`} role="tooltip"
          style={{
            left: `${Math.min(Math.max(hover.left, 70), innerWidth - 70)}px`,
            top: `${below ? hover.bottom : hover.top}px`,
          }}
        >
          <span class="day">{dayLabel(shown.day)}</span>
          <strong class="size">{bytes(shown.size)}</strong>
          {change === null ? (
            <small>{t("sparkFirst")}</small>
          ) : change === 0 ? (
            <small>{t("sparkSame")}</small>
          ) : (
            <small class={change > 0 ? "up" : change < 0 ? "down" : ""}>{t("sparkSince", signedBytes(change))}</small>
          )}
        </div>
      )}
    </>
  );
}
