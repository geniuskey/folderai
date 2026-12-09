import { signal } from "@preact/signals";
import { listen } from "@tauri-apps/api/event";
import { useEffect } from "preact/hooks";
import { api } from "../api";
import type { SpaceAlert } from "../api";
import { bytes } from "../format";
import { t } from "../i18n";
import { activeId, fail, flatpakEdition, getTab, navigate, portable, saveSettings, settings, toggleAnalysis, updateState } from "../store";
import { WINDOWS } from "../os";
import { compareDay } from "./Compare";
import { openDiagnosis } from "./commands";

const spaceAlerts = signal<SpaceAlert[]>([]);

/** Asks once whether to start with Windows, where the index and size records keep up. */
export function StartNotice() {
  const s = settings.value;
  const update = updateState.value;
  const updating = update.state === "installing" || (update.state === "available" && update.notice);
  if (import.meta.env.DEV || !s || portable.value || flatpakEdition.value || s.autostart || s.autostartAsked || updating || spaceAlerts.value.length) return null;
  const answer = (autostart: boolean) => void saveSettings({ ...s, autostart, autostartAsked: true }).catch(fail);
  return (
    <section id="start-notice" class="job" role="status" aria-label={t("autostart")}>
      <strong>{t(WINDOWS ? "autostartAsk" : "autostartAskUnix")}</strong>
      <small>{t("autostartAskHelp")}</small>
      <header style={{ justifyContent: "flex-end" }}>
        <button class="standard" onClick={() => answer(false)}>{t("autostartAskNo")}</button>
        <button id="start-notice-yes" class="primary" onClick={() => answer(true)}>
          {t(WINDOWS ? "autostartAskYes" : "autostartAskYesUnix")}
        </button>
      </header>
    </section>
  );
}

/** Tells that a drive's free space went fast this week, and where it went. */
export function SpaceNotice() {
  useEffect(() => {
    let dropped = false;
    api.spaceAlerts().then((all) => !dropped && (spaceAlerts.value = all), () => {});
    const stop = listen<SpaceAlert[]>("space-alerts", (e) => (spaceAlerts.value = e.payload));
    return () => {
      dropped = true;
      void stop.then((f) => f());
    };
  }, []);
  const alert = spaceAlerts.value[0];
  if (!alert) return null;
  const seen = () => void api.spaceAlertSeen(alert.root).catch(fail);
  const diagnose = () => {
    seen();
    openDiagnosis(alert.root);
  };
  const analyze = async () => {
    seen();
    const id = activeId.peek();
    compareDay.value = alert.since;
    await navigate(id, alert.cause ?? alert.root);
    if (!getTab(id)?.analysis) await toggleAnalysis(id);
  };
  return (
    <section id="space-notice" class="job" role="status">
      <strong>{t("spaceAlertTitle", alert.root, bytes(alert.lost))}</strong>
      {alert.cause && <small>{t("spaceAlertCause", alert.cause)}</small>}
      <small>{t("spaceAlertFree", bytes(alert.free), bytes(alert.total))}</small>
      <header style={{ justifyContent: "flex-end" }}>
        <button class="standard" onClick={seen}>{t("spaceAlertDismiss")}</button>
        <button id="space-notice-diagnose" class="standard" onClick={diagnose}>{t("diagnoseDrive")}</button>
        <button class="primary" onClick={() => void analyze().catch(fail)}>{t("spaceAlertAnalyze")}</button>
      </header>
    </section>
  );
}
