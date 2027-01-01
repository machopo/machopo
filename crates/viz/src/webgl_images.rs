//! What WebGL draws, on its way from the thread that draws it to Viz's.
//!
//! A page's frame may be here before the picture that it shows is drawn. It waits for it,
//! and only it does (Firefox's `AsyncImagePipelineManager` holds a page's transaction back
//! so; Chromium's display waits, by the sync token that a frame's resource comes with, as
//! the two are drawn in turns on one thread). That picture is *promised*.
//!
//! A canvas that a worker draws on is shown past its page: a frame says which context's
//! picture it has where, and that is whatever the context *presented* last as Viz draws
//! (Firefox's `ImageBridge`, WebKit's `AsyncContentsDisplayDelegate`; in Chromium each such
//! canvas is a frame sink of its own).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use base::AtomicSequenceNumber;
use crossbeam_channel::{Receiver, Sender, bounded};
use gfx::Size;
use protocol::viz::{
    ChildProcessId, Mailbox, ResourceFormat, ResourceId, SharedImage, TransferableResource,
};
use protocol::webgl::{MAX_CONTEXTS, WebGlContextId, WebGlPictureId};

use crate::display::SharedImageHandle;

/// How many of a process's may be promised that it has made no shared images of: it does
/// at once, so they are only on their way to Viz's thread.
const MAX_PROMISED: usize = 8 * MAX_CONTEXTS;

/// One that is drawn, or yet to be.
#[derive(Default)]
pub(crate) struct PromisedImage(OnceLock<Option<Drawn>>);

struct Drawn {
    image: SharedImageHandle,
    /// What goes once nobody has the image any more.
    _counted: Option<Box<dyn Send + Sync>>,
}

impl PromisedImage {
    fn drawn(image: SharedImageHandle) -> Self {
        Self(OnceLock::from(Some(Drawn {
            image,
            _counted: None,
        })))
    }

    /// None as long as it isn't drawn, or if it never will be.
    pub(crate) fn image(&self) -> Option<&SharedImageHandle> {
        Some(&self.0.get()?.as_ref()?.image)
    }
}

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
        self.image.as_ref()?.image()
    }

    /// It itself, for a thread that may wait for the driver.
    pub(crate) fn into_image(mut self) -> Option<Arc<PromisedImage>> {
        self.image.take()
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
        self.settle(image, None);
    }

    /// As that, and `counted` goes once nobody has the image any more.
    pub(crate) fn keep_counted(
        self,
        image: Option<SharedImageHandle>,
        counted: impl Send + Sync + 'static,
    ) {
        self.settle(image, Some(Box::new(counted)));
    }

    fn settle(self, image: Option<SharedImageHandle>, counted: Option<Box<dyn Send + Sync>>) {
        let drawn = image.map(|image| Drawn {
            image,
            _counted: counted,
        });
        // Only this can have settled it.
        drop(self.image.0.set(drawn));
    }
}

impl Drop for Promise {
    fn drop(&mut self) {
        self.image.0.get_or_init(|| None);
        // One that is there already is as good.
        self.settled.try_send(()).ok();
    }
}

/// A context, and the process it is of.
pub(crate) type ContextOf = (ChildProcessId, WebGlContextId);

/// What a context presented last.
struct Presented {
    /// No other's, ever.
    number: u64,
    size: Size,
    image: Arc<PromisedImage>,
}

/// Those that renderer processes were promised and Viz's thread is yet to take, those that
/// their contexts present, and the way to tell Viz's thread of either.
// The IO thread, the one that draws and Viz's have either lock for a moment each, and never
// both. No image is dropped while one is held.
pub struct WebGlImages {
    promised: Mutex<HashMap<ChildProcessId, HashMap<WebGlPictureId, Arc<PromisedImage>>>>,
    presented: Mutex<HashMap<ContextOf, Presented>>,
    numbers: AtomicSequenceNumber<u64>,
    news: Sender<()>,
    /// Has something once some were settled or presented since it was last looked at.
    pub(crate) any_news: Receiver<()>,
}

/// There were too many, or that one was promised before.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CantPromise;

impl Default for WebGlImages {
    fn default() -> Self {
        let (news, any_news) = bounded(1);
        Self {
            promised: Mutex::default(),
            presented: Mutex::default(),
            numbers: AtomicSequenceNumber::default(),
            news,
            any_news,
        }
    }
}

impl WebGlImages {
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
            settled: self.news.clone(),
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

    fn presented(&self) -> MutexGuard<'_, HashMap<ContextOf, Presented>> {
        self.presented
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// `context` shows `image`, of `size`, from now on: or nothing.
    pub(crate) fn present(&self, context: ContextOf, image: Option<(SharedImageHandle, Size)>) {
        let presented = image.map(|(image, size)| Presented {
            number: self.numbers.get_next(),
            size,
            image: Arc::new(PromisedImage::drawn(image)),
        });
        let is_nothing = presented.is_none();
        let mut all = self.presented();
        let before = match presented {
            Some(presented) => all.insert(context, presented),
            None => all.remove(&context),
        };
        drop(all);
        if is_nothing && before.is_none() {
            return;
        }
        drop(before);
        // News that is there already is as good.
        self.news.try_send(()).ok();
    }

    /// What `context` shows.
    pub(crate) fn shown_by(&self, context: ContextOf) -> Option<Arc<PromisedImage>> {
        let presented = self.presented();
        Some(Arc::clone(&presented.get(&context)?.image))
    }

    /// Whether each context of `drawn` shows what it says there, by its number.
    pub(crate) fn are_shown(&self, drawn: &HashMap<ContextOf, Option<u64>>) -> bool {
        if drawn.is_empty() {
            return true;
        }
        let presented = self.presented();
        let mut drawn = drawn.iter();
        drawn.all(|(context, number)| presented.get(context).map(|it| it.number) == *number)
    }
}

/// What each context shows, as Viz's thread last looked at it: a frame that is made has one
/// picture of each.
#[derive(Default)]
pub(crate) struct ShownPictures(HashMap<ContextOf, ShownPicture>);

pub(crate) struct ShownPicture {
    /// As in [`WebGlImages::are_shown`].
    pub(crate) number: u64,
    /// What the frame's quads name it by.
    pub(crate) resource: TransferableResource,
    pub(crate) image: SharedImageHandle,
}

impl ShownPictures {
    pub(crate) fn get(&self, context: ContextOf) -> Option<&ShownPicture> {
        let Self(shown) = self;
        shown.get(&context)
    }

    /// Looks at what the contexts of `images` show by now. Another picture is of the next of
    /// `ids`, and whoever has the last hold on it here hands it on by `let_go`.
    pub(crate) fn look(
        &mut self,
        images: &WebGlImages,
        let_go: &LetGo,
        ids: &mut impl FnMut() -> ResourceId,
    ) {
        let Self(shown) = self;
        let presented = images.presented();
        let gone = shown.extract_if(|context, _| !presented.contains_key(context));
        let mut gone: Vec<_> = gone.map(|(_, picture)| picture).collect();
        for (&context, presented) in &*presented {
            let before = shown.get(&context);
            if before.is_some_and(|before| before.number == presented.number) {
                continue;
            }
            let lease = PromisedImageLease::new(Arc::clone(&presented.image), Arc::clone(let_go));
            let picture = ShownPicture {
                number: presented.number,
                resource: TransferableResource {
                    id: ids(),
                    size: presented.size,
                    format: ResourceFormat::Rgba8Premul,
                    // Nobody looks for it by that.
                    shared_image: SharedImage::from_mailbox(Mailbox(0)),
                },
                image: Arc::new(lease),
            };
            gone.extend(shown.insert(context, picture));
        }
        drop(presented);
        drop(gone);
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
        let images = WebGlImages::default();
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
        let images = WebGlImages::default();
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
        let images = WebGlImages::default();
        let [one, other] = [1, 2].map(|number| images.promise(ONE, picture(number)).unwrap());
        let [first, second] =
            [1, 2].map(|number| lease(images.take(ONE, picture(number)).unwrap()));
        assert!(!first.is_settled() && first.image().is_none());
        assert!(images.any_news.is_empty());
        drop(one);
        assert!(first.is_settled() && first.image().is_none());
        assert!(!second.is_settled());
        other.keep(None);
        assert!(second.is_settled());
        assert_eq!(images.any_news.try_iter().count(), 1);
    }

    /// Viz's thread hears of each that is another, and holds on to one till it looks again.
    #[test]
    fn a_context_shows_what_it_presented_last() {
        let images = WebGlImages::default();
        let (one, other) = ((ONE, WebGlContextId(1)), (OTHER, WebGlContextId(1)));
        let (hand, handed) = bounded(2);
        let let_go: LetGo = Arc::new(move |image| hand.send(image).unwrap());
        let mut number = 0;
        let mut ids = || {
            number += 1;
            ResourceId(number)
        };
        let new = |width| {
            let image: SharedImageHandle = Arc::new(());
            let kept = Arc::downgrade(&image);
            (Some((image, Size::new(width, 1))), kept)
        };
        let is_news = || images.any_news.try_iter().count() == 1;
        images.present(one, None);
        assert!(!is_news(), "there was none");
        let mut shown = ShownPictures::default();
        let (first, kept_first) = new(1);
        images.present(one, first);
        assert!(is_news());
        assert!(shown.get(one).is_none());
        shown.look(&images, &let_go, &mut ids);
        let id_and_size = |shown: &ShownPictures| {
            let ShownPicture { resource, .. } = shown.get(one).unwrap();
            (resource.id.0, resource.size.width)
        };
        assert_eq!(id_and_size(&shown), (1, 1));
        assert!(shown.get(other).is_none());
        shown.look(&images, &let_go, &mut ids);
        assert_eq!(id_and_size(&shown), (1, 1), "the same");

        let ((second, kept_second), (third, _third)) = (new(2), new(3));
        images.present(one, second);
        images.present(other, third);
        assert!(is_news());
        assert!(images.shown_by(one).is_some() && images.shown_by(other).is_some());
        assert!(kept_first.upgrade().is_some());
        shown.look(&images, &let_go, &mut ids);
        assert_eq!(id_and_size(&shown).1, 2);
        // It goes by `let_go`, as whoever drew it doesn't have it any more.
        assert_eq!(handed.try_iter().count(), 1);
        assert!(kept_first.upgrade().is_none());

        images.present(one, None);
        assert!(is_news());
        assert!(images.shown_by(one).is_none() && images.shown_by(other).is_some());
        assert!(kept_second.upgrade().is_some());
        shown.look(&images, &let_go, &mut ids);
        assert!(shown.get(one).is_none() && shown.get(other).is_some());
        assert_eq!(handed.try_iter().count(), 1);
        assert!(kept_second.upgrade().is_none());
    }

    #[test]
    fn whether_what_was_drawn_is_shown_yet() {
        let images = WebGlImages::default();
        let (one, other) = ((ONE, WebGlContextId(1)), (OTHER, WebGlContextId(1)));
        let present = |context| {
            let image: SharedImageHandle = Arc::new(());
            images.present(context, Some((image, Size::new(1, 1))));
            images.presented()[&context].number
        };
        let drawn = |contexts: &[(ContextOf, Option<u64>)]| -> bool {
            images.are_shown(&contexts.iter().copied().collect())
        };
        assert!(drawn(&[]) && drawn(&[(one, None)]));
        let [first, theirs, second] = [one, other, one].map(present);
        assert!(first != theirs && theirs != second && first != second);
        assert!(drawn(&[(one, Some(second)), (other, Some(theirs))]));
        assert!(!drawn(&[(one, Some(first)), (other, Some(theirs))]));
        assert!(!drawn(&[(one, None)]));
        images.present(one, None);
        assert!(!drawn(&[(one, Some(second))]) && drawn(&[(one, None)]));
        // One is never the same as one before, though there was none in between.
        assert_ne!(present(one), second);
    }

    #[test]
    fn the_last_who_lets_go_of_one_hands_it_on() {
        let images = WebGlImages::default();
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
