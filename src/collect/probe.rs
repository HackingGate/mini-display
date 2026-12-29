//! The commands of `[metric.*]`. Each has a thread of its own, so that a slow one holds
//! up no other.
use super::Control;
use super::source::{Definition, Source};
use crate::metrics::Metrics;
use crate::process;
use serde_json::Value;
use std::collections::HashSet;
use std::process::Command;
use std::time::{Duration, Instant};

/// How often commands run.
const INTERVAL: Duration = Duration::from_secs(30);
/// The most that is read of what a command prints.
const OUTPUT: usize = 1024;
const JSON_OUTPUT: usize = 1 << 20;
/// The most values that are taken from one JSON text.
const VALUES: usize = 2000;
/// The longest name of one of them, in bytes. Longer ones are left out.
const KEY: usize = 200;

/// A command that is run again and again.
pub struct Task {
    definition: Definition,
    /// The keys that the values in JSON had the last time; none for plain text.
    json: Option<Vec<String>>,
    command: String,
    failed: bool,
}

/// Runs a shell command and returns the start of what it prints.
fn run(
    command: &str,
    timeout: Duration,
    control: &Control,
    most: usize,
) -> Result<Vec<u8>, String> {
    let mut shell = Command::new("/bin/sh");
    process::run(shell.args(["-c", command]), timeout, || control.stopping(), most)
}

/// The part of a key that a name in JSON becomes: only what a template can hold.
fn key_part(name: &str) -> String {
    let clean = |c: char| if c.is_alphanumeric() || matches!(c, '-' | '+') { c } else { '_' };
    name.chars().map(clean).collect()
}

/// Clears the values that were there `before` and are no longer.
pub fn clear_missing(m: &Metrics, before: &[String], values: &[(String, String)]) {
    let now: HashSet<&str> = values.iter().map(|(key, _)| key.as_str()).collect();
    before.iter().filter(|key| !now.contains(key.as_str())).for_each(|key| m.clear(key));
}

/// Every single value in JSON, with a key made of the names and positions that
/// lead to it.
pub fn flatten(key: &str, json: &[u8]) -> Option<Vec<(String, String)>> {
    let mut found = Vec::new();
    // The parser limits how deep this can go.
    collect_values(key.to_owned(), &serde_json::from_slice(json).ok()?, &mut found);
    Some(found)
}

fn collect_values(key: String, value: &Value, found: &mut Vec<(String, String)>) {
    // Each value has a copy of the names that lead to it.
    if found.len() >= VALUES || key.len() > KEY {
        return;
    }
    match value {
        Value::Null => {}
        Value::String(text) => found.push((key, text.clone())),
        Value::Bool(_) | Value::Number(_) => found.push((key, value.to_string())),
        Value::Array(all) => {
            for (i, value) in all.iter().enumerate() {
                if found.len() >= VALUES {
                    break;
                }
                collect_values(format!("{key}.{i}"), value, found);
            }
        }
        Value::Object(all) => {
            for (name, value) in all.iter().filter(|(name, _)| name.len() <= KEY) {
                if found.len() >= VALUES {
                    break;
                }
                collect_values(format!("{key}.{}", key_part(name)), value, found);
            }
        }
    }
}

impl Task {
    /// None for a metric that no command prints.
    pub fn new(definition: Definition) -> Option<Task> {
        let Source::Command { command, json, .. } = &definition.source else { return None };
        let (command, json) = (command.clone(), json.then(Vec::new));
        Some(Task { command, json, definition, failed: false })
    }

    /// Runs the command again and again until the collectors are to stop.
    pub fn run(mut self, control: &Control, m: &Metrics) {
        let interval = self.definition.interval.unwrap_or(INTERVAL);
        control.repeat(interval, || self.once(control, m));
    }

    fn once(&mut self, control: &Control, m: &Metrics) {
        let whole = self.json.is_some() || self.definition.extract.has_pattern();
        let most = if whole { JSON_OUTPUT } else { OUTPUT };
        let out = run(&self.command, self.definition.timeout, control, most);
        if control.stopping() {
            return;
        }
        let key = &self.definition.key;
        let result = match &mut self.json {
            None => {
                let text = out.as_deref().map(String::from_utf8_lossy);
                let value =
                    text.as_deref().ok().and_then(|text| self.definition.extract.value(text));
                self.definition.publish(m, &value.unwrap_or_default(), Instant::now());
                out.map(drop)
            }
            Some(before) => {
                let values = out.and_then(|out| {
                    flatten(key, &out).ok_or_else(|| match out.len() {
                        JSON_OUTPUT => "it printed too much, more than 1 MB".to_owned(),
                        _ => "it printed no JSON".to_owned(),
                    })
                });
                let result = values.as_ref().map(drop).map_err(Clone::clone);
                let values = values.unwrap_or_default();
                clear_missing(m, before, &values);
                for (key, value) in &values {
                    m.text(key, value);
                }
                *before = values.into_iter().map(|(key, _)| key).collect();
                result
            }
        };
        let key = &self.definition.key;
        match (&result, self.failed) {
            (Err(why), false) => warning!("[metric.{key}] the command failed: {why}"),
            (Ok(()), true) => info!("[metric.{key}] command works again"),
            _ => {}
        }
        self.failed = result.is_err();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::source::definitions;
    use crate::config::Config;
    use crate::files::first_line;

    #[test]
    fn runs_commands() {
        let control = Control::default();
        let long = Duration::from_secs(20);
        let run = |command, timeout| {
            run(command, timeout, &control, OUTPUT)
                .map(|out| first_line(&String::from_utf8_lossy(&out)).unwrap())
        };
        assert_eq!(run("echo ' 42 '; echo more", long).as_deref(), Ok("42"));
        assert_eq!(run("echo 1; exit 3", long), Err("exit status: 3".to_owned()));
        assert_eq!(run("head -c 100000 /dev/zero | tr '\\0' x", long).unwrap().len(), OUTPUT);
        // What a command leaves in the background is stopped with it.
        let start = Instant::now();
        for slow in ["sleep 30 & sleep 30", "exec >/dev/null; sleep 30"] {
            let late = "it took longer than 0.2 s".to_owned();
            assert_eq!(run(slow, Duration::from_millis(200)), Err(late));
        }
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn reads_json() {
        let json = br#"{"a b": [1.50, {"c.d": "x"}], "on": true, "none": null, "}|": 2}"#;
        let found = flatten("n", json).unwrap();
        let found: Vec<_> = found.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(
            found,
            [("n.a_b.0", "1.5"), ("n.a_b.1.c_d", "x"), ("n.on", "true"), ("n.__", "2")]
        );
        assert_eq!(flatten("n", b"7").unwrap(), [("n".to_owned(), "7".to_owned())]);
        // A name that is too long does not come with each of its values.
        let long = format!("{{\"{}\":[1,2,3],\"b\":4}}", "a".repeat(KEY + 1));
        assert_eq!(flatten("n", long.as_bytes()).unwrap(), [("n.b".to_owned(), "4".to_owned())]);
        assert_eq!(
            flatten("n", format!("[{}0]", "0,".repeat(9999)).as_bytes()).unwrap().len(),
            VALUES
        );
        for wrong in ["", "{", "{} x", &"[".repeat(100_000)] {
            assert!(flatten("n", wrong.as_bytes()).is_none());
        }
    }

    /// A value that is gone does not stay on the screen.
    #[test]
    fn follows_json() {
        let mut config = Config::default();
        config.parse("a", "[metric.j]\njson = yes\ncommand = echo '{\"a\": 1, \"b\": 2}'\n");
        let (m, control) = (Metrics::default(), Control::default());
        let mut task = Task::new(definitions(&config).remove(0)).unwrap();
        let mut run = |command: &str| {
            task.command = command.to_owned();
            task.once(&control, &m);
            (m.num("j.a"), m.num("j.b"))
        };
        assert_eq!(run("echo '{\"a\": 1, \"b\": 2}'"), (Some(1.0), Some(2.0)));
        assert_eq!(run("echo '{\"a\": 3}'"), (Some(3.0), None));
        assert_eq!(run("echo no"), (None, None));
    }
}
