//! Canvases that are shown past their pages: a frame says whose picture is where
//! ([`Material::Presented`]), and that is whatever was presented last as Viz draws, so that
//! another takes no frame of the page's. WebGL's are made on a thread of their own
//! ([`WebGlImages`]); the others are canvases' pictures, as Viz has them already.
//!
//! [`Material::Presented`]: protocol::viz::Material::Presented

use std::collections::HashMap;
use std::sync::Arc;

use base::SequenceNumber;
use gfx::Size;
use protocol::gpu_raster::{PresentedCanvasId, PresentedPicture};
use protocol::viz::{
    ChildProcessId, Mailbox, Presenter, ResourceFormat, ResourceId, SharedImage,
    TransferableResource,
};

use crate::display::SharedImageHandle;
use crate::thread::is_held_back;
use crate::webgl_images::{LetGo, PromisedImageLease, WebGlImages};

/// One that presents, and the process it is of.
pub(crate) type PresenterOf = (ChildProcessId, Presenter);

/// What a canvas that no WebGL draws presented last.
struct PresentedCanvas {
    /// As [`ShownPicture::number`], of these.
    number: u64,
    /// What its process calls the picture.
    picture: Mailbox,
    size: Size,
    image: SharedImageHandle,
}

/// The pictures that the processes present of canvases (`GpuRasterMsg::Present`): each one
/// that Viz has of theirs, so there are no more, and on one canvas.
#[derive(Default)]
pub(crate) struct PresentedCanvases {
    canvases: HashMap<(ChildProcessId, PresentedCanvasId), PresentedCanvas>,
    /// The canvas that each picture is on.
    by_picture: HashMap<(ChildProcessId, Mailbox), PresentedCanvasId>,
    numbers: SequenceNumber<u64>,
}

impl PresentedCanvases {
    /// A canvas of `process`'s shows `picture`, which is `image`, from now on.
    pub(crate) fn present(
        &mut self,
        process: ChildProcessId,
        picture: PresentedPicture,
        image: SharedImageHandle,
    ) {
        let PresentedPicture {
            canvas,
            mailbox: picture,
            size,
        } = picture;
        self.let_go(process, picture);
        let presented = PresentedCanvas {
            number: self.numbers.get_next(),
            picture,
            size,
            image,
        };
        if let Some(before) = self.canvases.insert((process, canvas), presented) {
            self.by_picture.remove(&(process, before.picture));
        }
        self.by_picture.insert((process, picture), canvas);
    }

    /// `picture` of `process`'s is let go of: a canvas that showed it shows nothing.
    pub(crate) fn let_go(&mut self, process: ChildProcessId, picture: Mailbox) {
        if let Some(canvas) = self.by_picture.remove(&(process, picture)) {
            self.canvases.remove(&(process, canvas));
        }
    }

    /// Whether `canvas` has another to show than that of this number, or none any more. One
    /// that is yet to be told to be drawn isn't to be shown before.
    fn has_another(&self, canvas: (ChildProcessId, PresentedCanvasId), drawn: Option<u64>) -> bool {
        match self.canvases.get(&canvas) {
            Some(it) => Some(it.number) != drawn && !is_held_back(&it.image),
            None => drawn.is_some(),
        }
    }
}

/// What each that presents shows, as Viz's thread last looked at it: a frame that is made
/// has one picture of each.
#[derive(Default)]
pub(crate) struct ShownPictures(HashMap<PresenterOf, ShownPicture>);

pub(crate) struct ShownPicture {
    /// No other's of its kind, ever.
    pub(crate) number: u64,
    /// What the frame's quads name it by.
    pub(crate) resource: TransferableResource,
    pub(crate) image: SharedImageHandle,
}

impl ShownPicture {
    fn new(number: u64, id: ResourceId, size: Size, image: SharedImageHandle) -> Self {
        Self {
            number,
            resource: TransferableResource {
                id,
                size,
                format: ResourceFormat::Rgba8Premul,
                // Nobody looks for it by that.
                shared_image: SharedImage::from_mailbox(Mailbox(0)),
            },
            image,
        }
    }
}

impl ShownPictures {
    pub(crate) fn get(&self, presenter: PresenterOf) -> Option<&ShownPicture> {
        let Self(shown) = self;
        shown.get(&presenter)
    }

    /// Looks at what the contexts of `images` and `canvases` show by now. Another picture is
    /// of the next of `ids`, and whoever has the last hold on one of WebGL's here hands it
    /// on by `let_go`.
    pub(crate) fn look(
        &mut self,
        images: &WebGlImages,
        canvases: &PresentedCanvases,
        let_go: &LetGo,
        ids: &mut impl FnMut() -> ResourceId,
    ) {
        let Self(shown) = self;
        let presented = images.presented();
        let is_gone = |&(process, by): &PresenterOf| match by {
            Presenter::WebGl(context) => !presented.contains_key(&(process, context)),
            Presenter::Canvas(canvas) => !canvases.canvases.contains_key(&(process, canvas)),
        };
        let gone = shown.extract_if(|presenter, _| is_gone(presenter));
        // None is dropped while others wait for the lock.
        let mut gone: Vec<_> = gone.map(|(_, picture)| picture).collect();
        for (&(process, context), presented) in &*presented {
            let presenter = (process, Presenter::WebGl(context));
            let before = shown.get(&presenter);
            if before.is_some_and(|before| before.number == presented.number) {
                continue;
            }
            let lease = PromisedImageLease::new(Arc::clone(&presented.image), Arc::clone(let_go));
            let (number, size) = (presented.number, presented.size);
            let picture = ShownPicture::new(number, ids(), size, Arc::new(lease));
            gone.extend(shown.insert(presenter, picture));
        }
        drop(presented);
        for (&(process, canvas), presented) in &canvases.canvases {
            let presenter = (process, Presenter::Canvas(canvas));
            let before = shown.get(&presenter).map(|before| before.number);
            if canvases.has_another((process, canvas), before) {
                let PresentedCanvas {
                    number,
                    size,
                    ref image,
                    ..
                } = *presented;
                let picture = ShownPicture::new(number, ids(), size, Arc::clone(image));
                gone.extend(shown.insert(presenter, picture));
            }
        }
        drop(gone);
    }
}

/// Those that the frame drawn last has, each with the number of what it has of it.
#[derive(Default)]
pub(crate) struct DrawnPictures(HashMap<PresenterOf, Option<u64>>);

impl DrawnPictures {
    /// Of a frame that has `presenters`, with what is `shown` of each.
    pub(crate) fn new(
        presenters: impl Iterator<Item = PresenterOf>,
        shown: &ShownPictures,
    ) -> Self {
        let number_of = |presenter| shown.get(presenter).map(|picture| picture.number);
        Self(
            presenters
                .map(|presenter| (presenter, number_of(presenter)))
                .collect(),
        )
    }

    /// Whether one of them shows another by now, or none any more.
    pub(crate) fn is_any_another(
        &self,
        images: &WebGlImages,
        canvases: &PresentedCanvases,
    ) -> bool {
        let Self(drawn) = self;
        let is_another = |(&(process, by), &number): (&PresenterOf, &Option<u64>)| match by {
            Presenter::WebGl(context) => images.number_of((process, context)) != number,
            Presenter::Canvas(_) => false,
        };
        drawn.iter().any(is_another) || self.is_any_canvas_another(canvases)
    }

    /// As [`Self::is_any_another`], of those that no WebGL draws.
    pub(crate) fn is_any_canvas_another(&self, canvases: &PresentedCanvases) -> bool {
        let Self(drawn) = self;
        drawn.iter().any(|(&(process, by), &number)| match by {
            Presenter::WebGl(_) => false,
            Presenter::Canvas(canvas) => canvases.has_another((process, canvas), number),
        })
    }

    pub(crate) fn clear(&mut self) {
        let Self(drawn) = self;
        drawn.clear();
    }
}

#[cfg(test)]
mod tests {
    use crossbeam_channel::bounded;
    use protocol::webgl::WebGlContextId;

    use super::*;
    use crate::webgl_images::ContextOf;

    const ONE: ChildProcessId = ChildProcessId(1);
    const OTHER: ChildProcessId = ChildProcessId(2);

    fn by((process, context): ContextOf) -> PresenterOf {
        (process, Presenter::WebGl(context))
    }

    /// Viz's thread hears of each that is another, and holds on to one till it looks again.
    #[test]
    fn a_context_shows_what_it_presented_last() {
        let images = WebGlImages::default();
        let canvases = PresentedCanvases::default();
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
        assert!(shown.get(by(one)).is_none());
        shown.look(&images, &canvases, &let_go, &mut ids);
        let id_and_size = |shown: &ShownPictures| {
            let ShownPicture { resource, .. } = shown.get(by(one)).unwrap();
            (resource.id.0, resource.size.width)
        };
        assert_eq!(id_and_size(&shown), (1, 1));
        assert!(shown.get(by(other)).is_none());
        shown.look(&images, &canvases, &let_go, &mut ids);
        assert_eq!(id_and_size(&shown), (1, 1), "the same");

        let ((second, kept_second), (third, _third)) = (new(2), new(3));
        images.present(one, second);
        images.present(other, third);
        assert!(is_news());
        assert!(images.shown_by(one).is_some() && images.shown_by(other).is_some());
        assert!(kept_first.upgrade().is_some());
        shown.look(&images, &canvases, &let_go, &mut ids);
        assert_eq!(id_and_size(&shown).1, 2);
        // It goes by `let_go`, as whoever drew it doesn't have it any more.
        assert_eq!(handed.try_iter().count(), 1);
        assert!(kept_first.upgrade().is_none());

        images.present(one, None);
        assert!(is_news());
        assert!(images.shown_by(one).is_none() && images.shown_by(other).is_some());
        assert!(kept_second.upgrade().is_some());
        shown.look(&images, &canvases, &let_go, &mut ids);
        assert!(shown.get(by(one)).is_none() && shown.get(by(other)).is_some());
        assert_eq!(handed.try_iter().count(), 1);
        assert!(kept_second.upgrade().is_none());
    }

    /// The numbers of what contexts show and of what canvases do are apart.
    #[test]
    fn whether_what_was_drawn_is_shown_yet() {
        let images = WebGlImages::default();
        let mut canvases = PresentedCanvases::default();
        let (one, other) = ((ONE, WebGlContextId(1)), (OTHER, WebGlContextId(1)));
        let present = |context| {
            let image: SharedImageHandle = Arc::new(());
            images.present(context, Some((image, Size::new(1, 1))));
            images.number_of(context).unwrap()
        };
        let is_another = |canvases: &_, drawn: &[(PresenterOf, Option<u64>)]| {
            let drawn = DrawnPictures(drawn.iter().copied().collect());
            drawn.is_any_another(&images, canvases)
        };
        let drawn = |contexts: &[(ContextOf, Option<u64>)]| {
            let drawn: Vec<_> = contexts.iter().map(|&(of, it)| (by(of), it)).collect();
            !is_another(&PresentedCanvases::default(), &drawn)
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

        let canvas = (ONE, Presenter::Canvas(PresentedCanvasId(1)));
        assert!(!is_another(&canvases, &[(canvas, None)]));
        let picture = PresentedPicture {
            canvas: PresentedCanvasId(1),
            mailbox: Mailbox(1),
            size: Size::new(1, 1),
        };
        canvases.present(ONE, picture, Arc::new(()));
        assert!(is_another(&canvases, &[(canvas, None)]));
        let of_webgl = (by(other), Some(theirs));
        let none_of_canvases = DrawnPictures([(by(one), None)].into());
        assert!(none_of_canvases.is_any_another(&images, &canvases));
        assert!(!none_of_canvases.is_any_canvas_another(&canvases));
        assert!(is_another(&canvases, &[of_webgl, (canvas, None)]));
    }
}
