//! File systems, the cores of the CPU, the battery and the charger, and the `[metric.*]` sections that
//! need no command.
use super::Collector;
use super::source::{Definition, Sample};
use crate::config::Config;
use crate::files;
use crate::icons;
use crate::metrics::Metrics;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// The root file system, and the names and paths in `[disks]`.
pub struct Disks(Vec<(String, String)>);

/// How busy each core of the CPU is: all the time that it counted, and how much of
/// that it had nothing to do.
#[derive(Default)]
pub struct Cores(BTreeMap<String, (u64, u64)>);

/// The battery and the charger.
pub struct Power;

/// The `[metric.*]` sections that need no command.
pub struct Definitions(pub Vec<Definition>);

/// The entries of a directory in /sys, by name.
fn list(dir: impl AsRef<Path>) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut paths: Vec<_> = entries.map(|e| e.path()).collect();
    paths.sort();
    paths
}

impl Disks {
    pub fn new(config: &Config) -> Disks {
        let own = config.pairs("disks").into_iter();
        let own = own.map(|(name, path)| (format!("disk.{name}"), path.to_owned()));
        Disks([("disk".to_owned(), "/".to_owned())].into_iter().chain(own).collect())
    }
}

impl Collector for Disks {
    fn collect(&mut self, m: &Metrics) {
        for (key, path) in &self.0 {
            collect_disk(m, key, path);
        }
    }
}

impl Cores {
    /// Those in the text of /proc/stat, by the number of the core.
    pub fn parse(text: &str) -> Cores {
        let core = |line: &str| {
            let mut words = line.strip_prefix("cpu")?.split_ascii_whitespace();
            let name = words.next().filter(|_| !line.starts_with("cpu "))?;
            name.parse::<u32>().ok()?;
            // user, nice, system, idle, iowait, irq, softirq and steal
            let times: Vec<u64> = words.take(8).map_while(|word| word.parse().ok()).collect();
            let sum = |times: &[u64]| times.iter().fold(0u64, |a, b| a.saturating_add(*b));
            Some((name.to_owned(), (sum(&times), sum(times.get(3..5)?))))
        };
        Cores(text.lines().filter_map(core).collect())
    }

    /// The percentage since `before`; None if no time went by.
    fn usage(&self, before: &Cores, core: &str) -> Option<f64> {
        let (now, then) = (self.0.get(core)?, before.0.get(core)?);
        let all = now.0.checked_sub(then.0).filter(|all| *all > 0)? as f64;
        // The kernel's count of what was idle can go back a little.
        let idle = now.1.saturating_sub(then.1) as f64;
        Some((100.0 * (1.0 - idle / all)).clamp(0.0, 100.0))
    }
}

impl Collector for Cores {
    fn collect(&mut self, m: &Metrics) {
        let now = Cores::parse(&fs::read_to_string("/proc/stat").unwrap_or_default());
        let key = |core: &str| format!("cpu.{core}.percent");
        // A core can be turned off.
        self.0.keys().filter(|core| !now.0.contains_key(*core)).for_each(|c| m.clear(&key(c)));
        for core in now.0.keys() {
            if let Some(usage) = now.usage(self, core) {
                m.number(&key(core), usage, 0, "%");
            }
        }
        *self = now;
    }
}

impl Collector for Power {
    fn collect(&mut self, m: &Metrics) {
        collect_power(Path::new("/sys/class/power_supply"), m);
    }
}

impl Collector for Definitions {
    fn collect(&mut self, m: &Metrics) {
        let mut sample = Sample::new(Instant::now());
        for definition in &mut self.0 {
            definition.collect(m, &mut sample);
        }
    }
}

/// The file system at `path`, as metrics that start with `key`.
fn collect_disk(m: &Metrics, key: &str, path: &str) {
    let (free_key, percent_key) = (format!("{key}.free"), format!("{key}.percent"));
    let Some(s) = rustix::fs::statvfs(path).ok().filter(|s| s.f_blocks > 0) else {
        m.clear(&free_key);
        m.clear(&percent_key);
        return;
    };
    let used = s.f_blocks.saturating_sub(s.f_bfree) as f64;
    let free = s.f_bavail as f64;
    m.bytes(&free_key, free * s.f_frsize as f64);
    // As df does.
    m.number(&percent_key, used / (used + free).max(1.0) * 100.0, 0, "%");
}

/// The metric has this value now, or none.
fn put(m: &Metrics, key: &str, value: Option<f64>, decimals: usize, unit: &str) {
    match value {
        Some(value) => m.number(key, value, decimals, unit),
        None => m.clear(key),
    }
}

/// What the files in `dir` tell. Without a battery, nothing stays of the last one.
fn collect_battery(dir: Option<&Path>, m: &Metrics) {
    let number = |file| files::number(dir?.join(file)).map(|v| v as f64);
    let status = dir.and_then(|dir| files::line(dir.join("status"))).unwrap_or_default();
    m.word("battery.status", &status);
    let percent = number("capacity");
    put(m, "battery.percent", percent, 0, "%");
    let charges = status == "Charging";
    let icon = percent.map_or("", |percent| {
        let level = (percent.clamp(0.0, 100.0) as usize + 12) / 25;
        if charges { icons::CHARGING } else { icons::BATTERY[level] }
    });
    m.icon("battery.icon", icon);
    let numbered = percent.map(|percent| icons::numbered(percent, charges));
    m.icon("battery.number", &numbered.unwrap_or_default());
    let volts = number("voltage_now").map(|uv| uv / 1e6);
    put(m, "battery.voltage", volts, 2, "V");
    let watts = number("power_now")
        .map(|uw| uw / 1e6)
        .or_else(|| Some(volts? * (number("current_now")? / 1e6)));
    // Drivers disagree on the sign; battery.status gives the direction.
    put(m, "battery.power", watts.map(f64::abs), 1, "W");
}

fn collect_power(supplies: &Path, m: &Metrics) {
    let (mut battery, mut online, mut voltage) = (None, None, None);
    for dir in list(supplies) {
        let text = |file| files::line(dir.join(file)).unwrap_or_default();
        if text("scope") == "Device" {
            continue; // the battery of a mouse, not of this machine
        }
        if text("type") == "Battery" {
            battery = battery.or(Some(dir));
        } else if let Some(on) = files::number(dir.join("online")).map(|v| v != 0) {
            // Some ports tell a voltage also when nothing is plugged in.
            if on {
                voltage = files::number(dir.join("voltage_now")).or(voltage);
            }
            online = Some(on || online == Some(true));
        }
    }
    collect_battery(battery.as_deref(), m);
    put(m, "charger.voltage", voltage.map(|uv| uv as f64 / 1e6), 1, "V");
    let flag = |key, on: Option<bool>| put(m, key, on.map(|on| f64::from(u8::from(on))), 0, "");
    flag("charger.online", online);
    let status = m.get("battery.status").map(|status| status.value);
    let known = battery.is_some() || online.is_some();
    flag("power.external", known.then(|| on_external_power(online, status.as_deref())));
}

/// Without a charger to ask, the battery tells.
fn on_external_power(charger: Option<bool>, battery: Option<&str>) -> bool {
    charger.unwrap_or(matches!(battery, Some("Charging" | "Full")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::source::definitions;

    #[test]
    fn measures_cores() {
        let text = |a, b| {
            format!("cpu  9 9 9 9 9 9 9 9\ncpu0 {a} 0 0 60 40 0 0 0 0 0\ncpu1 {b} 0 0 5\ncpux 1\n")
        };
        let (before, now) = (Cores::parse(&text(0, 0)), Cores::parse(&text(50, 7)));
        assert_eq!(now.0.keys().collect::<Vec<_>>(), ["0"]);
        assert_eq!(now.usage(&before, "0"), Some(100.0));
        assert_eq!((before.usage(&now, "0"), now.usage(&now, "0")), (None, None));
        let half = Cores::parse("cpu0 25 0 0 75 50 0 0 0\n");
        assert_eq!(half.usage(&before, "0"), Some(50.0));

        let m = Metrics::default();
        let mut cores = Cores::default();
        m.number("cpu.999999.percent", 5.0, 0, "%");
        cores.0.insert("999999".to_owned(), (1, 1));
        cores.collect(&m);
        assert!(!cores.0.is_empty() && m.matching("cpu.*.percent").is_empty());
    }

    #[test]
    fn knows_external_power() {
        assert!(on_external_power(None, Some("Full")));
        assert!(!on_external_power(None, Some("Discharging")));
        assert!(!on_external_power(Some(false), Some("Full")));
        assert!(on_external_power(Some(true), Some("Discharging")));
    }

    /// What the kernel tells of batteries and chargers, in files of a test.
    struct Supplies(PathBuf);

    impl Supplies {
        fn new(name: &str) -> Supplies {
            let dir = format!("mini-display-{name}-{}", std::process::id());
            let supplies = Supplies(std::env::temp_dir().join(dir));
            let _ = fs::remove_dir_all(&supplies.0);
            supplies
        }

        fn put(&self, name: &str, files: &[(&str, &str)]) {
            let dir = self.0.join(name);
            fs::create_dir_all(&dir).unwrap();
            for (file, text) in files {
                fs::write(dir.join(file), format!("{text}\n")).unwrap();
            }
        }

        fn remove(&self, name: &str) {
            fs::remove_dir_all(self.0.join(name)).unwrap();
        }

        /// The values of these metrics now, "-" for none.
        fn values(&self, m: &Metrics, keys: &[&str]) -> String {
            collect_power(&self.0, m);
            let value = |key: &&str| m.get(key).map_or("-".to_owned(), |metric| metric.value);
            keys.iter().map(value).collect::<Vec<_>>().join(" ")
        }
    }

    impl Drop for Supplies {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn forgets_a_battery_and_a_charger_that_are_gone() {
        let (supplies, m) = (Supplies::new("gone"), Metrics::default());
        let battery = [
            ("type", "Battery"),
            ("status", "Discharging"),
            ("capacity", "42"),
            ("voltage_now", "7400000"),
            ("current_now", "-500000"),
        ];
        supplies.put("BAT0", &battery);
        // It belongs to something else.
        supplies.put("A_mouse", &[("type", "Battery"), ("scope", "Device"), ("capacity", "9")]);
        supplies.put("usb", &[("type", "USB"), ("online", "1"), ("voltage_now", "5100000")]);
        let keys = [
            "battery.percent",
            "battery.status",
            "battery.voltage",
            "battery.power",
            "battery.icon",
            "battery.number",
            "charger.online",
            "charger.voltage",
            "power.external",
        ];
        let all = "42 Discharging 7.40 3.7 battery-2 battery:42 1 5.1 1";
        assert_eq!(supplies.values(&m, &keys), all);
        // One value that cannot be read takes those with it that are made of it.
        fs::remove_file(supplies.0.join("BAT0/capacity")).unwrap();
        assert_eq!(supplies.values(&m, &keys), "- Discharging 7.40 3.7 - - 1 5.1 1");
        supplies.put("BAT0", &battery);
        supplies.remove("usb");
        let unplugged = "42 Discharging 7.40 3.7 battery-2 battery:42 - - 0";
        assert_eq!(supplies.values(&m, &keys), unplugged);
        supplies.remove("BAT0");
        assert_eq!(supplies.values(&m, &keys), "- - - - - - - - -");
        assert!(m.list().is_empty());
        supplies.put("BAT0", &battery);
        assert_eq!(supplies.values(&m, &keys), unplugged);
    }

    #[test]
    fn takes_the_voltage_of_a_charger_in_use_only() {
        let (supplies, m) = (Supplies::new("chargers"), Metrics::default());
        let keys = ["charger.online", "charger.voltage"];
        let usb = |online, volts| [("type", "USB"), ("online", online), ("voltage_now", volts)];
        // A port has a voltage also when nothing is plugged in.
        supplies.put("b_usb", &usb("0", "5000000"));
        assert_eq!(supplies.values(&m, &keys), "0 -");
        // One that does not tell its voltage, before and after the other.
        for name in ["a_ac", "c_ac"] {
            supplies.put(name, &[("type", "Mains"), ("online", "1")]);
            assert_eq!(supplies.values(&m, &keys), "1 -", "{name}");
            supplies.remove(name);
        }
        supplies.put("b_usb", &usb("1", "9000000"));
        for name in ["a_usb", "c_usb"] {
            supplies.put(name, &usb("0", "0"));
            assert_eq!(supplies.values(&m, &keys), "1 9.0", "{name}");
            supplies.remove(name);
        }
        supplies.put("b_usb", &usb("0", "9000000"));
        assert_eq!(supplies.values(&m, &keys), "0 -");
    }

    #[test]
    fn reads_disks_and_other_metrics() {
        let mut config = Config::default();
        config.parse(
            "a",
            "[disks]\nroot = /\ngone = /nonexistent\n\
            [metric.free]\nfrom = disk.root.free\nscale = 0\nunit = GB\ndecimals = 1\n",
        );
        let m = Metrics::default();
        Disks::new(&config).collect(&m);
        Definitions(definitions(&config)).collect(&m);
        // Other programs may write between the two readings.
        let percent = |key| m.num(key).unwrap();
        assert!((percent("disk.root.percent") - percent("disk.percent")).abs() < 5.0);
        assert!(m.get("disk.root.free").is_some() && m.get("disk.gone.free").is_none());
        let free = m.get("free").unwrap();
        assert_eq!((free.value.as_str(), free.unit.as_str()), ("0.0", "GB"));
    }
}
