//! What becomes of a context that is lost, and when its page has another in its place: that
//! is the same object for the page, with nothing in it (Blink's `ForceLostContext` and
//! `MaybeRestoreContext`).
//!
//! The page is told by an event, and has another only if it prevents that event's default:
//! one that doesn't know of it would go on with objects that are no more.

use std::time::Duration;

use gfx::Size;

use crate::{ColorSpaces, Context, Created, Gpu, NoContext, Wanted, gl};

/// How long a page's context is lost at least that the GPU lost, and how long till that is
/// tried again: a GPU that was reset may be again at once (Blink's
/// `kDurationBetweenRestoreAttempts`, and WebKit's).
const BETWEEN_TRIES: Duration = Duration::from_secs(1);

/// Why a context is lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loss {
    /// The GPU was reset, or its process went.
    Gpu,
    /// There were too many, and the page used this one before all others: there may be
    /// another once one of those goes.
    TooMany,
    /// The page did it, and says when it is to have another (`WEBGL_lose_context`).
    Page,
}

/// What there is of a context that is lost.
pub(crate) struct Lost {
    loss: Loss,
    /// Whoever keeps the context knows.
    is_told: bool,
    /// The page wants another.
    is_wanted: bool,
    /// Another is about to be tried.
    is_due: bool,
}

impl Context {
    /// Whether it is known to be lost, which it is as soon as something is sent or asked.
    pub fn is_lost(&self) -> bool {
        self.gpu.is_err()
    }

    /// `isContextLost`: whether it is lost by now.
    pub fn is_lost_now(&mut self) -> bool {
        if let Ok(gpu) = &self.gpu
            && let Some(loss) = gpu.loss()
        {
            self.lose(loss);
        }
        self.is_lost()
    }

    /// The GPU process has none any more.
    pub(crate) fn lose(&mut self, loss: Loss) {
        if self.is_lost() {
            return;
        }
        self.gpu = Err(Lost {
            loss,
            is_told: false,
            is_wanted: false,
            is_due: false,
        });
        self.snapshot = None;
        // The page hears of it once.
        self.errors = vec![gl::CONTEXT_LOST_WEBGL];
    }

    /// `loseContext`.
    pub fn lose_by_page(&mut self) {
        if self.is_lost_now() {
            self.fail_though_lost();
        } else {
            self.lose(Loss::Page);
        }
    }

    /// The page called something wrongly that is about a context that is lost.
    fn fail_though_lost(&mut self) {
        if !self.errors.contains(&gl::INVALID_OPERATION) {
            self.errors.push(gl::INVALID_OPERATION);
        }
    }

    /// Why it is lost, told once: its page is to hear of it, in a task of its own.
    pub fn take_loss(&mut self) -> Option<Loss> {
        let lost = self.gpu.as_mut().err()?;
        (!std::mem::replace(&mut lost.is_told, true)).then_some(lost.loss)
    }

    /// The page heard of the loss, and wants another context if it `is_wanted`. How long
    /// till that is tried, if it is to be.
    pub fn heard_of_loss(&mut self, is_wanted: bool) -> Option<Duration> {
        let lost = self.gpu.as_mut().err()?;
        lost.is_wanted = is_wanted;
        let after = match lost.loss {
            Loss::Gpu => BETWEEN_TRIES,
            Loss::TooMany => Duration::ZERO,
            Loss::Page => return None,
        };
        lost.is_due_after(after)
    }

    /// `restoreContext`. How long till another is tried, if it is to be and wasn't already.
    pub fn want_back(&mut self) -> Option<Duration> {
        match &mut self.gpu {
            Err(lost) if lost.is_wanted => return lost.is_due_after(Duration::ZERO),
            // What isn't the page's doing isn't its to undo, nor wrong.
            Err(Lost {
                loss: Loss::Gpu | Loss::TooMany,
                ..
            }) => {}
            Ok(_) | Err(_) => self.fail_though_lost(),
        }
        None
    }

    /// There may be room for one more context. How long till another is tried, if it waits
    /// for that.
    pub fn has_room(&mut self) -> Option<Duration> {
        let lost = self.gpu.as_mut().err()?;
        let waits = lost.loss == Loss::TooMany;
        waits.then(|| lost.is_due_after(Duration::ZERO)).flatten()
    }

    /// Another is to be tried now, if there is still to be one: which, for a canvas of the
    /// size `canvas`.
    pub fn take_due(&mut self, canvas: Size) -> Option<Wanted> {
        let lost = self.gpu.as_mut().err()?;
        std::mem::take(&mut lost.is_due).then_some(Wanted {
            version: self.version,
            size: canvas,
            buffer: self.attributes.drawing_buffer(),
            // What lost its place to another doesn't take that of a third.
            may_take_place: lost.loss != Loss::TooMany,
        })
    }

    /// There can't be another now, for `why`. How long till the next try, if there is to be
    /// one: one that there was no room for is told once there may be, and one whose site has
    /// none for now isn't tried again by itself, only as the page asks for it.
    pub fn cant_restore(&mut self, why: NoContext) -> Option<Duration> {
        let lost = self.gpu.as_mut().err()?;
        if why == NoContext::Blocked {
            return None;
        }
        match lost.loss {
            Loss::Gpu => return lost.is_due_after(BETWEEN_TRIES),
            Loss::TooMany => {}
            Loss::Page => self.fail_though_lost(),
        }
        None
    }

    /// It draws on a canvas of the size `canvas` again, by `gpu`, which was made as
    /// `created` says: as a new one does. What the page made before is of another context.
    /// Its colors stand for what they did.
    pub fn restore(&mut self, gpu: Box<dyn Gpu>, created: Created, canvas: Size) {
        let ColorSpaces {
            drawing_buffer,
            unpack,
        } = self.color_spaces;
        *self = Self::new(gpu, self.version, created, self.attributes, canvas);
        self.set_drawing_buffer_color_space(drawing_buffer);
        self.set_unpack_color_space(unpack);
    }
}

impl Lost {
    /// Another is tried after `time`, if the page wants one and none is due already.
    fn is_due_after(&mut self, time: Duration) -> Option<Duration> {
        let is_new = self.is_wanted && !std::mem::replace(&mut self.is_due, self.is_wanted);
        is_new.then_some(time)
    }
}
