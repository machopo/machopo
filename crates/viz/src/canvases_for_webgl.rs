//! Canvases' pictures on their way to the WebGL contexts that textures are made of them for.
//!
//! A context may be told to have one before it is drawn, as another thread draws it. It waits
//! for it, and only it does: the thread that draws for all contexts goes on with the others
//! (`webgl::contexts`), as Chromium's scheduler does with the sequences that wait for no sync
//! token. Whoever is to give it the picture has a [`CanvasToGive`], which goes from the IO
//! thread to Viz's and on to `CrGpuMain` with the command that it is for.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::display::SharedImageHandle;

/// What a context waits for: a canvas's picture, or to hear that there is none.
#[derive(Default)]
pub(crate) struct AwaitedCanvas(OnceLock<Option<Given>>);

struct Given {
    image: SharedImageHandle,
    _counted: HeldForWebGl,
}

impl AwaitedCanvas {
    /// Whether there is nothing to wait for any more.
    pub(crate) fn is_settled(&self) -> bool {
        self.0.get().is_some()
    }

    /// None as long as it isn't there, or if it never will be.
    pub(crate) fn image(&self) -> Option<&SharedImageHandle> {
        Some(&self.0.get()?.as_ref()?.image)
    }
}

/// Whoever is to give the picture has this. Dropped before it did, there is none.
pub(crate) struct CanvasToGive {
    to: Arc<AwaitedCanvas>,
    /// Has the context go on.
    on_settled: Box<dyn Fn() + Send + Sync>,
}

impl CanvasToGive {
    /// With what waits for it. `on_settled` is called once there is nothing to wait for any
    /// more, by whatever thread finds so.
    pub(crate) fn new(on_settled: impl Fn() + Send + Sync + 'static) -> (Self, Arc<AwaitedCanvas>) {
        let awaited = Arc::<AwaitedCanvas>::default();
        let give = Self {
            to: Arc::clone(&awaited),
            on_settled: Box::new(on_settled),
        };
        (give, awaited)
    }

    /// Gives it `image`, which is drawn, or will be by what the GPU is asked for before all
    /// that it is asked for from now on. It is `counted` till the context is done with it.
    pub(crate) fn give(&self, image: SharedImageHandle, counted: HeldForWebGl) {
        let given = Given {
            image,
            _counted: counted,
        };
        // There is one of these, and it gives once.
        drop(self.to.0.set(Some(given)));
    }
}

impl Drop for CanvasToGive {
    fn drop(&mut self) {
        self.to.0.get_or_init(|| None);
        (self.on_settled)();
    }
}

/// How many bytes of canvases' pictures the WebGL contexts of a process have and aren't done
/// with, which its canvases may be by now: what they count for is given back then.
#[derive(Clone, Default)]
pub(crate) struct ForWebGl(Arc<Mutex<u64>>);

impl ForWebGl {
    /// So many `bytes` more are, if that is no more than `most`.
    pub(crate) fn hold(&self, bytes: u64, most: u64) -> Option<HeldForWebGl> {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let sum = held.checked_add(bytes).filter(|sum| *sum <= most)?;
        *held = sum;
        drop(held);
        Some(HeldForWebGl {
            bytes,
            of: self.clone(),
        })
    }
}

/// What one of them counts for, till this is dropped.
pub(crate) struct HeldForWebGl {
    bytes: u64,
    of: ForWebGl,
}

impl Drop for HeldForWebGl {
    fn drop(&mut self) {
        let mut held = self.of.0.lock().unwrap_or_else(PoisonError::into_inner);
        *held = held.saturating_sub(self.bytes);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use gfx::Size;

    use super::*;
    use crate::wgpu_renderer::{GpuSharedImages, shared_image_of_tile};

    /// A canvas's picture of `size`, which has `pixels`.
    pub(crate) fn canvas(images: &GpuSharedImages, size: Size, pixels: &[u8]) -> SharedImageHandle {
        let gpu = images.gpu().unwrap();
        let picture = gpu.upload(size, pixels);
        gpu.queue.submit(gpu.take_staged());
        shared_image_of_tile(&gpu, picture)
    }

    /// What counts for nothing.
    pub(crate) fn uncounted() -> HeldForWebGl {
        ForWebGl::default().hold(0, 0).unwrap()
    }

    /// `image`, as what waits for it has it once it is there.
    pub(crate) fn given(image: SharedImageHandle) -> Arc<AwaitedCanvas> {
        let (give, awaited) = CanvasToGive::new(|| ());
        give.give(image, uncounted());
        awaited
    }

    #[test]
    fn so_much_is_held_at_a_time() {
        let (of_one, of_another) = (ForWebGl::default(), ForWebGl::default());
        assert!(of_one.hold(11, 10).is_none());
        let first = of_one.hold(6, 10).unwrap();
        assert!(of_one.hold(5, 10).is_none());
        let second = of_one.hold(4, 10).unwrap();
        assert!(of_one.hold(1, 10).is_none() && of_one.hold(u64::MAX, u64::MAX).is_none());
        assert!(of_another.hold(10, 10).is_some());
        drop(first);
        assert!(of_one.hold(7, 10).is_none());
        assert!(of_one.hold(6, 10).is_some());
        drop(second);
        assert!(of_one.hold(10, 10).is_some());
    }
}
