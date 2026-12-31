//! HTML's images (https://html.spec.whatwg.org/#images-processing-model):
//! an `<img>`'s current and pending requests (Blink's `ImageLoader`),
//! "update the image data", and the list of available images, one for the
//! DOM's documents (Blink's `MemoryCache`: by URL, an image still loading
//! counts, so another `<img>` that selects it takes it at once).
//!
//! Updating the image data, when an attribute it reads changes
//! (`image_attribute_changed`) or the element is adopted, does the
//! synchronous part here: an image the list has is the current request at
//! once, `load` queued. Otherwise the rest waits for a microtask
//! (`Microtasks::images`, `run_image_update`): the URL resolved against the
//! node document's then, the request made (the pending one if the current
//! has its image, which it keeps showing till the new one comes: Chrome's
//! too), and the image taken from the list or fetched. The host fetches
//! what `Dom::take_image_fetches` gives and hands each back
//! (`image_fetched`), which settles the requests waiting for it. `load`
//! and `error` fire in tasks of their own (`ImageTaskAction`), and a
//! request delays its node document's load event till its event has
//! fired. An update since makes an older step do nothing (the loader's
//! generation).
//!
//! A `<video>`'s `poster` is loaded the same way (Blink's
//! `HTMLVideoElement` has an `ImageLoader` too): its requests wait and delay
//! the load event as an `<img>`'s, but no event tells of them.
//!
//! The DOM keeps the file and its natural size, which the host read from
//! its header; raster decodes it when it draws it. An element in a
//! document no window shows doesn't load (`createHTMLDocument`'s).

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use elise::{External, Gc, GcObject, HeapVector, Member, Persistent};
pub use gfx::{Image, SvgImageRef, SvgImageWatch};

use crate::{
    Cx, Dom, DomString, EndedLoad, NodeId, NodeRef, QualifiedName, ResourceInitiator,
    ResourceTiming, ScriptCors, names, sites,
};

/// The origin component of [`ImageCacheKey`]: tuple origins share entries
/// across same-origin documents in the same `Dom`, while opaque origins and
/// URL-less documents are keyed by their canonical `origin_document`'s
/// `NodeId` so repeated lookups in the same document (or an `about:blank` /
/// `about:srcdoc` child inheriting its `SecurityOrigin`) match without
/// colliding across distinct opaque documents.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ImageOriginKey {
    Tuple(url::Origin),
    Document(NodeId),
}

/// Key for the shared list of available images (HTML §4.8.4.3, extended with
/// `origin` for `no-cors` as well because one `ImageCache` serves every
/// document in a `Dom`, preventing cross-origin taint bypass between same-site
/// iframes).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageCacheKey {
    pub url: String,
    pub cors: Option<ScriptCors>,
    pub origin: ImageOriginKey,
}

/// An image request's state (HTML's; Blink has no partially available
/// state for a still image either).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImageRequestState {
    /// Being fetched, or waiting to be.
    #[default]
    Unavailable,
    CompletelyAvailable,
    Broken,
}

/// An image request: its state, its URL (empty for none), its image once
/// available, the density its source has (`srcset`'s, else 1: its natural
/// size is the image's over it), and the `decode()` promises waiting for
/// it to load (their numbers, the engine's to settle).
struct ImageRequest {
    state: ImageRequestState,
    url: String,
    /// Post-autoupgrade network/cache URL when Mixed Content autoupgrading
    /// rewrote `url` (`None` when the fetch URL matches `url`).
    fetch_url: Option<String>,
    cors: Option<ScriptCors>,
    origin: Option<ImageOriginKey>,
    origin_clean: bool,
    image: Option<Image>,
    density: f64,
    decodes: Vec<u64>,
    /// It waits for its lazy load (HTML's lazy load resumption steps): not
    /// fetched until its element nears the viewport (`resume_lazy_image`).
    deferred: bool,
}

impl Default for ImageRequest {
    fn default() -> Self {
        Self::new(
            ImageRequestState::default(),
            String::new(),
            None,
            None,
            true,
            None,
        )
    }
}

impl ImageRequest {
    fn new(
        state: ImageRequestState,
        url: String,
        cors: Option<ScriptCors>,
        origin: Option<ImageOriginKey>,
        origin_clean: bool,
        image: Option<Image>,
    ) -> Self {
        Self {
            state,
            url,
            fetch_url: None,
            cors,
            origin,
            origin_clean,
            image,
            density: 1.0,
            decodes: Vec::new(),
            deferred: false,
        }
    }

    fn matches_key(&self, key: &ImageCacheKey) -> bool {
        self.url == key.url && self.cors == key.cors && self.origin.as_ref() == Some(&key.origin)
    }

    fn matches_fetch_key(&self, key: &ImageCacheKey) -> bool {
        self.fetch_url.as_deref().unwrap_or(&self.url) == key.url
            && self.cors == key.cors
            && self.origin.as_ref() == Some(&key.origin)
    }

    /// Its image's natural size over its density, rounded: what layout
    /// sizes its box by (Blink's is fractional; machopo's boxes take whole
    /// pixels of it).
    fn natural_size(&self) -> Option<gfx::Size> {
        self.corrected_size(base::numerics::clamp_round::<u32>)
    }

    /// Its image's natural size over its density, truncated: what
    /// `naturalWidth` and `naturalHeight` give (Blink's
    /// `HTMLImageElement::naturalWidth`, the fractional size made an
    /// integer).
    fn natural_size_truncated(&self) -> Option<gfx::Size> {
        self.corrected_size(base::numerics::clamp_floor::<u32>)
    }

    fn corrected_size(&self, to_integer: fn(f64) -> u32) -> Option<gfx::Size> {
        let (size, [width_given, height_given]) = self.image.as_ref()?.size_given();
        if self.density == 1.0 {
            return Some(size);
        }
        let corrected = |length: u32, given: bool| {
            if given {
                to_integer(f64::from(length) / self.density)
            } else {
                length
            }
        };
        Some(gfx::Size {
            width: corrected(size.width, width_given),
            height: corrected(size.height, height_given),
        })
    }
}

/// An element's requests; the `decode()` promises asked while its update's
/// microtask is queued, for the request it makes (`upcoming`); and those
/// asked when the current request was available, with the current
/// request's count then (`serial`, how many times the current request was
/// replaced: one replaced since rejects them).
#[derive(Default)]
struct Requests {
    current: ImageRequest,
    pending: Option<ImageRequest>,
    upcoming: Vec<u64>,
    ready: Vec<(u64, u64)>,
    serial: u64,
}

impl Requests {
    /// The images its requests wait for: an unavailable request's, not
    /// one waiting for its lazy load.
    fn waited(&self) -> impl Iterator<Item = &ImageRequest> {
        [Some(&self.current), self.pending.as_ref()]
            .into_iter()
            .flatten()
            .filter(|request| {
                request.state == ImageRequestState::Unavailable
                    && !request.deferred
                    && !request.url.is_empty()
            })
    }

    /// Whether a request of its waits for the image at `key`.
    fn wait_for(&self, key: &ImageCacheKey) -> bool {
        self.waited().any(|request| request.matches_fetch_key(key))
    }

    /// The keys of the images its requests wait for.
    fn waited_keys(&self) -> Vec<ImageCacheKey> {
        self.waited()
            .filter_map(|request| {
                Some(ImageCacheKey {
                    url: request
                        .fetch_url
                        .clone()
                        .unwrap_or_else(|| request.url.clone()),
                    cors: request.cors,
                    origin: request.origin.clone()?,
                })
            })
            .collect()
    }

    /// `request` as the current request: the old one's `decode()` promises
    /// waiting for it, returned to reject.
    fn replace_current(&mut self, request: ImageRequest) -> Vec<u64> {
        let old = std::mem::replace(&mut self.current, request);
        self.serial = self.serial.wrapping_add(1);
        old.decodes
    }
}

/// The requests of an `<img>`, or of a `<video>` for its poster (Blink's
/// `ImageLoader`), made at its first update.
#[derive(GcObject)]
pub struct ImageLoader {
    /// Taken and put back (a move, no borrow).
    requests: External<Cell<Option<Box<Requests>>>>,
    /// How many times its image data was updated: a microtask, a fetch's
    /// step or a task for an older update does nothing.
    generation: Cell<u64>,
    /// Its microtask is queued (`run_image_update`): one at a time, which
    /// runs for the latest update.
    microtask_queued: Cell<bool>,
    /// The microtask is its lazy load's resumption (`resume_lazy_image`).
    resuming: Cell<bool>,
    /// Its latest update is HTML's "react to environment changes"
    /// (`reselect_image`): one that fails fires no `error`.
    reacting: Cell<bool>,
    /// Its latest update began lazy (its `loading` lazy, a window): its
    /// requests don't delay the load event, though `loading` changed since
    /// (Chrome's `lazy_image_load_state_`, set as the update begins).
    lazy_update: Cell<bool>,
    /// The document whose list of `<img>`s that select again when the
    /// environment changes it is in (`responsive_images`), if any.
    listed_in: Member<crate::Node>,
    /// The document whose load event it delays, if it does.
    delaying: Member<crate::Node>,
}

/// An `<img>` in its document's list of those that select again when the
/// environment changes, held weakly (`Cx::responsive_images`).
#[derive(GcObject)]
pub struct ResponsiveImage {
    element: elise::WeakMember<crate::Node>,
}

/// The list of available images, the DOM's documents' (by URL), and the
/// URLs the host is yet to fetch, each with the document that asked first
/// (whose requests a frame's network idleness counts: Blink's document's
/// `ResourceFetcher` has the request, another document's finds it in the
/// memory cache). A `RefCell`: the DOM's operations reach
/// it through `&Cx`, borrowed within one step, only on an image's path.
#[derive(Default)]
pub(crate) struct ImageCache {
    entries: HashMap<ImageCacheKey, CacheEntry>,
    /// The documents that use each image entry (an `<img>`'s request that
    /// fetched it or took it from the list, a background), by id: an
    /// image no document uses leaves the list (Blink's memory cache is
    /// weak, each document's `ResourceFetcher` keeping what it used till
    /// it shuts down; `release_document_images`). A request that holds
    /// the image keeps it still, along with its own `origin_clean` flag.
    users: HashMap<ImageCacheKey, Vec<NodeId>>,
    fetches: Vec<ImageFetch>,
    /// The documents that use an image entry another document's request is
    /// loading, with what in each asked for it and when, on the clock of
    /// their time origins: told of the load as it ends.
    joined: HashMap<ImageCacheKey, Vec<(NodeId, ResourceInitiator, Instant)>>,
    /// The loads that are over without the host having sent any, for the
    /// documents' `performance` (`Cx::take_ended_image_loads`): of images
    /// a document found here, or its policy refused.
    ended: Vec<EndedLoad>,
    /// The image entries loading for a background, with the documents
    /// whose backgrounds wait for each: their load waits for them (an
    /// element's request delays it by its count instead), and one no such
    /// document still uses is no longer wanted (`take_unwanted_images`).
    backgrounds: HashMap<ImageCacheKey, Vec<NodeId>>,
    /// Current animation frame index per `(local_root_document, image_id)`
    /// updated by the renderer's animation controller so `canvas.drawImage`,
    /// `createPattern`, and `createImageBitmap` read the currently shown frame
    /// without storing per-frame state on DOM nodes.
    animated_frames: HashMap<(NodeId, u64), u32>,
}

impl ImageCache {
    /// `document` uses the image at `key` (once): whether it didn't yet.
    fn use_image(&mut self, key: &ImageCacheKey, document: NodeId) -> bool {
        let documents = self.users.entry(key.clone()).or_default();
        let first = !documents.contains(&document);
        if first {
            documents.push(document);
        }
        first
    }

    /// `initiator`, of `document`, which didn't use the image at `key` yet,
    /// found it here at `now`: a load of the document's too (Blink's
    /// `ResourceFetcher::DidLoadResourceFromMemoryCache`), over at once,
    /// or as the request it is loading by ends.
    fn found_by(
        &mut self,
        key: &ImageCacheKey,
        document: NodeId,
        initiator: ResourceInitiator,
        now: Instant,
    ) {
        if !EndedLoad::tells_of(&key.url) {
            return;
        }
        match self.entries.get(key) {
            Some(CacheEntry::Loading(_)) => {
                let joined = self.joined.entry(key.clone()).or_default();
                joined.push((document, initiator, now));
            }
            Some(CacheEntry::Loaded(.., response)) => {
                let ended = EndedLoad::unknown(document, key.url.clone(), initiator, now, now);
                self.ended.push(ended.found_as(response.as_deref()));
            }
            None => {}
        }
    }

    /// A background of `document` waits for the image at `key` (once).
    fn wait_as_background(&mut self, key: ImageCacheKey, document: NodeId) {
        let documents = self.backgrounds.entry(key).or_default();
        if !documents.contains(&document) {
            documents.push(document);
        }
    }

    /// Whether `document` still uses the image at `key`: it hasn't shut
    /// down since it asked for it (`release_document_images`).
    fn used_by(&self, key: &ImageCacheKey, document: NodeId) -> bool {
        self.users
            .get(key)
            .is_some_and(|documents| documents.contains(&document))
    }
}

enum CacheEntry {
    /// Fetching: the elements whose requests wait for it, by id.
    Loading(Vec<NodeId>),
    /// Decoded image together with whether it is origin-clean for `key.origin`,
    /// and what its response was, as `Cx::image_fetched_as` was told.
    Loaded(Image, bool, Option<Box<ResourceTiming>>),
}

/// The document's Content Security Policy refused a request: it isn't
/// made, nor waited for, and the console has been told. Whoever asks again
/// is told again, so a caller that asks as often as it styles keeps what
/// was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefusedByPolicy;

/// An image the host is to fetch (`Dom::take_image_fetches`): its cache key
/// (`url`, `cors`, `origin`), the document that asked first, and who in it
/// asked (an `<img>`, or a stylesheet for a background).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageFetch {
    pub key: ImageCacheKey,
    pub document: NodeId,
    pub initiator: crate::LoadInitiator,
    /// Whether the document's `performance` tells of it
    /// (`BackgroundAsker::told`).
    pub told: bool,
    /// Snapshotted referrer policy (`<img>`'s `referrerpolicy` falling back to
    /// its document's policy; `Default` for stylesheet background images).
    pub referrer_policy: crate::ReferrerPolicy,
    /// Whether `ResourceRequest::upgrade_if_insecure` must be set so `net`
    /// upgrades insecure redirect hops.
    pub upgrade_if_insecure: bool,
}

/// Who asks for a background's image (`Cx::background_image_for`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundAsker {
    /// Its stylesheet; or the element, for an attribute of its
    /// (`<body background>`).
    pub initiator: crate::LoadInitiator,
    /// `Default` inherits the document's policy; external HTTP(S)
    /// stylesheets pass their own resolved non-default policy.
    pub referrer_policy: crate::ReferrerPolicy,
    /// Whether the document's `performance` tells of it: not of what a
    /// sheet script may not read asks for (Blink's
    /// `FetchParameters::SetFromOriginDirtyStyleSheet`).
    pub told: bool,
    /// The CORS mode it is fetched with: a mask's (css-masking 1), whose
    /// pixels show in what they let through; a background's has none.
    pub cors: Option<ScriptCors>,
}

impl BackgroundAsker {
    /// The stylesheet at `url` (none: no one in particular), which script
    /// may read.
    pub fn of_sheet(url: Option<&Arc<str>>) -> Self {
        Self {
            initiator: url.map_or(crate::LoadInitiator::Other, |url| {
                crate::LoadInitiator::Stylesheet(url.clone())
            }),
            referrer_policy: crate::ReferrerPolicy::Default,
            told: true,
            cors: None,
        }
    }
}

/// What an element's image task does (`Cx::queue_image_task`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageTaskAction {
    /// `load` (or `error`) fires for the request of the generation.
    Event { load: bool, generation: u64 },
    /// A `decode()` promise of an image available when it was asked:
    /// resolved if the current request is still the one it was.
    Decode { promise: u64 },
    /// A `decode()` promise rejected (its request was replaced).
    Reject { promise: u64 },
}

/// What an image's event task found (`Cx::take_image_event`): the event to
/// fire (none for an `error` of a reaction to environment changes, nor for a
/// poster), and
/// the `decode()` promises to resolve (`load`) or reject.
pub struct ImageEvent {
    pub load: bool,
    pub fire: bool,
    pub decodes: Vec<u64>,
}

/// What `decode()` does (`Cx::image_decode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageDecode {
    /// Its promise, numbered, settled in a task or by the current
    /// request's event.
    Pending(u64),
    /// Rejected now: the element's document isn't fully active.
    Reject,
}

/// What an `<img>` is as a canvas's image source (`drawImage`,
/// `createPattern`; Blink's `GetSourceImageForCanvas`).
pub enum ImageForCanvas {
    /// Nothing to draw yet: no request, its image not loaded, or of no
    /// size; or its image data being updated (Chrome's `ImageComplete()`
    /// is false: an update's microtask queued, or a pending request).
    Nothing,
    /// Its current request is broken: an `InvalidStateError`.
    Broken,
    /// Its image: the file, its natural size (the image's own, not over
    /// the density), its source's density, and whether a canvas that draws
    /// it stays origin-clean.
    Image {
        data: gfx::ImageData,
        size: gfx::Size,
        density: f64,
        origin_clean: bool,
    },
    Svg(SvgForCanvas),
}

/// An `<img>`'s image that is an SVG file, as a canvas's image source.
pub struct SvgForCanvas {
    pub image: SvgImageRef,
    /// Over its source's density.
    pub natural: gfx::svg::SvgNaturalSize,
    /// Whether a canvas that draws it stays origin-clean.
    pub origin_clean: bool,
}

/// What layout draws for an element (`Cx::image_state`): an image its
/// natural size over its source's density.
pub enum ImageState {
    Loading,
    Loaded(Image),
    Failed,
}

/// The attributes whose change updates an `<img>`'s image data (HTML's
/// relevant mutations: `srcset` and `sizes` select among sources).
fn is_relevant(local: names::NameId) -> bool {
    matches!(
        local,
        names::local::SRC
            | names::local::SRCSET
            | names::local::SIZES
            | names::local::CROSSORIGIN
            | names::local::REFERRERPOLICY
    )
}

impl Dom {
    /// The URLs the DOM's images wait for, with the document that asked
    /// first, taken: the host fetches each and hands it back
    /// (`Cx::image_fetched`).
    pub fn take_image_fetches(&self) -> Vec<ImageFetch> {
        std::mem::take(&mut self.changes.images.borrow_mut().fetches)
    }

    /// Records the currently playing animation frame index for `image_id`
    /// within the local root owning `root_document` (`0` clears the override).
    pub fn set_animated_image_frame(&self, root_document: NodeId, image_id: u64, frame_index: u32) {
        let mut cache = self.changes.images.borrow_mut();
        if frame_index == 0 {
            cache.animated_frames.remove(&(root_document, image_id));
        } else {
            cache
                .animated_frames
                .insert((root_document, image_id), frame_index);
        }
    }

    /// Removes all recorded animation frame overrides owned by `root_document`.
    pub fn clear_animated_image_frames(&self, root_document: NodeId) {
        self.changes
            .images
            .borrow_mut()
            .animated_frames
            .retain(|&(doc, _), _| doc != root_document);
    }

    /// Takes only the image fetches whose `document` satisfies `pred`, in
    /// order, retaining fetches belonging to other documents.
    pub fn take_image_fetches_for(&self, mut pred: impl FnMut(NodeId) -> bool) -> Vec<ImageFetch> {
        let mut images = self.changes.images.borrow_mut();
        let mut taken = Vec::new();
        let mut kept = Vec::new();
        for fetch in images.fetches.drain(..) {
            if pred(fetch.document) {
                taken.push(fetch);
            } else {
                kept.push(fetch);
            }
        }
        images.fetches = kept;
        taken
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// Canonical CORS settings attribute state of `element` (`None` = No CORS).
    pub fn image_cors(&self, element: NodeRef<'gc>) -> Option<ScriptCors> {
        self.attribute_value_by_id(element, names::local::CROSSORIGIN)
            .map(|value| ScriptCors::from_attribute(&value.borrow().to_str()))
    }

    /// Stable [`ImageOriginKey`] for `document` (reusing its `SecurityOrigin`
    /// tuple or canonical `origin_document` `NodeId` for opaque / URL-less
    /// documents).
    pub fn image_origin_key(&self, document: NodeRef<'gc>) -> ImageOriginKey {
        match self.document_origin(document) {
            Some(tuple @ url::Origin::Tuple(..)) => ImageOriginKey::Tuple(tuple),
            Some(url::Origin::Opaque(_)) | None => {
                ImageOriginKey::Document(self.node_id(self.origin_document(document)))
            }
        }
    }

    fn image_origin_key_by_id(&self, document: NodeId) -> ImageOriginKey {
        self.node_by_id(document)
            .map_or(ImageOriginKey::Document(document), |doc| {
                self.image_origin_key(doc)
            })
    }

    /// Builds the [`ImageCacheKey`] for `url` requested by `document` under
    /// `cors`.
    pub fn image_cache_key(
        &self,
        document: NodeRef<'gc>,
        url: String,
        cors: Option<ScriptCors>,
    ) -> ImageCacheKey {
        ImageCacheKey {
            url,
            cors,
            origin: self.image_origin_key(document),
        }
    }

    /// The text `element`, an `<img>`, stands for: its `alt`, else its
    /// `title` (Blink's `HTMLImageElement::AltText`).
    pub fn image_alt_text(&self, element: NodeRef<'gc>) -> Option<DomString> {
        [names::local::ALT, names::local::TITLE]
            .into_iter()
            .find_map(|name| self.attribute_value_by_id(element, name))
            .map(|text| text.to_owned())
    }

    /// Whether `element` is an `<img>` with no image to show, nor one on its
    /// way, that shows the text it stands for in its place (`ua_shadow`;
    /// Blink's `!ImageLoader::ImageIsPotentiallyAvailable`). One that never
    /// had a source shows it only if it has any: a page may be yet to give it
    /// one (Blink's `HTMLImageLoader::NoImageResourceToLoad`).
    pub(crate) fn img_lacks_image(&self, element: NodeRef<'gc>) -> bool {
        if !self.is_img(element) {
            return false;
        }
        let chooses = self.image_uses_srcset_or_picture(element);
        if let Some(loader) = self.image_loader(element) {
            let queued = loader.microtask_queued.get();
            if queued && (chooses || self.image_src(element).is_some()) {
                return false;
            }
            let has_one = self.read_requests(loader, |requests| {
                let current = &requests.current;
                current.state != ImageRequestState::Broken && !current.url.is_empty()
            });
            if has_one {
                return false;
            }
        }
        chooses
            || self
                .attribute_value_by_id(element, names::local::SRC)
                .is_some()
            || self
                .image_alt_text(element)
                .is_some_and(|text| !text.is_empty())
    }

    /// `element` may show another image, or none, now: its boxes are built
    /// again, and an `<img>` gets, or loses, what it shows in place of one.
    fn image_changed(&self, element: NodeRef<'gc>) {
        self.set_needs_reattach(element);
        if self.is_img(element) {
            self.shadow_tree_type_changed(element);
        }
    }

    /// Whether `element` is an HTML `<img>`.
    pub fn is_img(&self, element: NodeRef<'gc>) -> bool {
        self.qualified_name(element) == Some(QualifiedName::html(names::local::IMG))
    }

    /// An attribute of `element` named `local` changed (`form::kind`'s
    /// control attributes, which the relevant ones are among): an `<img>`'s,
    /// or a `<source>`'s in a `<picture>` (its `srcset`, `sizes`, `media`,
    /// `type`), whose later `<img>`s select again.
    pub(crate) fn image_attribute_changed(
        &self,
        element: NodeRef<'gc>,
        local: names::NameId,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        if is_relevant(local) && self.is_img(element) {
            // HTML's relevant mutations for `<img>`: `referrerpolicy` only
            // triggers an update when its enumerated state actually changes
            // (so e.g. absent -> invalid, empty -> invalid, or case-only
            // changes do not restart "update the image data").
            if local == names::local::REFERRERPOLICY {
                let state = |value: Option<&str>| {
                    value
                        .and_then(crate::ReferrerPolicy::parse_token)
                        .unwrap_or_default()
                };
                if state(old) == state(new) {
                    return;
                }
            } else if local == names::local::CROSSORIGIN
                && old.map(ScriptCors::from_attribute) == new.map(ScriptCors::from_attribute)
            {
                return;
            }
            self.update_image_data(element);
        } else if matches!(local, names::local::ALT | names::local::TITLE) && self.is_img(element) {
            self.alt_text_changed(element);
        } else if matches!(local, names::local::WIDTH | names::local::HEIGHT)
            && self.is_canvas(element)
        {
            self.canvas_size_changed(element);
        } else if local == names::local::LOADING && self.is_img(element) {
            // An update that hasn't reached its microtask begins as lazy as
            // `loading` is now (the parser sets the attributes one by one;
            // Blink's sets them all before it hears of any).
            if let Some(loader) = self.image_loader(element)
                && loader.microtask_queued.get()
            {
                loader.lazy_update.set(self.will_lazy_load(element));
            }
            // HTML: a `loading` now eager resumes a lazy load that waits.
            if !self.is_lazy_image(element) {
                self.resume_lazy_image(element);
            }
        } else if matches!(
            local,
            names::local::SRCSET | names::local::SIZES | names::local::MEDIA | names::local::TYPE
        ) && self.is_html_named(element, names::local::SOURCE)
            && let Some(parent) = self.parent(element)
            && self.is_html_named(parent, names::local::PICTURE)
        {
            self.update_images_after(self.next_sibling(element));
        }
    }

    /// `node` came into or left `parent`'s children, before `next` (HTML's
    /// relevant mutations of a `<picture>`'s): an `<img>` updates (its
    /// parent changed), a `<source>`'s later `<img>`s do. Nothing for
    /// another parent.
    pub(crate) fn picture_children_changed(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        next: Option<NodeRef<'gc>>,
    ) {
        if !self.is_html_named(parent, names::local::PICTURE) {
            return;
        }
        if self.is_img(node) {
            self.update_image_data(node);
        } else if self.is_html_named(node, names::local::SOURCE) {
            self.update_images_after(next);
        }
    }

    /// The `<img>`s from `first` on among its siblings update.
    fn update_images_after(&self, first: Option<NodeRef<'gc>>) {
        let mut at = first;
        while let Some(node) = at {
            if self.is_img(node) {
                self.update_image_data(node);
            }
            at = self.next_sibling(node);
        }
    }

    /// `element`, a `<video>`, has another `poster`, or none.
    pub(crate) fn poster_changed(&self, element: NodeRef<'gc>) {
        // One that never had any has no requests to change.
        if self.image_loader(element).is_some() || self.image_src(element).is_some() {
            self.update_image_data(element);
        }
    }

    /// `element`, an `<img>` or a `<video>` with a poster, was adopted into
    /// another document: its image data updated (HTML's relevant mutations).
    pub(crate) fn image_adopted(&self, element: NodeRef<'gc>) {
        if self.is_img(element) || self.is_video(element) && self.image_loader(element).is_some() {
            // The images it waits for its new document uses now: one its
            // update waits for still isn't asked for again, and its old
            // document's shutting down doesn't make it unwanted.
            if let Some(loader) = self.image_loader(element) {
                let waited = self.read_requests(loader, Requests::waited_keys);
                let document = self.node_id(self.document_of(element));
                let mut cache = self.changes.images.borrow_mut();
                for key in &waited {
                    cache.use_image(key, document);
                }
            }
            self.update_image_data(element);
        }
    }

    /// Whether `element`'s `loading` is in the Lazy state.
    pub fn is_lazy_image(&self, element: NodeRef<'gc>) -> bool {
        self.attribute_value_by_id(element, names::local::LOADING)
            .is_some_and(|loading| loading.borrow().to_str().eq_ignore_ascii_case("lazy"))
    }

    /// HTML's "will lazy load element steps" for `element`, an `<img>`: lazy,
    /// scripting enabled for its document (a window, and not sandboxed without
    /// `allow-scripts`; Blink's `CanExecuteScripts`).
    fn will_lazy_load(&self, element: NodeRef<'gc>) -> bool {
        let document = self.document_of(element);
        self.is_img(element)
            && self.is_lazy_image(element)
            && self.window_of(document).is_some()
            && !self.scripts_sandboxed(document)
    }

    /// HTML's "allows auto-sizes": lazy, its `sizes` `auto` or starting
    /// with `auto,` (ASCII case-insensitive; Blink's `AllowAutoSizes`).
    pub fn allows_auto_sizes(&self, element: NodeRef<'gc>) -> bool {
        self.is_lazy_image(element)
            && self
                .attribute_value_by_id(element, names::local::SIZES)
                .is_some_and(|sizes| {
                    let sizes = sizes.borrow().to_str().to_ascii_lowercase();
                    sizes == "auto" || sizes.starts_with("auto,")
                })
    }

    /// HTML's lazy load resumption steps of `element`'s request that waits
    /// for its lazy load, if one does (it neared the viewport, or its
    /// `loading` is eager now): it no longer waits for its document's lazy
    /// load observer, and its update's microtask fetches it.
    pub fn resume_lazy_image(&self, element: NodeRef<'gc>) {
        let Some(loader) = self.image_loader(element) else {
            return;
        };
        let deferred = self.read_requests(loader, |requests| {
            requests.current.deferred
                || requests
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.deferred)
        });
        if !deferred {
            return;
        }
        let document = self.document_of(element);
        if let Some(observer) = self
            .document_data(document)
            .and_then(|data| data.lazy_load_observer.get(self.gc))
        {
            self.unobserve_intersection(observer, element);
        }
        loader.resuming.set(true);
        if !loader.microtask_queued.replace(true) {
            self.queue_image_microtask(element);
        }
    }

    /// Whether `element`'s request waits for its lazy load.
    pub fn image_waits_for_lazy_load(&self, element: NodeRef<'gc>) -> bool {
        self.image_loader(element).is_some_and(|loader| {
            self.read_requests(loader, |requests| {
                requests.current.deferred
                    || requests
                        .pending
                        .as_ref()
                        .is_some_and(|pending| pending.deferred)
            })
        })
    }

    fn image_loader(&self, element: NodeRef<'gc>) -> Option<Gc<'gc, ImageLoader>> {
        self.existing_element_data(element)?.image.get(self.gc)
    }

    fn image_loader_or_new(&self, element: NodeRef<'gc>) -> Gc<'gc, ImageLoader> {
        let data = self.element_data(element);
        if let Some(loader) = data.image.get(self.gc) {
            return loader;
        }
        let loader = self.gc.alloc_in(
            &sites::OTHER,
            ImageLoaderInit {
                requests: External::new(Cell::new(None)),
                generation: Cell::new(0),
                microtask_queued: Cell::new(false),
                resuming: Cell::new(false),
                reacting: Cell::new(false),
                lazy_update: Cell::new(false),
                listed_in: None,
                delaying: None,
            },
        );
        data.image.set(self.gc, Some(loader));
        loader
    }

    /// `loader`'s requests changed by `f`. An image one of them stopped
    /// waiting for is noted: no one may want it any more
    /// (`take_unwanted_images`).
    fn with_requests<R>(
        &self,
        loader: Gc<'gc, ImageLoader>,
        f: impl FnOnce(&mut Requests) -> R,
    ) -> R {
        let cell = loader.into_ref().requests.get();
        let mut requests = cell.take().unwrap_or_default();
        let waited = requests.waited_keys();
        let result = f(&mut requests);
        let ended = waited.into_iter().filter(|key| !requests.wait_for(key));
        self.changes.image_waits_ended.borrow_mut().extend(ended);
        cell.set(Some(requests));
        result
    }

    /// `loader`'s requests, looked at.
    fn read_requests<R>(&self, loader: Gc<'gc, ImageLoader>, f: impl FnOnce(&Requests) -> R) -> R {
        let cell = loader.into_ref().requests.get();
        let requests = cell.take().unwrap_or_default();
        let result = f(&requests);
        cell.set(Some(requests));
        result
    }

    /// Whether `element`'s requests wait for the image at `key`.
    fn image_waits_for(&self, element: NodeRef<'gc>, key: &ImageCacheKey) -> bool {
        self.image_loader(element)
            .is_some_and(|loader| self.read_requests(loader, |requests| requests.wait_for(key)))
    }

    /// `element`'s `src`, or a `<video>`'s `poster` (Blink's
    /// `ImageSourceURL`), if not empty, at density 1: its source when it doesn't
    /// use `srcset` or `<picture>`.
    pub fn image_src(&self, element: NodeRef<'gc>) -> Option<(String, f64)> {
        let name = if self.is_video(element) {
            names::local::POSTER
        } else {
            names::local::SRC
        };
        let src = self.attribute_value_by_id(element, name)?;
        let src = src.borrow().to_str().into_owned();
        (!src.is_empty()).then_some((src, 1.0))
    }

    /// `url` resolved against `element`'s node document's base URL: `Err`
    /// with it if it doesn't resolve.
    pub fn resolve_image_url(&self, element: NodeRef<'gc>, url: &str) -> Result<String, String> {
        self.resolve_url(self.document_of(element), url)
            .map(String::from)
            .ok_or_else(|| url.to_owned())
    }

    /// `element`'s `src` resolved (`image_src`, `resolve_image_url`): none
    /// without one.
    fn image_source(&self, element: NodeRef<'gc>) -> Option<Result<String, String>> {
        let (src, _) = self.image_src(element)?;
        Some(self.resolve_image_url(element, &src))
    }

    /// Whether `element` is an `<img>` that uses `srcset` or `<picture>`
    /// (HTML's): its source depends on the environment, selected in its update's
    /// microtask.
    pub fn image_uses_srcset_or_picture(&self, element: NodeRef<'gc>) -> bool {
        self.is_img(element)
            && (self
                .attribute_value_by_id(element, names::local::SRCSET)
                .is_some()
                || self
                    .parent(element)
                    .is_some_and(|parent| self.is_html_named(parent, names::local::PICTURE)))
    }

    /// HTML's "update the image data" for `element` again (its environment
    /// changed: the engine selected another source). As HTML's "react to
    /// environment changes", an image that fails fires no `error` (Chrome's
    /// neither).
    pub fn reselect_image(&self, element: NodeRef<'gc>) {
        self.update_image_data(element);
        if let Some(loader) = self.image_loader(element) {
            loader.reacting.set(true);
        }
    }

    /// `element`'s current request, for `url` (resolved), shows its image at
    /// `density` now: the same image at another density changes only its
    /// natural size (Blink's `HTMLImageElement::SelectSourceURL`; HTML
    /// fetches it again: whatwg/html#4646). Whether it was that request.
    pub fn set_image_density(&self, element: NodeRef<'gc>, url: &str, density: f64) -> bool {
        let Some(loader) = self.image_loader(element) else {
            return false;
        };
        let cors = self.image_cors(element);
        let origin = self.image_origin_key(self.document_of(element));
        let changed = self.with_requests(loader, |requests| {
            let current = &mut requests.current;
            if current.url != url
                || current.cors != cors
                || current.origin.as_ref() != Some(&origin)
                || requests.pending.is_some()
            {
                return None;
            }
            Some(std::mem::replace(&mut current.density, density) != density)
        });
        if changed == Some(true) {
            self.image_changed(element);
        }
        changed.is_some()
    }

    /// `element`, which uses `srcset` or `<picture>`, in its node
    /// document's list of those to select again when the environment
    /// changes (once a document: an adopted one goes in its new document's
    /// too; held weakly: one collected leaves it).
    fn list_responsive_image(&self, loader: Gc<'gc, ImageLoader>, element: NodeRef<'gc>) {
        let document = self.document_of(element);
        if loader
            .listed_in
            .get(self.gc)
            .is_some_and(|listed| Gc::ptr_eq(listed, document))
        {
            return;
        }
        let Some(data) = self.document_data(document) else {
            return;
        };
        loader.listed_in.set(self.gc, Some(document));
        let list = match data.responsive_images.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::new(self.gc, 1);
                data.responsive_images.set(self.gc, Some(list));
                list
            }
        };
        let entry = self.gc.alloc_in(
            &sites::OTHER,
            ResponsiveImageInit {
                element: Some(element),
            },
        );
        list.push(self.gc, entry);
        // The collected ones let go of now and then, as `define`'s
        // candidates are.
        if list.len().is_power_of_two() && list.len() >= 16 {
            let mut index = 0;
            while let Some(entry) = list.get(self.gc, index) {
                if entry.element.get(self.gc).is_some() {
                    index = index.saturating_add(1);
                } else {
                    list.remove(self.gc, index);
                }
            }
        }
    }

    /// `document`'s `<img>`s that use `srcset` or `<picture>` and select
    /// their source again when its environment changes (HTML's "react to
    /// environment changes"): those alive, still its, still using them.
    pub fn responsive_images(&self, document: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
        let Some(list) = self
            .document_data(document)
            .and_then(|data| data.responsive_images.get(self.gc))
        else {
            return Vec::new();
        };
        (0..list.len())
            .filter_map(|index| list.get(self.gc, index)?.element.get(self.gc))
            .filter(|&element| {
                Gc::ptr_eq(self.document_of(element), document)
                    && self.image_uses_srcset_or_picture(element)
            })
            .collect()
    }

    /// HTML's "update the image data", up to its microtask: an image the
    /// list of available images has is the current request at once (its
    /// `load` queued); else the microtask is queued, unless the image the
    /// element selects is the one it is fetching already.
    fn update_image_data(&self, element: NodeRef<'gc>) {
        // Script that changed it asked for its load (the request is made in
        // the microtask, where no script runs).
        self.element_asked_for_load(element, false);
        let loader = self.image_loader_or_new(element);
        let generation = loader.generation.get().wrapping_add(1);
        loader.generation.set(generation);
        loader.reacting.set(false);
        loader.resuming.set(false);
        loader.lazy_update.set(self.will_lazy_load(element));
        // Those asked since an earlier update reject: the request they
        // were for won't be (Chrome rejects them as the `src` changes).
        let stale = self.with_requests(loader, |requests| std::mem::take(&mut requests.upcoming));
        self.reject_decodes(element, &stale);
        // With `srcset` or `<picture>`, the source is selected in the
        // microtask (HTML's synchronous part is for a `src` alone).
        let responsive = self.image_uses_srcset_or_picture(element);
        let document = self.document_of(element);
        let cors = self.image_cors(element);
        let selected = if responsive {
            None
        } else {
            self.image_source(element)
                .and_then(Result::ok)
                .map(|url| self.image_cache_key(document, url, cors))
        };
        // One its document's policies refuse or autoupgrade isn't taken from
        // the list here: its request, made in the microtask, is upgraded or
        // refused there (and told once).
        let listed = selected.clone().filter(|key| {
            self.would_upgrade_insecure_request(document, &key.url)
                .is_none()
                && self
                    .mixed_content_would_autoupgrade(
                        document,
                        site::mixed_content::ResourceKind::Image,
                        &key.url,
                    )
                    .is_none()
                && self.mixed_content_would_allow_request(document, &key.url)
                && self.csp_would_allow_request(
                    document,
                    site::csp::RequestDestination::Image,
                    &key.url,
                )
        });
        let available = listed
            .as_ref()
            .and_then(|key| self.take_available_image(key, element));
        if let (Some(key), Some((image, origin_clean))) = (selected.clone(), available) {
            // An update's microtask queued before is done with.
            loader.microtask_queued.set(false);
            let (rejected, ready) = self.with_requests(loader, |requests| {
                // The image it has already: its `decode()` promises stand
                // (Blink keeps its `ImageResourceContent`).
                let same = requests.current.matches_key(&key)
                    && requests.current.state == ImageRequestState::CompletelyAvailable;
                let mut rejected = requests
                    .pending
                    .take()
                    .map(|pending| pending.decodes)
                    .unwrap_or_default();
                let request = ImageRequest::new(
                    ImageRequestState::CompletelyAvailable,
                    key.url,
                    key.cors,
                    Some(key.origin),
                    origin_clean,
                    Some(image),
                );
                if !same {
                    rejected.extend(requests.replace_current(request));
                }
                // Those asked since the update: of an image available now.
                let serial = requests.serial;
                let upcoming = std::mem::take(&mut requests.upcoming);
                requests
                    .ready
                    .extend(upcoming.iter().map(|&promise| (promise, serial)));
                (rejected, upcoming)
            });
            self.reject_decodes(element, &rejected);
            for promise in ready {
                self.queue_image_task(element, ImageTaskAction::Decode { promise });
            }
            self.image_changed(element);
            self.set_delaying(loader, element, true);
            self.queue_image_task(
                element,
                ImageTaskAction::Event {
                    load: true,
                    generation,
                },
            );
            return;
        }
        // One the list is loading: waited for at once too (Blink's
        // `ShouldLoadImmediately`: its memory cache has it), the current
        // request this one, its `load` once it comes.
        if let Some(key) = listed.filter(|key| self.is_image_loading(key)) {
            // (A microtask queued before finds this request waiting.)
            let waiting = self.read_requests(loader, |requests| {
                let current = &requests.current;
                current.matches_key(&key) && current.state == ImageRequestState::Unavailable
            });
            if !waiting {
                let rejected = self.with_requests(loader, |requests| {
                    let mut rejected = requests
                        .pending
                        .take()
                        .map(|pending| pending.decodes)
                        .unwrap_or_default();
                    rejected.extend(requests.replace_current(ImageRequest::new(
                        ImageRequestState::Unavailable,
                        key.url.clone(),
                        key.cors,
                        Some(key.origin.clone()),
                        true,
                        None,
                    )));
                    rejected
                });
                self.reject_decodes(element, &rejected);
                let upgrade_if_insecure = self
                    .document_insecure_requests_policy(document)
                    .upgrades_insecure_requests();
                self.wait_for_image(element, key, upgrade_if_insecure);
                self.image_changed(element);
            }
            self.set_delaying(loader, element, true);
            return;
        }
        // No source: the image is gone at once, as Blink's loader clears
        // it for an empty URL (the microtask fires `error` for an empty
        // `src`).
        if !responsive && self.image_source(element).is_none() {
            let rejected = self.with_requests(loader, |requests| {
                let mut rejected = requests
                    .pending
                    .take()
                    .map(|pending| pending.decodes)
                    .unwrap_or_default();
                if !requests.current.url.is_empty() || requests.current.image.is_some() {
                    rejected.extend(requests.replace_current(ImageRequest::default()));
                }
                rejected
            });
            self.reject_decodes(element, &rejected);
            self.image_changed(element);
        }
        // The one it is fetching: it goes on.
        let fetching = self.read_requests(loader, |requests| {
            let waiting = requests.pending.as_ref().unwrap_or(&requests.current);
            waiting.state == ImageRequestState::Unavailable
                && !waiting.url.is_empty()
                && selected
                    .as_ref()
                    .is_some_and(|key| waiting.matches_key(key))
        });
        if fetching {
            return;
        }
        if !loader.microtask_queued.replace(true) {
            self.queue_image_microtask(element);
        }
        // One that lacked an image waits for its new source's from now on.
        if self.shows_alt_text(element) {
            self.image_changed(element);
        }
    }

    /// Whether the list of available images is loading `key`.
    fn is_image_loading(&self, key: &ImageCacheKey) -> bool {
        matches!(
            self.changes.images.borrow().entries.get(key),
            Some(CacheEntry::Loading(_))
        )
    }

    /// The image and `origin_clean` flag the list of available images has for
    /// `key`, if loaded.
    fn available_image(&self, key: &ImageCacheKey) -> Option<(Image, bool)> {
        match self.changes.images.borrow().entries.get(key)? {
            CacheEntry::Loaded(image, origin_clean, _) => Some((image.clone(), *origin_clean)),
            CacheEntry::Loading(_) => None,
        }
    }

    /// [`available_image`](Self::available_image), taken for `element`'s
    /// request: its document uses it from now on.
    fn take_available_image(
        &self,
        key: &ImageCacheKey,
        element: NodeRef<'gc>,
    ) -> Option<(Image, bool)> {
        let entry = self.available_image(key)?;
        let document = self.node_id(self.document_of(element));
        let mut cache = self.changes.images.borrow_mut();
        if cache.use_image(key, document) {
            let initiator = self.element_initiator(element);
            cache.found_by(key, document, initiator, Instant::now());
        }
        Some(entry)
    }

    /// `document` shut down (navigated away from, or discarded): the
    /// images it used that no other document does leave the list of
    /// available images (Blink's `ResourceFetcher` letting its resources
    /// go; its memory cache is weak).
    pub fn release_document_images(&self, document: NodeRef<'gc>) {
        let id = self.node_id(document);
        let mut cache = self.changes.images.borrow_mut();
        let ImageCache {
            entries,
            users,
            joined,
            backgrounds,
            animated_frames,
            ..
        } = &mut *cache;
        animated_frames.retain(|&(doc, _), _| doc != id);
        let mut loading = Vec::new();
        users.retain(|key, documents| {
            let had = documents.len();
            documents.retain(|&user| user != id);
            // One loading it used may be wanted no more (its requests wait
            // still, for `take_unwanted_images` to look at).
            if documents.len() != had && matches!(entries.get(key), Some(CacheEntry::Loading(_))) {
                loading.push(key.clone());
            }
            if !documents.is_empty() {
                return true;
            }
            if matches!(entries.get(key), Some(CacheEntry::Loaded(..))) {
                entries.remove(key);
            }
            false
        });
        joined.retain(|_, documents| {
            documents.retain(|&(user, ..)| user != id);
            !documents.is_empty()
        });
        // Its backgrounds wait no more, nor does a load for them.
        backgrounds.retain(|_, documents| {
            documents.retain(|&user| user != id);
            !documents.is_empty()
        });
        drop(cache);
        self.changes.image_waits_ended.borrow_mut().extend(loading);
    }

    /// The requests of the images loading that no one wants any more
    /// (Blink's `Resource::DidRemoveClientOrObserver` scheduling its
    /// loader's cancel): no element's request waits for one, of a document
    /// that still uses it, nor a background of such a document. Each that
    /// `ours` says is its caller's to cancel is taken: its request no
    /// longer recorded, the image no longer loading (one asked for again
    /// is fetched again), the elements it held let go; one not sent yet
    /// isn't. One another caller sent is left to it. Only those an
    /// element stopped waiting for, or a document that shut down used, are
    /// looked at.
    pub(crate) fn take_unwanted_images(&self, mut ours: impl FnMut(u64) -> bool) -> Vec<u64> {
        let ended = std::mem::take(&mut *self.changes.image_waits_ended.borrow_mut());
        if ended.is_empty() {
            return Vec::new();
        }
        let ended: std::collections::HashSet<ImageCacheKey> = ended.into_iter().collect();
        let mut taken = Vec::new();
        let mut left = Vec::new();
        for key in ended {
            let waiting = match self.changes.images.borrow().entries.get(&key) {
                Some(CacheEntry::Loading(waiting)) => waiting.clone(),
                _ => continue,
            };
            let element_waits = waiting.iter().any(|&id| {
                self.node_by_id(id).is_some_and(|element| {
                    let document = self.node_id(self.document_of(element));
                    self.changes.images.borrow().used_by(&key, document)
                        && self.image_waits_for(element, &key)
                })
            });
            // A document's backgrounds wait till it shuts down
            // (`release_document_images` takes it out of the list).
            let background_waits = self.changes.images.borrow().backgrounds.contains_key(&key);
            if element_waits || background_waits {
                continue;
            }
            let requests: Vec<u64> = self
                .changes
                .sent_images
                .borrow()
                .iter()
                .filter(|(_, sent)| sent.key == key)
                .map(|(&request_id, _)| request_id)
                .collect();
            if !requests.iter().all(|&request_id| ours(request_id)) {
                left.push(key);
                continue;
            }
            {
                let mut sent = self.changes.sent_images.borrow_mut();
                for request_id in &requests {
                    sent.remove(request_id);
                }
            }
            taken.extend(requests);
            {
                let mut cache = self.changes.images.borrow_mut();
                cache.entries.remove(&key);
                cache.joined.remove(&key);
                cache.backgrounds.remove(&key);
                cache.fetches.retain(|fetch| fetch.key != key);
            }
            // Those it held for it are held only for what else they wait
            // for (as its coming lets them go).
            for id in waiting {
                if let Some(element) = self.node_by_id(id) {
                    self.let_go_pending_image(element);
                    if self.image_waits_for_any(element) {
                        self.hold_pending_image(element);
                    }
                }
            }
        }
        self.changes.image_waits_ended.borrow_mut().extend(left);
        taken
    }

    /// Whether a request of `element`'s waits for an image to come.
    fn image_waits_for_any(&self, element: NodeRef<'gc>) -> bool {
        self.image_loader(element).is_some_and(|loader| {
            self.read_requests(loader, |requests| requests.waited().next().is_some())
        })
    }

    /// Evicts every loaded entry in the list of available images whose resource
    /// URL belongs to `origin` (for `Clear-Site-Data: "cache"` / `"*"`),
    /// preserving in-flight `Loading` entries and images already held by active
    /// `<img>` elements.
    pub fn clear_loaded_images_for_origin(&self, origin: &url::Origin) {
        if !origin.is_tuple() {
            return;
        }
        let mut cache = self.changes.images.borrow_mut();
        let ImageCache { entries, users, .. } = &mut *cache;
        let doomed: Vec<ImageCacheKey> = entries
            .iter()
            .filter(|(key, entry)| {
                matches!(entry, CacheEntry::Loaded(..))
                    && url::Url::parse(&key.url).is_ok_and(|url| url.origin() == *origin)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in doomed {
            entries.remove(&key);
            users.remove(&key);
        }
    }

    fn queue_image_microtask(&self, element: NodeRef<'gc>) {
        let updates = &self.changes.image_updates;
        let list = match updates.take() {
            Some(list) => list,
            None => Persistent::new(self.gc, HeapVector::new(self.gc, 1)),
        };
        list.get(self.gc).push(self.gc, element);
        updates.set(Some(list));
        self.changes
            .microtasks
            .set(self.changes.microtasks.get() | crate::Microtasks::IMAGES);
    }

    /// The `<img>`s whose image data's microtask is due, taken (the
    /// engine's microtask runs `run_image_update` for each).
    pub fn take_image_updates(&self) -> Vec<NodeRef<'gc>> {
        let Some(list) = self.changes.image_updates.take() else {
            return Vec::new();
        };
        let updates = list.get(self.gc);
        let taken: Vec<NodeRef<'gc>> = (0..updates.len())
            .filter_map(|index| updates.get(self.gc, index))
            .collect();
        updates.clear(self.gc);
        self.changes.image_updates.set(Some(list));
        taken
    }

    /// The rest of "update the image data", in its microtask, with the
    /// source the engine selected (`selected`: its URL as written and its
    /// density; `image_src` for an element that doesn't use `srcset` or
    /// `<picture>`): none is no image (an error with a `src`, an empty one,
    /// as in Chrome: HTML says `srcset` and `<picture>` are errors too);
    /// one that doesn't resolve is a broken image and `error`; any other is
    /// a new request (the pending one if the current has its image), its
    /// image taken from the list of available images or fetched.
    pub fn run_image_update(&self, element: NodeRef<'gc>, selected: Option<(String, f64)>) {
        let Some(loader) = self.image_loader(element) else {
            return;
        };
        // One its update found an image for at once since does nothing.
        if !loader.microtask_queued.replace(false) {
            return;
        }
        let generation = loader.generation.get();
        let document = self.document_of(element);
        let has_window = self.window_of(document).is_some();
        let resuming = loader.resuming.replace(false);
        if self.image_uses_srcset_or_picture(element) {
            self.list_responsive_image(loader, element);
        }
        // HTML's lazy load resumption steps fetch the URL the update
        // resolved then; one whose source size is its width
        // (`sizes="auto"`) selects again, laid out now.
        let selected = match resuming && !self.allows_auto_sizes(element) {
            true => self
                .read_requests(loader, |requests| {
                    [requests.pending.as_ref(), Some(&requests.current)]
                        .into_iter()
                        .flatten()
                        .find(|request| request.deferred)
                        .map(|request| (request.url.clone(), request.density))
                })
                .or(selected),
            false => selected,
        };
        let cors = self.image_cors(element);
        let lazy = self.will_lazy_load(element);
        let density = selected.as_ref().map_or(1.0, |(_, density)| *density);
        let source = selected.map(|(url, _)| self.resolve_image_url(element, &url));
        match source {
            None | Some(Err(_)) => {
                let rejected = self.with_requests(loader, |requests| {
                    let mut rejected = std::mem::take(&mut requests.upcoming);
                    if let Some(pending) = requests.pending.take() {
                        rejected.extend(pending.decodes);
                    }
                    let url = match &source {
                        Some(Err(src)) => src.clone(),
                        _ => String::new(),
                    };
                    rejected.extend(requests.replace_current(ImageRequest::new(
                        ImageRequestState::Broken,
                        url,
                        cors,
                        None,
                        true,
                        None,
                    )));
                    rejected
                });
                self.reject_decodes(element, &rejected);
                self.image_changed(element);
                // No image is an error with a `src` (an empty one).
                let tells = self.is_img(element)
                    && self
                        .attribute_value_by_id(element, names::local::SRC)
                        .is_some();
                if tells && has_window {
                    self.set_delaying(loader, element, true);
                    self.queue_image_task(
                        element,
                        ImageTaskAction::Event {
                            load: false,
                            generation,
                        },
                    );
                } else {
                    self.set_delaying(loader, element, false);
                }
            }
            Some(Ok(url)) => {
                let key = self.image_cache_key(document, url, cors);
                // The pending request is for it already: it takes those
                // asked since. With no window to load it, they reject.
                let (fetching, upcoming) = self.with_requests(loader, |requests| {
                    let upcoming = std::mem::take(&mut requests.upcoming);
                    match requests
                        .pending
                        .as_mut()
                        .filter(|pending| pending.matches_key(&key))
                    {
                        Some(pending) if has_window => {
                            pending.decodes.extend(upcoming);
                            // One that waits for its lazy load, resumed:
                            // fetched now.
                            let resumed = resuming && std::mem::take(&mut pending.deferred);
                            (if resumed { Some(true) } else { Some(false) }, Vec::new())
                        }
                        _ => (None, upcoming),
                    }
                });
                match fetching {
                    Some(true) => return self.fetch_request(element, loader, key),
                    Some(false) => return,
                    None => {}
                }
                if !has_window {
                    self.reject_decodes(element, &upcoming);
                    return;
                }
                // The image the current request is waiting for: it goes on,
                // those asked since its.
                let waiting = self.with_requests(loader, |requests| {
                    let current = &mut requests.current;
                    let waiting = current.matches_key(&key)
                        && current.state == ImageRequestState::Unavailable
                        && requests.pending.is_none();
                    if waiting {
                        current.density = density;
                        current.decodes.extend(upcoming.iter().copied());
                    }
                    (
                        waiting,
                        waiting && resuming && std::mem::take(&mut current.deferred),
                    )
                });
                match waiting {
                    (true, true) => return self.fetch_request(element, loader, key),
                    (true, false) => return,
                    _ => {}
                }
                // The image the current request has: kept (Blink keeps its
                // `ImageResourceContent`, its `decode()`s standing), `load`
                // again, at the density selected now.
                let kept = self.with_requests(loader, |requests| {
                    let current = &mut requests.current;
                    if !current.matches_key(&key)
                        || current.state != ImageRequestState::CompletelyAvailable
                    {
                        return None;
                    }
                    current.density = density;
                    let rejected = requests
                        .pending
                        .take()
                        .map(|pending| pending.decodes)
                        .unwrap_or_default();
                    let serial = requests.serial;
                    requests
                        .ready
                        .extend(upcoming.iter().map(|&promise| (promise, serial)));
                    Some(rejected)
                });
                if let Some(rejected) = kept {
                    self.reject_decodes(element, &rejected);
                    for &promise in &upcoming {
                        self.queue_image_task(element, ImageTaskAction::Decode { promise });
                    }
                    self.image_changed(element);
                    self.set_delaying(loader, element, true);
                    self.queue_image_task(
                        element,
                        ImageTaskAction::Event {
                            load: true,
                            generation,
                        },
                    );
                    return;
                }
                let mut request = ImageRequest::new(
                    ImageRequestState::Unavailable,
                    key.url.clone(),
                    key.cors,
                    Some(key.origin.clone()),
                    true,
                    None,
                );
                request.density = density;
                request.decodes = upcoming;
                // A lazy one the list of available images doesn't have
                // waits for its element to near the viewport (Chrome's
                // `ShouldLoadImmediately` takes one its memory cache has).
                request.deferred = lazy && !resuming && self.available_image(&key).is_none();
                let deferred = request.deferred;
                // HTML: a current request that has its image keeps it
                // while the new one loads (the pending request).
                let rejected = self.with_requests(loader, |requests| {
                    if requests.current.state == ImageRequestState::CompletelyAvailable {
                        requests
                            .pending
                            .replace(request)
                            .map(|old| old.decodes)
                            .unwrap_or_default()
                    } else {
                        let mut rejected = requests
                            .pending
                            .take()
                            .map(|old| old.decodes)
                            .unwrap_or_default();
                        rejected.extend(requests.replace_current(request));
                        rejected
                    }
                });
                self.reject_decodes(element, &rejected);
                if deferred {
                    // HTML's "start intersection-observing a lazy loading
                    // element".
                    self.set_delaying(loader, element, false);
                    if let Some(observer) = self.lazy_load_observer(document) {
                        self.observe_intersection(observer, element);
                    }
                    self.image_changed(element);
                    return;
                }
                self.fetch_request(element, loader, key);
            }
        }
    }

    /// `element`'s request for `key` (not one that waits for its lazy
    /// load, or one resumed): taken from the list of available images, or
    /// fetched.
    fn fetch_request(
        &self,
        element: NodeRef<'gc>,
        loader: Gc<'gc, ImageLoader>,
        key: ImageCacheKey,
    ) {
        // Fetch §4.1 order before consulting the shared list of available
        // images: (1) upgrade-insecure-requests / Mixed Content Level 2
        // autoupgrade, (2) CSP (Report-Only on pre-upgrade URL, Enforce on
        // effective URL), (3) Mixed Content block. A refused request is a
        // broken image, as one whose load failed.
        let at = crate::CspContext::document(self.document_of(element));
        let kind = if self.image_uses_srcset_or_picture(element) {
            site::mixed_content::ResourceKind::ImageSet
        } else {
            site::mixed_content::ResourceKind::Image
        };
        let prepared = self.prepare_request_url(at, kind, &key.url);
        let fetch_key =
            if prepared.url != key.url {
                self.with_requests(loader, |requests| {
                    if let Some(pending) = requests.pending.as_mut().filter(|r| {
                        r.matches_key(&key) && r.state == ImageRequestState::Unavailable
                    }) {
                        pending.fetch_url = Some(prepared.url.clone());
                    } else if requests.current.matches_key(&key)
                        && requests.current.state == ImageRequestState::Unavailable
                    {
                        requests.current.fetch_url = Some(prepared.url.clone());
                    }
                });
                ImageCacheKey {
                    url: prepared.url,
                    cors: key.cors,
                    origin: key.origin,
                }
            } else {
                key
            };
        if !self.csp_allows_request_with_pre_upgrade(
            at,
            site::csp::RequestDestination::Image,
            &site::csp::FetchMetadata::default(),
            &fetch_key.url,
            prepared.pre_upgrade_url.as_deref(),
        ) || !self.mixed_content_allows_request(at, kind, &fetch_key.url)
        {
            let document = self.node_id(self.document_of(element));
            self.image_refused(
                document,
                fetch_key.url.clone(),
                self.element_initiator(element),
            );
            self.image_request_done(element, loader, &fetch_key, None, true);
            return;
        }
        match self.take_available_image(&fetch_key, element) {
            Some((image, origin_clean)) => {
                self.image_request_done(element, loader, &fetch_key, Some(image), origin_clean);
            }
            None => {
                self.set_delaying(loader, element, true);
                self.wait_for_image(element, fetch_key, prepared.upgrade_if_insecure);
                self.image_changed(element);
            }
        }
    }

    /// `element`'s request waits for `key`: fetched unless it is already.
    fn wait_for_image(&self, element: NodeRef<'gc>, key: ImageCacheKey, upgrade_if_insecure: bool) {
        self.hold_pending_image(element);
        let id = self.node_id(element);
        let doc = self.document_of(element);
        let document = self.node_id(doc);
        // A `<video>` has no `referrerpolicy`.
        let referrer_policy = self
            .attribute_value_by_id(element, names::local::REFERRERPOLICY)
            .filter(|_| self.is_img(element))
            .and_then(|value| crate::ReferrerPolicy::parse_token(&value.borrow().to_str()))
            .unwrap_or_default()
            .or_fallback(self.document_referrer_policy(doc))
            .effective();
        let mut cache = self.changes.images.borrow_mut();
        if cache.use_image(&key, document) {
            let initiator = self.element_initiator(element);
            cache.found_by(&key, document, initiator, Instant::now());
        }
        match cache.entries.get_mut(&key) {
            Some(CacheEntry::Loading(waiting)) => {
                if !waiting.contains(&id) {
                    waiting.push(id);
                }
            }
            Some(CacheEntry::Loaded(..)) => unreachable!("available images are taken at once"),
            None => {
                cache
                    .entries
                    .insert(key.clone(), CacheEntry::Loading(vec![id]));
                cache.fetches.push(ImageFetch {
                    key,
                    document,
                    initiator: crate::LoadInitiator::Element(id),
                    told: true,
                    referrer_policy,
                    upgrade_if_insecure,
                });
            }
        }
    }

    /// What `performance` says asks for a load of `element`'s (Blink's
    /// `initiator_info.name`, its local name).
    pub fn element_initiator(&self, element: NodeRef<'gc>) -> ResourceInitiator {
        let Some(name) = self.qualified_name(element) else {
            return ResourceInitiator::Other;
        };
        match name.local() {
            names::local::AUDIO => ResourceInitiator::Audio,
            names::local::BODY => ResourceInitiator::Body,
            names::local::IMAGE => ResourceInitiator::Image,
            names::local::IMG => ResourceInitiator::Img,
            names::local::INPUT => ResourceInitiator::Input,
            names::local::LINK => ResourceInitiator::Link,
            names::local::SCRIPT => ResourceInitiator::Script,
            names::local::TRACK => ResourceInitiator::Track,
            names::local::VIDEO => ResourceInitiator::Video,
            _ => ResourceInitiator::Other,
        }
    }

    /// Whether the background at `url`, resolved, which `element` has, is
    /// what its `background` attribute says and it is a `<body>`: the
    /// element asks for it then, not a stylesheet (Blink's `HTMLBodyElement::
    /// CollectStyleForPresentationAttribute`; those of tables are its
    /// style's).
    pub fn is_body_background(&self, element: NodeId, url: &str) -> bool {
        let Some(body) = self.node_by_id(element) else {
            return false;
        };
        self.element_initiator(body) == ResourceInitiator::Body
            && self
                .attribute_value_by_id(body, names::local::BACKGROUND)
                .and_then(|value| {
                    self.resolve_url(self.document_of(body), &value.borrow().to_str())
                })
                .is_some_and(|resolved| resolved.as_str() == url)
    }

    /// The policy of `document` refused the image at `url`, which
    /// `initiator` asked for: a load over as it began.
    fn image_refused(&self, document: NodeId, url: String, initiator: ResourceInitiator) {
        if EndedLoad::tells_of(&url) {
            let now = Instant::now();
            let ended = EndedLoad::unknown(document, url, initiator, now, now);
            self.changes.images.borrow_mut().ended.push(ended);
        }
    }

    /// The loads of images that ended without the host having sent any,
    /// taken, for the documents' `performance`.
    pub fn take_ended_image_loads(&self) -> Vec<EndedLoad> {
        std::mem::take(&mut self.changes.images.borrow_mut().ended)
    }

    /// The image at `url` for a background (not an element's request) in
    /// `document`, if the list of available images has it; else fetched
    /// (the stylesheet at `referrer` asking), unless it is being already.
    /// Whether it is available.
    pub fn background_image(
        &self,
        url: &str,
        document: NodeId,
        referrer: Option<&Arc<str>>,
    ) -> Option<Image> {
        self.background_image_for(url, document, BackgroundAsker::of_sheet(referrer))
            .ok()
            .flatten()
    }

    /// [`Self::background_image`], for `asker`.
    pub fn background_image_for(
        &self,
        url: &str,
        document: NodeId,
        asker: BackgroundAsker,
    ) -> Result<Option<Image>, RefusedByPolicy> {
        let BackgroundAsker {
            initiator,
            referrer_policy,
            told,
            cors,
        } = asker;
        let doc = self.node_by_id(document);
        let resource_initiator = match &initiator {
            crate::LoadInitiator::Element(element) => self
                .node_by_id(*element)
                .map_or(ResourceInitiator::Other, |at| self.element_initiator(at)),
            _ => ResourceInitiator::Css,
        };
        // Fetch §4.1 order before consulting the shared list of available
        // images: upgrade-insecure-requests / Mixed Content autoupgrade, then
        // CSP (Report-Only on pre-upgrade URL), then Mixed Content.
        let (effective_url, upgrade_if_insecure) = if let Some(doc) = doc {
            let at = crate::CspContext::document(doc);
            let prepared =
                self.prepare_request_url(at, site::mixed_content::ResourceKind::Image, url);
            if !self.csp_allows_request_with_pre_upgrade(
                at,
                site::csp::RequestDestination::Image,
                &site::csp::FetchMetadata::default(),
                &prepared.url,
                prepared.pre_upgrade_url.as_deref(),
            ) || !self.mixed_content_allows_request(
                at,
                site::mixed_content::ResourceKind::Image,
                &prepared.url,
            ) {
                if told {
                    self.image_refused(document, prepared.url, resource_initiator);
                }
                return Err(RefusedByPolicy);
            }
            (prepared.url, prepared.upgrade_if_insecure)
        } else {
            (url.to_owned(), false)
        };
        let doc_policy = doc
            .map(|doc| self.document_referrer_policy(doc))
            .unwrap_or_default();
        let effective_policy = referrer_policy.or_fallback(doc_policy).effective();
        let key = ImageCacheKey {
            url: effective_url,
            cors,
            origin: self.image_origin_key_by_id(document),
        };
        let mut cache = self.changes.images.borrow_mut();
        if cache.use_image(&key, document) && told {
            cache.found_by(&key, document, resource_initiator, Instant::now());
        }
        Ok(match cache.entries.get(&key) {
            Some(CacheEntry::Loaded(image, ..)) => Some(image.clone()),
            Some(CacheEntry::Loading(_)) => {
                cache.wait_as_background(key, document);
                None
            }
            None => {
                cache
                    .entries
                    .insert(key.clone(), CacheEntry::Loading(Vec::new()));
                cache.fetches.push(ImageFetch {
                    key: key.clone(),
                    document,
                    initiator,
                    told,
                    referrer_policy: effective_policy,
                    upgrade_if_insecure,
                });
                cache.wait_as_background(key, document);
                None
            }
        })
    }

    /// Whether an image a background waits for is loading: what the load
    /// event waits for besides the requests that delay it
    /// (`load_event_delayed`; a lazy `<img>`'s doesn't).
    pub fn background_images_loading(&self) -> bool {
        !self.changes.images.borrow().backgrounds.is_empty()
    }

    /// The image at `(url, cors)` for `document`, if the list of available
    /// images has it loaded (used by background painting and callers checking
    /// plain `<img>` cache state).
    pub fn cached_image_for(
        &self,
        document: NodeRef<'gc>,
        url: &str,
        cors: Option<ScriptCors>,
    ) -> Option<Image> {
        self.cached_image_for_kind(
            document,
            url,
            cors,
            site::mixed_content::ResourceKind::Image,
        )
    }

    /// Like [`Self::cached_image_for`], allowing callers (such as responsive
    /// `<picture>` / `srcset` selection) to specify [`ResourceKind::ImageSet`]
    /// so Mixed Content Level 2 autoupgrade does not alias blockable `imageset`
    /// candidates to HTTPS cache entries.
    pub fn cached_image_for_kind(
        &self,
        document: NodeRef<'gc>,
        url: &str,
        cors: Option<ScriptCors>,
        kind: site::mixed_content::ResourceKind,
    ) -> Option<Image> {
        let effective_url = self
            .would_upgrade_insecure_request(document, url)
            .or_else(|| self.mixed_content_would_autoupgrade(document, kind, url))
            .unwrap_or_else(|| url.to_owned());
        let key = self.image_cache_key(document, effective_url, cors);
        self.available_image(&key).map(|(image, _)| image)
    }

    /// Whether the list of available images is fetching `(url, cors)` for
    /// `document`: one it neither fetches nor has (`cached_image_for`)
    /// failed to load or decode, and left it.
    pub fn image_loading_for(
        &self,
        document: NodeRef<'gc>,
        url: &str,
        cors: Option<ScriptCors>,
    ) -> bool {
        let effective_url = self
            .would_upgrade_insecure_request(document, url)
            .or_else(|| {
                self.mixed_content_would_autoupgrade(
                    document,
                    site::mixed_content::ResourceKind::Image,
                    url,
                )
            })
            .unwrap_or_else(|| url.to_owned());
        let key = self.image_cache_key(document, effective_url, cors);
        matches!(
            self.changes.images.borrow().entries.get(&key),
            Some(CacheEntry::Loading(_))
        )
    }

    /// The host fetched `key` (`Dom::take_image_fetches`): its image, or
    /// none for one that failed to load or decode, which leaves the list
    /// (Blink drops an errored resource from its memory cache); whether it
    /// is `origin_clean` for `key.origin` (not another origin's without CORS).
    /// The requests waiting for it are done.
    pub fn image_fetched_for(&self, key: &ImageCacheKey, image: Option<Image>, origin_clean: bool) {
        self.image_fetched_as(key, image, origin_clean, None);
    }

    /// [`Self::image_fetched_for`], by `response`: what a page that finds
    /// the image in the list may know of it, its times aside.
    pub fn image_fetched_as(
        &self,
        key: &ImageCacheKey,
        image: Option<Image>,
        origin_clean: bool,
        response: Option<Box<ResourceTiming>>,
    ) {
        let waiting = {
            let mut cache = self.changes.images.borrow_mut();
            let waiting = match cache.entries.remove(key) {
                Some(CacheEntry::Loading(waiting)) => waiting,
                _ => Vec::new(),
            };
            cache.backgrounds.remove(key);
            if let Some(joined) = cache.joined.remove(key) {
                let now = Instant::now();
                let ended = joined.into_iter().map(|(document, initiator, start)| {
                    let url = key.url.clone();
                    EndedLoad::unknown(document, url, initiator, start, now)
                        .found_as(response.as_deref())
                });
                cache.ended.extend(ended);
            }
            // Kept while a document uses it (a failed one leaves the list).
            let used = image.is_some() && cache.users.contains_key(key);
            if !used {
                cache.users.remove(key);
            }
            if let Some(image) = image.as_ref().filter(|_| used) {
                cache.entries.insert(
                    key.clone(),
                    CacheEntry::Loaded(image.clone(), origin_clean, response),
                );
            }
            waiting
        };
        for id in waiting {
            let Some(element) = self.node_by_id(id) else {
                continue;
            };
            // Its task (queued now, if its request is still for `key`)
            // holds it from here; unless another of its requests still
            // waits (its `src` or `crossorigin` changed meanwhile).
            self.let_go_pending_image(element);
            if let Some(loader) = self.image_loader(element) {
                self.image_request_done(element, loader, key, image.clone(), origin_clean);
                let waiting = self.read_requests(loader, |requests| {
                    let waits = |request: &ImageRequest| {
                        !request.url.is_empty()
                            && !request.deferred
                            && request.state == ImageRequestState::Unavailable
                    };
                    waits(&requests.current) || requests.pending.as_ref().is_some_and(waits)
                });
                if waiting {
                    self.hold_pending_image(element);
                }
            }
        }
    }

    /// Convenience wrapper over [`Self::image_fetched_for`] for tests that
    /// settle in-flight `no-cors` fetches by `url` alone.
    pub fn image_fetched(&self, url: &str, image: Option<Image>, origin_clean: bool) {
        let keys: Vec<ImageCacheKey> = self
            .changes
            .images
            .borrow()
            .entries
            .iter()
            .filter(|&(key, entry)| {
                key.url == url && key.cors.is_none() && matches!(entry, CacheEntry::Loading(_))
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in keys {
            self.image_fetched_for(&key, image.clone(), origin_clean);
        }
    }

    /// `element`'s request for `key` (the pending one, or the current) got
    /// its image, or failed: it is the current request (a pending one
    /// replaces the current), its event queued. Nothing if neither matches
    /// `key` and is waiting by now.
    fn image_request_done(
        &self,
        element: NodeRef<'gc>,
        loader: Gc<'gc, ImageLoader>,
        key: &ImageCacheKey,
        image: Option<Image>,
        origin_clean: bool,
    ) {
        let load = image.is_some();
        let done = self.with_requests(loader, |requests| {
            let waiting = |request: &ImageRequest| {
                request.matches_fetch_key(key) && request.state == ImageRequestState::Unavailable
            };
            let finished = |request: &mut ImageRequest| {
                request.state = if load {
                    ImageRequestState::CompletelyAvailable
                } else {
                    ImageRequestState::Broken
                };
                request.origin_clean = origin_clean;
                request.image = image.clone();
            };
            if requests.pending.as_ref().is_some_and(waiting) {
                // HTML's "upgrade the pending request to the current
                // request": the old one's `decode()` promises reject.
                let mut pending = requests.pending.take().expect("checked above");
                finished(&mut pending);
                Some(requests.replace_current(pending))
            } else if waiting(&requests.current) {
                finished(&mut requests.current);
                Some(Vec::new())
            } else {
                None
            }
        });
        let Some(rejected) = done else {
            return;
        };
        self.reject_decodes(element, &rejected);
        self.image_changed(element);
        let generation = loader.generation.get();
        self.queue_image_task(element, ImageTaskAction::Event { load, generation });
    }

    /// Queues `action` for `element` in its document's window, a task of
    /// its own (HTML's DOM manipulation task source).
    /// `element`, waiting for an image, held by its document's window
    /// (`Window::pending_images`) till its image comes: none without a
    /// window (nothing waits there).
    fn hold_pending_image(&self, element: NodeRef<'gc>) {
        let Some(window) = self.window_of(self.document_of(element)) else {
            return;
        };
        let list = match window.pending_images.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::new(self.gc, 1);
                window.pending_images.set(self.gc, Some(list));
                list
            }
        };
        let held = (0..list.len()).any(|index| {
            list.get(self.gc, index)
                .is_some_and(|other| Gc::ptr_eq(other, element))
        });
        if !held {
            list.push(self.gc, element);
        }
    }

    /// `element` no longer held for its image (`hold_pending_image`).
    fn let_go_pending_image(&self, element: NodeRef<'gc>) {
        let Some(list) = self
            .window_of(self.document_of(element))
            .and_then(|window| window.pending_images.get(self.gc))
        else {
            return;
        };
        if let Some(index) = (0..list.len()).find(|&index| {
            list.get(self.gc, index)
                .is_some_and(|other| Gc::ptr_eq(other, element))
        }) {
            list.remove(self.gc, index);
        }
    }

    /// How many `<img>`s `window` holds for their images (the tests').
    pub fn pending_images_for_testing(&self, window: Gc<'gc, crate::Window>) -> usize {
        window
            .pending_images
            .get(self.gc)
            .map_or(0, |list| list.len())
    }

    fn queue_image_task(&self, element: NodeRef<'gc>, action: ImageTaskAction) {
        self.queue_element_task_with(element, action);
    }

    fn reject_decodes(&self, element: NodeRef<'gc>, promises: &[u64]) {
        for &promise in promises {
            self.queue_image_task(element, ImageTaskAction::Reject { promise });
        }
    }

    /// Whether `loader`'s requests delay `element`'s node document's load
    /// event (they do from the update that fetches or queues an event till
    /// the event has fired), its count kept.
    fn set_delaying(&self, loader: Gc<'gc, ImageLoader>, element: NodeRef<'gc>, delays: bool) {
        let document = self.document_of(element);
        // HTML's "delay load event": not for an update that began lazy
        // (Chrome's neither).
        let delays = delays && !loader.lazy_update.get();
        let current = loader.delaying.get(self.gc);
        if delays && current.is_some_and(|delayed| Gc::ptr_eq(delayed, document)) {
            return;
        }
        if let Some(delayed) = current {
            self.change_load_delay(delayed, false);
            loader.delaying.set(self.gc, None);
        }
        if delays {
            self.change_load_delay(document, true);
            loader.delaying.set(self.gc, Some(document));
        }
    }

    /// The image event task `generation` queued for `element` is due: its
    /// `decode()` promises taken, its document's load no longer delayed by
    /// it; none if another update came since.
    pub fn take_image_event(
        &self,
        element: NodeRef<'gc>,
        load: bool,
        generation: u64,
    ) -> Option<ImageEvent> {
        let loader = self.image_loader(element)?;
        if loader.generation.get() != generation {
            return None;
        }
        let decodes = self.with_requests(loader, |requests| {
            std::mem::take(&mut requests.current.decodes)
        });
        // No pending request loads now: one is made only once the current
        // has its image, by an update, which makes this task an older one.
        self.set_delaying(loader, element, false);
        Some(ImageEvent {
            load,
            fire: self.is_img(element) && (load || !loader.reacting.get()),
            decodes,
        })
    }

    /// Whether the `decode()` promise `promise`, asked when the current
    /// request was available, resolves (its task is due): the current
    /// request is the same one and has its image.
    pub fn take_ready_decode(&self, element: NodeRef<'gc>, promise: u64) -> bool {
        self.image_loader(element).is_some_and(|loader| {
            self.with_requests(loader, |requests| {
                let Some(at) = requests.ready.iter().position(|&(id, _)| id == promise) else {
                    return false;
                };
                let (_, serial) = requests.ready.remove(at);
                serial == requests.serial
                    && requests.current.state == ImageRequestState::CompletelyAvailable
            })
        })
    }

    /// HTML's `decode()` for `element`: a promise, numbered (the engine
    /// keeps its resolver), settled in a task for a current request that
    /// is available or broken, or by its event for one that loads.
    pub fn image_decode(&self, element: NodeRef<'gc>) -> ImageDecode {
        let document = self.document_of(element);
        if self.window_of(document).is_none() {
            return ImageDecode::Reject;
        }
        let promise = self.new_promise_number();
        let loader = self.image_loader_or_new(element);
        let queued = loader.microtask_queued.get();
        // For the request its update's microtask makes, the pending one,
        // or the current.
        let action = self.with_requests(loader, |requests| {
            if queued {
                requests.upcoming.push(promise);
                return None;
            }
            if let Some(pending) = &mut requests.pending {
                pending.decodes.push(promise);
                return None;
            }
            let current = &mut requests.current;
            match current.state {
                ImageRequestState::Unavailable if !current.url.is_empty() => {
                    current.decodes.push(promise);
                    None
                }
                ImageRequestState::CompletelyAvailable => {
                    requests.ready.push((promise, requests.serial));
                    Some(ImageTaskAction::Decode { promise })
                }
                _ => Some(ImageTaskAction::Reject { promise }),
            }
        });
        if let Some(action) = action {
            self.queue_image_task(element, action);
        }
        ImageDecode::Pending(promise)
    }

    /// What `element`'s current request shows (layout's): none for an
    /// element with no image to show (no `src`).
    pub fn image_state(&self, element: NodeRef<'gc>) -> Option<ImageState> {
        let loader = self.image_loader(element)?;
        self.read_requests(loader, |requests| {
            let current = &requests.current;
            if current.url.is_empty() {
                return None;
            }
            Some(
                match (current.state, &current.image, current.natural_size()) {
                    (
                        ImageRequestState::CompletelyAvailable,
                        Some(Image::Raster(data, _)),
                        Some(size),
                    ) => ImageState::Loaded(Image::Raster(data.clone(), size)),
                    (
                        ImageRequestState::CompletelyAvailable,
                        Some(Image::Svg(image, natural)),
                        _,
                    ) => {
                        let corrected = |length: f32| {
                            base::numerics::f32_from_f64(f64::from(length) / current.density)
                        };
                        ImageState::Loaded(Image::Svg(
                            image.clone(),
                            gfx::svg::SvgNaturalSize {
                                width: natural.width.map(corrected),
                                height: natural.height.map(corrected),
                                ratio: natural.ratio,
                            },
                        ))
                    }
                    (ImageRequestState::Unavailable, ..) => ImageState::Loading,
                    _ => ImageState::Failed,
                },
            )
        })
    }

    /// `element`'s current request as a canvas's image source (HTML's
    /// "check the usability of the image argument").
    pub fn image_for_canvas(&self, element: NodeRef<'gc>) -> ImageForCanvas {
        let Some(loader) = self.image_loader(element) else {
            return ImageForCanvas::Nothing;
        };
        if loader.microtask_queued.get() {
            return ImageForCanvas::Nothing;
        }
        let mut found = self.read_requests(loader, |requests| {
            let current = &requests.current;
            if requests.pending.is_some() {
                return ImageForCanvas::Nothing;
            }
            let density = if current.density > 0.0 {
                current.density
            } else {
                1.0
            };
            let origin_clean = current.origin_clean;
            match (current.state, &current.image) {
                (ImageRequestState::Broken, _) => ImageForCanvas::Broken,
                (ImageRequestState::CompletelyAvailable, Some(Image::Raster(data, size)))
                    if size.width > 0 && size.height > 0 =>
                {
                    ImageForCanvas::Image {
                        data: data.clone(),
                        size: *size,
                        density,
                        origin_clean,
                    }
                }
                (ImageRequestState::CompletelyAvailable, Some(Image::Svg(image, natural))) => {
                    ImageForCanvas::Svg(SvgForCanvas {
                        image: image.clone(),
                        natural: natural.at_density(density),
                        origin_clean,
                    })
                }
                _ => ImageForCanvas::Nothing,
            }
        });
        if let ImageForCanvas::Image { data, .. } = &mut found {
            let doc = self.document_of(element);
            let root_doc = self
                .frame_of_document(doc)
                .and_then(|frame| self.frame_document(self.frame_local_root(frame)))
                .map_or_else(|| self.node_id(doc), |root| self.node_id(root));
            let frame_index = self
                .changes
                .images
                .borrow()
                .animated_frames
                .get(&(root_doc, data.id))
                .copied()
                .unwrap_or(0);
            if frame_index != data.frame_index {
                *data = data.with_frame_index(frame_index);
            }
        }
        found
    }

    /// `element`'s current request's state and URL (`complete`,
    /// `currentSrc`): none before its first update.
    pub fn image_request(&self, element: NodeRef<'gc>) -> Option<(ImageRequestState, String)> {
        let loader = self.image_loader(element)?;
        Some(self.read_requests(loader, |requests| {
            (requests.current.state, requests.current.url.clone())
        }))
    }

    /// `element`'s current request's image's natural size, 0 by 0 without
    /// one (`naturalWidth`, `naturalHeight`).
    pub fn image_natural_size(&self, element: NodeRef<'gc>) -> gfx::Size {
        self.image_loader(element)
            .and_then(|loader| {
                self.read_requests(loader, |requests| requests.current.natural_size_truncated())
            })
            .unwrap_or_default()
    }

    /// Whether `element` has a pending request (its image data being
    /// updated while the current keeps its image): `complete` is false.
    pub fn image_has_pending_request(&self, element: NodeRef<'gc>) -> bool {
        self.image_loader(element)
            .is_some_and(|loader| self.read_requests(loader, |requests| requests.pending.is_some()))
    }

    /// Whether `element`'s image data's microtask is queued (`complete` is
    /// false while it is, as Blink's pending update).
    pub fn image_update_queued(&self, element: NodeRef<'gc>) -> bool {
        self.image_loader(element)
            .is_some_and(|loader| loader.microtask_queued.get())
    }
}
