use lexopt::prelude::*;
use mini_display::app::{App, COLLECT_TIME, Scene, Signals};
use mini_display::collect::{self, Collectors, Supply, Wanted, demo};
use mini_display::config::{Config, Mistake};
use mini_display::control;
use mini_display::display::Format;
use mini_display::files::Dirs;
use mini_display::input;
use mini_display::live;
use mini_display::look::{self, Look};
use mini_display::metrics::{Metric, Metrics};
use mini_display::settings;
use mini_display::ui::template::Units;
use mini_display::ui::text;
use mini_display::ui::{self, Setup};
use mini_display::{DATA_DIR, display, error, info, warning, words};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

const USER_CONFIG: &str = "/etc/mini-display/config.ini";
/// The name of the draft in messages.
const DRAFT: &str = "draft";
/// EX_CONFIG; the service does not retry after this.
const EXIT_NO_DISPLAY: u8 = 78;
/// How long a display may take to appear during boot.
const PROBE_SECONDS: u32 = 30;

fn usage() -> String {
    format!(
        "Usage: mini-display [options]

  -c, --config FILE      settings of this machine (default: {USER_CONFIG})
  -b, --board NAME       board profile to use (default: detect; \"none\" for none)
      --data DIR         defaults, profiles, fonts, icons, languages
                         and themes (default: {DATA_DIR})
      --check            check the configuration and exit
      --settings         print the settings in effect as JSON and exit
      --draft NAME       with --check, --settings, --render or --screenshot: read
                         the file NAME of conf.d from stdin, as if it had been saved
      --metrics          collect for a few seconds, print all metrics and exit
      --json             with --metrics or --check: print what is found as JSON
      --icons            print the names of all icons and exit
      --texts            print all texts and their translations as a file for a
                         language, and exit
      --screenshot DIR   write every page to DIR as a PNG and exit
      --render PAGE      write one page to stdout and exit
      --format FORMAT    with --render: png (default) or ppm
      --size WxH         size of these pictures (default: as configured, or 320x240)
      --demo[=POWER]     show sample values instead of real ones, of a machine on
                         battery. POWER is plugged, charging, low, or none for
                         a machine without a battery
      --live[=FILE]      with --render or --screenshot: show the values that the
                         service shows now, from FILE, which can be its socket
                         control.live. Without FILE, from the credential \"live\"
                         of systemd; if there is none, --demo as well shows
                         sample values
      --send COMMAND     send a command to the daemon that runs, and exit
  -V, --version
  -h, --help
"
    )
}

#[derive(Default)]
struct Options {
    config: Option<PathBuf>,
    board: Option<String>,
    data: Option<PathBuf>,
    check: bool,
    settings: bool,
    draft: Option<String>,
    metrics: bool,
    json: bool,
    icons: bool,
    texts: bool,
    screenshot: Option<PathBuf>,
    render: Option<String>,
    format: Option<Format>,
    size: Option<(u16, u16)>,
    /// What the machine of the sample values runs on.
    demo: Option<Supply>,
    /// Where the values of the service are, if not in the credential.
    live: Option<Option<PathBuf>>,
    send: Option<String>,
    /// To print instead of doing anything.
    text: Option<String>,
}

impl Options {
    /// Whether to make pictures of the pages instead of showing them.
    fn draws_files(&self) -> bool {
        self.screenshot.is_some() || self.render.is_some()
    }
}

fn parse_format(text: &str) -> Result<Format, String> {
    match text {
        "png" => Ok(Format::Png),
        "ppm" => Ok(Format::Ppm),
        _ => Err("expected png or ppm".to_owned()),
    }
}

/// What the machine of the sample values runs on.
fn parse_demo(text: &str) -> Result<Supply, String> {
    let found = Supply::NAMES.iter().find(|(name, _)| *name == text).map(|(_, supply)| *supply);
    found.ok_or_else(|| format!("expected {} or nothing", Supply::NAMES.map(|(n, _)| n).join(", ")))
}

/// The name that a file in conf.d can have.
fn parse_drop_in(text: &str) -> Result<String, String> {
    let is_name = is_drop_in(text) && !text.contains('/');
    is_name.then(|| text.to_owned()).ok_or_else(|| "expected a name such as my.ini".to_owned())
}

fn parse_size(text: &str) -> Result<(u16, u16), String> {
    let sides = text.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
    sides.ok_or_else(|| "expected WIDTHxHEIGHT".to_owned())
}

fn parse_options() -> Result<Options, lexopt::Error> {
    let mut options = Options::default();
    let mut args = lexopt::Parser::from_env();
    while let Some(arg) = args.next()? {
        match arg {
            Short('c') | Long("config") => options.config = Some(args.value()?.into()),
            Short('b') | Long("board") => options.board = Some(args.value()?.string()?),
            Long("data") => options.data = Some(args.value()?.into()),
            Long("check") => options.check = true,
            Long("settings") => options.settings = true,
            Long("draft") => options.draft = Some(args.value()?.parse_with(parse_drop_in)?),
            Long("metrics") => options.metrics = true,
            Long("json") => options.json = true,
            Long("icons") => options.icons = true,
            Long("texts") => options.texts = true,
            Long("screenshot") => options.screenshot = Some(args.value()?.into()),
            Long("render") => options.render = Some(args.value()?.string()?),
            Long("format") => options.format = Some(args.value()?.parse_with(parse_format)?),
            Long("live") => options.live = Some(args.optional_value().map(PathBuf::from)),
            Long("send") => options.send = Some(args.value()?.string()?),
            Long("size") => options.size = Some(args.value()?.parse_with(parse_size)?),
            Long("demo") => {
                options.demo = Some(match args.optional_value() {
                    None => Supply::default(),
                    Some(state) => state.parse_with(parse_demo)?,
                });
            }
            Short('V') | Long("version") => {
                options.text =
                    Some(concat!("mini-display ", env!("CARGO_PKG_VERSION"), "\n").into());
                break;
            }
            Short('h') | Long("help") => {
                options.text = Some(usage());
                break;
            }
            other => return Err(other.unexpected()),
        }
    }
    if options.text.is_none() {
        let modes = [
            (options.check, "--check"),
            (options.settings, "--settings"),
            (options.metrics, "--metrics"),
            (options.icons, "--icons"),
            (options.texts, "--texts"),
            (options.screenshot.is_some(), "--screenshot"),
            (options.render.is_some(), "--render"),
            (options.send.is_some(), "--send"),
        ];
        let mut modes = modes.into_iter().filter(|(is_set, _)| *is_set).map(|(_, name)| name);
        let (one, other) = (modes.next(), modes.next());
        if let (Some(one), Some(other)) = (one, other) {
            return Err(format!("{one} does not work with {other}").into());
        }
        if let Some(one) = one.filter(|_| options.demo.is_some() && !options.draws_files()) {
            return Err(format!("--demo does not work with {one}").into());
        }
        for (is_set, option, has_other, other) in [
            (options.json, "--json", options.metrics || options.check, "--metrics or --check"),
            (options.format.is_some(), "--format", options.render.is_some(), "--render"),
            (options.size.is_some(), "--size", options.draws_files(), "--render or --screenshot"),
            (options.live.is_some(), "--live", options.draws_files(), "--render or --screenshot"),
            (
                options.draft.is_some(),
                "--draft",
                options.check || options.settings || options.draws_files(),
                "--check, --settings, --render or --screenshot",
            ),
        ] {
            if is_set && !has_other {
                return Err(format!("{option} needs {other}").into());
            }
        }
    }
    Ok(options)
}

/// Profiles are named after device tree compatible strings; the first one that
/// matches is the most specific.
fn find_board(data: &Path) -> Option<PathBuf> {
    let names = fs::read_to_string("/proc/device-tree/compatible").ok()?;
    let names = names.split('\0').filter(|n| !n.is_empty() && !n.contains('/'));
    names.map(|n| board(data, n)).find(|path| path.is_file())
}

fn board(data: &Path, name: &str) -> PathBuf {
    data.join("boards").join(format!("{name}.ini"))
}

fn load(config: &mut Config, path: &Path) -> io::Result<()> {
    // Such as a directory in conf.d whose name ends in .ini.
    if path.is_dir() {
        return Ok(());
    }
    let explain = |e| io::Error::other(format!("cannot read {}: {e}", path.display()));
    config.load(path).map_err(explain)
}

fn is_drop_in(name: &str) -> bool {
    !name.starts_with('.') && name.len() > 4 && name.ends_with(".ini")
}

/// Whether a file in conf.d may only change how the screen looks. Its name says so,
/// because whoever writes the file does not have to be trusted with more.
fn is_limited(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name.to_string_lossy().ends_with(".limited.ini"))
}

/// Files that other packages drop into conf.d, next to the user's file.
fn drop_ins(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let paths: Vec<_> = entries.map(|e| e.map(|e| e.path())).collect::<io::Result<_>>()?;
    let is_ini =
        |path: &PathBuf| is_drop_in(&path.file_name().unwrap_or_default().to_string_lossy());
    Ok(paths.into_iter().filter(is_ini).collect())
}

fn user_config(options: &Options) -> &Path {
    options.config.as_deref().unwrap_or(Path::new(USER_CONFIG))
}

fn load_all(options: &Options, data: &Path, dirs: &Dirs) -> io::Result<Config> {
    // What `check` finds is printed at its end.
    let mut config = if options.check { Config::silent() } else { Config::default() };
    let mut defaults = config.apart();
    load(&mut defaults, &data.join("default.ini"))?;
    match options.board.as_deref() {
        Some("none") => {}
        Some(name) => load(&mut config, &board(data, name))?,
        None => {
            if let Some(path) = find_board(data) {
                if !options.check {
                    info!("board profile: {}", path.display());
                }
                load(&mut config, &path)?;
            }
        }
    }
    let own = user_config(options);
    let dir = own.with_file_name("conf.d");
    // Without them there is still something to show, but nobody should take it for all.
    let mut paths = drop_ins(&dir).unwrap_or_else(|e| {
        config.wrong_place(format_args!("cannot read {}: {e}", dir.display()));
        Vec::new()
    });
    let draft = options.draft.as_ref().map(|name| dir.join(name));
    paths.extend(draft.clone().filter(|draft| !paths.contains(draft)));
    paths.sort();
    for path in paths {
        // Read apart, so that nothing of it counts before it is limited.
        let mut limited = is_limited(&path).then(|| config.apart());
        let file = limited.as_mut().unwrap_or(&mut config);
        if draft.as_ref() == Some(&path) {
            let mut bytes = Vec::new();
            io::stdin().lock().read_to_end(&mut bytes)?;
            file.parse(DRAFT, &String::from_utf8_lossy(&bytes));
        } else {
            load(file, &path)?;
        }
        if let Some(mut file) = limited {
            look::limit(&mut file);
            config.add_above(file);
        }
    }
    if options.config.is_some() || own.try_exists().unwrap_or(true) {
        load(&mut config, own)?;
    }
    look::add_theme(&mut config, defaults, dirs);
    if let Some((w, h)) = options.size.filter(|_| options.draws_files()) {
        config.set("display", "width", &w.to_string());
        config.set("display", "height", &h.to_string());
        config.set("display", "rotation", "0");
        config.set("display", "safe_area", "0 0 0 0");
    }
    config.drop_wrong();
    ui::drop_wrong(&mut config);
    input::drop_wrong(&mut config);
    Ok(config)
}

fn print_metrics(config: &Config, json: bool) -> io::Result<()> {
    let units = Units::new(config);
    let metrics = Arc::new(Metrics::default());
    let _collectors = Collectors::start(config, &metrics, Wanted::All);
    sleep(COLLECT_TIME);
    let mut out = io::stdout().lock();
    if json {
        let all: Map<_, _> = metrics.list().into_iter().map(|(k, m)| (k, as_json(m))).collect();
        return writeln!(out, "{:#}", Value::Object(all));
    }
    for (key, m) in metrics.list() {
        let (value, unit) = units.plain(&m);
        let space = if unit.is_empty() { "" } else { " " };
        writeln!(out, "{key:<22} {value}{space}{unit}")?;
    }
    Ok(())
}

/// Other programs get what was measured, and not what suits the screen.
fn as_json(metric: Metric) -> Value {
    let mut all = json!({ "value": metric.value });
    if !metric.unit.is_empty() {
        all["unit"] = metric.unit.into();
    }
    if let Some(number) = metric.num {
        all["number"] = number.into();
    }
    all
}

fn print_icons(look: &Look) -> io::Result<()> {
    let mut out = io::stdout().lock();
    look.icons.names().iter().try_for_each(|name| writeln!(out, "{name}"))
}

/// Prints what a file in `lang` holds, with nothing after the "=" of texts that
/// have no translation.
fn print_texts(config: &Config, look: &Look) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "[text]")?;
    let mut seen = HashSet::new();
    let own = words::own().map(str::to_owned);
    for text in ui::texts(config).into_iter().chain(own).filter(|t| seen.insert(t.clone())) {
        if text.contains('=') || text.starts_with(['[', '#', ';']) {
            warning!("\"{text}\" cannot have a translation because of its \"=\" or its start");
            continue;
        }
        writeln!(out, "{text} = {}", look.words.translation(&text).unwrap_or_default())?;
    }
    Ok(())
}

/// Waits for a display to appear, or gives the reason to exit without one.
fn open_display(
    config: &Config,
    signals: Option<&Signals>,
) -> io::Result<Result<display::Display, ExitCode>> {
    let driver = if signals.is_none() { Some("headless") } else { None };
    let mut reason = None;
    for i in 0..=PROBE_SECONDS {
        let why = match display::open(config, driver)? {
            Ok(display) => return Ok(Ok(display)),
            Err(why) => why,
        };
        if i == 0 || why != reason {
            let why = why.as_ref().map(|why| format!(": {why}")).unwrap_or_default();
            info!("waiting for a display{why}");
        }
        reason = why;
        let second = Duration::from_secs(1);
        if i < PROBE_SECONDS && signals.is_some_and(|s| s.wait_to_quit(second)) {
            return Ok(Err(ExitCode::SUCCESS));
        }
    }
    let absent = "no small display found; name one in the [display] section of";
    error!("{}", reason.unwrap_or_else(|| format!("{absent} {USER_CONFIG}")));
    Ok(Err(ExitCode::from(EXIT_NO_DISPLAY)))
}

/// The settings of the user, and what pages are made of besides values.
fn load_look(options: &Options, data: &Path, dirs: &Dirs) -> io::Result<(Config, Look)> {
    let mut config = load_all(options, data, dirs)?;
    let look = Look::load(&mut config, dirs)?;
    Ok((config, look))
}

fn show(options: &Options, data: &Path, dirs: &Dirs) -> io::Result<ExitCode> {
    let signals = (!options.draws_files()).then(Signals::new).transpose()?;
    let (config, look) = load_look(options, data, dirs)?;
    let setup = Setup::parse(&config, &look);
    let display = match open_display(&config, signals.as_ref())? {
        Ok(display) => display,
        Err(code) => return Ok(code),
    };
    let mut scene = Scene::new(config, look, setup, &display)?;
    let metrics = Arc::new(Metrics::default());

    let mut collectors = None;
    let told = match &options.live {
        Some(Some(path)) => Some(live::fetch(path)?),
        Some(None) => live::credential()?,
        None => None,
    };
    if let Some(text) = &told {
        scene.ui.set_charts(&live::read(text, &metrics)?);
    } else if let Some(supply) = options.demo {
        for step in 0..=60 {
            demo(&metrics, step, supply);
            if step > 0 {
                scene.ui.sample(&metrics, true); // some history
            }
        }
    } else if options.live.is_some() {
        return Err(io::Error::other("there is no credential named live"));
    } else {
        collectors = Some(scene.collect(&metrics));
        if signals.is_none() {
            sleep(COLLECT_TIME);
            scene.ui.sample(&metrics, false);
        }
    }
    let app = App { scene, display, metrics, collectors };
    match (&options.render, &options.screenshot, &signals) {
        (Some(page), _, _) => app.render(page, options.format.unwrap_or(Format::Png))?,
        (None, Some(dir), _) => app.screenshots(dir)?,
        (None, None, Some(signals)) => app.run(signals, &|display| {
            let (config, look) = load_look(options, data, dirs)?;
            let setup = Setup::parse(&config, &look);
            Scene::new(config, look, setup, display)
        })?,
        (None, None, None) => {}
    }
    Ok(ExitCode::SUCCESS)
}

/// Tells what is wrong in the settings, or in the draft alone: whoever wrote that
/// cannot do anything about the other files.
fn check(options: &Options, (config, look): &(Config, Look)) -> io::Result<ExitCode> {
    // A bad item is left out, the rest works.
    let setup = Setup::parse(config, look);
    config.validate();
    collect::check(config);
    display::check(config);
    input::check(config, &setup.page_names());
    let all = config.mistakes();
    let is_asked = |mistake: &&Mistake| {
        options.draft.is_none() || mistake.place.as_ref().is_some_and(|p| &*p.file == DRAFT)
    };
    let found: Vec<_> = all.iter().filter(is_asked).collect();
    let mut out = io::stdout().lock();
    if options.json {
        let mistakes: Vec<_> = found.iter().map(|mistake| mistake_as_json(mistake)).collect();
        writeln!(out, "{:#}", json!({ "mistakes": mistakes }))?;
    } else {
        found.iter().for_each(|mistake| warning!("{mistake}"));
        writeln!(out, "{} problem(s) found", found.len())?;
    }
    Ok(ExitCode::from(u8::from(!found.is_empty())))
}

/// Without what the mistake does not have.
fn mistake_as_json(mistake: &Mistake) -> Value {
    let mut all = json!({ "message": mistake.wrong });
    if let Some(place) = &mistake.place {
        all["file"] = (*place.file).into();
        all["line"] = place.line.into();
    }
    for (name, text) in
        [("section", &mistake.section), ("key", &mistake.key), ("value", &mistake.value)]
    {
        if let Some(text) = text {
            all[name] = text.as_str().into();
        }
    }
    all
}

fn run(options: &Options) -> io::Result<ExitCode> {
    let data = options.data.as_deref().unwrap_or(Path::new(DATA_DIR));
    // Files of the user come before those that are installed.
    let user = user_config(options).parent().unwrap_or(Path::new("")).to_owned();
    let dirs = Dirs::new([user, data.to_owned()]);
    if let Some(commands) = &options.send {
        control::send(&load_all(options, data, &dirs)?, commands)?;
    } else if options.metrics {
        print_metrics(&load_all(options, data, &dirs)?, options.json)?;
    } else if options.settings {
        let mut config = load_all(options, data, &dirs)?;
        // Leaves the names of fonts that can be used. Without any, the rest still counts.
        let _ = text::main_fonts(&mut config, &dirs);
        writeln!(io::stdout(), "{:#}", settings::in_effect(&config))?;
    } else if options.icons {
        print_icons(&load_look(options, data, &dirs)?.1)?;
    } else if options.texts {
        let (config, look) = load_look(options, data, &dirs)?;
        print_texts(&config, &look)?;
    } else if options.check {
        return check(options, &load_look(options, data, &dirs)?);
    } else {
        return show(options, data, &dirs);
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    let options = match parse_options() {
        Ok(options) => options,
        Err(e) => {
            error!("{e}");
            eprint!("{}", usage());
            return ExitCode::from(2);
        }
    };
    if let Some(text) = &options.text {
        // Whoever closed stdout does not want to read it.
        let _ = io::stdout().write_all(text.as_bytes());
        return ExitCode::SUCCESS;
    }
    run(&options).unwrap_or_else(|e| {
        error!("{e}");
        ExitCode::FAILURE
    })
}
