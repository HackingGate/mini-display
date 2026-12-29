//! Input devices of the kernel, which supply the keys.
use crate::config::KEY_MAX;
use evdev::raw_stream::RawDevice;
use evdev::{EventType, KeyCode};
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, BorrowedFd};

pub struct Device(RawDevice);

impl Device {
    pub fn open(path: &str) -> io::Result<Device> {
        RawDevice::open(path).map(Device)
    }

    /// Whether it has one of the keys that are `wanted`.
    pub fn has(&self, wanted: impl Fn(u16) -> bool) -> bool {
        self.0.supported_keys().is_some_and(|keys| keys.iter().any(|key| wanted(key.code())))
    }

    /// Keeps the keys from other programs.
    pub fn grab(&mut self) -> io::Result<()> {
        self.0.grab()
    }

    /// Hands the code and the value of each key that changed to `found`. An error
    /// means that the device is gone.
    pub fn read(&mut self, mut found: impl FnMut(u16, i32)) -> io::Result<()> {
        match self.0.fetch_events() {
            Ok(events) => {
                for event in events.filter(|event| event.event_type() == EventType::KEY) {
                    found(event.code(), event.value());
                }
                Ok(())
            }
            Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

impl AsFd for Device {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// The code of a key with a name such as KEY_POWER.
pub fn code_of(name: &str) -> Option<u16> {
    name.parse::<KeyCode>().ok().map(|key| key.code()).filter(|code| *code <= KEY_MAX)
}
