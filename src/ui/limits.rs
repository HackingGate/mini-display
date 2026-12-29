//! `[alert]` and `[tint]`: colors that depend on values.
use super::template;
use super::theme::{Palette, Tint};
use crate::config::Config;
use crate::files;
use crate::metrics::{Metrics, NO_NAME, is_name};

#[derive(Debug, PartialEq)]
enum Test {
    Above(f64),
    Below(f64),
    /// Exactly this value.
    Is(String),
    /// Any other value, but not none.
    IsNot(String),
    /// Beyond its limit in `[alert]`.
    Exceeded,
}

impl Test {
    /// "> 80", "< 80", "= Full" or "!= Full".
    fn parse(text: &str) -> Option<Test> {
        let text = text.trim();
        let number = |text| files::leading_number(text).filter(|(_, rest)| rest.trim().is_empty());
        let value = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        if let Some(limit) = text.strip_prefix('>') {
            Some(Test::Above(number(limit)?.0))
        } else if let Some(limit) = text.strip_prefix('<') {
            Some(Test::Below(number(limit)?.0))
        } else if let Some(other) = text.strip_prefix("!=") {
            Some(Test::IsNot(value(other)?))
        } else {
            Some(Test::Is(value(text.strip_prefix('=')?)?))
        }
    }
}

/// Tests that all have to hold, each for the metric it names, or for the one that
/// the condition belongs to.
#[derive(Debug, PartialEq)]
struct Condition(Vec<(Option<String>, Test)>);

impl Condition {
    /// Such as "> 80", "Full" or "< 16 & {power.external} = 0".
    fn parse(text: &str) -> Option<Condition> {
        let (mut tests, mut rest) = (Vec::new(), text);
        // Without a brace after it, a "&" is a part of a value.
        let end = |text: &str| {
            let mut found = text.match_indices('&').map(|(at, _)| at);
            found.find(|at| text[at + 1..].trim_start().starts_with('{'))
        };
        while let Some(at) = end(rest) {
            tests.push(Condition::part(&rest[..at])?);
            rest = &rest[at + 1..];
        }
        tests.push(Condition::part(rest)?);
        Some(Condition(tests))
    }

    fn part(text: &str) -> Option<(Option<String>, Test)> {
        let text = text.trim();
        if let Some(named) = text.strip_prefix('{') {
            let (name, test) = named.split_once('}').filter(|(name, _)| is_name(name))?;
            let beyond = test.trim() == "alert";
            let test = if beyond { Test::Exceeded } else { Test::parse(test)? };
            return Some((Some(name.to_owned()), test));
        }
        if text.starts_with(['>', '<', '=']) || text.starts_with("!=") {
            return Some((None, Test::parse(text)?));
        }
        (!text.is_empty()).then(|| (None, Test::Is(text.to_owned())))
    }

    fn asks_for_limits(&self) -> bool {
        self.0.iter().any(|(_, test)| *test == Test::Exceeded)
    }

    fn holds(&self, limits: &Limits, m: &Metrics, key: &str) -> bool {
        self.0.iter().all(|(name, test)| {
            let key = name.as_deref().unwrap_or(key);
            match test {
                Test::Above(limit) => m.num(key).is_some_and(|n| n > *limit),
                Test::Below(limit) => m.num(key).is_some_and(|n| n < *limit),
                Test::Is(value) => m.is(key, value),
                Test::IsNot(value) => m.get(key).is_some_and(|m| m.value != *value),
                Test::Exceeded => limits.exceeded(m, key),
            }
        })
    }
}

fn is_metric(config: &Config, section: &str, key: &str) -> bool {
    if !is_name(key) {
        config.wrong_key(section, key, NO_NAME);
    }
    is_name(key)
}

/// The limit in `[alert]`. Tells what is wrong with it.
fn alert(config: &Config, key: &str, text: &str) -> Option<Condition> {
    // A limit that depends on another one could go round in circles.
    let limit = Condition::parse(text).filter(|condition| !condition.asks_for_limits());
    if limit.is_none() {
        let wrong = "expected a condition such as \"> 80\" or \"!= ok\"";
        config.wrong_value("alert", key, text, wrong);
    }
    limit.filter(|_| is_metric(config, "alert", key))
}

/// The steps in `[tint]`, or none if any is wrong. Tells which.
fn tint(
    config: &Config,
    palette: &Palette,
    key: &str,
    text: &str,
) -> Option<Vec<(Condition, Tint)>> {
    let mut steps = Some(Vec::new());
    for step in text.split(',').map(str::trim) {
        let parsed = step.split_once(':').and_then(|(condition, color)| {
            Some((Condition::parse(condition)?, palette.find(color.trim())?))
        });
        match (parsed, &mut steps) {
            (Some(step), Some(steps)) => steps.push(step),
            (Some(_), None) => {}
            (None, _) => {
                let wrong =
                    format!("\"{step}\" is not a condition and a color, such as \"> 60: accent\"");
                config.wrong_value("tint", key, text, wrong);
                steps = None;
            }
        }
    }
    steps.filter(|_| is_metric(config, "tint", key))
}

/// Tells which values of `[alert]` and `[tint]` are wrong and drops them, so that the one
/// before each counts.
pub fn drop_wrong(config: &mut Config) {
    let palette = Palette::new(config);
    config.keep_right("alert", |config, key, text| alert(config, key, text).is_some());
    config.keep_right("tint", |config, key, text| tint(config, &palette, key, text).is_some());
}

#[derive(Default)]
pub struct Limits {
    alerts: Vec<(String, Condition)>,
    tints: Vec<(String, Condition, Tint)>,
}

impl Limits {
    pub fn new(config: &Config, palette: &Palette) -> Limits {
        let mut limits = Limits::default();
        for (key, text) in config.pairs("alert") {
            limits.alerts.extend(alert(config, key, text).map(|c| (key.to_owned(), c)));
        }
        for (key, text) in config.pairs("tint") {
            let steps = tint(config, palette, key, text).into_iter().flatten();
            limits.tints.extend(steps.map(|(c, tint)| (key.to_owned(), c, tint)));
        }
        limits
    }

    /// The metrics that the color of this one depends on, or of those that a pattern
    /// stands for.
    pub fn needs(&self, key: &str) -> impl Iterator<Item = &str> {
        let alerts = self.alerts.iter().map(|(k, condition)| (k, condition));
        let all = alerts.chain(self.tints.iter().map(|(k, condition, _)| (k, condition)));
        let of_key = all.filter(move |(k, _)| files::matches(key, k));
        of_key.flat_map(|(_, condition)| condition.0.iter().filter_map(|(name, _)| name.as_deref()))
    }

    /// Whether the metric is beyond its limit.
    pub fn exceeded(&self, m: &Metrics, key: &str) -> bool {
        self.alerts.iter().any(|(k, condition)| k == key && condition.holds(self, m, key))
    }

    /// The same for any of the metrics in a template.
    pub fn exceeded_in(&self, m: &Metrics, template: &str) -> bool {
        !self.alerts.is_empty() && template::keys(template).any(|key| self.exceeded(m, key))
    }

    /// The color for the value of a metric: that of the last condition that holds.
    pub fn tint(&self, m: &Metrics, key: &str) -> Option<Tint> {
        let steps = self.tints.iter().rev();
        steps
            .filter(|(k, _, _)| k == key)
            .find(|(_, c, _)| c.holds(self, m, key))
            .map(|(_, _, t)| *t)
    }

    /// That of the first metric in a template that has one.
    pub fn tint_in(&self, m: &Metrics, template: &str) -> Option<Tint> {
        if self.tints.is_empty() {
            return None;
        }
        template::keys(template).find_map(|key| self.tint(m, key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(text: &str) -> (Limits, usize) {
        let mut config = Config::default();
        config.parse("a", text);
        let limits = Limits::new(&config, &Palette::new(&config));
        (limits, config.errors())
    }

    #[test]
    fn compares() {
        let (limits, mistakes) =
            limits("[alert]\ncpu = > 80\nok = <50.5\noff =\nx = {ok} alert\ny = > a\nz = > 80 %\n");
        assert_eq!((limits.alerts.len(), mistakes), (2, 3));
        let m = Metrics::default();
        assert!(!limits.exceeded(&m, "cpu"));
        for (cpu, ok, wrong) in [(80.0, 50.5, false), (81.0, 60.0, true), (0.0, 50.0, true)] {
            m.number("cpu", cpu, 0, "%");
            m.number("ok", ok, 1, "");
            assert_eq!(limits.exceeded_in(&m, "a {ok:value} [{cpu}]"), wrong);
            assert!(!limits.exceeded_in(&m, "{icon:up} {time:%H} {off} cpu"));
        }
    }

    /// A condition can ask for a value, for any other, and for other metrics.
    #[test]
    fn combines() {
        let (limits, mistakes) = limits(
            "[alert]\nstate = != ok\nbackup = failed\nlevel = < 16 & {external} = 0\n\
             name = a & b\n[tint]\nsign = {level} > 50: 000001, {level} alert: 000002, \
             {level} alert & {state} = ok: 000003\nbad = {level}: 1, {} > 1: 1, {level} ok: 1\n",
        );
        assert_eq!((limits.alerts.len(), limits.tints.len(), mistakes), (4, 3, 3));
        let m = Metrics::default();
        assert!(!limits.exceeded(&m, "state"));
        for (key, value, wrong) in [
            ("state", "ok", false),
            ("state", "late", true),
            ("backup", "done", false),
            ("backup", "failed", true),
            ("name", "a & b", true),
            ("level", "15", false),
            ("external", "0", false),
            ("level", "15", true),
            ("level", "16", false),
        ] {
            m.text(key, value);
            assert_eq!(limits.exceeded(&m, key), wrong, "{key} {value}");
        }
        let color = || limits.tint(&m, "sign").map(|t| t.rgb);
        assert_eq!(color(), None);
        for (level, state, wanted) in [("51", "ok", 1), ("9", "late", 2), ("9", "ok", 3)] {
            m.text("level", level);
            m.text("state", state);
            assert_eq!(color(), Some(wanted));
        }
    }

    #[test]
    fn tints() {
        let (limits, mistakes) = limits(
            "[colors]\nwarm = 000001\n[tint]\ncpu = > 60: warm, > 80: 000002\n\
             state = Not charging: 000003 50%, Full: warm\nx = > 1 warm, : warm, > a: warm, 1: red\n",
        );
        assert_eq!((limits.tints.len(), mistakes), (4, 4));
        let m = Metrics::default();
        let color = |template| limits.tint_in(&m, template).map(|t| t.rgb);
        for (cpu, wanted) in [(60.0, None), (61.0, Some(1)), (81.0, Some(2))] {
            m.number("cpu", cpu, 0, "%");
            assert_eq!(color("{none} {cpu:value}"), wanted);
        }
        m.word("state", "Not charging");
        assert_eq!((color("{state}"), color("{state} {cpu}")), (Some(3), Some(3)));
        m.word("state", "Charging");
        assert_eq!(color("{state}"), None);
    }

    /// A wrong value takes no color away: the one before it counts.
    #[test]
    fn the_value_before_a_wrong_one_counts() {
        let mut config = Config::default();
        config.parse("a", "[alert]\ncpu = > 1\n[tint]\ncpu = > 2: 000001\n");
        config.parse("b", "[alert]\ncpu = > 1o\na b = > 1\n[tint]\ncpu = > 3: 000002, > 4: x\n");
        drop_wrong(&mut config);
        let limits = Limits::new(&config, &Palette::new(&config));
        assert_eq!((limits.alerts.len(), limits.tints.len(), config.errors()), (1, 1, 3));
        let m = Metrics::default();
        m.number("cpu", 9.0, 0, "%");
        assert!(limits.exceeded(&m, "cpu"));
        assert_eq!(limits.tint(&m, "cpu").map(|t| t.rgb), Some(1));
    }
}
