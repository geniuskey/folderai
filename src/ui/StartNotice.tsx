import { t } from "../i18n";
import { fail, portable, saveSettings, settings, updateState } from "../store";

/** Asks once whether to start with Windows, where the index and size records keep up. */
export function StartNotice() {
  const s = settings.value;
  const update = updateState.value;
  const updating = update.state === "installing" || (update.state === "available" && update.notice);
  if (import.meta.env.DEV || !s || portable.value || s.autostart || s.autostartAsked || updating) return null;
  const answer = (autostart: boolean) => void saveSettings({ ...s, autostart, autostartAsked: true }).catch(fail);
  return (
    <section id="start-notice" class="job" role="status" aria-label={t("autostart")}>
      <strong>{t("autostartAsk")}</strong>
      <small>{t("autostartAskHelp")}</small>
      <header style={{ justifyContent: "flex-end" }}>
        <button class="standard" onClick={() => answer(false)}>{t("autostartAskNo")}</button>
        <button id="start-notice-yes" class="primary" onClick={() => answer(true)}>{t("autostartAskYes")}</button>
      </header>
    </section>
  );
}
