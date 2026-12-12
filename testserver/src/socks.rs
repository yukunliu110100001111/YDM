//! Minimal SOCKS5 proxy (RFC 1928, CONNECT only, optional RFC 1929
//! user/password) for YDM's proxy tests. Host names ending in `.test`
//! resolve to 127.0.0.1, so tests can prove DNS goes through the proxy
//! (`socks5h://`).

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

/// A running SOCKS5 proxy.
pub struct Socks5Server {
    pub addr: SocketAddr,
    connects: Arc<AtomicU32>,
    handle: JoinHandle<()>,
}

impl Socks5Server {
    /// `login`: required user name and password, or `None` for no auth.
    pub async fn spawn(login: Option<(String, String)>) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let connects = Arc::new(AtomicU32::new(0));
        let (c, login) = (connects.clone(), Arc::new(login));
        let handle = tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                let (c, login) = (c.clone(), login.clone());
                tokio::spawn(async move {
                    let _ = serve(sock, login.as_ref().as_ref(), &c).await;
                });
            }
        });
        Ok(Self {
            addr,
            connects,
            handle,
        })
    }

    /// Number of successful CONNECTs.
    pub fn connects(&self) -> u32 {
        self.connects.load(Ordering::Acquire)
    }
}

impl Drop for Socks5Server {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn serve(
    mut s: TcpStream,
    login: Option<&(String, String)>,
    connects: &AtomicU32,
) -> std::io::Result<()> {
    let mut head = [0u8; 2];
    s.read_exact(&mut head).await?;
    if head[0] != 5 {
        return Ok(());
    }
    let mut methods = vec![0u8; head[1] as usize];
    s.read_exact(&mut methods).await?;
    let want = if login.is_some() { 2 } else { 0 };
    if !methods.contains(&want) {
        s.write_all(&[5, 0xff]).await?;
        return Ok(());
    }
    s.write_all(&[5, want]).await?;
    if let Some((user, pass)) = login {
        let mut v = [0u8; 2];
        s.read_exact(&mut v).await?;
        let mut u = vec![0u8; v[1] as usize];
        s.read_exact(&mut u).await?;
        let mut pl = [0u8; 1];
        s.read_exact(&mut pl).await?;
        let mut p = vec![0u8; pl[0] as usize];
        s.read_exact(&mut p).await?;
        if u != user.as_bytes() || p != pass.as_bytes() {
            s.write_all(&[1, 1]).await?;
            return Ok(());
        }
        s.write_all(&[1, 0]).await?;
    }
    let mut req = [0u8; 4];
    s.read_exact(&mut req).await?;
    if req[1] != 1 {
        s.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Ok(());
    }
    let ip: IpAddr = match req[3] {
        1 => {
            let mut a = [0u8; 4];
            s.read_exact(&mut a).await?;
            Ipv4Addr::from(a).into()
        }
        4 => {
            let mut a = [0u8; 16];
            s.read_exact(&mut a).await?;
            Ipv6Addr::from(a).into()
        }
        3 => {
            let mut l = [0u8; 1];
            s.read_exact(&mut l).await?;
            let mut name = vec![0u8; l[0] as usize];
            s.read_exact(&mut name).await?;
            let name = String::from_utf8_lossy(&name).to_string();
            if name.ends_with(".test") || name == "localhost" {
                Ipv4Addr::LOCALHOST.into()
            } else {
                match tokio::net::lookup_host((name.as_str(), 0)).await?.next() {
                    Some(a) => a.ip(),
                    None => {
                        s.write_all(&[5, 4, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
                        return Ok(());
                    }
                }
            }
        }
        _ => return Ok(()),
    };
    let mut port = [0u8; 2];
    s.read_exact(&mut port).await?;
    let target = SocketAddr::new(ip, u16::from_be_bytes(port));
    let mut up = match TcpStream::connect(target).await {
        Ok(u) => u,
        Err(_) => {
            s.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            return Ok(());
        }
    };
    connects.fetch_add(1, Ordering::AcqRel);
    s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    tokio::io::copy_bidirectional(&mut s, &mut up).await?;
    Ok(())
}
