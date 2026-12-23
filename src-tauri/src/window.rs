//! Popup am Tray und Einstellungsfenster.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{
    AppHandle, Emitter, Manager, Monitor, PhysicalPosition, PhysicalSize, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder,
};

use crate::AppState;

#[link(name = "user32")]
extern "system" {
    fn GetForegroundWindow() -> *mut std::ffi::c_void;
}

pub const POPUP: &str = "main";
const SETTINGS: &str = "settings";
const POPUP_WIDTH: f64 = 380.0;
/// Abstand zum Rand des Arbeitsbereichs.
const MARGIN: f64 = 12.0;
/// Ein Klick auf das Tray-Symbol nimmt dem Popup erst den Fokus. Kommt der
/// Klick so kurz danach an, soll es zu bleiben.
const CLICK_AFTER_BLUR: Duration = Duration::from_millis(300);
const FOCUS_SETTLES: Duration = Duration::from_millis(60);

pub struct PopupState {
    height: Mutex<f64>,
    hidden_at: Mutex<Option<Instant>>,
}

impl Default for PopupState {
    fn default() -> Self {
        Self {
            height: Mutex::new(420.0),
            hidden_at: Mutex::new(None),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Area {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

/// Größe und Position in echten Pixeln: unten rechts im Arbeitsbereich, bei einer
/// Taskleiste oben oben rechts.
fn place(work: Area, full: Area, scale: f64, height: f64) -> Area {
    let margin = (MARGIN * scale).round() as u32;
    let width = ((POPUP_WIDTH * scale).round() as u32).min(work.width);
    let height = ((height * scale).ceil() as u32).min(work.height.saturating_sub(2 * margin));
    let x = work.x + work.width.saturating_sub(width + margin) as i32;
    let taskbar_on_top = work.y > full.y;
    let y = if taskbar_on_top {
        work.y + margin as i32
    } else {
        work.y + work.height.saturating_sub(height + margin) as i32
    };
    Area {
        x,
        y,
        width,
        height,
    }
}

pub fn create_popup(app: &AppHandle) -> tauri::Result<()> {
    WebviewWindowBuilder::new(app, POPUP, WebviewUrl::default())
        .title("Monitor Switch")
        .inner_size(POPUP_WIDTH, 420.0)
        .decorations(false)
        .resizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .visible(false)
        .build()?;
    Ok(())
}

fn target(monitor: &Monitor, height: f64) -> Area {
    let work = monitor.work_area();
    let area = |position: PhysicalPosition<i32>, size: PhysicalSize<u32>| Area {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
    };
    place(
        area(work.position, work.size),
        area(*monitor.position(), *monitor.size()),
        monitor.scale_factor(),
        height,
    )
}

fn move_popup(app: &AppHandle) -> tauri::Result<()> {
    let Some(window) = app.get_webview_window(POPUP) else {
        return Ok(());
    };
    // Der Bildschirm, auf dem gerade geklickt wurde.
    let cursor = app.cursor_position()?;
    let monitor = match app.monitor_from_point(cursor.x, cursor.y)? {
        Some(monitor) => Some(monitor),
        None => app.primary_monitor()?,
    };
    let Some(monitor) = monitor else {
        return Ok(());
    };
    let height = *app
        .state::<PopupState>()
        .height
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    apply(&window, target(&monitor, height))
}

fn apply(window: &WebviewWindow, area: Area) -> tauri::Result<()> {
    // Erst auf den Bildschirm, dann die Größe: Windows rechnet beim Wechsel um.
    window.set_position(PhysicalPosition::new(area.x, area.y))?;
    window.set_size(PhysicalSize::new(area.width, area.height))?;
    // Links und rechts gehört ein unsichtbarer Rand zum Fenster.
    let outer = window.outer_size()?.width;
    let border = outer.saturating_sub(window.inner_size()?.width) / 2;
    window.set_position(PhysicalPosition::new(area.x - border as i32, area.y))
}

pub fn show_popup(app: &AppHandle) {
    if let Err(error) = move_popup(app) {
        eprintln!("popup: {error}");
    }
    if let Some(window) = app.get_webview_window(POPUP) {
        let _ = window.show();
        let _ = window.set_focus();
        if let Some(state) = app.try_state::<AppState>() {
            state.core.automation.check_now();
        }
        // Die Oberfläche lädt die Werte bei jedem Zeigen neu.
        let _ = app.emit("reload", ());
    }
}

pub fn hide_popup(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(POPUP) {
        if window.is_visible().unwrap_or(false) {
            let _ = window.hide();
            let state = app.state::<PopupState>();
            *state.hidden_at.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
        }
    }
}

pub fn lost_focus(app: &AppHandle) {
    #[cfg(debug_assertions)]
    if std::env::var_os("MONITOR_SWITCH_KEEP_OPEN").is_some() {
        return;
    }
    // Beim Start und beim Klick ins Fenster wandert der Fokus vom Rahmen in den
    // Inhalt. Das meldet Windows auch als Verlust, das Popup soll aber bleiben.
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(FOCUS_SETTLES);
        let focused = app
            .get_webview_window(POPUP)
            .and_then(|w| w.hwnd().ok())
            .is_some_and(|hwnd| hwnd.0 == unsafe { GetForegroundWindow() });
        if !focused {
            hide_popup(&app);
        }
    });
}

pub fn toggle_popup(app: &AppHandle) {
    let just_hidden = app
        .state::<PopupState>()
        .hidden_at
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .is_some_and(|at| at.elapsed() < CLICK_AFTER_BLUR);
    let visible = app
        .get_webview_window(POPUP)
        .is_some_and(|w| w.is_visible().unwrap_or(false));
    if visible {
        hide_popup(app);
    } else if !just_hidden {
        show_popup(app);
    }
}

/// Passt das Popup an die Höhe seines Inhalts an.
pub fn fit_popup(app: &AppHandle, height: f64) {
    if !height.is_finite() || height < 1.0 {
        return;
    }
    *app.state::<PopupState>()
        .height
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = height;
    let Some(window) = app.get_webview_window(POPUP) else {
        return;
    };
    // Beim Zeigen wird es ohnehin platziert. Offen bleibt es auf seinem Bildschirm.
    let resize = || -> tauri::Result<()> {
        let Some(monitor) = window.current_monitor()? else {
            return Ok(());
        };
        apply(&window, target(&monitor, height))
    };
    if window.is_visible().unwrap_or(false) {
        if let Err(error) = resize() {
            eprintln!("popup: {error}");
        }
    }
}

pub fn open_settings(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(SETTINGS) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let app = app.clone();
    // In einem eigenen Thread: Fenster in einem Ereignis zu bauen blockiert unter Windows.
    std::thread::spawn(move || {
        let title = if crate::language() == "de" {
            "Monitor Switch – Einstellungen"
        } else {
            "Monitor Switch – Settings"
        };
        let window = WebviewWindowBuilder::new(&app, SETTINGS, WebviewUrl::default())
            .title(title)
            .inner_size(560.0, 720.0)
            .min_inner_size(420.0, 400.0)
            .center()
            .build();
        if let Err(error) = window {
            eprintln!("settings window: {error}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: Area = Area {
        x: 0,
        y: 0,
        width: 5120,
        height: 2160,
    };

    #[test]
    fn sits_above_the_taskbar_at_every_scale() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let work = Area {
                height: 2160 - (48.0 * scale) as u32,
                ..FULL
            };
            let popup = place(work, FULL, scale, 500.0);
            let margin = (12.0 * scale) as i32;
            assert_eq!(popup.width, (380.0 * scale) as u32);
            assert_eq!(popup.height, (500.0 * scale) as u32);
            assert_eq!(popup.x + popup.width as i32 + margin, 5120);
            assert_eq!(popup.y + popup.height as i32 + margin, work.height as i32);
        }
    }

    #[test]
    fn sits_below_a_taskbar_on_top() {
        let work = Area {
            y: 48,
            height: 2112,
            ..FULL
        };
        assert_eq!(place(work, FULL, 1.0, 500.0).y, 60);
    }

    #[test]
    fn never_grows_beyond_the_screen() {
        let small = Area {
            x: -1280,
            y: 0,
            width: 1280,
            height: 600,
        };
        let popup = place(small, small, 1.0, 2000.0);
        assert_eq!(popup.height, 576);
        assert_eq!(popup.y, 12);
        assert_eq!(popup.x, -392);
    }
}
