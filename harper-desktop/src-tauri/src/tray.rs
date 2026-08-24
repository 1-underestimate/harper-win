use std::time::Duration;

use tauri::image::Image;
use tauri::tray::TrayIconBuilder;
use tokio::time::sleep;
use tracing::error;

use tauri::menu::{Menu, MenuBuilder};
use tauri::{AppHandle, Manager, Runtime, State};
use tokio::runtime::Runtime as AsyncRuntime;

use crate::highlighter_service::HighlighterService;
use crate::windows::{open_issue_report, show_editor_window, show_settings_window};

/// Defines the layout of the tray menu.
fn tray_menu<R: Runtime, M: Manager<R>>(manager: &M) -> tauri::Result<Menu<R>> {
    MenuBuilder::new(manager)
        .text("toggle-service", "Toggle Service")
        .text("open-editor", "Open Editor")
        .text("settings", "Settings")
        .text("report-issue", "Report Issue")
        .text("quit", "Quit")
        .build()
}

pub fn set_up_tray_menu(app: &AppHandle) -> tauri::Result<()> {
    let highlighter_service: State<HighlighterService> = app.state();
    let async_runtime: State<AsyncRuntime> = app.state();

    let tray_icon = TrayIconBuilder::new()
        .icon(menu_bar_icon(highlighter_service.is_running())?)
        .menu(&tray_menu(app)?)
        .on_menu_event(move |app, event| {
            let event_id = event.id().0.as_str();

            match event_id {
                "toggle-service" => {
                    let service: State<HighlighterService> = app.state();

                    let _ = service
                        .toggle()
                        .inspect_err(|err| error!("Could not toggle highlighter: {err}"));
                }
                "open-editor" => {
                    let _ = show_editor_window(app)
                        .inspect_err(|err| error!("Could not open the editor window: {err}"));
                }
                "settings" => {
                    let _ = show_settings_window(app)
                        .inspect_err(|err| error!("Could not open the settings window: {err}"));
                }
                "report-issue" => open_issue_report(app),
                "quit" => app.exit(0),
                _ => error!("Encountered unexpected event: `{event_id}`"),
            };
        })
        .build(app)?;

    let app = app.clone();
    async_runtime.spawn(async move {
        loop {
            sleep(Duration::from_millis(250)).await;

            {
                let highlighter_service: State<HighlighterService> = app.state();
                let is_running = highlighter_service.is_running();

                let Ok(new_icon) = menu_bar_icon(is_running) else {
                    error!("Unable to generate new menu bar icon.");
                    continue;
                };

                let _ = tray_icon
                    .set_icon(Some(new_icon))
                    .inspect_err(|err| error!("Unable to set new icon: {err}"));
            }
        }
    });

    Ok(())
}

fn service_status_color(is_running: bool) -> [u8; 4] {
    match is_running {
        true => [34, 197, 94, 255],
        false => [239, 68, 68, 255],
    }
}

pub fn menu_bar_icon(is_running: bool) -> tauri::Result<Image<'static>> {
    // macOS renders the template glyph itself. On Windows the taskbar theme decides: the same
    // black-on-transparent glyph looks native on a light taskbar but disappears on a dark one,
    // where the colored logo is used instead. The caller refreshes this icon on a short interval,
    // so a theme change is picked up without a restart.
    #[cfg(not(windows))]
    let icon_bytes: &[u8] = include_bytes!("../icons/menu-bar-icon.png");
    #[cfg(windows)]
    let icon_bytes: &[u8] = if taskbar_uses_light_theme() {
        include_bytes!("../icons/menu-bar-icon.png")
    } else {
        include_bytes!("../icons/32x32.png")
    };

    let icon = Image::from_bytes(icon_bytes)?;
    let width = icon.width();
    let height = icon.height();
    let mut rgba = icon.rgba().to_vec();

    draw_status_line(&mut rgba, width, height, service_status_color(is_running));

    Ok(Image::new_owned(rgba, width, height))
}

/// Whether the Windows taskbar is using the light theme.
#[cfg(windows)]
fn taskbar_uses_light_theme() -> bool {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;

    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;

    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };

    status == ERROR_SUCCESS && value == 1
}

fn draw_status_line(rgba: &mut [u8], width: u32, height: u32, color: [u8; 4]) {
    let line_height = (height.min(width) / 14).max(3);
    let start_y = height.saturating_sub(line_height);

    for y in start_y..height {
        for x in 0..width {
            let index = ((y * width + x) * 4) as usize;
            rgba[index..index + 4].copy_from_slice(&color);
        }
    }
}
