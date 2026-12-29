//! Stands for `device.rs` in a program that was built without input-evdev.
use std::io;
use std::os::fd::{AsFd, BorrowedFd};

/// There is none.
pub enum Device {}

impl Device {
    pub fn open(_: &str) -> io::Result<Device> {
        Err(io::Error::other("this program was built without input-evdev"))
    }

    pub fn has(&self, _: impl Fn(u16) -> bool) -> bool {
        match *self {}
    }

    pub fn grab(&mut self) -> io::Result<()> {
        match *self {}
    }

    pub fn read(&mut self, _: impl FnMut(u16, i32)) -> io::Result<()> {
        match *self {}
    }
}

impl AsFd for Device {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match *self {}
    }
}

/// Only the numbers of keys are known.
pub fn code_of(_: &str) -> Option<u16> {
    None
}
