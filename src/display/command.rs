//! Displays that another program drives, such as USB screens with a protocol of
//! their own. The program gets every new picture on its standard input, as a
//! PPM file (P6) after the one before it.
use super::{Output, other, ppm_header};
use crate::process::writable;
use crate::ui::Area;
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::process::{Pid, Signal, kill_process_group};
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{Builder, JoinHandle, sleep};
use std::time::{Duration, Instant};

/// How often to look whether the program still runs.
const CHECK: Duration = Duration::from_secs(1);
/// The same while it does not read.
const HANGS: Duration = Duration::from_millis(100);
/// Until a program that ended is started again.
const RESTART: Duration = Duration::from_secs(5);
/// A program that reads nothing for this long, while a picture waits, hangs. Slow
/// panels take less for a picture.
const PATIENCE: Duration = Duration::from_secs(60);
/// A program that ran this long worked, so its end is news. One that hangs from its
/// start on does not get that far.
const WORKED: Duration = Duration::from_secs(90);
/// What the program gets to show the last picture and to end.
const GOODBYE: Duration = Duration::from_secs(3);

#[derive(Default)]
struct State {
    /// The newest picture. A slow program misses those in between.
    picture: Vec<u8>,
    number: u64,
    stopping: bool,
    /// The program, and everything it started.
    group: Option<Pid>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits up to `time` for a change that `done` accepts.
    fn wait(&self, time: Duration, done: impl Fn(&State) -> bool) -> MutexGuard<'_, State> {
        let waited = self.changed.wait_timeout_while(self.state(), time, |s| !done(s));
        waited.unwrap_or_else(PoisonError::into_inner).0
    }
}

pub struct Program {
    size: (i32, i32),
    /// The start of a PPM file, and its pixels.
    picture: Vec<u8>,
    header: usize,
    changed: bool,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

fn start(command: &str) -> io::Result<Child> {
    Command::new("/bin/sh").args(["-c", command]).stdin(Stdio::piped()).process_group(0).spawn()
}

/// An error if the program ended.
fn still_runs(child: &mut Child) -> io::Result<()> {
    child.try_wait()?.map_or(Ok(()), |status| other(status.to_string()))
}

/// Hands over a picture, for as long as the program runs and goes on reading.
/// Something that it started can hold its input open after its end, so a full pipe
/// alone tells nothing.
fn hand_over(
    child: &mut Child,
    stdin: &mut ChildStdin,
    mut picture: &[u8],
    patience: Duration,
) -> io::Result<()> {
    let mut read_at = Instant::now();
    while !picture.is_empty() {
        match stdin.write(picture) {
            Ok(n) => {
                picture = &picture[n..];
                read_at = Instant::now();
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                still_runs(child)?;
                if read_at.elapsed() >= patience {
                    let seconds = patience.as_secs();
                    return other(format!("stopped, as it read nothing for {seconds} seconds"));
                }
                writable(&*stdin, HANGS);
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Hands over pictures until the program ends, or until all are shown and there
/// will be no more.
fn feed(child: &mut Child, shared: &Shared, patience: Duration) -> io::Result<()> {
    let mut stdin = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
    fcntl_setfl(&stdin, fcntl_getfl(&stdin)? | OFlags::NONBLOCK)?;
    let mut shown = 0;
    let mut picture = Vec::new();
    loop {
        {
            let state = shared.wait(CHECK, |s| s.stopping || s.number != shown);
            if state.number == shown {
                if state.stopping {
                    return Ok(());
                }
                drop(state);
                still_runs(child)?;
                continue;
            }
            shown = state.number;
            picture.clone_from(&state.picture);
        }
        hand_over(child, &mut stdin, &picture, patience)?;
    }
}

/// Waits for the end of the program, which it reached by itself or not.
fn end(mut child: Child, time: Duration) -> io::Result<ExitStatus> {
    let start = Instant::now();
    while start.elapsed() < time {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        sleep(Duration::from_millis(10));
    }
    let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
    child.wait()
}

/// Keeps the program running.
fn run(command: &str, shared: &Shared, patience: Duration) {
    let mut quiet = false;
    while !shared.state().stopping {
        let at = Instant::now();
        let result = start(command).and_then(|mut child| {
            shared.state().group = Some(Pid::from_child(&child));
            let result = feed(&mut child, shared, patience);
            let status = end(child, if result.is_ok() { GOODBYE } else { Duration::ZERO });
            shared.state().group = None;
            result.and(status.map(drop))
        });
        let state = shared.state();
        if state.stopping {
            return;
        }
        drop(state);
        if let Err(e) = result {
            if !quiet || at.elapsed() >= WORKED {
                error!("the command in [display] ended: {e}; starting it again");
            }
            quiet = true;
        }
        drop(shared.wait(RESTART, |s| s.stopping));
    }
}

impl Program {
    pub fn start(command: &str, size: (i32, i32)) -> io::Result<Program> {
        Program::start_with(command, size, PATIENCE)
    }

    fn start_with(command: &str, size: (i32, i32), patience: Duration) -> io::Result<Program> {
        let mut picture = ppm_header(size);
        let header = picture.len();
        picture.resize(header + size.0 as usize * size.1 as usize * 3, 0);
        let shared = Arc::new(Shared::default());
        let (command, with) = (command.to_owned(), shared.clone());
        let thread =
            Builder::new().name("display".into()).spawn(move || run(&command, &with, patience));
        let thread =
            thread.or_else(|e| other(format!("cannot start the display's thread: {e}")))?;
        Ok(Program { size, picture, header, changed: false, shared, thread: Some(thread) })
    }
}

impl Output for Program {
    fn size(&self) -> (i32, i32) {
        self.size
    }

    fn write(&mut self, area: &Area, rgba: &[u8]) -> io::Result<()> {
        let pixels = &mut self.picture[self.header..];
        let rows = pixels.chunks_exact_mut(self.size.0 as usize * 3).skip(area.y as usize);
        for (row, from) in rows.zip(rgba.chunks_exact(area.w as usize * 4)) {
            let to = row.chunks_exact_mut(3).skip(area.x as usize);
            for (to, pixel) in to.zip(from.chunks_exact(4)) {
                to.copy_from_slice(&pixel[..3]);
            }
        }
        self.changed = true;
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        if std::mem::take(&mut self.changed) {
            let mut state = self.shared.state();
            state.picture.clone_from(&self.picture);
            state.number += 1;
            self.shared.changed.notify_all();
        }
        Ok(())
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        self.shared.state().stopping = true;
        self.shared.changed.notify_all();
        let Some(thread) = self.thread.take() else { return };
        // It may wait in the middle of a picture that the program does not read. That ends
        // with the program, whoever else holds its input.
        let start = Instant::now();
        while !thread.is_finished() && start.elapsed() < 2 * GOODBYE {
            sleep(Duration::from_millis(10));
        }
        if let (false, Some(group)) = (thread.is_finished(), self.shared.state().group) {
            let _ = kill_process_group(group, Signal::KILL);
        }
        let _ = thread.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn file(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("mini-display-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    fn paint(program: &mut Program, area: Area, color: [u8; 3]) {
        let [r, g, b] = color;
        let pixels = [r, g, b, 0].repeat((area.w * area.h) as usize);
        program.write(&area, &pixels).unwrap();
        program.finish().unwrap();
    }

    fn read_when(path: &Path, done: impl Fn(&[u8]) -> bool) -> Vec<u8> {
        let start = Instant::now();
        loop {
            let bytes = std::fs::read(path).unwrap_or_default();
            if done(&bytes) {
                return bytes;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "{bytes:?}");
            sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn hands_over_whole_pictures() {
        let path = file("pictures");
        let mut program =
            Program::start(&format!("exec cat >'{}'", path.display()), (3, 2)).unwrap();
        paint(&mut program, Area::new(0, 0, 3, 2), [1, 2, 3]);
        let first = [b"P6\n3 2\n255\n".to_vec(), [1, 2, 3].repeat(6)].concat();
        assert_eq!(read_when(&path, |b| b.len() >= first.len()), first);
        // Nothing new: no picture. The last one arrives before the end.
        program.finish().unwrap();
        paint(&mut program, Area::new(2, 1, 1, 1), [9, 8, 7]);
        drop(program);
        let mut second = first.clone();
        let last = second.len() - 3;
        second[last..].copy_from_slice(&[9, 8, 7]);
        assert_eq!(std::fs::read(&path).unwrap(), [first, second].concat());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn starts_again_and_shows_the_same() {
        let path = file("again");
        let command = format!("head -c 14 >>'{}'", path.display());
        let mut program = Program::start(&command, (1, 1)).unwrap();
        paint(&mut program, Area::new(0, 0, 1, 1), [1, 2, 3]);
        let one = b"P6\n1 1\n255\n\x01\x02\x03";
        assert_eq!(read_when(&path, |b| b.len() >= 28), one.repeat(2));
        drop(program);
        std::fs::remove_file(path).unwrap();
    }

    fn count_starts(path: &Path, rest: &str, patience: Duration) -> Program {
        let command = format!("echo >>'{}'; {rest}", path.display());
        let mut program = Program::start_with(&command, (400, 400), patience).unwrap();
        paint(&mut program, Area::new(0, 0, 400, 400), [1, 2, 3]);
        program
    }

    /// The picture is larger than what a pipe holds.
    #[test]
    fn starts_again_when_nobody_reads() {
        let path = file("hangs");
        let program = count_starts(&path, "exec sleep 60", Duration::from_millis(200));
        read_when(&path, |b| b.len() >= 2);
        drop(program);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn starts_again_when_only_a_helper_is_left() {
        let path = file("helper");
        let program = count_starts(&path, "exec 3<&0; sleep 60 <&3 & exit 1", PATIENCE);
        read_when(&path, |b| b.len() >= 2);
        drop(program);
        std::fs::remove_file(path).unwrap();
    }

    /// What has a group of its own is not stopped, and holds the input.
    #[test]
    fn does_not_wait_for_what_left_the_group() {
        let path = file("left");
        let rest = "exec 3<&0; setsid sleep 30 <&3 >/dev/null 2>&1 & exec sleep 30";
        let program = count_starts(&path, rest, PATIENCE);
        read_when(&path, |b| !b.is_empty());
        let start = Instant::now();
        drop(program);
        assert!(start.elapsed() < Duration::from_secs(20));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn does_not_wait_for_a_program_that_hangs() {
        let mut program = Program::start("sleep 60 & sleep 60", (400, 400)).unwrap();
        paint(&mut program, Area::new(0, 0, 400, 400), [1, 2, 3]);
        let start = Instant::now();
        drop(program);
        assert!(start.elapsed() < Duration::from_secs(20));
    }
}
