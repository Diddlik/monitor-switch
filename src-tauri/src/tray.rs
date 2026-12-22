//! Tray-Symbol mit Menü.

use tauri::menu::{CheckMenuItem, CheckMenuItemBuilder, MenuBuilder, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use crate::{autostart, in_background, update, window, AppState};

struct TrayItems {
    pause: CheckMenuItem<Wry>,
    autostart: CheckMenuItem<Wry>,
}

pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let german = crate::language() == "de";
    let text = |de: &'static str, en: &'static str| if german { de } else { en };
    let item = |id: &str, label: &str| MenuItemBuilder::with_id(id, label).build(app);
    let pause =
        CheckMenuItemBuilder::with_id("pause", text("Automatik pausieren", "Pause automation"))
            .build(app)?;
    let start = CheckMenuItemBuilder::with_id(
        "autostart",
        text("Mit Windows starten", "Start with Windows"),
    )
    .checked(autostart::is_enabled(app))
    .build(app)?;
    let menu = MenuBuilder::new(app)
        .item(&item(
            "open",
            text("Monitor Switch öffnen", "Open Monitor Switch"),
        )?)
        .item(&item("settings", text("Einstellungen", "Settings"))?)
        .separator()
        .item(&item(
            "activate-all",
            text("Alle Monitore aktivieren", "Activate all monitors"),
        )?)
        .item(&pause)
        .item(&start)
        .separator()
        .item(&item("quit", text("Beenden", "Quit"))?)
        .build()?;
    app.manage(update::UpdateState::new(menu.clone(), german));
    app.manage(TrayItems {
        pause,
        autostart: start,
    });

    let mut tray = TrayIconBuilder::with_id("main-tray")
        .tooltip("Monitor Switch")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| on_menu(app, event.id().as_ref()))
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                window::toggle_popup(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

fn on_menu(app: &AppHandle, id: &str) {
    match id {
        "open" => window::show_popup(app),
        "settings" => window::open_settings(app),
        "activate-all" => in_background(app, |core| core.desktop.activate_all()),
        // Bei beiden Haken hat Windows schon umgeschaltet.
        "pause" => {
            let paused = app.state::<TrayItems>().pause.is_checked().unwrap_or(false);
            app.state::<AppState>().core.automation.set_paused(paused);
            crate::refresh(app);
        }
        "autostart" => {
            let items = app.state::<TrayItems>();
            autostart::set_enabled(app, items.autostart.is_checked().unwrap_or(false));
            sync(app);
        }
        "update" => update::run(app),
        "quit" => app.exit(0),
        _ => {}
    }
}

/// Gleicht die Haken mit dem tatsächlichen Stand ab.
pub fn sync(app: &AppHandle) {
    let Some(items) = app.try_state::<TrayItems>() else {
        return;
    };
    let paused = app.state::<AppState>().core.automation.is_paused();
    let _ = items.pause.set_checked(paused);
    let _ = items.autostart.set_checked(autostart::is_enabled(app));
}
