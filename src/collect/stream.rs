//! Commands that keep running and print a line whenever they have a value.
use super::Control;
use super::probe::flatten;
use super::source::Definition;
use crate::metrics::Metrics;
use crate::process;
use std::collections::BTreeSet;
use std::process::Command;
use std::time::{Duration, Instant};

/// Longer lines are left out.
const LINE: usize = 1 << 16;
/// The most metrics of one command.
const KEYS: usize = 2000;
/// How long to wait before a command that ended starts again.
const RESTART: Duration = Duration::from_secs(30);

pub struct Stream {
    command: String,
    json: bool,
    definition: Definition,
    /// What it supplied so far.
    keys: BTreeSet<String>,
}

impl Stream {
    pub fn new(command: String, json: bool, definition: Definition) -> Stream {
        Stream { command, json, definition, keys: BTreeSet::new() }
    }

    fn line(&mut self, m: &Metrics, line: &[u8]) {
        if !self.json {
            // A line without the pattern says nothing about the value.
            if let Some(value) = self.definition.extract.find(&String::from_utf8_lossy(line)) {
                self.definition.publish(m, &value.unwrap_or_default(), Instant::now());
            }
            return;
        }
        // Other values keep what an earlier line said.
        for (key, value) in flatten(&self.definition.key, line).unwrap_or_default() {
            if self.keys.contains(&key) || self.keys.len() < KEYS {
                m.text(&key, &value);
                self.keys.insert(key);
            }
        }
    }

    /// Runs the command again and again until the collectors are to stop.
    pub fn run(mut self, control: &Control, m: &Metrics) {
        let name = self.definition.key.clone();
        loop {
            let mut shell = Command::new("/bin/sh");
            shell.args(["-c", &self.command]);
            let follow = |line: &[u8]| self.line(m, line);
            let end = process::follow(&mut shell, || control.stopping(), follow, LINE);
            if control.stopping() {
                return;
            }
            let why = match end {
                Ok(Some(status)) => format!("the command ended: {status}"),
                Ok(None) => "the command closed its output".to_owned(),
                Err(e) => format!("cannot run the command: {e}"),
            };
            warning!("[metric.{name}] {why}; starting it again");
            // Values that nobody keeps up do not stay on the screen.
            m.clear(&name);
            std::mem::take(&mut self.keys).iter().for_each(|key| m.clear(key));
            if !control.wait(self.definition.interval.unwrap_or(RESTART)) {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::source::{Source, definitions};
    use crate::config::Config;
    use std::sync::Arc;

    fn stream(text: &str) -> Stream {
        let mut config = Config::default();
        config.parse("a", &format!("[metric.s]\nstream = yes\n{text}\n"));
        let definition = definitions(&config).pop().unwrap();
        let Source::Command { command, json, .. } = &definition.source else { unreachable!() };
        Stream::new(command.clone(), *json, definition)
    }

    #[test]
    fn keeps_what_lines_say() {
        let m = Metrics::default();
        let mut s = stream("command = x\njson = yes");
        for line in ["{\"a\": 1}", "no", "{\"b\": [2]}", "{\"a\": 3}"] {
            s.line(&m, line.as_bytes());
        }
        assert_eq!((m.num("s.a"), m.num("s.b.0")), (Some(3.0), Some(2.0)));
        let mut s = stream("command = x\npattern = ^t=(.*)");
        for line in ["t=4", "u=5"] {
            s.line(&m, line.as_bytes());
        }
        assert_eq!(m.num("s"), Some(4.0));
        let mut s = stream("command = x\npattern = ^t=(.*)\nnot = N/A");
        s.line(&m, b"t=N/A");
        assert_eq!(m.get("s"), None);
    }

    /// Values arrive while the command runs, and it is stopped at the end.
    #[test]
    fn follows_and_stops() {
        let (m, control) = (Arc::new(Metrics::default()), Arc::new(Control::default()));
        let s = stream("command = echo 1; echo 2; printf 3; exec sleep 60");
        let (c, metrics) = (control.clone(), m.clone());
        let thread = std::thread::spawn(move || s.run(&c, &metrics));
        let start = Instant::now();
        while m.num("s") != Some(2.0) && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(m.num("s"), Some(2.0));
        control.stop();
        thread.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(30));
    }
}
