//! Background collectors: one thread samples the machine, and everything that can
//! block has its own. They read the configuration only before their threads start.
mod demo;
mod format;
#[cfg(feature = "collect-net")]
mod net;
#[cfg(any(feature = "collect-net", feature = "collect-wifi"))]
pub mod netlink;
mod probe;
mod source;
mod stream;
mod system;
#[cfg(feature = "collect-wifi")]
mod wifi;

pub use demo::{Supply, demo};
pub use source::PICKS;

use crate::config::{COLLECT, Config};
use crate::files::matches;
use crate::metrics::{Metrics, NO_NAME, is_name};
use probe::Task;
use source::{Definition, Source};
use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant};
use stream::Stream;

/// Reads the same bytes as everything that collectors get from the kernel, from
/// commands and from files. Tests and the fuzzer look for a way to make it fail.
pub fn read_anything(bytes: &[u8]) {
    let text = String::from_utf8_lossy(bytes);
    source::read(&text);
    format::publish(&Metrics::default(), "x", &text, "unit");
    let _ = probe::flatten("x", bytes);
    let _ = system::Cores::parse(&text);
    #[cfg(feature = "collect-net")]
    net::read(bytes);
    #[cfg(feature = "collect-wifi")]
    {
        wifi::read(bytes);
        for (_, body) in netlink::messages(bytes) {
            wifi::read(body);
        }
    }
}

/// How much less often to collect while the screen is off.
const IDLE_FACTOR: u32 = 5;

#[derive(Default)]
struct State {
    stopping: bool,
    idle: bool,
    idle_changes: u32,
}

/// What the threads and their owner tell each other.
#[derive(Default)]
struct Control {
    state: Mutex<State>,
    changed: Condvar,
}

impl Control {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stopping(&self) -> bool {
        self.state().stopping
    }

    fn stop(&self) {
        self.state().stopping = true;
        self.changed.notify_all();
    }

    /// Waits for the whole time; false once the collectors are to stop.
    fn wait(&self, time: Duration) -> bool {
        let waiting = |s: &mut State| !s.stopping;
        let woken = self.changed.wait_timeout_while(self.state(), time, waiting);
        !woken.unwrap_or_else(PoisonError::into_inner).0.stopping
    }

    /// Sleeps for `period`, or longer while idle, and wakes early when that
    /// changes. False once the collectors are to stop.
    fn sleep(&self, period: Duration) -> bool {
        let state = self.state();
        let seen = state.idle_changes;
        let period = if state.idle { period * IDLE_FACTOR } else { period };
        let waiting = |s: &mut State| !s.stopping && s.idle_changes == seen;
        let woken = self.changed.wait_timeout_while(state, period, waiting);
        !woken.unwrap_or_else(PoisonError::into_inner).0.stopping
    }

    /// Works, and again when `interval` has passed since it was done, or later
    /// while idle. Returns once the collectors are to stop.
    fn repeat(&self, interval: Duration, mut work: impl FnMut()) {
        let mut at = Instant::now();
        while !self.stopping() {
            if Instant::now() >= at {
                work();
                at = Instant::now() + interval;
            }
            self.sleep(at.saturating_duration_since(Instant::now()));
        }
    }
}

/// Supplies metrics that need no command.
trait Collector: Send {
    /// How long its values are good for, if longer than `[system] interval`.
    fn period(&self) -> Duration {
        Duration::ZERO
    }

    fn collect(&mut self, m: &Metrics);
}

/// Metrics that the program itself supplies, if somebody needs them.
struct Builtin {
    /// Its key in `[collect]`.
    name: &'static str,
    /// What the names of its metrics start with.
    prefixes: &'static [&'static str],
    new: fn(&Config) -> Box<dyn Collector>,
}

const BUILTIN: &[Builtin] = &[
    Builtin { name: "cpu", prefixes: &["cpu."], new: |_| Box::new(system::Cores::default()) },
    Builtin {
        name: "disk",
        prefixes: &["disk."],
        new: |config| Box::new(system::Disks::new(config)),
    },
    Builtin {
        name: "battery",
        prefixes: &["battery.", "charger.", "power."],
        new: |_| Box::new(system::Power),
    },
    #[cfg(feature = "collect-net")]
    Builtin { name: "net", prefixes: &["net."], new: |config| Box::new(net::Net::new(config)) },
    #[cfg(feature = "collect-wifi")]
    Builtin { name: "wifi", prefixes: &["wifi."], new: |_| Box::new(wifi::Wifi::default()) },
];

/// The metrics that somebody waits for.
pub enum Wanted {
    All,
    These(BTreeSet<String>),
}

impl Wanted {
    /// Leaves those that the program itself has to supply: what `[metric.*]`
    /// sections do not, and what these need.
    fn without(self, definitions: &[Definition]) -> Wanted {
        let Wanted::These(names) = self else { return self };
        let (mut open, mut seen) = (Vec::from_iter(names), BTreeSet::new());
        let mut left = BTreeSet::new();
        while let Some(name) = open.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            let these = definitions.iter().filter(|definition| matches(&name, &definition.key));
            let mut found = false;
            for definition in these {
                found = true;
                open.extend(definition.needs().iter().cloned());
            }
            // A pattern can stand for others as well.
            if !found || name.contains('*') {
                left.insert(name);
            }
        }
        Wanted::These(left)
    }

    fn any(&self, prefix: &str) -> bool {
        match self {
            Wanted::All => true,
            Wanted::These(names) => names.iter().any(|name| {
                // A pattern can also begin before the end of the prefix.
                let start = name.split_once('*').map(|(start, _)| start);
                name.starts_with(prefix) || start.is_some_and(|start| prefix.starts_with(start))
            }),
        }
    }
}

/// Whether `[collect]` lets this one run; with "auto", only if it is `needed`.
fn runs(config: &Config, name: &str, needed: bool) -> bool {
    match config.choice("collect", name, COLLECT) {
        Some("yes") => true,
        Some("no") => false,
        _ => needed,
    }
}

/// Those of `BUILTIN` that have to run.
fn choose(config: &Config, wanted: &Wanted) -> impl Iterator<Item = &'static Builtin> {
    let needed = |b: &Builtin| b.prefixes.iter().any(|prefix| wanted.any(prefix));
    BUILTIN.iter().filter(move |b| runs(config, b.name, needed(b)))
}

/// Tells what is wrong in the `[metric.*]` sections, in `[disks]` and in `[collect]`.
pub fn check(config: &Config) {
    source::definitions(config);
    for (name, _) in config.pairs("disks").into_iter().filter(|(name, _)| !is_name(name)) {
        config.wrong_key("disks", name, NO_NAME);
    }
    for (name, _) in config.pairs("collect").into_iter().filter(|(_, value)| *value == "yes") {
        if !BUILTIN.iter().any(|b| b.name == name) {
            let wrong = format!("this program was built without collect-{name}");
            config.wrong_value("collect", name, "yes", wrong);
        }
    }
}

pub struct Collectors {
    control: Arc<Control>,
    threads: Vec<JoinHandle<()>>,
}

impl Collectors {
    /// Starts what supplies the metrics that are `wanted`.
    pub fn start(config: &Config, metrics: &Arc<Metrics>, wanted: Wanted) -> Collectors {
        let control = Arc::new(Control::default());
        let period = config.int("system", "interval", 2).clamp(1, 3600);
        let period = Duration::from_secs(period as u64);
        let (mut read, mut tasks, mut streams) = (Vec::new(), Vec::new(), Vec::new());
        let definitions = source::definitions(config);
        let wanted = wanted.without(&definitions);
        for definition in definitions {
            match &definition.source {
                Source::Command { command, json, stream: true } => {
                    streams.push(Stream::new(command.clone(), *json, definition));
                }
                Source::Command { .. } => tasks.extend(Task::new(definition)),
                _ => read.push(definition),
            }
        }
        let mut all: Vec<_> = choose(config, &wanted).map(|b| (b.new)(config)).collect();
        // These can need the others.
        all.push(Box::new(system::Definitions(read)));

        let (c, m) = (control.clone(), metrics.clone());
        let sampler = move || {
            let now = Instant::now();
            let mut all: Vec<_> = all.into_iter().map(|collector| (collector, now)).collect();
            loop {
                for (collector, at) in &mut all {
                    let now = Instant::now();
                    if now >= *at {
                        collector.collect(&m);
                        *at = now + collector.period();
                    }
                }
                if !c.sleep(period) {
                    break;
                }
            }
        };

        let mut bodies = vec![("sampler", Box::new(sampler) as Box<dyn FnOnce() + Send>)];
        for task in tasks {
            let (c, m) = (control.clone(), metrics.clone());
            bodies.push(("command", Box::new(move || task.run(&c, &m))));
        }
        for stream in streams {
            let (c, m) = (control.clone(), metrics.clone());
            bodies.push(("stream", Box::new(move || stream.run(&c, &m))));
        }
        let mut threads = Vec::new();
        for (name, body) in bodies {
            match Builder::new().name(name.to_owned()).spawn(body) {
                Ok(thread) => threads.push(thread),
                Err(e) => error!("cannot start the {name} thread: {e}"),
            }
        }
        Collectors { control, threads }
    }

    /// Collects less often while the screen is off.
    pub fn set_idle(&self, idle: bool) {
        let mut state = self.control.state();
        if state.idle != idle {
            state.idle = idle;
            state.idle_changes += 1;
            self.control.changed.notify_all();
        }
    }
}

impl Collectors {
    /// Lets all of them end, which `is_over` tells.
    pub fn stop(&self) {
        self.control.stop();
    }

    pub fn is_over(&self) -> bool {
        self.threads.iter().all(JoinHandle::is_finished)
    }

    /// Goes on without waiting for one that hangs.
    pub fn abandon(mut self) {
        self.stop();
        self.threads.clear();
    }
}

impl Drop for Collectors {
    fn drop(&mut self) {
        self.stop();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_for(what: impl Fn() -> bool) -> bool {
        let start = Instant::now();
        while !what() && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(10));
        }
        what()
    }

    /// Those that never end come first, and would keep all others waiting.
    #[test]
    fn slow_commands_hold_up_no_other() {
        let mut config = Config::default();
        let slow = |i| format!("[metric.slow{i}]\ncommand = sleep 60\ntimeout = 60\n");
        config.parse("a", &(0..4).map(slow).collect::<String>());
        config.parse("b", "[metric.fast]\ncommand = date +%s%N\ninterval = 1\n");
        let m = Arc::new(Metrics::default());
        let start = Instant::now();
        let collectors = Collectors::start(&config, &m, Wanted::All);
        let value = || m.get("fast").map(|fast| fast.value);
        assert!(wait_for(|| value().is_some()));
        let first = value();
        assert!(wait_for(|| value() != first));
        // Nor do they keep the program from ending.
        drop(collectors);
        assert!(start.elapsed() < Duration::from_secs(50));
    }

    /// Nothing runs for metrics that nobody shows, or that come from elsewhere.
    #[test]
    #[cfg_attr(
        not(all(feature = "collect-net", feature = "collect-wifi")),
        ignore = "needs a part that was left out"
    )]
    fn runs_what_is_needed() {
        let text = "[metric.wifi.ssid]\ncommand = echo x\n\
            [metric.sum]\nexpression = {half} + {net.tx_rate}\n[metric.half]\nfrom = disk.free\n";
        let chosen = |own: &str, names: &[&str]| {
            let mut config = Config::default();
            config.parse("a", text);
            config.parse("b", own);
            let these = names.iter().map(|name| (*name).to_owned()).collect();
            let wanted = Wanted::These(these).without(&source::definitions(&config));
            let names: Vec<_> = choose(&config, &wanted).map(|b| b.name).collect();
            names.join(" ")
        };
        for (own, names, wanted) in [
            ("", &["load.1", "wifi.ssid"][..], ""),
            ("", &["wifi.ssid", "wifi.ap.clients"], "wifi"),
            ("", &["cpu.*.percent"], "cpu"),
            ("", &["c*.percent"], "cpu battery"),
            ("", &["*.percent"], "cpu disk battery net wifi"),
            ("", &["su*"], "disk net"),
            ("", &["charger.online"], "battery"),
            ("", &["sum"], "disk net"),
            ("[collect]\nnet = yes\ndisk = no\n", &["sum"], "net"),
        ] {
            assert_eq!(chosen(own, names), wanted, "{names:?}");
        }
        let mut config = Config::default();
        config.parse("a", "[collect]\nwifi = no\nnet = auto\n");
        let all = choose(&config, &Wanted::All);
        assert_eq!(all.map(|b| b.name).collect::<Vec<_>>(), ["cpu", "disk", "battery", "net"]);
    }

    /// While the screen is off, what collects sleeps longer, and wakes up when it is on again.
    #[test]
    fn collects_less_often_while_idle() {
        let collectors = Collectors { control: Arc::new(Control::default()), threads: Vec::new() };
        let changes = || {
            let state = collectors.control.state();
            (state.idle, state.idle_changes)
        };
        for (idle, wanted) in [(false, 0), (true, 1), (true, 1), (false, 2), (true, 3)] {
            collectors.set_idle(idle);
            assert_eq!(changes(), (idle, wanted));
        }
        let start = Instant::now();
        assert!(collectors.control.sleep(Duration::from_millis(40)));
        assert!(start.elapsed() >= Duration::from_millis(200));
        // Far longer than the test would take. It may begin only after the first change.
        let control = collectors.control.clone();
        let sleeper = std::thread::spawn(move || control.sleep(Duration::from_secs(3600)));
        assert!(wait_for(|| {
            collectors.set_idle(false);
            collectors.set_idle(true);
            sleeper.is_finished()
        }));
        assert!(sleeper.join().unwrap(), "it was not told to stop");
    }

    #[test]
    fn repeats_until_it_is_to_stop() {
        let control = Control::default();
        let mut times = 0;
        control.repeat(Duration::from_millis(1), || {
            times += 1;
            if times == 3 {
                control.stop();
            }
        });
        assert_eq!(times, 3);
        // When idle changes, it wakes up, but does not work before it is time.
        let control = Arc::new(Control::default());
        let (c, done) = (control.clone(), Arc::new(Mutex::new(0)));
        let count = done.clone();
        let thread = std::thread::spawn(move || {
            c.repeat(Duration::from_secs(60), || *count.lock().unwrap() += 1);
        });
        assert!(wait_for(|| *done.lock().unwrap() == 1));
        control.state().idle_changes += 1;
        control.changed.notify_all();
        std::thread::sleep(Duration::from_millis(50));
        control.stop();
        thread.join().unwrap();
        assert_eq!(*done.lock().unwrap(), 1);
    }
}
