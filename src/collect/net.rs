//! Uplink detection, addresses and throughput.
use super::Collector;
use super::netlink::{self, Netlink, attributes, u32_at};
use crate::config::Config;
use crate::files;
use crate::metrics::Metrics;
use crate::words;
use linux_raw_sys::net::net_device_flags;
use linux_raw_sys::netlink::{self as raw, rtattr_type_t};
use rustix::net::AddressFamily;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::time::Instant;

const GET_LINK: u16 = raw::RTM_GETLINK as u16;
const GET_ADDRESS: u16 = raw::RTM_GETADDR as u16;
const GET_ROUTE: u16 = raw::RTM_GETROUTE as u16;

/// How long the headers are, which the attributes follow.
const LINK: usize = size_of::<raw::ifinfomsg>();
const ADDRESS: usize = size_of::<raw::ifaddrmsg>();
const ROUTE: usize = size_of::<raw::rtmsg>();
const NEXT_HOP: usize = size_of::<raw::rtnexthop>();

const LINK_NAME: u16 = raw::IFLA_IFNAME as u16;
const LINK_MASTER: u16 = raw::IFLA_MASTER as u16;
const LINK_INFO: u16 = raw::IFLA_LINKINFO as u16;
const INFO_KIND: u16 = raw::IFLA_INFO_KIND as u16;
/// On a point-to-point link, this is the other side.
const ADDRESS_THERE: u16 = raw::IFA_ADDRESS as u16;
const ADDRESS_HERE: u16 = raw::IFA_LOCAL as u16;
const ROUTE_INTERFACE: u16 = rtattr_type_t::RTA_OIF as u16;
const ROUTE_GATEWAY: u16 = rtattr_type_t::RTA_GATEWAY as u16;
const ROUTE_METRIC: u16 = rtattr_type_t::RTA_PRIORITY as u16;
const ROUTE_NEXT_HOPS: u16 = rtattr_type_t::RTA_MULTIPATH as u16;
const ROUTE_VIA: u16 = rtattr_type_t::RTA_VIA as u16;
const UNICAST: u8 = raw::RTN_UNICAST as u8;
const MAIN: u8 = raw::rt_class_t::RT_TABLE_MAIN as u8;
const DEAD: u8 = raw::RTNH_F_DEAD as u8;

const UP: u32 = net_device_flags::IFF_UP as u32;
const LOOPBACK: u32 = net_device_flags::IFF_LOOPBACK as u32;
const RUNNING: u32 = net_device_flags::IFF_RUNNING as u32;

struct Link {
    index: u32,
    name: String,
    flags: u32,
    /// The bridge or VRF that it is a part of, or 0.
    master: u32,
    /// It stands for a routing table. No file in /sys tells that.
    is_vrf: bool,
}

#[derive(Clone, Copy)]
struct Route {
    /// In the main table, which is the one for all traffic without a rule of its own.
    main: bool,
    interface: u32,
    metric: u32,
    gateway: Option<IpAddr>,
}

fn ip(bytes: &[u8]) -> Option<IpAddr> {
    if let Ok(v4) = <[u8; 4]>::try_from(bytes) {
        return Some(Ipv4Addr::from(v4).into());
    }
    <[u8; 16]>::try_from(bytes).ok().map(|v6| Ipv6Addr::from(v6).into())
}

fn sys(interface: &str, file: &str) -> PathBuf {
    Path::new("/sys/class/net").join(interface).join(file)
}

fn is_devtype(interface: &str, kind: &str) -> bool {
    let text = fs::read_to_string(sys(interface, "uevent")).unwrap_or_default();
    text.lines().any(|l| l.strip_prefix("DEVTYPE=") == Some(kind))
}

fn links(kernel: &mut Netlink) -> io::Result<Vec<Link>> {
    let mut found = Vec::new();
    kernel.ask(GET_LINK, netlink::DUMP, &[0; LINK], |_, body| found.extend(link(body)))?;
    Ok(found)
}

fn link(body: &[u8]) -> Option<Link> {
    let value = |wanted| attributes(body, LINK).find(|(kind, _)| *kind == wanted);
    let (_, name) = value(LINK_NAME)?;
    let info = value(LINK_INFO).map(|(_, info)| info).unwrap_or_default();
    let mut kinds = attributes(info, 0).filter(|(kind, _)| *kind == INFO_KIND);
    Some(Link {
        index: u32_at(body, 4)?,
        name: netlink::text(name),
        flags: u32_at(body, 8)?,
        master: value(LINK_MASTER).and_then(|(_, master)| u32_at(master, 0)).unwrap_or(0),
        is_vrf: kinds.any(|(_, kind)| netlink::text(kind) == "vrf"),
    })
}

/// The interface and address of every address of the machine.
fn addresses(kernel: &mut Netlink) -> io::Result<Vec<(u32, IpAddr)>> {
    let mut found = Vec::new();
    kernel.ask(GET_ADDRESS, netlink::DUMP, &[0; ADDRESS], |_, body| found.extend(address(body)))?;
    Ok(found)
}

fn address(body: &[u8]) -> Option<(u32, IpAddr)> {
    let value = |wanted| attributes(body, ADDRESS).find(|(kind, _)| *kind == wanted);
    let (_, own) = value(ADDRESS_HERE).or_else(|| value(ADDRESS_THERE))?;
    Some((u32_at(body, 4)?, ip(own)?))
}

/// Default routes of every routing table, not only main: with VRFs or policy
/// routing the real uplink is in a table of its own, and main at most points at
/// the VRF device.
fn default_routes(kernel: &mut Netlink, family: AddressFamily) -> io::Result<Vec<Route>> {
    let mut found = Vec::new();
    let mut request = [0; ROUTE];
    request[0] = family.as_raw() as u8;
    kernel.ask(GET_ROUTE, netlink::DUMP, &request, |_, body| found.extend(default_route(body)))?;
    Ok(found)
}

/// The route, if it is one for all addresses.
fn default_route(body: &[u8]) -> Option<Route> {
    if (*body.get(1)?, *body.get(7)?) != (0, UNICAST) {
        return None;
    }
    let main = *body.get(4)? == MAIN;
    let mut route = Route { main, interface: 0, metric: 0, gateway: None };
    for (kind, value) in attributes(body, ROUTE) {
        match kind {
            ROUTE_METRIC => route.metric = u32_at(value, 0).unwrap_or(0),
            ROUTE_NEXT_HOPS => route.take_next_hop(value),
            _ => route.take(kind, value),
        }
    }
    Some(route)
}

impl Route {
    /// Takes what tells where the route goes.
    fn take(&mut self, kind: u16, value: &[u8]) {
        match kind {
            ROUTE_INTERFACE => self.interface = u32_at(value, 0).unwrap_or(0),
            ROUTE_GATEWAY => self.gateway = ip(value),
            // A gateway of the other family, after the number of that.
            ROUTE_VIA => self.gateway = value.get(2..).and_then(ip),
            _ => {}
        }
    }

    /// Takes the first of several ways that share the traffic, if it is not dead.
    fn take_next_hop(&mut self, mut hops: &[u8]) {
        while let (Some(len), Some(interface)) = (netlink::u16_at(hops, 0), u32_at(hops, 4)) {
            let Some(hop) = hops.get(..usize::from(len)).filter(|h| h.len() >= NEXT_HOP) else {
                return;
            };
            if hop[2] & DEAD == 0 {
                self.interface = interface;
                for (kind, value) in attributes(hop, NEXT_HOP) {
                    self.take(kind, value);
                }
                return;
            }
            hops = hops.get(hop.len().next_multiple_of(4)..).unwrap_or_default();
        }
    }
}

/// The default route that traffic without a rule of its own takes, and its interface. The main
/// table decides by metric. Where it points at a VRF, the best one inside of that is meant.
/// Without one in main, it is the best of the other tables.
fn best<'a>(routes: &'a [Route], links: &'a [Link]) -> Option<(&'a Route, &'a Link)> {
    let with_link = |route: &'a Route| {
        let link = links.iter().find(|l| l.index == route.interface)?;
        (link.flags & LOOPBACK == 0).then_some((route, link))
    };
    let (mut main, others): (Vec<_>, Vec<_>) =
        routes.iter().filter_map(with_link).partition(|(route, _)| route.main);
    // Metrics of different tables say little. Modems in raw-IP mode have no gateway, but neither
    // have routes that only lead to another table.
    let best_other = |vrf: Option<u32>| {
        let inside = others.iter().filter(|(_, l)| vrf.is_none_or(|vrf| l.master == vrf));
        let real = inside.filter(|(_, link)| !link.is_vrf);
        real.min_by_key(|(route, _)| (route.gateway.is_none(), route.metric)).copied()
    };
    main.sort_by_key(|(route, _)| route.metric);
    let through = |(route, link): (&'a Route, &'a Link)| match link.is_vrf {
        true => best_other(Some(link.index)),
        false => Some((route, link)),
    };
    main.into_iter().find_map(through).or_else(|| best_other(None))
}

/// Reads bytes as each of the answers above.
pub fn read(bytes: &[u8]) {
    let _ = (link(bytes), address(bytes), default_route(bytes));
}

/// What the names of interfaces tell. Each is a list of patterns.
#[derive(Default)]
struct Names {
    lan_first: Vec<String>,
    lan_never: Vec<String>,
    mobile: Vec<String>,
    tunnel: Vec<String>,
    hidden: Vec<String>,
}

fn any_matches(patterns: &[String], name: &str) -> bool {
    patterns.iter().any(|pattern| files::matches(pattern, name))
}

impl Names {
    fn new(config: &Config) -> Names {
        let list = |key| config.list("network", key).into_iter().map(str::to_owned).collect();
        Names {
            lan_first: list("lan_first"),
            lan_never: list("lan_never"),
            mobile: list("mobile"),
            tunnel: list("tunnel"),
            hidden: list("hidden"),
        }
    }

    fn kind(&self, interface: &str) -> &'static str {
        if sys(interface, "phy80211").exists() {
            words::WIFI
        } else if any_matches(&self.mobile, interface) || is_devtype(interface, "wwan") {
            words::MOBILE
        } else if any_matches(&self.tunnel, interface) || is_devtype(interface, "wireguard") {
            words::TUNNEL
        } else {
            words::ETHERNET
        }
    }

    /// How likely the interface is the inner side of a router; 0 = not at all.
    fn lan_rank(&self, interface: &str, wanted: Option<&str>) -> usize {
        if wanted.is_some() {
            return usize::from(wanted == Some(interface));
        }
        match self.lan_first.iter().position(|pattern| files::matches(pattern, interface)) {
            Some(i) => 2 + self.lan_first.len() - i,
            None if any_matches(&self.lan_never, interface) => 0,
            None if is_devtype(interface, "bridge") => 2,
            None => 1,
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
struct Counters {
    interface: String,
    received: u64,
    sent: u64,
}

impl Counters {
    fn read(interface: &str) -> Option<Counters> {
        let count = |name| files::line(sys(interface, "statistics").join(name))?.parse().ok();
        Some(Counters {
            interface: interface.to_owned(),
            received: count("rx_bytes")?,
            sent: count("tx_bytes")?,
        })
    }

    /// What was received and sent since `old`, unless the counters started over.
    fn since(&self, old: &Counters) -> Option<(u64, u64)> {
        let same = self.interface == old.interface;
        same.then_some((self.received.checked_sub(old.received)?, self.sent.checked_sub(old.sent)?))
    }
}

/// Counters, and when they had these values.
struct Sample {
    at: Instant,
    counters: Counters,
}

impl Sample {
    fn take(interface: &str) -> Option<Sample> {
        Some(Sample { counters: Counters::read(interface)?, at: Instant::now() })
    }

    /// The throughput since `old`, as metrics that start with `key`.
    fn publish_rates(&self, m: &Metrics, key: &str, old: &Sample) {
        let seconds = self.at.duration_since(old.at).as_secs_f64();
        let passed = self.counters.since(&old.counters).filter(|_| seconds > 0.0);
        if let Some((received, sent)) = passed {
            m.bitrate(&format!("{key}.rx_rate"), received as f64 * 8.0 / seconds);
            m.bitrate(&format!("{key}.tx_rate"), sent as f64 * 8.0 / seconds);
        }
    }
}

pub struct Net {
    wanted_uplink: Option<String>,
    wanted_lan: Option<String>,
    names: Names,
    last: Option<Sample>,
    /// The same for every interface that is up.
    interfaces: BTreeMap<String, Sample>,
}

impl Net {
    pub fn new(config: &Config) -> Net {
        let name = |key| config.get("network", key).map(str::to_owned);
        Net {
            wanted_uplink: name("uplink"),
            wanted_lan: name("lan"),
            names: Names::new(config),
            last: None,
            interfaces: BTreeMap::new(),
        }
    }

    /// The best default route, and the name of its interface.
    fn uplink(&self, kernel: &mut Netlink, links: &[Link]) -> Option<(String, Option<IpAddr>)> {
        for family in [AddressFamily::INET, AddressFamily::INET6] {
            let mut routes = default_routes(kernel, family).unwrap_or_default();
            if let Some(wanted) = &self.wanted_uplink {
                let link = links.iter().find(|l| l.name == *wanted);
                routes.retain(|route| link.is_some_and(|l| l.index == route.interface));
            }
            if let Some((route, link)) = best(&routes, links) {
                return Some((link.name.clone(), route.gateway));
            }
        }
        self.wanted_uplink.clone().map(|name| (name, None))
    }

    fn publish_addresses(&self, m: &Metrics, links: &[Link], all: &[(u32, IpAddr)], uplink: &str) {
        let (mut own4, mut own6, mut lan) = (None, None, None);
        let mut best = 0;
        for (index, address) in all {
            let Some(link) = links.iter().find(|l| l.index == *index) else { continue };
            if link.flags & UP == 0 || link.flags & LOOPBACK != 0 {
                continue;
            }
            let is_uplink = link.name == uplink;
            match address {
                IpAddr::V4(_) if is_uplink => own4 = own4.or(Some(address)),
                IpAddr::V4(_) if link.flags & RUNNING != 0 => {
                    let rank = self.names.lan_rank(&link.name, self.wanted_lan.as_deref());
                    if rank > best {
                        (best, lan) = (rank, Some(address));
                    }
                }
                IpAddr::V6(v6) if is_uplink => {
                    let global = !v6.is_unicast_link_local() && !v6.is_unique_local();
                    own6 = own6.or(global.then_some(address));
                }
                _ => {}
            }
        }
        for (key, address) in [("net.ip", own4), ("net.ip6", own6), ("net.lan_ip", lan)] {
            m.text(key, &address.map(IpAddr::to_string).unwrap_or_default());
        }
    }

    /// Publishes throughput and address of each interface under its name.
    fn publish_interfaces(&mut self, m: &Metrics, links: &[Link], all: &[(u32, IpAddr)]) {
        let mut before = std::mem::take(&mut self.interfaces);
        let hidden = &self.names.hidden;
        let wanted = |l: &&Link| {
            l.flags & UP != 0 && l.flags & LOOPBACK == 0 && !any_matches(hidden, &l.name)
        };
        for link in links.iter().filter(wanted) {
            let key = format!("net.{}", link.name);
            let own = all.iter().find(|(index, ip)| *index == link.index && ip.is_ipv4());
            m.text(&format!("{key}.ip"), &own.map(|(_, ip)| ip.to_string()).unwrap_or_default());
            let Some(now) = Sample::take(&link.name) else { continue };
            if let Some(old) = before.remove(&link.name) {
                now.publish_rates(m, &key, &old);
            }
            self.interfaces.insert(link.name.clone(), now);
        }
        for gone in before.keys() {
            for value in ["ip", "rx_rate", "tx_rate"] {
                m.clear(&format!("net.{gone}.{value}"));
            }
        }
    }
}

impl Collector for Net {
    fn collect(&mut self, m: &Metrics) {
        let mut name = self.wanted_uplink.clone().unwrap_or_default();
        if let Ok(mut kernel) = Netlink::open(None) {
            let links = links(&mut kernel).unwrap_or_default();
            let (uplink, gateway) = self.uplink(&mut kernel, &links).unwrap_or_default();
            let all = addresses(&mut kernel).unwrap_or_default();
            self.publish_addresses(m, &links, &all, &uplink);
            self.publish_interfaces(m, &links, &all);
            m.text("net.gateway", &gateway.map(|g| g.to_string()).unwrap_or_default());
            name = uplink;
        }
        m.text("net.uplink", &name);

        let Some(now) = Some(&name).filter(|n| !n.is_empty()).and_then(|n| Sample::take(n)) else {
            m.clear("net.rx_rate");
            m.clear("net.tx_rate");
            m.word("net.type", if name.is_empty() { words::NO_UPLINK } else { "" });
            self.last = None;
            return;
        };
        m.word("net.type", self.names.kind(&name));
        if let Some(old) = &self.last {
            now.publish_rates(m, "net", old);
        }
        self.last = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A message with attributes of these numbers, as they are in the kernel's
    /// headers.
    fn message(header: &[u8], attributes: &[(u16, &[u8])]) -> Vec<u8> {
        let all = attributes.iter().map(|(kind, value)| netlink::attribute(*kind, value));
        all.fold(header.to_vec(), |message, attribute| [message, attribute].concat())
    }

    #[test]
    fn reads_what_the_kernel_answers() {
        // Number 7, up and running.
        let header = [0, 7, 0x41, 0u32].map(u32::to_ne_bytes).concat();
        let named = |name| link(&message(&header, &[(4, &[1]), (1, &[2; 6]), (3, name)])).unwrap();
        let found = named(b"eth0\0");
        assert_eq!((found.index, found.name.as_str()), (7, "eth0"));
        assert_eq!((found.flags, found.master, found.is_vrf), (UP | RUNNING, 0, false));
        let of_kind = |kind| {
            let info = netlink::attribute(1, kind);
            let nested = [(3, &b"x\0"[..]), (10, &[9, 0, 0, 0]), (18, &info)];
            let found = link(&message(&header, &nested)).unwrap();
            (found.master, found.is_vrf)
        };
        let nine = u32::from_ne_bytes([9, 0, 0, 0]);
        assert_eq!((of_kind(b"vrf\0"), of_kind(b"bridge\0")), ((nine, true), (nine, false)));
        // Linux takes any bytes for a name.
        assert_eq!(named(b"wan\xff\0").name, "wan\u{fffd}");
        assert!(link(&message(&header, &[(1, &[2; 6])])).is_none());

        let header = [[2, 32, 0, 0], 7u32.to_ne_bytes()].concat();
        let [own, other]: [(u16, &[u8]); 2] = [(2, &[10, 0, 0, 1]), (1, &[10, 0, 0, 2])];
        let ip = |last| Some((7, IpAddr::from([10, 0, 0, last])));
        assert_eq!(address(&message(&header, &[other, own])), ip(1));
        assert_eq!(address(&message(&header, &[other])), ip(2));
        assert_eq!(address(&message(&header, &[(2, &[10])])), None);

        let route = |family, bits, kind, attributes: &[_]| {
            let header = [family, bits, 0, 0, 254, 3, 0, kind, 0, 0, 0, 0];
            let route = default_route(&message(&header, attributes))?;
            Some((route.interface, route.metric, route.gateway))
        };
        let (interface, metric) = (7u32.to_ne_bytes(), 100u32.to_ne_bytes());
        let through: [(u16, &[u8]); 4] =
            [(8, &[1]), (5, &[10, 0, 0, 2]), (4, &interface), (6, &metric)];
        assert_eq!(route(2, 0, 1, &through), Some((7, 100, Some(IpAddr::from([10, 0, 0, 2])))));
        let mut v6 = [0; 16];
        v6[0] = 0xfd;
        assert_eq!(route(10, 0, 1, &[(5, &v6)]), Some((0, 0, Some(IpAddr::from(v6)))));
        // Two that share the traffic, of which the first is dead, and one that is cut short.
        let hop = |flags, interface: u32, attributes: &[_]| {
            let header = [[0, 0, flags, 0], interface.to_ne_bytes()].concat();
            let mut hop = message(&header, attributes);
            let len = hop.len() as u16;
            hop[..2].copy_from_slice(&len.to_ne_bytes());
            hop
        };
        let first = hop(DEAD, 7, &[(5, &[10, 0, 0, 2])]);
        let second = hop(0, 8, &[(18, &[&[10, 0], &v6[..]].concat())]);
        let both = [first.clone(), second.clone()].concat();
        assert_eq!(route(2, 0, 1, &[(9, &both)]), Some((8, 0, Some(IpAddr::from(v6)))));
        assert_eq!(route(2, 0, 1, &[(9, &both[..both.len() - 1])]), Some((0, 0, None)));
        assert_eq!(route(2, 0, 1, &[(9, &[0; 16])]), Some((0, 0, None)));
        // For some addresses only, and one that refuses.
        assert_eq!(route(2, 24, 1, &through), None);
        assert_eq!(route(2, 0, 7, &through), None);
    }

    /// As the kernel chooses for traffic without a rule of its own.
    #[test]
    fn finds_the_uplink() {
        let link = |index, name: &str, master| {
            let flags = UP | if name == "lo" { LOOPBACK } else { 0 };
            Link { index, name: name.into(), flags, master, is_vrf: name.starts_with("vrf") }
        };
        let links = [
            link(1, "lo", 0),
            link(2, "eth0", 6),
            link(3, "eth1", 7),
            link(4, "wwan0", 0),
            link(5, "eth2", 0),
            link(6, "vrf-a", 0),
            link(7, "vrf-b", 0),
        ];
        let route = |main, interface, metric, last: u8| Route {
            main,
            interface,
            metric,
            gateway: (last > 0).then(|| IpAddr::from([10, 0, 0, last])),
        };
        let found = |routes: &[Route]| {
            let (_, link) = best(routes, &links)?;
            Some(link.name.clone())
        };
        let name = |name: &str| Some(name.to_owned());
        // The metric decides, also for a modem without a gateway.
        assert_eq!(found(&[route(true, 5, 100, 1), route(true, 4, 50, 0)]), name("wwan0"));
        assert_eq!(found(&[route(true, 5, 100, 1), route(true, 4, 600, 0)]), name("eth2"));
        // What a rule sends elsewhere is not the uplink, whatever its metric.
        assert_eq!(found(&[route(false, 4, 0, 1), route(true, 5, 100, 1)]), name("eth2"));
        // Two VRFs, of which main prefers the second, and one that leads nowhere.
        let inside = [route(false, 2, 100, 1), route(false, 3, 600, 1), route(false, 6, 0, 0)];
        let with = |more: &[Route]| found(&[&inside, more].concat());
        assert_eq!(with(&[route(true, 6, 60, 0), route(true, 7, 50, 0)]), name("eth1"));
        assert_eq!(found(&[route(true, 6, 60, 0), route(true, 5, 70, 1)]), name("eth2"));
        // Nothing in main but a guard.
        assert_eq!(with(&[route(true, 1, 1, 0)]), name("eth0"));
        assert_eq!(found(&[route(true, 1, 1, 0)]), None);
    }

    #[test]
    fn ranks_the_inner_side() {
        let mut config = Config::default();
        config
            .load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("data/default.ini"))
            .expect("the defaults can be read");
        let names = Names::new(&config);
        let ranks = ["br-lan", "br0", "lan1", "eth9", "docker0"].map(|n| names.lan_rank(n, None));
        assert_eq!(ranks, [5, 4, 3, 1, 0]);
        assert_eq!(names.lan_rank("br-1234", None), 0);
        assert_eq!(names.lan_rank("docker0", Some("docker0")), 1);
        assert_eq!(names.lan_rank("br-lan", Some("docker0")), 0);
        assert_eq!(["wwan9", "wg9", "eth9"].map(|n| names.kind(n)), ["WWAN", "VPN", "ETH"]);
        assert!(any_matches(&names.hidden, "veth12ab"));
    }
}
