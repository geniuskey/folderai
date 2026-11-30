import { locale, t } from "./i18n";
import type { Kind, SizeCell } from "./api";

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

export function dateTime(ms: number | null): string {
  if (ms === null) return "";
  return new Date(ms).toLocaleString(locale.value, { dateStyle: "short", timeStyle: "short" });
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

export function typeName(kind: Kind, folder: boolean, ext: string): string {
  if (kind === "link") return t("link");
  if (folder) return t("folder");
  return ext ? t("fileType", ext.toUpperCase()) : t("file");
}
