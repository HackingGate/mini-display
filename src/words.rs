//! The words of other languages. An English text is the key of its translation,
//! so that whatever has none is shown in English.
use crate::config::Config;
use crate::files::Dirs;
use crate::icons::Icons;
use crate::ui::template;
use std::collections::BTreeMap;

/// The decimal point.
pub const POINT: &str = ".";
pub const DAYS: &str = "{d}d {h}h";
pub const HOURS: &str = "{h}h {m}m";
pub const MINUTES: &str = "{m}m";
/// What `%c` and `%x` stand for in a time.
pub const DATE_AND_TIME: &str = "%a %b %e %H:%M:%S %Y";
pub const DATE: &str = "%m/%d/%y";
pub const BIT_RATES: &[&str] = &["bps", "kbps", "Mbps", "Gbps"];
pub const BYTES: &[&str] = &["B", "KB", "MB", "GB", "TB"];
/// What a battery can be doing, as the kernel says it.
const BATTERY: &[&str] = &["Charging", "Discharging", "Not charging", "Full", "Unknown"];
/// Kinds of network interfaces.
pub const ETHERNET: &str = "ETH";
pub const WIFI: &str = "Wi-Fi";
pub const MOBILE: &str = "WWAN";
pub const TUNNEL: &str = "VPN";
/// In place of a kind, while nothing leads out of this machine.
pub const NO_UPLINK: &str = "No connection";
/// The names in times, which come from the library that formats them.
const DATES: &[&str] = &[
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
    "Mon",
    "Tue",
    "Wed",
    "Thu",
    "Fri",
    "Sat",
    "Sun",
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
    "Jan",
    "Feb",
    "Mar",
    "Apr",
    "Jun",
    "Jul",
    "Aug",
    "Sep",
    "Oct",
    "Nov",
    "Dec",
    "AM",
    "PM",
];

/// Every text that the program itself can show.
pub fn own() -> impl Iterator<Item = &'static str> {
    let single = [POINT, DAYS, HOURS, MINUTES, DATE_AND_TIME, DATE];
    let kinds = [ETHERNET, WIFI, MOBILE, TUNNEL, NO_UPLINK];
    let lists = [BIT_RATES, BYTES, BATTERY, DATES];
    single.into_iter().chain(kinds).chain(lists.into_iter().flatten().copied())
}

#[derive(Default)]
pub struct Words(BTreeMap<String, String>);

impl Words {
    pub fn new(config: &Config) -> Words {
        let pairs = config.pairs("text").into_iter();
        Words(pairs.map(|(text, own)| (text.to_owned(), own.to_owned())).collect())
    }

    pub fn translation(&self, text: &str) -> Option<&str> {
        self.0.get(text).map(String::as_str)
    }

    /// The text in the language of the user.
    pub fn say<'a>(&'a self, text: &'a str) -> &'a str {
        self.translation(text).unwrap_or(text)
    }

    /// Leaves out translations that cannot be shown, and tells what is wrong:
    /// English is better than an item that is missing.
    pub fn drop_broken(&mut self, config: &Config, icons: &Icons) {
        self.0.retain(|text, own| {
            let known: Vec<_> = template::keys(text).collect();
            let wrong = match template::check(own, icons) {
                Err(wrong) => wrong,
                Ok(()) if template::keys(own).all(|key| known.contains(&key)) => return true,
                Ok(()) => "a name in braces that the text does not have",
            };
            config.wrong_value("text", text, own, wrong);
            false
        });
    }

    /// All characters that the translations need.
    pub fn letters(&self) -> String {
        self.0.values().map(String::as_str).collect()
    }
}

/// The language of the environment, as in "de_AT.UTF-8".
fn of_environment() -> Option<String> {
    let set = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
    ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(set)
}

/// The names that a file for the language can have, the most specific first.
fn names(language: &str) -> Vec<String> {
    let name = language.split(['.', '@']).next().unwrap_or_default().replace('-', "_");
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Vec::new();
    }
    let general = name.split('_').next().unwrap_or_default().to_owned();
    let mut names = vec![name, general];
    names.dedup();
    names.retain(|n| !n.is_empty());
    names
}

/// A language that has a file.
pub struct Language {
    /// As in "zh_TW".
    pub name: String,
    /// Its `[text]` section, and nothing else.
    pub texts: Config,
}

/// The language that `[ui] language` or the environment asks for; none for
/// English.
pub fn language(config: &Config, dirs: &Dirs) -> Option<Language> {
    let wanted = config.get("ui", "language").unwrap_or("auto");
    let automatic = wanted == "auto";
    let wanted = if automatic { of_environment()? } else { wanted.to_owned() };
    let names = names(&wanted);
    let file = names.iter().find_map(|name| dirs.find("lang", &format!("{name}.ini")));
    let Some(path) = file else {
        if !automatic {
            config.wrong_value("ui", "language", &wanted, "there is no file for it");
        }
        return None;
    };
    let mut texts = config.apart();
    if let Err(e) = texts.load(&path) {
        config.wrong_key("ui", "language", format_args!("cannot read {}: {e}", path.display()));
        return None;
    }
    texts.keep_only(&["text"]);
    Some(Language { name: names.into_iter().next()?, texts })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_names() {
        assert_eq!(names("de_AT.UTF-8"), ["de_AT", "de"]);
        assert_eq!(names("zh-TW"), ["zh_TW", "zh"]);
        assert_eq!(names("ca_ES@valencia"), ["ca_ES", "ca"]);
        assert_eq!(names("fr"), ["fr"]);
        for wrong in ["", "../../etc/x", "a b"] {
            assert!(names(wrong).is_empty(), "{wrong}");
        }
    }

    #[test]
    fn says_what_it_knows() {
        let mut config = Config::default();
        config.parse("a", "[text]\nHost = Rechner\nLoad =\n. = ,\n");
        let words = Words::new(&config);
        assert_eq!(
            ["Host", "Load", "Fan", "."].map(|t| words.say(t)),
            ["Rechner", "Load", "Fan", ","]
        );
    }

    #[test]
    fn leaves_out_broken_translations() {
        let mut config = Config::default();
        let text = "[text]\nLoad = [x\nPing {a} = {b}\n{h}h {m}m = {m}:{h}\nHost = H\nFan = {x\n";
        config.parse("a", text);
        let mut words = Words::new(&config);
        words.drop_broken(&config, &Icons::default());
        assert_eq!((words.0.len(), config.errors()), (2, 3));
        assert_eq!((words.say("Load"), words.say("Host")), ("Load", "H"));
    }

    /// What is wrong in a language file, or missing, is told and left out.
    #[test]
    fn reads_languages() {
        let dir = std::env::temp_dir().join(format!("mini-display-words-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("lang")).unwrap();
        std::fs::write(dir.join("lang/xx.ini"), "[text]\nHost = H\n[ui]\naccent = 1\n").unwrap();
        let dirs = Dirs::new([dir.clone()]);
        let ask = |wanted: &str| {
            let mut config = Config::default();
            config.set("ui", "language", wanted);
            let found = language(&config, &dirs).map(|l| {
                (l.name, l.texts.pairs("text").len(), l.texts.pairs("ui").len(), l.texts.errors())
            });
            (found, config.errors())
        };
        assert_eq!(ask("xx_YY"), (Some(("xx_YY".into(), 1, 0, 1)), 0));
        assert_eq!(ask("yy"), (None, 1));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
