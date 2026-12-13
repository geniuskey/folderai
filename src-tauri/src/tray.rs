//! The icon in the notification area, which keeps the app and its index
//! running after the last window closes.

use crate::windows;
use folderai_core::platform;
use folderai_core::settings::{Language, Settings};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Result};

const ID: &str = "folderai";
/// Started at sign-in, so it opens no window. The Store edition is started
/// by its package's startup task instead, without it.
pub const BACKGROUND: &str = "--background";

/// Starts the app in the notification area when the user signs in, or no
/// longer does. Written at every start, so that it follows the app if it moves.
#[cfg(windows)]
pub fn run_at_login(on: bool) -> folderai_core::Result<()> {
    let command = std::env::current_exe().map(|exe| format!("\"{}\" {BACKGROUND}", exe.display()))?;
    platform::run_at_login("FolderAI", on.then_some(&*command))
}

/// A launch agent on macOS, an autostart entry on Linux. An AppImage is
/// started from its own file, as what runs is a copy mounted for the session.
#[cfg(not(windows))]
pub fn run_at_login(on: bool) -> folderai_core::Result<()> {
    let exe = std::env::var_os("APPIMAGE").map(std::path::PathBuf::from).filter(|p| p.is_absolute());
    let exe = match exe {
        Some(image) => image,
        None => std::env::current_exe()?,
    };
    platform::run_at_login("FolderAI", on.then_some((exe.as_path(), BACKGROUND)))
}

/// Makes Win+E and the taskbar's File Explorer open this app, or gives them
/// back. Written at every start, so that it follows the app if it moves.
pub fn take_explorer(on: bool) -> folderai_core::Result<()> {
    let command = std::env::current_exe().map(|exe| format!("\"{}\"", exe.display()))?;
    platform::take_explorer(on.then_some(&*command))
}

/// Registers the key that brings the app up from anywhere, in place of any
/// registered before. False if another program has it, or it is not a key.
pub fn set_hotkey(app: &AppHandle, keys: &str) -> bool {
    use std::str::FromStr;
    use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};
    let shortcuts = app.global_shortcut();
    let _ = shortcuts.unregister_all();
    let keys = keys.trim();
    keys.is_empty() || Shortcut::from_str(keys).is_ok_and(|s| shortcuts.register(s).is_ok())
}

/// Whether what the app says outside its windows is in Korean.
pub fn korean(settings: &Settings) -> bool {
    match settings.language {
        Language::Ko => true,
        Language::En => false,
        Language::System => platform::is_korean_system().unwrap_or(false),
    }
}

/// Whether the icon is shown, which keeps the app running without windows.
/// Without it, nothing would be left to bring the app back.
pub fn on(settings: &Settings) -> bool {
    settings.tray && available()
}

/// The library that Linux desktops show the icon with, which Tauri loads when
/// the icon is made and panics without. Flatpak's GNOME runtime has none.
#[cfg(all(unix, not(target_os = "macos")))]
fn available() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOUND.get_or_init(|| {
        // The names libappindicator-sys tries.
        ["libayatana-appindicator3.so.1", "libappindicator3.so.1", "libayatana-appindicator3.so", "libappindicator3.so"]
            .into_iter()
            .any(|name| {
                let name = std::ffi::CString::new(name).expect("no nul");
                // SAFETY: a library's name; it is closed again at once.
                let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
                !handle.is_null() && unsafe { libc::dlclose(handle) } == 0
            })
    })
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn available() -> bool {
    true
}

/// Shows the icon, in the language of the settings, or takes it away.
pub fn sync(app: &AppHandle, settings: &Settings) -> Result<()> {
    app.remove_tray_by_id(ID);
    if !on(settings) {
        return Ok(());
    }
    let (open, window, quit) = if korean(settings) { ("열기", "새 창", "끝내기") } else { ("Open", "New window", "Quit") };
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "open", open, true, None::<&str>)?,
            &MenuItem::with_id(app, "window", window, true, None::<&str>)?,
            &MenuItem::with_id(app, "quit", quit, true, None::<&str>)?,
        ],
    )?;
    let mut tray = TrayIconBuilder::with_id(ID)
        .tooltip(&app.config().app.windows[0].title)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => windows::reveal(app),
            "window" => windows::open_new(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                windows::reveal(tray.app_handle());
            }
        });
    if let Some(icon) = small_icon().or_else(|| app.default_window_icon().cloned()) {
        tray = tray.icon(icon);
    }
    tray.build(app).map(drop)
}

/// The layer of the app icon drawn for the notification area's size. The
/// default window icon is the 256 px layer, which goes soft when shrunk.
fn small_icon() -> Option<Image<'static>> {
    let dir = ico::IconDir::read(std::io::Cursor::new(include_bytes!("../icons/icon.ico"))).ok()?;
    let want = small_icon_size();
    let entries = dir.entries().iter();
    let entry = entries.clone().filter(|e| e.width() >= want).min_by_key(|e| e.width()).or_else(|| entries.max_by_key(|e| e.width()))?;
    let image = entry.decode().ok()?;
    Some(Image::new_owned(image.rgba_data().to_vec(), image.width(), image.height()))
}

#[cfg(windows)]
fn small_icon_size() -> u32 {
    use ::windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON};
    unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16) as u32
}

#[cfg(not(windows))]
fn small_icon_size() -> u32 {
    32
}
