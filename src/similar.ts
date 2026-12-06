import type { PathKey, Row, SimilarGroup, SimilarPhoto } from "./api";

/** Groups without the photos that are gone since, and only those with two or more left. */
export function present(groups: SimilarGroup[], gone: ReadonlySet<PathKey>): SimilarGroup[] {
  return groups
    .map((g) => {
      const photos = g.photos.filter((p) => !gone.has(p.path));
      return { photos, freed: photos.slice(1).reduce((a, p) => a + p.size, 0) };
    })
    .filter((g) => g.photos.length > 1);
}

/** All but the best of each group. */
export function suggested(groups: SimilarGroup[]): Set<PathKey> {
  return new Set(groups.flatMap((g) => g.photos.slice(1).map((p) => p.path)));
}

/** What would go of the picked photos: never a whole group, whose best picked photo stays. */
export function toRecycle(groups: SimilarGroup[], picked: ReadonlySet<PathKey>): SimilarPhoto[] {
  return groups.flatMap((g) => {
    const on = g.photos.filter((p) => picked.has(p.path));
    return on.length < g.photos.length ? on : on.slice(1);
  });
}

/** A list row for a photo, so that it can have a thumbnail and be shown in Quick Look. */
export function photoRow(photo: SimilarPhoto, index: number): Row {
  const name = photo.path.slice(Math.max(photo.path.lastIndexOf("\\"), photo.path.lastIndexOf("/")) + 1);
  const dot = name.lastIndexOf(".");
  return {
    index, path: photo.path, name, ext: dot > 0 ? name.slice(dot + 1).toLowerCase() : "", kind: "file", folder: false,
    ownIcon: false, typeName: null, size: { state: "known", bytes: photo.size }, modified: photo.modified, created: null,
    mark: null, cloud: null, location: null,
  };
}
