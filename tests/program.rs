//! Runs the program as a user would. The Python scripts look at its pictures.
use mini_display::config::Config;
use mini_display::{ui, words};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process};
use std::collections::BTreeSet;
use std::fs::Permissions;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_mini-display");

fn source(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

fn show(out: &Output) -> String {
    String::from_utf8_lossy(&[&out.stdout[..], &out.stderr[..]].concat()).into_owned()
}

fn script(name: &str, args: &[&str]) {
    let out = Command::new("python3")
        .arg("-B")
        .arg(source("tests").join(name))
        .arg(PROGRAM)
        .arg(source("data"))
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(out.status.success(), "{name} {args:?}\n{}", show(&out));
}

fn program(args: &[&str]) -> Output {
    let data = source("data");
    let mut command = Command::new(PROGRAM);
    command.env("LC_ALL", "C");
    command.arg("--data").arg(data).args(["--board", "none"]).args(args).output().unwrap()
}

fn check(config: &Path) -> Output {
    program(&["--check", "--config", config.to_str().unwrap()])
}

/// One test per panel shape, so that they run side by side.
macro_rules! renders {
    ($($name:ident: $($arg:expr),+;)*) => {
        $(#[test] fn $name() { script("test_render.py", &[$($arg),+]); })*
    };
}

renders! {
    render_172x320: "172x320";
    render_320x172: "320x172";
    render_128x64: "128x64";
    render_128x128: "128x128";
    render_160x80: "160x80";
    render_80x160: "80x160";
    render_240x135: "240x135";
    render_240x240: "240x240";
    render_320x240: "320x240";
    render_480x320: "480x320";
    render_800x480: "800x480";
    render_1024x600: "1024x600";
    // Enlarged text needs rows of two lines, and must still fit.
    render_large_text: "172x320", "150";
    // Those whose letters the font of the program has. Words are longer there.
    render_german: "172x320", "100", "de";
    render_german_tiny: "128x64", "100", "de";
    render_spanish: "172x320", "100", "es";
    render_spanish_tiny: "128x64", "100", "es";
    render_french: "172x320", "100", "fr";
    render_french_tiny: "128x64", "100", "fr";
}

#[test]
fn external_power() {
    script("test_plugged.py", &[]);
}

/// The picture in README.md is what docs/pages.py draws with this program.
#[test]
fn picture_of_the_pages() {
    let pages = source("docs/pages.py");
    let out = Command::new("python3").arg("-B").arg(pages).args(["--check", PROGRAM]).output();
    let out = out.unwrap();
    assert!(out.status.success(), "{}", show(&out));
}

/// What the documents say of settings, files, versions and tests is what the sources say.
#[test]
#[cfg_attr(not(feature = "input-evdev"), ignore = "needs a part that was left out")]
fn documents_are_right() {
    script("test_docs.py", &[]);
}

/// Files from conf.d count, pages join by themselves, and the user's file wins.
#[test]
fn drop_ins() {
    script("test_drop_ins.py", &[]);
}

#[test]
fn board_profile() {
    script("test_board.py", &[]);
}

#[test]
fn palette() {
    let palette = Command::new("python3")
        .arg("-B")
        .arg(source("tests/test_palette.py"))
        .arg(source("data/default.ini"))
        .output()
        .unwrap();
    assert!(palette.status.success(), "{}", show(&palette));
}

/// The render tests rely on text that does not fit being reported.
#[test]
fn reports_cut_off() {
    let config = source("tests/too_large.ini");
    let shots = Path::new(env!("CARGO_TARGET_TMPDIR")).join("too_large");
    let (config, shots) = (config.to_str().unwrap(), shots.to_str().unwrap());
    let args = ["--config", config, "--demo", "--size", "172x320", "--screenshot", shots];
    let out = show(&program(&args));
    assert!(out.contains("\"Mbps\" is cut off"), "{out}");
}

/// A running daemon whose pictures, of 160 by 128 pixels, go into a file.
struct Daemon {
    child: Child,
    config: PathBuf,
    pictures: PathBuf,
}

impl Daemon {
    const HEADER: &[u8] = b"P6\n160 128\n255\n";
    const SIZE: usize = Daemon::HEADER.len() + 160 * 128 * 3;

    fn start(name: &str, text: &str, args: &[&str]) -> Daemon {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (config, pictures) = (dir.join("config.ini"), dir.join("pictures"));
        Daemon::write(&config, &pictures, text);
        let mut command = Command::new(PROGRAM);
        command.arg("--data").arg(source("data")).args(["--board", "none"]).args(args);
        let child = command.arg("--config").arg(&config).env("LC_ALL", "C").spawn().unwrap();
        Daemon { child, config, pictures }
    }

    fn write(config: &Path, pictures: &Path, text: &str) {
        let display = format!(
            "[display]\ndriver = command\ncommand = exec cat >'{}'\nwidth = 160\nheight = 128\n",
            pictures.display()
        );
        std::fs::write(config, display + text).unwrap();
    }

    fn signal(&self, signal: Signal) {
        kill_process(Pid::from_child(&self.child), signal).unwrap();
    }

    /// The whole pictures so far.
    fn pictures(&self) -> Vec<Vec<u8>> {
        let bytes = std::fs::read(&self.pictures).unwrap_or_default();
        let all = bytes.chunks_exact(Daemon::SIZE);
        all.map(|p| p.strip_prefix(Daemon::HEADER).unwrap().to_vec()).collect()
    }

    fn wait_for(&mut self, what: impl Fn(&[Vec<u8>]) -> bool) {
        let start = Instant::now();
        while !what(&self.pictures()) {
            assert!(start.elapsed() < Duration::from_secs(20));
            assert!(self.child.try_wait().unwrap().is_none());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(mut self) -> Vec<Vec<u8>> {
        self.signal(Signal::TERM);
        let start = Instant::now();
        while self.child.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(30), "it does not end");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(self.child.wait().unwrap().success());
        assert_eq!(std::fs::read(&self.pictures).unwrap().len() % Daemon::SIZE, 0);
        self.pictures()
    }
}

/// A test that fails leaves no daemon behind.
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The picture goes to another program, black when the daemon ends.
#[test]
fn display_command() {
    let mut daemon = Daemon::start("display_command", "[ui]\npage_seconds = 0\n", &["--demo"]);
    daemon.wait_for(|pictures| !pictures.is_empty());
    let all = daemon.stop();
    assert!(all.len() > 1 && all[0].iter().any(|v| *v > 200));
    assert!(all.last().unwrap().iter().all(|v| *v == 0));
}

/// SIGHUP reads the settings again; those that cannot be read change nothing.
#[test]
fn reloads() {
    let page = "[page.one]\nitem = row | A | {a}\n[metric.a]\nfile = /proc/uptime\n";
    let color = |color: &str| {
        format!("[ui]\npages = one\n[colors]\nbackground = {color}\n[system]\ninterval = 1\n{page}")
    };
    let mut daemon = Daemon::start("reloads", &color("0000FF"), &[]);
    // The corner of the picture is background.
    let shows = |pixel: [u8; 3]| move |all: &[Vec<u8>]| all.last().is_some_and(|p| p[..3] == pixel);
    daemon.wait_for(shows([0, 0, 255]));
    Daemon::write(&daemon.config, &daemon.pictures, &color("FF0000"));
    daemon.signal(Signal::HUP);
    daemon.wait_for(shows([255, 0, 0]));
    std::fs::remove_file(&daemon.config).unwrap();
    daemon.signal(Signal::HUP);
    let before = daemon.pictures().len();
    daemon.wait_for(|all| all.len() > before + 1);
    let all = daemon.stop();
    assert!(all[all.len() - 2].starts_with(&[255, 0, 0]));
}

/// Neither a file that never has an end nor many signals stop the pictures, and
/// the page that was shown comes back once its slow value is there.
#[test]
fn reloads_while_values_are_slow() {
    if has_no_sockets() {
        return eprintln!("not tested: there are no sockets here");
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let pipe = dir.join("slow_pipe");
    let flag = dir.join("slow_flag");
    for file in [&pipe, &flag] {
        let _ = std::fs::remove_file(file);
    }
    assert!(Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let text = format!(
        "[control]\nsocket = {}\n[ui]\npages = other, slow\npage_seconds = 0\nslide_ms = 0\nstatus_right =\n\
         [colors]\nbackground = 000000\n[system]\ninterval = 1\n[page.slow]\n\
         item = text? | {{slow}} | color = FF0000 | size = big\n[page.other]\nitem = row | A | {{time}} {{clock}} {{pipe}}\n\
         [metric.clock]\nfile = /proc/uptime\n[metric.pipe]\nfile = {}\n\
         [metric.slow]\ncommand = [ -e {flag} ] && sleep 7; touch {flag}; echo same\n\
         timeout = 20\n",
        dir.join("slow_control").display(),
        pipe.display(),
        flag = flag.display()
    );
    let red = |all: &[Vec<u8>]| {
        all.last().is_some_and(|p| p.chunks_exact(3).any(|p| p[0] > 200 && p[1] < 50 && p[2] < 50))
    };
    let mut daemon = Daemon::start("reloads_while_values_are_slow", &text, &[]);
    let config = daemon.config.clone();
    let next = || program(&["--send", "next", "--config", config.to_str().unwrap()]);
    // The other page is the first, so it takes a command to get here, once there is a value.
    let start = Instant::now();
    while !red(&daemon.pictures()) {
        assert!(start.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_secs(1));
        next();
        // On a busy computer the picture takes a while. Another command would turn the page away.
        let sent = Instant::now();
        while !red(&daemon.pictures()) && sent.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    daemon.signal(Signal::HUP);
    daemon.wait_for(|all| !red(all));
    daemon.wait_for(red);
    assert!(next().status.success());
    daemon.wait_for(|all| !red(all));
    let (start, before) = (Instant::now(), daemon.pictures().len());
    while start.elapsed() < Duration::from_secs(8) {
        daemon.signal(Signal::HUP);
        std::thread::sleep(Duration::from_millis(400));
    }
    assert!(daemon.pictures().len() > before + 2);
    let start = Instant::now();
    daemon.stop();
    assert!(start.elapsed() < Duration::from_secs(4));
}

/// Containers may refuse sockets to 32-bit programs.
fn has_no_sockets() -> bool {
    let refused = |e: std::io::Error| e.raw_os_error() == Some(Errno::NOSYS.raw_os_error());
    cfg!(target_pointer_width = "32") && UnixStream::pair().is_err_and(refused)
}

/// Another program turns pages and sets values, which stay with other settings.
#[test]
fn takes_commands() {
    if has_no_sockets() {
        return eprintln!("not tested: there are no sockets here");
    }
    let socket = Path::new(env!("CARGO_TARGET_TMPDIR")).join("control");
    let text = |background: &str| {
        format!(
            "[control]\nsocket = {}\n[ui]\npages = one, two, late\npage_seconds = 0\nslide_ms = 0\n\
             status_right =\n[colors]\nbackground = {background}\n[system]\ninterval = 1\n\
             [tint]\nx = on: 00FF00\n[page.late]\nitem = text? | {{late}}\n[page.one]\nitem = text | 1\n\
             [page.two]\nitem = line | color = FF0000\nitem = text | {{x}} | size = big\n",
            socket.display()
        )
    };
    let mut daemon = Daemon::start("takes_commands", &text("0000FF"), &[]);
    let config = daemon.config.clone();
    let send =
        |commands: &str| program(&["--send", commands, "--config", config.to_str().unwrap()]);
    daemon.wait_for(|all| !all.is_empty());
    let has = |wanted: [u8; 3]| {
        move |all: &[Vec<u8>]| all.last().unwrap().chunks_exact(3).any(|p| p == wanted)
    };
    assert!(!has([0, 255, 0])(&daemon.pictures()));
    assert!(send("set x on\npage two").status.success());
    daemon.wait_for(has([0, 255, 0]));
    Daemon::write(&daemon.config, &daemon.pictures, &text("000080"));
    assert!(send("reload").status.success());
    daemon.wait_for(|all| all.last().unwrap()[..3] == [0, 0, 128]);
    assert!(has([0, 255, 0])(&daemon.pictures()));

    // Another program draws what it shows, and measures nothing itself.
    let dir = socket.with_file_name("credentials");
    std::fs::create_dir_all(&dir).unwrap();
    let mut told = String::new();
    let mut live = UnixStream::connect(socket.with_extension("live")).unwrap();
    live.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    live.read_to_string(&mut told).unwrap();
    std::fs::write(dir.join("live"), told).unwrap();
    let render = |credentials: &Path| {
        let mut command = Command::new(PROGRAM);
        command.args(["--live", "--render", "two", "--format", "ppm", "--config"]).arg(&config);
        command.arg("--data").arg(source("data")).env("CREDENTIALS_DIRECTORY", credentials);
        command.output().unwrap()
    };
    let out = render(&dir);
    assert!(out.status.success(), "{}", show(&out));
    assert!(has([0, 255, 0])(&[out.stdout]));
    assert!(show(&render(Path::new("/nowhere"))).contains("no credential named live"));
    // Without systemd, from the socket itself or from a file.
    let from = |path: &Path| {
        let live = format!("--live={}", path.display());
        let config = config.to_str().unwrap();
        program(&[&live, "--demo", "--render", "two", "--format", "ppm", "--config", config])
    };
    for path in [socket.with_extension("live"), dir.join("live")] {
        let out = from(&path);
        assert!(out.status.success(), "{}", show(&out));
        assert!(has([0, 255, 0])(&[out.stdout]), "{}", path.display());
    }
    // Sample values would hide that a file is missing.
    let out = from(Path::new("/nowhere/live"));
    assert!(!out.status.success() && out.stdout.is_empty());
    assert!(show(&out).contains("cannot read /nowhere/live"), "{}", show(&out));

    assert!(send("clear x").status.success());
    daemon.wait_for(|all| !has([0, 255, 0])(all));
    // A page that has something to show since this moment is there at once.
    assert!(!send("page late").status.success());
    assert!(send("set late now").status.success() && send("page late").status.success());
    for (command, message) in
        [("page x", "only one, two, late"), ("run id", "expected next"), ("clear x", "nobody")]
    {
        let out = send(command);
        assert!(!out.status.success() && show(&out).contains(message), "{}", show(&out));
    }
    daemon.stop();
    assert!(!socket.exists() && show(&send("next")).contains("no daemon"));
}

/// While the screen is dark, a command that turns the page only lights it, as a button does.
#[test]
fn turns_no_page_in_the_dark() {
    if has_no_sockets() {
        return eprintln!("not tested: there are no sockets here");
    }
    let socket = Path::new(env!("CARGO_TARGET_TMPDIR")).join("dark");
    let text = format!(
        "[control]\nsocket = {}\n[screen]\nfade_in_ms = 0\nfade_out_ms = 0\n\
         [ui]\npages = one, two\npage_seconds = 0\nslide_ms = 0\nheader = no\nstrip = no\n\
         [page.one]\nitem = text | 1\nitem = line | color = FF0000\n\
         [page.two]\nitem = text | 2\nitem = line | color = 00FF00\n",
        socket.display()
    );
    let mut daemon = Daemon::start("turns_no_page_in_the_dark", &text, &[]);
    let config = daemon.config.clone();
    let send = |command: &str| {
        let out = program(&["--send", command, "--config", config.to_str().unwrap()]);
        assert!(out.status.success(), "{command}: {}", show(&out));
    };
    let shows = |color: [u8; 3]| {
        move |all: &[Vec<u8>]| all.last().is_some_and(|p| p.chunks_exact(3).any(|p| p == color))
    };
    let is_dark = |all: &[Vec<u8>]| all.last().unwrap().iter().all(|v| *v == 0);
    daemon.wait_for(shows([255, 0, 0]));
    for command in ["next", "previous"] {
        send("off");
        daemon.wait_for(is_dark);
        send(command);
        daemon.wait_for(|all| !is_dark(all));
        assert!(shows([255, 0, 0])(&daemon.pictures()), "{command}");
    }
    send("next");
    daemon.wait_for(shows([0, 255, 0]));
    // A page that is named is shown at once.
    send("off");
    daemon.wait_for(is_dark);
    send("page one");
    daemon.wait_for(shows([255, 0, 0]));
    daemon.stop();
}

/// Other programs can read the metrics and the picture of a page.
#[test]
fn writes_to_stdout() {
    let config = Path::new(env!("CARGO_TARGET_TMPDIR")).join("stdout.ini");
    std::fs::write(
        &config,
        "[metric.x]\nfile = /proc/sys/kernel/ostype\n[metric.y]\nexpression = 1500000000\n\
         as = bytes\n[page.big]\ntitle = Big\nitem = text | x\n[page.none]\nitem = line\n",
    )
    .unwrap();
    let run = |args: &[&str]| program(&[args, &["--config", config.to_str().unwrap()]].concat());
    let metrics = run(&["--metrics", "--json"]);
    let metrics: serde_json::Value = serde_json::from_slice(&metrics.stdout).unwrap();
    assert_eq!(metrics["x"], serde_json::json!({ "value": "Linux" }));
    let size = serde_json::json!({ "value": "1500000000", "unit": "B", "number": 1.5e9 });
    assert_eq!(metrics["y"], size);

    let render =
        |args: &[&str]| run(&[&["--demo", "--size", "160x128", "--render"], args].concat());
    let ppm = render(&["big", "--format", "ppm"]);
    assert!(ppm.stdout.starts_with(b"P6\n160 128\n255\n") && ppm.stderr.is_empty());
    assert_eq!(ppm.stdout.len(), 15 + 160 * 128 * 3);
    assert!(render(&["big"]).stdout.starts_with(b"\x89PNG"));
    for (page, message) in [("none", "nothing to show"), ("gone", "no page gone, only overview")] {
        let out = render(&[page]);
        assert!(!out.status.success() && out.stdout.is_empty());
        assert!(show(&out).contains(message), "{}", show(&out));
    }
}

/// A draft counts in the place of the file with its name, and nothing is saved.
#[test]
fn draws_a_draft() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("draft");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("conf.d")).unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    write("config.ini", "[colors]\nforeground = 00FF00\n");
    write("conf.d/b.ini", "[colors]\nbackground = 0000FF\n");
    let config = dir.join("config.ini");
    let run = |args: &[&str], draft: &str| {
        let mut command = Command::new(PROGRAM);
        command.arg("--data").arg(source("data")).args(["--board", "none", "--config"]);
        command.arg(&config).args(args).stdin(Stdio::piped());
        let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        // One that refuses its options does not wait for the draft.
        let _ = child.stdin.take().unwrap().write_all(draft.as_bytes());
        child.wait_with_output().unwrap()
    };
    let corner = |args: &[&str], draft: &str| {
        let args = [&["--demo", "--render", "overview", "--format", "ppm"], args].concat();
        let out = run(&args, draft);
        assert!(out.status.success(), "{}", show(&out));
        out.stdout[out.stdout.len() - 3..].to_vec()
    };
    let red = "[colors]\nbackground = FF0000\n";
    assert_eq!(corner(&[], ""), [0, 0, 255]);
    // In the order of the names, as if the file were there.
    assert_eq!(corner(&["--draft", "c.ini"], red), [255, 0, 0]);
    assert_eq!(corner(&["--draft", "a.ini"], red), [0, 0, 255]);
    // An empty draft is a file that says nothing.
    assert_ne!(corner(&["--draft", "b.ini"], ""), [0, 0, 255]);
    assert!(!dir.join("conf.d/c.ini").exists());

    let out = run(&["--settings", "--draft", "c.ini"], "[ui]\ntheme = light\n[colors]\naccent =\n");
    let all: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    for (key, value) in [("accent", "0B6BCB"), ("foreground", "00FF00"), ("background", "0000FF")] {
        assert_eq!(all["colors"][key]["value"], value, "{key}");
    }

    // Mistakes in other files do not count for a draft.
    write("conf.d/b.ini", "[colors]\nbackground = blue\n");
    let wrong = "[colors]\n\naccent = yellow\n";
    let out = run(&["--check", "--draft", "c.ini"], wrong);
    assert!(show(&out).contains("1 problem") && !out.status.success(), "{}", show(&out));
    assert!(show(&out).contains("draft:3: [colors] accent = yellow: expected a"), "{}", show(&out));
    let out = run(&["--check", "--draft", "c.ini"], "[colors]\naccent =\n");
    assert!(show(&out).starts_with("0 problem") && out.status.success(), "{}", show(&out));

    let out = run(&["--check", "--json"], "");
    let all: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let place = dir.join("conf.d/b.ini");
    let wanted = serde_json::json!({ "mistakes": [{
        "message": "expected a color", "file": place.to_str(), "line": 2,
        "section": "colors", "key": "background", "value": "blue",
    }]});
    assert_eq!((all, out.status.code()), (wanted, Some(1)));
    assert!(out.stderr.is_empty(), "{}", show(&out));
    for args in [&["--draft", "c.ini"][..], &["--check", "--draft", "../c.ini"]] {
        assert_eq!(run(args, "").status.code(), Some(2), "{args:?}");
    }
}

#[test]
#[cfg_attr(not(feature = "input-evdev"), ignore = "needs a part that was left out")]
fn accepts_defaults_and_examples() {
    let mut files = vec![PathBuf::from("/dev/null")];
    let examples = source("docs/examples").read_dir().unwrap();
    files.extend(examples.map(|e| e.unwrap().path()).filter(|p| p.extension().unwrap() == "ini"));
    assert!(files.len() > 1);
    for file in files {
        let out = check(&file);
        assert!(out.status.success(), "{}\n{}", file.display(), show(&out));
    }
}

/// The page for the way to the internet asks nobody until its owner names somebody, and
/// that of a modem leaves out what identifies it and its owner.
#[test]
fn examples_keep_private_what_is() {
    let command = |file: &str, metric: &str| {
        let mut example = Config::default();
        example.load(&source(file)).unwrap();
        example.get(metric, "command").unwrap().to_owned()
    };
    // Functions of the shell stand in for the programs that it would run.
    let run = |programs: &str, command: &str| {
        let out = Command::new("/bin/sh").args(["-c", &format!("{programs}\n{command}")]).output();
        serde_json::from_slice::<serde_json::Value>(&out.unwrap().stdout).unwrap()
    };

    let asked = Path::new(env!("CARGO_TARGET_TMPDIR")).join("asked");
    let _ = std::fs::remove_file(&asked);
    let ping = format!(
        "timeout() {{ [ $1 = 2 ] && shift && \"$@\"; }}\n\
         ping() {{ for host; do :; done; echo $host >> '{}'; [ $host = b.example ]; }}",
        asked.display()
    );
    let internet = command("docs/examples/internet.ini", "metric.internet");
    let online = |route: &str, command: &str| {
        let seen = run(&format!("{ping}\nip() {{ {route}; }}"), command);
        (seen["state"] == "online", seen["name"].as_str().unwrap().to_owned())
    };
    let cable = "echo '192.0.2.1 via 198.51.100.1 dev eth0 src 198.51.100.2'";
    for (route, name) in [
        (cable, "net-cable"),
        ("echo '192.0.2.1 dev vrf-wlan0 src 198.51.100.2'", "net-wifi"),
        ("[ $1 = -6 ] && echo '2001:db8::1 from :: dev wwan0 src 2001:db8::2'", "net-mobile"),
        ("[ $1 = -6 ] && echo 'unreachable 2001:db8::1 dev lo'; return 2", "net-none"),
        ("return 2", "net-none"),
    ] {
        assert_eq!(online(route, &internet), (name != "net-none", name.to_owned()), "{route}");
    }
    // With what iw and mmcli tell of the signal, there are four of each.
    let wifi = "echo '192.0.2.1 dev wlan0 src 198.51.100.2'";
    let mobile = "echo '192.0.2.1 dev wwan0 src 198.51.100.2'";
    for (route, tool, name) in [
        (wifi, "iw() { echo '\tsignal: -81 dBm'; }", "net-wifi-1"),
        (wifi, "iw() { echo '\tsignal: -71 dBm'; }", "net-wifi-2"),
        (wifi, "iw() { echo '\tsignal: -65 dBm'; }", "net-wifi-3"),
        (wifi, "iw() { echo '\tsignal: -44 dBm'; }", "net-wifi-4"),
        (wifi, "iw() { echo 'Not connected.'; }", "net-wifi"),
        (
            mobile,
            "mmcli() { echo '\"signal-quality\":{\"recent\":\"yes\",\"value\":\"0\"}'; }",
            "net-mobile-1",
        ),
        (
            mobile,
            "mmcli() { echo '\"signal-quality\":{\"recent\":\"yes\",\"value\":\"51\"}'; }",
            "net-mobile-3",
        ),
        (
            mobile,
            "mmcli() { echo '\"signal-quality\":{\"value\":\"100\",\"recent\":\"yes\"}'; }",
            "net-mobile-4",
        ),
        (mobile, "mmcli() { return 1; }", "net-mobile"),
    ] {
        let internet = format!("{tool}\n{internet}");
        assert_eq!(online(route, &internet), (true, name.to_owned()), "{tool}");
    }
    assert!(!asked.exists());

    let with = |hosts: &str| internet.replacen("hosts=\"\"", &format!("hosts=\"{hosts}\""), 1);
    assert!(online(cable, &with("a.example b.example c.example")).0);
    assert_eq!(std::fs::read_to_string(&asked).unwrap(), "a.example\nb.example\n");
    assert!(!online(cable, &with("a.example")).0);

    // What ping prints by iputils, by BusyBox, and when nobody answers.
    let ping = command("docs/examples/ping.ini", "metric.ping");
    let none = "ping() { exit 9; }";
    assert_eq!(run(none, &ping), serde_json::json!({}));
    let ping = ping.replacen("h=\"\"", "h=\"a.example\"", 1);
    for (printed, wanted) in [
        (
            "4 packets transmitted, 3 received, 25% packet loss, time 3004ms\n\
             rtt min/avg/max/mdev = 0.027/1.250/2.034/0.003 ms",
            r#"{"host": "a.example", "ok": 75, "ms": 1.25}"#,
        ),
        (
            "4 packets transmitted, 4 packets received, 0% packet loss\n\
             round-trip min/avg/max = 0.027/12.5/30.034 ms",
            r#"{"host": "a.example", "ok": 100, "ms": 12.5}"#,
        ),
        (
            "4 packets transmitted, 0 received, +4 errors, 100% packet loss, time 3004ms",
            r#"{"host": "a.example", "ok": 0}"#,
        ),
        ("", r#"{"host": "a.example", "ok": 0}"#),
    ] {
        let seen = run(&format!("ping() {{ echo 'PING a.example\n\n{printed}'; }}"), &ping);
        let wanted: serde_json::Value = serde_json::from_str(wanted).unwrap();
        assert_eq!(seen, wanted, "{printed}");
    }

    let modem = r#"{"modem": {"3gpp": {"imei":"1234","operator-name":"Example"},
        "cdma": {"esn":"--","meid":"1234"}, "generic": {"device-identifier":"1234",
        "equipment-identifier":"1234","own-numbers":["1234","1234"],"model":"--"}}}"#;
    let mm = command("docs/examples/modem.ini", "metric.mm");
    let seen = run(&format!("mmcli() {{ echo '{modem}'; }}"), &mm);
    assert!(!seen.to_string().contains("1234"), "{seen}");
    assert_eq!(seen["modem"]["3gpp"]["operator-name"], "Example");
    assert!(seen["modem"]["generic"]["model"].is_null());
}

/// The totals of traffic.ini are what vnStat has for today and this month, in the
/// format that its documentation calls version 2. Without vnStat, there are none.
#[test]
fn example_shows_totals_of_vnstat() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("vnstat");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("conf.d")).unwrap();
    std::fs::copy(source("docs/examples/traffic.ini"), dir.join("conf.d/traffic.ini")).unwrap();
    std::fs::write(dir.join("config.ini"), "").unwrap();
    let program = dir.join("vnstat");
    let metrics = || {
        let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
        let mut command = Command::new(PROGRAM);
        command.arg("--data").arg(source("data")).args(["--metrics", "--json", "--config"]);
        let out = command.arg(dir.join("config.ini")).env("PATH", path).output().unwrap();
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let vnstat = |day: &str, month: &str| {
        let text = |what: &str, entries: &str| {
            format!(
                r#"{{"vnstatversion":"2.13","jsonversion":"2","interfaces":[{{"name":"eth0","alias":"","traffic":{{"total":{{"rx":9,"tx":9}},"{what}":[{entries}]}}}}]}}"#
            )
        };
        let (day, month) = (text("day", day), text("month", month));
        let script = format!(
            "#!/bin/sh\n[ $# = 4 ] && [ \"$1 $3\" = '--json --begin' ] || exit 1\n\
             case \"$2 $4\" in \"d $(date +%Y-%m-%d)\") echo '{day}';; \
             \"m $(date +%Y-%m-01)\") echo '{month}';; *) exit 1;; esac\n"
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, Permissions::from_mode(0o755)).unwrap();
        metrics()
    };
    let number = |all: &serde_json::Value, key: &str| all[key]["number"].as_f64();
    let all = vnstat(
        r#"{"id":3,"date":{"year":2026,"month":12,"day":29},"rx":1000,"tx":24}"#,
        r#"{"id":2,"date":{"year":2026,"month":12},"rx":70000,"tx":7000}"#,
    );
    for (key, wanted) in [
        ("traffic.today", 1024.0),
        ("traffic.today.down", 1000.0),
        ("traffic.today.up", 24.0),
        ("traffic.month", 77000.0),
        ("traffic.month.down", 70000.0),
        ("traffic.month.up", 7000.0),
    ] {
        assert_eq!(number(&all, key), Some(wanted), "{key}: {all}");
    }

    let nothing = vnstat("", "");
    std::fs::write(&program, "#!/bin/sh\nexit 127\n").unwrap();
    for all in [nothing, metrics()] {
        assert!(all["traffic.today"].is_null() && all["traffic.month"].is_null(), "{all}");
        assert!(!all["uptime"].is_null(), "{all}");
    }
}

/// Every network has the code with its own password, whatever its name and in whichever
/// file, and only once.
#[test]
fn example_makes_codes_for_all_networks() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let file = |name: &str, text: &str| {
        std::fs::write(dir.join(name), text).unwrap();
        format!("'{}'", dir.join(name).display())
    };
    let first = file(
        "first.conf",
        "interface=wlan0\nssid=Open\n#wpa_passphrase=old\nbss=wlan0_1\nssid=a;b\\\"c=d\nwpa=2\n\
         wpa_passphrase=x:y,z=1\nignore_broadcast_ssid=1\nbss=wlan0_2\nssid=Office\nwpa=2\n",
    );
    let second = file(
        "second.conf",
        "ssid=New\nwpa=2\nwpa_key_mgmt=SAE\nsae_password=secret|mac=ff\nwpa_passphrase=no\n\
         bss=b\nssid=Both\nwpa=2\nwpa_key_mgmt=WPA-PSK SAE\nsae_password=no\nwpa_passphrase=old\n\
         bss=c\nssid=Raw\nwpa=2\nwpa_psk=12\nbss=d\nssid=T\tb\n\
         bss=e\nssid=Bar\nwpa=2\nsae_password=a|b|vlanid=3|id=c\n\
         bss=f\nssid2=\"Say \"hi\"\"\nwpa=2\nwpa_passphrase=quoted\nbss=g\nssid2=4142\n\
         bss=h\nssid=Old\nwep_default_key=0\nwep_key0=\"12345\"\n\
         bss=i\nssid=Older\nieee8021x=1\nwep_key_len_unicast=13\n",
    );
    let mut example = Config::default();
    example.load(&source("docs/examples/wifi-qr.ini")).unwrap();
    let command = example.get("metric.wifi.join", "command").unwrap();
    let named = |names: &str, files: &str| {
        let command = command.replacen("names=\"\"", &format!("names=\"{names}\""), 1);
        let command = command.replace("/etc/hostapd/hostapd.conf", files);
        let out = Command::new("/bin/sh").args(["-c", &command]).output().unwrap();
        assert!(out.status.success(), "{}", show(&out));
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let wanted = serde_json::json!([
        {"code": "WIFI:T:nopass;S:Open;;", "name": "Open"},
        {"code": r#"WIFI:T:WPA;S:a\;b\\\"c=d;P:x\:y\,z=1;H:true;;"#, "name": r#"a;b\"c=d"#},
        {"code": "WIFI:T:WPA;S:New;P:secret;;", "name": "New"},
        {"code": "WIFI:T:WPA;S:Both;P:old;;", "name": "Both"},
        {"code": "WIFI:T:nopass;S:T\tb;;", "name": "T\tb"},
        {"code": "WIFI:T:WPA;S:Bar;P:a|b;;", "name": "Bar"},
        {"code": r#"WIFI:T:WPA;S:Say \"hi\";P:quoted;;"#, "name": r#"Say "hi""#},
    ]);
    assert_eq!(named("", &format!("{first} {second} {second}")), wanted);
    assert_eq!(named("", "/dev/null"), serde_json::json!([]));
    // A name keeps its place, and no other network gets it when its own is not there.
    let new = &wanted[2];
    let some = serde_json::json!([new, null, wanted[0]]);
    assert_eq!(named("New|Gone|Open", &format!("{first} {second}")), some);
    assert_eq!(named("New|Gone|Open", &format!("{second} {first}")), some);
    assert_eq!(named("New", &first), serde_json::json!([null]));
    // Spaces are a part of the name, and what the shell would read has a backslash.
    let odd = file("odd.conf", "ssid= New \nbss=b\nssid=$HOME`id`\"\\'s\n");
    let both = format!("{second} {odd}");
    let names = |names: &str, files: &str| {
        let seen = named(names, files);
        let name = |one: &serde_json::Value| one["name"].as_str().map(String::from);
        seen.as_array().unwrap().iter().map(name).collect::<Vec<_>>()
    };
    assert_eq!(names(" New |New", &both), [Some(" New ".into()), Some("New".into())]);
    assert_eq!(names(" New |New ", &second), [None, None]);
    assert_eq!(names(r#"\$HOME\`id\`\"\\'s"#, &both), [Some(r#"$HOME`id`"\'s"#.into())]);
}

#[test]
fn reports_mistakes() {
    let out = check(&source("tests/mistakes.ini"));
    assert_eq!(out.status.code(), Some(1));
    assert!(show(&out).contains("44 problem"), "{}", show(&out));
}

/// What would keep a display from being opened, and drop-ins that nobody can read, are
/// mistakes too.
#[test]
fn reports_what_stops_the_start() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("stops");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("config.ini");
    let panel = "driver = command\ncommand = cat\nwidth = 160\nheight = 128\n";
    for (text, problems, wanted) in [
        (panel, 0, ""),
        ("driver = comand", 1, "config.ini:2: [display] driver = comand: expected auto, drm"),
        ("rotation = 45", 1, "rotation = 45: expected 0, 90, 180 or 270"),
        ("rotation = x", 1, "rotation = x: expected 0, 90, 180 or 270"),
        ("safe_area = 1", 1, "safe_area = 1: expected four numbers"),
        ("driver = command\ncommand = cat\nwidth = 5\nheight = 128", 1, "width = 5: expected a"),
        ("driver = command\nwidth = 160", 2, "driver = command: it needs height"),
        ("driver = command\nwidth = 160", 2, "driver = command: it needs command"),
        #[cfg(feature = "display-spi")]
        ("driver = spi\nwidth = 240\nheight = 320", 1, "driver = spi: it needs device and dc"),
        #[cfg(feature = "display-spi")]
        (
            "driver = spi\nwidth = 240\nheight = 320\ndevice = /dev/x\ndc = 24",
            1,
            "dc = 24: expected chip:line",
        ),
    ] {
        std::fs::write(&config, format!("[display]\n{text}\n")).unwrap();
        let out = check(&config);
        let said = show(&out);
        assert!(said.contains(&format!("{problems} problem")) && said.contains(wanted), "{said}");
        assert_eq!(out.status.code(), Some(i32::from(problems > 0)), "{said}");
    }
    std::fs::write(&config, "").unwrap();
    // Root can read any directory, but not a file as if it were one.
    std::fs::write(dir.join("conf.d"), "").unwrap();
    let out = check(&config);
    assert_eq!(out.status.code(), Some(1));
    assert!(show(&out).contains("conf.d: "), "{}", show(&out));
}

/// A limited drop-in with a wrong font does not keep the display dark.
#[test]
fn starts_without_a_font() {
    let text = "[ui]\npage_seconds = 0\nfont = nope.ttf\nfont_bold = OFL.txt\n";
    let mut daemon = Daemon::start("starts_without_a_font", text, &["--demo"]);
    daemon.wait_for(|pictures| !pictures.is_empty());
    let out = check(&daemon.config);
    assert_eq!(out.status.code(), Some(1));
    assert!(show(&out).contains("2 problem"), "{}", show(&out));
    let settings = program(&["--settings", "--config", daemon.config.to_str().unwrap()]);
    let all: serde_json::Value = serde_json::from_slice(&settings.stdout).unwrap();
    assert_eq!(all["ui"]["font"]["value"], "BarlowSemiCondensed-Medium.ttf");
    daemon.stop();
}

/// A language that is included has every text of the default pages, and none
/// that is not shown any more.
#[test]
fn languages_are_complete() {
    let mut defaults = Config::default();
    defaults.load(&source("data/default.ini")).unwrap();
    let mut wanted: BTreeSet<String> = ui::texts(&defaults).into_iter().collect();
    wanted.extend(words::own().map(str::to_owned));
    let files = source("data/lang").read_dir().unwrap().map(|e| e.unwrap().path());
    let files: Vec<_> = files.filter(|p| !p.ends_with("en.ini")).collect();
    assert!(files.len() > 3);
    for file in files {
        let mut language = Config::default();
        language.load(&file).unwrap();
        let texts = language.pairs("text").into_iter();
        let texts: BTreeSet<_> = texts.map(|(text, _)| text.to_owned()).collect();
        let different: Vec<_> = wanted.symmetric_difference(&texts).collect();
        assert!(different.is_empty() && language.errors() == 0, "{file:?}: {different:?}");
    }
}

/// Files next to config.ini add a language and an icon, and `--texts` prints
/// what a file for a language needs.
#[test]
fn imports() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("imports");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("lang")).unwrap();
    std::fs::create_dir_all(dir.join("icons")).unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    write("lang/xx.ini", "[text]\nHost = Hhh\nMine = Mmm\nLoad = Lll\n");
    write(
        "icons/cat.svg",
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 9 9\"><path d=\"M1 1h7v7z\"/></svg>",
    );
    write(
        "config.ini",
        "[ui]\nlanguage = xx_YY\n[text]\nLoad = Own\n\
         [page.mine]\nitem = row | Mine | {icon:cat}\nitem = text | a = b\n",
    );
    let config = dir.join("config.ini");
    let run = |what: &str| {
        let out = program(&[what, "--config", config.to_str().unwrap()]);
        assert!(out.status.success(), "{}", show(&out));
        out
    };
    let texts = run("--texts");
    let warning = String::from_utf8_lossy(&texts.stderr).into_owned();
    assert!(warning.contains("a = b") && warning.lines().count() == 1, "{warning}");
    let texts = String::from_utf8(texts.stdout).unwrap();
    for line in ["[text]", "Host = Hhh", "Mine = Mmm", "Load = Own", "Memory = "] {
        assert!(texts.lines().any(|l| l == line), "{line}\n{texts}");
    }
    let icons = String::from_utf8(run("--icons").stdout).unwrap();
    assert!(["cat", "wifi"].iter().all(|name| icons.lines().any(|l| l == *name)), "{icons}");
    assert!(show(&run("--check")).starts_with("0 problem"));
}

/// Every theme that is included works, and settings of the user go before it.
#[test]
fn themes() {
    let config = Path::new(env!("CARGO_TARGET_TMPDIR")).join("theme.ini");
    let mut names = Vec::new();
    for file in source("data/themes").read_dir().unwrap() {
        let name = file.unwrap().path().file_stem().unwrap().to_str().unwrap().to_owned();
        std::fs::write(&config, format!("[ui]\ntheme = {name}\n[colors]\naccent = 102030\n"))
            .unwrap();
        let out = check(&config);
        assert!(show(&out).starts_with("0 problem"), "{name}: {}", show(&out));
        names.push(name);
    }
    assert!(names.len() > 1);
    // A theme has no commands to run and no pages.
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("themes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("bad.ini"), "[colors]\ndim = 1\n[metric.a]\ncommand = x\n").unwrap();
    std::fs::write(&config, "[ui]\ntheme = bad\n").unwrap();
    assert!(show(&check(&config)).contains("2 problem"), "{}", show(&check(&config)));
}

/// A drop-in whose name ends in .limited.ini changes the look and nothing else, also as
/// a draft.
#[test]
fn limited_drop_ins() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("limited");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("conf.d")).unwrap();
    let config = dir.join("config.ini");
    let ran = dir.join("ran");
    let own = "[metric.own]\ncommand = echo 1\n[page.own]\nitem = text | {own}\n";
    std::fs::write(&config, "").unwrap();
    std::fs::write(dir.join("conf.d/a.ini"), own).unwrap();
    let font = source("data/fonts/BarlowSemiCondensed-Bold.ttf");
    let text = format!(
        "[screen]\nbrightness = 61\n[colors]\naccent = 102030\n[ui]\ntheme = light\nfont = {}\n\
         status_left = a/b\n[metric.own]\ncommand = touch {ran}\n[page.own]\n\
         item = text | x\n[keys]\nx = run touch {ran}\n[display]\ncommand = touch {ran}\n",
        font.display(),
        ran = ran.display(),
    );
    let run = |args: &[&str]| {
        let mut command = Command::new(PROGRAM);
        command.arg("--data").arg(source("data")).args(["--board", "none", "--config"]);
        command.arg(&config).args(args).stdin(Stdio::piped());
        let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let _ = child.stdin.take().unwrap().write_all(text.as_bytes());
        child.wait_with_output().unwrap()
    };
    let is_limited = |args: &[&str]| {
        let out = run(&[&["--check"], args].concat());
        // Four sections and the path of the font.
        assert!(show(&out).contains("5 problem"), "{}", show(&out));
        let out = run(&[&["--settings"], args].concat());
        let all: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(all["screen"]["brightness"]["value"], "61");
        assert_eq!(all["colors"]["accent"]["value"], "102030");
        assert_eq!(all["colors"]["background"]["value"], "F4F6F8", "of the theme");
        assert_eq!(all["ui"]["status_left"]["value"], "a/b");
        assert_eq!(all["ui"]["font"]["value"], "BarlowSemiCondensed-Medium.ttf");
        assert!(all["keys"]["x"].is_null() && all["display"]["command"].is_null(), "{all}");
    };
    is_limited(&["--draft", "z.limited.ini"]);
    std::fs::write(dir.join("conf.d/z.limited.ini"), &text).unwrap();
    is_limited(&[]);
    // The metric of the other file stays as it is.
    let metrics = String::from_utf8(run(&["--metrics"]).stdout).unwrap();
    let own = metrics.lines().find(|l| l.starts_with("own ")).unwrap_or_default();
    assert!(own.ends_with(" 1"), "{metrics}");
    assert!(!ran.exists());
}

/// Without a font for a language, texts stay in English instead of turning into
/// boxes.
#[test]
fn language_without_a_font() {
    let config = Path::new(env!("CARGO_TARGET_TMPDIR")).join("no_font.ini");
    std::fs::write(&config, "[ui]\nlanguage = ja\nfont_fallback =\n").unwrap();
    let out = check(&config);
    assert_eq!(out.status.code(), Some(1));
    assert!(show(&out).contains("texts stay in English"), "{}", show(&out));
    let texts = program(&["--texts", "--config", config.to_str().unwrap()]);
    assert!(String::from_utf8_lossy(&texts.stdout).contains("Host = \n"));
}

#[test]
fn exit_codes() {
    let code = |args: &[&str]| Command::new(PROGRAM).args(args).output().unwrap().status.code();
    assert_eq!(code(&["--version"]), Some(0));
    assert_eq!(code(&["--help"]), Some(0));
    let wrong = ["--nonsense", "file", "--size=big", "--config", "--json", "--demo=pluged"];
    for wrong in wrong.map(|arg| [arg]) {
        assert_eq!(code(&wrong), Some(2), "{wrong:?}");
    }
    for wrong in [
        "--settings --metrics",
        "--icons --texts --check",
        "--render a --screenshot b",
        "--check --demo",
        "--check --size 9x9",
    ] {
        assert_eq!(code(&wrong.split(' ').collect::<Vec<_>>()), Some(2), "{wrong}");
    }
    assert_eq!(code(&["--data", "/nonexistent", "--check"]), Some(1));
}
