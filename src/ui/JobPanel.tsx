import { bytes, number, timeLeft } from "../format";
import { t } from "../i18n";
import { job, stopJob } from "../store";

/** Progress of the running file operation. The app stays usable meanwhile. */
export function JobPanel() {
  const now = job.value;
  if (!now) return null;
  const { kind, status, speed, stopping } = now;
  const { done, items, copied, bytes: total, current } = status;
  // A comparison does not know how many items there are until it has read them.
  const reading = kind === "compare" && !total;
  const counting = (kind === "copy" && total === null) || reading;
  const share = total ? Math.min(1, copied / total) : items ? done / items : 0;
  const title = t(`job_${kind}`, number(items));
  const details = total
    ? [
        t("jobBytes", bytes(Math.min(copied, total)), bytes(total)),
        speed ? t("perSecond", bytes(speed)) : "",
        speed ? timeLeft(Math.max(0, total - copied) / speed) : "",
      ]
    : [reading ? t("jobCompared", number(done)) : counting ? t("jobCounting") : t("jobItems", number(done), number(items))];
  return (
    <section id="job" class="job" aria-label={title}>
      <header>
        <strong>{title}</strong>
        <button id="stop-job" class="standard" disabled={stopping} onClick={stopJob}>{t("cancel")}</button>
      </header>
      <div
        class={counting ? "meter counting" : "meter"}
        role="progressbar"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={counting ? undefined : Math.floor(share * 100)}
      >
        <i style={{ width: `${share * 100}%` }} />
      </div>
      <span class="text" title={current}>{current}</span>
      <small>{stopping ? t("jobStopping") : details.filter(Boolean).join(" · ")}</small>
    </section>
  );
}
