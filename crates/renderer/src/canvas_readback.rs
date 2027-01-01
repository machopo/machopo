//! Reads back what the process's 2D canvases have on them in the GPU process that
//! draws them (Blink's `CanvasResourceProvider::ReadPixels`, by
//! `RasterInterface::ReadbackImagePixels`): a whole picture, some rows at a time.
//!
//! The IO thread hands each answer to the thread that waits for it. Were it by way of the
//! compositor thread, as what the GPU process says of the tiles is, they could wait for
//! each other: that one waits for canvases' pictures, which whoever reads draws.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use crossbeam_channel::{Sender, bounded};
use gfx::Size;
use ipc::endpoint::Platform;
use protocol::BoundedBigBuffer;
use protocol::control_channel::SendError;
use protocol::frame_sink_channel::VizChannel;
use protocol::gpu_raster::{CanvasRead, CanvasRows, GpuRasterMsg, RasterRecorder, ToGpuRaster};

/// The way to the GPU process: a renderer process's to Viz ([`VizChannel`]), or a
/// test's.
pub trait ReadbackChannel: Send + Sync {
    /// The number of the channel that is open, if there is one.
    fn open_channel(&self) -> Option<u64>;
    /// Sends `msg` by channel `channel`, after what was drawn: fails once that is over,
    /// though another may have come.
    fn send(&self, channel: u64, msg: ToGpuRaster) -> Result<(), SendError>;
}

impl<P: Platform> ReadbackChannel for VizChannel<P> {
    fn open_channel(&self) -> Option<u64> {
        VizChannel::open_channel(self)
    }

    fn send(&self, channel: u64, msg: ToGpuRaster) -> Result<(), SendError> {
        self.send_gpu_raster_to(channel, msg)
    }
}

/// What reads the process's canvases.
// Shared by the threads that draw them, and the IO thread.
#[derive(Clone)]
pub struct CanvasReadback(Arc<InProcess>);

struct InProcess {
    channel: Box<dyn ReadbackChannel>,
    /// Held by the thread that reads a picture, till it has it: the GPU process is asked
    /// one thing at a time.
    turn: Mutex<()>,
    /// What it was asked, and hasn't answered yet.
    asked: Mutex<Option<Asked>>,
}

struct Asked {
    channel: u64,
    read: CanvasRead,
    /// To the thread that waits for it.
    rows: Sender<Option<Bytes>>,
}

impl CanvasReadback {
    pub fn new(channel: impl ReadbackChannel + 'static) -> Self {
        Self(Arc::new(InProcess {
            channel: Box::new(channel),
            turn: Mutex::default(),
            asked: Mutex::default(),
        }))
    }

    fn asked(&self) -> MutexGuard<'_, Option<Asked>> {
        self.0.asked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The pixels of a picture of `size`, the rows from that of `first` on: premultiplied
    /// RGBA8, tightly packed. `None` if it is gone, and the GPU process with it, or not
    /// drawn, or there is no memory for them.
    ///
    /// Waits for what the GPU was given before, and for the other threads that read one. As
    /// long as it takes: a GPU process that hangs is ended.
    pub fn read(&self, first: CanvasRead, size: Size) -> Option<Vec<u8>> {
        let _span = trace_event::trace_event!("CanvasReadback::Read");
        tracing::debug!(canvases_read = 1, ?size, "a canvas read back");
        let len = size.checked_byte_size()?;
        let row = Size::new(size.width, 1).checked_byte_size()?;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(len).ok()?;
        let turn = self.0.turn.lock();
        let _turn = turn.unwrap_or_else(PoisonError::into_inner);
        let channel = self.0.channel.open_channel()?;
        while pixels.len() < len {
            let so_far = u32::try_from(pixels.len().checked_div(row)?).ok()?;
            let from = first.from.checked_add(so_far)?;
            let rows = self.ask(channel, CanvasRead { from, ..first })?;
            let left = len.checked_sub(pixels.len())?;
            let are_rows = rows.len().checked_rem(row) == Some(0);
            if rows.is_empty() || rows.len() > left || !are_rows {
                tracing::warn!(?size, rows = rows.len(), "not a canvas's rows");
                return None;
            }
            pixels.extend_from_slice(&rows);
        }
        Some(pixels)
    }

    /// The rows that `read` is for, once they are here.
    fn ask(&self, channel: u64, read: CanvasRead) -> Option<Bytes> {
        let (rows, answer) = bounded(1);
        // Before it is asked: the answer may be quicker than this thread.
        *self.asked() = Some(Asked {
            channel,
            read,
            rows,
        });
        let msg = ToGpuRaster {
            recorder: RasterRecorder::Canvases,
            msg: GpuRasterMsg::Read(read),
        };
        if let Err(error) = self.0.channel.send(channel, msg) {
            tracing::debug!(?error, "a canvas to read went with its process");
            *self.asked() = None;
            return None;
        }
        answer.recv().ok().flatten()
    }

    /// What the GPU process at the other end of channel `channel` answers.
    pub fn received(&self, channel: u64, answer: CanvasRows) {
        let CanvasRows { read, rows } = answer;
        let is_asked = |asked: &mut Asked| (asked.channel, asked.read) == (channel, read);
        let Some(asked) = self.asked().take_if(is_asked) else {
            tracing::debug!(?read, "rows that no one reads");
            return;
        };
        if asked
            .rows
            .send(rows.map(BoundedBigBuffer::into_bytes))
            .is_err()
        {
            tracing::debug!(?read, "whoever read a canvas is gone");
        }
    }

    /// Channel `channel` is over: whoever waits for an answer by it hears that there is
    /// none.
    pub fn gone(&self, channel: u64) {
        drop(self.asked().take_if(|asked| asked.channel == channel));
    }
}

#[cfg(test)]
mod tests;
