//! Ties the parts together: the main loop, and screenshots.
use crate::collect::{Collectors, Wanted};
use crate::config::Config;
use crate::control::{Command as Order, Socket, Values};
use crate::display::{Display, Format};
use crate::input::{Action, Event, Input};
use crate::live;
use crate::look::Look;
use crate::metrics::Metrics;
use crate::process;
use crate::screen::{self, Screen, Wish};
use crate::ui::{Setup, Ui};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::pipe::{PipeFlags, pipe_with};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::low_level::pipe;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How often values are shown, and how often charts are kept up while dark.
const TICK: Duration = Duration::from_millis(500);
const DARK_TICK: Duration = Duration::from_secs(1);
/// Between two pictures of an animation.
const FRAME: Duration = Duration::from_millis(30);
const AUTO_PAGE_SECONDS: i64 = 10;
/// The longest that values can take to come in after a start.
pub const COLLECT_TIME: Duration = Duration::from_secs(5);
/// How long the command of a key can take.
const COMMAND_TIME: Duration = Duration::from_secs(60);

/// Signals, as something to wait for.
pub struct Signals {
    quit: File,
    reload: File,
}

impl Signals {
    pub fn new() -> io::Result<Signals> {
        // Not sockets: containers may refuse those to 32-bit programs.
        let (quit, on_quit) = pipe_with(PipeFlags::CLOEXEC)?;
        let (reload, on_reload) = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK)?;
        pipe::register(SIGINT, on_quit.try_clone()?)?;
        pipe::register(SIGTERM, on_quit)?;
        pipe::register(SIGHUP, on_reload)?;
        Ok(Signals { quit: quit.into(), reload: reload.into() })
    }

    /// Waits; true when the program is to stop.
    pub fn wait_to_quit(&self, time: Duration) -> bool {
        wait(&mut [PollFd::new(&self.quit, PollFlags::IN)], time);
        wait(&mut [PollFd::new(&self.quit, PollFlags::IN)], Duration::ZERO)
    }
}

/// Waits until something is ready, a signal came or the time is up.
fn wait(fds: &mut [PollFd<'_>], time: Duration) -> bool {
    let time = Timespec { tv_sec: time.as_secs() as _, tv_nsec: time.subsec_nanos() as _ };
    poll(fds, Some(&time)).is_ok_and(|n| n > 0)
}

/// Forgets the signals that came so far, however many there were.
fn drain(mut signals: &File) {
    let _ = signals.read(&mut [0; 64]);
}

/// All that depends on the settings, and is made anew when they are read again.
pub struct Scene {
    config: Config,
    pub ui: Ui,
    /// The metrics that it needs.
    wanted: BTreeSet<String>,
}

impl Scene {
    pub fn new(config: Config, look: Look, setup: Setup, display: &Display) -> io::Result<Scene> {
        let mut wanted = setup.metrics();
        wanted.extend(screen::metrics(&config).map(str::to_owned));
        let ui = Ui::new(setup, &config, look, display.output.size(), display.safe_area)?;
        Ok(Scene { config, ui, wanted })
    }

    pub fn collect(&self, metrics: &Arc<Metrics>) -> Collectors {
        Collectors::start(&self.config, metrics, Wanted::These(self.wanted.clone()))
    }
}

/// Reads the settings and makes a scene of them.
pub type Load<'a> = &'a dyn Fn(&Display) -> io::Result<Scene>;

pub struct App {
    pub scene: Scene,
    pub display: Display,
    pub metrics: Arc<Metrics>,
    /// None while sample values are shown.
    pub collectors: Option<Collectors>,
}

impl App {
    /// Writes every page to `dir` and prints the names of the files.
    pub fn screenshots(mut self, dir: &Path) -> io::Result<()> {
        let explain =
            |path: &Path, e| io::Error::other(format!("cannot write {}: {e}", path.display()));
        fs::create_dir_all(dir).map_err(|e| explain(dir, e))?;
        self.refresh();
        for i in 1..=self.scene.ui.page_count() {
            let path = dir.join(format!("{i}-{}.png", self.scene.ui.page_name()));
            fs::write(&path, self.draw(Format::Png)?).map_err(|e| explain(&path, e))?;
            writeln!(io::stdout(), "{}", path.display())?;
            self.scene.ui.turn_page(1, &self.metrics, false);
        }
        Ok(())
    }

    /// Writes one page to stdout.
    pub fn render(mut self, page: &str, format: Format) -> io::Result<()> {
        self.refresh();
        let ui = &mut self.scene.ui;
        let Some(step) = ui.steps_to(page) else {
            let names = ui.page_names();
            return Err(io::Error::other(if names.contains(&page) {
                format!("the page {page} has nothing to show")
            } else {
                format!("there is no page {page}, only {}", names.join(", "))
            }));
        };
        let parts = ui.parts(page);
        if parts > 1 {
            warning!("page {page}: this is the first of {parts} parts");
        }
        ui.turn_page(step, &self.metrics, false);
        let picture = self.draw(format)?;
        let mut out = io::stdout().lock();
        out.write_all(&picture)?;
        out.flush()
    }

    fn refresh(&mut self) {
        self.scene.ui.refresh(&self.metrics);
        for problem in self.scene.ui.problems() {
            warning!("{problem}");
        }
    }

    fn draw(&mut self, format: Format) -> io::Result<Vec<u8>> {
        self.scene.ui.draw(&mut *self.display.output)?;
        self.display.output.picture(format).ok_or(io::ErrorKind::Unsupported.into())
    }

    /// Displays without a light to turn off get a black picture.
    fn covers(&self, screen: &Screen) -> bool {
        !screen.has_backlight() && !self.display.output.has_power()
    }

    /// Shows the pages until a signal ends that. Another one lets it `load` the
    /// settings again.
    pub fn run(self, signals: &Signals, load: Load) -> io::Result<()> {
        let config = &self.scene.config;
        let input = Input::new(config, &self.scene.ui.page_names());
        let screen = Screen::new(config, self.display.external, input.can_wake());
        let (w, h) = self.display.output.size();
        let socket = Socket::new(config);
        let mut running = Running {
            covers: self.covers(&screen),
            page_time: page_time(config, &input),
            app: self,
            load,
            next: None,
            queued: None,
            socket,
            values: Values::default(),
            input,
            screen,
            visible: false,
            turned_at: Instant::now(),
            failed: false,
            command: Arc::default(),
        };
        running.wake("start");
        // How many pages have something to show is not known before the first values.
        info!("running: {w}x{h}");
        running.main_loop(signals)?;
        info!("stopping");
        running.close();
        Ok(())
    }
}

/// Until the next page comes by itself; zero = never.
fn page_time(config: &Config, input: &Input) -> Duration {
    let default = if input.turns_pages() { 0 } else { AUTO_PAGE_SECONDS };
    Duration::from_secs(config.int("ui", "page_seconds", default) as u64)
}

/// What is shown as soon as there are values for it.
struct Next {
    scene: Scene,
    metrics: Arc<Metrics>,
    /// Whether the collectors are those that it needs.
    collected: bool,
    /// The end of the wait for the collectors before them, or for values.
    at: Instant,
}

struct Running<'a> {
    app: App,
    load: Load<'a>,
    next: Option<Next>,
    /// Settings that were read while others still waited for their values.
    queued: Option<Scene>,
    socket: Socket,
    /// What other programs set, which other settings do not change.
    values: Values,
    input: Input,
    screen: Screen,
    covers: bool,
    /// Whether there is light, which goes on for a while after `sleep`.
    visible: bool,
    page_time: Duration,
    turned_at: Instant,
    failed: bool,
    /// Whether the command of a key is running.
    command: Arc<AtomicBool>,
}

impl Running<'_> {
    /// Runs the command of a key, unless the one before still runs.
    fn start(&self, key: u16, command: String) {
        if self.app.collectors.is_none() {
            return info!("the command of a key does not run with sample values");
        }
        // The command can hold secrets, which do not belong in a log.
        if self.command.swap(true, Ordering::AcqRel) {
            return warning!("the command of key {key} was not run: another one still is");
        }
        info!("running the command of key {key}");
        let busy = self.command.clone();
        let body = move || {
            let mut shell = Command::new("/bin/sh");
            let shell = shell.args(["-c", &command]);
            if let Err(why) = process::run(shell, COMMAND_TIME, || false, 0) {
                warning!("the command of key {key} failed: {why}");
            }
            busy.store(false, Ordering::Release);
        };
        if let Err(e) = std::thread::Builder::new().name("command".to_owned()).spawn(body) {
            self.command.store(false, Ordering::Release);
            warning!("cannot start a command: {e}");
        }
    }

    fn draw(&mut self) {
        let result = self.app.scene.ui.draw(&mut *self.app.display.output);
        if let (Err(e), false) = (&result, self.failed) {
            error!("cannot show the picture: {e}");
        }
        self.failed = result.is_err();
    }

    fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        if let Some(collectors) = &self.app.collectors {
            collectors.set_idle(!visible);
        }
        if !visible {
            self.app.scene.ui.stop_slide();
        }
        if self.covers {
            self.app.scene.ui.set_dark(!visible);
        }
    }

    /// Something happened. False when the screen was off, which it no longer is.
    fn wake(&mut self, reason: &str) -> bool {
        self.screen.activity();
        if self.screen.is_on() {
            return true;
        }
        info!("screen on: {reason}");
        self.set_visible(true);
        self.app.scene.ui.refresh(&self.app.metrics);
        // First the picture, so that the light never shows an old one.
        self.draw();
        self.screen.wake(&mut *self.app.display.output);
        false
    }

    /// Reads the settings again. The old pages stay until the new ones have
    /// values.
    fn reload(&mut self) -> Result<(), String> {
        let scene = (self.load)(&self.app.display).map_err(|e| {
            error!("the old settings stay: {e}");
            e.to_string()
        })?;
        if !scene.config.same_section(&self.app.scene.config, "display") {
            warning!("changes in [display] need a restart");
        }
        if self.next.is_some() {
            // Starting over every time could go on without an end.
            self.queued = Some(scene);
        } else {
            self.prepare(scene);
        }
        Ok(())
    }

    fn prepare(&mut self, scene: Scene) {
        let now = Instant::now();
        self.next = Some(match &self.app.collectors {
            Some(old) => {
                old.stop();
                let metrics = Arc::default();
                self.values.restore(&metrics);
                Next { scene, metrics, collected: false, at: now + COLLECT_TIME }
            }
            // Sample values are there already.
            None => Next { scene, metrics: self.app.metrics.clone(), collected: true, at: now },
        });
    }

    /// Goes on with what `reload` began, without ever waiting here.
    fn go_on(&mut self) {
        let Some(next) = &mut self.next else { return };
        let late = Instant::now() >= next.at;
        if next.collected {
            if let Some(next) = self.next.take_if(|_| late) {
                self.change(next);
                if let Some(scene) = self.queued.take() {
                    self.prepare(scene);
                }
            }
            return;
        }
        // Both at a time would run every command twice.
        let is_over = self.app.collectors.as_ref().is_none_or(Collectors::is_over);
        if !is_over && !late {
            return;
        }
        if let Some(old) = self.app.collectors.take() {
            if !is_over {
                warning!("something that collects values hangs, and is left behind");
                old.abandon();
            }
        }
        self.app.collectors = Some(next.scene.collect(&next.metrics));
        // Rates need two readings.
        let interval = next.scene.config.int("system", "interval", 2) as u64;
        let two = Duration::from_secs(interval) + TICK;
        next.at = Instant::now() + two.min(COLLECT_TIME);
        next.collected = true;
    }

    /// Turns so many pages, back if negative.
    fn turn(&mut self, step: i32) {
        // The page that is shown stays for its whole time again.
        self.turned_at = Instant::now();
        if step != 0 {
            self.app.scene.ui.turn_page(step, &self.app.metrics, true);
        }
    }

    /// Where values are shown from, now and soon.
    fn stores(&self) -> impl Iterator<Item = &Metrics> {
        let next = self.next.as_ref().map(|next| &*next.metrics);
        [&*self.app.metrics].into_iter().chain(next)
    }

    /// Does what another program asks for.
    fn obey(&mut self, line: &str) -> Result<(), String> {
        match Order::parse(line, &self.app.scene.ui.page_names())? {
            Order::Set(key, value) => {
                self.values.set(&key, &value)?;
                self.stores().for_each(|m| m.text(&key, &value));
            }
            Order::Clear(key) => {
                self.values.clear(&key)?;
                self.stores().for_each(|m| m.clear(&key));
            }
            Order::Wake => _ = self.wake("command"),
            Order::Reload => self.reload()?,
            // As with a button, the first one only turns the screen on.
            Order::Act(Action::Turn(pages)) => {
                if self.wake("command") {
                    self.app.scene.ui.refresh(&self.app.metrics);
                    self.turn(pages);
                }
            }
            Order::Act(Action::Page(name)) => {
                self.wake("command");
                // What was set just now can have given it something to show.
                self.app.scene.ui.refresh(&self.app.metrics);
                let step = self.app.scene.ui.steps_to(&name);
                self.turn(step.ok_or(format!("the page {name} has nothing to show"))?);
            }
            Order::Act(Action::Off) if self.screen.is_on() => self.screen.sleep(),
            Order::Act(_) => {}
        }
        Ok(())
    }

    /// Shows what `reload` prepared.
    fn change(&mut self, next: Next) {
        let Next { mut scene, metrics, .. } = next;
        self.app.metrics = metrics;
        let old = std::mem::replace(&mut self.app.scene, {
            scene.ui.set_dark(self.covers && !self.visible);
            scene
        });
        self.app.scene.ui.go_on_from(old.ui, &self.app.metrics);
        self.socket.change(&self.app.scene.config);
        let config = &self.app.scene.config;
        self.input.change(config, &self.app.scene.ui.page_names());
        self.page_time = page_time(config, &self.input);
        let (external, can_wake) = (self.app.display.external, self.input.can_wake());
        let released = self.screen.change(config, external, can_wake, &self.app.metrics);
        self.covers = self.app.covers(&self.screen);
        self.app.scene.ui.set_dark(self.covers && !self.visible);
        self.set_visible(self.visible);
        info!("settings read again: {} page(s)", self.app.scene.ui.page_count());
        if can_wake {
            self.draw();
        } else {
            // Nothing else could turn it on.
            self.wake("other settings");
        }
        if let Some(light) = released {
            light.release();
        }
    }

    fn main_loop(&mut self, signals: &Signals) -> io::Result<()> {
        let mut tick_at = Instant::now() + TICK;
        loop {
            let moving = self.visible && self.app.scene.ui.is_moving();
            let animated = moving || self.screen.is_fading();
            let mut time = tick_at.saturating_duration_since(Instant::now());
            time = time.min(self.input.hold_time().unwrap_or(time));
            if let Some(next) = &self.next {
                let left = next.at.saturating_duration_since(Instant::now());
                time = time.min(if next.collected { left } else { left.min(FRAME) });
            }
            time = if animated { time.min(FRAME) } else { time };

            let mut fds = self.input.poll_fds();
            let inputs = fds.len();
            fds.extend(self.socket.poll_fds());
            fds.push(PollFd::new(&signals.reload, PollFlags::IN));
            fds.push(PollFd::new(&signals.quit, PollFlags::IN));
            wait(&mut fds, time);
            let ready: Vec<_> = fds.iter().map(|f| !f.revents().is_empty()).collect();
            drop(fds);
            let [others @ .., reload, quit] = &ready[..] else { return Ok(()) };
            if *quit {
                return Ok(());
            }
            let (inputs, programs) = others.split_at(inputs);
            // The socket lends itself to what it runs.
            let mut socket = std::mem::take(&mut self.socket);
            if socket.handle(programs, |line| self.obey(line)) {
                socket.tell(&live::write(&self.app.metrics, &self.app.scene.ui.charts()));
            }
            self.socket = socket;
            let step = self.react(inputs);
            if *reload {
                drain(&signals.reload);
                let _ = self.reload();
            }
            self.go_on();

            if !self.screen.is_on() {
                self.turned_at = Instant::now();
            }
            let turn_now = !self.page_time.is_zero() && self.turned_at.elapsed() >= self.page_time;
            let step = step.or(turn_now.then_some(1));
            if let Some(step) = step {
                self.turn(step);
            }

            if Instant::now() >= tick_at {
                self.app.scene.ui.sample(&self.app.metrics, false);
                if self.visible && step.is_none() {
                    self.app.scene.ui.refresh(&self.app.metrics);
                }
                match self.screen.wish(&self.app.metrics) {
                    Wish::Wake(key) => _ = self.wake(&format!("{key} changed")),
                    Wish::Sleep => self.screen.sleep(),
                    Wish::Nothing => {}
                }
                tick_at = Instant::now() + if self.visible { TICK } else { DARK_TICK };
            }
            if self.screen.step(&mut *self.app.display.output) {
                self.set_visible(false);
                self.draw();
            }
            if self.visible {
                self.draw();
            }
        }
    }

    /// Handles buttons. Returns which way to turn the page.
    fn react(&mut self, inputs: &[bool]) -> Option<i32> {
        let mut step = None;
        match self.input.handle(inputs) {
            None => {}
            Some(Event::Wake) => _ = self.wake("wake file"),
            // While the screen is off, this does no more than that.
            Some(Event::Key { held: true, action: Action::Off, .. }) if !self.screen.is_on() => {}
            // Any other key only turns the screen on when it was off.
            Some(Event::Key { code, action, .. }) if self.wake("button") => match action {
                Action::Turn(pages) => step = Some(pages),
                Action::Page(name) => {
                    step = self.app.scene.ui.steps_to(&name);
                    if step.is_none() {
                        info!("the page {name} has nothing to show");
                    }
                }
                Action::Run(command) => self.start(code, command),
                Action::Off => self.screen.sleep(),
                Action::Nothing => {}
            },
            Some(Event::Key { .. }) => {}
        }
        step
    }

    fn close(mut self) {
        self.screen.close(&mut *self.app.display.output);
        self.set_visible(false);
        self.draw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_of_a_page() {
        // Without a button, pages turn by themselves.
        for (value, seconds) in [("auto", 10), ("", 10), ("0", 0), ("7", 7), ("-7", 10)] {
            let mut config = Config::silent();
            config.parse("a", &format!("[ui]\npage_seconds = {value}\n"));
            let time = page_time(&config, &Input::default());
            assert_eq!(time, Duration::from_secs(seconds), "{value}");
        }
    }
}
