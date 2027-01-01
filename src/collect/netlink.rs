//! Questions to the kernel over netlink. Everything that comes back is read
//! with checked lengths, so a message that makes no sense gives no values.
//!
//! The few questions of this program need two kinds of messages. The numbers and sizes are
//! those of the kernel's headers, and fuzzing looks for what the lengths could break.
use linux_raw_sys::netlink as raw;
use rustix::io::Errno;
use rustix::net::{
    AddressFamily, Protocol, RecvFlags, SendFlags, SocketFlags, SocketType, recv, send,
    socket_with, sockopt,
};
use std::io;
use std::os::fd::OwnedFd;
use std::time::Duration;

const REQUEST: u16 = raw::NLM_F_REQUEST as u16;
/// Asks for all objects instead of one.
pub const DUMP: u16 = raw::NLM_F_DUMP as u16;
const ERROR: u16 = raw::NLMSG_ERROR as u16;
const DONE: u16 = raw::NLMSG_DONE as u16;
const HEADER: usize = size_of::<raw::nlmsghdr>();

pub struct Netlink {
    socket: OwnedFd,
    buffer: Vec<u8>,
}

/// Messages and attributes start at multiples of four.
fn align(n: usize) -> usize {
    n.next_multiple_of(4)
}

pub fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

pub fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// The type and contents of each message.
pub fn messages(mut bytes: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let len = u32_at(bytes, 0)? as usize;
        let kind = u16_at(bytes, 4)?;
        let body = bytes.get(HEADER..len)?;
        bytes = bytes.get(align(len)..).unwrap_or_default();
        Some((kind, body))
    })
}

/// The type and value of each attribute, from `start` on.
pub fn attributes(message: &[u8], start: usize) -> impl Iterator<Item = (u16, &[u8])> {
    let mut bytes = message.get(start..).unwrap_or_default();
    std::iter::from_fn(move || {
        let len = usize::from(u16_at(bytes, 0)?);
        // The two highest bits are flags.
        let kind = u16_at(bytes, 2)? & raw::NLA_TYPE_MASK as u16;
        let value = bytes.get(4..len)?;
        bytes = bytes.get(align(len)..).unwrap_or_default();
        Some((kind, value))
    })
}

/// The text of an attribute, up to its zero byte.
pub fn text(value: &[u8]) -> String {
    let end = value.iter().position(|b| *b == 0).unwrap_or(value.len());
    String::from_utf8_lossy(&value[..end]).into_owned()
}

pub fn attribute(kind: u16, value: &[u8]) -> Vec<u8> {
    let len = 4 + value.len();
    let mut out = Vec::with_capacity(align(len));
    out.extend((len as u16).to_ne_bytes());
    out.extend(kind.to_ne_bytes());
    out.extend(value);
    out.resize(align(len), 0);
    out
}

impl Netlink {
    /// Without a protocol, it is that for links, addresses and routes.
    pub fn open(protocol: Option<Protocol>) -> io::Result<Netlink> {
        let kind = SocketType::RAW;
        let flags = SocketFlags::CLOEXEC;
        let socket = socket_with(AddressFamily::NETLINK, kind, flags, protocol)?;
        let timeout = Some(Duration::from_secs(1));
        sockopt::set_socket_timeout(&socket, sockopt::Timeout::Recv, timeout)?;
        Ok(Netlink { socket, buffer: vec![0; 32768] })
    }

    /// Sends a request and calls `each` with the type and contents of every
    /// message of the answer.
    pub fn ask(
        &mut self,
        kind: u16,
        flags: u16,
        body: &[u8],
        mut each: impl FnMut(u16, &[u8]),
    ) -> io::Result<()> {
        let mut request = Vec::with_capacity(HEADER + body.len());
        request.extend(((HEADER + body.len()) as u32).to_ne_bytes());
        request.extend(kind.to_ne_bytes());
        request.extend((REQUEST | flags).to_ne_bytes());
        request.extend([0; 8]); // sequence number and sender
        request.extend(body);
        send(&self.socket, &request, SendFlags::empty())?;
        loop {
            let n = match recv(&self.socket, &mut self.buffer[..], RecvFlags::empty()) {
                Err(Errno::INTR) => continue,
                other => other?.0,
            };
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            for (kind, body) in messages(&self.buffer[..n]) {
                match kind {
                    DONE => return Ok(()),
                    ERROR => {
                        // The kernel tells it as a negative number.
                        let code = u32_at(body, 0).unwrap_or_default().wrapping_neg();
                        return Err(io::Error::from_raw_os_error(code as i32));
                    }
                    _ => each(kind, body),
                }
            }
            if flags & DUMP == 0 {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_attributes() {
        let mut bytes = attribute(3, b"eth0\0");
        bytes.extend(attribute(4, &7u32.to_ne_bytes()));
        let got: Vec<_> = attributes(&bytes, 0).collect();
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].0, text(got[0].1).as_str()), (3, "eth0"));
        assert_eq!((got[1].0, u32_at(got[1].1, 0)), (4, Some(7)));
        // Cut short, or with a length that cannot be.
        assert_eq!(attributes(&bytes[..6], 0).count(), 0);
        assert_eq!(attributes(&[0; 64], 0).count(), 0);
        assert_eq!(attributes(&[255; 64], 0).count(), 0);
        assert_eq!(attributes(&bytes, 99).count(), 0);
        assert_eq!(messages(&[0; 64]).count(), 0);
    }
}
