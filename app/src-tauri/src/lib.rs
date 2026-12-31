//! YDM desktop app: Tauri 2 shell around the engine's task manager.

mod browser;
mod clipboard;
mod commands;
mod i18n;
mod ipc;
mod logging;
mod paths;
mod power;
mod scheduler;
mod tray;
mod updater;

use std::sync::{Arc, Mutex, RwLock};

use engine::{
    DEFAULT_QUEUE, Engine, EngineConfig, Event, Manager, ManagerConfig, RetryPolicy, TaskStatus,
    settings::Settings,
};
use tauri::{Emitter, Manager as _, RunEvent, WindowEvent};
use tauri_plugin_notification::NotificationExt;

/// Shared app state, available to commands via `State<AppState>`.
pub struct AppState {
    pub manager: Manager,
    pub settings: RwLock<Settings>,
    pub secrets: Option<Arc<dyn engine::auth::SecretStore>>,
    /// Browser captures waiting for the "new download" dialog.
    pub captures: Mutex<Vec<browser::Capture>>,
}

fn build_manager(
    settings: &Settings,
    proxy: engine::ProxySettings,
    secrets: Option<Arc<dyn engine::auth::SecretStore>>,
) -> engine::Result<Manager> {
    let engine = Engine::new(EngineConfig {
        max_connections_per_host: settings.max_connections_per_host,
        global_rate_limit: settings.global_rate_limit,
        proxy,
        ..EngineConfig::default()
    })?;
    engine.set_multipath(settings.multipath);
    let cfg = ManagerConfig {
        retry: RetryPolicy {
            max_retries: settings.max_retries,
            ..RetryPolicy::default()
        },
        ..ManagerConfig::default()
    };
    let m = Manager::open_with_store(&paths::db_path(), engine, cfg, secrets)?;
    m.set_categories(settings.categories.clone());
    m.set_ffmpeg(settings.ffmpeg());
    m.set_ytdlp(settings.ytdlp());
    m.set_queue_limit(DEFAULT_QUEUE, settings.max_concurrent_downloads)?;
    Ok(m)
}

/// Match the native window chrome (title bar, sidebar material) to the
/// appearance setting. The page follows too, through `prefers-color-scheme`.
pub fn apply_theme(app: &tauri::AppHandle, appearance: &engine::settings::Appearance) {
    use engine::settings::Appearance;
    let theme = match appearance {
        Appearance::System => None,
        Appearance::Light => Some(tauri::Theme::Light),
        Appearance::Dark => Some(tauri::Theme::Dark),
    };
    if let Some(w) = app.get_webview_window("main")
        && let Err(e) = w.set_theme(theme)
    {
        tracing::warn!(error = %e, "could not set the window theme");
    }
}

pub fn show_main_window(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// Forward manager events to the UI and post system notifications.
fn forward_events(app: tauri::AppHandle, manager: Manager) {
    let mut rx = manager.subscribe();
    tauri::async_runtime::spawn(async move {
        loop {
            let ev = match rx.recv().await {
                Ok(ev) => ev,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            };
            let _ = app.emit("task-event", &ev);
            if let Event::Status { id, status, error } = &ev {
                notify(&app, &manager, *id, *status, error.as_deref());
            }
        }
    });
}

fn notify(
    app: &tauri::AppHandle,
    manager: &Manager,
    id: engine::TaskId,
    status: TaskStatus,
    error: Option<&str>,
) {
    let (on_done, on_err, lang) = app
        .state::<AppState>()
        .settings
        .read()
        .map(|s| {
            (
                s.notify_on_complete,
                s.notify_on_error,
                i18n::resolve(&s.language),
            )
        })
        .unwrap_or((true, true, i18n::Lang::En));
    let tr = |t| i18n::tr(lang, t);
    let name = manager
        .task(id)
        .ok()
        .flatten()
        .and_then(|t| {
            t.target
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        })
        .unwrap_or_else(|| format!("#{id}"));
    let (title, body) = match status {
        TaskStatus::Completed if on_done => (tr(i18n::Text::Completed), name),
        TaskStatus::Failed if on_err => (
            tr(i18n::Text::Failed),
            format!("{name}: {}", error.unwrap_or_default()),
        ),
        TaskStatus::NeedsRefresh if on_err => (
            tr(i18n::Text::Expired),
            format!("{name}: {}", tr(i18n::Text::ExpiredBody)),
        ),
        _ => return,
    };
    let _ = app.notification().builder().title(title).body(body).show();
}

pub fn run() {
    let _log_guard = logging::init();
    tracing::info!(version = engine::VERSION, "YDM starting");

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(updater::plugin())
        .setup(|app| {
            let secrets = engine::vault::system_store(&paths::db_path());
            let (settings, proxy) = match Settings::load_protected(&paths::settings_path(), secrets.as_deref()) {
                Ok(pair) => pair,
                Err(_) => {
                    // A broken proxy must not silently route queued requests directly.
                    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.hide();
                    }
                    let handle = app.handle().clone();
                    app.dialog().message(format!(
                        "YDM 无法安全读取设置。请解锁系统密钥库并检查代理设置后重试。没有启动下载。\n\nUnlock the system credential store and check proxy settings, then reopen YDM. Downloads have not started.\n{}",
                        paths::settings_path().display()
                    )).kind(MessageDialogKind::Error).show(move |_| handle.exit(1));
                    return Ok(());
                }
            };
            let manager = tauri::async_runtime::block_on(async { build_manager(&settings, proxy, secrets.clone()) })?;
            apply_theme(app.handle(), &settings.appearance);
            app.manage(AppState {
                manager: manager.clone(),
                secrets,
                settings: RwLock::new(settings),
                captures: Mutex::new(Vec::new()),
            });
            app.manage(scheduler::Pending::default());
            if let Err(e) = browser::repair() {
                tracing::warn!(error = %e, "could not install browser integration");
            }
            browser::start_ipc(app.handle());
            if let Err(e) = tray::create(app.handle()) {
                tracing::warn!(error = %e, "system tray unavailable");
            }
            forward_events(app.handle().clone(), manager.clone());
            power::spawn(manager);
            scheduler::spawn(app.handle().clone());
            clipboard::spawn(app.handle().clone());
            updater::check_on_startup(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            // Some Linux desktops silently hide status icons. Keep close usable there.
            if let WindowEvent::CloseRequested { api, .. } = event
                && !cfg!(target_os = "linux")
                && window.app_handle().tray_by_id("ydm").is_some()
            {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_tasks,
            commands::get_progress,
            commands::probe_url,
            commands::add_task,
            commands::pause_task,
            commands::resume_task,
            commands::remove_task,
            commands::preview_refresh,
            commands::refresh_task_url,
            commands::restart_task,
            commands::set_task_rate_limit,
            commands::set_task_category,
            commands::move_task,
            commands::pause_all,
            commands::resume_all,
            commands::move_task_before,
            commands::start_queue,
            commands::stop_queue,
            commands::get_queues,
            commands::create_queue,
            commands::rename_queue,
            commands::delete_empty_queue,
            commands::set_queue_limit,
            commands::get_settings,
            commands::network_links,
            commands::save_settings,
            commands::find_duplicates,
            commands::open_file,
            commands::reveal_file,
            commands::default_categories,
            browser::browser_integration_status,
            browser::repair_browser_integration,
            browser::take_captures,
            browser::cancel_capture,
            browser::submit_capture,
            browser::refresh_capture,
            commands::inspect_media,
            commands::ffmpeg_status,
            commands::expand_batch,
            commands::add_batch,
            commands::grab_site,
            commands::file_exists,
            scheduler::cancel_power_action,
            updater::check_update,
            updater::install_update,
        ])
        .build(tauri::generate_context!());

    let app = match app {
        Ok(a) => a,
        Err(e) => {
            tracing::error!(error = %e, "failed to start");
            eprintln!("YDM failed to start: {e}");
            std::process::exit(1);
        }
    };
    app.run(|handle, event| match event {
        // Clicking the Dock icon brings the window back.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => show_main_window(handle),
        RunEvent::Exit => {
            if let Some(state) = handle.try_state::<AppState>() {
                tauri::async_runtime::block_on(state.manager.shutdown());
            }
            tracing::info!("YDM stopped");
        }
        _ => {}
    });
}
