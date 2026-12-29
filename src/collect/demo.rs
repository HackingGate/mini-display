use crate::icons::{self, BATTERY};
use crate::metrics::Metrics;
use crate::words::ETHERNET;

/// Sample values, for screenshots and tests. The same step always gives the
/// same values; the rates differ from step to step.
pub fn demo(m: &Metrics, step: u32, plugged: bool) {
    let s = f64::from(step);
    let wave = 0.55 + 0.3 * (s * 0.21).sin() + 0.15 * (s * 0.83).sin();
    m.text("host.name", "homelab");
    m.text("os.name", "Debian GNU/Linux 13 (trixie)");
    m.text("os.kernel", "6.12.57+deb13-arm64");
    m.text("board.name", "Example Board");
    m.duration("uptime", 93784);
    m.number("cpu.percent", 23.0, 0, "%");
    for (core, usage) in [41.0, 9.0, 27.0, 15.0].into_iter().enumerate() {
        m.number(&format!("cpu.{core}.percent"), usage, 0, "%");
    }
    m.number("cpu.temp", 48.2, 0, "°C");
    m.number("load.1", 0.42, 2, "");
    m.bytes("mem.used", 1.02e9);
    m.bytes("mem.total", 4.1e9);
    m.number("mem.percent", 26.0, 0, "%");
    m.bytes("disk.free", 1.76e11);
    m.number("disk.percent", 25.0, 0, "%");
    m.number("fan.rpm", 2340.0, 0, "rpm");
    m.number("battery.percent", 87.0, 0, "%");
    m.word("battery.status", if plugged { "Not charging" } else { "Discharging" });
    m.number("battery.voltage", 7.92, 2, "V");
    m.number("battery.power", 6.4, 1, "W");
    m.icon("battery.icon", BATTERY[3]);
    m.icon("battery.number", &icons::numbered(87.0, false));
    for key in ["charger.online", "power.external"] {
        m.number(key, f64::from(u8::from(plugged)), 0, "");
    }
    if plugged {
        m.number("charger.voltage", 5.03, 1, "V");
    } else {
        m.clear("charger.voltage");
    }
    m.text("net.uplink", "eth0");
    m.word("net.type", ETHERNET);
    m.bitrate("net.rx_rate", 212e6 * wave);
    m.bitrate("net.tx_rate", 24e6 * wave);
    // Only the example traffic.ini supplies these, from vnStat.
    m.bytes("traffic.today", 3.42e9);
    m.bytes("traffic.today.down", 2.91e9);
    m.bytes("traffic.today.up", 5.1e8);
    m.bytes("traffic.month", 8.71e10);
    m.bytes("traffic.month.down", 7.3e10);
    m.bytes("traffic.month.up", 1.41e10);
    m.text("net.ip", "192.0.2.42");
    m.text("net.ip6", "2001:db8:1234:5678:9abc:def0:1234:5678");
    m.text("net.gateway", "192.0.2.1");
    m.text("net.lan_ip", "198.51.100.1");
    m.text("wifi.ssid", "Example Net");
    m.number("wifi.signal", -65.0, 0, "dBm");
    m.icon("wifi.icon", icons::wifi(-65));
    m.text("wifi.ap.ssid", "Example");
    m.number("wifi.ap.clients", 5.0, 0, "");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nothing stays of other sample values.
    #[test]
    fn gives_the_same_again() {
        let (fresh, used) = (Metrics::default(), Metrics::default());
        demo(&fresh, 1, false);
        for plugged in [false, true, false] {
            demo(&used, 1, plugged);
        }
        assert_eq!(used.list(), fresh.list());
    }
}
