//! Menu bar icon: shows the total speed, pause/resume all, quit (SPEC §7).

use std::time::Duration;

use tauri::{
    AppHandle, Manager,
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
};

use crate::AppState;

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "Show YDM", true, None::<&str>)?;
    let pause = MenuItem::with_id(app, "pause_all", "Pause All", true, None::<&str>)?;
    let resume = MenuItem::with_id(app, "resume_all", "Resume All", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit YDM", true, Some("CmdOrCtrl+Q"))?;
    let menu = Menu::with_items(
        app,
        &[
            &show,
            &PredefinedMenuItem::separator(app)?,
            &pause,
            &resume,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;
    let icon = Image::from_bytes(include_bytes!("../icons/tray.png"))?;
    let tray = TrayIconBuilder::with_id("ydm")
        .icon_templated(icon)
        .menu(&menu)
        .show_menu_on_left_click(true)
        .tooltip("YDM")
        .on_menu_event(|app, event| {
            let m = app.state::<AppState>().manager.clone();
            match event.id.as_ref() {
                "show" => crate::show_main_window(app),
                "pause_all" => {
                    tauri::async_runtime::spawn(async move {
                        if let Err(e) = m.pause_all().await {
                            tracing::warn!(error = %e, "pause all failed");
                        }
                    });
                }
                "resume_all" => {
                    if let Err(e) = m.resume_all() {
                        tracing::warn!(error = %e, "resume all failed");
                    }
                }
                "quit" => app.exit(0),
                _ => {}
            }
        })
        .build(app)?;

    // Update the title next to the icon with the total speed once a second.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut last: Option<u64> = None;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let m = app.state::<AppState>().manager.clone();
            let progress = m.all_progress();
            let total: u64 = progress.iter().map(|(_, p)| p.downloaded).sum();
            let speed = last.map(|l| total.saturating_sub(l)).unwrap_or(0);
            last = Some(total);
            let title = if progress.is_empty() {
                None
            } else {
                Some(format_speed(speed))
            };
            let _ = tray.set_title(title.as_deref());
        }
    });
    Ok(())
}

fn format_speed(bps: u64) -> String {
    let b = bps as f64;
    if b >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", b / 1024.0 / 1024.0)
    } else if b >= 1024.0 {
        format!("{:.0} KB/s", b / 1024.0)
    } else {
        format!("{bps} B/s")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn speeds() {
        assert_eq!(super::format_speed(0), "0 B/s");
        assert_eq!(super::format_speed(2048), "2 KB/s");
        assert_eq!(super::format_speed(3 * 1024 * 1024 / 2), "1.5 MB/s");
    }
}
