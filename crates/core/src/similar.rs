//! Photos below an analyzed folder that look alike: bursts, retakes and
//! edited or resized copies, with the best of each group suggested to keep.
//!
//! No AI is involved. Each photo is shrunk to a small grayscale picture,
//! from Windows' thumbnail so that HEIC and RAW work as in Explorer, and
//! from that come a difference hash, which barely changes when a photo is
//! resized, recompressed or slightly moved, and a few measures of quality.
//! Photos whose hashes differ in a few bits and that were taken minutes apart
//! are grouped, and so are nearly equal ones taken at any time.
//!
//! What is measured is kept on this computer with the file's name, size and
//! time, as picture descriptions are, so a second search is quick. Contents
//! that are only in the cloud are never read, and a cancelled search groups
//! the photos measured until then.

use crate::dupes::par_map;
use crate::icon::Pixels;
use crate::progress::Progress;
use crate::scan::{Kind, NodeId, Scan};
use crate::thumbs::Lru;
use crate::{hint, image_info, lock, paths, platform, vision, PathKey, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The longest side of what is measured. Windows' thumbnails are made from
/// the full picture at this size, and blur still shows.
const SIZE: u32 = 256;
/// Comparing every pair takes a moment beyond this.
const MAX_PHOTOS: usize = 50_000;
const MAX_GROUPS: usize = 2000;
/// Larger files are hardly photos, and Windows would take long over them.
const MAX_FILE: u64 = 512 << 20;

/// How alike photos must be to be grouped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Strictness {
    Strict,
    #[default]
    Normal,
    Loose,
}

impl Strictness {
    /// Bits that may differ between photos taken within `window` seconds,
    /// and between photos taken at any time.
    fn limits(self) -> (u32, u32, i64) {
        match self {
            Strictness::Strict => (5, 2, 60),
            Strictness::Normal => (9, 4, 5 * 60),
            Strictness::Loose => (13, 6, 30 * 60),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Photo {
    pub id: NodeId,
    pub path: PathKey,
    pub size: u64,
    pub modified: Option<i64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// 0 to 100, compared with the others in the group only.
    pub score: u8,
    /// Much less sharp than the sharpest in the group.
    pub blurry: bool,
    pub dark: bool,
    pub bright: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    /// Best first: the one to keep.
    pub photos: Vec<Photo>,
    /// What keeping only the best would free.
    pub freed: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Similar {
    pub scan: u64,
    pub focus: NodeId,
    /// Most to free first.
    pub groups: Vec<Group>,
    pub freed: u64,
    /// Photos looked at.
    pub photos: u64,
    /// Photos that could not be read, had changed or are only in the cloud.
    pub unread: u64,
    pub truncated: bool,
    /// Cancelled: the groups are of the photos measured until then.
    pub stopped: bool,
    /// Photos that were not measured because of that.
    pub skipped: u64,
}

/// What is measured of a photo, and kept.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Facts {
    hash: u64,
    /// Variance of the Laplacian: edges are sharp where it is high.
    sharp: f32,
    /// Mean brightness, 0 to 255.
    light: f32,
    /// Share of pixels that are pure black or white.
    clipped: f32,
    pixels: Option<(u32, u32)>,
    /// Seconds on the local clock.
    taken: i64,
}

struct Found {
    id: NodeId,
    path: PathBuf,
    size: u64,
    modified: Option<i64>,
}

pub fn find(scan: &Scan, focus: NodeId, strictness: Strictness, progress: &Progress) -> Result<Similar> {
    let mut found = Vec::new();
    scan.walk(focus, &mut |e| {
        let ext = e.path.extension().and_then(|x| x.to_str()).unwrap_or("");
        if e.kind == Kind::File && e.size > 0 && e.size <= MAX_FILE && is_photo(ext) {
            found.push(Found { id: e.id, path: e.path.clone(), size: e.size, modified: e.modified });
        }
        true
    })?;
    let mut out = Similar { scan: scan.id, focus, truncated: found.len() > MAX_PHOTOS, ..Similar::default() };
    found.sort_by_key(|f| std::cmp::Reverse(f.modified));
    found.truncate(MAX_PHOTOS);
    out.photos = found.len() as u64;
    progress.start(found.len());
    let measured = par_map(&found, progress, |f| {
        progress.working_on(&f.path);
        let r = measure(&f.path, f.size, f.modified.unwrap_or(0));
        progress.item_done();
        r
    });
    out.stopped = progress.is_cancelled();
    let mut read = Vec::new();
    for (f, m) in found.into_iter().zip(measured) {
        match m {
            Some(Some(facts)) => read.push((f, facts)),
            Some(None) => out.unread += 1,
            None => out.skipped += 1,
        }
    }
    let facts: Vec<Facts> = read.iter().map(|(_, f)| *f).collect();
    out.groups = group(&facts, strictness)
        .into_iter()
        .map(|members| {
            let ranked = rank(&members.iter().map(|&i| (facts[i], read[i].0.size)).collect::<Vec<_>>());
            let photos: Vec<Photo> = ranked
                .into_iter()
                .map(|(at, score, blurry)| {
                    let (f, facts) = &read[members[at]];
                    Photo {
                        id: f.id,
                        path: PathKey(f.path.clone()),
                        size: f.size,
                        modified: f.modified,
                        width: facts.pixels.map(|p| p.0),
                        height: facts.pixels.map(|p| p.1),
                        score,
                        blurry,
                        dark: facts.light < 50.0,
                        bright: facts.light > 210.0,
                    }
                })
                .collect();
            Group { freed: photos[1..].iter().map(|p| p.size).sum(), photos }
        })
        .collect();
    out.groups.sort_by(|a, b| b.freed.cmp(&a.freed).then_with(|| a.photos[0].path.0.cmp(&b.photos[0].path.0)));
    out.truncated |= out.groups.len() > MAX_GROUPS;
    out.groups.truncate(MAX_GROUPS);
    out.freed = out.groups.iter().map(|g| g.freed).sum();
    Ok(out)
}

/// Pictures that cameras and phones take. Videos and animations are not.
fn is_photo(ext: &str) -> bool {
    vision::is_picture(ext) && !vision::is_video(ext) && !ext.eq_ignore_ascii_case("gif")
}

/// `None` if the file can't be read, has changed or is only in the cloud.
fn measure(path: &Path, size: u64, modified: i64) -> Option<Facts> {
    let meta = fs::symlink_metadata(paths::io(path)).ok()?;
    if !meta.is_file() || !platform::is_present(&meta) || meta.len() != size {
        return None;
    }
    let name = path.file_name()?.to_string_lossy().into_owned();
    let key = Key { name, modified, len: size };
    if let Some(facts) = lock(&KEPT).get_or_insert_with(Kept::new).get(&key) {
        return Some(facts);
    }
    let gray = Gray::of(&vision::pixels(path, SIZE)?)?;
    let pixels = image_info::read(path).ok().flatten().map(|i| (i.width, i.height));
    let facts = gray.facts(pixels, hint::taken_at(path, modified));
    lock(&KEPT).get_or_insert_with(Kept::new).insert(key, facts);
    Some(facts)
}

/// Brightness, top row first.
struct Gray {
    width: usize,
    height: usize,
    v: Vec<f32>,
}

impl Gray {
    fn of(pixels: &Pixels) -> Option<Self> {
        let (rgb, w, h) = vision::fit(pixels, SIZE)?;
        let v = rgb.as_chunks::<3>().0.iter().map(|[r, g, b]| 0.299 * f32::from(*r) + 0.587 * f32::from(*g) + 0.114 * f32::from(*b));
        Some(Self { width: w.into(), height: h.into(), v: v.collect() })
    }

    fn facts(&self, pixels: Option<(u32, u32)>, taken: i64) -> Facts {
        let n = self.v.len() as f32;
        let clipped = self.v.iter().filter(|&&v| !(4.0..=251.0).contains(&v)).count() as f32 / n;
        Facts { hash: self.hash(), sharp: self.sharpness(), light: self.v.iter().sum::<f32>() / n, clipped, pixels, taken }
    }

    /// A difference hash: whether each of 8 by 8 cells of the picture, shrunk
    /// to 9 by 8, is brighter than the one on its right.
    fn hash(&self) -> u64 {
        let small = self.shrink(9, 8);
        let mut hash = 0;
        for y in 0..8 {
            for x in 0..8 {
                hash = hash << 1 | u64::from(small[y * 9 + x] > small[y * 9 + x + 1]);
            }
        }
        hash
    }

    /// Averages of `w` by `h` cells.
    fn shrink(&self, w: usize, h: usize) -> Vec<f32> {
        let (sw, sh) = (self.width, self.height);
        let mut out = Vec::with_capacity(w * h);
        for y in 0..h {
            let (top, bottom) = (y * sh / h, ((y + 1) * sh / h).max(y * sh / h + 1));
            for x in 0..w {
                let (left, right) = (x * sw / w, ((x + 1) * sw / w).max(x * sw / w + 1));
                let sum: f32 = (top..bottom).map(|r| self.v[r * sw + left..r * sw + right].iter().sum::<f32>()).sum();
                out.push(sum / ((bottom - top) * (right - left)) as f32);
            }
        }
        out
    }

    fn sharpness(&self) -> f32 {
        let (w, h) = (self.width, self.height);
        if w < 3 || h < 3 {
            return 0.0;
        }
        let at = |x: usize, y: usize| self.v[y * w + x];
        let laplacian: Vec<f32> = (1..h - 1)
            .flat_map(|y| (1..w - 1).map(move |x| (x, y)))
            .map(|(x, y)| 4.0 * at(x, y) - at(x - 1, y) - at(x + 1, y) - at(x, y - 1) - at(x, y + 1))
            .collect();
        let n = laplacian.len() as f32;
        let mean = laplacian.iter().sum::<f32>() / n;
        laplacian.iter().map(|l| (l - mean).powi(2)).sum::<f32>() / n
    }
}

/// Indexes of photos that look alike, in groups of two or more.
fn group(facts: &[Facts], strictness: Strictness) -> Vec<Vec<usize>> {
    let (near, same, window) = strictness.limits();
    let mut order: Vec<usize> = (0..facts.len()).collect();
    order.sort_by_key(|&i| facts[i].taken);
    let mut parent: Vec<usize> = (0..facts.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for (k, &i) in order.iter().enumerate() {
        for &j in &order[k + 1..] {
            let bits = (facts[i].hash ^ facts[j].hash).count_ones();
            if bits <= same || (bits <= near && facts[j].taken - facts[i].taken <= window) {
                let (a, b) = (root(&mut parent, i), root(&mut parent, j));
                parent[a] = b;
            }
        }
    }
    let mut groups: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
    for i in order {
        groups.entry(root(&mut parent, i)).or_default().push(i);
    }
    groups.into_values().filter(|g| g.len() > 1).collect()
}

/// Best first, as (index, score, blurry). Sharpness counts most, then
/// exposure and resolution, and the larger file wins a tie.
fn rank(photos: &[(Facts, u64)]) -> Vec<(usize, u8, bool)> {
    let sharpest = photos.iter().map(|(f, _)| f.sharp).fold(0.0, f32::max);
    let largest = photos.iter().map(|(f, _)| f.pixels.map_or(0, |(w, h)| u64::from(w) * u64::from(h))).max().unwrap_or(0);
    let mut scored: Vec<(usize, f32, bool)> = photos
        .iter()
        .enumerate()
        .map(|(i, (f, _))| {
            let sharp = if sharpest > 0.0 { f.sharp / sharpest } else { 1.0 };
            let exposure = (1.0 - (f.light - 120.0).abs() / 120.0).clamp(0.0, 1.0) * (1.0 - f.clipped);
            let resolution = match (f.pixels, largest) {
                (Some((w, h)), 1..) => (u64::from(w) * u64::from(h)) as f32 / largest as f32,
                _ => 1.0,
            };
            (i, 0.6 * sharp + 0.25 * exposure + 0.15 * resolution, sharp < 0.5)
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| photos[b.0].1.cmp(&photos[a.0].1)).then_with(|| a.0.cmp(&b.0)));
    scored.into_iter().map(|(i, s, blurry)| (i, (s * 100.0).round() as u8, blurry)).collect()
}

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct Key {
    name: String,
    modified: i64,
    len: u64,
}

#[derive(Serialize, Deserialize)]
struct Line {
    #[serde(flatten)]
    key: Key,
    #[serde(flatten)]
    facts: Facts,
}

const MAX_KEPT: usize = 200_000;

/// Measured photos, so that searching again is quick.
struct Kept {
    memory: Lru<Key, Facts>,
    file: Option<PathBuf>,
    loaded: bool,
    /// Lines in the file, which has one for each photo measured since it was
    /// last written whole.
    lines: usize,
}

static KEPT: Mutex<Option<Kept>> = Mutex::new(None);
static FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Frees what is kept in memory while nothing looks for similar photos; it
/// is read from the file again when something does.
pub fn let_go() {
    *lock(&KEPT) = None;
}

/// What is measured is kept in `file` from now on.
pub fn keep_in(file: PathBuf) {
    *lock(&FILE) = Some(file);
    *lock(&KEPT) = None;
}

impl Kept {
    fn new() -> Self {
        Self::at(lock(&FILE).clone())
    }

    fn at(file: Option<PathBuf>) -> Self {
        Self { memory: Lru::new(usize::MAX, MAX_KEPT), file, loaded: false, lines: 0 }
    }

    fn get(&mut self, key: &Key) -> Option<Facts> {
        if !self.loaded {
            self.loaded = true;
            self.load();
        }
        self.memory.get(key)
    }

    fn load(&mut self) {
        let Some(file) = &self.file else { return };
        let Ok(read) = fs::File::open(file) else { return };
        for line in BufReader::new(read).lines() {
            let Ok(line) = line else { break };
            self.lines += 1;
            if let Ok(Line { key, facts }) = serde_json::from_str(&line) {
                self.memory.insert(key, facts, 1);
            }
        }
        if self.lines > 2 * self.memory.len() + 1000 {
            self.rewrite();
        }
    }

    fn insert(&mut self, key: Key, facts: Facts) {
        let line = serde_json::to_string(&Line { key: key.clone(), facts }).unwrap_or_default();
        self.memory.insert(key, facts, 1);
        let Some(file) = &self.file else { return };
        if self.lines >= 2 * MAX_KEPT {
            return self.rewrite();
        }
        let _ = fs::create_dir_all(file.parent().unwrap_or(Path::new(".")));
        let appended = OpenOptions::new().create(true).append(true).open(file).and_then(|mut f| writeln!(f, "{line}"));
        if appended.is_ok() {
            self.lines += 1;
        }
    }

    /// Only what is still remembered, least recently used first.
    fn rewrite(&mut self) {
        let Some(file) = &self.file else { return };
        let mut text = String::new();
        for (key, facts) in self.memory.oldest_first() {
            text.push_str(&serde_json::to_string(&Line { key: key.clone(), facts: *facts }).unwrap_or_default());
            text.push('\n');
        }
        let new = file.with_extension("new");
        let written = fs::write(&new, text).and_then(|()| fs::rename(&new, file));
        if written.is_ok() {
            self.lines = self.memory.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gentle shapes with fine texture on them, or without it, as a blurred
    /// shot of the same scene would be.
    fn scene(w: usize, h: usize, flip: bool, texture: f32) -> Gray {
        let v = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| {
                let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
                let base = if flip { 1.0 - fx } else { fx } * 160.0 + fy * 60.0 + 20.0;
                base + if (x / 2 + y / 2) % 2 == 0 { texture } else { -texture }
            })
            .collect();
        Gray { width: w, height: h, v }
    }

    fn facts(hash: u64, sharp: f32, taken: i64) -> Facts {
        Facts { hash, sharp, light: 120.0, clipped: 0.0, pixels: Some((4000, 3000)), taken }
    }

    #[test]
    fn hashes_barely_change_with_size_and_blur() {
        let sharp = scene(256, 192, false, 30.0);
        let blurred = scene(256, 192, false, 0.0);
        let small = scene(64, 48, false, 30.0);
        let other = scene(256, 192, true, 30.0);
        let bits = |a: &Gray, b: &Gray| (a.hash() ^ b.hash()).count_ones();
        assert!(bits(&sharp, &blurred) <= 2);
        assert!(bits(&sharp, &small) <= 2);
        assert!(bits(&sharp, &other) > 40);
        assert!(sharp.sharpness() > 10.0 * blurred.sharpness().max(1.0));
        let f = sharp.facts(None, 5);
        assert!((f.light - 130.0).abs() < 2.0 && f.clipped < 0.05 && f.taken == 5);
    }

    #[test]
    fn alike_photos_taken_close_together_are_grouped() {
        let photos = [
            facts(0, 1.0, 0),
            facts(0b11111, 1.0, 100),   // a few bits off, minutes later
            facts(0xff00, 1.0, 100_000), // more bits off, a day later
            facts(0b1, 1.0, 900_000),   // nearly the same, days later
            facts(u64::MAX, 1.0, 50),   // another scene
        ];
        let mut groups = group(&photos, Strictness::Normal);
        groups.iter_mut().for_each(|g| g.sort());
        assert_eq!(groups, [vec![0, 1, 3]]);
        assert_eq!(group(&photos, Strictness::Strict).len(), 1);
        assert!(group(&photos, Strictness::Strict).iter().all(|g| !g.contains(&1)));
        assert!(group(&photos, Strictness::Loose).iter().all(|g| !g.contains(&2) && !g.contains(&4)));
    }

    #[test]
    fn the_sharpest_well_exposed_photo_is_kept() {
        let mut dark = facts(0, 100.0, 0);
        dark.light = 15.0;
        let photos = [(facts(0, 40.0, 0), 900), (facts(0, 100.0, 0), 500), (dark, 800), (facts(0, 100.0, 0), 600)];
        let ranked = rank(&photos);
        assert_eq!(ranked.iter().map(|r| r.0).collect::<Vec<_>>(), [3, 1, 2, 0]);
        assert_eq!(ranked[0].1, 100);
        assert_eq!(ranked.iter().map(|r| r.2).collect::<Vec<_>>(), [false, false, false, true]);
    }

    /// A PNG of `scene`, with the texture or without it.
    fn png_scene(path: &Path, flip: bool, texture: f32) {
        let gray = scene(240, 180, flip, texture);
        let file = fs::File::create(path).unwrap();
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), 240, 180);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        let data: Vec<u8> = gray.v.iter().map(|v| v.round().clamp(0.0, 255.0) as u8).collect();
        encoder.write_header().unwrap().write_image_data(&data).unwrap();
    }

    fn scanned(dir: &Path) -> std::sync::Arc<Scan> {
        let scan = Scan::create(1, dir.to_path_buf()).unwrap();
        scan.run(&|_| {});
        scan
    }

    #[test]
    fn bursts_are_found_with_the_best_shot_first() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        png_scene(&d.join("burst_sharp.png"), false, 30.0);
        png_scene(&d.join("burst_soft.png"), false, 0.0);
        png_scene(&d.join("burst_other.png"), true, 30.0);
        fs::write(d.join("burst_note.txt"), b"not a photo").unwrap();
        let scan = scanned(d);
        let progress = Progress::default();
        let found = find(&scan, crate::scan::ROOT, Strictness::Normal, &progress).unwrap();
        assert_eq!((found.photos, found.unread, progress.status().done), (3, 0, 3));
        assert_eq!(found.groups.len(), 1);
        let g = &found.groups[0];
        let names: Vec<_> = g.photos.iter().map(|p| paths::display_name(&p.path.0)).collect();
        assert_eq!(names, ["burst_sharp.png", "burst_soft.png"]);
        assert!(!g.photos[0].blurry && g.photos[1].blurry);
        assert_eq!((g.photos[0].width, g.freed), (Some(240), g.photos[1].size));

        let progress = Progress::default();
        progress.cancel();
        let found = find(&scan, crate::scan::ROOT, Strictness::Normal, &progress).unwrap();
        assert!(found.stopped && found.groups.is_empty());
        assert_eq!((found.skipped, found.unread), (3, 0));
    }

    #[test]
    fn measures_are_kept_on_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data").join("photos.jsonl");
        let key = |name: &str, modified| Key { name: name.into(), modified, len: 10 };
        let one = facts(u64::MAX - 1, 12.5, -3);
        let two = Facts { pixels: None, ..facts(7, 0.0, 9) };

        let mut kept = Kept::at(Some(file.clone()));
        assert_eq!(kept.get(&key("IMG_1.HEIC", 1)), None);
        kept.insert(key("IMG_1.HEIC", 1), one);
        kept.insert(key("사진.jpg", 2), two);

        let mut kept = Kept::at(Some(file.clone()));
        assert_eq!(kept.get(&key("IMG_1.HEIC", 1)), Some(one));
        assert_eq!(kept.get(&key("사진.jpg", 2)), Some(two));
        assert_eq!(kept.get(&key("IMG_1.HEIC", 3)), None);

        let mut text = fs::read_to_string(&file).unwrap();
        text.push_str("not json\n");
        text.push_str(&"{}\n".repeat(1100));
        fs::write(&file, text).unwrap();
        let mut kept = Kept::at(Some(file.clone()));
        assert_eq!(kept.get(&key("사진.jpg", 2)), Some(two));
        assert_eq!(fs::read_to_string(&file).unwrap().lines().count(), 2);
    }
}
