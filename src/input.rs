//! Buttons (input devices) and a sysfs file that can wake the screen.
use crate::config::{Config, key_code};
use crate::files;
use device::Device;
pub use device::code_of;
use rustix::event::{PollFd, PollFlags};
use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};

#[cfg_attr(not(feature = "input-evdev"), path = "input/no_device.rs")]
mod device;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    /// Turns this many pages, back if negative.
    Turn(i32),
    /// Shows the page of this name.
    Page(String),
    /// Runs a shell command.
    Run(String),
    /// Turns the screen off.
    Off,
    Nothing,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Event {
    /// A key was released, or `held` for `hold_ms`.
    Key { code: u16, held: bool, action: Action },
    /// The wake file changed.
    Wake,
}

impl Action {
    /// "next", "previous", "off", "none", "page NAME" or "run COMMAND".
    pub fn parse(text: &str, pages: &[&str]) -> Option<Action> {
        let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let rest = rest.trim();
        Some(match (word, rest.is_empty()) {
            ("next", true) => Action::Turn(1),
            ("previous", true) => Action::Turn(-1),
            ("off", true) => Action::Off,
            ("none", true) => Action::Nothing,
            ("page", false) if pages.contains(&rest) => Action::Page(rest.to_owned()),
            ("run", false) => Action::Run(rest.to_owned()),
            _ => return None,
        })
    }
}

/// What a key does when it is pressed, and when it is held.
struct Key {
    press: Action,
    hold: Action,
}

/// The code in the name of a setting such as "116 hold", and whether that is for when the
/// key is held.
fn key_of(config: &Config, name: &str) -> Option<(u16, bool)> {
    let (code, held) = match name.split_once(char::is_whitespace) {
        Some((code, "hold")) => (code, true),
        _ => (name, false),
    };
    let code = key_code(code);
    if code.is_none() {
        let wrong = "expected the code of a key, and \"hold\" or nothing after it";
        config.wrong_key("keys", name, wrong);
    }
    Some((code?, held))
}

fn action(config: &Config, pages: &[&str], name: &str, text: &str) -> Option<Action> {
    let action = Action::parse(text, pages);
    if action.is_none() {
        config.wrong_value(
            "keys",
            name,
            text,
            "expected next, previous, off, none, page and the name of a page that \
             [ui] pages has, or run and a command",
        );
    }
    action
}

/// Those of `[keys]`. Tells what is wrong with them.
fn parse(config: &Config, pages: &[&str]) -> BTreeMap<u16, Key> {
    let mut actions = BTreeMap::new();
    for (name, text) in config.last_pairs("keys") {
        let Some(key) = key_of(config, name) else { continue };
        if text.is_empty() {
            actions.remove(&key);
        } else if let Some(action) = action(config, pages, name, text) {
            actions.insert(key, action);
        }
    }
    let mut keys = BTreeMap::new();
    for ((code, held), action) in actions {
        let key = keys.entry(code).or_insert(Key { press: Action::Nothing, hold: Action::Off });
        *(if held { &mut key.hold } else { &mut key.press }) = action;
    }
    keys
}

/// Tells what is wrong in `[keys]`. `pages` are those that can be shown.
pub fn check(config: &Config, pages: &[&str]) {
    parse(config, pages);
}

/// Tells which values of `[keys]` are wrong and drops them, so that the one before each
/// counts.
pub fn drop_wrong(config: &mut Config) {
    let pages: Vec<_> = config.sections("page.").into_iter().map(str::to_owned).collect();
    let pages: Vec<_> = pages.iter().filter_map(|section| section.strip_prefix("page.")).collect();
    config.keep_right("keys", |config, name, text| action(config, &pages, name, text).is_some());
}

/// Turns keys that go down and up into actions.
#[derive(Default)]
pub struct Keys {
    keys: BTreeMap<u16, Key>,
    hold: Duration,
    /// The key that is down, and when it counts as held.
    held: Option<(u16, Instant)>,
}

impl Keys {
    pub fn new(config: &Config, pages: &[&str]) -> Keys {
        let hold = config.int("input", "hold_ms", 800).clamp(0, 60_000);
        let hold = Duration::from_millis(hold as u64);
        Keys { keys: parse(config, pages), hold, held: None }
    }

    /// `value` is 1 for a key that goes down, 0 for up, 2 for a repeat.
    fn event(&mut self, code: u16, value: i32, now: Instant) -> Option<Event> {
        let key = self.keys.get(&code)?;
        match value {
            1 => self.held = Some((code, now + self.hold)),
            0 if self.held.is_some_and(|(held, _)| held == code) => {
                self.held = None;
                return Some(Event::Key { code, held: false, action: key.press.clone() });
            }
            _ => {}
        }
        None
    }

    fn check_hold(&mut self, now: Instant) -> Option<Event> {
        // The release that follows is not a press.
        let (code, _) = self.held.take_if(|(_, due)| now >= *due)?;
        let action = self.keys.get(&code)?.hold.clone();
        Some(Event::Key { code, held: true, action })
    }
}

#[derive(Default)]
pub struct Input {
    keys: Keys,
    devices: Vec<Device>,
    wake_file: Option<File>,
}

impl Input {
    pub fn new(config: &Config, pages: &[&str]) -> Input {
        let mut input =
            Input { keys: Keys::new(config, pages), devices: Vec::new(), wake_file: None };
        let wanted = config.list("input", "device");
        if !wanted.is_empty() {
            let grab = config.flag("input", "grab", true);
            for i in files::numbers("/sys/class/input", "event") {
                let name = files::line(format!("/sys/class/input/event{i}/device/name"));
                if let Some(name) = name.filter(|n| wanted.iter().any(|w| files::matches(w, n))) {
                    input.add(&name, &format!("/dev/input/event{i}"), grab);
                }
            }
            if input.devices.is_empty() {
                warning!("no button found for [input] device = {}", wanted.join(", "));
            }
        }
        if let Some(path) = config.get("input", "wake_file") {
            // Reading the file once makes poll() wait for the next change.
            match files::open(path).and_then(|f| f.read_at(&mut [0], 0).map(|_| f)) {
                Ok(file) => input.wake_file = Some(file),
                Err(e) => warning!("cannot watch {path}: {e}"),
            }
        }
        input
    }

    fn add(&mut self, name: &str, path: &str, grab: bool) {
        let mut device = match Device::open(path) {
            Ok(device) => device,
            Err(e) => return warning!("cannot open {path}: {e}"),
        };
        // A device without any of the keys is no button: nothing could wake the
        // screen.
        let wanted = |code: u16| self.keys.keys.contains_key(&code);
        if !device.has(wanted) {
            return warning!("{name} ({path}) has none of the keys in [keys]");
        }
        if grab {
            // Keeps logind from also acting on a power key.
            if let Err(e) = device.grab() {
                warning!("cannot grab {name}: {e}");
            }
        }
        info!("button: {name} ({path})");
        self.devices.push(device);
    }

    /// Opens the devices again, for other settings. A button that is down stays
    /// down.
    pub fn change(&mut self, config: &Config, pages: &[&str]) {
        let held = self.keys.held;
        // Two cannot have the same buttons.
        *self = Input::default();
        *self = Input::new(config, pages);
        self.keys.held = held.filter(|(code, _)| self.keys.keys.contains_key(code));
    }

    pub fn has_buttons(&self) -> bool {
        !self.devices.is_empty()
    }

    /// Whether a button here can show another page.
    pub fn turns_pages(&self) -> bool {
        let turns = |action: &Action| matches!(action, Action::Turn(_) | Action::Page(_));
        self.has_buttons() && self.keys.keys.values().any(|k| turns(&k.press) || turns(&k.hold))
    }

    /// Whether anything here can turn the screen back on.
    pub fn can_wake(&self) -> bool {
        self.has_buttons() || self.wake_file.is_some()
    }

    /// What to wait for: the devices, then the wake file.
    pub fn poll_fds(&self) -> Vec<PollFd<'_>> {
        let devices = self.devices.iter().map(|d| PollFd::new(d, PollFlags::IN));
        devices.chain(self.wake_file.iter().map(|f| PollFd::new(f, PollFlags::PRI))).collect()
    }

    /// How long until the button that is down counts as held.
    pub fn hold_time(&self) -> Option<Duration> {
        self.keys.held.map(|(_, due)| due.saturating_duration_since(Instant::now()))
    }

    /// Reads what is `ready`, in the order of `poll_fds`. Also has to be called
    /// when `hold_time` has passed.
    pub fn handle(&mut self, ready: &[bool]) -> Option<Event> {
        let mut found = None;
        let now = Instant::now();
        let is_ready = |i: usize| ready.get(i).copied().unwrap_or(false);
        let devices = self.devices.len();
        let mut i = 0;
        let keys = &mut self.keys;
        self.devices.retain_mut(|device| {
            i += 1;
            if !is_ready(i - 1) {
                return true;
            }
            let read = device.read(|code, value| {
                found = keys.event(code, value, now).or(found.take());
            });
            if let Err(e) = &read {
                warning!("an input device went away: {e}");
            }
            read.is_ok()
        });
        if let Some(file) = self.wake_file.as_ref().filter(|_| is_ready(devices)) {
            let mut value = *b"0";
            if file.read_at(&mut value, 0).is_err() {
                // Its driver was unloaded; poll() would report that forever.
                warning!("the wake file went away; restart to watch it again");
                self.wake_file = None;
            } else if value != *b"0" {
                found = found.or(Some(Event::Wake));
            }
        }
        self.keys.check_hold(now).or(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> (Keys, usize) {
        let mut config = Config::default();
        config.parse("a", text);
        (Keys::new(&config, &["a b"]), config.errors())
    }

    /// Its release still turns the page, with the settings that were read since.
    #[test]
    fn a_button_that_is_down_stays_down() {
        let mut config = Config::default();
        config.parse("a", "[keys]\n102 = off\n");
        let mut input = Input::new(&config, &[]);
        let now = Instant::now();
        assert_eq!(input.keys.event(102, 1, now), None);
        input.change(&config, &[]);
        let released = Event::Key { code: 102, held: false, action: Action::Off };
        assert_eq!(input.keys.event(102, 0, now), Some(released));
    }

    /// Nobody writes to a pipe, which can be the wake file by mistake.
    #[test]
    fn a_pipe_as_wake_file_does_not_block() {
        let path = std::env::temp_dir().join(format!("mini-display-wake-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let made = std::process::Command::new("mkfifo").arg(&path).status().unwrap();
        assert!(made.success());
        let mut config = Config::default();
        config.parse("a", &format!("[input]\nwake_file = {}\n", path.display()));
        assert!(Input::new(&config, &[]).wake_file.is_none());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn presses_and_holds() {
        let (mut k, _) = keys("[keys]\n116 = next\n2 = next\n3 = previous\n");
        let (t, hold) = (Instant::now(), Duration::from_millis(800));
        let pressed =
            |code, step| Some(Event::Key { code, held: false, action: Action::Turn(step) });
        assert_eq!(k.event(116, 1, t), None);
        assert_eq!(k.event(116, 2, t), None);
        assert_eq!(k.check_hold(t), None);
        assert_eq!(k.event(116, 0, t), pressed(116, 1));
        assert_eq!(k.event(3, 1, t), None);
        assert_eq!(k.event(3, 0, t), pressed(3, -1));
        assert_eq!(k.event(9, 1, t), None);
        assert_eq!(k.event(9, 0, t), None);
        // Held: the release is no press any more.
        k.event(2, 1, t);
        assert_eq!(
            k.check_hold(t + hold),
            Some(Event::Key { code: 2, held: true, action: Action::Off })
        );
        assert_eq!(k.check_hold(t + hold), None);
        assert_eq!(k.event(2, 0, t + hold), None);
    }

    #[test]
    fn keys_of_your_own() {
        let (k, mistakes) = keys(
            "[keys]\n5 = previous\n116 = next\n116 hold = run  reboot now\n\
             0x02 = page a b\n5 = none\n6 hold = previous\n7 =\n\
             next = off\n8 = page c\n9 = nxt\n10 = off now\n11 = run\n12 held = off\n",
        );
        assert_eq!(mistakes, 6);
        let actions = |code| k.keys.get(&code).map(|key| (key.press.clone(), key.hold.clone()));
        let run = Action::Run("reboot now".into());
        assert_eq!(actions(116), Some((Action::Turn(1), run)));
        assert_eq!(actions(2), Some((Action::Page("a b".into()), Action::Off)));
        assert_eq!(actions(5), Some((Action::Nothing, Action::Off)));
        assert_eq!(actions(6), Some((Action::Nothing, Action::Turn(-1))));
        assert!([7, 8, 9, 10, 11, 12].iter().all(|code| actions(*code).is_none()));
    }

    /// The file that is read last counts, however it writes the code.
    #[test]
    #[cfg_attr(not(feature = "input-evdev"), ignore = "needs a part that was left out")]
    fn the_last_spelling_counts() {
        let mut config = Config::default();
        config.parse("a", "[keys]\n116 = off\n");
        config.parse("b", "[keys]\n0x74 = previous\n");
        config.parse("c", "[keys]\nKEY_POWER = none\n");
        assert_eq!(Keys::new(&config, &[]).keys[&116].press, Action::Nothing);
        config.parse("d", "[keys]\n116 =\n");
        assert!(Keys::new(&config, &[]).keys.is_empty());
    }

    /// A wrong value takes nothing away.
    #[test]
    fn the_value_before_a_wrong_one_counts() {
        let mut config = Config::default();
        config.parse("a", "[page.x]\n[keys]\n116 = page x\n");
        config.parse("b", "[keys]\n116 = page y\n");
        drop_wrong(&mut config);
        assert_eq!(Keys::new(&config, &["x"]).keys[&116].press, Action::Page("x".into()));
        assert_eq!(config.errors(), 1);
    }

    #[test]
    fn nothing_configured() {
        let mut input = Input::new(&Config::default(), &[]);
        assert!(!input.can_wake() && input.poll_fds().is_empty());
        assert_eq!(input.handle(&[true]), None);
    }
}
