//! The images that a document's styles show: asked for as its style engine
//! says it styled something with them, and what shows them told once they
//! came or failed.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use computed_style::{ImageUrl, StyleImage};
use dom::{Cx, NodeRef, ScriptCors};
use gfx::NodeId;
use style::{ImageUse, StyledImage};

/// See the module.
#[derive(Default)]
pub(crate) struct StyleImages {
    /// The image of each URL its styles show, one for all of them (Blink's
    /// `StyleImageCache`), asked for once while it shows its document (style
    /// lists a URL each time it styles an element with it): asking again for
    /// one its Content Security Policy refused would tell the console again,
    /// and for one that failed would fetch it again. Blink keeps a failed
    /// image on the declaration's value, so a new declaration of the URL
    /// fetches again; here the next document does.
    images: HashMap<ImageKey, Arc<StyleImage>>,
    /// Those that are loading, looked for in the DOM's list of available
    /// images once one came (`Self::changed`).
    awaited: HashMap<ImageKey, Awaited>,
    came: bool,
}

/// An image's URL, and the CORS mode it is fetched with: a mask's may not be
/// the image that the same URL is as a background, or be there at all.
type ImageKey = (Arc<str>, Option<ScriptCors>);

/// What came of the images since the last look ([`StyleImages::settle`]).
#[derive(Default)]
pub(crate) struct Settled {
    /// The elements that paint one, to be painted again.
    pub(crate) painted: Vec<NodeId>,
    /// Whether one is a mask: pre-paint hid what it masks.
    pub(crate) masks: bool,
}

/// An image that is loading.
struct Awaited {
    image: Arc<StyleImage>,
    /// What shows it, done again once it is settled (as Blink's
    /// `ImageChanged`).
    shown: HashSet<(NodeId, ImageUse)>,
}

impl StyleImages {
    /// An image that was loading came, or failed: whether one of these did
    /// is looked at by the next [`Self::settle`].
    pub(crate) fn changed(&mut self) {
        self.came = true;
    }

    /// Finds or fetches `images`, which newly worked out styles of
    /// `document` show, and sets them: before what those styles are of is
    /// laid out, which a box as big as its image needs.
    pub(crate) fn load(&mut self, cx: &Cx<'_, '_>, document: NodeId, images: Vec<StyledImage>) {
        for StyledImage {
            element,
            url,
            shown_as,
        } in images
        {
            let cors = (shown_as == ImageUse::Mask).then_some(ScriptCors::Anonymous);
            let image = match url.image() {
                Some(image) => image.clone(),
                None => {
                    let image = self.find(cx, document, element, &url, cors);
                    url.set_image(&image);
                    image
                }
            };
            if image.is_loading() && shown_as != ImageUse::Inherited {
                self.awaited
                    .entry((url.url.clone(), cors))
                    .or_insert_with(|| Awaited {
                        image,
                        shown: HashSet::new(),
                    })
                    .shown
                    .insert((element, shown_as));
            }
        }
    }

    /// The image of `url`, which `element` shows: asked for if no style of
    /// the document showed it before.
    fn find(
        &mut self,
        cx: &Cx<'_, '_>,
        document: NodeId,
        element: NodeId,
        url: &ImageUrl,
        cors: Option<ScriptCors>,
    ) -> Arc<StyleImage> {
        let key = (url.url.clone(), cors);
        if let Some(image) = self.images.get(&key) {
            return image.clone();
        }
        let asker = dom::BackgroundAsker {
            initiator: if cx.is_body_background(element, &url.url) {
                dom::LoadInitiator::Element(element)
            } else {
                let sheet = url.referrer.clone();
                sheet.map_or(dom::LoadInitiator::Other, dom::LoadInitiator::Stylesheet)
            },
            referrer_policy: url.referrer_policy,
            told: url.origin_clean,
            cors,
        };
        let image = Arc::new(StyleImage::default());
        match cx.background_image_for(&url.url, document, asker) {
            Ok(None) => {}
            Ok(found) => image.settle(found),
            Err(dom::RefusedByPolicy) => image.settle(None),
        }
        self.images.insert(key, image.clone());
        image
    }

    /// Settles those that came or failed since the last call, if any did
    /// ([`Self::changed`]), and has the boxes made again that they are the
    /// size of. The elements that paint one are to be painted again for one
    /// that failed too: they draw their border then, not the border image.
    pub(crate) fn settle<'gc>(&mut self, cx: &Cx<'_, 'gc>, document: NodeRef<'gc>) -> Settled {
        let mut settled = Settled::default();
        if !std::mem::take(&mut self.came) {
            return settled;
        }
        self.awaited.retain(|(url, cors), awaited| {
            let found = cx.cached_image_for(document, url, *cors);
            if found.is_none() && cx.image_loading_for(document, url, *cors) {
                return true;
            }
            awaited.image.settle(found);
            for (id, shown_as) in awaited.shown.drain() {
                match shown_as {
                    ImageUse::Painted => settled.painted.push(id),
                    ImageUse::Mask => {
                        settled.painted.push(id);
                        settled.masks = true;
                    }
                    ImageUse::Generated => {
                        if let Some(element) = cx.node_by_id(id) {
                            cx.set_pseudo_styles_changed(element);
                        }
                    }
                    ImageUse::Content => {
                        if let Some(element) = cx.node_by_id(id) {
                            cx.set_needs_reattach(element);
                        }
                    }
                    ImageUse::Inherited => {}
                }
            }
            false
        });
        settled
    }

    /// The URLs of those that are loading, and how many show each.
    #[cfg(test)]
    pub(crate) fn awaited(&self) -> std::collections::BTreeMap<&str, usize> {
        self.awaited
            .iter()
            .map(|((url, _), awaited)| (&**url, awaited.shown.len()))
            .collect()
    }
}
