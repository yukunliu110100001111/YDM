//! Read-only discovery for explicit multi-interface HTTP downloads.
//! A system split tunnel can use more-specific routes than the defaults.
//! Do not enable interface selection when a VPN is required for a destination.

use std::{
    collections::{HashMap, HashSet},
    net::Ipv4Addr,
    path::Path,
    process::Command,
};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkLink {
    pub name: String,
    pub address: Ipv4Addr,
}

fn unavailable() -> Error {
    Error::State("Could not verify active network interfaces".into())
}

/// Query the host's network configuration. Returns no candidates for a
/// nonphysical default route, including the two common VPN half-defaults.
/// Call off the runtime's worker threads, since this invokes system tools.
pub fn discover() -> Result<Vec<NetworkLink>> {
    Ok(platform()?.select())
}

#[derive(Default)]
struct Snapshot {
    links: Vec<NetworkLink>,
    routes: Vec<(u64, String)>,
    blocked: bool,
}

impl Snapshot {
    fn address(&mut self, device: &str, address: &str) {
        let Ok(ip) = address.parse::<Ipv4Addr>() else {
            return;
        };
        if !device.is_empty()
            && !ip.is_loopback()
            && !ip.is_link_local()
            && !ip.is_multicast()
            && (1..240).contains(&ip.octets()[0])
        {
            self.links.push(NetworkLink {
                name: device.to_owned(),
                address: ip,
            });
        }
    }

    fn route(&mut self, prefix: &str, device: &str, physical: bool, metric: u64) {
        match prefix {
            "default" | "0.0.0.0/0" if physical => self.routes.push((metric, device.to_owned())),
            "default" | "0.0.0.0/0" | "::/0" if !physical => self.blocked = true,
            "0/1" | "128/1" | "128.0/1" | "0.0.0.0/1" | "128.0.0.0/1" | "::/1" | "8000::/1" => {
                self.blocked = true
            }
            _ => {}
        }
    }

    fn select(mut self) -> Vec<NetworkLink> {
        if self.blocked {
            return Vec::new();
        }
        // Duplicate addresses on separate links make source-only binding
        // ambiguous. Keep distinct addresses even with an identical gateway.
        let mut owners = HashMap::new();
        let mut ambiguous = HashSet::new();
        for link in &self.links {
            if let Some(other) = owners.insert(link.address, &link.name)
                && *other != link.name
            {
                ambiguous.insert(link.address);
            }
        }
        self.routes.sort_by_key(|r| r.0);
        let mut seen = HashSet::new();
        self.routes
            .into_iter()
            .filter_map(|(_, name)| {
                if !seen.insert(name.clone()) {
                    return None;
                }
                self.links
                    .iter()
                    .find(|link| link.name == name && !ambiguous.contains(&link.address))
                    .cloned()
            })
            .collect()
    }
}

fn read(program: &Path, args: &[&str]) -> Result<String> {
    let mut command = Command::new(program);
    command.args(args).env("LC_ALL", "C");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let dir = program.parent().ok_or_else(unavailable)?;
        command
            .creation_flags(0x0800_0000)
            .env("PSModulePath", dir.join("Modules"))
            .current_dir(dir);
    }
    let output = command.output().map_err(|_| unavailable())?;
    if !output.status.success() {
        return Err(unavailable());
    }
    String::from_utf8(output.stdout).map_err(|_| unavailable())
}

#[cfg(target_os = "macos")]
fn platform() -> Result<Snapshot> {
    let ports = read(
        Path::new("/usr/sbin/networksetup"),
        &["-listallhardwareports"],
    )?;
    let config = read(Path::new("/sbin/ifconfig"), &["-a"])?;
    let routes = |family| read(Path::new("/usr/sbin/netstat"), &["-rn", "-f", family]);
    Ok(mac_snapshot(
        &ports,
        &config,
        &routes("inet")?,
        &routes("inet6")?,
    ))
}

#[cfg(any(test, target_os = "macos"))]
fn mac_snapshot(ports: &str, config: &str, v4: &str, v6: &str) -> Snapshot {
    let physical = ports
        .lines()
        .filter_map(|s| s.strip_prefix("Device: "))
        .filter(|s| {
            s.strip_prefix("en")
                .is_some_and(|n| n.parse::<u32>().is_ok())
        })
        .collect::<HashSet<_>>();
    let mut snapshot = Snapshot::default();
    let mut device = None;
    for line in config.lines() {
        if !line.starts_with(char::is_whitespace) {
            device = line.split_once(':').and_then(|(name, rest)| {
                let (_, flags) = rest.split_once('<')?;
                let (flags, _) = flags.split_once('>')?;
                let flags = flags.split(',').collect::<HashSet<_>>();
                (flags.contains("UP") && flags.contains("RUNNING")).then_some(name)
            });
        } else if let Some(name) = device
            && let Some(address) = line
                .trim()
                .strip_prefix("inet ")
                .and_then(|s| s.split_whitespace().next())
        {
            if physical.contains(name) {
                snapshot.address(name, address);
            } else if name.starts_with("utun")
                || name.starts_with("ppp")
                || name.starts_with("ipsec")
            {
                snapshot.blocked = true;
            }
        }
    }
    for (routes, ipv6) in [(v4, false), (v6, true)] {
        for line in routes.lines() {
            let mut fields = line.split_whitespace();
            if let (Some(prefix), Some(_), Some(flags), Some(name)) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            {
                // macOS keeps scoped IPv6 defaults on inactive utun devices.
                if !flags.contains('U') || (ipv6 && flags.contains('I')) {
                    continue;
                }
                let prefix = if ipv6 && prefix == "default" {
                    "::/0"
                } else {
                    prefix
                };
                snapshot.route(
                    prefix,
                    name,
                    physical.contains(name),
                    u64::from(flags.contains('I')),
                );
            }
        }
    }
    snapshot
}

#[cfg(target_os = "linux")]
fn platform() -> Result<Snapshot> {
    let ip = ["/usr/sbin/ip", "/sbin/ip", "/usr/bin/ip", "/bin/ip"]
        .into_iter()
        .map(Path::new)
        .find(|p| p.is_file())
        .ok_or_else(unavailable)?;
    let addresses = read(ip, &["-j", "-4", "address", "show", "up"])?;
    let routes = |family| read(ip, &["-j", family, "route", "show", "table", "all"]);
    linux_snapshot(&addresses, &routes("-4")?, &routes("-6")?, |name| {
        !name.is_empty()
            && !name.contains('/')
            && name != ".."
            && name != "."
            && Path::new("/sys/class/net")
                .join(name)
                .join("device")
                .exists()
    })
}

#[cfg(any(test, target_os = "linux"))]
fn linux_snapshot(
    addresses: &str,
    v4: &str,
    v6: &str,
    physical: impl Fn(&str) -> bool,
) -> Result<Snapshot> {
    let parse =
        |text| serde_json::from_str::<Vec<serde_json::Value>>(text).map_err(|_| unavailable());
    let mut snapshot = Snapshot::default();
    for row in parse(addresses)? {
        let name = row["ifname"].as_str().ok_or_else(unavailable)?;
        if !physical(name) || row["operstate"] != "UP" {
            continue;
        }
        if let Some(addrs) = row["addr_info"].as_array() {
            for addr in addrs {
                if addr["family"] == "inet"
                    && addr["scope"] == "global"
                    && addr["tentative"] != true
                    && addr["deprecated"] != true
                    && let Some(ip) = addr["local"].as_str()
                {
                    snapshot.address(name, ip);
                }
            }
        }
    }
    for (routes, ipv6) in [(v4, false), (v6, true)] {
        for route in parse(routes)? {
            let dest = route["dst"].as_str().ok_or_else(unavailable)?;
            let name = route["dev"].as_str().unwrap_or_default();
            let prefix = if ipv6 && dest == "default" {
                "::/0"
            } else {
                dest
            };
            snapshot.route(
                prefix,
                name,
                physical(name),
                route["metric"].as_u64().unwrap_or_default(),
            );
        }
    }
    Ok(snapshot)
}

#[cfg(windows)]
fn platform() -> Result<Snapshot> {
    let system = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(unavailable)?;
    let shell = system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    // All command text is constant. Do not interpolate a user-supplied alias.
    let script = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
# A source IPv4 address alone is ambiguous in weak-host mode. Only
# enroll connected hardware using strong-host send and receive.
$hardware = @(Get-NetAdapter -Physical | Where-Object { $_.Status -eq 'Up' } | ForEach-Object { $_.InterfaceIndex })
$physical = @(Get-NetIPInterface -AddressFamily IPv4 | Where-Object {
  $_.InterfaceIndex -in $hardware -and $_.ConnectionState -eq 'Connected' -and
  $_.WeakHostSend -eq 'Disabled' -and $_.WeakHostReceive -eq 'Disabled'
} | ForEach-Object { $_.InterfaceIndex })
$ip = @(Get-NetIPAddress -AddressFamily IPv4 | Where-Object {
  $_.InterfaceIndex -in $physical -and $_.AddressState -eq 'Preferred' -and !$_.SkipAsSource
} | ForEach-Object { @{name=$_.InterfaceAlias; address=$_.IPAddress} })
$routes = @(Get-NetRoute -PolicyStore ActiveStore | Where-Object {
  $_.DestinationPrefix -in '0.0.0.0/0','0.0.0.0/1','128.0.0.0/1','::/0','::/1','8000::/1'
} | ForEach-Object {
  @{name=$_.InterfaceAlias; prefix=$_.DestinationPrefix; physical=($_.InterfaceIndex -in $physical);
    metric=([long]$_.RouteMetric + [long]$_.InterfaceMetric)}
})
@{addresses=$ip; routes=$routes} | ConvertTo-Json -Depth 4 -Compress
"#;
    let data = read(
        &shell,
        &[
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ],
    )?;
    windows_snapshot(&data)
}

#[cfg(any(test, windows))]
fn windows_snapshot(data: &str) -> Result<Snapshot> {
    #[derive(Deserialize)]
    struct Route {
        name: String,
        prefix: String,
        physical: bool,
        metric: u64,
    }
    #[derive(Deserialize)]
    struct Report {
        addresses: Vec<NetworkLink>,
        routes: Vec<Route>,
    }
    let report: Report =
        serde_json::from_str(data.trim_start_matches('\u{feff}')).map_err(|_| unavailable())?;
    let mut snapshot = Snapshot::default();
    for link in report.addresses {
        snapshot.address(&link.name, &link.address.to_string());
    }
    for route in report.routes {
        snapshot.route(&route.prefix, &route.name, route.physical, route.metric);
    }
    Ok(snapshot)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn platform() -> Result<Snapshot> {
    Err(unavailable())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_source_per_interface_with_no_ambiguous_addresses() {
        let mut data = Snapshot::default();
        for name in ["a", "b", "c"] {
            data.route("default", name, true, 0);
            data.address(name, "192.0.2.1");
        }
        for invalid in [
            "0.0.0.0",
            "127.0.0.1",
            "169.254.1.2",
            "224.1.2.3",
            "255.255.255.255",
        ] {
            data.address("a", invalid);
        }
        data.address("a", "192.0.2.2");
        data.address("a", "192.0.2.3");
        data.address("no-route", "192.0.2.4");
        data.route("default", "a", true, 10);
        let links = data.select();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].address, Ipv4Addr::new(192, 0, 2, 2));
    }

    #[test]
    fn mac_same_gateway_still_has_two_interfaces() {
        let hardware = "Device: en3\nDevice: en0\nDevice: bridge0";
        let config = "en0: flags=1<UP,RUNNING>\n\tinet 192.0.2.10 netmask 0xffffff00\n\
                      en3: flags=1<UP,RUNNING>\n\tinet 192.0.2.11 netmask 0xffffff00\n\
                      feth2: flags=1<UP,RUNNING>\n\tinet 198.51.100.1\n";
        let routes = "default 192.0.2.1 UGScIg en3\ndefault 192.0.2.1 UGScg en0\n";
        let scoped = "default fe80::%utun0 UGcIg utun0";
        let links = mac_snapshot(hardware, config, routes, scoped).select();
        assert_eq!(
            links.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(),
            ["en0", "en3"]
        );
        for extra in ["default link#9 UGScg utun2", "0/1 10.1.0.1 UGSc utun3"] {
            assert!(
                mac_snapshot(hardware, config, &format!("{routes}{extra}"), "")
                    .select()
                    .is_empty()
            );
        }
        let tunnel = "utun0: flags=1<UP,RUNNING>\n\tinet 10.1.0.1\n";
        assert!(
            mac_snapshot(hardware, &format!("{config}{tunnel}"), routes, "")
                .select()
                .is_empty()
        );
    }

    #[test]
    fn linux_requires_live_hardware_and_checks_policy_routes() {
        let addrs = r#"[
            {"ifname":"enp9","operstate":"UP","addr_info":[
                {"family":"inet","scope":"global","local":"192.0.2.1","tentative":true},
                {"family":"inet","scope":"global","local":"192.0.2.2"}]},
            {"ifname":"enp8","operstate":"DOWN","addr_info":[
                {"family":"inet","scope":"global","local":"192.0.2.3"}]},
            {"ifname":"docker0","operstate":"UP","addr_info":[
                {"family":"inet","scope":"global","local":"198.51.100.1"}]}
        ]"#;
        let routes = r#"[{"dst":"default","dev":"enp8"},{"dst":"default","dev":"enp9"},
                         {"dst":"198.51.100.0/24","dev":"docker0"}]"#;
        let physical = |name: &str| name.starts_with("enp");
        let links = linux_snapshot(addrs, routes, "[]", physical)
            .unwrap()
            .select();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].address, Ipv4Addr::new(192, 0, 2, 2));
        let policy = r#"[{"dst":"default","dev":"wg0","table":51820}]"#;
        assert!(
            linux_snapshot(addrs, routes, policy, physical)
                .unwrap()
                .select()
                .is_empty()
        );
        assert!(linux_snapshot(addrs, routes, "invalid", physical).is_err());
    }

    #[test]
    fn windows_interface_alias_metric_and_vpn() {
        let data = r#"{"addresses":[{"name":"以太网","address":"192.0.2.10"},
                            {"name":"USB Wi-Fi","address":"192.0.2.11"}],
            "routes":[{"name":"以太网","prefix":"0.0.0.0/0","physical":true,"metric":30},
                      {"name":"USB Wi-Fi","prefix":"0.0.0.0/0","physical":true,"metric":20}]}"#;
        let links = windows_snapshot(data).unwrap().select();
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].name, "USB Wi-Fi");
        assert_eq!(links[1].name, "以太网");
        let tunnel = data.replacen("true", "false", 1);
        assert!(windows_snapshot(&tunnel).unwrap().select().is_empty());
        assert!(windows_snapshot("{}").is_err());
    }

    #[test]
    #[ignore = "read-only check of the host's network configuration"]
    fn native_discovery() {
        let links = discover().unwrap();
        let unique = links.iter().map(|l| l.address).collect::<HashSet<_>>();
        assert_eq!(links.len(), unique.len());
        println!("Eligible IPv4 interfaces: {}", links.len());
    }
}
