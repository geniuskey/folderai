import type { ComponentChildren } from "preact";
import type { Status } from "../api";
import { bytes } from "../format";
import { errorText, t } from "../i18n";
import { MAC, WINDOWS } from "../os";
import {
  appVersion, checkUpdate, copyUpdateDiagnosis, diagnosingUpdate, dismissUpdate, flatpakEdition, installUpdate, portable,
  storeEdition, updateInBrowser, updateState,
} from "../store";

function DiagnoseButton() {
  const busy = diagnosingUpdate.value;
  return (
    <button id="diagnose-update" class="standard" disabled={busy} onClick={() => void copyUpdateDiagnosis()}>
      {busy ? t("updateDiagnosing") : t("updateDiagnose")}
    </button>
  );
}

function Downloading({ status }: { status: Status | null }) {
  const total = status?.bytes ?? 0;
  const copied = Math.min(status?.copied ?? 0, total);
  return (
    <>
      <div
        class={total ? "meter" : "meter counting"} role="progressbar" aria-valuemin={0} aria-valuemax={100}
        aria-valuenow={total ? Math.floor((copied / total) * 100) : undefined}
      >
        <i style={{ width: total ? `${(copied / total) * 100}%` : "0" }} />
      </div>
      <small>{total ? t("jobBytes", bytes(copied), bytes(total)) : t("loading")}</small>
    </>
  );
}

/** A release found at startup, and its download. */
export function UpdateNotice() {
  const now = updateState.value;
  if (storeEdition.value || flatpakEdition.value) return null;
  if (now.state === "installing") {
    return (
      <section id="update-notice" class="job" aria-label={t("updates")}>
        <strong>{t("updateDownloading", now.update.version)}</strong>
        <Downloading status={now.status} />
      </section>
    );
  }
  if (now.state === "failed" && now.update) {
    return (
      <section id="update-notice" class="job" role="alert" aria-label={t("updates")}>
        <strong>{t("updateFailedNotice", now.update.version)}</strong>
        <small>{now.error.detail || errorText(now.error.code)}</small>
        <small class="muted">{t("updateProxyHelp")}</small>
        <header style={{ justifyContent: "flex-end" }}>
          <button class="standard" onClick={dismissUpdate}>{t("close")}</button>
          <DiagnoseButton />
          <button class="primary" onClick={updateInBrowser}>{t("updateInBrowser")}</button>
        </header>
      </section>
    );
  }
  if (now.state !== "available" || !now.notice) return null;
  return (
    <section id="update-notice" class="job" role="status" aria-label={t("updates")}>
      <strong>{t("updateAvailable", now.update.version)}</strong>
      <header style={{ justifyContent: "flex-end" }}>
        <button class="standard" onClick={dismissUpdate}>{t("updateLater")}</button>
        {now.update.url ? (
          <button id="notice-install-update" class="primary" onClick={() => void installUpdate()}>
            {t("updateInstall")}
          </button>
        ) : (
          <button id="notice-open-update" class="primary" onClick={updateInBrowser}>{t("updateInBrowser")}</button>
        )}
      </header>
    </section>
  );
}

/** The update part of the general settings. */
export function UpdateSection({ children }: { children: ComponentChildren }) {
  const now = updateState.value;
  if (import.meta.env.DEV) return <p>{t("currentVersion", appVersion.value)} · FolderAI Dev</p>;
  if (portable.value) return <p>{t("currentVersion", appVersion.value)} · {t("portableUpdate")}</p>;
  if (storeEdition.value) return <p>{t("currentVersion", appVersion.value)} · {t("storeUpdate")}</p>;
  if (flatpakEdition.value) return <p>{t("currentVersion", appVersion.value)} · {t("flatpakUpdate")}</p>;
  const message = {
    idle: "",
    checking: t("updateChecking"),
    current: t("updateCurrent"),
    available: now.state === "available" ? t("updateAvailable", now.update.version) : "",
    installing: now.state === "installing" ? t("updateDownloading", now.update.version) : "",
    failed: now.state === "failed" ? `${errorText(now.error.code)} ${now.error.detail}` : "",
  }[now.state];
  return (
    <>
      <span>{t("currentVersion", appVersion.value)}</span>
      {children}
      <div class="inline">
        <button
          id="check-update" class="standard" disabled={now.state === "checking" || now.state === "installing"}
          onClick={() => void checkUpdate()}
        >
          {t("checkUpdate")}
        </button>
        {now.state === "available" && now.update.url && (
          <button id="install-update" class="primary" onClick={() => void installUpdate()}>{t("updateInstall")}</button>
        )}
        {(now.state === "available" || now.state === "failed") && (
          <button class="standard" onClick={updateInBrowser}>{t("updateInBrowser")}</button>
        )}
        {now.state === "failed" && <DiagnoseButton />}
      </div>
      {message && <p id="update-message" role="status">{message}</p>}
      {now.state === "failed" && <small class="muted">{t("updateProxyHelp")}</small>}
      {now.state === "installing" && <Downloading status={now.status} />}
      {now.state === "available" && now.update.notes && (
        <details>
          <summary>{t("updateNotes")}</summary>
          <small style={{ whiteSpace: "pre-wrap" }}>{now.update.notes}</small>
        </details>
      )}
      <small class="muted">{t(WINDOWS || MAC ? "updateHelp" : "updatePageHelp")}</small>
    </>
  );
}
