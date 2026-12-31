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

/// Login entered in the "new download" dialog.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Login {
    pub origin: String,
    pub user: String,
    #[serde(default)]
    pub password: String,
}

fn request_origin(url: &str) -> CmdResult<String> {
    let parsed = engine::Url::parse(url).map_err(err)?;
    if !matches!(parsed.scheme(), "http" | "https" | "ftp") || !parsed.has_host() {
        return Err("invalid download origin".into());
    }
    Ok(parsed.origin().ascii_serialization())
}

impl Login {
    fn validate_origin(&self, url: &str) -> CmdResult<()> {
        if request_origin(url)? != self.origin {
            return Err("login belongs to a different origin".into());
        }
        Ok(())
    }

    fn credentials(self, url: &str) -> CmdResult<Option<engine::Credentials>> {
        self.validate_origin(url)?;
        Ok((!self.user.trim().is_empty())
            .then(|| engine::Credentials::new(self.user.trim(), self.password)))
    }
}

#[tauri::command]
pub async fn probe_url(
    state: State<'_, AppState>,
    url: String,
    headers: Option<Vec<(String, String)>>,
    login: Option<Login>,
) -> CmdResult<ProbeResult> {
    let info = state
        .manager
        .engine()
        .probe_auth(
            &url,
            &headers.unwrap_or_default(),
            login.map(|l| l.credentials(&url)).transpose()?.flatten(),
        )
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
    /// HLS/DASH video download.
    #[serde(default)]
    pub media: Option<engine::MediaSpec>,
    #[serde(default)]
    pub login: Option<Login>,
    /// `sha256:<hex>`, `md5:<hex>` or bare hex.
    #[serde(default)]
    pub checksum: Option<String>,
    /// Replace an existing file with the same name instead of numbering.
    #[serde(default)]
    pub overwrite: bool,
    /// An independent download after a failed link check must not replace a file.
    #[serde(default)]
    pub keep_existing: bool,
}

impl AddTask {
    fn allow_overwrite(&self, policy: engine::settings::ConflictPolicy) -> bool {
        !self.keep_existing
            && (self.overwrite || policy == engine::settings::ConflictPolicy::Overwrite)
    }

    /// Check the whole batch before adding the first task. One captured
    /// session or dialog login can only be used on its original origin.
    fn check_batch(&self, urls: &[String]) -> CmdResult<()> {
        if let Some(login) = &self.login {
            login.validate_origin(&self.url)?;
        }
        if self.login.is_some() || !self.headers.is_empty() {
            let origin = request_origin(&self.url)?;
            for url in urls {
                if request_origin(url)? != origin {
                    return Err("cannot share login or request headers across origins".into());
                }
            }
        }
        Ok(())
    }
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
    let overwrite = task.allow_overwrite(s.on_conflict);
    let auth = task
        .login
        .map(|l| l.credentials(&task.url))
        .transpose()?
        .flatten();
    let name = task
        .file_name
        .clone()
        .or_else(|| category::guess_name(&task.url))
        .unwrap_or_default();
    let cat = task.category.clone().unwrap_or_else(|| match task.media {
        Some(_) => "video".to_string(),
        None => category::classify(&s.categories, &name).to_string(),
    });
    let dir = task
        .dir
        .unwrap_or_else(|| category::dir_for(&s.categories, &cat, &s.download_dir));
    let checksum = task
        .checksum
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::parse::<engine::Checksum>)
        .transpose()
        .map_err(err)?;
    let mut file_name = task.file_name.filter(|n| !n.trim().is_empty());
    if overwrite && file_name.is_none() && task.media.is_none() {
        // A fixed name makes the engine write to exactly that path.
        file_name = category::guess_name(&task.url);
    }
    let mut nt = NewTask::new(task.url, dir);
    // Without it a chosen name that already exists gets a number instead.
    nt.overwrite = overwrite && file_name.is_some();
    nt.file_name = file_name;
    nt.auth = auth;
    nt.checksum = checksum;
    nt.category = Some(cat);
    nt.connections = task.connections.unwrap_or(s.connections);
    nt.queue = task.queue.unwrap_or(engine::DEFAULT_QUEUE);
    nt.paused = !task.start;
    nt.headers = task.headers;
    nt.media = task.media;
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

/// "Download again": start over from scratch (e.g. after the remote file
/// changed or the checksum did not match).
#[tauri::command]
pub async fn restart_task(state: State<'_, AppState>, id: TaskId) -> CmdResult<()> {
    state.manager.restart(id).await.map_err(err)
}

/// Read-only check. Never stop the task or replace its credentials here.
#[tauri::command]
pub async fn preview_refresh(
    state: State<'_, AppState>,
    id: TaskId,
    url: String,
    headers: Option<Vec<(String, String)>>,
) -> CmdResult<engine::manager::RefreshPreview> {
    state
        .manager
        .preview_refresh(id, &url, headers)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn refresh_task_url(
    state: State<'_, AppState>,
    id: TaskId,
    url: String,
    headers: Option<Vec<(String, String)>>,
) -> CmdResult<()> {
    state
        .manager
        .refresh_checked(id, &url, headers)
        .await
        .map_err(err)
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
pub fn move_task_before(
    state: State<'_, AppState>,
    id: TaskId,
    queue: QueueId,
    before: Option<TaskId>,
) -> CmdResult<()> {
    state
        .manager
        .move_task_before(id, queue, before)
        .map_err(err)
}

#[tauri::command]
pub fn start_queue(state: State<'_, AppState>, id: QueueId) -> CmdResult<usize> {
    state.manager.start_queue(id).map_err(err)
}

#[tauri::command]
pub async fn stop_queue(state: State<'_, AppState>, id: QueueId) -> CmdResult<usize> {
    state.manager.stop_queue(id).await.map_err(err)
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
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err("invalid queue name".into());
    }
    if state
        .manager
        .queues()
        .map_err(err)?
        .iter()
        .any(|q| q.name.trim() == name)
    {
        return Err("queue_name_taken".into());
    }
    state
        .manager
        .create_queue(name, max_concurrent.clamp(1, 32))
        .map_err(err)
}

#[tauri::command]
pub fn rename_queue(state: State<'_, AppState>, id: QueueId, name: String) -> CmdResult<()> {
    state.manager.rename_queue(id, &name).map_err(err)
}

#[tauri::command]
pub fn delete_empty_queue(state: State<'_, AppState>, id: QueueId) -> CmdResult<()> {
    // Even disabled schedules retain the queue ID. Hold the read lock through
    // deletion so a concurrent settings save cannot attach a new schedule.
    let settings = state.settings.read().map_err(err)?;
    if settings
        .schedules
        .iter()
        .any(|schedule| schedule.queue == id)
    {
        return Err("queue_scheduled".into());
    }
    state.manager.delete_empty_queue(id).map_err(err)
}

#[tauri::command]
pub fn set_queue_limit(
    state: State<'_, AppState>,
    id: QueueId,
    max_concurrent: usize,
) -> CmdResult<()> {
    let max_concurrent = max_concurrent.clamp(1, 32);
    if id == engine::DEFAULT_QUEUE {
        // Startup uses settings as the source of truth for the main queue.
        let mut settings = state.settings.write().map_err(err)?;
        let mut updated = settings.clone();
        updated.max_concurrent_downloads = max_concurrent;
        updated.save(&crate::paths::settings_path()).map_err(err)?;
        *settings = updated;
    }
    state
        .manager
        .set_queue_limit(id, max_concurrent)
        .map_err(err)
}

#[derive(Serialize)]
pub struct SettingsView {
    #[serde(flatten)]
    settings: Settings,
    proxy_password_saved: bool,
}

impl From<&Settings> for SettingsView {
    fn from(settings: &Settings) -> Self {
        Self {
            settings: settings.for_display(),
            proxy_password_saved: settings.has_proxy_password(),
        }
    }
}

#[tauri::command]
pub async fn network_links() -> CmdResult<Vec<engine::network::NetworkLink>> {
    tauri::async_runtime::spawn_blocking(engine::network::discover)
        .await
        .map_err(err)?
        .map_err(err)
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> CmdResult<SettingsView> {
    Ok(SettingsView::from(&*state.settings.read().map_err(err)?))
}

/// Save and apply settings. Global speed limit, categories and the main
/// queue's concurrency apply immediately. Per-host limits and retry policy
/// are read when the manager starts.
#[tauri::command]
pub fn save_settings(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    mut settings: Settings,
    clear_proxy_password: Option<bool>,
) -> CmdResult<SettingsView> {
    settings.normalize();
    let mut current = state.settings.write().map_err(err)?;
    let queues = state.manager.queues().map_err(err)?;
    if settings
        .schedules
        .iter()
        .any(|s| !queues.iter().any(|q| q.id == s.queue))
    {
        return Err("A scheduled queue no longer exists".into());
    }
    let (settings, proxy) = settings
        .save_protected(
            &current,
            clear_proxy_password.unwrap_or(false),
            &crate::paths::settings_path(),
            state.secrets.as_deref(),
        )
        .map_err(err)?;
    let m = &state.manager;
    // A removed/edited plan must stay disarmed even if the user restores
    // its previous settings before the scheduler's next poll.
    for previous in &current.schedules {
        if !settings.schedules.contains(previous) {
            m.cancel_scheduled_action(previous.queue);
        }
    }
    *current = settings.clone();
    m.engine().set_proxy(proxy).map_err(err)?;
    m.engine().set_multipath(settings.multipath);
    m.engine()
        .global_limit()
        .set_rate(settings.global_rate_limit);
    m.set_categories(settings.categories.clone());
    m.set_queue_limit(engine::DEFAULT_QUEUE, settings.max_concurrent_downloads)
        .map_err(err)?;
    m.set_ffmpeg(settings.ffmpeg());
    m.set_ytdlp(settings.ytdlp());
    drop(current);
    crate::apply_theme(&app, &settings.appearance);
    crate::tray::relabel(&app);
    Ok(SettingsView::from(&settings))
}

/// Expand a batch template (`https://x/img[001-120].jpg`).
#[tauri::command]
pub fn expand_batch(template: String) -> CmdResult<Vec<String>> {
    engine::batch::expand(&template).map_err(err)
}

/// Add one task per URL (batch download / site grabber), all with the
/// same options. Returns the new task ids.
#[tauri::command]
pub fn add_batch(
    state: State<'_, AppState>,
    urls: Vec<String>,
    task: AddTask,
) -> CmdResult<Vec<TaskId>> {
    task.check_batch(&urls)?;
    urls.into_iter()
        .map(|url| {
            add_task_to(
                &state,
                AddTask {
                    url,
                    file_name: None,
                    checksum: None,
                    ..task.clone()
                },
            )
        })
        .collect()
}

/// Site grabber: list matching file links on a page.
#[tauri::command]
pub async fn grab_site(
    state: State<'_, AppState>,
    url: String,
    rules: engine::grabber::GrabRules,
) -> CmdResult<engine::grabber::GrabResult> {
    engine::grabber::grab(state.manager.engine(), &url, &rules)
        .await
        .map_err(err)
}

/// Whether `dir/name` already exists (for the "file exists" question).
#[tauri::command]
pub fn file_exists(dir: PathBuf, name: String) -> bool {
    let name = engine::filename::sanitize(&name);
    dir.join(name).exists()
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
    let path = state
        .manager
        .task(id)
        .map_err(err)?
        .and_then(|t| t.target)
        .ok_or_else(|| "file not known yet".to_string())?;
    // Pass absolute paths so a relative name cannot be a command switch.
    std::path::absolute(path).map_err(err)
}

fn open_with(args: &[&std::ffi::OsStr]) -> CmdResult<()> {
    let cmd = if cfg!(windows) {
        std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| "missing Windows system directory".to_string())?
            .join("explorer.exe")
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/usr/bin/open")
    } else {
        PathBuf::from("xdg-open")
    };
    let mut child = tokio::process::Command::new(cmd)
        .args(args)
        .spawn()
        .map_err(err)?;
    // Some desktop helpers stay alive while the viewer is open. Reap them
    // asynchronously so the IPC request can return without leaking zombies.
    tauri::async_runtime::spawn(async move {
        if let Err(error) = child.wait().await {
            tracing::warn!(%error, "could not wait for the desktop opener");
        }
    });
    Ok(())
}

#[tauri::command]
pub async fn open_file(state: State<'_, AppState>, id: TaskId) -> CmdResult<()> {
    let p = std::path::absolute(state.manager.verified_target(id).map_err(err)?).map_err(err)?;
    open_with(&[p.as_os_str()])
}

/// Reveal the file in the platform file manager.
#[tauri::command]
pub async fn reveal_file(state: State<'_, AppState>, id: TaskId) -> CmdResult<()> {
    let p = target_of(&state, id)?;
    if cfg!(target_os = "macos") {
        open_with(&["-R".as_ref(), p.as_os_str()])
    } else if cfg!(windows) {
        open_with(&["/select,".as_ref(), p.as_os_str()])
    } else {
        let dir = p
            .parent()
            .filter(|d| d.is_dir())
            .ok_or_else(|| "directory not found".to_string())?;
        open_with(&[dir.as_os_str()])
    }
}

#[derive(Serialize)]
pub struct MediaProbe {
    #[serde(flatten)]
    pub info: engine::media::MediaInfo,
    /// Suggested folder (the video category's).
    pub suggested_dir: PathBuf,
}

/// Is this URL an HLS/DASH playlist (or a page yt-dlp understands)? Lists
/// its qualities. Errors for DRM.
#[tauri::command]
pub async fn inspect_media(
    state: State<'_, AppState>,
    url: String,
    mime: Option<String>,
    headers: Option<Vec<(String, String)>>,
) -> CmdResult<Option<MediaProbe>> {
    use engine::media::{self, MediaKind};
    let headers = headers.unwrap_or_default();
    let (use_ytdlp, ytdlp_path) = {
        let s = state.settings.read().map_err(err)?;
        (s.use_ytdlp, s.ytdlp())
    };
    let engine = state.manager.engine();
    let kind = match MediaKind::detect(&url, mime.as_deref()) {
        Some(k) => k,
        None => {
            // Web pages only: ask yt-dlp, if the user has it.
            if !use_ytdlp || media::ytdlp::find_ytdlp(ytdlp_path.as_deref()).is_none() {
                return Ok(None);
            }
            let is_page = match &mime {
                Some(m) => m.contains("text/html"),
                None => engine
                    .probe(&url, &headers)
                    .await
                    .ok()
                    .and_then(|i| i.content_type)
                    .is_some_and(|c| c.contains("text/html")),
            };
            if !is_page {
                return Ok(None);
            }
            match media::inspect_with(
                engine,
                &url,
                MediaKind::Ytdlp,
                &headers,
                ytdlp_path.as_deref(),
            )
            .await
            {
                Ok(info) => return Ok(Some(media_probe(&state, info)?)),
                Err(e @ engine::Error::Drm(_)) => return Err(err(e)),
                Err(_) => {
                    tracing::info!("yt-dlp could not read the page");
                    return Ok(None);
                }
            }
        }
    };
    let info = media::inspect(engine, &url, kind, &headers)
        .await
        .map_err(err)?;
    Ok(Some(media_probe(&state, info)?))
}

fn media_probe(state: &AppState, info: engine::media::MediaInfo) -> CmdResult<MediaProbe> {
    let s = state.settings.read().map_err(err)?;
    Ok(MediaProbe {
        info,
        suggested_dir: category::dir_for(&s.categories, "video", &s.download_dir),
    })
}

#[derive(Serialize)]
pub struct ToolStatus {
    pub path: Option<PathBuf>,
    pub version: Option<String>,
}

/// ffmpeg used for merging videos (Settings shows it).
#[tauri::command]
pub async fn ffmpeg_status(state: State<'_, AppState>) -> CmdResult<ToolStatus> {
    let configured = state.settings.read().map_err(err)?.ffmpeg();
    let path = engine::media::ffmpeg::find_ffmpeg(configured.as_deref());
    let version = match &path {
        Some(p) => engine::media::ffmpeg::version(p).await.ok(),
        None => None,
    };
    Ok(ToolStatus { path, version })
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::settings::ConflictPolicy;

    #[test]
    fn login_is_bound_to_normalized_origin() {
        let login = Login {
            origin: "https://example.test".into(),
            user: "me".into(),
            password: "example".into(),
        };
        assert!(
            login
                .clone()
                .credentials("https://EXAMPLE.test:443/a?sig=1")
                .unwrap()
                .is_some()
        );
        for other in [
            "https://cdn.example.test/b",
            "https://example.test:8443/b",
            "http://example.test/b",
            "file:///tmp/example",
            "not a URL",
        ] {
            assert!(login.clone().credentials(other).is_err());
        }
    }

    #[test]
    fn batch_sessions_require_one_origin_before_adding_any_task() {
        let mut task = AddTask {
            url: "https://example.test/a".into(),
            ..Default::default()
        };
        let same = vec![task.url.clone(), "https://example.test:443/b".into()];
        let mixed = vec![task.url.clone(), "https://other.test/b".into()];
        assert!(task.check_batch(&mixed).is_ok());
        task.headers.push(("Cookie".into(), "example".into()));
        assert!(task.check_batch(&same).is_ok());
        assert!(task.check_batch(&mixed).is_err());
        task.headers.clear();
        task.login = Some(Login {
            origin: "https://example.test".into(),
            user: "me".into(),
            password: "example".into(),
        });
        assert!(task.check_batch(&same).is_ok());
        assert!(task.check_batch(&mixed).is_err());
        task.url = "https://other.test/a".into();
        assert!(task.check_batch(&[task.url.clone()]).is_err());
    }

    #[test]
    fn separate_download_never_uses_overwrite_policy() {
        let task = AddTask {
            overwrite: true,
            keep_existing: true,
            ..Default::default()
        };
        assert!(!task.allow_overwrite(ConflictPolicy::Overwrite));
        assert!(!task.allow_overwrite(ConflictPolicy::Ask));
        let ordinary = AddTask::default();
        assert!(ordinary.allow_overwrite(ConflictPolicy::Overwrite));
        assert!(!ordinary.allow_overwrite(ConflictPolicy::Rename));
    }
}
