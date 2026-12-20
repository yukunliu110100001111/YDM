//! `ydm task ...`: drive the persistent task manager (SQLite) from the
//! command line. There is no daemon yet (the desktop app will be it), so
//! downloads only progress while `ydm task run` is running.

use std::{path::PathBuf, process::ExitCode, time::Duration};

use clap::Subcommand;
use engine::{Engine, EngineConfig, Manager, ManagerConfig, NewTask, QueueId, TaskId, TaskStatus};

use crate::format::bytes;

#[derive(Debug, clap::Args)]
pub struct TaskArgs {
    /// Database file (default: $YDM_DB, else the per-user data directory).
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    #[command(subcommand)]
    cmd: TaskCmd,
}

#[derive(Debug, Subcommand)]
enum TaskCmd {
    /// Add a download task.
    Add {
        url: String,
        #[arg(short = 'd', long, default_value = ".")]
        dir: PathBuf,
        /// File name (default: from the server). If a file of that name
        /// exists, the download is saved as `name (1).ext` unless
        /// `--overwrite` is given.
        #[arg(short = 'o', long)]
        name: Option<String>,
        /// With --name: replace an existing file of that name.
        #[arg(long, requires = "name")]
        overwrite: bool,
        #[arg(short = 'n', long, default_value_t = 8,
              value_parser = clap::value_parser!(u16).range(1..=32))]
        connections: u16,
        #[arg(short = 'H', long = "header")]
        headers: Vec<String>,
        #[arg(long, default_value_t = 1)]
        queue: i64,
        /// Add without starting.
        #[arg(long)]
        paused: bool,
        /// Verify the finished file: sha256:<hex>, md5:<hex> or bare hex.
        #[arg(long)]
        checksum: Option<String>,
        /// Don't expand `[001-120]`-style ranges in the URL (batch templates
        /// are expanded into one task per URL by default).
        #[arg(long)]
        no_batch: bool,
        #[command(flatten)]
        net: crate::NetArgs,
    },
    /// List tasks.
    List,
    /// Run queued tasks until there is nothing left to do (Ctrl-C stops and
    /// keeps them queued).
    Run {
        /// Proxy for this run only. Does not persist proxy login details.
        #[arg(long, default_value = "system")]
        proxy: String,
    },
    Pause {
        id: i64,
    },
    Resume {
        id: i64,
    },
    /// Remove a task (partial data is deleted).
    Remove {
        id: i64,
        /// Also delete the finished file.
        #[arg(long)]
        delete_file: bool,
    },
    /// Download a task again from the start (e.g. after "the remote file
    /// has changed"); a finished file is kept and the new one gets a free
    /// name.
    Restart {
        id: i64,
    },
    /// Continue an expired download from a new URL.
    Refresh {
        id: i64,
        url: String,
    },
    /// Set a task's speed limit in bytes/s (0 = none), e.g. 512K, 2M.
    Limit {
        id: i64,
        rate: String,
    },
    /// List queues.
    Queues,
    /// Create a queue.
    QueueAdd {
        name: String,
        #[arg(default_value_t = 3)]
        max_concurrent: usize,
    },
}

fn default_db() -> PathBuf {
    if let Some(p) = std::env::var_os("YDM_DB") {
        return PathBuf::from(p);
    }
    engine::settings::data_dir().join("ydm.db")
}

fn parse_rate(s: &str) -> Option<u64> {
    let s = s.trim();
    let (num, mult) = match s.chars().last()? {
        'k' | 'K' => (&s[..s.len() - 1], 1024),
        'm' | 'M' => (&s[..s.len() - 1], 1024 * 1024),
        _ => (s, 1),
    };
    num.parse::<u64>().ok().map(|n| n * mult)
}

pub async fn run(args: TaskArgs) -> ExitCode {
    match run_inner(args).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run_inner(args: TaskArgs) -> engine::Result<ExitCode> {
    let db = args.db.unwrap_or_else(default_db);
    if matches!(args.cmd, TaskCmd::List | TaskCmd::Queues) {
        let snapshot = engine::manager::Db::snapshot(&db)?;
        match args.cmd {
            TaskCmd::List => {
                let tasks = snapshot.tasks()?;
                if tasks.is_empty() {
                    println!("no tasks");
                }
                for t in tasks {
                    let name = t
                        .target
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .or(t.file_name.clone())
                        .unwrap_or_else(|| {
                            engine::Url::parse(&t.url)
                                .map(|url| engine::error::diagnostic_url(&url))
                                .unwrap_or_else(|_| "[URL]".into())
                        });
                    let size = t.size.map(bytes).unwrap_or_else(|| "?".into());
                    let pct = t
                        .size
                        .filter(|s| *s > 0)
                        .map(|s| format!("{:5.1}%", t.downloaded as f64 * 100.0 / s as f64))
                        .unwrap_or_else(|| "     ".into());
                    println!(
                        "{:>4}  q{:<2} {:<13} {pct} {:>10}  {name}{}",
                        t.id,
                        t.queue,
                        t.status,
                        size,
                        t.error.map(|e| format!("  ({e})")).unwrap_or_default()
                    );
                }
            }
            TaskCmd::Queues => {
                for q in snapshot.queues()? {
                    println!("{:>3}  {:<20} max {}", q.id, q.name, q.max_concurrent);
                }
            }
            _ => unreachable!(),
        }
        return Ok(ExitCode::SUCCESS);
    }
    let proxy = match &args.cmd {
        TaskCmd::Run { proxy } => crate::NetArgs::parse_proxy(proxy)?,
        TaskCmd::Add { net, .. } if net.proxy()?.mode != engine::ProxyMode::System => {
            return Err(engine::Error::State(
                "task add does not store a proxy; pass --proxy to ydm task run".into(),
            ));
        }
        _ => engine::ProxySettings::default(),
    };
    let secrets = engine::vault::system_store(&db);
    let db = engine::manager::Db::open(&db)?;
    let mut batch = std::collections::HashSet::new();
    if matches!(args.cmd, TaskCmd::Run { .. }) {
        for t in db.tasks()? {
            if matches!(t.status, TaskStatus::Queued | TaskStatus::Downloading)
                || db.retry_pending(t.id)?
            {
                batch.insert(t.id);
            }
        }
    }
    let engine = Engine::new(EngineConfig {
        proxy,
        ..EngineConfig::default()
    })?;
    // `run` is the only command that downloads.
    let cfg = ManagerConfig {
        autostart: matches!(args.cmd, TaskCmd::Run { .. }),
        ..ManagerConfig::default()
    };
    let m = Manager::with_db_and_store(db, engine, cfg, secrets)?;
    match args.cmd {
        TaskCmd::Add {
            url,
            dir,
            name,
            overwrite,
            connections,
            headers,
            queue,
            paused,
            checksum,
            no_batch,
            net,
        } => {
            let headers = crate::parse_headers(&headers).map_err(engine::Error::InvalidHeader)?;
            let dir = std::path::absolute(&dir)?;
            let urls = if !no_batch && engine::batch::is_template(&url) {
                engine::batch::expand(&url)?
            } else {
                vec![url]
            };
            if urls.len() > 1 && (name.is_some() || checksum.is_some()) {
                return Err(engine::Error::State(
                    "--name and --checksum cannot be used with a batch template".into(),
                ));
            }
            let checksum = checksum
                .as_deref()
                .map(str::parse::<engine::Checksum>)
                .transpose()?;
            for url in urls {
                let mut nt = NewTask::new(url, dir.clone());
                nt.file_name = name.clone();
                nt.overwrite = overwrite;
                nt.connections = connections as usize;
                nt.headers = headers.clone();
                nt.queue = QueueId(queue);
                nt.paused = paused;
                nt.auth = net.credentials();
                nt.checksum = checksum.clone();
                let id = m.add(nt)?;
                println!("added task {id}");
            }
        }
        TaskCmd::Run { .. } => {
            {
                let m = m.clone();
                tokio::spawn(async move {
                    if tokio::signal::ctrl_c().await.is_ok() {
                        eprintln!("\nstopping, progress saved");
                        m.shutdown().await;
                        std::process::exit(130);
                    }
                });
            }
            let reporter = {
                let m = m.clone();
                tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        let Ok(tasks) = m.tasks() else { continue };
                        for t in tasks.iter().filter(|t| t.status == TaskStatus::Downloading) {
                            if let Some(p) = m.progress(t.id) {
                                let total = p.total.map(bytes).unwrap_or_else(|| "?".into());
                                eprintln!(
                                    "task {}: {} / {total} ({} conn)",
                                    t.id,
                                    bytes(p.downloaded),
                                    p.active_connections
                                );
                            }
                        }
                    }
                })
            };
            m.wait_idle().await?;
            reporter.abort();
            let mut failed = false;
            for t in m.tasks()? {
                println!("{:>4}  {}", t.id, t.status);
                if batch.contains(&t.id)
                    && matches!(t.status, TaskStatus::Failed | TaskStatus::NeedsRefresh)
                {
                    failed = true;
                }
            }
            if failed {
                return Ok(ExitCode::FAILURE);
            }
        }
        TaskCmd::Pause { id } => m.pause(TaskId(id)).await?,
        TaskCmd::Resume { id } => m.resume(TaskId(id))?,
        TaskCmd::Remove { id, delete_file } => m.remove(TaskId(id), delete_file).await?,
        TaskCmd::Restart { id } => m.restart(TaskId(id)).await?,
        TaskCmd::Refresh { id, url } => m.refresh_url(TaskId(id), &url).await?,
        TaskCmd::Limit { id, rate } => {
            let bps = parse_rate(&rate)
                .ok_or_else(|| engine::Error::State(format!("bad rate: {rate}")))?;
            m.set_task_rate_limit(TaskId(id), bps)?;
        }
        TaskCmd::List | TaskCmd::Queues => unreachable!("read-only commands handled above"),
        TaskCmd::QueueAdd {
            name,
            max_concurrent,
        } => {
            let id = m.create_queue(&name, max_concurrent)?;
            println!("added queue {id}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates() {
        assert_eq!(parse_rate("512K"), Some(512 * 1024));
        assert_eq!(parse_rate("2M"), Some(2 << 20));
        assert_eq!(parse_rate("100"), Some(100));
        assert_eq!(parse_rate("x"), None);
    }
}
