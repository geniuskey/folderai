//! What the first window shows while WebView2 starts and the page loads, which
//! can take seconds. A plain window, because it must appear at once; the page
//! window stays hidden until it says it is ready. The splash window itself
//! must be made, drawn and destroyed on the main thread.

use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Manager, WebviewWindow};

/// Everything it is drawn from.
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Look {
    pub dark: bool,
    pub scale: f64,
    pub accent: Option<(u8, u8, u8)>,
    pub korean: bool,
}

/// The window waiting under the splash, if any.
static WAITING: Mutex<Option<String>> = Mutex::new(None);

/// How long a page that never reports back stays hidden.
const AT_MOST: Duration = Duration::from_secs(10);
/// The page has to paint once it is shown, and the splash covers that.
const LINGER: Duration = Duration::from_millis(300);

/// Shows the splash where this hidden window is, and the window once its page
/// calls `reveal`.
pub fn cover(window: &WebviewWindow, look: Look) {
    if !imp::SUPPORTED {
        let _ = window.show();
        return;
    }
    *folderai_core::lock(&WAITING) = Some(window.label().to_owned());
    wait_for(window);
    let page = window.clone();
    let made = window.run_on_main_thread(move || {
        // The page may have been quicker.
        if !covers(page.label()) {
            return;
        }
        let center = match (page.outer_position(), page.outer_size()) {
            (Ok(p), Ok(s)) => Some((p.x + s.width as i32 / 2, p.y + s.height as i32 / 2)),
            _ => None,
        };
        match imp::Splash::new(center, &look) {
            Ok(splash) => imp::SPLASH.with(|s| *s.borrow_mut() = Some(splash)),
            Err(_) => drop(reveal(&page)),
        }
    });
    if made.is_err() {
        reveal(window);
    }
}

/// Shows the splash around this point before the window it covers is made,
/// as making its WebView2 is what takes longest. Whether it will cover it:
/// the window must then be given to `wait_for` once it is made, or to
/// `cancel` if it could not be.
pub fn cover_first(app: &AppHandle, label: &str, look: Look, center: (i32, i32)) -> bool {
    if !imp::SUPPORTED {
        return false;
    }
    *folderai_core::lock(&WAITING) = Some(label.to_owned());
    let label = label.to_owned();
    // Without a splash the window still shows once its page is ready.
    app.run_on_main_thread(move || {
        if covers(&label) {
            if let Ok(splash) = imp::Splash::new(Some(center), &look) {
                imp::SPLASH.with(|s| *s.borrow_mut() = Some(splash));
            }
        }
    })
    .is_ok()
}

/// A page that never reports back is shown anyway; it can still say why.
pub fn wait_for(window: &WebviewWindow) {
    let page = window.clone();
    std::thread::spawn(move || {
        std::thread::sleep(AT_MOST);
        reveal(&page);
    });
}

/// Takes away a splash whose window could not be made.
pub fn cancel(app: &AppHandle, label: &str) {
    let mut waiting = folderai_core::lock(&WAITING);
    if waiting.as_deref() == Some(label) {
        *waiting = None;
        let _ = app.run_on_main_thread(|| {
            imp::SPLASH.with(|s| s.borrow_mut().take());
        });
    }
}

pub fn covers(label: &str) -> bool {
    folderai_core::lock(&WAITING).as_deref() == Some(label)
}

/// Shows the window if the splash covers it. Whether it did.
pub fn reveal(window: &WebviewWindow) -> bool {
    {
        let mut waiting = folderai_core::lock(&WAITING);
        if waiting.as_deref() != Some(window.label()) {
            return false;
        }
        *waiting = None;
    }
    let _ = window.show();
    let _ = window.set_focus();
    let app = window.app_handle().clone();
    std::thread::spawn(move || {
        std::thread::sleep(LINGER);
        // Dropping it destroys the window.
        let _ = app.run_on_main_thread(|| {
            imp::SPLASH.with(|s| s.borrow_mut().take());
        });
    });
    true
}

/// The page is ready to be seen.
#[tauri::command]
pub fn window_ready(window: WebviewWindow) {
    crate::windows::ready(&window);
    reveal(&window);
}

/// `#rrggbb`, as Windows gives the accent.
pub fn parse_color(hex: &str) -> Option<(u8, u8, u8)> {
    let hex = hex.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let part = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
    Some((part(0)?, part(2)?, part(4)?))
}

/// How far a point is inside a rounded box, in pixels. Negative outside.
#[cfg(any(windows, test))]
fn depth((x, y): (f64, f64), (width, height): (f64, f64), radius: f64) -> f64 {
    let dx = (x - width / 2.0).abs() - (width / 2.0 - radius);
    let dy = (y - height / 2.0).abs() - (height / 2.0 - radius);
    radius - dx.max(0.0).hypot(dy.max(0.0)) - dx.max(dy).min(0.0)
}

/// Where the moving part of the bar is, as fractions of its width, at a time
/// in seconds. It slides across and starts again, like the page's.
#[cfg(any(windows, test))]
fn bar_span(seconds: f64) -> (f64, f64) {
    const PERIOD: f64 = 1.3;
    const PART: f64 = 0.4;
    let t = (seconds / PERIOD).fract();
    let eased = t * t * (3.0 - 2.0 * t);
    let start = -PART + eased * (1.0 + PART);
    (start.max(0.0), (start + PART).min(1.0))
}

/// An RGBA image shrunk to a square of this size, each pixel the average of
/// what it covers, weighted by alpha.
#[cfg(any(windows, test))]
fn shrink(rgba: &[u8], from: u32, to: u32) -> Vec<[f64; 4]> {
    let ratio = f64::from(from) / f64::from(to);
    let mut out = Vec::with_capacity((to * to) as usize);
    for y in 0..to {
        for x in 0..to {
            let span = |i: u32| {
                let start = f64::from(i) * ratio;
                (start, start + ratio)
            };
            let ((x0, x1), (y0, y1)) = (span(x), span(y));
            let mut sum = [0.0; 4];
            let mut area = 0.0;
            for sy in y0.floor() as u32..(y1.ceil() as u32).min(from) {
                let h = (f64::from(sy + 1).min(y1) - f64::from(sy).max(y0)).max(0.0);
                for sx in x0.floor() as u32..(x1.ceil() as u32).min(from) {
                    let w = (f64::from(sx + 1).min(x1) - f64::from(sx).max(x0)).max(0.0);
                    let p = &rgba[((sy * from + sx) * 4) as usize..][..4];
                    let a = f64::from(p[3]) / 255.0 * w * h;
                    for c in 0..3 {
                        sum[c] += f64::from(p[c]) * a;
                    }
                    sum[3] += a;
                    area += w * h;
                }
            }
            let alpha = if area > 0.0 { sum[3] / area } else { 0.0 };
            let color = |c: usize| if sum[3] > 0.0 { sum[c] / sum[3] } else { 0.0 };
            out.push([color(0), color(1), color(2), alpha]);
        }
    }
    out
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::cell::RefCell;
    use std::time::Instant;
    use windows::core::{w, Result, HSTRING};
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;

    pub const SUPPORTED: bool = true;

    thread_local! {
        pub static SPLASH: RefCell<Option<Splash>> = const { RefCell::new(None) };
    }

    // In CSS pixels, as in index.html.
    const BOX: (f64, f64) = (320.0, 212.0);
    const RADIUS: f64 = 8.0;
    const ICON: f64 = 64.0;
    const ICON_TOP: f64 = 32.0;
    const NAME: (f64, f64) = (20.0, 106.0);
    const BAR: (f64, f64, f64) = (160.0, 3.0, 150.0);
    const STEP: (f64, f64) = (12.0, 164.0);
    const FRAME_MS: u32 = 16;

    type Rgb = (u8, u8, u8);

    struct Colors {
        surface: Rgb,
        ink: Rgb,
        muted: Rgb,
        track: Rgb,
        edge: Rgb,
        accent: Rgb,
    }

    pub struct Splash {
        window: HWND,
        dc: HDC,
        bitmap: HBITMAP,
        before: HGDIOBJ,
        bits: *mut [u8; 4],
        /// Everything but the bar, ready to be copied for each frame.
        still: Vec<[u8; 4]>,
        size: (i32, i32),
        at: POINT,
        bar: RECT,
        colors: Colors,
        started: Instant,
    }

    impl Splash {
        /// Centered on this point, if known.
        pub fn new(center: Option<(i32, i32)>, look: &Look) -> Result<Self> {
            unsafe extern "system" fn procedure(
                window: HWND,
                message: u32,
                w: WPARAM,
                l: LPARAM,
            ) -> LRESULT {
                if message == WM_TIMER {
                    // Not while the splash is being made or destroyed.
                    SPLASH.with(|s| {
                        if let Ok(mut s) = s.try_borrow_mut() {
                            if let Some(s) = s.as_mut().filter(|s| s.window == window) {
                                let _ = s.frame();
                            }
                        }
                    });
                    return LRESULT(0);
                }
                unsafe { DefWindowProcW(window, message, w, l) }
            }

            let px = |css: f64| (css * look.scale).round() as i32;
            let (width, height) = (px(BOX.0), px(BOX.1));
            // Over the middle of where the page will be.
            let at = center.map_or_else(POINT::default, |(x, y)| POINT { x: x - width / 2, y: y - height / 2 });
            let colors = if look.dark {
                Colors {
                    surface: (0x20, 0x20, 0x20),
                    ink: (0xff, 0xff, 0xff),
                    muted: (0xb8, 0xb8, 0xb8),
                    track: (0x3b, 0x3b, 0x3b),
                    edge: (0x3f, 0x3f, 0x3f),
                    accent: look.accent.unwrap_or((0x60, 0xcd, 0xff)),
                }
            } else {
                Colors {
                    surface: (0xe8, 0xe8, 0xe8),
                    ink: (0x1a, 0x1a, 0x1a),
                    muted: (0x5f, 0x5f, 0x5f),
                    track: (0xd1, 0xd1, 0xd1),
                    edge: (0xc5, 0xc5, 0xc5),
                    accent: look.accent.unwrap_or((0x00, 0x5f, 0xb8)),
                }
            };
            let bar_width = px(BAR.0);
            let bar_left = (width - bar_width) / 2;
            let bar_top = px(BAR.2);
            let bar = RECT {
                left: bar_left,
                top: bar_top,
                right: bar_left + bar_width,
                bottom: bar_top + px(BAR.1).max(2),
            };

            unsafe {
                let module = GetModuleHandleW(None)?.into();
                let class = WNDCLASSW {
                    lpfnWndProc: Some(procedure),
                    hInstance: module,
                    hCursor: LoadCursorW(None, IDC_APPSTARTING)?,
                    lpszClassName: w!("FolderaiSplash"),
                    ..Default::default()
                };
                // Fails if an earlier splash has registered it.
                RegisterClassW(&class);
                let window = CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class.lpszClassName,
                    w!("FolderAI"),
                    WS_POPUP,
                    at.x,
                    at.y,
                    width,
                    height,
                    None,
                    None,
                    Some(module),
                    None,
                )?;
                let dc = CreateCompatibleDC(None);
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: width,
                        biHeight: -height, // From the top down.
                        biPlanes: 1,
                        biBitCount: 32,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits = std::ptr::null_mut();
                let bitmap =
                    match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                        Ok(bitmap) => bitmap,
                        Err(e) => {
                            let _ = DeleteDC(dc);
                            let _ = DestroyWindow(window);
                            return Err(e);
                        }
                    };
                let before = SelectObject(dc, bitmap.into());
                let mut splash = Self {
                    window,
                    dc,
                    bitmap,
                    before,
                    bits: bits.cast(),
                    still: Vec::new(),
                    size: (width, height),
                    at,
                    bar,
                    colors,
                    started: Instant::now(),
                };
                splash.still = splash.paint_still(look);
                splash.frame()?;
                let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
                SetTimer(Some(window), 1, FRAME_MS, None);
                Ok(splash)
            }
        }

        fn pixels(&mut self) -> &mut [[u8; 4]] {
            unsafe {
                std::slice::from_raw_parts_mut(self.bits, (self.size.0 * self.size.1) as usize)
            }
        }

        /// The background, icon and text, with rounded corners and an edge.
        fn paint_still(&mut self, look: &Look) -> Vec<[u8; 4]> {
            let px = |css: f64| (css * look.scale).round() as i32;
            let (width, height) = self.size;
            let Colors {
                surface,
                ink,
                muted,
                track,
                edge,
                ..
            } = self.colors;
            let bgra = |(r, g, b): Rgb| [b, g, r, 0xff];
            let dc = self.dc;
            self.pixels().fill(bgra(surface));
            unsafe {
                SetBkMode(dc, TRANSPARENT);
                let text = |size: f64, weight: i32, color: Rgb, top: f64, words: &str| {
                    let font = CreateFontW(
                        -px(size),
                        0,
                        0,
                        0,
                        weight,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET,
                        OUT_DEFAULT_PRECIS,
                        CLIP_DEFAULT_PRECIS,
                        // The background is known and solid.
                        CLEARTYPE_QUALITY,
                        u32::from(DEFAULT_PITCH.0),
                        w!("Segoe UI"),
                    );
                    let before = SelectObject(dc, font.into());
                    SetTextColor(
                        dc,
                        COLORREF(
                            u32::from(color.0) | u32::from(color.1) << 8 | u32::from(color.2) << 16,
                        ),
                    );
                    let mut words = HSTRING::from(words).to_vec();
                    let mut rect = RECT {
                        left: 0,
                        top: px(top),
                        right: width,
                        bottom: px(top) + px(size * 1.5),
                    };
                    DrawTextW(
                        dc,
                        &mut words,
                        &mut rect,
                        DT_CENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    SelectObject(dc, before);
                    let _ = DeleteObject(font.into());
                };
                text(NAME.0, FW_SEMIBOLD.0 as i32, ink, NAME.1, "FolderAI");
                text(
                    STEP.0,
                    FW_NORMAL.0 as i32,
                    muted,
                    STEP.1,
                    if look.korean {
                        "시작하는 중…"
                    } else {
                        "Starting…"
                    },
                );
                let _ = GdiFlush();
            }
            let size = px(ICON) as u32;
            let icon_left = (width - size as i32) / 2;
            let icon_top = px(ICON_TOP);
            let bar = self.bar;
            let pixels = self.pixels();
            for y in bar.top..bar.bottom {
                for x in bar.left..bar.right {
                    pixels[(y * width + x) as usize] = bgra(track);
                }
            }
            if let Some(icon) = icon(size) {
                for (i, [r, g, b, a]) in icon.into_iter().enumerate() {
                    let (x, y) = (
                        icon_left + i as i32 % size as i32,
                        icon_top + i as i32 / size as i32,
                    );
                    let pixel = &mut pixels[(y * width + x) as usize];
                    for (c, value) in [b, g, r].into_iter().enumerate() {
                        pixel[c] = (f64::from(pixel[c]) * (1.0 - a) + value * a).round() as u8;
                    }
                }
            }
            for (i, pixel) in pixels.iter_mut().enumerate() {
                let (x, y) = (i as i32 % width, i as i32 / width);
                let center = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                let depth = depth(
                    center,
                    (f64::from(width), f64::from(height)),
                    RADIUS * look.scale,
                );
                let border = (look.scale + 0.5 - depth).clamp(0.0, 1.0);
                let alpha = (depth + 0.5).clamp(0.0, 1.0);
                let edge = [edge.2, edge.1, edge.0];
                for c in 0..3 {
                    let mixed = f64::from(pixel[c]) * (1.0 - border) + f64::from(edge[c]) * border;
                    pixel[c] = (mixed * alpha).round() as u8;
                }
                pixel[3] = (alpha * 255.0).round() as u8;
            }
            pixels.to_vec()
        }

        /// The still picture with the bar where it is now.
        fn frame(&mut self) -> Result<()> {
            let (width, height) = self.size;
            let (start, end) = bar_span(self.started.elapsed().as_secs_f64());
            let bar = self.bar;
            let (r, g, b) = self.colors.accent;
            let still = std::mem::take(&mut self.still);
            let pixels = self.pixels();
            pixels.copy_from_slice(&still);
            let span = f64::from(bar.right - bar.left);
            let (from, to) = (
                f64::from(bar.left) + start * span,
                f64::from(bar.left) + end * span,
            );
            for x in bar.left..bar.right {
                // Partly covered pixels at either end keep it smooth.
                let cover = (f64::from(x + 1).min(to) - f64::from(x).max(from)).clamp(0.0, 1.0);
                if cover == 0.0 {
                    continue;
                }
                for y in bar.top..bar.bottom {
                    let pixel = &mut pixels[(y * width + x) as usize];
                    for (c, value) in [b, g, r].into_iter().enumerate() {
                        pixel[c] = (f64::from(pixel[c]) * (1.0 - cover) + f64::from(value) * cover)
                            .round() as u8;
                    }
                }
            }
            self.still = still;
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
                ..Default::default()
            };
            unsafe {
                let _ = GdiFlush();
                UpdateLayeredWindow(
                    self.window,
                    None,
                    Some(&self.at),
                    Some(&SIZE {
                        cx: width,
                        cy: height,
                    }),
                    Some(self.dc),
                    Some(&POINT::default()),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
            }
        }
    }

    impl Drop for Splash {
        fn drop(&mut self) {
            unsafe {
                let _ = KillTimer(Some(self.window), 1);
                let _ = DestroyWindow(self.window);
                SelectObject(self.dc, self.before);
                let _ = DeleteObject(self.bitmap.into());
                let _ = DeleteDC(self.dc);
            }
        }
    }

    /// The app icon at this size, from the layer just large enough.
    fn icon(size: u32) -> Option<Vec<[f64; 4]>> {
        let dir =
            ico::IconDir::read(std::io::Cursor::new(include_bytes!("../icons/icon.ico"))).ok()?;
        let entries = dir.entries().iter();
        let entry = entries
            .clone()
            .filter(|e| e.width() >= size)
            .min_by_key(|e| e.width())
            .or_else(|| entries.max_by_key(|e| e.width()))?;
        let image = entry.decode().ok()?;
        if image.width() != image.height() {
            return None;
        }
        Some(shrink(image.rgba_data(), image.width(), size))
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::cell::RefCell;

    pub const SUPPORTED: bool = false;

    thread_local! {
        pub static SPLASH: RefCell<Option<Splash>> = const { RefCell::new(None) };
    }

    pub struct Splash;

    impl Splash {
        pub fn new(_center: Option<(i32, i32)>, _look: &Look) -> tauri::Result<Self> {
            Ok(Self)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_accent() {
        assert_eq!(parse_color("#005fb8"), Some((0x00, 0x5f, 0xb8)));
        assert_eq!(parse_color("005fb8"), None);
        assert_eq!(parse_color("#05fb8"), None);
    }

    #[test]
    fn the_bar_slides_across_and_starts_again() {
        assert_eq!(bar_span(0.0), (0.0, 0.0));
        let (start, end) = bar_span(0.65);
        assert!((start - 0.3).abs() < 1e-9 && (end - 0.7).abs() < 1e-9);
        assert_eq!(bar_span(1.3 - 1e-9).1, 1.0);
        assert_eq!(bar_span(1.3), bar_span(0.0));
    }

    #[test]
    fn shrinking_keeps_colors_and_averages_alpha() {
        // A 2×2 of one red pixel and three clear ones becomes one pixel.
        let rgba = [255, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let [r, g, b, a] = shrink(&rgba, 2, 1)[0];
        assert_eq!((r, g, b), (255.0, 0.0, 0.0));
        assert!((a - 0.25).abs() < 1e-9);
        // The same size is the same picture.
        assert_eq!(shrink(&rgba, 2, 2)[0], [255.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn only_the_corners_are_rounded() {
        let depth = |x, y| depth((x, y), (200.0, 34.0), 8.0);
        assert!(depth(0.5, 0.5) < 0.0 && depth(100.0, 17.0) > 0.0);
    }
}
