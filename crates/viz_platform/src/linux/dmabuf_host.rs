//! The browser's side of a Wayland window a GPU process draws (Chromium's
//! `WaylandBufferManagerHost` and `WaylandZwpLinuxDmabuf`): the
//! compositor's dmabuf feedback, read once as the window opens, says which
//! GPU it composites on and what layouts of XRGB8888 it takes from it; each
//! buffer the GPU process shares is checked, made a `wl_buffer`
//! (`zwp_linux_buffer_params_v1.create_immed`) and shown on the window's
//! content subsurface as it is presented; the compositor's
//! `wl_buffer.release` goes back to the GPU process.
//!
//! What the GPU process says of a buffer isn't trusted: a buffer the
//! compositor would refuse ends the connection, the window host's with
//! it, so each is checked first, and one that fails is the GPU process's
//! bad message. Its calls come on the browser's IO thread as the messages
//! are read; the window host's on the UI thread.

use std::collections::HashMap;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::{Arc, Mutex, MutexGuard};

use gfx::{Color, Size};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::{
    self, ZwpLinuxBufferParamsV1,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_feedback_v1::{
    self, ZwpLinuxDmabufFeedbackV1,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;

use super::dmabuf::{CompositorFormats, MAX_BUFFERS};
use super::vsync::WaylandVSyncSource;
use super::vulkan::DmabufPlane;
use super::wayland::{
    Events, SubsurfaceTree, WaylandShared, WaylandWindowExtent, feedback_due, make_subsurface_tree,
    viewport_extent,
};
use crate::presenter::NativeWindowHandles;

/// DRM's XRGB8888 (`XR24`): B8G8R8A8 in memory, the alpha not used.
pub(crate) const DRM_FORMAT_XRGB8888: u32 = u32::from_le_bytes(*b"XR24");

/// `DRM_FORMAT_MOD_INVALID`: the driver's own layout.
const INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// `DMA_BUF_MAGIC`, the file system a dmabuf's descriptor is of.
const DMA_BUF_MAGIC: i128 = 0x444d_4142;

/// The most planes `zwp_linux_buffer_params_v1` takes.
const MAX_PLANES: usize = 4;

/// The most of the format table read: what its `u16` indices reach.
const MAX_FORMAT_TABLE_ENTRIES: usize = 1 << 16;

/// A format table's entry: `u32` format, `u32` padding, `u64` modifier.
const FORMAT_TABLE_ENTRY: usize = 16;

/// The compositor's default dmabuf feedback, as its events come.
#[derive(Debug, Default)]
pub(crate) struct FeedbackReader {
    /// The format table: (format, modifier) by index.
    table: Vec<(u32, u64)>,
    main_device: Option<u64>,
    /// The tranche being read.
    tranche_device: Option<u64>,
    tranche: Vec<u16>,
    /// XRGB8888's layouts in the main device's tranches.
    modifiers: Vec<u64>,
    done: bool,
    error: Option<String>,
}

/// What the feedback said, once it was all there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Feedback {
    pub main_device: u64,
    pub modifiers: Vec<u64>,
}

impl FeedbackReader {
    fn tranche_done(&mut self) {
        let device = self.tranche_device.take();
        let indices = std::mem::take(&mut self.tranche);
        // Only what the compositor takes from the GPU it composites on, as
        // Chromium reads it.
        if device.is_none() || device != self.main_device {
            return;
        }
        for index in indices {
            if let Some((format, modifier)) = self.table.get(usize::from(index))
                && *format == DRM_FORMAT_XRGB8888
                && *modifier != INVALID
                && !self.modifiers.contains(modifier)
            {
                self.modifiers.push(*modifier);
            }
        }
    }

    /// What it said, if it is all there.
    pub(crate) fn finish(self) -> Result<Feedback, String> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if !self.done {
            return Err("the compositor sent no dmabuf feedback".to_owned());
        }
        let main_device = self
            .main_device
            .ok_or("the compositor's dmabuf feedback has no main device")?;
        Ok(Feedback {
            main_device,
            modifiers: self.modifiers,
        })
    }
}

/// A `dev_t`, as the protocol's arrays carry one: native-endian, 8 bytes.
pub(crate) fn dev_from_bytes(bytes: &[u8]) -> Option<u64> {
    Some(u64::from_ne_bytes(bytes.try_into().ok()?))
}

/// A tranche's indices into the format table: native-endian `u16`s.
pub(crate) fn indices_from_bytes(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_ne_bytes(*pair))
        .collect()
}

/// A format table's entries, as many as `bytes` holds whole.
pub(crate) fn format_table_from_bytes(bytes: &[u8]) -> Vec<(u32, u64)> {
    bytes
        .as_chunks::<FORMAT_TABLE_ENTRY>()
        .0
        .iter()
        .filter_map(|entry| {
            let format = u32::from_ne_bytes(*entry.first_chunk::<4>()?);
            let modifier = u64::from_ne_bytes(*entry.last_chunk::<8>()?);
            Some((format, modifier))
        })
        .collect()
}

/// Reads the first `size` bytes of the format table `fd` is (as far as
/// its indices reach), with `pread`: the table is shared memory the
/// compositor may write to, which a mapping would let change under us.
fn read_format_table(fd: &OwnedFd, size: u32) -> Result<Vec<(u32, u64)>, String> {
    let len = usize::try_from(size)
        .unwrap_or(usize::MAX)
        .min(MAX_FORMAT_TABLE_ENTRIES.saturating_mul(FORMAT_TABLE_ENTRY));
    let mut bytes = vec![0u8; len];
    let mut read = 0usize;
    while let Some(rest) = bytes.get_mut(read..)
        && !rest.is_empty()
    {
        let offset = u64::try_from(read).unwrap_or(u64::MAX);
        match rustix::io::pread(fd, rest, offset) {
            Ok(0) => break,
            Ok(n) => read = read.saturating_add(n),
            Err(rustix::io::Errno::INTR) => {}
            Err(err) => return Err(format!("reading the dmabuf format table: {err}")),
        }
    }
    bytes.truncate(read);
    Ok(format_table_from_bytes(&bytes))
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for Events {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufFeedbackV1,
        event: zwp_linux_dmabuf_feedback_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let reader = &mut state.feedback;
        match event {
            zwp_linux_dmabuf_feedback_v1::Event::FormatTable { fd, size } => {
                match read_format_table(&fd, size) {
                    Ok(table) => reader.table = table,
                    Err(error) => reader.error = Some(error),
                }
            }
            zwp_linux_dmabuf_feedback_v1::Event::MainDevice { device } => {
                reader.main_device = dev_from_bytes(&device);
            }
            zwp_linux_dmabuf_feedback_v1::Event::TrancheTargetDevice { device } => {
                reader.tranche_device = dev_from_bytes(&device);
            }
            zwp_linux_dmabuf_feedback_v1::Event::TrancheFormats { indices } => {
                reader.tranche.extend(indices_from_bytes(&indices));
            }
            zwp_linux_dmabuf_feedback_v1::Event::TrancheDone => reader.tranche_done(),
            zwp_linux_dmabuf_feedback_v1::Event::Done => reader.done = true,
            // Scanout or not: what is composited is all the same here.
            _ => {}
        }
    }
}

delegate_noop!(Events: ignore ZwpLinuxDmabufV1);
delegate_noop!(Events: ignore ZwpLinuxBufferParamsV1);

/// Where the compositor's releases of the GPU process's buffers go: to the
/// GPU process that draws the window now, which `generation` is.
#[derive(Default)]
struct ReleaseTo {
    generation: u64,
    to: Option<Box<dyn Fn(u32) + Send + Sync>>,
}

impl ReleaseTo {
    /// Buffer `id` of GPU process `generation` came back: to it, if it
    /// still draws the window. One of a GPU process gone goes nowhere: the
    /// one after may have a buffer by that number, which the compositor
    /// still has.
    fn release(&self, generation: u64, id: u32) {
        if self.generation == generation
            && let Some(to) = &self.to
        {
            to(id);
        }
    }
}

/// A `wl_buffer` of a GPU process's: which it is, and where its release
/// goes. Shared (`Arc` and a lock) with the host, which changes where the
/// releases go on the UI thread as a GPU process starts, and with every
/// buffer, whose release the VSync worker hears.
pub(crate) struct BufferData {
    generation: u64,
    id: u32,
    released: Arc<Mutex<ReleaseTo>>,
}

impl Dispatch<WlBuffer, BufferData> for Events {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        event: wl_buffer::Event,
        data: &BufferData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            data.released
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .release(data.generation, data.id);
        }
    }
}

/// Checks a buffer a GPU process says it made is one the compositor takes
/// (the checks wlroots makes, which mutter doesn't, and the modifier in
/// `modifiers`, what the GPU process was told it may use): `size` within
/// `max_size`, 1 to 4 planes, each in the dmabuf's `dmabuf_len` bytes, the
/// first whole.
pub(crate) fn check_buffer(
    size: Size,
    modifier: u64,
    planes: &[DmabufPlane],
    modifiers: &[u64],
    max_size: u32,
    dmabuf_len: u64,
) -> Result<(), String> {
    if size.width == 0 || size.height == 0 || size.width > max_size || size.height > max_size {
        return Err(format!("a buffer of {size:?}"));
    }
    if !modifiers.contains(&modifier) {
        return Err(format!(
            "a buffer in a layout it wasn't given ({modifier:#x})"
        ));
    }
    if planes.is_empty() || planes.len() > MAX_PLANES {
        return Err(format!("a buffer of {} planes", planes.len()));
    }
    for plane in planes {
        let end = u64::from(plane.offset).checked_add(u64::from(plane.stride));
        if plane.stride == 0 || end.is_none_or(|end| end > dmabuf_len) {
            return Err(format!(
                "a plane past its buffer ({plane:?} of {dmabuf_len} bytes)"
            ));
        }
    }
    let first_end = planes.first().and_then(|first| {
        u64::from(first.stride)
            .checked_mul(u64::from(size.height))
            .and_then(|bytes| bytes.checked_add(u64::from(first.offset)))
    });
    if first_end.is_none_or(|end| end > dmabuf_len) {
        return Err(format!(
            "a first plane past its buffer ({size:?}, {:?} of {dmabuf_len} bytes)",
            planes.first()
        ));
    }
    Ok(())
}

/// How many bytes `fd` is, if it is a dmabuf: an error for any other file.
fn dmabuf_len(fd: &OwnedFd) -> Result<u64, String> {
    let filesystem = rustix::fs::fstatfs(fd).map_err(|e| format!("fstatfs: {e}"))?;
    if i128::from(filesystem.f_type) != DMA_BUF_MAGIC {
        return Err(format!(
            "a buffer that isn't a dmabuf (a file of {:#x}'s)",
            filesystem.f_type
        ));
    }
    rustix::fs::seek(fd, rustix::fs::SeekFrom::End(0))
        .map_err(|e| format!("a dmabuf whose size isn't known: {e}"))
}

/// A GPU process's buffer, as a `wl_buffer`.
struct HostBuffer {
    buffer: WlBuffer,
    size: Size,
    /// The GPU process destroyed it, or is gone: it goes as soon as it
    /// isn't the one shown.
    doomed: bool,
}

/// What the host keeps while the window is open.
struct HostState {
    tree: SubsurfaceTree,
    dmabuf: ZwpLinuxDmabufV1,
    extent: WaylandWindowExtent,
    /// What the GPU process was told it may lay buffers out in.
    modifiers: Vec<u64>,
    max_size: u32,
    /// The GPU process that draws the window now.
    generation: u64,
    /// Every GPU process's buffers there are, by its generation and number.
    buffers: HashMap<(u64, u32), HostBuffer>,
    /// The one on the content surface.
    attached: Option<(u64, u32)>,
    background_color: Color,
    /// The backdrop on the host's surface isn't `background_color` yet.
    bg_dirty: bool,
    /// A buffer has been shown: the host's surface has been committed with
    /// the backdrop, after the content.
    presented: bool,
    presents_until_feedback: u32,
}

impl HostState {
    fn commit_parent(&mut self) {
        let replaced = if self.bg_dirty {
            self.bg_dirty = false;
            self.tree.attach_backdrop(self.background_color)
        } else {
            None
        };
        self.tree.parent.commit();
        if let Some(replaced) = replaced {
            replaced.destroy();
        }
    }

    /// Destroys the doomed buffers that aren't shown.
    fn destroy_doomed(&mut self) {
        let attached = self.attached;
        self.buffers.retain(|key, buffer| {
            let keep = !buffer.doomed || Some(*key) == attached;
            if !keep {
                buffer.buffer.destroy();
            }
            keep
        });
    }

    /// The live (not doomed) buffer `id` of the GPU process that draws now.
    fn live(&self, id: u32) -> Option<&HostBuffer> {
        self.buffers
            .get(&(self.generation, id))
            .filter(|buffer| !buffer.doomed)
    }
}

impl Drop for HostState {
    fn drop(&mut self) {
        for buffer in self.buffers.values() {
            buffer.buffer.destroy();
        }
        self.dmabuf.destroy();
        // The tree goes after, and flushes it all.
    }
}

/// The browser's side of a GPU process's buffers for a Wayland window
/// (Chromium's `WaylandBufferManagerHost`). Shared (`Arc` and a lock):
/// the browser's IO thread shows the buffers as the GPU process's messages
/// come, the UI thread changes the backdrop and closes it before the
/// window goes.
#[derive(Clone)]
pub struct DmabufHost(Arc<Host>);

struct Host {
    /// `None` once closed: nothing is sent the compositor after.
    state: Mutex<Option<HostState>>,
    released: Arc<Mutex<ReleaseTo>>,
}

impl DmabufHost {
    fn state(&self) -> MutexGuard<'_, Option<HostState>> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The GPU process the buffers come from: only these layouts, of those
    /// the compositor takes (what it was told).
    pub fn accept_modifiers(&self, modifiers: &[u64]) {
        if let Some(state) = &mut *self.state() {
            state.modifiers.retain(|m| modifiers.contains(m));
        }
    }

    /// A GPU process draws the window from now on, whose buffers'
    /// releases go to `released` (from the thread that reads the
    /// compositor's events): its generation, which its messages come with.
    /// The buffers of the one before go, as soon as they aren't shown.
    pub fn connect(&self, released: Box<dyn Fn(u32) + Send + Sync>) -> u64 {
        let generation = {
            let mut to = self.0.released.lock().unwrap_or_else(|e| e.into_inner());
            to.generation = to.generation.saturating_add(1);
            to.to = Some(released);
            to.generation
        };
        if let Some(state) = &mut *self.state() {
            state.generation = generation;
            for buffer in state.buffers.values_mut() {
                buffer.doomed = true;
            }
            state.destroy_doomed();
            state.tree.shared.flush();
        }
        generation
    }

    /// GPU process `generation` made buffer `id`: `size` pixels in
    /// `dmabuf`, laid out as `modifier` says in `planes`. An error if it
    /// isn't one the compositor takes, or the number is taken, or it has
    /// too many: a bad message. One of a GPU process gone, or after the
    /// window closed, is let go of.
    pub fn create_buffer(
        &self,
        generation: u64,
        id: u32,
        dmabuf: OwnedFd,
        size: Size,
        modifier: u64,
        planes: &[DmabufPlane],
    ) -> Result<(), String> {
        let mut state = self.state();
        let Some(state) = state.as_mut().filter(|s| s.generation == generation) else {
            return Ok(());
        };
        if state.buffers.contains_key(&(generation, id)) {
            return Err(format!("buffer {id} made twice"));
        }
        let live = state
            .buffers
            .iter()
            .filter(|((g, _), b)| *g == generation && !b.doomed)
            .count();
        if live >= MAX_BUFFERS {
            return Err(format!("more than {MAX_BUFFERS} buffers"));
        }
        check_buffer(
            size,
            modifier,
            planes,
            &state.modifiers,
            state.max_size,
            dmabuf_len(&dmabuf)?,
        )?;
        let (Ok(width), Ok(height)) = (i32::try_from(size.width), i32::try_from(size.height))
        else {
            return Err(format!("a buffer of {size:?}"));
        };
        let qh = &state.tree.shared.qh;
        let params = state.dmabuf.create_params(qh, ());
        let (high, low) = (
            u32::try_from(modifier >> 32).unwrap_or(u32::MAX),
            u32::try_from(modifier & 0xffff_ffff).unwrap_or(u32::MAX),
        );
        for (index, plane) in (0u32..).zip(planes) {
            params.add(dmabuf.as_fd(), index, plane.offset, plane.stride, high, low);
        }
        let buffer = params.create_immed(
            width,
            height,
            DRM_FORMAT_XRGB8888,
            zwp_linux_buffer_params_v1::Flags::empty(),
            qh,
            BufferData {
                generation,
                id,
                released: Arc::clone(&self.0.released),
            },
        );
        params.destroy();
        // The requests took copies of the descriptor: the browser's goes.
        drop(dmabuf);
        state.buffers.insert(
            (generation, id),
            HostBuffer {
                buffer,
                size,
                doomed: false,
            },
        );
        Ok(())
    }

    /// Shows GPU process `generation`'s buffer `id` on the content surface,
    /// at the window's scale and no bigger than the window. An error for
    /// one it hasn't (or has destroyed): a bad message.
    pub fn present(&self, generation: u64, id: u32) -> Result<(), String> {
        let mut state = self.state();
        let Some(state) = state.as_mut().filter(|s| s.generation == generation) else {
            return Ok(());
        };
        let Some(buffer) = state.live(id) else {
            return Err(format!("buffer {id} shown, which it hasn't"));
        };
        let size = buffer.size;
        let wl_buffer = buffer.buffer.clone();
        let extent = viewport_extent(size, state.extent.get());
        let shared = Arc::clone(&state.tree.shared);
        {
            let _commits = shared.commit.lock().unwrap_or_else(|e| e.into_inner());
            // For this commit, which attaches `buffer`.
            state.tree.set_viewport(extent);
            let (ask, left) = feedback_due(state.presents_until_feedback);
            state.presents_until_feedback = left;
            if ask {
                shared.request_feedback();
            }
            shared.content.attach(Some(&wl_buffer), 0, 0);
            shared
                .content
                .damage_buffer(0, 0, extent_i32(size.width), extent_i32(size.height));
            shared.content.commit();
            // After the content, so the window's new size never shows
            // before a frame that is clipped to it.
            state.commit_parent();
        }
        state.presented = true;
        state.attached = Some((generation, id));
        state.destroy_doomed();
        shared.flush();
        Ok(())
    }

    /// GPU process `generation` destroyed its buffer `id`: it goes as soon
    /// as it isn't shown. An error for one it hasn't: a bad message.
    pub fn destroy_buffer(&self, generation: u64, id: u32) -> Result<(), String> {
        let mut state = self.state();
        let Some(state) = state.as_mut().filter(|s| s.generation == generation) else {
            return Ok(());
        };
        match state.buffers.get_mut(&(generation, id)) {
            Some(buffer) if !buffer.doomed => buffer.doomed = true,
            _ => return Err(format!("buffer {id} destroyed, which it hasn't")),
        }
        state.destroy_doomed();
        state.tree.shared.flush();
        Ok(())
    }

    /// The backdrop where the content doesn't reach is `color` now: at
    /// once if a buffer is shown, else with the first.
    pub fn set_background_color(&self, color: Color) {
        let mut state = self.state();
        let Some(state) = state.as_mut() else {
            return;
        };
        if color == state.background_color {
            return;
        }
        state.background_color = color;
        state.bg_dirty = true;
        // Before the first, the host's surface gets no buffer: the
        // compositor may not have configured it yet.
        if state.presented {
            state.commit_parent();
            state.tree.shared.flush();
        }
    }

    /// The buffers there are, by generation and number, in order.
    #[cfg(test)]
    pub(crate) fn buffers(&self) -> Vec<(u64, u32)> {
        let mut buffers: Vec<_> = self
            .state()
            .as_ref()
            .map(|state| state.buffers.keys().copied().collect())
            .unwrap_or_default();
        buffers.sort_unstable();
        buffers
    }

    /// The window goes: everything of it is let go of now, on this thread,
    /// before the window is; whatever the GPU process sends after is
    /// nothing.
    pub fn close(&self) {
        drop(self.state().take());
        self.0.released.lock().unwrap_or_else(|e| e.into_inner()).to = None;
    }
}

/// A size for the protocol's signed ones (never past `i32::MAX`).
fn extent_i32(pixels: u32) -> i32 {
    i32::try_from(pixels).unwrap_or(i32::MAX)
}

/// Logs the protocol error that ended `shared`'s connection, if one did
/// (whether it did): a GPU process's buffer the compositor couldn't take
/// says so, and how to do without. Machopo ends with the connection, its
/// window host's too.
pub(crate) fn log_protocol_error(shared: &WaylandShared) -> bool {
    let Some(error) = shared.conn.protocol_error() else {
        return false;
    };
    if error.object_interface == ZwpLinuxBufferParamsV1::interface().name {
        tracing::error!(
            code = error.code,
            "the window's compositor couldn't take a buffer the GPU process drew the window \
             into ({}), and ended the window; --in-process-gpu draws in machopo's own process",
            error.message
        );
    } else {
        tracing::error!(
            interface = error.object_interface,
            code = error.code,
            "the window's compositor ended the window: {}",
            error.message
        );
    }
    true
}

/// A Wayland window a GPU process draws: what shows its buffers, the
/// window's VSync, where the window host says how big the window is, and
/// what the compositor takes the buffers as (for the GPU process).
pub struct WaylandDmabufWindow {
    pub host: DmabufHost,
    pub vsync: WaylandVSyncSource,
    pub extent: WaylandWindowExtent,
    pub formats: CompositorFormats,
}

/// Puts a content subsurface under the Wayland window of `handles` for a
/// GPU process's buffers (at most `max_size` pixels a side), reads the
/// compositor's dmabuf feedback, and starts the window's VSync worker.
/// `size` is the window's in physical pixels and `window_scale` the scale
/// the compositor shows it at.
///
/// `Err` if the window isn't a Wayland one, or the compositor lacks what
/// [`create_wayland_window`](super::create_wayland_window) needs or
/// `zwp_linux_dmabuf_v1` version 4, or takes no XRGB8888 buffer from its
/// GPU. Nothing is left on the window's surface in that case.
///
/// Must be called on the UI thread while the window is alive; the window
/// must outlive the VSync source, and the host must be closed
/// ([`DmabufHost::close`]) before the window goes.
pub fn create_wayland_dmabuf_window(
    handles: NativeWindowHandles,
    size: Size,
    window_scale: f64,
    background_color: Color,
    max_size: u32,
) -> Result<WaylandDmabufWindow, String> {
    let (tree, mut queue, globals) = make_subsurface_tree(handles)?;
    let qh = queue.handle();
    let dmabuf = globals
        .bind::<ZwpLinuxDmabufV1, _, _>(&qh, 4..=4, ())
        .map_err(|err| format!("no zwp_linux_dmabuf_v1 version 4: {err}"))?;
    let extent = WaylandWindowExtent::new(size, window_scale);
    // From here its `Drop` undoes it all, should anything fail.
    let mut state = HostState {
        tree,
        dmabuf,
        extent: extent.clone(),
        modifiers: Vec::new(),
        max_size,
        generation: 0,
        buffers: HashMap::new(),
        attached: None,
        background_color,
        bg_dirty: true,
        presented: false,
        presents_until_feedback: 0,
    };
    let feedback = state.dmabuf.get_default_feedback(&qh, ());
    let mut events = Events::default();
    let read = queue.roundtrip(&mut events);
    // Only the first is read, as Chromium does: one the compositor sends
    // later (another GPU plugged in) changes nothing.
    feedback.destroy();
    read.map_err(|err| format!("reading the compositor's dmabuf feedback: {err}"))?;
    let feedback = std::mem::take(&mut events.feedback).finish()?;
    if feedback.modifiers.is_empty() {
        return Err("the compositor takes no XRGB8888 buffer from its GPU".to_owned());
    }
    state.modifiers.clone_from(&feedback.modifiers);
    let formats = CompositorFormats {
        pci_bus_id: device_name(feedback.main_device),
        modifiers: feedback.modifiers,
    };
    let shared = Arc::clone(&state.tree.shared);
    let vsync = WaylandVSyncSource::start(queue, Arc::clone(&shared))?;
    shared.flush();
    Ok(WaylandDmabufWindow {
        host: DmabufHost(Arc::new(Host {
            state: Mutex::new(Some(state)),
            released: Arc::new(Mutex::new(ReleaseTo::default())),
        })),
        vsync,
        extent,
        formats,
    })
}

/// The name sysfs gives the device of DRM's character device `dev`: for a
/// GPU on PCI its address, `domain:bus:device.function`.
fn device_name(dev: u64) -> Option<String> {
    let link = format!(
        "/sys/dev/char/{}:{}/device",
        rustix::fs::major(dev),
        rustix::fs::minor(dev)
    );
    let target = std::fs::read_link(&link)
        .map_err(|err| tracing::debug!(%err, link, "viz_platform: the compositor's GPU"))
        .ok()?;
    target.file_name()?.to_str().map(str::to_owned)
}

/// What a session lacks for a window of machopo's, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaylandLack {
    /// The window's content subsurface, whatever draws it: there is no
    /// Wayland compositor (an X11 window), or it lacks `wl_subcompositor`,
    /// `wp_viewporter` or `wp_single_pixel_buffer_manager_v1`.
    Subsurface(String),
    /// What shows a GPU process's buffers: Linux before 6.0 (no sync_file
    /// in and out of a dmabuf), or a compositor without
    /// `zwp_linux_dmabuf_v1` version 4.
    Dmabuf(String),
}

/// What the session's Wayland compositor and the kernel lack for a window
/// of machopo's, if anything ([`WaylandLack`]). Opens a connection of its
/// own for the while.
pub fn wayland_window_supported() -> Result<(), WaylandLack> {
    let conn = Connection::connect_to_env().map_err(|err| {
        WaylandLack::Subsurface(format!(
            "no Wayland compositor (an X11 window can't): {err}"
        ))
    })?;
    let (globals, _queue) = wayland_client::globals::registry_queue_init::<Events>(&conn)
        .map_err(|err| WaylandLack::Subsurface(format!("reading the Wayland registry: {err}")))?;
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map_err(|err| WaylandLack::Dmabuf(format!("the kernel's version: {err}")))?;
    globals.contents().with_list(|list| {
        window_lack(
            |interface| {
                list.iter()
                    .filter(|global| global.interface == interface)
                    .map(|global| global.version)
                    .max()
            },
            release.trim(),
        )
    })
}

/// What a compositor whose globals are at `version` (`None` for one it
/// hasn't), on a kernel of `release`, lacks for a window of machopo's: the
/// subsurface's first, which whatever draws the window needs.
fn window_lack(version: impl Fn(&str) -> Option<u32>, release: &str) -> Result<(), WaylandLack> {
    let lacks = |interface: &str, at_least: u32| match version(interface) {
        Some(version) if version >= at_least => None,
        Some(version) => Some(format!(
            "the Wayland compositor has {interface} version {version}, not {at_least}"
        )),
        None => Some(format!("the Wayland compositor has no {interface}")),
    };
    let subsurface = [
        "wl_subcompositor",
        "wp_viewporter",
        "wp_single_pixel_buffer_manager_v1",
    ];
    if let Some(lack) = subsurface
        .into_iter()
        .find_map(|interface| lacks(interface, 1))
    {
        return Err(WaylandLack::Subsurface(lack));
    }
    if !kernel_has_sync_files(release) {
        return Err(WaylandLack::Dmabuf(format!(
            "Linux {release} has no sync_files in and out of dmabufs (6.0 on)"
        )));
    }
    match lacks("zwp_linux_dmabuf_v1", 4) {
        Some(lack) => Err(WaylandLack::Dmabuf(lack)),
        None => Ok(()),
    }
}

/// Whether a kernel of `release` (`uname -r`) has
/// `DMA_BUF_IOCTL_EXPORT_SYNC_FILE` and `_IMPORT_SYNC_FILE`: 6.0 on.
pub(crate) fn kernel_has_sync_files(release: &str) -> bool {
    let mut numbers = release
        .split(|c: char| !c.is_ascii_digit())
        .map(str::parse::<u32>);
    matches!(numbers.next(), Some(Ok(major)) if major >= 6)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plane(offset: u32, stride: u32) -> DmabufPlane {
        DmabufPlane { offset, stride }
    }

    const MODIFIERS: [u64; 2] = [0, 0x0200_0000_2014_8b04];

    #[test]
    fn a_buffer_the_compositor_takes_passes() {
        // 1365x1024, linear, rows 5632 bytes apart.
        let len = 5632 * 1024;
        check_buffer(
            Size::new(1365, 1024),
            0,
            &[plane(0, 5632)],
            &MODIFIERS,
            16384,
            len,
        )
        .unwrap();
        // RADV's two planes, the second (compression data) after the first.
        check_buffer(
            Size::new(1365, 1024),
            MODIFIERS[1],
            &[plane(0, 5632), plane(5_767_168, 256)],
            &MODIFIERS,
            16384,
            5_767_168 + 65536,
        )
        .unwrap();
    }

    #[test]
    fn a_buffer_the_compositor_would_refuse_is_caught() {
        let ok = [plane(0, 4096)];
        let len = 4096 * 100;
        let near_end = u32::try_from(len - 10).unwrap();
        let check = |size, modifier, planes: &[DmabufPlane], len| {
            check_buffer(size, modifier, planes, &MODIFIERS, 1000, len)
        };
        assert!(check(Size::new(10, 100), 0, &ok, len).is_ok());
        // No size, or past the limit.
        assert!(check(Size::new(0, 100), 0, &ok, len).is_err());
        assert!(check(Size::new(10, 0), 0, &ok, len).is_err());
        assert!(check(Size::new(1001, 100), 0, &ok, len).is_err());
        assert!(check(Size::new(10, 1001), 0, &ok, len).is_err());
        // A layout it wasn't given.
        assert!(check(Size::new(10, 100), 7, &ok, len).is_err());
        assert!(check(Size::new(10, 100), INVALID, &ok, len).is_err());
        // No planes, or five.
        assert!(check(Size::new(10, 100), 0, &[], len).is_err());
        assert!(check(Size::new(10, 100), 0, &[plane(0, 4096); 5], len).is_err());
        assert!(check(Size::new(10, 100), 0, &[plane(0, 4096); 4], len).is_ok());
        // A stride of nothing.
        assert!(check(Size::new(10, 100), 0, &[plane(0, 0)], len).is_err());
        // The first plane's rows past the end, by a byte.
        assert!(check(Size::new(10, 100), 0, &ok, len - 1).is_err());
        assert!(check(Size::new(10, 100), 0, &[plane(1, 4096)], len).is_err());
        // A later plane past the end, or its offset alone.
        assert!(check(Size::new(10, 100), 0, &[ok[0], plane(near_end, 11)], len).is_err());
        assert!(check(Size::new(10, 100), 0, &[ok[0], plane(near_end, 10)], len).is_ok());
        assert!(
            check(
                Size::new(10, 100),
                0,
                &[ok[0], plane(u32::MAX, u32::MAX)],
                len
            )
            .is_err()
        );
        // What would overflow doesn't.
        assert!(
            check_buffer(
                Size::new(1000, 1000),
                0,
                &[plane(u32::MAX, u32::MAX)],
                &MODIFIERS,
                1000,
                u64::MAX
            )
            .is_ok()
        );
    }

    #[test]
    fn the_feedback_gives_xrgb8888s_layouts_on_the_main_device() {
        let xrgb = DRM_FORMAT_XRGB8888;
        let argb = u32::from_le_bytes(*b"AR24");
        let mut table = Vec::new();
        // Another format's layout, which XRGB8888 has no buffer in.
        for (format, modifier) in [
            (argb, 7u64),
            (xrgb, 0),
            (xrgb, 0x0200_0000_2014_8b04),
            (xrgb, INVALID),
            (xrgb, 42),
        ] {
            table.extend(format.to_ne_bytes());
            table.extend([0u8; 4]);
            table.extend(modifier.to_ne_bytes());
        }
        // A trailing part of an entry is no entry.
        table.extend([1u8; 7]);
        let mut reader = FeedbackReader {
            table: format_table_from_bytes(&table),
            ..FeedbackReader::default()
        };
        assert_eq!(reader.table.len(), 5);
        let main = 226 << 8 | 128;
        reader.main_device = dev_from_bytes(&u64::to_ne_bytes(main));
        // The main device's tranche, an index past the table, one twice.
        reader.tranche_device = Some(main);
        reader.tranche = indices_from_bytes(
            &[0u16, 1, 2, 3, 9, 2]
                .iter()
                .flat_map(|i| i.to_ne_bytes())
                .collect::<Vec<_>>(),
        );
        reader.tranche_done();
        // Another device's: not the compositor's GPU.
        reader.tranche_device = Some(226 << 8 | 129);
        reader.tranche = vec![4];
        reader.tranche_done();
        // One without a device.
        reader.tranche = vec![4];
        reader.tranche_done();
        reader.done = true;
        assert_eq!(
            reader.finish(),
            Ok(Feedback {
                main_device: main,
                modifiers: vec![0, 0x0200_0000_2014_8b04],
            })
        );
    }

    #[test]
    fn feedback_without_its_end_or_main_device_is_none() {
        assert!(FeedbackReader::default().finish().is_err());
        let no_device = FeedbackReader {
            done: true,
            ..FeedbackReader::default()
        };
        assert!(no_device.finish().is_err());
        let failed = FeedbackReader {
            done: true,
            main_device: Some(1),
            error: Some("table".to_owned()),
            ..FeedbackReader::default()
        };
        assert_eq!(failed.finish(), Err("table".to_owned()));
        assert_eq!(dev_from_bytes(&[1, 2, 3, 4]), None);
        assert_eq!(
            indices_from_bytes(&[1, 0, 2]),
            vec![u16::from_ne_bytes([1, 0])]
        );
    }

    /// A buffer the compositor gives back goes to the GPU process that
    /// made it, if it still draws: not to the one after.
    #[test]
    fn a_buffer_given_back_goes_to_its_gpu_process_alone() {
        let (to, back) = std::sync::mpsc::sync_channel(4);
        let released = ReleaseTo {
            generation: 2,
            to: Some(Box::new(move |id| to.try_send(id).unwrap())),
        };
        released.release(1, 5);
        released.release(2, 7);
        assert_eq!(back.try_iter().collect::<Vec<_>>(), [7]);
        ReleaseTo::default().release(0, 1);
    }

    #[test]
    fn the_kernel_has_sync_files_from_6_0() {
        assert!(kernel_has_sync_files("7.3.9-300.fc45.x86_64"));
        assert!(kernel_has_sync_files("6.0.0"));
        assert!(kernel_has_sync_files("10.1"));
        assert!(!kernel_has_sync_files("5.19.17-generic"));
        assert!(!kernel_has_sync_files(""));
        assert!(!kernel_has_sync_files("x6.1"));
    }

    #[test]
    fn a_window_needs_the_subsurfaces_globals_and_a_gpu_process_dmabufs_too() {
        const ALL: [(&str, u32); 4] = [
            ("wl_subcompositor", 1),
            ("wp_viewporter", 1),
            ("wp_single_pixel_buffer_manager_v1", 1),
            ("zwp_linux_dmabuf_v1", 5),
        ];
        let without = |missing: &str, release: &str| {
            window_lack(
                |interface| {
                    ALL.iter()
                        .find(|(name, _)| *name == interface && *name != missing)
                        .map(|(_, version)| *version)
                },
                release,
            )
        };
        assert_eq!(without("", "6.0.0"), Ok(()));
        for missing in &ALL[..3] {
            let Err(WaylandLack::Subsurface(why)) = without(missing.0, "6.0.0") else {
                panic!("without {}, no window", missing.0);
            };
            assert!(why.contains(missing.0), "{why}");
            // Whatever else is missing, that one comes first.
            assert!(matches!(
                without(missing.0, "5.19"),
                Err(WaylandLack::Subsurface(_))
            ));
        }
        let Err(WaylandLack::Dmabuf(why)) = without("zwp_linux_dmabuf_v1", "6.0.0") else {
            panic!("without dmabufs, no GPU process's window");
        };
        assert!(why.contains("zwp_linux_dmabuf_v1"), "{why}");
        let Err(WaylandLack::Dmabuf(why)) = without("", "5.19.17-generic") else {
            panic!("before Linux 6.0, no GPU process's window");
        };
        assert!(why.contains("5.19.17-generic"), "{why}");
        let older = window_lack(
            |interface| match interface {
                "zwp_linux_dmabuf_v1" => Some(3),
                _ => Some(1),
            },
            "6.0.0",
        );
        let Err(WaylandLack::Dmabuf(why)) = older else {
            panic!("dmabuf version 3 has no feedback");
        };
        assert!(why.contains("version 3, not 4"), "{why}");
    }

    #[test]
    fn a_file_that_isnt_a_dmabuf_is_refused() {
        let memfd = rustix::fs::memfd_create("not a dmabuf", rustix::fs::MemfdFlags::CLOEXEC)
            .expect("a memfd");
        rustix::fs::ftruncate(&memfd, 4096).unwrap();
        let refused = dmabuf_len(&memfd).unwrap_err();
        assert!(
            refused.starts_with("a buffer that isn't a dmabuf"),
            "{refused}"
        );
    }
}
