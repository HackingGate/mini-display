//! The settings in effect, for other programs.
use crate::config::Config;
use crate::ui;
use serde_json::{Map, Value, json};

/// Every section and key that some file has, with the value that counts. Pages and
/// metrics are left out: they are the user's own, and their keys can repeat.
pub fn in_effect(config: &Config) -> Value {
    let mut all = Map::new();
    for section in config.sections("").into_iter().filter(|s| !s.contains('.')) {
        let get = |key| (key, config.get(section, key).unwrap_or_default());
        let keys = config.keys_of(section).into_iter().map(get);
        all.insert(section.to_owned(), keys.map(|(k, v)| (k.to_owned(), entry(v))).collect());
    }
    let mut set = |section: &str, key: &str, value: &str| {
        if let Some(Value::Object(keys)) = all.get_mut(section) {
            keys.insert(key.to_owned(), entry(value));
        }
    };
    // Those where an empty value leaves another one in effect.
    for (name, rgb) in ui::colors(config) {
        set("colors", name, &format!("{rgb:06X}"));
    }
    for (name, size) in ui::sizes(config) {
        set("layout", name, &size.to_string());
    }
    for (section, key) in [("ui", "font"), ("ui", "font_bold"), ("display", "largest")] {
        if let Some(value) = config.required(section, key) {
            set(section, key, value);
        }
    }
    set("screen", "brightness", &config.int("screen", "brightness", 40).clamp(1, 100).to_string());
    for key in ["timeout_ac", "timeout_battery"] {
        set("screen", key, config.get("screen", key).unwrap_or("auto"));
    }
    Value::Object(all)
}

/// An object, so that there is room to tell more about a setting.
fn entry(value: &str) -> Value {
    json!({ "value": value })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_values_show_what_is_in_effect() {
        let mut config = Config::default();
        config.parse(
            "a",
            "[screen]\nbrightness = 70\ntimeout_ac = 9\n[ui]\ntheme = light\n\
             [colors]\naccent = 102030\ndim = accent\n[page.x]\nitem = a\nitem = b\n",
        );
        config.parse(
            "b",
            "[screen]\nbrightness =\ntimeout_ac =\n[ui]\ntheme =\n[colors]\naccent =\n",
        );
        let all = in_effect(&config);
        let value = |path: &str| all.pointer(&format!("{path}/value")).and_then(Value::as_str);
        assert_eq!(value("/colors/accent"), Some("102030"));
        assert_eq!(value("/colors/dim"), Some("102030"));
        assert_eq!(value("/ui/theme"), Some(""));
        assert_eq!(value("/screen/brightness"), Some("40"));
        assert_eq!(value("/screen/timeout_ac"), Some("auto"));
        assert_eq!(all.get("page.x"), None);
    }

    /// Every key with a default is there, so that a program can offer it.
    #[test]
    fn defaults_are_in_effect() {
        let mut config = Config::default();
        config.load(std::path::Path::new("data/default.ini")).unwrap();
        let all = in_effect(&config);
        for (path, wanted) in [
            ("/ui/scale", "100"),
            ("/screen/power", "power.external"),
            ("/screen/backlight", "auto"),
            ("/screen/off_level", "0"),
            ("/input/device", ""),
            ("/input/hold_ms", "800"),
            ("/input/grab", "yes"),
            ("/keys/116", "next"),
        ] {
            assert_eq!(all.pointer(path).unwrap()["value"], wanted, "{path}");
        }
    }

    /// Where a value is wrong, the one before it is in effect.
    #[test]
    fn wrong_values_are_not_in_effect() {
        let mut config = Config::default();
        config.parse("a", "[ui]\nslide_ms = 9\nheader = no\n[layout]\ntext = 21\n");
        config.parse("b", "[ui]\nslide_ms = 99999\nheader = maybe\n[layout]\ntext = huge\n");
        config.drop_wrong();
        let all = in_effect(&config);
        for (path, wanted) in [("/ui/slide_ms", "9"), ("/ui/header", "no"), ("/layout/text", "21")]
        {
            assert_eq!(all.pointer(path).unwrap()["value"], wanted, "{path}");
        }
        assert_eq!(config.errors(), 3);
    }
}
