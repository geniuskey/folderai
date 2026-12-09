//! Icons and pictures from AppKit, drawn to the pixels the UI asks for.

use crate::icon::{Icon, Pixels};
use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_app_kit::{NSImage, NSWorkspace};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetData, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
    CGInterpolationQuality,
};
use objc2_foundation::{NSRect, NSString};
use objc2_uniform_type_identifiers::{UTType, UTTypeData, UTTypeFolder, UTTypeImage, UTTypePDF};
use std::path::Path;

pub fn icon(icon: &Icon, size: u32) -> Option<Pixels> {
    let workspace = NSWorkspace::sharedWorkspace();
    let image = match icon {
        Icon::File(ext) => {
            let kind = (!ext.is_empty()).then(|| UTType::typeWithFilenameExtension(&NSString::from_str(ext))).flatten();
            workspace.iconForContentType(kind.as_deref().unwrap_or(unsafe { UTTypeData }))
        }
        Icon::Folder => workspace.iconForContentType(unsafe { UTTypeFolder }),
        Icon::Pc => workspace.iconForFile(&NSString::from_str("/")),
        Icon::Path(path) => workspace.iconForFile(&NSString::from_str(path.0.to_str()?)),
        // Windows' own app ids and its marks over icons.
        Icon::App(_) | Icon::Overlay(_) => return None,
    };
    draw(&image, size, size)
}

/// A picture or PDF file, fitted into `size` × `size`; other files have none,
/// since AppKit would read them whole. QuickLook could add videos and documents.
pub fn thumbnail(path: &Path, size: u32) -> Option<Pixels> {
    let ext = path.extension()?.to_str()?;
    let kind = UTType::typeWithFilenameExtension(&NSString::from_str(ext))?;
    if !kind.conformsToType(unsafe { UTTypeImage }) && !kind.conformsToType(unsafe { UTTypePDF }) {
        return None;
    }
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return None;
    }
    picture(path, size)
}

/// A picture that AppKit can read, fitted into `size` × `size`.
fn picture(path: &Path, size: u32) -> Option<Pixels> {
    let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path.to_str()?))?;
    let natural = image.size();
    if natural.width <= 0.0 || natural.height <= 0.0 {
        return None;
    }
    let scale = (f64::from(size) / natural.width.max(natural.height)).min(1.0);
    let (w, h) = ((natural.width * scale).round().max(1.0) as u32, (natural.height * scale).round().max(1.0) as u32);
    draw(&image, w, h)
}

/// Draws the image's best representation for this size, with straight alpha
/// and the bottom row first, as `Pixels` holds them.
fn draw(image: &Retained<NSImage>, width: u32, height: u32) -> Option<Pixels> {
    let (w, h) = (width as usize, height as usize);
    let mut rect = NSRect::new(CGPoint::ZERO, CGSize::new(width.into(), height.into()));
    let cg = unsafe { image.CGImageForProposedRect_context_hints(&mut rect, None, None) }?;
    let space = CGColorSpace::new_device_rgb()?;
    // B, G, R, A in memory, premultiplied.
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    let context = unsafe { CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, w * 4, Some(&space), info) }?;
    CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::High);
    let target = CGRect::new(CGPoint::ZERO, CGSize::new(width.into(), height.into()));
    CGContext::draw_image(Some(&context), target, Some(&cg));
    let data = CGBitmapContextGetData(Some(&context)).cast::<u8>();
    if data.is_null() {
        return None;
    }
    // The context owns the memory until it is dropped, after this copy.
    let top_first = unsafe { std::slice::from_raw_parts(data, w * h * 4) };
    let mut bgra = Vec::with_capacity(top_first.len());
    for row in top_first.chunks_exact(w * 4).rev() {
        bgra.extend_from_slice(row);
    }
    for p in bgra.as_chunks_mut::<4>().0 {
        let a = u32::from(p[3]);
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Some(Pixels { width, height, bgra })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PathKey;

    fn opaque(p: &Pixels) -> usize {
        p.bgra.as_chunks::<4>().0.iter().filter(|px| px[3] > 0).count()
    }

    #[test]
    fn draws_icons_of_types_folders_and_paths() {
        for icon in [Icon::File("txt".into()), Icon::File(String::new()), Icon::Folder, Icon::Pc] {
            let p = super::icon(&icon, 32).unwrap_or_else(|| panic!("{icon:?}"));
            assert_eq!((p.width, p.height, p.bgra.len()), (32, 32, 32 * 32 * 4));
            assert!(opaque(&p) > 100, "{icon:?} is empty");
        }
        let home = PathKey(std::env::var_os("HOME").unwrap().into());
        assert!(super::icon(&Icon::Path(home), 64).is_some_and(|p| opaque(&p) > 400));
        assert!(super::icon(&Icon::App("x".into()), 16).is_none());
    }

    #[test]
    fn pictures_keep_their_shape_and_never_grow() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("wide.png");
        let mut encoder = png::Encoder::new(std::fs::File::create(&file).unwrap(), 40, 10);
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header().unwrap().write_image_data(&[255, 0, 0, 255].repeat(400)).unwrap();
        let small = picture(&file, 20).unwrap();
        assert_eq!((small.width, small.height), (20, 5));
        assert_eq!(&small.bgra[..4], &[0, 0, 255, 255], "red, opaque");
        let same = picture(&file, 256).unwrap();
        assert_eq!((same.width, same.height), (40, 10));
        assert!(picture(&tmp.path().join("missing.png"), 64).is_none());
        assert!(thumbnail(&file, 20).is_some());
        let text = tmp.path().join("a.txt");
        std::fs::write(&text, "x").unwrap();
        assert!(thumbnail(&text, 20).is_none(), "only pictures");
    }
}
