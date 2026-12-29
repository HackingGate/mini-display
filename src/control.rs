//! A socket through which other programs turn pages, set values and more: one
//! command on each line, each answered with "ok" or with what is wrong. Next to it
//! is another one, which tells what the display shows; see `live`.
use crate::config::Config;
use crate::input::Action;
use crate::metrics::Metrics;
use rustix::event::{PollFd, PollFlags};
use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, Permissions};
use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Where the service has its socket. OpenWrt has no /run.
const USUAL: [&str; 2] = ["/run/mini-display/control", "/var/run/mini-display/control"];
/// The longest command, in bytes.
const LONGEST: usize = 1024;
/// After this time without a command, a program makes room for another one.
const SILENCE: Duration = Duration::from_secs(10);
/// The most programs at a time, and the most values that they can set.
const CLIENTS: usize = 8;
const VALUES: usize = 200;
/// How long to wait for the answer to a command.
const ANSWER_TIME: Duration = Duration::from_secs(10);
/// How long a program can take to read the values, while the pages wait.
const TELL_TIME: Duration = Duration::from_millis(100);

#[derive(Debug, PartialEq)]
pub enum Command {
    Act(Action),
    Wake,
    Reload,
    Set(String, String),
    Clear(String),
}

impl Command {
    /// Those of keys, but for "run": a program that can write here can run its
    /// commands itself. `pages` are those that can be shown.
    pub fn parse(line: &str, pages: &[&str]) -> Result<Command, String> {
        let (word, rest) = line.trim().split_once(char::is_whitespace).unwrap_or((line.trim(), ""));
        let rest = rest.trim();
        Ok(match (word, rest.is_empty()) {
            ("wake", true) => Command::Wake,
            ("reload", true) => Command::Reload,
            ("set", false) => match rest.split_once(char::is_whitespace) {
                Some((key, value)) => Command::Set(name(key)?, value.trim().to_owned()),
                None => return Err("set needs a name and a value".to_owned()),
            },
            ("clear", false) => Command::Clear(name(rest)?),
            ("page", false) if !pages.contains(&rest) => {
                return Err(format!("there is no page {rest}, only {}", pages.join(", ")));
            }
            ("next" | "previous" | "off", true) | ("page", false) => {
                Command::Act(Action::parse(line.trim(), pages).ok_or("unknown command")?)
            }
            _ => {
                return Err("expected next, previous, page NAME, wake, off, reload, \
                            set NAME VALUE or clear NAME"
                    .to_owned());
            }
        })
    }
}

/// The name of a metric, if a template can show it.
fn name(text: &str) -> Result<String, String> {
    let fits = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '+');
    let is_name = text.len() <= 100 && text.chars().all(fits);
    is_name.then(|| text.to_owned()).ok_or("a name has only letters, digits and . _ - +".to_owned())
}

struct Client {
    stream: UnixStream,
    /// The start of a command.
    line: Vec<u8>,
    /// When it wrote something the last time.
    heard: Instant,
}

impl Client {
    /// Adds the commands that arrived to `found`. False when it was the last time.
    fn read(&mut self, found: &mut Vec<String>) -> bool {
        let mut bytes = [0; LONGEST];
        let ended = match self.stream.read(&mut bytes) {
            Ok(n) => {
                self.line.extend(&bytes[..n]);
                self.heard = Instant::now();
                n == 0
            }
            Err(e) => return matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted),
        };
        while let Some(end) = self.line.iter().position(|b| *b == b'\n') {
            let rest = self.line.split_off(end + 1);
            let line = std::mem::replace(&mut self.line, rest);
            found.push(String::from_utf8_lossy(&line).into_owned());
        }
        if ended && !self.line.is_empty() {
            found.push(String::from_utf8_lossy(&self.line).into_owned());
        }
        if self.line.len() > LONGEST {
            self.refuse("the command is too long");
            return false;
        }
        !ended
    }

    /// The last answer. What is left to read would make the kernel throw it away.
    fn refuse(&mut self, wrong: &str) {
        self.answer(Err(wrong.to_owned()));
        let _ = self.stream.shutdown(Shutdown::Write);
        let mut bytes = [0; LONGEST];
        for _ in 0..256 {
            if !self.stream.read(&mut bytes).is_ok_and(|n| n > 0) {
                break;
            }
        }
    }

    fn answer(&mut self, result: Result<(), String>) {
        let text = result.map_or_else(|wrong| format!("error: {wrong}\n"), |()| "ok\n".to_owned());
        // Whoever does not read the answers does not want them.
        let _ = self.stream.write_all(text.as_bytes());
    }
}

/// Where the socket is wanted, if not `auto`; None for nowhere.
fn wanted(config: &Config, auto: impl Fn() -> Option<PathBuf>) -> Option<PathBuf> {
    match config.get("control", "socket") {
        None | Some("none") => None,
        Some("auto") => auto(),
        Some(path) => Some(path.into()),
    }
}

/// The place that systemd made for the service.
fn runtime_socket() -> Option<PathBuf> {
    let dirs = env::var("RUNTIME_DIRECTORY").ok()?;
    let dir = dirs.split(':').next().filter(|dir| !dir.is_empty())?;
    Some(Path::new(dir).join("control"))
}

/// Whether a program listens there. Does not wait for one that is busy.
fn is_used(path: &Path) -> io::Result<bool> {
    let flags = SocketFlags::NONBLOCK | SocketFlags::CLOEXEC;
    let socket = socket_with(AddressFamily::UNIX, SocketType::STREAM, flags, None)?;
    Ok(connect(&socket, &SocketAddrUnix::new(path)?) != Err(Errno::CONNREFUSED))
}

/// Opens a socket that only this user can write to.
fn listen(path: &Path) -> io::Result<UnixListener> {
    // One that is left over from a program that ended by force.
    if fs::symlink_metadata(path).is_ok_and(|file| file.file_type().is_socket()) {
        if is_used(path)? {
            return Err(io::Error::other("another program uses it"));
        }
        fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

#[derive(Default)]
pub struct Socket {
    open: Option<(PathBuf, UnixListener)>,
    clients: Vec<Client>,
    live: Option<(PathBuf, UnixListener)>,
}

impl Socket {
    pub fn new(config: &Config) -> Socket {
        let mut socket = Socket::default();
        socket.change(config);
        socket
    }

    /// Goes on with other settings.
    pub fn change(&mut self, config: &Config) {
        let path = wanted(config, runtime_socket);
        if path.as_deref() == self.open.as_ref().map(|(path, _)| path.as_path()) {
            return;
        }
        self.close();
        if let Some(path) = path {
            let live = path.with_extension("live");
            match listen(&path) {
                Ok(listener) => self.open = Some((path, listener)),
                Err(e) => return warning!("cannot take commands at {}: {e}", path.display()),
            }
            match listen(&live) {
                Ok(listener) => self.live = Some((live, listener)),
                Err(e) => warning!("cannot tell values at {}: {e}", live.display()),
            }
        }
    }

    fn close(&mut self) {
        self.clients.clear();
        for (path, _) in self.open.take().into_iter().chain(self.live.take()) {
            // The directory can be gone already.
            let _ = fs::remove_file(path);
        }
    }

    /// What to wait for: the socket, then who uses it, and the one for values.
    pub fn poll_fds(&self) -> impl Iterator<Item = PollFd<'_>> {
        let socket = self.open.iter().map(|(_, listener)| PollFd::new(listener, PollFlags::IN));
        let clients = self.clients.iter().map(|c| PollFd::new(&c.stream, PollFlags::IN));
        let live = self.live.iter().map(|(_, listener)| PollFd::new(listener, PollFlags::IN));
        socket.chain(clients).chain(live)
    }

    /// Reads what is `ready`, in the order of `poll_fds`, and hands every command
    /// to `run`, whose result is the answer. Returns whether somebody waits for
    /// `tell`.
    pub fn handle(
        &mut self,
        ready: &[bool],
        mut run: impl FnMut(&str) -> Result<(), String>,
    ) -> bool {
        let is_asked = self.live.is_some() && ready.last().is_some_and(|ready| *ready);
        let Some((new, ready)) = ready.split_first() else { return false };
        let mut ready = ready.iter();
        self.clients.retain_mut(|client| {
            if !ready.next().is_some_and(|ready| *ready) {
                return true;
            }
            let mut lines = Vec::new();
            let stays = client.read(&mut lines);
            for line in lines.iter().filter(|line| !line.trim().is_empty()) {
                client.answer(run(line));
            }
            stays
        });
        if *new {
            if let Err(e) = self.accept() {
                // It would be ready again at once, for ever.
                warning!("no more commands are taken: {e}");
                self.close();
            }
        }
        is_asked
    }

    /// Gives `text` to everybody who waits for values.
    pub fn tell(&mut self, text: &str) {
        let Some((_, listener)) = &self.live else { return };
        for _ in 0..CLIENTS {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    // The pages go on, whoever does not read.
                    let _ = stream
                        .set_nonblocking(false)
                        .and_then(|()| stream.set_write_timeout(Some(TELL_TIME)))
                        .and_then(|()| stream.write_all(text.as_bytes()));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    warning!("no more values are told: {e}");
                    if let Some((path, _)) = self.live.take() {
                        let _ = fs::remove_file(path);
                    }
                    return;
                }
            }
        }
    }

    /// Lets everybody in who waits.
    fn accept(&mut self) -> io::Result<()> {
        let Some((_, listener)) = &self.open else { return Ok(()) };
        loop {
            let stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(()),
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::Interrupted | ErrorKind::ConnectionAborted
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(e),
            };
            stream.set_nonblocking(true)?;
            let mut client = Client { stream, line: Vec::new(), heard: Instant::now() };
            if self.clients.len() >= CLIENTS {
                let silent = (0..CLIENTS).min_by_key(|i| self.clients[*i].heard);
                match silent.filter(|i| self.clients[*i].heard.elapsed() >= SILENCE) {
                    Some(i) => self.clients.remove(i).refuse("another program needs the place"),
                    None => {
                        client.refuse("too many programs at a time");
                        continue;
                    }
                }
            }
            self.clients.push(client);
        }
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.close();
    }
}

/// What other programs set.
#[derive(Default)]
pub struct Values(BTreeMap<String, String>);

impl Values {
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        if self.0.len() >= VALUES && !self.0.contains_key(key) {
            return Err(format!("there are {VALUES} values already"));
        }
        self.0.insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    pub fn clear(&mut self, key: &str) -> Result<(), String> {
        self.0.remove(key).map(drop).ok_or_else(|| format!("nobody set {key}"))
    }

    /// Shows all of them in a store.
    pub fn restore(&self, m: &Metrics) {
        self.0.iter().for_each(|(key, value)| m.text(key, value));
    }
}

/// Sends commands to the daemon that runs, and waits for its answers.
pub fn send(config: &Config, commands: &str) -> io::Result<()> {
    let count = commands.lines().filter(|line| !line.trim().is_empty()).count();
    if count == 0 {
        return Err(io::Error::other("there is no command to send"));
    }
    // The variable is about the program that calls this one, if it is there.
    let usual = || USUAL.into_iter().find(|path| Path::new(path).exists()).unwrap_or(USUAL[0]);
    let path = wanted(config, || Some(usual().into()));
    let path =
        path.ok_or_else(|| io::Error::other("[control] socket = none: no daemon listens"))?;
    let explain =
        |e| io::Error::other(format!("no daemon takes commands at {}: {e}", path.display()));
    let mut stream = UnixStream::connect(&path).map_err(explain)?;
    stream.set_read_timeout(Some(ANSWER_TIME))?;
    stream.set_write_timeout(Some(ANSWER_TIME))?;
    // Even if the daemon did not want to read all of it, it told why.
    let sent = stream.write_all(commands.as_bytes());
    let _ = stream.shutdown(Shutdown::Write);
    let mut answers = Vec::new();
    let read = stream.read_to_end(&mut answers);
    let answers = String::from_utf8_lossy(&answers);
    if let Some(wrong) = answers.lines().find_map(|line| line.strip_prefix("error: ")) {
        return Err(io::Error::other(wrong.to_owned()));
    }
    if answers.lines().filter(|line| *line == "ok").count() < count {
        sent.and(read)?;
        return Err(io::Error::other("the daemon ended before it answered"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands() {
        let parse = |line| Command::parse(line, &["a b", "c"]);
        for (line, command) in [
            ("next", Command::Act(Action::Turn(1))),
            (" previous \r\n", Command::Act(Action::Turn(-1))),
            ("page  a b", Command::Act(Action::Page("a b".into()))),
            ("off", Command::Act(Action::Off)),
            ("wake", Command::Wake),
            ("reload", Command::Reload),
            ("set door.state  wide open ", Command::Set("door.state".into(), "wide open".into())),
            ("clear x", Command::Clear("x".into())),
        ] {
            assert_eq!(parse(line), Ok(command), "{line}");
        }
        for wrong in [
            "",
            "run reboot",
            "none",
            "page",
            "page d",
            "next 2",
            "set",
            "set x",
            "set {x} 1",
            "clear",
        ] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
    }

    /// Whether all clients leave. A program that another test starts can have a copy
    /// of a connection, which only ends when that program runs.
    fn all_leave(socket: &mut Socket, handle: &mut impl FnMut(&mut Socket) -> bool) -> bool {
        let start = Instant::now();
        loop {
            handle(socket);
            if socket.clients.is_empty() || start.elapsed() > ANSWER_TIME {
                return socket.clients.is_empty();
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn takes_commands() {
        // Containers may refuse sockets to 32-bit programs.
        let refused = |e: io::Error| e.raw_os_error() == Some(Errno::NOSYS.raw_os_error());
        if cfg!(target_pointer_width = "32") && UnixStream::pair().is_err_and(refused) {
            return eprintln!("not tested: there are no sockets here");
        }
        let path = env::temp_dir().join(format!("mini-display-test-{}", std::process::id()));
        let mut config = Config::default();
        config.set("control", "socket", path.to_str().unwrap());
        // What a program that ended by force leaves behind.
        drop(UnixListener::bind(&path).unwrap());
        // A program that another test starts has a copy of it until it runs.
        while is_used(&path).unwrap() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut socket = Socket::new(&config);
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(listen(&path).is_err());

        let mut client = UnixStream::connect(&path).unwrap();
        let live = path.with_extension("live");
        assert_eq!(fs::metadata(&live).unwrap().permissions().mode() & 0o777, 0o600);
        let mut seen = Vec::new();
        let mut handle = |socket: &mut Socket| {
            let ready = vec![true; socket.poll_fds().count()];
            socket.handle(&ready, |line| {
                seen.push(line.trim().to_owned());
                if line.starts_with("bad") { Err("no".to_owned()) } else { Ok(()) }
            })
        };
        handle(&mut socket);
        client.write_all(b"one\nbad\ntw").unwrap();
        handle(&mut socket);
        client.write_all(b"o\n\nthree").unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        assert!(all_leave(&mut socket, &mut handle));
        let mut answers = String::new();
        client.read_to_string(&mut answers).unwrap();
        assert_eq!(answers, "ok\nerror: no\nok\nok\n");

        // Too long, and too many.
        let mut long = UnixStream::connect(&path).unwrap();
        long.write_all(&[b'x'; 3 * LONGEST]).unwrap();
        assert!(all_leave(&mut socket, &mut handle));
        let _many: Vec<_> = (0..12).map(|_| UnixStream::connect(&path).unwrap()).collect();
        handle(&mut socket);
        assert_eq!(socket.clients.len(), CLIENTS);
        // The last answer arrives although nobody read the command.
        let refused = std::thread::scope(|scope| {
            let sending = scope.spawn(|| {
                let mut config = Config::default();
                config.set("control", "socket", path.to_str().unwrap());
                send(&config, "next")
            });
            while !sending.is_finished() {
                handle(&mut socket);
                std::thread::sleep(Duration::from_millis(5));
            }
            sending.join().unwrap()
        });
        assert_eq!(refused.unwrap_err().to_string(), "too many programs at a time");
        // Those that say nothing make room.
        socket.clients[3].heard = Instant::now().checked_sub(SILENCE).unwrap();
        let _late = UnixStream::connect(&path).unwrap();
        handle(&mut socket);
        assert!(socket.clients.len() == CLIENTS && socket.clients[3].heard.elapsed() < SILENCE);

        let mut asking = UnixStream::connect(&live).unwrap();
        assert!(handle(&mut socket));
        socket.tell("values");
        let mut told = String::new();
        asking.read_to_string(&mut told).unwrap();
        assert_eq!(told, "values");
        assert_eq!(seen, ["one", "bad", "two", "three"]);
        drop(socket);
        assert!(!path.exists() && !live.exists());
    }

    #[test]
    fn keeps_values() {
        let mut values = Values::default();
        let mut set = |i: usize, value| values.set(&format!("v{i}"), value).is_ok();
        assert!((0..VALUES).all(|i| set(i, "1")) && !set(VALUES, "1") && set(0, "2"));
        assert!(values.clear("v1").is_ok() && values.clear("v1").is_err());
        let m = Metrics::default();
        values.restore(&m);
        assert_eq!((m.num("v0"), m.get("v1")), (Some(2.0), None));
    }
}
