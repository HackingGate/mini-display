//! Other programs, which get a limited time.
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};
use std::io::Read;
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// How long a program can take to end after it closed its output.
const LAST_MOMENT: Duration = Duration::from_millis(200);
/// How long what a program left behind has to get a process group of its own: with
/// "setsid COMMAND &", the shell can end first.
const OWN_GROUP: Duration = Duration::from_millis(500);

/// Waits until there is something to read; false when the time is up.
pub fn readable(fd: impl AsFd, wait: Duration) -> bool {
    is_ready(fd, PollFlags::IN, wait)
}

fn is_ready(fd: impl AsFd, what: PollFlags, wait: Duration) -> bool {
    let mut fds = [PollFd::new(&fd, what)];
    let wait = Timespec { tv_sec: wait.as_secs() as _, tv_nsec: wait.subsec_nanos() as _ };
    poll(&mut fds, Some(&wait)).is_ok_and(|n| n > 0)
}

/// Waits until something can be written, which can be the news that nobody reads.
pub fn writable(fd: impl AsFd, wait: Duration) -> bool {
    is_ready(fd, PollFlags::OUT, wait)
}

/// Reads what the program prints until it ends, and keeps the first `most` bytes.
/// None when it was stopped.
fn watch(child: &mut Child, over: impl Fn() -> bool, most: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        let mut part = [0; 4096];
        loop {
            if over() {
                return None;
            }
            if !readable(&stdout, Duration::from_millis(100)) {
                continue;
            }
            match stdout.read(&mut part) {
                Ok(0) | Err(_) => break,
                Ok(n) => out.extend(&part[..n.min(most - out.len())]),
            }
        }
    }
    // A program may close its output long before it ends.
    while matches!(child.try_wait(), Ok(None)) {
        if over() {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Some(out)
}

/// Starts a program in a process group of its own, whose output can be read.
fn start(command: &mut Command) -> std::io::Result<Child> {
    let command = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    command.process_group(0).spawn()
}

/// Runs a program and returns the start of what it prints, or the reason when it failed,
/// took longer than `timeout`, or `stopping` came true. What it wrote to stderr is no
/// part of that: it can repeat a secret of the command. Nothing that it started is
/// left behind, unless it has a process group of its own: what runs again and again
/// would pile up.
pub fn run(
    command: &mut Command,
    timeout: Duration,
    stopping: impl Fn() -> bool,
    most: usize,
) -> Result<Vec<u8>, String> {
    let mut child = start(command).map_err(|e| format!("it did not start: {e}"))?;
    let group = Pid::from_child(&child);
    let deadline = Instant::now() + timeout;
    let out = watch(&mut child, || Instant::now() >= deadline || stopping(), most);
    if out.is_some() {
        let deadline = deadline.min(Instant::now() + OWN_GROUP);
        while test_kill_process_group(group).is_ok() && Instant::now() < deadline && !stopping() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let _ = kill_process_group(group, Signal::KILL);
    let status = child.wait().map_err(|e| e.to_string())?;
    match out {
        None if stopping() => Err("it was stopped".to_owned()),
        None => Err(format!("it took longer than {} s", timeout.as_secs_f32())),
        Some(_) if !status.success() => Err(status.to_string()),
        Some(out) => Ok(out),
    }
}

/// Runs a program and hands over each line that it prints, except those longer
/// than `longest`. Returns when it ends or closes its output, or when `stopping`
/// comes true; nothing that it started is left behind. The status is that of its end,
/// or none where it was still running and had to be stopped.
pub fn follow(
    command: &mut Command,
    stopping: impl Fn() -> bool,
    mut line: impl FnMut(&[u8]),
    longest: usize,
) -> std::io::Result<Option<ExitStatus>> {
    let mut child = start(command)?;
    let group = Pid::from_child(&child);
    if let Some(mut stdout) = child.stdout.take() {
        let (mut part, mut text, mut too_long) = ([0; 4096], Vec::new(), false);
        while !stopping() {
            if !readable(&stdout, Duration::from_millis(100)) {
                // What it left in the background can keep the output open.
                if !matches!(child.try_wait(), Ok(None)) {
                    break;
                }
                continue;
            }
            let Ok(n @ 1..) = stdout.read(&mut part) else { break };
            for piece in part[..n].split_inclusive(|b| *b == b'\n') {
                let (piece, ended) =
                    piece.strip_suffix(b"\n").map_or((piece, false), |p| (p, true));
                too_long |= text.len() + piece.len() > longest;
                if !too_long {
                    text.extend(piece);
                }
                if ended {
                    if !too_long {
                        line(&text);
                    }
                    text.clear();
                    too_long = false;
                }
            }
        }
    }
    // Its output closes a moment before its end can be seen.
    let deadline = Instant::now() + LAST_MOMENT;
    let mut end = || child.try_wait().ok().flatten();
    let mut status = end();
    while status.is_none() && !stopping() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
        status = end();
    }
    let _ = kill_process_group(group, Signal::KILL);
    child.wait()?;
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What runs again and again leaves nothing behind that would pile up.
    #[test]
    fn leaves_nothing_behind() {
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", "sleep 60 >/dev/null 2>&1 & echo $!"]);
        let out = run(&mut shell, Duration::from_secs(20), || false, 100).unwrap();
        let state = || {
            let stat = std::fs::read_to_string(format!(
                "/proc/{}/stat",
                String::from_utf8_lossy(&out).trim()
            ));
            // Whoever adopts it may take a while to notice its end.
            stat.ok().filter(|stat| !stat.contains(") Z"))
        };
        let start = Instant::now();
        while state().is_some() {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// It has to be killed by whoever wants its end.
    #[test]
    fn leaves_what_has_its_own_group() {
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", "setsid sleep 60 >/dev/null 2>&1 & echo $!"]);
        let out = run(&mut shell, Duration::from_secs(20), || false, 100).unwrap();
        let pid = String::from_utf8_lossy(&out).trim().parse().ok().and_then(Pid::from_raw);
        rustix::process::kill_process(pid.unwrap(), Signal::KILL).unwrap();
    }

    #[test]
    fn follows_lines() {
        let mut lines = Vec::new();
        let mut shell = Command::new("/bin/sh");
        // The sleep that is left holds the output, but does not hold up the rest.
        shell.args(["-c", "sleep 60 & echo a; echo; echo 1234567; printf 'b\\nc'"]);
        let start = Instant::now();
        follow(&mut shell, || false, |line| lines.push(line.to_vec()), 5).unwrap();
        assert_eq!(lines, [b"a".to_vec(), Vec::new(), b"b".to_vec()]);
        assert!(start.elapsed() < Duration::from_secs(30));
    }

    /// The status is its own, not that of the signal that stops what is left.
    #[test]
    fn tells_how_it_ended() {
        let end = |command| {
            let mut shell = Command::new("/bin/sh");
            follow(shell.args(["-c", command]), || false, |_| {}, 5).unwrap()
        };
        assert_eq!(end("echo a; exit 3").unwrap().code(), Some(3));
        assert_eq!(end("sleep 60 & exit 4").unwrap().code(), Some(4));
        assert_eq!(end("exec >&-; exec sleep 60"), None);
    }
}
