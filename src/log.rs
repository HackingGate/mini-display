//! Messages go to stderr with a syslog priority prefix, which journald reads.
use std::io::Write;
use std::sync::OnceLock;

pub fn message(priority: u8, text: &str) {
    static TO_JOURNAL: OnceLock<bool> = OnceLock::new();
    let journal = *TO_JOURNAL.get_or_init(|| std::env::var_os("JOURNAL_STREAM").is_some());
    let line = match priority {
        _ if journal => format!("<{priority}>{text}\n"),
        0..=3 => format!("error: {text}\n"),
        4 => format!("warning: {text}\n"),
        _ => format!("{text}\n"),
    };
    // Nobody is left to tell when stderr is closed.
    let _ = std::io::stderr().write_all(line.as_bytes());
}

#[macro_export]
macro_rules! error { ($($t:tt)*) => { $crate::log_message(3, &format!($($t)*)) } }
#[macro_export]
macro_rules! warning { ($($t:tt)*) => { $crate::log_message(4, &format!($($t)*)) } }
#[macro_export]
macro_rules! info { ($($t:tt)*) => { $crate::log_message(6, &format!($($t)*)) } }
