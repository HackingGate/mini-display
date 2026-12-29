//! Through nl80211: the network that this machine joined and its signal, and those that it
//! offers as an access point with their clients.
use super::Collector;
use super::netlink::{DUMP, Netlink, attribute, attributes, text, u16_at, u32_at};
use crate::icons;
use crate::metrics::Metrics;
use linux_raw_sys::netlink::{nl80211_attrs, nl80211_commands, nl80211_iftype, nl80211_sta_info};
use rustix::net::netlink::GENERIC;
use std::io;
use std::time::Duration;

/// The numbers of the generic netlink controller, from linux/genetlink.h.
const CONTROLLER: u16 = 16;
const GET_FAMILY: u8 = 3;
const FAMILY_ID: u16 = 1;
const FAMILY_NAME: u16 = 2;

const GET_INTERFACE: u8 = nl80211_commands::NL80211_CMD_GET_INTERFACE as u8;
const GET_STATION: u8 = nl80211_commands::NL80211_CMD_GET_STATION as u8;
const NEW_STATION: u8 = nl80211_commands::NL80211_CMD_NEW_STATION as u8;
const INDEX: u16 = nl80211_attrs::NL80211_ATTR_IFINDEX as u16;
const NAME: u16 = nl80211_attrs::NL80211_ATTR_IFNAME as u16;
const KIND: u16 = nl80211_attrs::NL80211_ATTR_IFTYPE as u16;
const SSID: u16 = nl80211_attrs::NL80211_ATTR_SSID as u16;
const STATION: u16 = nl80211_attrs::NL80211_ATTR_STA_INFO as u16;
const SIGNAL: u16 = nl80211_sta_info::NL80211_STA_INFO_SIGNAL as u16;
/// The kinds of interfaces that others join. The second is one of Wi-Fi Direct.
const ACCESS_POINTS: [u32; 2] =
    [nl80211_iftype::NL80211_IFTYPE_AP as u32, nl80211_iftype::NL80211_IFTYPE_P2P_GO as u32];
/// Command, version and two bytes of nothing.
const HEADER: usize = 4;

#[derive(Default)]
struct Interface {
    index: u32,
    name: String,
    ssid: String,
    kind: u32,
    /// How many joined it.
    clients: u32,
    /// That of the access point it joined, in dBm.
    signal: Option<i8>,
}

impl Interface {
    fn is_access_point(&self) -> bool {
        ACCESS_POINTS.contains(&self.kind)
    }
}

/// Remembers which interfaces had an SSID, to clear those that are gone.
#[derive(Default)]
pub struct Wifi {
    named: Vec<String>,
}

fn interface(body: &[u8]) -> Interface {
    let mut found = Interface::default();
    for (kind, value) in attributes(body, HEADER) {
        match kind {
            INDEX => found.index = u32_at(value, 0).unwrap_or(0),
            NAME => found.name = text(value),
            KIND => found.kind = u32_at(value, 0).unwrap_or(0),
            SSID => found.ssid = text(value),
            _ => {}
        }
    }
    found
}

/// The signal in a description of a station, which is whoever is at the other end.
fn signal(body: &[u8]) -> Option<i8> {
    let (_, station) = attributes(body, HEADER).find(|(kind, _)| *kind == STATION)?;
    let (_, value) = attributes(station, 0).find(|(kind, _)| *kind == SIGNAL)?;
    value.first().map(|byte| *byte as i8)
}

/// All Wi-Fi interfaces, and who is at the other end of each.
fn ask() -> io::Result<Vec<Interface>> {
    let mut kernel = Netlink::open(Some(GENERIC))?;
    let mut request = vec![GET_FAMILY, 1, 0, 0];
    request.extend(attribute(FAMILY_NAME, b"nl80211\0"));
    let mut family = None;
    kernel.ask(CONTROLLER, 0, &request, |_, body| {
        let id = attributes(body, HEADER).find(|(kind, _)| *kind == FAMILY_ID);
        family = id.and_then(|(_, v)| u16_at(v, 0));
    })?;
    let family = family.ok_or(io::ErrorKind::NotFound)?;

    let mut interfaces = Vec::new();
    kernel.ask(family, DUMP, &[GET_INTERFACE, 1, 0, 0], |_, b| interfaces.push(interface(b)))?;
    for i in &mut interfaces {
        let mut request = vec![GET_STATION, 1, 0, 0];
        request.extend(attribute(INDEX, &i.index.to_ne_bytes()));
        // An interface that just went away has nobody at the other end.
        let _ = kernel.ask(family, DUMP, &request, |_, body| {
            if body.first() == Some(&NEW_STATION) {
                i.clients += 1;
                i.signal = signal(body);
            }
        });
    }
    Ok(interfaces)
}

/// Reads bytes as a description of an interface and of a station.
pub fn read(bytes: &[u8]) {
    interface(bytes);
    signal(bytes);
}

impl Wifi {
    fn publish(&mut self, m: &Metrics, interfaces: &[Interface]) {
        let key = |name: &str| format!("wifi.{name}.ssid");
        let with_name = || interfaces.iter().filter(|i| !i.name.is_empty() && !i.ssid.is_empty());
        for name in self.named.drain(..).filter(|name| !with_name().any(|i| i.name == *name)) {
            m.clear(&key(&name));
        }
        for i in with_name() {
            m.text(&key(&i.name), &i.ssid);
            self.named.push(i.name.clone());
        }

        let joined = with_name().find(|i| !i.is_access_point());
        m.text("wifi.ssid", joined.map_or("", |i| &i.ssid));
        let signal = joined.and_then(|i| i.signal);
        match signal {
            Some(dbm) => m.number("wifi.signal", dbm.into(), 0, "dBm"),
            None => m.clear("wifi.signal"),
        }
        m.icon("wifi.icon", signal.map_or("", icons::wifi));

        // One network can have an interface for each band.
        let mut offered: Vec<&str> = Vec::new();
        for i in with_name().filter(|i| i.is_access_point()) {
            if !offered.contains(&i.ssid.as_str()) {
                offered.push(&i.ssid);
            }
        }
        m.text("wifi.ap.ssid", &offered.join(", "));
        let clients = interfaces.iter().filter(|i| i.is_access_point()).map(|i| i.clients);
        match clients.reduce(|a, b| a + b) {
            Some(n) => m.number("wifi.ap.clients", n.into(), 0, ""),
            None => m.clear("wifi.ap.clients"),
        }
    }
}

impl Collector for Wifi {
    /// Networks change less often than what goes through them.
    fn period(&self) -> Duration {
        Duration::from_secs(10)
    }

    fn collect(&mut self, m: &Metrics) {
        self.publish(m, &ask().unwrap_or_default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AP: u32 = ACCESS_POINTS[0];
    const CLIENT: u32 = nl80211_iftype::NL80211_IFTYPE_STATION as u32;

    fn one(name: &str, kind: u32, ssid: &str, clients: u32, signal: Option<i8>) -> Interface {
        Interface { index: 1, name: name.into(), ssid: ssid.into(), kind, clients, signal }
    }

    /// The network that it joined and those that it offers are never taken for each other.
    #[test]
    fn tells_apart_what_it_joined_and_offers() {
        let (m, mut wifi) = (Metrics::default(), Wifi::default());
        let mut shows = |interfaces: &[Interface]| {
            wifi.publish(&m, interfaces);
            ["ssid", "signal", "icon", "ap.ssid", "ap.clients", "w0.ssid"].map(|key| {
                m.get(&format!("wifi.{key}")).map_or("-".to_owned(), |metric| metric.value)
            })
        };
        let joined = || one("w1", CLIENT, "Cafe", 1, Some(-65));
        let offers = [
            one("w0", AP, "Home", 2, Some(-40)),
            joined(),
            one("w2", AP, "Home", 1, None),
            one("w3", AP, "Guests", 0, None),
        ];
        assert_eq!(shows(&offers), ["Cafe", "-65", "net-wifi-3", "Home, Guests", "3", "Home"]);
        assert_eq!(shows(&[joined()]), ["Cafe", "-65", "net-wifi-3", "-", "-", "-"]);
        assert_eq!(shows(&offers[..1]), ["-", "-", "-", "Home", "2", "Home"]);
        // Not connected, and an access point that is not there yet.
        let idle = [one("w1", CLIENT, "", 0, None), one("w0", AP, "", 0, None)];
        assert_eq!(shows(&idle), ["-", "-", "-", "-", "0", "-"]);
        assert_eq!(shows(&[]), ["-"; 6]);
    }

    #[test]
    fn reads_a_signal() {
        let mut body = vec![NEW_STATION, 1, 0, 0];
        body.extend(attribute(INDEX, &3_u32.to_ne_bytes()));
        assert_eq!(signal(&body), None);
        body.extend(attribute(STATION, &attribute(SIGNAL, &[(-44_i8) as u8])));
        assert_eq!(signal(&body), Some(-44));
        let icons = [-120, -81, -80, -71, -70, -61, -60, -30].map(icons::wifi);
        let bars = icons.map(|name| name.rsplit_once('-').unwrap().1);
        assert_eq!(bars, ["1", "1", "2", "2", "3", "3", "4", "4"]);
    }
}
