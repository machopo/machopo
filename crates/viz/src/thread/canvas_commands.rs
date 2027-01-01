//! What `CrGpuMain` is to do for the canvases of renderer processes, where that has to wait
//! for WebGL.
//!
//! A canvas may be drawn with what a WebGL context drew, which another thread has the GPU do
//! and may not have yet. `CrGpuMain` never waits for that, as every page's frames are drawn
//! there: it is given the command once the picture is there, and till then what comes after
//! for canvases of that process waits here behind it, in its order (Chromium's scheduler
//! holds back the one sequence whose sync token isn't released yet). Others' goes on, and so
//! do the tiles of that process, which no canvas is drawn on. The picture comes whatever the
//! process does meanwhile: it had asked for it before.
//!
//! What waits here keeps the images that it draws and draws with, or they would be let go of
//! before it is their turn. Frames that show one that it draws wait as well
//! ([`super::is_held_back`]).

use std::collections::{HashMap, VecDeque};

use crossbeam_channel::Sender;
use protocol::viz::ChildProcessId;

use super::{Closed, SharedImageLease, VizToGpu};
use crate::display::SharedImageHandle;

/// Images that a command is about, each one that `CrGpuMain` has or is to make.
#[derive(Default)]
pub(super) struct Images {
    pub(super) drawn: Vec<SharedImageHandle>,
    /// Those that they are drawn with and over.
    pub(super) used: Vec<SharedImageHandle>,
}

impl Images {
    fn set_held_back(&self, is_held_back: bool) {
        for image in &self.drawn {
            if let Some(image) = image.downcast_ref::<SharedImageLease>() {
                image.set_held_back(is_held_back);
            }
        }
    }
}

struct Waiting {
    command: VizToGpu,
    images: Images,
}

/// The commands that wait, by the process.
#[derive(Default)]
pub(super) struct CanvasCommands(HashMap<ChildProcessId, VecDeque<Waiting>>);

impl CanvasCommands {
    /// `command`, for canvases of `process`, goes to `to_gpu`: now, or once those before it
    /// have.
    pub(super) fn send(
        &mut self,
        process: ChildProcessId,
        command: VizToGpu,
        images: Images,
        to_gpu: &Sender<VizToGpu>,
    ) -> Result<(), Closed> {
        if !self.0.contains_key(&process) && !command.waits_for_webgl() {
            return to_gpu.send(command).map_err(|_| Closed);
        }
        images.set_held_back(true);
        let waiting = self.0.entry(process).or_default();
        waiting.push_back(Waiting { command, images });
        Ok(())
    }

    /// Some of what WebGL draws is there, or never will be: what waited for nothing else goes
    /// to `to_gpu`.
    pub(super) fn go_on(&mut self, to_gpu: &Sender<VizToGpu>) -> Result<(), Closed> {
        for waiting in self.0.values_mut() {
            while let Some(next) = waiting.pop_front_if(|next| !next.command.waits_for_webgl()) {
                to_gpu.send(next.command).map_err(|_| Closed)?;
                next.images.set_held_back(false);
            }
        }
        self.0.retain(|_, waiting| !waiting.is_empty());
        Ok(())
    }

    /// `process` is gone: nothing more is done for it.
    pub(super) fn process_gone(&mut self, process: ChildProcessId) {
        for gone in self.0.remove(&process).into_iter().flatten() {
            gone.images.set_held_back(false);
        }
    }
}
