//! Screen on and off: backlight fades and the inactivity timeout.
use crate::config::Config;
use crate::display::Output;
use crate::files;
use crate::metrics::Metrics;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LIGHTS: &str = "/sys/class/backlight";
/// The whole of the configured brightness.
const FULL: i64 = 1000;

pub struct Backlight {
    dir: PathBuf,
    max: i64,
    /// The lowest level, for lights that go wrong at 0.
    off_level: i64,
    /// Percent of `max` that is used.
    brightness: i64,
    failed: bool,
}

impl Backlight {
    /// The one of those in `lights` that the settings name.
    fn find(config: &Config, external: bool, lights: &str) -> Option<Backlight> {
        let name = config.get("screen", "backlight").unwrap_or("auto");
        if name == "none" || (external && name == "auto") {
            return None;
        }
        let all = std::fs::read_dir(lights).into_iter().flatten().flatten();
        let mut all: Vec<_> = all.map(|e| e.path()).collect();
        all.sort();
        let is_named = |dir: &Path| name == "auto" || dir.file_name().is_some_and(|n| n == name);
        let max = |dir: &Path| files::number(dir.join("max_brightness")).filter(|n| *n > 0);
        let dir = all.into_iter().find(|dir| is_named(dir));
        let Some((dir, max)) = dir.and_then(|dir| Some((max(&dir)?, dir))).map(|(m, d)| (d, m))
        else {
            if name != "auto" {
                warning!("there is no backlight named {name}");
            }
            return None;
        };
        Some(Backlight {
            dir,
            max,
            off_level: config.int("screen", "off_level", 0).min(max),
            brightness: config.int("screen", "brightness", 40),
            failed: false,
        })
    }

    fn write(&mut self, attribute: &str, value: i64) {
        let path = self.dir.join(attribute);
        let result = files::write(&path, &value.to_string());
        if let (Err(e), false) = (&result, self.failed) {
            warning!("cannot write {}: {e}", path.display());
        }
        self.failed = result.is_err();
    }

    fn level(&self, level: i64) -> i64 {
        let raw = self.max.saturating_mul(self.brightness * level) / (100 * FULL);
        raw.max(i64::from(level > 0)).max(self.off_level)
    }

    fn set_level(&mut self, level: i64) {
        self.write("brightness", self.level(level));
    }

    /// Gives light to whoever uses the display from now on.
    pub fn release(mut self) {
        self.set_level(FULL);
        self.set_power(true);
    }

    fn set_power(&mut self, on: bool) {
        // Where level 0 does not make it dark, neither does bl_power.
        if on || self.off_level == 0 {
            self.write("bl_power", if on { 0 } else { 4 });
        }
    }
}

/// A metric that turns the screen on when it changes.
struct Watch {
    key: String,
    last: Option<String>,
    /// Its first value after other settings has not come yet.
    awaited: bool,
}

struct Fade {
    from: i64,
    to: i64,
    start: Instant,
    time: Duration,
}

/// What `[screen]` says about anything but the light.
struct Settings {
    fade_in: Duration,
    fade_out: Duration,
    timeout_ac: Duration,
    timeout_battery: Duration,
    /// The metric that is 0 on battery.
    power: Option<String>,
    wake_on: Vec<Watch>,
}

impl Settings {
    /// Without something that `can_wake` it, a screen that turned off would stay
    /// off.
    fn new(config: &Config, can_wake: bool) -> Settings {
        let timeout = |key, default| {
            let default = if can_wake { default } else { 0 };
            Duration::from_secs(config.int("screen", key, default) as u64)
        };
        let time = |key, default| Duration::from_millis(config.int("screen", key, default) as u64);
        let wake_on = config.list("screen", "wake_on").into_iter();
        Settings {
            fade_in: time("fade_in_ms", 300),
            fade_out: time("fade_out_ms", 800),
            timeout_ac: timeout("timeout_ac", 300),
            timeout_battery: timeout("timeout_battery", 60),
            power: config.get("screen", "power").map(str::to_owned),
            wake_on: wake_on
                .map(|key| Watch { key: key.to_owned(), last: None, awaited: false })
                .collect(),
        }
    }
}

pub struct Screen {
    backlight: Option<Backlight>,
    /// From 0 to `FULL`.
    level: i64,
    fade: Option<Fade>,
    on: bool,
    settings: Settings,
    last_activity: Instant,
}

/// What the timeouts and the metrics in `wake_on` ask for.
#[derive(Debug, PartialEq)]
pub enum Wish {
    Nothing,
    /// The metric of this name changed.
    Wake(String),
    Sleep,
}

/// The metrics that the screen depends on.
pub fn metrics(config: &Config) -> impl Iterator<Item = &str> {
    config.get("screen", "power").into_iter().chain(config.list("screen", "wake_on"))
}

impl Screen {
    /// An `external` display does not use the machine's backlight.
    pub fn new(config: &Config, external: bool, can_wake: bool) -> Screen {
        let mut backlight = Backlight::find(config, external, LIGHTS);
        if let Some(light) = &mut backlight {
            light.set_level(0);
            if light.off_level > 0 {
                // The level only counts while the light has power.
                light.set_power(true);
            }
        }
        Screen {
            backlight,
            level: 0,
            fade: None,
            on: false,
            settings: Settings::new(config, can_wake),
            last_activity: Instant::now(),
        }
    }

    /// Goes on with other settings. Gives the light that is no longer used, to
    /// `release` once the right picture is there.
    pub fn change(
        &mut self,
        config: &Config,
        external: bool,
        can_wake: bool,
        m: &Metrics,
    ) -> Option<Backlight> {
        let old = std::mem::replace(&mut self.settings, Settings::new(config, can_wake));
        for watch in &mut self.settings.wake_on {
            let now = m.get(&watch.key).map(|metric| metric.value);
            let before = old.wake_on.iter().find(|old| old.key == watch.key);
            let before = before.and_then(|old| old.last.clone());
            watch.awaited = now.is_none() && before.is_some();
            // What only the new settings know is no news.
            watch.last = before.or(now);
        }
        let old = std::mem::replace(&mut self.backlight, Backlight::find(config, external, LIGHTS));
        if let Some(light) = &mut self.backlight {
            light.set_level(self.level);
            light.set_power(self.on || self.fade.is_some() || light.off_level > 0);
        }
        let dir = self.backlight.as_ref().map(|light| &light.dir);
        old.filter(|old| Some(&old.dir) != dir)
    }

    pub fn has_backlight(&self) -> bool {
        self.backlight.is_some()
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    /// Restarts the timeout.
    pub fn activity(&mut self) {
        self.last_activity = Instant::now();
    }

    /// Turns the light on. The picture has to be there already.
    pub fn wake(&mut self, out: &mut dyn Output) {
        self.on = true;
        out.power(true);
        if let Some(light) = &mut self.backlight {
            light.set_power(true);
        }
        self.fade_to(FULL, self.settings.fade_in);
    }

    /// Starts to turn the screen off; `step` finishes that.
    pub fn sleep(&mut self) {
        self.on = false;
        self.fade_to(0, self.settings.fade_out);
    }

    fn fade_to(&mut self, to: i64, time: Duration) {
        let time = if self.has_backlight() { time } else { Duration::ZERO };
        self.fade = Some(Fade { from: self.level, to, start: Instant::now(), time });
    }

    pub fn is_fading(&self) -> bool {
        self.fade.is_some()
    }

    /// Goes on with a fade. True once the screen is dark.
    pub fn step(&mut self, out: &mut dyn Output) -> bool {
        let Some(fade) = &self.fade else { return false };
        let passed = fade.start.elapsed();
        let done = passed >= fade.time;
        let level = if done {
            fade.to
        } else {
            let part = passed.as_secs_f64() / fade.time.as_secs_f64();
            fade.from + ((fade.to - fade.from) as f64 * part) as i64
        };
        if done {
            self.fade = None;
        }
        if level != self.level {
            self.level = level;
            if let Some(light) = &mut self.backlight {
                light.set_level(level);
            }
        }
        let dark = done && !self.on;
        if dark {
            self.cut_power(out);
        }
        dark
    }

    fn cut_power(&mut self, out: &mut dyn Output) {
        if let Some(light) = &mut self.backlight {
            light.set_power(false);
        }
        out.power(false);
    }

    pub fn wish(&mut self, m: &Metrics) -> Wish {
        let mut changed = None;
        for watch in &mut self.settings.wake_on {
            let now = m.get(&watch.key).map(|metric| metric.value);
            if now.is_none() && watch.awaited {
                continue;
            }
            watch.awaited = false;
            // There is nothing to see of a value that went away.
            if now.is_some() && now != watch.last {
                changed = Some(watch.key.clone());
            }
            watch.last = now;
        }
        if let Some(key) = changed {
            return Wish::Wake(key);
        }
        let on_battery =
            self.settings.power.as_ref().and_then(|key| m.num(key)).is_some_and(|v| v <= 0.0);
        let limit =
            if on_battery { self.settings.timeout_battery } else { self.settings.timeout_ac };
        if self.on && !limit.is_zero() && self.last_activity.elapsed() >= limit {
            return Wish::Sleep;
        }
        Wish::Nothing
    }

    /// Leaves the panel dark.
    pub fn close(&mut self, out: &mut dyn Output) {
        if let Some(light) = &mut self.backlight {
            light.set_level(0);
        }
        self.cut_power(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(max: i64, off_level: i64) -> Backlight {
        Backlight { dir: PathBuf::new(), max, off_level, brightness: 40, failed: false }
    }

    #[test]
    fn levels() {
        assert_eq!(light(255, 0).level(FULL), 102);
        assert_eq!(light(255, 0).level(0), 0);
        assert_eq!(light(1, 0).level(FULL), 1);
        assert_eq!(light(255, 1).level(0), 1);
    }

    #[test]
    fn finds_the_backlight() {
        let root = std::env::temp_dir().join(format!("mini-display-lights-{}", std::process::id()));
        for (name, max) in [("a", "200"), ("b", "10")] {
            std::fs::create_dir_all(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("max_brightness"), max).unwrap();
        }
        let find = |name, external| {
            let mut c = Config::silent();
            c.parse(
                "a",
                &format!("[screen]\nbacklight = {name}\nbrightness = 50\noff_level = 99\n"),
            );
            let light = Backlight::find(&c, external, root.to_str().unwrap())?;
            Some((light.max, light.level(FULL), light.off_level))
        };
        let found = [("auto", false), ("b", false), ("b", true), ("auto", true), ("none", false)]
            .map(|(name, external)| find(name, external));
        let gone = find("c", false);
        std::fs::remove_dir_all(&root).unwrap();
        // The level while it is off is never above what the light can take.
        let (a, b) = (Some((200, 100, 99)), Some((10, 10, 10)));
        assert_eq!(found, [a, b, b, None, None]);
        assert_eq!(gone, None);
    }

    #[test]
    fn wishes() {
        let mut c = Config::default();
        c.set("screen", "backlight", "none");
        c.set("screen", "timeout_battery", "1");
        c.set("screen", "power", "charger.online");
        c.set("screen", "wake_on", "charger.online, note");
        let mut s = Screen::new(&c, false, true);
        let m = Metrics::default();
        assert_eq!(s.wish(&m), Wish::Nothing);
        m.number("charger.online", 0.0, 0, "");
        assert_eq!(s.wish(&m), Wish::Wake("charger.online".into()));
        for (note, wish) in [
            ("hello", Wish::Wake("note".into())),
            ("hello", Wish::Nothing),
            ("", Wish::Nothing),
            ("hello", Wish::Wake("note".into())),
        ] {
            m.text("note", note);
            assert_eq!(s.wish(&m), wish);
        }
        s.on = true;
        assert_eq!(s.wish(&m), Wish::Nothing);
        s.last_activity = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        assert_eq!(s.wish(&m), Wish::Sleep);
        m.clear("charger.online");
        assert_eq!(s.wish(&m), Wish::Nothing);
        // Other settings turn nothing on by themselves.
        c.set("screen", "wake_on", "note, other");
        m.text("other", "x");
        s.change(&c, false, true, &m);
        assert_eq!(s.wish(&m), Wish::Nothing);
        m.text("other", "y");
        assert_eq!(s.wish(&m), Wish::Wake("other".into()));
        // The same value that comes later is no news either, but another one is.
        for (later, wish) in [("y", Wish::Nothing), ("z", Wish::Wake("other".into()))] {
            let m = Metrics::default();
            m.text("note", "hello");
            s.change(&c, false, true, &m);
            assert_eq!(s.wish(&m), Wish::Nothing);
            m.text("other", later);
            assert_eq!(s.wish(&m), wish);
        }
        // Nothing could wake it again.
        assert_eq!(
            Screen::new(&Config::default(), true, false).settings.timeout_ac,
            Duration::ZERO
        );
    }
}
