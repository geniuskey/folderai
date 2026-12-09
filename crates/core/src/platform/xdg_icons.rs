//! File and folder icons from the desktop's icon theme, as freedesktop.org
//! describes it: a file's type from shared-mime-info, then the theme's icon
//! for that type, its parents' and hicolor's. Only PNG icons are read.
//! GTK has all this too, but only on its own thread.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use crate::icon::{Icon, Pixels};
use std::path::PathBuf;

/// Where the system and the user keep what is looked up here.
pub(crate) struct Roots {
    /// Folders holding `mime/` and `icons/`, most important first.
    pub data: Vec<PathBuf>,
    pub theme: String,
}

impl Roots {
    #[cfg(target_os = "linux")]
    fn current() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let user = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| home.as_ref().map(|h| h.join(".local/share")));
        let system = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
        let mut data: Vec<PathBuf> = user.into_iter().collect();
        data.extend(system.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
        Self { data, theme: theme_name().unwrap_or_else(|| "Adwaita".into()) }
    }

    /// The first glob in shared-mime-info's lists that the name ends with,
    /// longest first, as they are written.
    fn mime_of(&self, ext: &str) -> Option<String> {
        let ext = ext.to_lowercase();
        self.data.iter().find_map(|root| {
            let text = std::fs::read_to_string(root.join("mime/globs2")).ok()?;
            text.lines().find_map(|line| {
                let mut f = line.split(':');
                let (_weight, mime, glob) = (f.next()?, f.next()?, f.next()?);
                (glob.strip_prefix("*.")? == ext).then(|| mime.to_owned())
            })
        })
    }

    /// `text-x-generic` and the like, for a type with no icon of its own.
    fn generic_icon(&self, mime: &str) -> Option<String> {
        self.data.iter().find_map(|root| {
            let text = std::fs::read_to_string(root.join("mime/generic-icons")).ok()?;
            text.lines().find_map(|l| l.split_once(':').filter(|(m, _)| *m == mime).map(|(_, i)| i.to_owned()))
        })
    }

    /// The theme, the ones it inherits from, then hicolor.
    fn themes(&self) -> Vec<String> {
        let mut out = vec![self.theme.clone()];
        let mut i = 0;
        while i < out.len() && out.len() < 8 {
            let parents = self.data.iter().find_map(|root| {
                let text = std::fs::read_to_string(root.join("icons").join(&out[i]).join("index.theme")).ok()?;
                text.lines().find_map(|l| l.strip_prefix("Inherits=").map(str::to_owned))
            });
            for p in parents.iter().flat_map(|p| p.split(',')).map(str::trim).filter(|p| !p.is_empty()) {
                if !out.iter().any(|t| t == p) {
                    out.push(p.to_owned());
                }
            }
            i += 1;
        }
        if !out.iter().any(|t| t == "hicolor") {
            out.push("hicolor".into());
        }
        out
    }

    /// The PNG of the first name found, in the size closest above `size`.
    fn find(&self, names: &[String], size: u32) -> Option<PathBuf> {
        for theme in self.themes() {
            for name in names {
                let mut best: Option<(u32, PathBuf)> = None;
                for root in &self.data {
                    let dir = root.join("icons").join(&theme);
                    let Ok(sizes) = std::fs::read_dir(&dir) else { continue };
                    for entry in sizes.flatten() {
                        let Some(px) = pixels_of(&entry.file_name().to_string_lossy()) else { continue };
                        for context in ["mimetypes", "places", "devices", "legacy", "apps"] {
                            let file = entry.path().join(context).join(format!("{name}.png"));
                            if file.is_file() && better(px, best.as_ref().map(|b| b.0), size) {
                                best = Some((px, file));
                            }
                        }
                    }
                }
                if let Some((_, file)) = best {
                    return Some(file);
                }
            }
        }
        None
    }
}

/// `48x48` or `48x48@2`, as theme folders are named; `scalable` holds SVGs.
fn pixels_of(dir: &str) -> Option<u32> {
    let (w, rest) = dir.split_once('x')?;
    let h = rest.split('@').next()?;
    let scale = rest.split_once('@').map_or(Some(1), |(_, s)| s.parse().ok())?;
    let w: u32 = w.parse().ok()?;
    (h.parse::<u32>().ok()? == w).then_some(w * scale)
}

/// The smallest at least `want`, else the largest.
fn better(px: u32, best: Option<u32>, want: u32) -> bool {
    match best {
        None => true,
        Some(b) if b >= want => px >= want && px < b,
        Some(b) => px > b,
    }
}

#[cfg(target_os = "linux")]
fn theme_name() -> Option<String> {
    let out = std::process::Command::new("gsettings").args(["get", "org.gnome.desktop.interface", "icon-theme"]).output().ok()?;
    let name = String::from_utf8(out.stdout).ok()?.trim().trim_matches('\'').to_owned();
    (out.status.success() && !name.is_empty()).then_some(name)
}

/// The names to try for an icon, most fitting first.
fn names(roots: &Roots, icon: &Icon) -> Vec<String> {
    let list = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
    match icon {
        Icon::Folder | Icon::Path(_) => list(&["folder"]),
        Icon::Pc => list(&["computer", "drive-harddisk"]),
        Icon::File(ext) => {
            let mut out = Vec::new();
            if let Some(mime) = (!ext.is_empty()).then(|| roots.mime_of(ext)).flatten() {
                out.push(mime.replace('/', "-"));
                out.extend(roots.generic_icon(&mime));
                if let Some((major, _)) = mime.split_once('/') {
                    out.push(format!("{major}-x-generic"));
                }
            }
            out.extend(list(&["text-x-generic", "application-x-generic", "unknown"]));
            out
        }
        Icon::App(_) | Icon::Overlay(_) => Vec::new(),
    }
}

pub(crate) fn icon_in(roots: &Roots, icon: &Icon, size: u32) -> Option<Pixels> {
    // A folder's own icon would need its desktop's metadata: not read here.
    let file = roots.find(&names(roots, icon), size)?;
    let len = std::fs::metadata(&file).ok()?.len();
    fit(crate::vision::png(&file, len)?, size)
}

#[cfg(target_os = "linux")]
pub fn icon(icon: &Icon, size: u32) -> Option<Pixels> {
    use crate::lock;
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static ROOTS: OnceLock<Roots> = OnceLock::new();
    type Found = HashMap<(Icon, u32), Option<Pixels>>;
    static FOUND: Mutex<Option<Found>> = Mutex::new(None);
    let roots = ROOTS.get_or_init(Roots::current);
    let key = (icon.clone(), size);
    if let Some(hit) = lock(&FOUND).as_ref().and_then(|m| m.get(&key)) {
        return hit.clone();
    }
    let found = icon_in(roots, icon, size);
    lock(&FOUND).get_or_insert_default().insert(key, found.clone());
    found
}

/// Shrinks a larger icon to `size`, averaging the pixels each one covers.
fn fit(p: Pixels, size: u32) -> Option<Pixels> {
    if p.width <= size && p.height <= size {
        return Some(p);
    }
    let (w, h) = (p.width as usize, p.height as usize);
    let n = size as usize;
    let mut bgra = vec![0u8; n * n * 4];
    for y in 0..n {
        let (y0, y1) = (y * h / n, ((y + 1) * h / n).max(y * h / n + 1));
        for x in 0..n {
            let (x0, x1) = (x * w / n, ((x + 1) * w / n).max(x * w / n + 1));
            let mut sum = [0u32; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let i = (sy * w + sx) * 4;
                    let a = u32::from(p.bgra[i + 3]);
                    for c in 0..3 {
                        sum[c] += u32::from(p.bgra[i + c]) * a;
                    }
                    sum[3] += a;
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u32;
            let o = (y * n + x) * 4;
            for c in 0..3 {
                bgra[o + c] = sum[c].checked_div(sum[3]).unwrap_or(0) as u8;
            }
            bgra[o + 3] = (sum[3] / count) as u8;
        }
    }
    Some(Pixels { width: size, height: size, bgra })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn write_png(path: &Path, px: u32) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut e = png::Encoder::new(std::fs::File::create(path).unwrap(), px, px);
        e.set_color(png::ColorType::Rgba);
        e.write_header().unwrap().write_image_data(&[10, 20, 30, 255].repeat((px * px) as usize)).unwrap();
    }

    #[test]
    fn types_find_their_icons_through_the_theme_and_its_parents() {
        let tmp = tempfile::tempdir().unwrap();
        let (user, system) = (tmp.path().join("user"), tmp.path().join("system"));
        std::fs::create_dir_all(system.join("mime")).unwrap();
        std::fs::write(system.join("mime/globs2"), "50:text/markdown:*.md\n50:text/x-csrc:*.c\n").unwrap();
        std::fs::write(system.join("mime/generic-icons"), "text/x-csrc:text-x-script\n").unwrap();
        std::fs::create_dir_all(system.join("icons/Mine")).unwrap();
        std::fs::write(system.join("icons/Mine/index.theme"), "[Icon Theme]\nInherits=Base\n").unwrap();
        write_png(&system.join("icons/Mine/16x16/mimetypes/text-markdown.png"), 16);
        write_png(&system.join("icons/Mine/48x48/mimetypes/text-markdown.png"), 48);
        write_png(&system.join("icons/Base/32x32/mimetypes/text-x-script.png"), 32);
        write_png(&system.join("icons/hicolor/32x32/places/folder.png"), 32);
        write_png(&system.join("icons/hicolor/32x32/mimetypes/text-x-generic.png"), 32);
        let roots = Roots { data: vec![user, system], theme: "Mine".into() };

        let md = icon_in(&roots, &Icon::File("MD".into()), 32).unwrap();
        assert_eq!((md.width, md.height), (32, 32), "the 48 px one, shrunk");
        assert_eq!(&md.bgra[..4], &[30, 20, 10, 255]);
        assert_eq!(icon_in(&roots, &Icon::File("md".into()), 16).unwrap().width, 16);
        assert!(icon_in(&roots, &Icon::File("c".into()), 32).is_some(), "the generic icon, from the parent theme");
        assert!(icon_in(&roots, &Icon::File("zzz".into()), 32).is_some(), "text-x-generic");
        assert!(icon_in(&roots, &Icon::Folder, 16).is_some_and(|p| p.width == 16));
        assert!(icon_in(&roots, &Icon::App("x".into()), 16).is_none());
    }

    #[test]
    fn theme_folders_name_their_size() {
        assert_eq!(pixels_of("48x48"), Some(48));
        assert_eq!(pixels_of("24x24@2"), Some(48));
        assert_eq!(pixels_of("scalable"), None);
        assert_eq!(pixels_of("16x32"), None);
        assert!(better(32, Some(48), 32) && !better(16, Some(48), 32) && better(48, Some(16), 32));
    }
}
