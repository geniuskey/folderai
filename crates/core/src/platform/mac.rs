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
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSRect, NSString, NSURL};
use objc2_quick_look_thumbnailing::{
    QLThumbnailGenerationRequest, QLThumbnailGenerationRequestRepresentationTypes, QLThumbnailGenerator,
    QLThumbnailRepresentation,
};
use objc2_uniform_type_identifiers::{UTType, UTTypeData, UTTypeFolder};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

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

/// How long QuickLook may take, as a slow disk or a stuck extension must
/// not hold up the list.
const QUICK_LOOK: Duration = Duration::from_secs(8);

/// The thumbnail Finder shows for a file, which QuickLook makes from its
/// contents: pictures, PDFs, videos, documents and whatever else an app
/// adds a QuickLook extension for. None where only its icon would be shown.
pub fn thumbnail(path: &Path, size: u32) -> Option<Pixels> {
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return None;
    }
    let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str()?));
    let side = f64::from(size);
    let request = unsafe {
        QLThumbnailGenerationRequest::initWithFileAtURL_size_scale_representationTypes(
            QLThumbnailGenerationRequest::alloc(),
            &url,
            CGSize::new(side, side),
            1.0,
            QLThumbnailGenerationRequestRepresentationTypes::Thumbnail,
        )
    };
    let (send, made) = mpsc::sync_channel::<Option<Retained<CGImage>>>(1);
    let done = block2::RcBlock::new(move |shown: *mut QLThumbnailRepresentation, _error| {
        // Called once, on a queue of QuickLook's own.
        let image = unsafe { shown.as_ref() }.map(|shown| unsafe { shown.CGImage() });
        let _ = send.try_send(image);
    });
    let generator = unsafe { QLThumbnailGenerator::sharedGenerator() };
    unsafe { generator.generateBestRepresentationForRequest_completionHandler(&request, &done) };
    match made.recv_timeout(QUICK_LOOK) {
        Ok(image) => fitted(&*image?, size),
        Err(_) => {
            unsafe { generator.cancelRequest(&request) };
            None
        }
    }
}

/// `image` fitted into `size` × `size`, never larger than it is.
fn fitted(image: &CGImage, size: u32) -> Option<Pixels> {
    let (w, h) = (CGImage::width(Some(image)) as f64, CGImage::height(Some(image)) as f64);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let scale = (f64::from(size) / w.max(h)).min(1.0);
    let (w, h) = ((w * scale).round().max(1.0) as u32, (h * scale).round().max(1.0) as u32);
    draw_image(image, w, h)
}

/// A picture that AppKit can read, fitted into `size` × `size`.
#[cfg(test)]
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
    let mut rect = NSRect::new(CGPoint::ZERO, CGSize::new(width.into(), height.into()));
    let cg = unsafe { image.CGImageForProposedRect_context_hints(&mut rect, None, None) }?;
    draw_image(&cg, width, height)
}

fn draw_image(cg: &CGImage, width: u32, height: u32) -> Option<Pixels> {
    let (w, h) = (width as usize, height as usize);
    let space = CGColorSpace::new_device_rgb()?;
    // B, G, R, A in memory, premultiplied.
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    let context = unsafe { CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, w * 4, Some(&space), info) }?;
    CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::High);
    let target = CGRect::new(CGPoint::ZERO, CGSize::new(width.into(), height.into()));
    CGContext::draw_image(Some(&context), target, Some(cg));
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
    fn the_icons_served_can_be_read_back() {
        // WKWebView decodes BMP files with ImageIO, which drops those it cannot read.
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("icon.bmp");
        let bgra = [255, 0, 0, 128].repeat(16 * 16);
        std::fs::write(&file, Pixels { width: 16, height: 16, bgra }.into_bmp()).unwrap();
        let back = picture(&file, 16).unwrap();
        assert_eq!((back.width, back.height), (16, 16));
        assert!((120..=136).contains(&back.bgra[3]), "alpha kept");
        assert!(back.bgra[0] > back.bgra[2], "blue, not red");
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
    }

    #[test]
    fn quick_look_draws_what_is_in_a_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("wide.png");
        let mut encoder = png::Encoder::new(std::fs::File::create(&file).unwrap(), 400, 100);
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header().unwrap().write_image_data(&[255, 0, 0, 255].repeat(40_000)).unwrap();
        let shown = thumbnail(&file, 64).expect("a thumbnail of a picture");
        assert!(shown.width <= 64 && shown.height <= 64 && shown.width > shown.height, "{}x{}", shown.width, shown.height);
        let middle = ((shown.height / 2 * shown.width + shown.width / 2) * 4) as usize;
        assert_eq!(&shown.bgra[middle..middle + 4], &[0, 0, 255, 255], "red, opaque");

        let none = tmp.path().join("blob.unknown-kind");
        std::fs::write(&none, [0u8, 1, 2, 3]).unwrap();
        assert!(thumbnail(&none, 64).is_none(), "only its icon");
        assert!(thumbnail(tmp.path(), 64).is_none(), "not a folder");
        assert!(thumbnail(&tmp.path().join("missing.png"), 64).is_none());
    }
}

/// Keeps the screens' own scaling and fill colour. Must run on the main thread.
pub fn set_wallpaper(path: &Path) -> crate::Result<()> {
    use crate::{Code, Error};
    use objc2_app_kit::NSScreen;
    let mtm = objc2::MainThreadMarker::new().ok_or_else(|| Error::from(Code::Unsupported))?;
    let url = crate::transfer::file_url(path)?;
    let workspace = NSWorkspace::sharedWorkspace();
    for screen in NSScreen::screens(mtm) {
        let options = workspace.desktopImageOptionsForScreen(&screen).unwrap_or_default();
        // SAFETY: the options are the screen's own.
        unsafe { workspace.setDesktopImageURL_forScreen_options_error(&url, &screen, &options) }
            .map_err(|e| Error::new(Code::OpenFailed, e.localizedDescription().to_string()))?;
    }
    Ok(())
}

thread_local! {
    /// The picker that is open, which AppKit does not keep.
    static SHARING: std::cell::RefCell<Option<Retained<objc2_app_kit::NSSharingServicePicker>>> =
        const { std::cell::RefCell::new(None) };
}

/// Finder's Share menu, by the pointer: AirDrop, Mail, Messages and what
/// apps add. Returns at once; AppKit shares what the user picks. Must run on
/// the main thread.
pub fn share(window: isize, items: &[std::path::PathBuf]) -> crate::Result<()> {
    use crate::{Code, Error};
    use objc2_app_kit::{NSSharingServicePicker, NSWindow};
    use objc2_foundation::{NSArray, NSRectEdge, NSSize};
    let _main = objc2::MainThreadMarker::new().ok_or_else(|| Error::from(Code::Unsupported))?;
    if window == 0 || items.is_empty() {
        return Err(Code::OpenFailed.into());
    }
    // SAFETY: `handle` gives the window's NSWindow, which lives as long as it.
    let window = unsafe { &*(window as *const NSWindow) };
    let view = window.contentView().ok_or_else(|| Error::from(Code::OpenFailed))?;
    let at = view.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
    let urls = items.iter().map(|p| crate::transfer::file_url(p)).collect::<crate::Result<Vec<_>>>()?;
    let urls = NSArray::from_retained_slice(&urls);
    // SAFETY: file URLs can be written to a pasteboard, as the picker needs,
    // and an array of them is an array of objects.
    let picker = unsafe {
        let urls = &*(Retained::as_ptr(&urls) as *const NSArray);
        NSSharingServicePicker::initWithItems(NSSharingServicePicker::alloc(), urls)
    };
    picker.showRelativeToRect_ofView_preferredEdge(NSRect::new(at, NSSize::new(1.0, 1.0)), &view, NSRectEdge::MinY);
    SHARING.with(|shown| shown.replace(Some(picker)));
    Ok(())
}
