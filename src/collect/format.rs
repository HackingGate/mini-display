//! How the value of a `[metric.*]` section is shown.
use crate::config::{Config, SHOWN_AS};
use crate::files;
use crate::metrics::{Kind, Metric, Metrics};

#[derive(Default)]
pub struct Format {
    unit: String,
    scale: Option<f64>,
    offset: Option<f64>,
    decimals: Option<usize>,
    /// One of `SHOWN_AS`.
    shown_as: Option<String>,
}

/// Shows a number with its unit; what is no number is shown as it is.
pub fn publish(m: &Metrics, key: &str, value: &str, unit: &str) {
    match files::leading_number(value) {
        Some((num, "")) if !unit.is_empty() => {
            let decimals = value.split_once('.').map_or(0, |(_, d)| d.len().min(9));
            m.number(key, num, decimals, unit);
        }
        _ => m.text(key, value),
    }
}

impl Format {
    pub fn new(config: &Config, section: &str) -> Format {
        let get = |key| config.get(section, key);
        let number = |key| {
            let text = get(key).filter(|text| !text.trim().is_empty())?;
            let whole = files::leading_number(text).filter(|(_, rest)| rest.trim().is_empty());
            if whole.is_none() {
                config.wrong_value(section, key, text, "expected a number");
            }
            whole.map(|(n, _)| n)
        };
        let decimals = || config.int(section, "decimals", 0).clamp(0, 9) as usize;
        Format {
            unit: get("unit").unwrap_or_default().to_owned(),
            scale: number("scale"),
            offset: number("offset"),
            decimals: get("decimals").map(|_| decimals()),
            shown_as: config.choice(section, "as", SHOWN_AS).map(str::to_owned),
        }
    }

    pub fn number(&self, m: &Metrics, key: &str, number: f64) {
        let number = number * self.scale.unwrap_or(1.0) + self.offset.unwrap_or(0.0);
        match self.shown_as.as_deref() {
            _ if !number.is_finite() => m.clear(key),
            Some("bytes") => m.bytes(key, number),
            Some("bitrate") => m.bitrate(key, number),
            Some("duration") => m.duration(key, number.max(0.0) as u64),
            _ => m.number(key, number, self.decimals.unwrap_or(0), &self.unit),
        }
    }

    /// Whether the number at the start is wanted, rather than the text.
    fn converts(&self) -> bool {
        self.scale.is_some()
            || self.offset.is_some()
            || self.decimals.is_some()
            || self.shown_as.is_some()
    }

    /// Shows the text as a word or an icon; false when neither is wanted.
    fn stands_for(&self, m: &Metrics, key: &str, text: &str) -> bool {
        match self.shown_as.as_deref() {
            Some("word") => m.word(key, text),
            Some("icon") => m.icon(key, text),
            _ => return false,
        }
        true
    }

    /// Shows what a command printed.
    pub fn show(&self, m: &Metrics, key: &str, text: &str) {
        if self.stands_for(m, key, text) {
            return;
        }
        match files::leading_number(text).filter(|_| self.converts()) {
            Some((number, _)) => self.number(m, key, number),
            None => publish(m, key, text, &self.unit),
        }
    }

    /// Shows what a file holds: with a unit, only the number at its start.
    pub fn show_file(&self, m: &Metrics, key: &str, text: &str) {
        if self.stands_for(m, key, text) {
            return;
        }
        let numeric = self.converts() || !self.unit.is_empty();
        match files::leading_number(text).filter(|_| numeric) {
            Some((number, _)) => self.number(m, key, number),
            None => m.text(key, text),
        }
    }

    /// Shows another metric in this way.
    pub fn show_metric(&self, m: &Metrics, key: &str, other: Option<Metric>) {
        match other {
            None => m.clear(key),
            Some(Metric { ref value, .. }) if self.stands_for(m, key, value) => {}
            Some(Metric { num: Some(number), .. }) if self.converts() => {
                self.number(m, key, number);
            }
            // Under another name, a word is still a word.
            Some(Metric { value, kind: Kind::Word, .. }) => m.word(key, &value),
            Some(Metric { value, kind: Kind::Icon, .. }) => m.icon(key, &value),
            Some(metric) if self.unit.is_empty() => m.copy(key, metric),
            Some(Metric { value, .. }) => publish(m, key, &value, &self.unit),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::template::View;

    fn shown(m: &Metrics, template: &str) -> String {
        View::default().expand(m, template).0
    }

    #[test]
    fn publishes_numbers_with_units() {
        let m = Metrics::default();
        for (value, unit, text) in
            [("1.50", "V", "1.50 V"), ("7", "", "7"), ("n/a", "V", "n/a"), ("nan", "V", "nan")]
        {
            publish(&m, "x", value, unit);
            assert_eq!(shown(&m, "{x}"), text);
        }
        publish(&m, "x", "", "V");
        assert_eq!(m.get("x"), None);
    }

    /// What is not a number does not scale by the digits it starts with.
    #[test]
    fn refuses_a_scale_that_is_no_number() {
        let mut config = Config::silent();
        config.parse("a", "[metric.a]\nscale = 1/1024\noffset = -2.5\n[metric.b]\nscale = 0.001\n");
        let format = Format::new(&config, "metric.a");
        assert_eq!((format.scale, format.offset), (None, Some(-2.5)));
        assert_eq!(Format::new(&config, "metric.b").scale, Some(0.001));
        let all: Vec<_> = config.mistakes().iter().map(ToString::to_string).collect();
        assert_eq!(all, ["a:2: [metric.a] scale = 1/1024: expected a number"]);
    }

    /// A command can name an icon, or print a word that has a translation.
    #[test]
    fn shows_words_and_icons() {
        let mut config = Config::default();
        config.parse("a", "[metric.w]\nas = word\n[metric.i]\nas = icon\n[metric.n]\nunit = x\n");
        let m = Metrics::default();
        let kind = |key: &str| m.get(key).map(|metric| metric.kind);
        for (section, wanted) in [("metric.w", Kind::Word), ("metric.i", Kind::Icon)] {
            let format = Format::new(&config, section);
            format.show(&m, "a", "7");
            format.show_file(&m, "b", "sun");
            format.show_metric(&m, "c", m.get("b"));
            Format::new(&config, "metric.n").show_metric(&m, "d", m.get("c"));
            assert_eq!(["a", "b", "c", "d"].map(kind), [Some(wanted); 4]);
            format.show(&m, "a", "");
            assert_eq!(kind("a"), None);
        }
        // Under another name, a value stays what it is.
        m.duration("up", 93784);
        m.bitrate("rate", 1.5e6);
        for key in ["up", "rate"] {
            Format::default().show_metric(&m, "copy", m.get(key));
            assert_eq!(m.get("copy"), m.get(key));
        }
    }

    #[test]
    fn converts_numbers() {
        let show = |keys: &str, text: &str| {
            let mut config = Config::default();
            config.parse("a", &format!("[metric.x]\n{}", keys.replace(", ", "\n")));
            let m = Metrics::default();
            Format::new(&config, "metric.x").show(&m, "x", text);
            let command = shown(&m, "{x}");
            m.text("y", text);
            Format::new(&config, "metric.x").show_metric(&m, "z", m.get("y"));
            assert_eq!(shown(&m, "{z}"), command, "{keys}");
            command
        };
        for (keys, text, shown) in [
            ("unit = V", "1.50", "1.50 V"),
            ("scale = 0.001, unit = °C, decimals = 1", "48250", "48.2 °C"),
            ("scale = 1.8, offset = 32, unit = °F", "20", "68 °F"),
            ("as = bytes", "1500000000", "1.40 GB"),
            ("as = bytes, scale = 512", "2", "1.00 KB"),
            ("as = bitrate, scale = 8", "125000", "1.00 Mbps"),
            ("as = duration", "93784", "1d 2h"),
            ("scale = 1e300", "1e300", "–"),
            ("decimals = 1", "n/a", "n/a"),
        ] {
            assert_eq!(show(keys, text), shown, "{keys}");
        }
    }
}
