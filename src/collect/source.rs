//! Where the value of a `[metric.*]` section comes from, and how it is taken out
//! of what is there.
use super::format::Format;
use crate::config::Config;
use crate::files;
use crate::metrics::{Metrics, NO_NAME, is_name};
use exmex::{Express, FlatEx};
use regex::{Regex, RegexBuilder};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The most that is read of a file when a pattern looks for a part of it.
const TEXT: u64 = 1 << 16;
/// The most that is read of a JSON file.
const JSON: u64 = 1 << 20;
/// How long to wait before looking for the files of a pattern again.
const AGAIN: Duration = Duration::from_secs(10);
/// In less time, a counter tells little about its rate.
const SHORTEST: Duration = Duration::from_millis(500);
/// In seconds; the longest interval.
pub const YEAR: i64 = 365 * 24 * 3600;
/// Every key that says where a value comes from.
const SOURCES: [&str; 4] = ["command", "file", "from", "expression"];
/// Which of several files counts.
pub const PICKS: &[&str] = &["first", "max", "min", "sum"];

/// What to take out of a text.
#[derive(Default)]
pub struct Extract {
    pattern: Option<Regex>,
    /// Values that stand for none.
    not: Vec<String>,
}

impl Extract {
    fn new(config: &Config, section: &str) -> Result<Extract, String> {
        let regex = |text| RegexBuilder::new(text).multi_line(true).build();
        let pattern = config.get(section, "pattern").map(regex).transpose();
        let pattern = pattern.map_err(|_| "pattern is no regular expression".to_owned())?;
        let not = config.list(section, "not").into_iter().map(str::to_owned).collect();
        Ok(Extract { pattern, not })
    }

    pub fn has_pattern(&self) -> bool {
        self.pattern.is_some()
    }

    /// The first line, or what the group of the pattern has. The numbers of
    /// several groups are added up.
    pub fn value(&self, text: &str) -> Option<String> {
        self.find(text)?
    }

    /// The same, but None only where the pattern is not in the text. A value that
    /// stands for none is `Some(None)`.
    pub fn find(&self, text: &str) -> Option<Option<String>> {
        let value = match &self.pattern {
            None => files::first_line(text).unwrap_or_default(),
            Some(pattern) => {
                let found = pattern.captures(text)?;
                let mut groups = found.iter().skip(1).flatten().map(|group| group.as_str());
                match (groups.next(), groups.next()) {
                    (None, _) => found.get(0)?.as_str().to_owned(),
                    (Some(one), None) => one.to_owned(),
                    (Some(one), Some(two)) => {
                        let number = |text| files::leading_number(text).map(|(n, _)| n);
                        let all = [one, two].into_iter().chain(groups).map(number);
                        all.sum::<Option<f64>>()?.to_string()
                    }
                }
            }
        };
        let value = value.trim();
        let is_none = value.is_empty() || self.not.iter().any(|n| n.eq_ignore_ascii_case(value));
        Some((!is_none).then(|| value.to_owned()))
    }
}

/// Turns a number that only grows into its change per second.
#[derive(Default)]
pub struct Rate {
    before: Option<(f64, Instant)>,
    last: Option<f64>,
}

impl Rate {
    fn next(&mut self, number: f64, now: Instant) -> Option<f64> {
        if let Some((before, at)) = self.before {
            let time = now.saturating_duration_since(at);
            if time < SHORTEST {
                return self.last;
            }
            // A number that starts again from 0 did not shrink.
            self.last = Some((number - before).max(0.0) / time.as_secs_f64());
        }
        self.before = Some((number, now));
        self.last
    }
}

/// "hwmon:NAME/FILE" names a hwmon device by its driver name, and "thermal:TYPE"
/// a thermal zone by its type, because their numbers change between boots. "*"
/// stands for any text everywhere.
fn resolve(path: &str) -> Vec<PathBuf> {
    let (class, attribute, name, file) = if let Some(spec) = path.strip_prefix("hwmon:") {
        let Some((name, file)) = spec.split_once('/') else { return Vec::new() };
        ("/sys/class/hwmon/*", "name", name, file)
    } else if let Some(name) = path.strip_prefix("thermal:") {
        ("/sys/class/thermal/thermal_zone*", "type", name, "temp")
    } else if path.contains('*') {
        return all(path);
    } else {
        return vec![path.into()];
    };
    let is_named = |dir: &PathBuf| {
        files::line(dir.join(attribute)).is_some_and(|line| files::matches(name, &line))
    };
    let dirs = all(class).into_iter().filter(is_named);
    dirs.flat_map(|dir| all(&dir.join(file).to_string_lossy())).collect()
}

fn is_pattern(path: &str) -> bool {
    path.contains('*') || path.starts_with("hwmon:") || path.starts_with("thermal:")
}

/// The files that a path with "*" stands for, sorted.
fn all(path: &str) -> Vec<PathBuf> {
    glob::glob(path).into_iter().flatten().flatten().collect()
}

pub struct Files {
    paths: Vec<String>,
    /// One of `PICKS`.
    pick: String,
    /// What the paths stand for.
    found: Vec<PathBuf>,
    look_at: Option<Instant>,
}

impl Files {
    pub fn new(paths: Vec<String>, pick: &str) -> Files {
        Files { paths, pick: pick.to_owned(), found: Vec::new(), look_at: None }
    }

    /// Looks for the files where that is due. Directories cost more than one
    /// missing file, so patterns are not looked up every time.
    fn find(&mut self, now: Instant) {
        let first = self.pick == "first";
        if (first && !self.found.is_empty()) || self.look_at.is_some_and(|at| now < at) {
            return;
        }
        self.found = self.paths.iter().flat_map(|path| resolve(path)).collect();
        self.look_at = self.paths.iter().any(|path| is_pattern(path)).then(|| now + AGAIN);
    }

    fn read(&mut self, extract: &Extract, sample: &mut Sample) -> Option<String> {
        self.find(sample.now);
        let whole = extract.has_pattern();
        let mut read = |path: &PathBuf| extract.value(sample.text(path, whole)?);
        if self.pick == "first" {
            let found = self.found.iter().find_map(|path| Some((path.clone(), read(path)?)));
            // The same one from now on, until it has nothing any more.
            self.found = found.iter().map(|(path, _)| path.clone()).collect();
            return found.map(|(_, value)| value);
        }
        let numbers = self.found.iter().filter_map(read);
        let numbers = numbers.filter_map(|text| files::leading_number(&text).map(|(n, _)| n));
        let one = match self.pick.as_str() {
            "max" => numbers.reduce(f64::max),
            "min" => numbers.reduce(f64::min),
            _ => numbers.reduce(|a, b| a + b),
        };
        one.map(|number| number.to_string())
    }

    fn read_json(&mut self, key: &str, now: Instant) -> Option<Vec<(String, String)>> {
        self.find(now);
        let read = |path: &PathBuf| {
            let mut bytes = Vec::new();
            files::open(path).ok()?.take(JSON).read_to_end(&mut bytes).ok()?;
            super::probe::flatten(key, &bytes)
        };
        let found = self.found.iter().find_map(|path| Some((path.clone(), read(path)?)));
        self.found = found.iter().map(|(path, _)| path.clone()).collect();
        found.map(|(_, values)| values)
    }
}

/// What is read at one time. Metrics that need the same file see the same text,
/// so that a calculation with them is exact.
pub struct Sample {
    now: Instant,
    texts: HashMap<(PathBuf, bool), Option<String>>,
}

impl Sample {
    pub fn new(now: Instant) -> Sample {
        Sample { now, texts: HashMap::new() }
    }

    /// The first line, or the whole text.
    fn text(&mut self, path: &Path, whole: bool) -> Option<&str> {
        let read = || {
            if !whole {
                return files::line(path);
            }
            let mut bytes = Vec::new();
            files::open(path).ok()?.take(TEXT).read_to_end(&mut bytes).ok()?;
            Some(String::from_utf8_lossy(&bytes).into_owned())
        };
        self.texts.entry((path.to_owned(), whole)).or_insert_with(read).as_deref()
    }
}

/// A calculation such as "100 * {a} / {b}".
pub struct Formula {
    expression: FlatEx<f64>,
    names: Vec<String>,
}

impl Formula {
    pub fn parse(text: &str) -> Option<Formula> {
        let expression = exmex::parse::<f64>(text).ok()?;
        let names = expression.var_names().to_vec();
        // Without the braces, a misspelt function would be taken for a metric.
        let in_braces = |name: &String| is_name(name) && text.contains(&format!("{{{name}}}"));
        names.iter().all(in_braces).then_some(Formula { expression, names })
    }

    /// None while one of the metrics has no number.
    fn value(&self, m: &Metrics) -> Option<f64> {
        let values: Option<Vec<f64>> = self.names.iter().map(|name| m.num(name)).collect();
        self.expression.eval(&values?).ok().filter(|value| value.is_finite())
    }
}

pub enum Source {
    Files {
        files: Files,
        /// The keys that the values in JSON had the last time; none for plain text.
        json: Option<Vec<String>>,
    },
    /// Another metric.
    Metric(String),
    Formula(Box<Formula>),
    Command {
        command: String,
        json: bool,
        /// It keeps running, and every line is a value.
        stream: bool,
    },
}

/// A `[metric.*]` section.
pub struct Definition {
    pub key: String,
    pub source: Source,
    pub extract: Extract,
    pub format: Format,
    pub rate: Option<Rate>,
    pub interval: Option<Duration>,
    pub timeout: Duration,
    at: Option<Instant>,
}

impl Definition {
    /// None for a section without any source: it takes away a metric.
    fn parse(config: &Config, section: &str) -> Result<Option<Definition>, String> {
        let name = section.strip_prefix("metric.").unwrap_or(section);
        if !is_name(name) {
            return Err(NO_NAME.to_owned());
        }
        let get = |key| config.get(section, key);
        let set: Vec<_> = SOURCES.into_iter().filter(|key| get(key).is_some()).collect();
        let source = match set[..] {
            [] => return Ok(None),
            [one] => one,
            _ => return Err(format!("{} exclude each other", set.join(" and "))),
        };
        let text = get(source).unwrap_or_default().to_owned();
        let flag = |key| config.flag(section, key, false);
        let (json, stream, rate) = (flag("json"), flag("stream"), flag("rate"));
        let has_text = matches!(source, "command" | "file");
        for (key, is_set, works) in [
            ("json", json, has_text),
            ("stream", stream, source == "command"),
            ("rate", rate, has_text && !json),
            ("pattern", get("pattern").is_some(), has_text && !json),
            ("not", get("not").is_some(), has_text && !json),
            ("pick", get("pick").is_some(), source == "file" && !json),
        ] {
            if is_set && !works {
                let with = if json && key != "json" { "json" } else { source };
                return Err(format!("{key} does not work with {with}"));
            }
        }
        let source = match source {
            "command" => Source::Command { command: text, json, stream },
            "file" => {
                let paths = config.list(section, "file").into_iter().map(str::to_owned).collect();
                let pick = config.choice(section, "pick", PICKS).unwrap_or("first");
                Source::Files { files: Files::new(paths, pick), json: json.then(Vec::new) }
            }
            "from" if !is_name(&text) => return Err(format!("from: {NO_NAME}")),
            "from" => Source::Metric(text),
            _ => Source::Formula(Box::new(Formula::parse(&text).ok_or(
                "expression is no calculation such as 100 * {a.used} / {a.total}, with names in \
                 braces",
            )?)),
        };
        let seconds = |n: i64| Duration::from_secs(n.clamp(1, YEAR) as u64);
        Ok(Some(Definition {
            key: name.to_owned(),
            source,
            extract: Extract::new(config, section)?,
            format: Format::new(config, section),
            rate: rate.then(Rate::default),
            interval: get("interval").map(|_| seconds(config.int(section, "interval", 30))),
            timeout: seconds(config.int(section, "timeout", 5).min(60)),
            at: None,
        }))
    }

    /// The metrics that have to be there before this one.
    pub fn needs(&self) -> &[String] {
        match &self.source {
            Source::Metric(other) => std::slice::from_ref(other),
            Source::Formula(formula) => &formula.names,
            _ => &[],
        }
    }

    /// Shows a text that was read or printed.
    pub fn publish(&mut self, m: &Metrics, text: &str, now: Instant) {
        let Some(rate) = &mut self.rate else {
            return match self.source {
                Source::Files { .. } => self.format.show_file(m, &self.key, text),
                _ => self.format.show(m, &self.key, text),
            };
        };
        let number = files::leading_number(text).map(|(number, _)| number);
        match number.and_then(|number| rate.next(number, now)) {
            Some(number) => self.format.number(m, &self.key, number),
            None => m.clear(&self.key),
        }
    }

    /// Reads or calculates the value, if it is time for that.
    pub fn collect(&mut self, m: &Metrics, sample: &mut Sample) {
        let now = sample.now;
        if self.at.is_some_and(|at| now < at) {
            return;
        }
        let mut found = false;
        match &mut self.source {
            Source::Files { files, json: None } => {
                let text = files.read(&self.extract, sample).unwrap_or_default();
                self.publish(m, &text, now);
                found = m.get(&self.key).is_some();
            }
            Source::Files { files, json: Some(before) } => {
                let values = files.read_json(&self.key, now).unwrap_or_default();
                for key in before.iter().filter(|key| !values.iter().any(|(k, _)| k == *key)) {
                    m.clear(key);
                }
                for (key, value) in &values {
                    m.text(key, value);
                }
                found = !values.is_empty();
                *before = values.into_iter().map(|(key, _)| key).collect();
            }
            Source::Metric(other) => {
                self.format.show_metric(m, &self.key, m.get(other));
                found = m.get(&self.key).is_some();
            }
            Source::Formula(formula) => match formula.value(m) {
                Some(number) => {
                    self.format.number(m, &self.key, number);
                    found = true;
                }
                None => m.clear(&self.key),
            },
            Source::Command { .. } => {}
        }
        // Where there is no value yet, it does not take a whole interval to come.
        self.at = self.interval.filter(|_| found).map(|i| now + i);
    }
}

/// All `[metric.*]` sections, each after those it needs. Tells what is wrong with
/// the others.
pub fn definitions(config: &Config) -> Vec<Definition> {
    let mut found = HashMap::new();
    let mut names = Vec::new();
    for section in config.sections("metric.") {
        match Definition::parse(config, section) {
            Ok(Some(definition)) => {
                names.push(definition.key.clone());
                found.insert(definition.key.clone(), definition);
            }
            Ok(None) => {}
            Err(wrong) => config.wrong_section(section, wrong),
        }
    }
    let mut ordered = Vec::new();
    for name in names {
        // Those that are open, each needed by the one before it.
        let mut open: Vec<String> = vec![name];
        while let Some(name) = open.last() {
            let needs = found.get(name).map(Definition::needs).unwrap_or_default();
            match needs.iter().find(|other| found.contains_key(*other)) {
                Some(other) if open.contains(other) => {
                    config.wrong_section(&format!("metric.{name}"), "it needs its own value");
                    found.remove(name);
                    open.pop();
                }
                Some(other) => open.push(other.clone()),
                None => {
                    ordered.extend(found.remove(name));
                    open.pop();
                }
            }
        }
    }
    ordered
}

/// Reads bytes as a file, a pattern and a calculation.
pub fn read(text: &str) {
    let m = Metrics::default();
    m.number("x", 2.0, 0, "");
    let _ = Formula::parse(text).and_then(|formula| formula.value(&m));
    let (first, rest) = text.split_once('\n').unwrap_or((text, text));
    let pattern = RegexBuilder::new(first).multi_line(true).build().ok();
    let _ = Extract { pattern, not: vec!["x".into()] }.value(rest);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn parse(text: &str) -> (Vec<Definition>, usize) {
        let mut config = Config::default();
        config.parse("a", text);
        let found = definitions(&config);
        (found, config.errors())
    }

    fn extract(pattern: &str, not: &[&str]) -> Extract {
        let pattern = RegexBuilder::new(pattern).multi_line(true).build().ok();
        Extract { pattern, not: not.iter().map(|n| (*n).to_owned()).collect() }
    }

    /// The definitions in default.ini on what the kernel prints.
    #[test]
    fn default_patterns() {
        let mut config = Config::default();
        let defaults = concat!(env!("CARGO_MANIFEST_DIR"), "/data/default.ini");
        config.load(Path::new(defaults)).unwrap();
        let value = |key: &str, text: &str| {
            Extract::new(&config, &format!("metric.{key}")).unwrap().value(text)
        };
        let stat = "cpu  10 1 5 80 5 1 2 3 7 0\ncpu0 1 1 1 1 1 1 1 1 1 1\nintr 5\n";
        assert_eq!(value("cpu.time.all", stat).as_deref(), Some("107"));
        assert_eq!(value("cpu.time.idle", stat).as_deref(), Some("85"));
        let info = "MemTotal:       2048 kB\nMemFree: 9 kB\nMemAvailable:   1024 kB\n";
        assert_eq!(value("mem.total", info).as_deref(), Some("2048"));
        assert_eq!(value("mem.available", info).as_deref(), Some("1024"));
        assert_eq!(value("load.5", "0.42 0.50 1.25 1/99 7\n").as_deref(), Some("0.50"));
        assert_eq!(value("load.15", "0.42 0.50 1.25 1/99 7\n").as_deref(), Some("1.25"));
        let release = "ID=x\nPRETTY_NAME=\"A B\"\nZ=1\n";
        assert_eq!(value("os.name", release).as_deref(), Some("A B"));
        assert_eq!(value("os.name", "PRETTY_NAME=A\nZ=1\n").as_deref(), Some("A"));
        assert_eq!(value("board.name", "default STRING\n"), None);
        assert_eq!(value("board.name", "Board\0").as_deref(), Some("Board"));
        assert_eq!(value("mem.total", "nothing"), None);
    }

    #[test]
    fn extracts() {
        assert_eq!(extract("b+", &[]).value("abbc").as_deref(), Some("bb"));
        assert_eq!(extract("(x)|(b)", &[]).value("abbc").as_deref(), Some("b"));
        assert_eq!(extract(r"(\d+) (\S+)", &[]).value("1 x"), None);
        assert_eq!(extract("(.*)", &["N/A"]).value("n/a"), None);
    }

    #[test]
    fn calculates_in_order() {
        let (mut all, mistakes) = parse(
            "[metric.c]\nexpression = {b} * 2 + {a-1.x}\ndecimals = 1\n[metric.b]\nfrom = a-1.x\n\
             scale = 10\n[metric.e]\nexpression = 1 / {zero}\n[metric.gone]\nunit = V\n\
             [metric.f]\nexpression = {missing} + 1\n",
        );
        let keys: Vec<_> = all.iter().map(|d| d.key.as_str()).collect();
        assert_eq!((keys, mistakes), (vec!["b", "c", "e", "f"], 0));
        let m = Metrics::default();
        m.number("a-1.x", 1.5, 1, "");
        m.number("zero", 0.0, 0, "");
        let mut sample = Sample::new(Instant::now());
        all.iter_mut().for_each(|definition| definition.collect(&m, &mut sample));
        assert_eq!((m.num("b"), m.num("c")), (Some(15.0), Some(31.5)));
        assert_eq!((m.get("e"), m.get("f")), (None, None));
    }

    #[test]
    fn mistakes() {
        for wrong in [
            "from = a\nfile = b",
            "from = x",
            "expression = {x} + 1",
            "expression = 1 +",
            "expression = maxx(1)",
            "expression = {a",
            "file = a\npattern = (",
            "from = a\njson = yes",
            "file = a\njson = yes\npick = max",
            "file = a\nstream = yes",
            "from = a\nrate = yes",
            "from = a\npick = max",
            "command = a\njson = yes\npattern = b",
        ] {
            let (all, mistakes) = parse(&format!("[metric.x]\n{wrong}\n"));
            assert_eq!((all.len(), mistakes), (0, 1), "{wrong}");
        }
        // Only one link of the circle is missing.
        let (all, mistakes) = parse("[metric.a]\nfrom = b\n[metric.b]\nfrom = a\n");
        assert_eq!((all.len(), mistakes), (1, 1));
    }

    #[test]
    fn reads_files() {
        let dir = std::env::temp_dir().join(format!("mini-display-files-{}", std::process::id()));
        fs::create_dir_all(dir.join("b")).unwrap();
        fs::create_dir_all(dir.join("a")).unwrap();
        for (name, text) in [("a/fan1", "n/a\n"), ("a/fan2", "7\n"), ("b/fan1", "20\nx\n")] {
            fs::write(dir.join(name), text).unwrap();
        }
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let (none, now) = (Extract::default(), Instant::now());
        let read = |pick, extract: &Extract| {
            Files::new(vec![path("gone"), path("*/fan*")], pick)
                .read(extract, &mut Sample::new(now))
        };
        assert_eq!(read("first", &none).as_deref(), Some("n/a"));
        assert_eq!(read("first", &extract("(.*)", &["n/a"])).as_deref(), Some("7"));
        assert_eq!(read("max", &none).as_deref(), Some("20"));
        assert_eq!(read("min", &none).as_deref(), Some("7"));
        assert_eq!(read("sum", &none).as_deref(), Some("27"));
        // A file that appears later is found, and a lost one is not kept.
        let mut later = Files::new(vec![path("later")], "first");
        let at = |seconds| Sample::new(now + Duration::from_secs(seconds));
        assert_eq!(later.read(&none, &mut at(0)), None);
        fs::write(dir.join("later"), "1").unwrap();
        assert_eq!(later.read(&none, &mut at(0)).as_deref(), Some("1"));
        let mut lost = Files::new(vec![path("later"), path("b/fan*")], "first");
        assert_eq!(lost.read(&none, &mut at(0)).as_deref(), Some("1"));
        fs::remove_file(dir.join("later")).unwrap();
        assert_eq!(lost.read(&none, &mut at(1)), None);
        assert_eq!(lost.read(&none, &mut at(11)).as_deref(), Some("20"));
        // So is one more fan, while others are there.
        let mut most = Files::new(vec![path("*/fan*")], "max");
        assert_eq!(most.read(&none, &mut at(0)).as_deref(), Some("20"));
        fs::write(dir.join("a/fan3"), "99").unwrap();
        assert_eq!(most.read(&none, &mut at(1)).as_deref(), Some("20"));
        assert_eq!(most.read(&none, &mut at(11)).as_deref(), Some("99"));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// An interval counts from the first value, not from the first try.
    #[test]
    fn waits_for_a_value() {
        let (mut all, _) = parse("[metric.x]\nexpression = {y} + 1\ninterval = 3600\n");
        let (m, now) = (Metrics::default(), Instant::now());
        let mut collect = |seconds, y| {
            m.number("y", y, 0, "");
            all[0].collect(&m, &mut Sample::new(now + Duration::from_secs(seconds)));
            m.num("x")
        };
        assert_eq!(
            [collect(0, f64::NAN), collect(2, 1.0), collect(4, 5.0)],
            [None, Some(2.0), Some(2.0)]
        );
        assert_eq!(collect(3602, 5.0), Some(6.0));
    }

    #[test]
    fn reads_json_files() {
        let path = std::env::temp_dir().join(format!("mini-display-json-{}", std::process::id()));
        let text = format!("[metric.j]\nfile = {}\njson = yes\n", path.display());
        let (mut all, mistakes) = parse(&text);
        assert_eq!((all.len(), mistakes), (1, 0));
        let (m, now) = (Metrics::default(), Instant::now());
        let mut collect = |content: Option<&str>| {
            match content {
                Some(content) => fs::write(&path, content).unwrap(),
                None => _ = fs::remove_file(&path),
            }
            all[0].collect(&m, &mut Sample::new(now));
            (m.num("j.a"), m.num("j.b"))
        };
        assert_eq!(collect(Some(r#"{"a": 1, "b": 2}"#)), (Some(1.0), Some(2.0)));
        assert_eq!(collect(Some(r#"{"a": 3}"#)), (Some(3.0), None));
        assert_eq!(collect(Some("not json")), (None, None));
        assert_eq!(collect(None), (None, None));
    }

    #[test]
    fn rates() {
        let (mut rate, now) = (Rate::default(), Instant::now());
        let at = |seconds| now + Duration::from_secs(seconds);
        assert_eq!(rate.next(100.0, at(0)), None);
        assert_eq!(rate.next(150.0, at(2)), Some(25.0));
        // Too soon to tell anything new.
        assert_eq!(rate.next(150.0, at(2)), Some(25.0));
        assert_eq!(rate.next(3.0, at(4)), Some(0.0));
        assert_eq!(rate.next(5.0, at(5)), Some(2.0));
    }
}
