//! The icon in the notification area, which keeps the app and its index
//! running after the last window closes.

use crate::windows;
use folderai_core::platform;
use folderai_core::settings::{Language, Settings};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Result};

const ID: &str = "folderai";
/// Started at sign-in, so it opens no window.
pub const BACKGROUND: &str = "--background";

/// Starts the app in the notification area when the user signs in, or no
/// longer does. Written at every start, so that it follows the app if it moves.
pub fn run_at_login(on: bool) -> folderai_core::Result<()> {
    let command = std::env::current_exe().map(|exe| format!("\"{}\" {BACKGROUND}", exe.display()))?;
    platform::run_at_login("FolderAI", on.then_some(&*command))
}

/// Shows the icon, in the language of the settings, or takes it away.
pub fn sync(app: &AppHandle, settings: &Settings) -> Result<()> {
    app.remove_tray_by_id(ID);
    if !settings.tray {
        return Ok(());
    }
    let korean = match settings.language {
        Language::Ko => true,
        Language::En => false,
        Language::System => platform::is_korean_system() != Some(false),
    };
    let (open, window, quit) = if korean { ("열기", "새 창", "끝내기") } else { ("Open", "New window", "Quit") };
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "open", open, true, None::<&str>)?,
            &MenuItem::with_id(app, "window", window, true, None::<&str>)?,
            &MenuItem::with_id(app, "quit", quit, true, None::<&str>)?,
        ],
    )?;
    let mut tray = TrayIconBuilder::with_id(ID)
        .tooltip("FolderAI")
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
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app).map(drop)
}
