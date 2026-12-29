//! Displays that the kernel drives through DRM.
use super::{Output, is_small, other};
use crate::ui::Area;
use drm::buffer::{Buffer, DrmFourcc};
use drm::control::connector::{self, Interface};
use drm::control::dumbbuffer::DumbBuffer;
use drm::control::{ClipRect, Device as Control, Mode, ResourceHandles, crtc, framebuffer};
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};

struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
impl drm::Device for Card {}
impl Control for Card {}

impl Card {
    /// Whether this program may change what the card shows. Opening the card
    /// allowed that already, unless another program was first.
    fn is_master(&self) -> bool {
        use drm::Device;
        self.acquire_master_lock().is_ok()
    }

    /// Something that can feed the connector.
    fn crtc(&self, all: &ResourceHandles, connector: &connector::Info) -> Option<crtc::Handle> {
        let encoder = |handle| self.get_encoder(handle).ok();
        let current = connector.current_encoder().and_then(encoder).and_then(|e| e.crtc());
        current.or_else(|| {
            let encoders = connector.encoders().iter().filter_map(|e| encoder(*e));
            encoders.flat_map(|e| all.filter_crtcs(e.possible_crtcs())).next()
        })
    }
}

/// A connected display that is not in use yet.
pub struct Found {
    card: Card,
    path: String,
    connector: connector::Info,
    mode: Mode,
}

fn fits(connector: &connector::Info, name: Option<&str>, most: Option<u64>) -> Option<Mode> {
    let mode = *connector.modes().first()?;
    let full = || format!("{}-{}", connector.interface().as_str(), connector.interface_id());
    let (w, h) = mode.size();
    let right = connector.state() == connector::State::Connected
        && name.is_none_or(|name| name == full())
        && most.is_none_or(|most| is_small(w.into(), h.into(), most));
    right.then_some(mode)
}

/// The first connected display: on `device`, at a connector of that name, and
/// with at most so many pixels, if given. Without one, the reason if it is known.
pub fn find(
    device: Option<&str>,
    name: Option<&str>,
    most: Option<u64>,
) -> Result<Found, Option<String>> {
    let mut reason = None;
    let paths = match device {
        Some(device) => vec![device.to_owned()],
        None => super::devices("/dev/dri", "card"),
    };
    for path in paths {
        let card = match File::options().read(true).write(true).open(&path) {
            Ok(file) => Card(file),
            Err(e) => {
                if device.is_some() {
                    reason = Some(format!("cannot open {path}: {e}"));
                }
                continue;
            }
        };
        // A GPU without outputs has no resources.
        let Ok(all) = card.resource_handles() else { continue };
        let connectors = all.connectors().iter().filter_map(|c| card.get_connector(*c, true).ok());
        let found = { connectors }.find_map(|c| fits(&c, name, most).map(|mode| (c, mode)));
        let Some((connector, mode)) = found else { continue };
        if !card.is_master() {
            reason = Some(format!("another program shows something on {path}"));
            continue;
        }
        return Ok(Found { card, path, connector, mode });
    }
    Err(reason)
}

impl Found {
    pub fn is_external(&self) -> bool {
        // Small OLEDs have an unknown connector.
        !matches!(
            self.connector.interface(),
            Interface::DSI
                | Interface::DPI
                | Interface::SPI
                | Interface::LVDS
                | Interface::EmbeddedDisplayPort
                | Interface::Unknown
        )
    }

    pub fn start(self) -> io::Result<Drm> {
        let path = self.path.clone();
        self.set_mode().or_else(|e| other(format!("cannot use the DRM display on {path}: {e}")))
    }

    fn set_mode(self) -> io::Result<Drm> {
        let Found { card, connector, mode, .. } = self;
        let crtc = card.crtc(&card.resource_handles()?, &connector);
        let crtc = crtc.ok_or_else(|| io::Error::other("nothing can feed the connector"))?;
        let (w, h) = mode.size();
        let buffer = card.create_dumb_buffer((w.into(), h.into()), DrmFourcc::Xrgb8888, 32)?;
        let shown = card.add_framebuffer(&buffer, 24, 32)?;
        card.set_crtc(crtc, Some(shown), (0, 0), &[connector.handle()], Some(mode))?;
        Ok(Drm { card, buffer, shown, written: None, size: (w.into(), h.into()) })
    }
}

pub struct Drm {
    card: Card,
    buffer: DumbBuffer,
    shown: framebuffer::Handle,
    /// Since the last `finish`.
    written: Option<Area>,
    size: (i32, i32),
}

impl Output for Drm {
    fn size(&self) -> (i32, i32) {
        self.size
    }

    fn write(&mut self, area: &Area, rgba: &[u8]) -> io::Result<()> {
        let pitch = self.buffer.pitch() as usize;
        let mut memory = self.card.map_dumb_buffer(&mut self.buffer)?;
        let rows = memory.chunks_exact_mut(pitch).skip(area.y as usize);
        for (row, from) in rows.zip(rgba.chunks_exact(area.w as usize * 4)) {
            let to = row.chunks_exact_mut(4).skip(area.x as usize);
            for (to, p) in to.zip(from.chunks_exact(4)) {
                to.copy_from_slice(&u32::from_be_bytes([0, p[0], p[1], p[2]]).to_le_bytes());
            }
        }
        self.written = Some(self.written.map_or(*area, |a| a.around(area)));
        Ok(())
    }

    /// Panels with memory of their own need to be told what is new; others do
    /// not know this call.
    fn finish(&mut self) -> io::Result<()> {
        if let Some(a) = self.written.take() {
            let clip = ClipRect::new(a.x as u16, a.y as u16, a.right() as u16, a.bottom() as u16);
            match self.card.dirty_framebuffer(self.shown, &[clip]) {
                Err(e) if e.kind() != io::ErrorKind::Unsupported => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }
}
