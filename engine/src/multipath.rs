//! Per-download path scheduler. Each path owns a separate HTTP/1.1 pool.
//! A permit lasts for one range attempt, so retries can change path without
//! restarting a file or increasing the per-host connection budget.
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use reqwest::Client;
use serde::{Deserialize, Serialize};

use crate::{Error, Result, network::NetworkLink};

// We only accept one strong RFC 9110 entity-tag, never a list or wildcard.
pub(crate) fn strong_tag(value: &str) -> bool {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .is_some_and(|v| v.bytes().all(|b| b == 0x21 || (0x23..=0x7e).contains(&b)))
}

fn public_v4(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || a == 0
        || a >= 224
        || (a == 100 && (64..=127).contains(&b))
        || (a == 198 && (18..=19).contains(&b))
        || (a == 192 && ((b == 0 && c == 0) || (b == 88 && c == 99))))
}

pub(crate) fn eligible_origin(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return public_v4(ip);
    }
    host.contains('.')
        && !host.contains(':')
        && !host.ends_with('.')
        && ![
            ".local",
            ".localhost",
            ".internal",
            ".lan",
            ".home",
            ".corp",
            ".arpa",
        ]
        .iter()
        .any(|s| host.ends_with(s))
}

fn public_address(
    addrs: impl Iterator<Item = std::net::SocketAddr>,
) -> Option<std::net::SocketAddr> {
    let mut selected = None;
    for addr in addrs {
        match addr.ip() {
            std::net::IpAddr::V4(ip) if public_v4(ip) => {
                selected.get_or_insert(addr);
            }
            // Only ordinary global-unicast IPv6 answers are compatible with
            // this IPv4 experiment. Don't let mixed private DNS leak paths.
            std::net::IpAddr::V6(ip) if ip.segments()[0] & 0xe000 == 0x2000 => {}
            _ => return None,
        }
    }
    selected
}

pub(crate) async fn destination(url: &reqwest::Url) -> Option<(&str, std::net::SocketAddr)> {
    let host = url.host_str()?;
    let answers = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::net::lookup_host((host, url.port_or_known_default()?)),
    )
    .await
    .ok()?
    .ok()?;
    Some((host, public_address(answers)?))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkSnapshot {
    pub name: String,
    /// File bytes written in this invocation (not NIC traffic).
    pub bytes: u64,
    pub active: usize,
    pub failures: usize,
    pub cooling: bool,
}

#[derive(Debug)]
struct Status {
    bytes: u64,
    active: usize,
    failures: usize,
    streak: u32,
    recover: Instant,
    bps: f64,
    latency: f64,
}

impl Status {
    fn new() -> Self {
        Self {
            bytes: 0,
            active: 0,
            failures: 0,
            streak: 0,
            recover: Instant::now(),
            bps: 0.,
            latency: 0.,
        }
    }

    fn fail(&mut self, now: Instant) {
        self.failures += 1;
        // Several ranges can fail together on one unplug. Charge a single
        // cooldown, not an exponential backoff per simultaneous worker.
        if self.recover > now {
            return;
        }
        self.streak = (self.streak + 1).min(5);
        self.recover = now + Duration::from_secs(1 << self.streak);
        self.bps = 0.;
    }

    fn observe(&mut self, bps: f64, latency: f64) {
        let ewma = |old: f64, value| {
            if old == 0. {
                value
            } else {
                old * 0.7 + value * 0.3
            }
        };
        self.bps = ewma(self.bps, bps);
        self.latency = ewma(self.latency, latency);
        self.streak = 0;
    }
}

fn choose(status: &[Status], now: Instant) -> usize {
    // Give each healthy path a first transfer, including a single trial
    // after cooldown. Bound the ratio so a noisy first sample cannot starve
    // a slow but useful path. TTFB includes connect/TLS/server latency.
    let peak = status.iter().map(|s| s.bps).fold(0., f64::max);
    let cost = |s: &Status| {
        let rate = if s.bps > 0. {
            (peak / s.bps).clamp(1., 8.)
        } else {
            1.
        };
        s.active as f64 * rate * (1. + s.latency.min(1.))
    };
    status
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| match (a.recover > now, b.recover > now) {
            (true, true) => a.recover.cmp(&b.recover),
            (x, y) if x != y => x.cmp(&y),
            _ => cost(a).total_cmp(&cost(b)).then(a.bytes.cmp(&b.bytes)),
        })
        .map_or(0, |(i, _)| i)
}

#[derive(Debug)]
pub(crate) struct Pool {
    paths: Vec<(String, Client)>,
    stats: Mutex<Vec<Status>>,
}

impl Pool {
    pub fn new(
        links: &[NetworkLink],
        build: impl Fn(&NetworkLink) -> Result<Client>,
    ) -> Result<Arc<Self>> {
        if links.is_empty() || links.len() > crate::MAX_CONNECTIONS {
            return Err(Error::State("invalid network interface count".into()));
        }
        let mut paths = Vec::new();
        for (i, l) in links.iter().enumerate() {
            if l.name.is_empty()
                || l.address.is_unspecified()
                || links[..i]
                    .iter()
                    .any(|p| p.address == l.address || p.name == l.name)
            {
                return Err(Error::State(
                    "network interfaces require distinct names and IPv4 addresses".into(),
                ));
            }
            paths.push((l.name.clone(), build(l)?));
        }
        Ok(Arc::new(Self {
            paths,
            stats: Mutex::new(links.iter().map(|_| Status::new()).collect()),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Status>> {
        self.stats.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn take(&self) -> Attempt<'_> {
        let mut stats = self.lock();
        let start = Instant::now();
        let index = choose(&stats, start);
        stats[index].active += 1;
        Attempt {
            pool: self,
            index,
            start,
            first: None,
            written: 0,
        }
    }

    pub fn snapshots(&self) -> Vec<LinkSnapshot> {
        let stats = self.lock();
        self.paths
            .iter()
            .zip(stats.iter())
            .map(|((name, _), s)| LinkSnapshot {
                name: name.clone(),
                bytes: s.bytes,
                active: s.active,
                failures: s.failures,
                cooling: s.recover > Instant::now(),
            })
            .collect()
    }
}

pub(crate) struct Attempt<'a> {
    pool: &'a Pool,
    index: usize,
    start: Instant,
    first: Option<Duration>,
    written: u64,
}

impl Attempt<'_> {
    pub fn client(&self) -> &Client {
        &self.pool.paths[self.index].1
    }

    /// During an outage, don't commit all outstanding bytes to long-lived
    /// ranges on the other NIC. Return to the scheduler at a verified HTTP
    /// boundary. No timer aborts a working connection or discards data.
    pub fn request_end(&self, pos: u64, end: u64) -> u64 {
        if self.pool.paths.len() > 1 && self.pool.lock().iter().any(|s| s.streak > 0) {
            end.min(pos.saturating_add(2 << 20))
        } else {
            end
        }
    }

    pub fn headers(&mut self) {
        self.first = Some(self.start.elapsed());
    }

    pub fn written(&mut self, bytes: u64) {
        self.written += bytes;
        self.pool.lock()[self.index].bytes += bytes;
    }

    pub fn finish<T>(&self, result: &Result<T>) {
        let mut stats = self.pool.lock();
        let state = &mut stats[self.index];
        match result {
            // HTTP 429/503 and validation failures apply to the origin/file,
            // not an individual NIC. Never route around a server's limits.
            Err(Error::Network(_) | Error::SlowConnection) => state.fail(Instant::now()),
            Ok(_) if self.written > 0 => {
                let elapsed = self.start.elapsed().as_secs_f64().max(0.001);
                state.observe(
                    self.written as f64 / elapsed,
                    self.first.unwrap_or_default().as_secs_f64(),
                );
            }
            _ => {}
        }
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        self.pool.lock()[self.index].active -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_ambiguous_and_weak_validators() {
        for tag in [r#"W/"abc""#, "abc", "*", r#""a", "b""#, r#""a b""#, "\""] {
            assert!(!strong_tag(tag));
        }
        assert!(strong_tag(r#""abc""#));
        assert!(strong_tag(r#""""#));
    }
    #[test]
    fn local_addresses_stay_on_the_default_route() {
        for host in [
            "localhost",
            "[::1]",
            "127.0.0.1",
            "192.168.3.8",
            "office.local",
            "office.local.",
            "intranet",
            "storage.corp",
            "100.72.7.7",
        ] {
            assert!(!eligible_origin(
                &reqwest::Url::parse(&format!("http://{host}/")).unwrap()
            ));
        }
        assert!(eligible_origin(
            &reqwest::Url::parse("https://example.com/").unwrap()
        ));
    }
    #[test]
    fn refuses_mixed_private_and_public_dns_answers() {
        let public = "93.184.216.34:443".parse().unwrap();
        let private = "10.0.0.1:443".parse().unwrap();
        let v6 = "[fd00::123]:443".parse().unwrap();
        for other in [private, v6] {
            assert_eq!(public_address([public, other].into_iter()), None);
        }
        assert_eq!(public_address([public].into_iter()), Some(public));
    }
    #[test]
    fn concurrent_failures_only_start_one_cooldown() {
        let mut s = Status::new();
        let now = Instant::now();
        for _ in 0..8 {
            s.fail(now);
        }
        assert_eq!(s.failures, 8);
        assert_eq!(s.recover, now + Duration::from_secs(2));
        s.fail(now + Duration::from_secs(3));
        assert_eq!(s.recover, now + Duration::from_secs(7));
    }

    #[test]
    fn balances_capacity_load_latency_and_recovery() {
        let mut s = [Status::new(), Status::new()];
        let now = Instant::now();
        s[0].active = 1;
        assert_eq!(choose(&s, now), 1);
        s[1].active = 2;
        s[0].observe(1e6, 0.2);
        s[1].observe(4e6, 0.02);
        assert_eq!(choose(&s, now), 1);
        s[1].fail(now);
        s[1].active = 0;
        assert_eq!(choose(&s, now), 0);
        assert_eq!(choose(&s, now + Duration::from_secs(3)), 1);
        s[1].observe(1e6, 0.05);
        s[1].active = 1;
        assert_eq!(choose(&s, now + Duration::from_secs(4)), 1);
    }
}
