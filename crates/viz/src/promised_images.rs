//! Shared images that are yet to be drawn: a page's WebGL draws them on a thread of its
//! own, and the page's frame that shows one may be here first. It waits for it, and only
//! it does (Firefox's `AsyncImagePipelineManager` holds a page's transaction back so;
//! Chromium's display waits, by the sync token that a frame's resource comes with, as
//! the two are drawn in turns on one thread).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use crossbeam_channel::{Receiver, Sender, bounded};
use protocol::viz::ChildProcessId;
use protocol::webgl::{MAX_CONTEXTS, WebGlPictureId};

use crate::display::SharedImageHandle;

/// How many of a process's may be promised that it has made no shared images of: it does
/// at once, so they are only on their way to Viz's thread.
const MAX_PROMISED: usize = 8 * MAX_CONTEXTS;

/// One that is drawn, or yet to be.
#[derive(Default)]
pub(crate) struct PromisedImage(OnceLock<Option<SharedImageHandle>>);

/// One as Viz's table and the frames that draw it hold it. The last to let go of it, on
/// Viz's thread, hands it on by `let_go`: what follows then takes the driver, which that
/// thread never waits for.
pub(crate) struct PromisedImageLease {
    /// None only as it is dropped.
    image: Option<Arc<PromisedImage>>,
    let_go: LetGo,
}

/// Takes one to a thread that may wait for the driver.
pub(crate) type LetGo = Arc<dyn Fn(Arc<PromisedImage>) + Send + Sync>;

impl PromisedImageLease {
    pub(crate) fn new(image: Arc<PromisedImage>, let_go: LetGo) -> Self {
        Self {
            image: Some(image),
            let_go,
        }
    }

    /// Whether there is nothing to wait for any more.
    pub(crate) fn is_settled(&self) -> bool {
        let image = self.image.as_ref();
        image.is_none_or(|image| image.0.get().is_some())
    }

    /// None as long as it isn't drawn, or if it never will be.
    pub(crate) fn image(&self) -> Option<&SharedImageHandle> {
        self.image.as_ref()?.0.get()?.as_ref()
    }
}

impl Drop for PromisedImageLease {
    fn drop(&mut self) {
        if let Some(image) = self.image.take() {
            (self.let_go)(image);
        }
    }
}

/// Whoever is to draw one has this. Dropped before it did, it never will.
pub(crate) struct Promise {
    image: Arc<PromisedImage>,
    settled: Sender<()>,
}

impl Promise {
    pub(crate) fn keep(self, image: Option<SharedImageHandle>) {
        // Only this can have settled it.
        drop(self.image.0.set(image));
    }
}

impl Drop for Promise {
    fn drop(&mut self) {
        self.image.0.get_or_init(|| None);
        // One that is there already is as good.
        self.settled.try_send(()).ok();
    }
}

/// Those that renderer processes were promised and Viz's thread is yet to take, and the
/// way to tell it that one is settled.
// The IO thread, which adds them, and Viz's thread have it for a moment each.
pub struct PromisedImages {
    promised: Mutex<HashMap<ChildProcessId, HashMap<WebGlPictureId, Arc<PromisedImage>>>>,
    settled: Sender<()>,
    /// Has something once some were settled since it was last looked at.
    pub(crate) any_settled: Receiver<()>,
}

/// There were too many, or that one was promised before.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CantPromise;

impl Default for PromisedImages {
    fn default() -> Self {
        let (settled, any_settled) = bounded(1);
        Self {
            promised: Mutex::default(),
            settled,
            any_settled,
        }
    }
}

impl PromisedImages {
    fn promised(
        &self,
    ) -> MutexGuard<'_, HashMap<ChildProcessId, HashMap<WebGlPictureId, Arc<PromisedImage>>>> {
        self.promised.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `process` will have `picture`.
    pub(crate) fn promise(
        &self,
        process: ChildProcessId,
        picture: WebGlPictureId,
    ) -> Result<Promise, CantPromise> {
        let mut promised = self.promised();
        let its = promised.entry(process).or_default();
        if its.len() >= MAX_PROMISED || its.contains_key(&picture) {
            return Err(CantPromise);
        }
        let image = Arc::<PromisedImage>::default();
        its.insert(picture, Arc::clone(&image));
        Ok(Promise {
            image,
            settled: self.settled.clone(),
        })
    }

    /// What `process` was promised as `picture`: once.
    pub(crate) fn take(
        &self,
        process: ChildProcessId,
        picture: WebGlPictureId,
    ) -> Option<Arc<PromisedImage>> {
        self.promised().get_mut(&process)?.remove(&picture)
    }

    /// `process` is gone, or takes none any more.
    pub(crate) fn process_gone(&self, process: ChildProcessId) {
        // They are dropped past the lock.
        let its = self.promised().remove(&process);
        drop(its);
    }
}

#[cfg(test)]
mod tests {
    use protocol::webgl::WebGlContextId;

    use super::*;

    const ONE: ChildProcessId = ChildProcessId(1);
    const OTHER: ChildProcessId = ChildProcessId(2);

    fn picture(number: usize) -> WebGlPictureId {
        WebGlPictureId {
            context: WebGlContextId(1),
            number: number.try_into().unwrap(),
        }
    }

    fn lease(image: Arc<PromisedImage>) -> PromisedImageLease {
        PromisedImageLease::new(image, Arc::new(drop))
    }

    #[test]
    fn a_process_takes_what_it_was_promised_once() {
        let images = PromisedImages::default();
        let kept = [
            images.promise(ONE, picture(1)).unwrap(),
            images.promise(OTHER, picture(1)).unwrap(),
        ];
        assert_eq!(images.promise(ONE, picture(1)).err(), Some(CantPromise));
        assert!(images.take(ONE, picture(2)).is_none());
        assert!(images.take(ONE, picture(1)).is_some());
        assert!(images.take(ONE, picture(1)).is_none());
        images.process_gone(ONE);
        assert!(images.take(OTHER, picture(1)).is_some());
        drop(kept);
    }

    #[test]
    fn so_many_wait_to_be_taken() {
        let images = PromisedImages::default();
        for number in 0..MAX_PROMISED {
            images.promise(ONE, picture(number)).unwrap();
        }
        let one_more = || images.promise(ONE, picture(MAX_PROMISED)).err();
        assert_eq!(one_more(), Some(CantPromise));
        images.promise(OTHER, picture(MAX_PROMISED)).unwrap();
        images.take(ONE, picture(3)).unwrap();
        assert_eq!(one_more(), None);
        // They go with the process.
        images.process_gone(ONE);
        assert!(images.take(ONE, picture(4)).is_none());
        assert_eq!(one_more(), None);
    }

    /// Viz's thread hears that some are settled, however many are before it looks.
    #[test]
    fn one_that_isnt_kept_is_settled_with_nothing() {
        let images = PromisedImages::default();
        let [one, other] = [1, 2].map(|number| images.promise(ONE, picture(number)).unwrap());
        let [first, second] =
            [1, 2].map(|number| lease(images.take(ONE, picture(number)).unwrap()));
        assert!(!first.is_settled() && first.image().is_none());
        assert!(images.any_settled.is_empty());
        drop(one);
        assert!(first.is_settled() && first.image().is_none());
        assert!(!second.is_settled());
        other.keep(None);
        assert!(second.is_settled());
        assert_eq!(images.any_settled.try_iter().count(), 1);
    }

    #[test]
    fn the_last_who_lets_go_of_one_hands_it_on() {
        let images = PromisedImages::default();
        let promise = images.promise(ONE, picture(1)).unwrap();
        let (hand, handed) = bounded(2);
        let let_go: LetGo = Arc::new(move |image| hand.send(image).unwrap());
        let image = images.take(ONE, picture(1)).unwrap();
        let one = Arc::new(PromisedImageLease::new(image, let_go));
        let other = Arc::clone(&one);
        drop(one);
        assert!(handed.is_empty());
        drop(other);
        assert_eq!(handed.try_iter().count(), 1);
        drop(promise);
    }
}
