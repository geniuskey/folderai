//! The tab next to the pointer while it is dragged. A plain window, because a
//! webview would take too long to appear. It is only a picture: it takes no
//! focus and no clicks, and nothing finds it under the pointer. All of this
//! must run on one thread.

pub use imp::Preview;

/// Everything it is drawn from. It is only drawn again when this changes.
#[derive(PartialEq)]
pub struct Look {
    pub title: String,
    pub dark: bool,
    pub scale: f64,
}

/// How far a point is inside a rounded box, in pixels. Negative outside.
#[cfg(any(windows, test))]
fn depth((x, y): (f64, f64), (width, height): (f64, f64), radius: f64) -> f64 {
    let dx = (x - width / 2.0).abs() - (width / 2.0 - radius);
    let dy = (y - height / 2.0).abs() - (height / 2.0 - radius);
    radius - dx.max(0.0).hypot(dy.max(0.0)) - dx.max(dy).min(0.0)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows::core::{w, Result, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;

    // In CSS pixels.
    const BOX: (f64, f64) = (200.0, 34.0);
    const FROM_POINTER: f64 = 12.0;
    const RADIUS: f64 = 8.0;
    const PADDING: f64 = 12.0;
    const FONT: f64 = 12.0;

    const OPACITY: f64 = 0.92;

    pub struct Preview {
        window: HWND,
        look: Option<Look>,
    }

    impl Preview {
        pub fn new() -> Result<Self> {
            unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
                if message == WM_NCHITTEST {
                    return LRESULT(HTTRANSPARENT as isize);
                }
                unsafe { DefWindowProcW(window, message, w, l) }
            }

            unsafe {
                let module = GetModuleHandleW(None)?.into();
                let class = WNDCLASSW {
                    lpfnWndProc: Some(procedure),
                    hInstance: module,
                    lpszClassName: w!("FolderaiTabPreview"),
                    ..Default::default()
                };
                // Fails if an earlier preview has registered it.
                RegisterClassW(&class);
                let window = CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class.lpszClassName,
                    PCWSTR::null(),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(module),
                    None,
                )?;
                Ok(Self { window, look: None })
            }
        }

        /// Shows or moves it next to a point on the screen.
        pub fn show(&mut self, look: Look, (x, y): (i32, i32)) -> Result<()> {
            let offset = (FROM_POINTER * look.scale).round() as i32;
            let at = POINT { x: x + offset, y: y + offset };
            unsafe {
                if self.look.as_ref() == Some(&look) {
                    let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
                    return SetWindowPos(self.window, None, at.x, at.y, 0, 0, flags);
                }
                let dc = CreateCompatibleDC(None);
                let drawn = draw(self.window, dc, &look, at);
                let _ = DeleteDC(dc);
                drawn?;
                let _ = ShowWindow(self.window, SW_SHOWNOACTIVATE);
            }
            self.look = Some(look);
            Ok(())
        }
    }

    impl Drop for Preview {
        fn drop(&mut self) {
            let _ = unsafe { DestroyWindow(self.window) };
        }
    }

    unsafe fn draw(window: HWND, dc: HDC, look: &Look, at: POINT) -> Result<()> {
        let px = |css: f64| (css * look.scale).round() as i32;
        let (width, height) = (px(BOX.0), px(BOX.1));
        let [surface, ink, edge]: [u8; 3] = if look.dark { [0x2c, 0xff, 0x5a] } else { [0xf8, 0x1a, 0xc4] };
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
        unsafe {
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let font = CreateFontW(
                -px(FONT),
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                // ClearType would have to know what is behind the window.
                ANTIALIASED_QUALITY,
                u32::from(DEFAULT_PITCH.0),
                w!("Segoe UI"),
            );
            let before = [SelectObject(dc, bitmap.into()), SelectObject(dc, font.into())];
            let pixels = std::slice::from_raw_parts_mut(bits.cast::<[u8; 4]>(), (width * height) as usize);
            pixels.fill([surface; 4]);
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(u32::from(ink) * 0x01_01_01));
            let mut title = HSTRING::from(&look.title).to_vec();
            if !title.is_empty() {
                let mut text = RECT { left: px(PADDING), top: 0, right: width - px(PADDING), bottom: height };
                let format = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX;
                DrawTextW(dc, &mut title, &mut text, format);
            }
            let _ = GdiFlush();
            for (i, pixel) in pixels.iter_mut().enumerate() {
                let (x, y) = (i as i32 % width, i as i32 / width);
                let center = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                let depth = depth(center, (f64::from(width), f64::from(height)), RADIUS * look.scale);
                let border = (look.scale + 0.5 - depth).clamp(0.0, 1.0);
                let alpha = (depth + 0.5).clamp(0.0, 1.0) * OPACITY;
                for color in &mut pixel[..3] {
                    let mixed = f64::from(*color) * (1.0 - border) + f64::from(edge) * border;
                    *color = (mixed * alpha).round() as u8;
                }
                pixel[3] = (alpha * 255.0).round() as u8;
            }
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
                ..Default::default()
            };
            let size = SIZE { cx: width, cy: height };
            let from = POINT::default();
            let updated = UpdateLayeredWindow(
                window,
                None,
                Some(&at),
                Some(&size),
                Some(dc),
                Some(&from),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            for object in before {
                SelectObject(dc, object);
            }
            let _ = DeleteObject(font.into());
            let _ = DeleteObject(bitmap.into());
            updated
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub struct Preview;

    impl Preview {
        pub fn new() -> tauri::Result<Self> {
            Ok(Self)
        }

        pub fn show(&mut self, _look: Look, _at: (i32, i32)) -> tauri::Result<()> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_corners_are_rounded() {
        let depth = |x, y| depth((x, y), (200.0, 34.0), 8.0);
        assert_eq!([depth(100.0, 0.0), depth(100.0, 34.0), depth(0.0, 17.0)], [0.0; 3]);
        assert_eq!([depth(100.0, 17.0), depth(8.0, 8.0)], [17.0, 8.0]);
        assert!(depth(0.5, 0.5) < 0.0 && depth(199.5, 33.5) < 0.0);
        assert!(depth(3.0, 3.0) > 0.0);
    }
}
