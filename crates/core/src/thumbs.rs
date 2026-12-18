//! Thumbnails for the list's icon views, made by Windows and kept for a while.
//! A file's thumbnail is looked up by its path, date and size, so that a
//! changed file gets a new one.

use crate::{lock, platform};
use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Least recently used entries go first once either limit is passed.
pub struct Lru<K, V> {
    entries: HashMap<K, (V, usize, u64)>,
    order: BTreeMap<u64, K>,
    clock: u64,
    bytes: usize,
    max_bytes: usize,
    max_entries: usize,
}

impl<K: Clone + Eq + Hash, V: Clone> Lru<K, V> {
    pub fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self { entries: HashMap::new(), order: BTreeMap::new(), clock: 0, bytes: 0, max_bytes, max_entries }
    }

    pub fn get(&mut self, key: &K) -> Option<V> {
        self.clock += 1;
        let (value, _, used) = self.entries.get_mut(key)?;
        self.order.remove(used);
        *used = self.clock;
        self.order.insert(self.clock, key.clone());
        Some(value.clone())
    }

    /// `weight` is what the value counts against the byte limit.
    pub fn insert(&mut self, key: K, value: V, weight: usize) {
        self.remove(&key);
        if weight > self.max_bytes {
            return;
        }
        self.clock += 1;
        self.bytes += weight;
        self.order.insert(self.clock, key.clone());
        self.entries.insert(key, (value, weight, self.clock));
        while self.bytes > self.max_bytes || self.entries.len() > self.max_entries {
            let Some((_, oldest)) = self.order.pop_first() else { break };
            if let Some((_, weight, _)) = self.entries.remove(&oldest) {
                self.bytes -= weight;
            }
        }
    }

    pub fn remove(&mut self, key: &K) {
        if let Some((_, weight, used)) = self.entries.remove(key) {
            self.order.remove(&used);
            self.bytes -= weight;
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Least recently used first.
    pub fn oldest_first(&self) -> impl Iterator<Item = (&K, &V)> {
        self.order.values().filter_map(|k| self.entries.get_key_value(k).map(|(k, (v, ..))| (k, v)))
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    path: PathBuf,
    modified: i64,
    len: u64,
    size: u32,
}

/// Kept as BMP, so about 128 thumbnails at 256 pixels; Windows keeps its
/// own cache, from which they come back quickly.
const MAX_BYTES: usize = 32 << 20;
const MAX_ENTRIES: usize = 8192;
/// What remembering that a file has no thumbnail costs.
const MISSING: usize = 256;

type Cache = Lru<Key, Option<Arc<Vec<u8>>>>;
static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

/// Frees the thumbnails kept, while no window shows any.
pub fn let_go() {
    *lock(&CACHE) = None;
}

/// The thumbnail as a BMP file, or `None` if Windows makes none for the file.
/// Both are remembered, so a list scrolled back and forth asks only once.
pub fn load(path: &Path, modified: i64, len: u64, size: u32) -> Option<Arc<Vec<u8>>> {
    let size = size.clamp(16, 1024);
    let key = Key { path: path.to_path_buf(), modified, len, size };
    if let Some(hit) = lock(&CACHE).as_mut().and_then(|c| c.get(&key)) {
        return hit;
    }
    let bmp = platform::thumbnail(path, size).map(|p| Arc::new(p.into_bmp()));
    let weight = bmp.as_ref().map_or(MISSING, |b| b.len());
    lock(&CACHE).get_or_insert_with(|| Lru::new(MAX_BYTES, MAX_ENTRIES)).insert(key, bmp.clone(), weight);
    bmp
}

/// How many entries of a folder are looked at for a picture.
const MAX_LOOKED_AT: usize = 256;
const PICTURES: &[&str] = &["jpg", "jpeg", "png", "gif", "bmp", "webp", "heic", "heif", "avif", "tif", "tiff"];

/// Whether a folder has a picture directly in it, among its first entries.
/// Otherwise Windows would draw it as a plain folder, no better than its icon.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn has_pictures(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(crate::paths::io(dir)) else { return false };
    entries.take(MAX_LOOKED_AT).flatten().any(|e| {
        let name = e.file_name();
        let ext = Path::new(&name).extension().and_then(|x| x.to_str()).map(str::to_ascii_lowercase);
        ext.is_some_and(|x| PICTURES.contains(&x.as_str())) && e.file_type().is_ok_and(|t| t.is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn least_recently_used_goes_first() {
        let mut lru = Lru::new(100, 3);
        lru.insert("a", 1, 10);
        lru.insert("b", 2, 10);
        lru.insert("c", 3, 10);
        assert_eq!(lru.get(&"a"), Some(1));
        lru.insert("d", 4, 10);
        assert_eq!(lru.get(&"b"), None);
        assert_eq!(lru.get(&"a"), Some(1));
        assert_eq!(lru.get(&"c"), Some(3));
        assert_eq!(lru.len(), 3);
    }

    #[test]
    fn bytes_stay_within_the_limit() {
        let mut lru = Lru::new(100, 100);
        lru.insert(1, (), 40);
        lru.insert(2, (), 40);
        lru.insert(3, (), 40);
        assert_eq!(lru.bytes(), 80);
        assert_eq!(lru.get(&1), None);
        // Too large to keep at all, and nothing else is pushed out for it.
        lru.insert(4, (), 101);
        assert_eq!(lru.get(&4), None);
        assert_eq!(lru.len(), 2);
    }

    #[test]
    fn replacing_and_removing_keep_the_count() {
        let mut lru = Lru::new(100, 10);
        lru.insert("a", 1, 30);
        lru.insert("a", 2, 50);
        assert_eq!((lru.get(&"a"), lru.bytes(), lru.len()), (Some(2), 50, 1));
        lru.remove(&"a");
        lru.remove(&"a");
        assert!(lru.is_empty());
        assert_eq!(lru.bytes(), 0);
    }

    #[test]
    fn only_folders_with_pictures_have_them() {
        let dir = std::env::temp_dir().join(format!("folderai-thumbs-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("album.jpg")).unwrap();
        std::fs::write(dir.join("notes.txt"), "").unwrap();
        assert!(!has_pictures(&dir));
        std::fs::write(dir.join("Photo.JPG"), "").unwrap();
        assert!(has_pictures(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_changed_file_is_another_key() {
        let a = Key { path: "x".into(), modified: 1, len: 2, size: 96 };
        let mut lru = Lru::new(100, 10);
        lru.insert(a.clone(), 1, 1);
        assert_eq!(lru.get(&Key { modified: 2, ..a.clone() }), None);
        assert_eq!(lru.get(&Key { len: 3, ..a.clone() }), None);
        assert_eq!(lru.get(&a), Some(1));
    }
}
