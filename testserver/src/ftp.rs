//! Minimal FTP server for YDM's FTP tests (passive mode, binary, `REST`).
//!
//! Files are synthetic: `/data/<size>/<seed>/<any name>` serves
//! [`content`](crate::content) bytes for `(seed, offset)`; `size` accepts
//! the same units as `/file` (`64K`, `10M`...). Supported commands: USER,
//! PASS, SYST, FEAT, OPTS, TYPE, PWD, CWD, NOOP, SIZE, MDTM, REST, PASV,
//! EPSV, RETR, ABOR, QUIT.

use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::Instant,
};

use crate::{content, parse_size};

/// Behaviour switches for [`FtpServer`].
#[derive(Debug, Clone, Default)]
pub struct FtpOptions {
    /// Required user name and password; `None` accepts anyone (anonymous).
    pub login: Option<(String, String)>,
    /// Per-connection rate limit in bytes/s (0 = unlimited).
    pub rate: u64,
    /// Answer `SIZE` with 502 (forces a single-stream download).
    pub no_size: bool,
    /// Serve SIZE normally while rejecting REST.
    pub no_rest: bool,
}

#[derive(Default)]
struct Stats {
    retr: AtomicU32,
    active: AtomicU32,
    max_active: AtomicU32,
    rest_offsets: Mutex<Vec<u64>>,
}

/// A running FTP test server.
pub struct FtpServer {
    pub addr: SocketAddr,
    stats: Arc<Stats>,
    handle: JoinHandle<()>,
}

impl FtpServer {
    pub async fn spawn(opts: FtpOptions) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let stats = Arc::new(Stats::default());
        let (s, o) = (stats.clone(), Arc::new(opts));
        let handle = tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                let (s, o) = (s.clone(), o.clone());
                tokio::spawn(async move {
                    let _ = session(sock, &o, &s).await;
                });
            }
        });
        Ok(Self {
            addr,
            stats,
            handle,
        })
    }

    /// `ftp://127.0.0.1:port`
    pub fn url(&self) -> String {
        format!("ftp://{}", self.addr)
    }

    /// Number of RETR commands served.
    pub fn retr_count(&self) -> u32 {
        self.stats.retr.load(Ordering::Acquire)
    }

    /// Highest number of simultaneous data transfers.
    pub fn max_concurrent(&self) -> u32 {
        self.stats.max_active.load(Ordering::Acquire)
    }

    /// Non-zero REST offsets received, in order.
    pub fn rest_offsets(&self) -> Vec<u64> {
        self.stats
            .rest_offsets
            .lock()
            .map(|v| v.clone())
            .unwrap_or_default()
    }
}

impl Drop for FtpServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

/// `(size, seed)` for a synthetic path.
fn parse_path(p: &str) -> Option<(u64, u64)> {
    let mut it = p.trim_start_matches('/').split('/');
    if it.next()? != "data" {
        return None;
    }
    let size = parse_size(it.next()?)?;
    let seed = it.next()?.parse().ok()?;
    it.next().filter(|n| !n.is_empty())?;
    Some((size, seed))
}

async fn session(sock: TcpStream, opts: &FtpOptions, stats: &Stats) -> std::io::Result<()> {
    let (r, mut w) = sock.into_split();
    let mut lines = BufReader::new(r).lines();
    w.write_all(b"220 YDM test FTP\r\n").await?;
    let mut user = String::new();
    let mut logged_in = false;
    let mut rest = 0u64;
    let mut pasv: Option<TcpListener> = None;
    while let Some(line) = lines.next_line().await? {
        let (cmd, arg) = line.split_once(' ').unwrap_or((line.as_str(), ""));
        let cmd = cmd.to_ascii_uppercase();
        let arg = arg.trim();
        let reply = |s: &str| format!("{s}\r\n");
        let out = match cmd.as_str() {
            "USER" => {
                user = arg.to_string();
                reply("331 password please")
            }
            "PASS" => {
                let ok = match &opts.login {
                    None => true,
                    Some((u, p)) => *u == user && p == arg,
                };
                logged_in = ok;
                reply(if ok {
                    "230 logged in"
                } else {
                    "530 login incorrect"
                })
            }
            "QUIT" => {
                w.write_all(b"221 bye\r\n").await?;
                return Ok(());
            }
            _ if !logged_in => reply("530 please log in"),
            "SYST" => reply("215 UNIX Type: L8"),
            "FEAT" => {
                "211-Features:\r\n SIZE\r\n MDTM\r\n REST STREAM\r\n EPSV\r\n211 End\r\n".into()
            }
            "OPTS" | "TYPE" | "NOOP" | "CWD" => reply("200 ok"),
            "PWD" => reply("257 \"/\""),
            "ABOR" => reply("226 aborted"),
            "SIZE" if opts.no_size => reply("502 not implemented"),
            "SIZE" => match parse_path(arg) {
                Some((size, _)) => reply(&format!("213 {size}")),
                None => reply("550 no such file"),
            },
            "MDTM" => match parse_path(arg) {
                Some(_) => reply("213 20151021072800"),
                None => reply("550 no such file"),
            },
            "REST" if opts.no_rest => reply("502 restart unavailable"),
            "REST" => match arg.parse() {
                Ok(n) => {
                    rest = n;
                    reply(&format!("350 restarting at {n}"))
                }
                Err(_) => reply("501 bad offset"),
            },
            "PASV" | "EPSV" => {
                let l = TcpListener::bind(("127.0.0.1", 0)).await?;
                let port = l.local_addr()?.port();
                pasv = Some(l);
                if cmd == "PASV" {
                    reply(&format!(
                        "227 Entering Passive Mode (127,0,0,1,{},{})",
                        port >> 8,
                        port & 0xff
                    ))
                } else {
                    reply(&format!("229 Entering Extended Passive Mode (|||{port}|)"))
                }
            }
            "RETR" => {
                let offset = std::mem::take(&mut rest);
                let Some((size, seed)) = parse_path(arg) else {
                    w.write_all(b"550 no such file\r\n").await?;
                    continue;
                };
                let Some(l) = pasv.take() else {
                    w.write_all(b"425 use PASV first\r\n").await?;
                    continue;
                };
                stats.retr.fetch_add(1, Ordering::AcqRel);
                if offset > 0
                    && let Ok(mut v) = stats.rest_offsets.lock()
                {
                    v.push(offset);
                }
                w.write_all(b"150 opening data connection\r\n").await?;
                let data = tokio::time::timeout(Duration::from_secs(10), l.accept()).await;
                let Ok(Ok((mut data, _))) = data else {
                    w.write_all(b"425 no data connection\r\n").await?;
                    continue;
                };
                let n = stats.active.fetch_add(1, Ordering::AcqRel) + 1;
                stats.max_active.fetch_max(n, Ordering::AcqRel);
                let res = send(&mut data, seed, offset.min(size), size, opts.rate).await;
                stats.active.fetch_sub(1, Ordering::AcqRel);
                drop(data);
                match res {
                    Ok(()) => reply("226 transfer complete"),
                    Err(_) => reply("426 connection closed; transfer aborted"),
                }
            }
            _ => reply("502 command not implemented"),
        };
        w.write_all(out.as_bytes()).await?;
    }
    Ok(())
}

async fn send(
    data: &mut TcpStream,
    seed: u64,
    from: u64,
    size: u64,
    rate: u64,
) -> std::io::Result<()> {
    let began = Instant::now();
    let mut pos = from;
    while pos < size {
        let n = (size - pos).min(16 * 1024) as usize;
        if rate > 0 {
            let due = began + Duration::from_secs_f64((pos - from + n as u64) as f64 / rate as f64);
            tokio::time::sleep_until(due).await;
        }
        data.write_all(&content::bytes(seed, pos, n)).await?;
        pos += n as u64;
    }
    data.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(parse_path("/data/1M/7/f.bin"), Some((1 << 20, 7)));
        assert_eq!(parse_path("data/10/1/x"), Some((10, 1)));
        assert_eq!(parse_path("/data/1M/7/"), None);
        assert_eq!(parse_path("/other/1M/7/f"), None);
    }
}
