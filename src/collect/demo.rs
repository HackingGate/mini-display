use crate::icons;
use crate::metrics::Metrics;
use crate::words::ETHERNET;

/// What the machine of the sample values runs on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Supply {
    #[default]
    Battery,
    /// A battery that is nearly empty.
    Low,
    Charging,
    /// External power, with a battery that does not charge.
    Plugged,
    /// No battery, and no charger that tells anything.
    None,
}

impl Supply {
    /// What can follow `--demo=`.
    pub const NAMES: [(&str, Supply); 4] = [
        ("plugged", Supply::Plugged),
        ("charging", Supply::Charging),
        ("low", Supply::Low),
        ("none", Supply::None),
    ];
}

fn demo_power(m: &Metrics, supply: Supply) {
    let (percent, status, volts) = match supply {
        Supply::Battery => (87.0, "Discharging", 7.92),
        Supply::Plugged => (87.0, "Not charging", 7.92),
        Supply::Charging => (44.0, "Charging", 7.68),
        Supply::Low => (9.0, "Discharging", 6.95),
        Supply::None => {
            for of in ["percent", "status", "voltage", "power", "icon", "number"] {
                m.clear(&format!("battery.{of}"));
            }
            for key in ["charger.online", "charger.voltage", "power.external"] {
                m.clear(key);
            }
            return;
        }
    };
    let charging = supply == Supply::Charging;
    let plugged = charging || supply == Supply::Plugged;
    m.number("battery.percent", percent, 0, "%");
    m.word("battery.status", status);
    m.number("battery.voltage", volts, 2, "V");
    m.number("battery.power", 6.4, 1, "W");
    m.icon("battery.icon", icons::battery_level(percent, charging));
    m.icon("battery.number", &icons::numbered(percent, charging));
    for key in ["charger.online", "power.external"] {
        m.number(key, f64::from(u8::from(plugged)), 0, "");
    }
    if plugged {
        m.number("charger.voltage", 5.03, 1, "V");
    } else {
        m.clear("charger.voltage");
    }
}

/// Sample values, for screenshots and tests. The same step always gives the
/// same values; the rates differ from step to step.
pub fn demo(m: &Metrics, step: u32, supply: Supply) {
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
    demo_power(m, supply);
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
        demo(&fresh, 1, Supply::Battery);
        let others = Supply::NAMES.map(|(_, supply)| supply);
        for supply in others.into_iter().chain([Supply::Battery]) {
            demo(&used, 1, supply);
        }
        assert_eq!(used.list(), fresh.list());
        demo(&used, 1, Supply::None);
        for key in ["battery.icon", "battery.percent", "power.external"] {
            assert!(used.get(key).is_none(), "{key}");
        }
    }
}
