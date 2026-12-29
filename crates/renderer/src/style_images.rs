//! The images that a document's styles show: asked for as its style engine
//! says it styled something with them, and what shows them told once they
//! came or failed.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use computed_style::{ImageUrl, StyleImage};
use dom::{Cx, NodeRef};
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
    images: HashMap<Arc<str>, Arc<StyleImage>>,
    /// Those that are loading, looked for in the DOM's list of available
    /// images once one came (`Self::changed`).
    awaited: HashMap<Arc<str>, Awaited>,
    came: bool,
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
            let image = match url.image() {
                Some(image) => image.clone(),
                None => {
                    let image = self.find(cx, document, element, &url);
                    url.set_image(&image);
                    image
                }
            };
            if image.is_loading() && shown_as != ImageUse::Inherited {
                self.awaited
                    .entry(url.url.clone())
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
    ) -> Arc<StyleImage> {
        if let Some(image) = self.images.get(&url.url) {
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
        };
        let image = Arc::new(StyleImage::default());
        match cx.background_image_for(&url.url, document, asker) {
            Ok(None) => {}
            Ok(found) => image.settle(found),
            Err(dom::RefusedByPolicy) => image.settle(None),
        }
        self.images.insert(url.url.clone(), image.clone());
        image
    }

    /// Settles those that came or failed since the last call, if any did
    /// ([`Self::changed`]), and has the boxes made again that they are the
    /// size of: the elements that paint one, to be painted again (one that
    /// failed too: they draw their border then, not the border image).
    pub(crate) fn settle<'gc>(&mut self, cx: &Cx<'_, 'gc>, document: NodeRef<'gc>) -> Vec<NodeId> {
        let mut painted = Vec::new();
        if !std::mem::take(&mut self.came) {
            return painted;
        }
        self.awaited.retain(|url, awaited| {
            let found = cx.cached_image_for(document, url, None);
            if found.is_none() && cx.image_loading_for(document, url, None) {
                return true;
            }
            awaited.image.settle(found);
            for (id, shown_as) in awaited.shown.drain() {
                match shown_as {
                    ImageUse::Painted => painted.push(id),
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
        painted
    }

    /// The URLs of those that are loading, and how many show each.
    #[cfg(test)]
    pub(crate) fn awaited(&self) -> std::collections::BTreeMap<&str, usize> {
        self.awaited
            .iter()
            .map(|(url, awaited)| (&**url, awaited.shown.len()))
            .collect()
    }
}
