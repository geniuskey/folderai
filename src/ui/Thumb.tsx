import { useEffect, useState } from "preact/hooks";
import type { Row } from "../api";
import { thumbs, thumbSource } from "../thumbs";
import { FileIcon, Overlay, rowIcon } from "./Icon";

/** Windows' thumbnail of a file once it has loaded, and its icon until then or without one. */
export function RowThumb({ row, size }: { row: Row; size: number }) {
  const src = thumbSource(row, Math.round(size * devicePixelRatio));
  const [ready, setReady] = useState<string | null>(() => (src && thumbs.result(src) ? src : null));

  useEffect(() => {
    if (!src || ready === src) return;
    return thumbs.request(src, (ok) => setReady(ok ? src : null));
  }, [src]);

  if (!src || ready !== src) return <FileIcon icon={rowIcon(row)} size={size} />;
  return (
    <span class="file-icon thumb" style={{ width: `${size}px`, height: `${size}px` }}>
      <img src={src} alt="" draggable={false} />
      {!row.folder && <Overlay path={row.path} size={Math.round(size * devicePixelRatio)} />}
    </span>
  );
}
