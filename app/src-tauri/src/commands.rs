//! Commands invoked from the frontend (`invoke("name", args)`).

use std::path::PathBuf;

use engine::{
    NewTask, ProgressSnapshot, QueueId, QueueInfo, TaskId, TaskInfo,
    category::{self, Category},
    settings::Settings,
};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::AppState;

/// Errors cross the IPC boundary as plain strings.
type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[tauri::command]
pub fn get_tasks(state: State<'_, AppState>) -> CmdResult<Vec<TaskInfo>> {
    state.manager.tasks().map_err(err)
}

#[derive(Serialize)]
pub struct TaskProgress {
    pub id: TaskId,
    #[serde(flatten)]
    pub progress: ProgressSnapshot,
}

/// Live progress of all running tasks (the UI polls this a few times a second).
#[tauri::command]
pub fn get_progress(state: State<'_, AppState>) -> Vec<TaskProgress> {
    state
        .manager
        .all_progress()
        .into_iter()
        .map(|(id, progress)| TaskProgress { id, progress })
        .collect()
}

#[derive(Serialize)]
pub struct ProbeResult {
    #[serde(flatten)]
    pub info: engine::RemoteInfo,
    pub resumable: bool,
    pub category: String,
    pub suggested_dir: PathBuf,
}

#[tauri::command]
pub async fn probe_url(
    state: State<'_, AppState>,
    url: String,
    headers: Option<Vec<(String, String)>>,
) -> CmdResult<ProbeResult> {
    let info = state
        .manager
        .engine()
        .probe(&url, &headers.unwrap_or_default())
        .await
        .map_err(err)?;
    let (rules, default_dir) = {
        let s = state.settings.read().map_err(err)?;
        (s.categories.clone(), s.download_dir.clone())
    };
    let cat = category::classify(&rules, &info.filename).to_string();
    Ok(ProbeResult {
        resumable: info.resumable(),
        suggested_dir: category::dir_for(&rules, &cat, &default_dir),
        category: cat,
        info,
    })
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AddTask {
    pub url: String,
    pub dir: Option<PathBuf>,
    pub file_name: Option<String>,
    pub category: Option<String>,
    pub connections: Option<usize>,
    pub queue: Option<QueueId>,
    #[serde(default = "yes")]
    pub start: bool,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
}

fn yes() -> bool {
    true
}

#[tauri::command]
pub fn add_task(state: State<'_, AppState>, task: AddTask) -> CmdResult<TaskId> {
    add_task_to(&state, task)
}

/// Shared by the `add_task` command and browser captures.
pub fn add_task_to(state: &AppState, task: AddTask) -> CmdResult<TaskId> {
    let s = state.settings.read().map_err(err)?.clone();
    let name = task
        .file_name
        .clone()
        .or_else(|| category::guess_name(&task.url))
        .unwrap_or_default();
    let cat = task
        .category
        .clone()
        .unwrap_or_else(|| category::classify(&s.categories, &name).to_string());
    let dir = task
        .dir
        .unwrap_or_else(|| category::dir_for(&s.categories, &cat, &s.download_dir));
    let mut nt = NewTask::new(task.url, dir);
    nt.file_name = task.file_name.filter(|n| !n.trim().is_empty());
    nt.category = Some(cat);
    nt.connections = task.connections.unwrap_or(s.connections);
    nt.queue = task.queue.unwrap_or(engine::DEFAULT_QUEUE);
    nt.paused = !task.start;
    nt.headers = task.headers;
    state.manager.add(nt).map_err(err)
}

#[tauri::command]
pub async fn pause_task(state: State<'_, AppState>, id: TaskId) -> CmdResult<()> {
    state.manager.pause(id).await.map_err(err)
}

#[tauri::command]
pub fn resume_task(state: State<'_, AppState>, id: TaskId) -> CmdResult<()> {
    state.manager.resume(id).map_err(err)
}

#[tauri::command]
pub async fn remove_task(
    state: State<'_, AppState>,
    id: TaskId,
    delete_file: bool,
) -> CmdResult<()> {
    state.manager.remove(id, delete_file).await.map_err(err)
}

#[tauri::command]
pub async fn refresh_task_url(
    state: State<'_, AppState>,
    id: TaskId,
    url: String,
) -> CmdResult<()> {
    state.manager.refresh_url(id, &url).await.map_err(err)
}

#[tauri::command]
pub fn set_task_rate_limit(state: State<'_, AppState>, id: TaskId, bps: u64) -> CmdResult<()> {
    state.manager.set_task_rate_limit(id, bps).map_err(err)
}

#[tauri::command]
pub fn set_task_category(
    state: State<'_, AppState>,
    id: TaskId,
    category: String,
) -> CmdResult<()> {
    state.manager.set_category(id, &category).map_err(err)
}

#[tauri::command]
pub fn move_task(
    state: State<'_, AppState>,
    id: TaskId,
    queue: QueueId,
    index: usize,
) -> CmdResult<()> {
    state.manager.move_task(id, queue, index).map_err(err)
}

#[tauri::command]
pub async fn pause_all(state: State<'_, AppState>) -> CmdResult<()> {
    state.manager.pause_all().await.map_err(err)
}

#[tauri::command]
pub fn resume_all(state: State<'_, AppState>) -> CmdResult<()> {
    state.manager.resume_all().map_err(err)
}

#[tauri::command]
pub fn get_queues(state: State<'_, AppState>) -> CmdResult<Vec<QueueInfo>> {
    state.manager.queues().map_err(err)
}

#[tauri::command]
pub fn create_queue(
    state: State<'_, AppState>,
    name: String,
    max_concurrent: usize,
) -> CmdResult<QueueId> {
    state
        .manager
        .create_queue(&name, max_concurrent)
        .map_err(err)
}

#[tauri::command]
pub fn set_queue_limit(
    state: State<'_, AppState>,
    id: QueueId,
    max_concurrent: usize,
) -> CmdResult<()> {
    state
        .manager
        .set_queue_limit(id, max_concurrent)
        .map_err(err)
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> CmdResult<Settings> {
    Ok(state.settings.read().map_err(err)?.clone())
}

/// Save and apply settings. Global speed limit, categories and the main
/// queue's concurrency apply immediately; the per-host limit after restart.
#[tauri::command]
pub fn save_settings(state: State<'_, AppState>, mut settings: Settings) -> CmdResult<Settings> {
    settings.normalize();
    settings.save(&crate::paths::settings_path()).map_err(err)?;
    let m = &state.manager;
    m.engine()
        .global_limit()
        .set_rate(settings.global_rate_limit);
    m.set_categories(settings.categories.clone());
    m.set_queue_limit(engine::DEFAULT_QUEUE, settings.max_concurrent_downloads)
        .map_err(err)?;
    *state.settings.write().map_err(err)? = settings.clone();
    Ok(settings)
}

#[tauri::command]
pub fn default_categories() -> Vec<Category> {
    category::defaults()
}

/// Existing tasks for the same URL (shown as a warning in the new-task dialog).
#[tauri::command]
pub fn find_duplicates(state: State<'_, AppState>, url: String) -> CmdResult<Vec<TaskInfo>> {
    let ids = state.manager.find_duplicates(&url, None).map_err(err)?;
    Ok(ids
        .into_iter()
        .filter_map(|id| state.manager.task(id).ok().flatten())
        .collect())
}

fn target_of(state: &State<'_, AppState>, id: TaskId) -> CmdResult<PathBuf> {
    state
        .manager
        .task(id)
        .map_err(err)?
        .and_then(|t| t.target)
        .ok_or_else(|| "file not known yet".to_string())
}

fn open_with(args: &[&std::ffi::OsStr]) -> CmdResult<()> {
    let cmd = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(cmd)
        .args(args)
        .spawn()
        .map(|_| ())
        .map_err(err)
}

#[tauri::command]
pub fn open_file(state: State<'_, AppState>, id: TaskId) -> CmdResult<()> {
    let p = target_of(&state, id)?;
    open_with(&[p.as_os_str()])
}

/// Show the file in Finder.
#[tauri::command]
pub fn reveal_file(state: State<'_, AppState>, id: TaskId) -> CmdResult<()> {
    let p = target_of(&state, id)?;
    if cfg!(target_os = "macos") {
        open_with(&["-R".as_ref(), p.as_os_str()])
    } else {
        let dir = p.parent().map(|d| d.to_path_buf()).unwrap_or(p);
        open_with(&[dir.as_os_str()])
    }
}
