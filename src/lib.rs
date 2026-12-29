//! A status display daemon for small screens. `src/main.rs` is the command line.
#[macro_use]
mod log;
pub use log::message as log_message;

pub mod app;
pub mod collect;
pub mod config;
pub mod control;
pub mod display;
pub mod files;
pub mod icons;
pub mod input;
pub mod live;
pub mod look;
pub mod metrics;
mod process;
pub mod screen;
pub mod settings;
pub mod ui;
pub mod words;

/// Where the defaults and fonts are installed.
pub const DATA_DIR: &str = match option_env!("MD_DATADIR") {
    Some(dir) => dir,
    None => "/usr/share/mini-display",
};
