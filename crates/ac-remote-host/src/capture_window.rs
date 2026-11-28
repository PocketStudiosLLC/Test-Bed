//! Capture of one window with Hyprland's `hyprland-toplevel-export-v1`, for
//! Float. The same two-slot API as the monitor capturer ([`crate::capture`]),
//! so the stream loop drives both alike. Copies wait for the window to
//! change, so a still window costs nothing.

use std::fs::File;
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use memmap2::MmapMut;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_buffer, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};

use crate::capture::{shm_to_pixel, BufferInfo, Captured, SlotState, SLOTS};

#[allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables, non_upper_case_globals, non_snake_case, unused_imports)]
#[allow(missing_docs, clippy::all)]
mod protocol {
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/hyprland-toplevel-export-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("protocols/hyprland-toplevel-export-v1.xml");
}

use protocol::hyprland_toplevel_export_frame_v1 as frame_v1;
use protocol::hyprland_toplevel_export_manager_v1 as manager_v1;

/// Hyprland sends `buffer_done`; should one never come, the offers so far
/// are taken after this long.
const NEGOTIATE_GRACE: Duration = Duration::from_millis(200);

struct ShmBuffer {
    info: BufferInfo,
    _file: File,
    map: MmapMut,
    pool: wl_shm_pool::WlShmPool,
    buffer: wl_buffer::WlBuffer,
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
    }
}

struct Slot {
    state: SlotState,
    frame: Option<frame_v1::HyprlandToplevelExportFrameV1>,
    offered: Vec<BufferInfo>,
    asked: Option<Instant>,
    buf: Option<ShmBuffer>,
    y_invert: bool,
    ready_us: u64,
}

impl Default for Slot {
    fn default() -> Self {
        Self { state: SlotState::Idle, frame: None, offered: vec![], asked: None, buf: None, y_invert: false, ready_us: 0 }
    }
}

struct State {
    shm: wl_shm::WlShm,
    manager: manager_v1::HyprlandToplevelExportManagerV1,
    slots: [Slot; SLOTS],
}

pub struct WindowCapturer {
    conn: Connection,
    queue: EventQueue<State>,
    qh: QueueHandle<State>,
    state: State,
    /// Hyprland's handle: the low 32 bits of the window's address.
    handle: u32,
}

impl WindowCapturer {
    pub fn open(window: u64) -> Result<Self> {
        let conn = Connection::connect_to_env().context("connecting to the Wayland compositor (WAYLAND_DISPLAY)")?;
        let (globals, queue) = registry_queue_init::<State>(&conn).context("reading Wayland globals")?;
        let qh = queue.handle();
        let shm = globals.bind::<wl_shm::WlShm, _, _>(&qh, 1..=1, ()).context("compositor lacks wl_shm")?;
        let manager = globals
            .bind::<manager_v1::HyprlandToplevelExportManagerV1, _, _>(&qh, 1..=1, ())
            .context("floating a window needs Hyprland's window capture (hyprland-toplevel-export)")?;
        let state = State { shm, manager, slots: Default::default() };
        Ok(Self { conn, queue, qh, state, handle: window as u32 })
    }

    pub fn slot_state(&self, slot: usize) -> SlotState {
        self.state.slots[slot].state
    }

    /// Start capturing the window's next (changed) frame into `slot`.
    pub fn request(&mut self, slot: usize, overlay_cursor: bool) -> Result<()> {
        let s = &mut self.state.slots[slot];
        if let Some(f) = s.frame.take() {
            f.destroy();
        }
        s.offered.clear();
        s.state = SlotState::Negotiating;
        s.asked = Some(Instant::now());
        s.frame = Some(self.state.manager.capture_toplevel(overlay_cursor as i32, self.handle, &self.qh, slot));
        self.conn.flush().context("Wayland flush")?;
        Ok(())
    }

    /// Process compositor events, waiting up to `timeout` for some.
    pub fn poll(&mut self, timeout: Duration) -> Result<()> {
        self.queue.dispatch_pending(&mut self.state)?;
        self.queue.flush()?;
        if let Some(guard) = self.queue.prepare_read() {
            let fd = guard.connection_fd();
            let mut fds = [rustix::event::PollFd::new(&fd, rustix::event::PollFlags::IN)];
            let ts = rustix::event::Timespec { tv_sec: timeout.as_secs() as _, tv_nsec: timeout.subsec_nanos() as _ };
            let n = match rustix::event::poll(&mut fds, Some(&ts)) {
                Ok(n) => n,
                Err(rustix::io::Errno::INTR) => 0,
                Err(e) => return Err(e.into()),
            };
            if n > 0 {
                guard.read().context("reading Wayland events")?;
            }
        }
        self.queue.dispatch_pending(&mut self.state)?;
        self.start_copies()
    }

    fn start_copies(&mut self) -> Result<()> {
        for s in self.state.slots.iter_mut() {
            if s.state == SlotState::Negotiating && !s.offered.is_empty() && s.asked.is_some_and(|t| t.elapsed() >= NEGOTIATE_GRACE) {
                s.state = SlotState::NeedCopy;
            }
            if s.state != SlotState::NeedCopy {
                continue;
            }
            let info = s.offered[0];
            if s.buf.as_ref().map(|b| b.info) != Some(info) {
                s.buf = Some(alloc(&self.state.shm, &self.qh, info)?);
            }
            let (Some(frame), Some(buf)) = (s.frame.as_ref(), s.buf.as_ref()) else { continue };
            // 0: wait for the window to change.
            frame.copy(&buf.buffer, 0);
            s.state = SlotState::Copying;
        }
        self.conn.flush()?;
        Ok(())
    }

    pub fn ready(&self, slot: usize) -> Option<Captured<'_>> {
        let s = &self.state.slots[slot];
        if s.state != SlotState::Ready {
            return None;
        }
        let b = s.buf.as_ref()?;
        let len = (b.info.stride * b.info.height) as usize;
        Some(Captured { info: b.info, data: &b.map[..len], y_invert: s.y_invert, ready_us: s.ready_us })
    }
}

fn alloc(shm: &wl_shm::WlShm, qh: &QueueHandle<State>, info: BufferInfo) -> Result<ShmBuffer> {
    if info.width == 0 || info.height == 0 {
        bail!("the window has no size");
    }
    let size = (info.stride * info.height) as usize;
    let fd = rustix::fs::memfd_create("test-bed-window", rustix::fs::MemfdFlags::CLOEXEC)?;
    let file = File::from(fd);
    file.set_len(size as u64)?;
    let map = unsafe { MmapMut::map_mut(&file)? };
    let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
    let buffer = pool.create_buffer(0, info.width as i32, info.height as i32, info.stride as i32, info.format, qh, ());
    Ok(ShmBuffer { info, _file: file, map, pool, buffer })
}

impl Dispatch<frame_v1::HyprlandToplevelExportFrameV1, usize> for State {
    fn event(
        state: &mut Self,
        frame: &frame_v1::HyprlandToplevelExportFrameV1,
        event: frame_v1::Event,
        slot: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let s = &mut state.slots[*slot];
        if s.frame.as_ref() != Some(frame) {
            return;
        }
        match event {
            frame_v1::Event::Buffer { format, width, height, stride } => {
                if s.state != SlotState::Negotiating {
                    return;
                }
                if let WEnum::Value(f) = format {
                    if shm_to_pixel(f).is_some() {
                        let info = BufferInfo { format: f, width, height, stride };
                        if f == wl_shm::Format::Xrgb8888 {
                            s.offered.insert(0, info);
                        } else {
                            s.offered.push(info);
                        }
                    }
                }
            }
            frame_v1::Event::BufferDone => {
                if s.state == SlotState::Negotiating {
                    s.state = if s.offered.is_empty() { SlotState::Failed } else { SlotState::NeedCopy };
                }
            }
            frame_v1::Event::Flags { flags } => {
                s.y_invert = matches!(flags, WEnum::Value(f) if f.contains(frame_v1::Flags::YInvert));
            }
            frame_v1::Event::Ready { .. } => {
                s.state = SlotState::Ready;
                s.ready_us = ac_remote::clock::now_us();
                if let Some(f) = s.frame.take() {
                    f.destroy();
                }
            }
            frame_v1::Event::Failed => {
                s.state = SlotState::Failed;
                if let Some(f) = s.frame.take() {
                    f.destroy();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

macro_rules! ignore_events {
    ($($t:ty),*) => {$(
        impl Dispatch<$t, ()> for State {
            fn event(_: &mut Self, _: &$t, _: <$t as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer, manager_v1::HyprlandToplevelExportManagerV1);
