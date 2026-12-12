//! Shell icons, requested by the UI as images.

use crate::{lock, paths, platform, PathKey};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    /// Any file with this extension, which may be empty.
    File(String),
    Folder,
    Pc,
    App(String),
    /// A real item, whose icon may differ from its type's.
    Path(PathKey),
    /// The mark the shell draws over a real file's icon, as for DRM.
    Overlay(PathKey),
}

impl Icon {
    /// Reads `kind=..&value=..&size=..`.
    pub fn from_query(query: &str) -> Option<(Self, u32)> {
        let args: HashMap<_, _> = url::form_urlencoded::parse(query.as_bytes()).collect();
        let value = args.get("value").map_or("", |v| v);
        let icon = match &**args.get("kind")? {
            "file" if value.is_empty() => Self::File(String::new()),
            // The extension becomes part of a path given to the shell.
            "file" if paths::validate_name(&format!("x.{value}")).is_ok() => Self::File(value.into()),
            "folder" => Self::Folder,
            "pc" => Self::Pc,
            "app" if !value.is_empty() && value.len() <= 2048 => Self::App(value.into()),
            "path" => Self::Path(PathKey::decode(value).ok()?),
            "overlay" => Self::Overlay(PathKey::decode(value).ok()?),
            _ => return None,
        };
        Some((icon, args.get("size")?.parse::<u32>().ok()?.clamp(16, 256)))
    }

    /// Icons of types and of apps change rarely, unlike a single file's.
    pub fn is_lasting(&self) -> bool {
        !matches!(self, Self::Path(_) | Self::Overlay(_))
    }
}

type Cache = HashMap<(Icon, u32), Arc<Vec<u8>>>;

const CACHE_BYTES: usize = 16 << 20;

/// The icon as a BMP file with alpha, or `None` if the shell has none.
pub fn load(icon: &Icon, size: u32) -> Option<Arc<Vec<u8>>> {
    static CACHE: Mutex<Option<Cache>> = Mutex::new(None);
    let key = (icon.clone(), size);
    if let Some(hit) = lock(&CACHE).as_ref().and_then(|c| c.get(&key)) {
        return Some(Arc::clone(hit));
    }
    let bmp = Arc::new(platform::icon(icon, size)?.into_bmp());
    if icon.is_lasting() {
        let mut cache = lock(&CACHE);
        let cache = cache.get_or_insert_default();
        if cache.values().map(|b| b.len()).sum::<usize>() + bmp.len() > CACHE_BYTES {
            cache.clear();
        }
        cache.insert(key, Arc::clone(&bmp));
    }
    Some(bmp)
}

/// 32-bit BGRA rows, bottom row first, as both GDI and BMP files store them.
#[derive(Clone)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl Pixels {
    /// The shell returns icons with straight alpha, as BMP files need. Those
    /// without an alpha channel leave it zeroed.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn fill_missing_alpha(&mut self) {
        if self.bgra.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
            self.bgra.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
        }
    }

    /// Older icons have a mask, white where transparent, and no alpha.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn apply_mask(&mut self, mask: &Self) {
        if self.bgra.as_chunks::<4>().0.iter().all(|p| p[3] == 0) && self.bgra.len() == mask.bgra.len() {
            for (p, m) in self.bgra.as_chunks_mut::<4>().0.iter_mut().zip(mask.bgra.as_chunks::<4>().0.iter()) {
                p[3] = 255 - m[0];
            }
        }
    }

    /// Only a V4 or later header makes readers honor the alpha channel, and
    /// macOS' ImageIO, which WKWebView decodes with, reads only a V5 one.
    pub fn into_bmp(self) -> Vec<u8> {
        const HEADER: u32 = 124;
        const OFFSET: u32 = 14 + HEADER;
        const PLANES_AND_BITS: u32 = 1 | 32 << 16;
        const BITFIELDS: u32 = 3;
        const MASKS: [u32; 4] = [0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0xff00_0000];
        const SRGB: u32 = u32::from_be_bytes(*b"sRGB");
        let len = self.bgra.len() as u32;
        let size = [self.width, self.height];
        let mut out = b"BM".to_vec();
        out.extend([OFFSET + len, 0, OFFSET, HEADER].into_iter().flat_map(u32::to_le_bytes));
        out.extend(size.into_iter().chain([PLANES_AND_BITS, BITFIELDS, len]).flat_map(u32::to_le_bytes));
        // Resolution, palette size, color endpoints, gamma, rendering intent
        // and color profile are unused.
        let rest = [0; 4].into_iter().chain(MASKS).chain([SRGB]).chain([0; 16]);
        out.extend(rest.flat_map(u32::to_le_bytes));
        out.extend(self.bgra);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_are_decoded_and_checked() {
        let parse = Icon::from_query;
        assert_eq!(parse("kind=file&value=txt&size=20"), Some((Icon::File("txt".into()), 20)));
        assert_eq!(parse("kind=file&value=&size=1"), Some((Icon::File(String::new()), 16)));
        assert_eq!(parse("kind=folder&size=9999"), Some((Icon::Folder, 256)));
        assert_eq!(parse("kind=pc&value=&size=32"), Some((Icon::Pc, 32)));
        let root = if cfg!(windows) { r"C:\" } else { "/" };
        let path = PathKey(std::path::PathBuf::from(root).join("한글 a+b&c%.exe"));
        let value: String = url::form_urlencoded::byte_serialize(path.encode().as_bytes()).collect();
        assert_eq!(parse(&format!("kind=overlay&value={value}&size=16")), Some((Icon::Overlay(path.clone()), 16)));
        assert_eq!(parse(&format!("kind=path&value={value}&size=16")), Some((Icon::Path(path), 16)));
        for bad in [
            "",
            "kind=folder",
            "kind=folder&size=x",
            "kind=other&size=16",
            "kind=path&value=relative&size=16",
            "kind=file&value=a%2F..%2Fb&size=16",
            "kind=file&value=a%5Cb&size=16",
            "kind=file&value=%00&size=16",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_a_missing_alpha_channel_is_filled() {
        let fix = |bgra: [u8; 8]| {
            let mut p = Pixels { width: 2, height: 1, bgra: bgra.into() };
            p.fill_missing_alpha();
            p.bgra
        };
        assert_eq!(fix([1, 2, 3, 0, 4, 5, 6, 0]), [1, 2, 3, 255, 4, 5, 6, 255]);
        assert_eq!(fix([1, 2, 3, 128, 0, 0, 0, 0]), [1, 2, 3, 128, 0, 0, 0, 0]);
    }
}
