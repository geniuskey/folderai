import { locale, t } from "./i18n";
import { layout } from "./layout";
import type { Row, SizeCell } from "./api";

const UNITS = ["KB", "MB", "GB", "TB", "PB"];

/** 1024-based, like Windows Explorer. */
export function bytes(n: number): string {
  if (n < 1024) return locale.value === "ko" ? `${n}바이트` : `${n} ${n === 1 ? "byte" : "bytes"}`;
  let v = n / 1024;
  let u = 0;
  while (v >= 1023.95 && u < UNITS.length - 1) {
    v /= 1024;
    u++;
  }
  return `${number(v, v < 100 ? 1 : 0)} ${UNITS[u]}`;
}

export function number(n: number, digits = 0): string {
  return n.toLocaleString(locale.value, { maximumFractionDigits: digits });
}

export function percent(share: number): string {
  if (share > 0 && share < 0.001) return "<0.1%";
  return share.toLocaleString(locale.value, { style: "percent", maximumFractionDigits: 1 });
}

/** Explorer's format: "2026-12-01 오전 9:05" or "12/1/2026 9:05 AM". */
export function dateTime(ms: number | null): string {
  if (ms === null) return "";
  const date = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  const day =
    locale.value === "ko"
      ? `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`
      : date.toLocaleDateString(locale.value);
  return `${day} ${date.toLocaleTimeString(locale.value, { timeStyle: "short" })}`;
}

/** A change in size with its sign, such as "+1.2 GB" or "−300 KB". */
export function signedBytes(n: number): string {
  return `${n > 0 ? "+" : n < 0 ? "−" : "±"}${bytes(Math.abs(n))}`;
}

/** Never shows an unknown size as zero. */
export function sizeCell(s: SizeCell): string {
  switch (s.state) {
    case "known":
      return bytes(s.bytes);
    case "partial":
      return `${bytes(s.bytes)} (${t("partial")})`;
    case "computing":
      return s.bytes > 0 ? `${bytes(s.bytes)} (${t("computing")})` : t("computing");
    default:
      return t(s.state);
  }
}

/** The name to show, and the extension that is hidden from it. */
export function splitName({ name, folder }: Pick<Row, "name" | "folder">): [shown: string, hidden: string] {
  const dot = folder || layout.value.extensions ? -1 : name.lastIndexOf(".");
  return dot > 0 ? [name.slice(0, dot), name.slice(dot)] : [name, ""];
}

export function typeName(row: Pick<Row, "kind" | "folder" | "ext" | "typeName">): string {
  if (row.kind === "link") return t("link");
  if (row.folder) return t("fileFolder");
  return row.typeName ?? (row.ext ? t("fileType", row.ext.toUpperCase()) : t("file"));
}

/** Rounded up, so it never says that nothing is left. */
export function timeLeft(seconds: number): string {
  if (seconds < 60) return t("secondsLeft", Math.max(5, Math.ceil(seconds / 5) * 5));
  if (seconds < 3600) return t("minutesLeft", Math.ceil(seconds / 60));
  return t("hoursLeft", Math.ceil(seconds / 3600));
}
