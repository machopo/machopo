//! Font collection management, `unitsPerEm == 0` filtering, font metrics,
//! and cluster-level font selection (`//third_party/blink/renderer/platform/fonts/`).

use std::sync::Arc;

use fontique::{
    Attributes, Blob, Collection, CollectionOptions, FallbackKey, FamilyId, FontInfo,
    FontInfoOverride, GenericFamily as FontiqueGenericFamily, Query, QueryFamily, QueryFont,
    QueryStatus, Script, SourceCache, SourceKind, Synthesis,
};
use gfx::HanLanguage;
use icu_properties::CodePointSetData;
use icu_properties::props::DefaultIgnorableCodePoint;
use read_fonts::types::Tag;
use read_fonts::{FontRef, TableProvider};
use rustc_hash::{FxHashMap, FxHashSet};
use skrifa::MetadataProvider;
use smallvec::SmallVec;

use crate::document_fonts::{AuthorClusterMatch, DocumentFontSet};
use crate::font_families::{FontFallbackMap, FontFamily, push_new};
use crate::font_service::{
    FONT_UNIQUE_NAME_MAX_BYTES, FontDataService, FontNames, ServedFonts, extract_unique_font_names,
    fold,
};
use crate::han;

/// Built-in test fonts, shared across tests that need deterministic layout.
pub static AHEM: &[u8] = include_bytes!("../../../resources/test_fonts/Ahem.ttf");
pub static LATO: &[u8] = include_bytes!("../../../resources/test_fonts/Lato-Medium.ttf");

/// Whether face `index` in `bytes` has a `head` table with a non-zero
/// `unitsPerEm`.
///
/// An Apple bitmap font has `bhed` instead of `head` (macOS's GB18030
/// Bitmap), and an em of 0 units would scale glyphs and metrics to NaN.
/// Filtering these out in `text` lets us use upstream `fontique` unmodified.
pub fn font_has_usable_em(bytes: &[u8], index: u32) -> bool {
    FontRef::from_index(bytes, index)
        .ok()
        .and_then(|font| font.head().ok())
        .is_some_and(|head| head.units_per_em() != 0)
}

/// Whether a single font or font collection contains at least one face with
/// a usable `unitsPerEm`.
fn data_has_any_usable_face(bytes: &[u8]) -> bool {
    match read_fonts::FileRef::new(bytes) {
        Ok(read_fonts::FileRef::Font(font)) => {
            font.head().is_ok_and(|head| head.units_per_em() != 0)
        }
        Ok(read_fonts::FileRef::Collection(ttc)) => {
            let count = ttc.len();
            (0..count).any(|i| {
                ttc.get(i)
                    .ok()
                    .and_then(|font| font.head().ok())
                    .is_some_and(|head| head.units_per_em() != 0)
            })
        }
        Err(_) => false,
    }
}

/// Whether `font` needs synthetic bold for `requested_weight`: matches
/// Blink's fallback / Firefox rule (`requested >= 600`, font's own weight
/// below 600, no `wght` axis).
pub fn needs_synthetic_bold(requested_weight: f32, bytes: &[u8], index: u32) -> bool {
    if requested_weight < 600.0 {
        return false;
    }
    let Ok(font) = FontRef::from_index(bytes, index) else {
        return false;
    };
    if font
        .axes()
        .iter()
        .any(|axis| axis.tag() == Tag::new(b"wght"))
    {
        return false;
    }
    let face_weight = font.os2().ok().map_or(400_u16, |os2| os2.us_weight_class());
    face_weight < 600
}

/// Scaled line metrics of one font face at a given pixel size.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScaledMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub leading: f32,
    pub x_height: Option<f32>,
    pub cap_height: Option<f32>,
    pub underline_offset: Option<f32>,
    pub underline_size: Option<f32>,
    pub strikethrough_offset: Option<f32>,
    pub strikethrough_size: Option<f32>,
}

fn scaled_metrics_from_face(
    face: &FontRef<'_>,
    size: f32,
    location: skrifa::instance::LocationRef<'_>,
) -> ScaledMetrics {
    let skrifa_size = skrifa::instance::Size::new(size);
    let m = face.metrics(skrifa_size, location);
    ScaledMetrics {
        ascent: m.ascent,
        descent: -m.descent,
        leading: m.leading,
        x_height: m.x_height,
        cap_height: m.cap_height,
        underline_offset: m.underline.map(|u| u.offset),
        underline_size: m.underline.map(|u| u.thickness),
        strikethrough_offset: m.strikeout.map(|s| s.offset),
        strikethrough_size: m.strikeout.map(|s| s.thickness),
    }
}

/// Reads scaled font metrics via `skrifa` for `bytes` / `index` at `size` px
/// and normalized variation `coords`.
pub fn scaled_metrics(
    bytes: &[u8],
    index: u32,
    size: f32,
    coords: &[skrifa::instance::NormalizedCoord],
) -> ScaledMetrics {
    // Non-positive `font-size` has zero metrics; avoid negative scaling or
    // zero-valued optional metrics from `skrifa`.
    if size <= 0.0 {
        return ScaledMetrics::default();
    }
    let Ok(font) = FontRef::from_index(bytes, index) else {
        return ScaledMetrics::default();
    };
    scaled_metrics_from_face(&font, size, skrifa::instance::LocationRef::new(coords))
}

/// Computes `gfx::FontMetrics` (hhea, OS/2 normalized typo ascent/descent,
/// and BASE baselines) for canvas and CSS text metrics.
pub fn gfx_font_metrics(bytes: &[u8], index: u32, size: f32) -> gfx::FontMetrics {
    let Ok(font) = FontRef::from_index(bytes, index) else {
        return gfx::FontMetrics::default();
    };
    let Ok(head) = font.head() else {
        return gfx::FontMetrics::default();
    };
    let upem = f32::from(head.units_per_em());
    if upem == 0.0 {
        return gfx::FontMetrics::default();
    }
    let scale = size / upem;
    let (hhea_ascent, hhea_descent) = font.hhea().ok().map_or((0.0, 0.0), |hhea| {
        (
            f32::from(hhea.ascender().to_i16()) * scale,
            -f32::from(hhea.descender().to_i16()) * scale,
        )
    });
    let (raw_typo_a, raw_typo_d) = font
        .os2()
        .ok()
        .map(|os2| {
            (
                f32::from(os2.s_typo_ascender()) * scale,
                -f32::from(os2.s_typo_descender()) * scale,
            )
        })
        .filter(|&(a, d)| a + d > 0.0 && a >= 0.0 && a <= a + d)
        .unwrap_or((hhea_ascent, hhea_descent));
    let sum = raw_typo_a + raw_typo_d;
    let (typo_ascent, typo_descent) = if sum > 0.0 {
        let layout_unit = |px: f32| (px * 64.0).round() / 64.0;
        (
            layout_unit(size * raw_typo_a / sum),
            layout_unit(size * raw_typo_d / sum),
        )
    } else {
        (0.0, 0.0)
    };
    let base = |tag: &[u8; 4]| base_baseline(&font, Tag::new(tag)).map(|units| units * scale);
    gfx::FontMetrics {
        ascent: hhea_ascent,
        descent: hhea_descent,
        typo_ascent,
        typo_descent,
        hanging: base(b"hang"),
        ideographic: base(b"ideo"),
        alphabetic: base(b"romn"),
    }
}

/// The BASE table's horizontal baseline `tag`, in font units, for the
/// default script (`DFLT`, else `latn`, else the first the font lists), as
/// HarfBuzz's `hb_ot_layout_get_baseline` reads it for Blink.
fn base_baseline(face: &FontRef<'_>, tag: Tag) -> Option<f32> {
    let axis = face.base().ok()?.horiz_axis()?.ok()?;
    let tags = axis.base_tag_list()?.ok()?;
    let index = tags.baseline_tags().iter().position(|t| t.get() == tag)?;
    let scripts = axis.base_script_list().ok()?;
    let records = scripts.base_script_records();
    let record = [Tag::new(b"DFLT"), Tag::new(b"latn")]
        .iter()
        .find_map(|script| records.iter().find(|r| r.base_script_tag() == *script))
        .or_else(|| records.first())?;
    let script = record.base_script(scripts.offset_data()).ok()?;
    let values = script.base_values()?.ok()?;
    let coord = values.base_coords().get(index).ok()?;
    Some(f32::from(coord.coordinate()))
}

/// The system's fonts, enumerated once (fontconfig, CoreText, or
/// DirectWrite).
pub struct SystemFonts {
    collection: Collection,
    source_cache: SourceCache,
}

impl SystemFonts {
    pub fn find() -> Self {
        Self {
            collection: Collection::new(CollectionOptions {
                shared: false,
                system_fonts: true,
            }),
            source_cache: SourceCache::default(),
        }
    }

    pub(crate) fn into_parts(self) -> (Collection, SourceCache) {
        (self.collection, self.source_cache)
    }
}

/// Per-thread font collection, source cache, resolved family cache, and
/// optional browser-backed [`ServedFonts`].
///
/// Mirrors Blink's `FontCache` + `FontFallbackMap`. Never calls
/// `SourceCache::prune`, so loaded font `Blob`s keep stable ids for the
/// lifetime of shaping caches without modifying upstream `fontique`.
pub struct FontContext {
    pub collection: Collection,
    pub source_cache: SourceCache,
    families: FontFallbackMap,
    served: Option<ServedFonts>,
    /// Scoped immutable `@font-face` snapshot for the document currently being
    /// laid out or measured (`None` when the document has no active web fonts).
    document_fonts: Option<Arc<DocumentFontSet>>,
    /// Deduplicated IDs of `Unloaded` author faces matched during shaping.
    pub(crate) pending_web_fonts: Vec<u64>,
    /// Lazy OpenType full/PostScript name cache used for `local()` when no
    /// browser `FontDataService` is attached.
    local_unique_cache: Option<LocalUniqueCache>,
    /// Whose Chinese characters text is drawn in that is in no language of its
    /// own; `None`: the system's language's.
    han_language: Option<HanLanguage>,
    /// The scripts, and the languages text of them is in, whose fallback
    /// families are in `collection` (`han::list_key`) as of `generation`.
    fallback_lists: FxHashSet<(Script, Option<HanLanguage>)>,
    /// Incremented whenever fonts or generic mappings change so shaping caches
    /// invalidate automatically.
    generation: u64,
    metrics: KeptMetrics,
    /// Where each glyph of each strike text is drawn in puts ink, kept as
    /// it is measured. Public so that layout can hold it while it makes
    /// text fragments, deep in calls that take only the box tree.
    pub glyph_ink: crate::GlyphInk,
}

/// How many metrics are kept before all are dropped: a page has a few fonts
/// at a few sizes.
const MAX_METRICS: usize = 1 << 10;

/// The metrics read of a face at a size under its variation coordinates: a
/// function of those alone (a blob's id is of its bytes), so one kept is
/// never out of date. Every inline layout asks for those of its runs, and
/// reading them goes through several of the font's tables (Blink's
/// `SimpleFontData` reads its `FontMetrics` when it is made).
#[derive(Default)]
struct KeptMetrics {
    by_coords: FxHashMap<CoordsKey, ScaledMetrics>,
    read: usize,
}

/// A blob's id, the face's index in it, the size's bits and the normalized
/// variation coordinates.
type CoordsKey = (u64, u32, u32, SmallVec<[i16; 4]>);

/// Maps case-folded OpenType full/PostScript names to resident `(blob, index)`
/// entries when `FontContext` queries local fonts without `FontDataService`.
type LocalUniqueCache = FxHashMap<String, Option<(Blob<u8>, u32)>>;

impl FontContext {
    /// An empty collection with no system fonts (for tests or manually
    /// registered fonts).
    pub fn new_empty() -> Self {
        Self {
            collection: Collection::new(CollectionOptions {
                shared: false,
                system_fonts: false,
            }),
            source_cache: SourceCache::default(),
            families: FontFallbackMap::default(),
            served: None,
            document_fonts: None,
            pending_web_fonts: Vec::new(),
            local_unique_cache: None,
            han_language: None,
            fallback_lists: FxHashSet::default(),
            generation: 0,
            metrics: KeptMetrics::default(),
            glyph_ink: crate::GlyphInk::default(),
        }
    }

    /// Scans the operating system's fonts.
    pub fn new_system() -> Self {
        Self::with_system_fonts(SystemFonts::find())
    }

    /// Only the built-in Ahem and Lato test fonts, with every generic family
    /// mapped to Lato, for deterministic layout across machines.
    pub fn new_test_fonts() -> Self {
        let mut cx = Self::new_empty();
        cx.register_fonts(Blob::new(Arc::new(AHEM)), None);
        let lato = cx.register_fonts(Blob::new(Arc::new(LATO)), None);
        let lato = lato.first().expect("Lato registers one family").0;
        for &generic in FontiqueGenericFamily::all() {
            cx.set_generic_families(generic, std::iter::once(lato));
        }
        cx
    }

    /// Builds a context from pre-enumerated [`SystemFonts`].
    pub fn with_system_fonts(fonts: SystemFonts) -> Self {
        let (collection, source_cache) = fonts.into_parts();
        Self {
            collection,
            source_cache,
            families: FontFallbackMap::default(),
            served: None,
            document_fonts: None,
            pending_web_fonts: Vec::new(),
            local_unique_cache: None,
            han_language: None,
            fallback_lists: FxHashSet::default(),
            generation: 0,
            metrics: KeptMetrics::default(),
            glyph_ink: crate::GlyphInk::default(),
        }
    }

    /// Sandboxed renderer mode: system fonts are fetched on demand from the
    /// browser's `FontDataService`.
    pub fn with_font_service(names: FontNames, service: Box<dyn FontDataService>) -> Self {
        let mut cx = Self::new_empty();
        cx.served = Some(ServedFonts::new(names, service));
        cx
    }

    /// Monotonic counter bumped whenever registered fonts or generic family
    /// mappings change.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Marks the collection as modified so shaping caches invalidate on the
    /// next shape call.
    pub fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.fallback_lists.clear();
    }

    /// Chinese characters of text whose `lang` doesn't say whose they are are
    /// drawn as `language` writes them from now on: the first of the languages
    /// the user reads that does (Blink's `LayoutLocale::LocaleForHan`).
    pub fn set_han_language(&mut self, language: HanLanguage) {
        if self.han_language.replace(language) != Some(language) {
            self.bump_generation();
        }
    }

    /// Registers `blob` into the collection, leaving out fonts without a
    /// `head` table or with `unitsPerEm == 0`. Invalidates cached family
    /// resolutions and bumps [`Self::generation`].
    pub fn register_fonts(
        &mut self,
        blob: Blob<u8>,
        info_override: Option<FontInfoOverride<'_>>,
    ) -> Vec<(FamilyId, Vec<FontInfo>)> {
        if !data_has_any_usable_face(blob.as_ref()) {
            return Vec::new();
        }
        let registered = self.collection.register_fonts(blob, info_override);
        if !registered.is_empty() {
            self.families.clear();
            self.local_unique_cache = None;
            self.bump_generation();
        }
        registered
    }

    /// Sets what `generic` maps to and invalidates cached family resolutions.
    pub fn set_generic_families(
        &mut self,
        generic: FontiqueGenericFamily,
        families: impl Iterator<Item = FamilyId>,
    ) {
        self.collection.set_generic_families(generic, families);
        self.families.clear();
        self.bump_generation();
    }

    /// The system's font for Chinese characters as `language` writes them.
    /// `None`: it has none.
    pub fn system_han_font(&mut self, language: HanLanguage) -> Option<FamilyId> {
        let key = han::fallback_key(Some(language));
        self.collection.fallback_families(key).next()
    }

    /// Resolves `families` through Chrome's alias stack and caches the
    /// resulting [`FamilyId`] slice.
    pub fn resolve_families(&mut self, families: &[FontFamily]) {
        if let Some(served) = &mut self.served {
            let before = served.loaded_counts();
            self.families
                .resolve(&mut served.lookup(&mut self.collection), families);
            if served.loaded_counts() != before {
                self.bump_generation();
            }
        } else {
            self.families.resolve(&mut self.collection, families);
        }
    }

    /// Adds what `family` alone comes to (`FontFallbackMap::resolve_entry`)
    /// to `out`, each once.
    fn push_family_entry(&mut self, family: &FontFamily, out: &mut Vec<FamilyId>) {
        if let Some(served) = &mut self.served {
            let before = served.loaded_counts();
            push_new(
                out,
                self.families
                    .resolve_entry(&mut served.lookup(&mut self.collection), family),
            );
            if served.loaded_counts() != before {
                self.bump_generation();
            }
        } else {
            push_new(
                out,
                self.families.resolve_entry(&mut self.collection, family),
            );
        }
    }

    /// Looks up `families` directly without web CSS aliases (for UI text).
    pub fn resolve_families_direct(&mut self, families: &[FontFamily]) -> Vec<FamilyId> {
        if let Some(served) = &mut self.served {
            let before = served.loaded_counts();
            let ids =
                FontFallbackMap::resolve_direct(&mut served.lookup(&mut self.collection), families);
            if served.loaded_counts() != before {
                self.bump_generation();
            }
            ids
        } else {
            FontFallbackMap::resolve_direct(&mut self.collection, families)
        }
    }

    /// Identifier of the currently bound [`DocumentFontSet`], or `0` when none
    /// is bound (or the document has no active `@font-face` rules).
    pub fn document_fonts_id(&self) -> u64 {
        self.document_fonts.as_ref().map_or(0, |fonts| fonts.id())
    }

    /// Replaces the active [`DocumentFontSet`] snapshot, returning the prior one.
    pub fn set_document_fonts(
        &mut self,
        fonts: Option<Arc<DocumentFontSet>>,
    ) -> Option<Arc<DocumentFontSet>> {
        std::mem::replace(&mut self.document_fonts, fonts)
    }

    /// Runs `f` with `fonts` temporarily stacked ahead of the shared system
    /// font collection, restoring the prior snapshot even if `f` unwinds.
    pub fn with_document_fonts<R>(
        &mut self,
        fonts: Option<Arc<DocumentFontSet>>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        struct Guard<'a> {
            cx: &'a mut FontContext,
            previous: Option<Arc<DocumentFontSet>>,
        }
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.cx.document_fonts = self.previous.take();
            }
        }
        let previous = self.set_document_fonts(fonts);
        let guard = Guard { cx: self, previous };
        f(guard.cx)
    }

    /// Number of currently queued pending author face IDs.
    pub fn pending_web_fonts_len(&self) -> usize {
        self.pending_web_fonts.len()
    }

    /// Whether the active `DocumentFontSet` defines an author `@font-face`
    /// family for any entry in `families`.
    pub fn has_document_font_in(&self, families: &[FamilyId]) -> bool {
        self.document_fonts
            .as_ref()
            .is_some_and(|df| families.iter().any(|&id| df.slot_of(id).is_some()))
    }

    /// Drains the IDs of `Unloaded` author faces requested during shaping since
    /// the previous drain.
    pub fn take_pending_web_fonts(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.pending_web_fonts)
    }

    /// Restores previously drained pending author face IDs (used around
    /// auxiliary space-metric probes that must not enqueue or discard requests).
    pub fn set_pending_web_fonts(&mut self, ids: Vec<u64>) {
        self.pending_web_fonts = ids;
    }

    /// Resolves a `@font-face` `local(name)` candidate against the browser's
    /// `FontDataService` (when present) or the local `fontique::Collection`,
    /// matching OpenType full font names (ID 4) and PostScript names (ID 6).
    pub fn lookup_local_font(&mut self, name: &str) -> Option<(Blob<u8>, u32)> {
        if name.is_empty() || name.len() > FONT_UNIQUE_NAME_MAX_BYTES {
            return None;
        }
        if let Some(served) = &mut self.served {
            return served.unique_name(name);
        }
        if self.local_unique_cache.is_none() {
            let mut map = FxHashMap::default();
            let mut seen_paths = FxHashSet::default();
            let family_ids: Vec<FamilyId> = self.collection.family_ids().collect();
            for family_id in family_ids {
                let Some(info) = self.collection.family(family_id) else {
                    continue;
                };
                for font in info.fonts() {
                    let blob = match font.source().kind() {
                        SourceKind::Memory(data) => data.clone(),
                        SourceKind::Path(path) => {
                            if !seen_paths.insert(path.to_path_buf()) {
                                continue;
                            }
                            let Ok(bytes) = std::fs::read(path.as_ref()) else {
                                continue;
                            };
                            Blob::new(Arc::new(bytes))
                        }
                    };
                    for (folded, face_index) in extract_unique_font_names(blob.as_ref()) {
                        if font_has_usable_em(blob.as_ref(), face_index) {
                            map.entry(folded)
                                .or_insert_with(|| Some((blob.clone(), face_index)));
                        }
                    }
                }
            }
            self.local_unique_cache = Some(map);
        }
        self.local_unique_cache
            .as_ref()?
            .get(&fold(name))
            .cloned()
            .flatten()
    }

    /// Resolves `families` in CSS declaration order, substituting the bound
    /// [`DocumentFontSet`]'s synthetic `FamilyId` whenever an author
    /// `@font-face` family matches a named entry (shadowing any system family
    /// with the same ASCII case-insensitive name per CSS Fonts 4 § 5.2). The
    /// standard font comes once, after the whole list (Blink's
    /// `FontFallbackList`): an entry that isn't there leaves its turn to the
    /// next one.
    pub fn resolve_family_stack(&mut self, families: &[FontFamily]) -> Vec<FamilyId> {
        let Some(doc_fonts) = self.document_fonts.clone() else {
            self.resolve_families(families);
            return self.resolved_families(families).to_vec();
        };
        let mut out = Vec::with_capacity(families.len());
        for family in families {
            if let FontFamily::Named(name) = family
                && let Some(author_id) = doc_fonts.family_id(name.as_ref())
            {
                push_new(&mut out, &[author_id]);
                continue;
            }
            self.push_family_entry(family, &mut out);
        }
        // An empty list is the standard font alone.
        self.resolve_families(&[]);
        push_new(&mut out, self.resolved_families(&[]));
        out
    }

    /// Returns previously resolved [`FamilyId`]s for `families`.
    pub fn resolved_families(&self, families: &[FontFamily]) -> &[FamilyId] {
        self.families.ids(families)
    }

    /// How many family names were looked up since the last call.
    pub fn take_family_names(&mut self) -> usize {
        self.families.take_looked_up()
    }

    /// Clears the resolved family cache.
    pub fn clear_family_cache(&mut self) {
        self.families.clear();
    }

    /// Prepares script fallback families from `FontDataService` before
    /// shaping `text`, in styles whose `lang` says `languages`
    /// ([`HanLanguage::of`]).
    pub fn resolve_text(&mut self, text: &str, languages: &[Option<HanLanguage>]) {
        if let Some(served) = &mut self.served {
            let before = served.loaded_counts();
            served.prepare_text(&mut self.collection, text, languages, self.han_language);
            if served.loaded_counts() != before {
                self.bump_generation();
            }
        }
    }

    /// Makes the list of families a selector falls back to for text of
    /// `script` in `language`, of the ones the collection has for the script
    /// and for Chinese characters.
    pub(crate) fn prepare_fallbacks(&mut self, script: Script, language: Option<HanLanguage>) {
        if !self.fallback_lists.insert((script, language)) {
            return;
        }
        let of_script =
            (!han::is_written_among_han(script)).then(|| FallbackKey::new(script, None));
        let of_han = han::languages(script, language, self.han_language);
        let mut families: SmallVec<[FamilyId; 4]> = SmallVec::new();
        for key in of_script
            .into_iter()
            .chain(of_han.into_iter().map(han::fallback_key))
        {
            for family in self.collection.fallback_families(key) {
                if !families.contains(&family) {
                    families.push(family);
                }
            }
        }
        self.collection
            .set_fallbacks(han::list_key(script, language), families.into_iter());
    }

    /// Returns the registered name of `id`, if present in this collection.
    pub fn family_name(&mut self, id: FamilyId) -> Option<&str> {
        self.collection.family_name(id)
    }

    /// Selects the first available usable font face matching `families` and
    /// `attrs` (CSS Fonts 4 "first available font", used for line-box strut
    /// and inline span metrics). Looked for among the fonts each time, and
    /// a query copies every face of the families it goes through: what asks
    /// for the same again and again keeps the answer.
    pub fn first_available_font(
        &mut self,
        families: &[FamilyId],
        attrs: Attributes,
    ) -> Option<SelectedFont> {
        if let Some(doc_fonts) = &self.document_fonts
            && families.iter().any(|&id| doc_fonts.slot_of(id).is_some())
        {
            for &id in families {
                if let Some(slot) = doc_fonts.slot_of(id) {
                    if let Some(font) = doc_fonts.first_loaded_font(slot, attrs) {
                        return Some(font);
                    }
                    continue;
                }
                let mut query = self.collection.query(&mut self.source_cache);
                query.set_families([QueryFamily::Id(id)]);
                query.set_attributes(attrs);
                let mut found = None;
                query.matches_with(|font| {
                    if font.family.0 != id {
                        return QueryStatus::Stop;
                    }
                    if font.charmap().is_some()
                        && font_has_usable_em(font.blob.as_ref(), font.index)
                    {
                        found = Some(SelectedFont::from_query(font));
                        QueryStatus::Stop
                    } else {
                        QueryStatus::Continue
                    }
                });
                if found.is_some() {
                    return found;
                }
            }
            return None;
        }
        let mut query = self.collection.query(&mut self.source_cache);
        query.set_families(families.iter().copied().map(QueryFamily::Id));
        query.set_attributes(attrs);
        let mut found = None;
        query.matches_with(|font| {
            if font.charmap().is_some() && font_has_usable_em(font.blob.as_ref(), font.index) {
                found = Some(SelectedFont::from_query(font));
                QueryStatus::Stop
            } else {
                QueryStatus::Continue
            }
        });
        found
    }

    /// Like [`Self::first_available_font`], but queues any matching `Unloaded`
    /// `@font-face` covering `U+0020` into `pending_web_fonts` so CSS
    /// font-relative metrics on empty elements still initiate font loads.
    pub fn first_available_font_for_metrics(
        &mut self,
        families: &[FamilyId],
        attrs: Attributes,
    ) -> Option<SelectedFont> {
        if let Some(doc_fonts) = &self.document_fonts
            && families.iter().any(|&id| doc_fonts.slot_of(id).is_some())
        {
            for &id in families {
                if let Some(slot) = doc_fonts.slot_of(id) {
                    if let Some(font) =
                        doc_fonts.first_metric_font(slot, attrs, &mut self.pending_web_fonts)
                    {
                        return Some(font);
                    }
                    continue;
                }
                let mut query = self.collection.query(&mut self.source_cache);
                query.set_families([QueryFamily::Id(id)]);
                query.set_attributes(attrs);
                let mut found = None;
                query.matches_with(|font| {
                    if font.family.0 != id {
                        return QueryStatus::Stop;
                    }
                    if font.charmap().is_some()
                        && font_has_usable_em(font.blob.as_ref(), font.index)
                    {
                        found = Some(SelectedFont::from_query(font));
                        QueryStatus::Stop
                    } else {
                        QueryStatus::Continue
                    }
                });
                if found.is_some() {
                    return found;
                }
            }
            return None;
        }
        self.first_available_font(families, attrs)
    }

    /// Selects the first face within the explicit `families` stack (never
    /// falling back to unrelated system fonts) that covers `ch`, honoring
    /// `@font-face` `unicode-range` and queueing matching `Unloaded` faces into
    /// `pending_web_fonts` (CSS Values 4 § 6.1.1 for `ch` / `ic`).
    pub fn font_for_char_in_families(
        &mut self,
        families: &[FamilyId],
        attrs: Attributes,
        ch: char,
    ) -> Option<SelectedFont> {
        let mut buf = [0u8; 4];
        let text = ch.encode_utf8(&mut buf);
        for &id in families {
            if let Some(doc_fonts) = &self.document_fonts
                && let Some(slot) = doc_fonts.slot_of(id)
            {
                match doc_fonts.match_cluster(slot, attrs, text, &mut self.pending_web_fonts) {
                    AuthorClusterMatch::Complete(font) => return Some(font),
                    AuthorClusterMatch::Pending { .. }
                    | AuthorClusterMatch::Partial(..)
                    | AuthorClusterMatch::None => continue,
                }
            }
            let mut query = self.collection.query(&mut self.source_cache);
            query.set_families([QueryFamily::Id(id)]);
            query.set_attributes(attrs);
            let mut found = None;
            query.matches_with(|font| {
                if font.family.0 != id {
                    return QueryStatus::Stop;
                }
                if font.charmap().is_some_and(|cm| cm.map(ch).is_some())
                    && font_has_usable_em(font.blob.as_ref(), font.index)
                {
                    found = Some(SelectedFont::from_query(font));
                    QueryStatus::Stop
                } else {
                    QueryStatus::Continue
                }
            });
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// [`scaled_metrics`] of face `index` of `blob` at `size` px under the
    /// normalized variation coordinates `coords`, read from the font the
    /// first time it is asked for.
    pub fn scaled_metrics(
        &mut self,
        blob: &Blob<u8>,
        index: u32,
        size: f32,
        coords: &[i16],
    ) -> ScaledMetrics {
        let read = || {
            let coords: SmallVec<[skrifa::instance::NormalizedCoord; 4]> = coords
                .iter()
                .map(|&bits| skrifa::instance::NormalizedCoord::from_bits(bits))
                .collect();
            scaled_metrics(blob.data(), index, size, &coords)
        };
        let key = (
            blob.id(),
            index,
            size.to_bits(),
            SmallVec::from_slice(coords),
        );
        if let Some(&kept) = self.metrics.by_coords.get(&key) {
            debug_assert_eq!(kept, read(), "the metrics kept aren't the font's");
            return kept;
        }
        let metrics = read();
        self.metrics.read = self.metrics.read.saturating_add(1);
        if self.metrics.by_coords.len() >= MAX_METRICS {
            self.metrics.by_coords.clear();
        }
        self.metrics.by_coords.insert(key, metrics);
        metrics
    }

    /// How many metrics were read from a font (not answered from the ones
    /// kept) since the last call.
    pub fn take_metrics_read(&mut self) -> usize {
        std::mem::take(&mut self.metrics.read)
    }

    /// Starts a font selector query over this context's collection. It falls
    /// back to what [`Self::prepare_fallbacks`] was called for before.
    pub(crate) fn selector(&mut self) -> FontSelector<'_> {
        FontSelector::new(
            self.collection.query(&mut self.source_cache),
            self.document_fonts.as_deref(),
            &mut self.pending_web_fonts,
        )
    }
}

/// Computes scaled font metrics for `font` at `size` px with `variations`
/// applied on top of `font.synthesis`.
pub fn selected_font_metrics(
    font: &SelectedFont,
    size: f32,
    variations: &[gfx::FontVariation],
) -> ScaledMetrics {
    if size <= 0.0 {
        return ScaledMetrics::default();
    }
    let Ok(face) = FontRef::from_index(font.blob.as_ref(), font.index) else {
        return ScaledMetrics::default();
    };
    let location = face.axes().location(
        font.synthesis
            .variation_settings()
            .map(|(tag, value)| (skrifa::Tag::new(&tag.to_bytes()), value))
            .chain(
                variations
                    .iter()
                    .map(|v| (skrifa::Tag::new(&v.tag), v.value)),
            ),
    );
    scaled_metrics_from_face(&face, size, (&location).into())
}

/// Reads the horizontal advance width (in px) of `ch` in `font` at `size` px
/// under `variations`, returning `None` when `ch` is not mapped by `font`.
pub fn selected_font_glyph_advance(
    font: &SelectedFont,
    ch: char,
    size: f32,
    variations: &[gfx::FontVariation],
) -> Option<f32> {
    if size <= 0.0 {
        return Some(0.0);
    }
    let face = FontRef::from_index(font.blob.as_ref(), font.index).ok()?;
    let gid = face.charmap().map(ch)?;
    let location = face.axes().location(
        font.synthesis
            .variation_settings()
            .map(|(tag, value)| (skrifa::Tag::new(&tag.to_bytes()), value))
            .chain(
                variations
                    .iter()
                    .map(|v| (skrifa::Tag::new(&v.tag), v.value)),
            ),
    );
    let loc_ref: skrifa::instance::LocationRef<'_> = (&location).into();
    let upem = face.head().ok()?.units_per_em();
    if upem == 0 {
        return None;
    }
    let adv = face
        .glyph_metrics(skrifa::instance::Size::unscaled(), loc_ref)
        .advance_width(gid)?;
    Some(adv * (size / f32::from(upem)))
}

/// A selected concrete font face ready for shaping.
#[derive(Clone, Debug)]
pub struct SelectedFont {
    pub family: FamilyId,
    pub blob: Blob<u8>,
    pub index: u32,
    pub synthesis: Synthesis,
    /// True when this fallback face stands in for an author `@font-face` in its
    /// `font-display` block period: shaping keeps its metrics while DOM and SVG
    /// painting omit emitting glyphs (Blink's `SimpleFontData::IsLoadingFallback`).
    pub is_loading_fallback: bool,
}

impl SelectedFont {
    fn from_query(font: &QueryFont) -> Self {
        Self {
            family: font.family.0,
            blob: font.blob.clone(),
            index: font.index,
            synthesis: font.synthesis,
            is_loading_fallback: false,
        }
    }

    fn with_loading_fallback(mut self, is_loading_fallback: bool) -> Self {
        self.is_loading_fallback = is_loading_fallback;
        self
    }

    /// Converts into `gfx::FontData` sharing the underlying `Blob` allocation.
    pub fn to_gfx_font(&self) -> gfx::FontData {
        gfx::FontData {
            bytes: Arc::new(self.blob.clone()),
            index: self.index,
            id: self.blob.id(),
        }
    }

    /// True if two selections refer to the exact same face, synthesis, and
    /// FOIT loading-fallback visibility.
    pub fn same_face(&self, other: &Self) -> bool {
        self.blob.id() == other.blob.id()
            && self.index == other.index
            && self.synthesis == other.synthesis
            && self.is_loading_fallback == other.is_loading_fallback
    }
}

/// How well a font covers a cluster's characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Coverage {
    /// Complete coverage beats partial coverage, which beats none.
    pub(crate) complete: bool,
    pub(crate) covered: u32,
}

impl Coverage {
    const NONE: Self = Self {
        complete: false,
        covered: 0,
    };

    pub(crate) fn is_complete(self) -> bool {
        self.complete
    }
}

/// Computes `(blob, index)` glyph coverage for `cluster_text` (shared by both
/// system `QueryFont` selection and author `DocumentFontSet` matching).
pub(crate) fn blob_cluster_coverage(blob: &Blob<u8>, index: u32, cluster_text: &str) -> Coverage {
    let Ok(font_ref) = FontRef::from_index(blob.as_ref(), index) else {
        return Coverage::NONE;
    };
    let charmap = font_ref.charmap();
    let ignorables = CodePointSetData::new::<DefaultIgnorableCodePoint>();
    let mut chars = cluster_text.chars().peekable();
    let mut total: u32 = 0;
    let mut covered: u32 = 0;
    let mut any_ignorable = false;
    let mut ignorable_covered: u32 = 0;

    while let Some(ch) = chars.next() {
        // Variation selector following a base character.
        if let Some(&next) = chars.peek()
            && matches!(next, '\u{FE0E}' | '\u{FE0F}')
        {
            let vs = chars.next().expect("peeked");
            total = total.saturating_add(1);
            let variant_mapped = charmap
                .map_variant(ch, vs)
                .is_some_and(|v| !matches!(v, skrifa::charmap::MapVariant::UseDefault));
            let mapped = variant_mapped || charmap.map(ch).is_some_and(|g| g.to_u32() != 0);
            if mapped {
                covered = covered.saturating_add(1);
            }
            continue;
        }
        if ignorables.contains(ch) || is_undrawn_control(ch) {
            any_ignorable = true;
            if charmap.map(ch).is_some_and(|g| g.to_u32() != 0) {
                ignorable_covered = ignorable_covered.saturating_add(1);
            }
            continue;
        }
        // Tab is shaped as space later, so check space for `\t`.
        let lookup = if ch == '\t' { ' ' } else { ch };
        total = total.saturating_add(1);
        if charmap.map(lookup).is_some_and(|g| g.to_u32() != 0) {
            covered = covered.saturating_add(1);
        }
    }

    if total == 0 {
        if any_ignorable {
            return Coverage {
                complete: true,
                covered: ignorable_covered.max(1),
            };
        }
        return Coverage {
            complete: true,
            covered: 1,
        };
    }

    Coverage {
        complete: covered == total,
        covered,
    }
}

fn cluster_coverage(font: &QueryFont, cluster_text: &str) -> Coverage {
    blob_cluster_coverage(&font.blob, font.index, cluster_text)
}

/// A control character no font is asked to have: any but a tab, which is
/// shaped as a space.
pub(crate) fn is_undrawn_control(ch: char) -> bool {
    ch.is_control() && ch != '\t'
}

enum LastResort {
    Unresolved,
    Resolved(Option<SelectedFont>),
}

/// Stateful per-run font selector wrapping `fontique::Query`.
///
/// Mirrors Blink's primary-font fast path: remembers the first usable font
/// yielded by the current `(families, attrs, script, emoji)` query and takes
/// it directly when it completely covers a cluster, verifying against a full
/// query in debug builds.
pub(crate) struct FontSelector<'a> {
    query: Query<'a>,
    document_fonts: Option<&'a DocumentFontSet>,
    pending_web_fonts: &'a mut Vec<u64>,
    has_author_family: bool,
    saw_unloaded: bool,
    families: Vec<FamilyId>,
    is_emoji: bool,
    attrs: Attributes,
    /// The list it falls back to; `None` before it is told of any text.
    fallbacks: Option<FallbackKey>,
    /// Cached first font with a charmap and usable `unitsPerEm` for the
    /// current query settings. `None` means uncomputed; `Some(None)` means
    /// the query yields no usable font.
    first_font: Option<Option<QueryFont>>,
    last_resort: LastResort,
    /// Number of selections served via the `first_font` fast path, each a
    /// cluster or a whole text (for tests).
    fast_path_hits: usize,
    /// Number of full queries executed (for tests).
    full_queries: usize,
}

impl<'a> FontSelector<'a> {
    pub(crate) fn new(
        query: Query<'a>,
        document_fonts: Option<&'a DocumentFontSet>,
        pending_web_fonts: &'a mut Vec<u64>,
    ) -> Self {
        Self {
            query,
            document_fonts,
            pending_web_fonts,
            has_author_family: false,
            saw_unloaded: false,
            families: Vec::new(),
            is_emoji: false,
            attrs: Attributes::default(),
            fallbacks: None,
            first_font: None,
            last_resort: LastResort::Unresolved,
            fast_path_hits: 0,
            full_queries: 0,
        }
    }

    /// Configures the script and the language the upcoming segment's fallback
    /// fonts are for ([`FontContext::prepare_fallbacks`]).
    pub(crate) fn set_script(&mut self, script: Script, language: Option<HanLanguage>) {
        let key = han::list_key(script, language);
        if self.fallbacks != Some(key) {
            self.fallbacks = Some(key);
            self.query.set_fallbacks(key);
            self.first_font = None;
        }
    }

    /// Configures families, attributes, and whether the upcoming cluster is
    /// an emoji presentation sequence.
    pub(crate) fn configure(&mut self, families: &[FamilyId], attrs: Attributes, is_emoji: bool) {
        if self.families.as_slice() != families || self.is_emoji != is_emoji {
            self.families.clear();
            self.families.extend_from_slice(families);
            self.is_emoji = is_emoji;
            self.has_author_family = self
                .document_fonts
                .is_some_and(|doc| families.iter().any(|&id| doc.slot_of(id).is_some()));
            if !self.has_author_family {
                if is_emoji {
                    let iter =
                        families
                            .iter()
                            .copied()
                            .map(QueryFamily::Id)
                            .chain(std::iter::once(QueryFamily::Generic(
                                FontiqueGenericFamily::Emoji,
                            )));
                    self.query.set_families(iter);
                } else {
                    self.query
                        .set_families(families.iter().copied().map(QueryFamily::Id));
                }
            }
            self.first_font = None;
        }
        if self.attrs != attrs {
            self.attrs = attrs;
            self.query.set_attributes(attrs);
            self.first_font = None;
        }
    }

    /// The first usable font of the configured query, found once for it.
    #[inline]
    fn first_usable(&mut self) -> Option<&QueryFont> {
        let query = &mut self.query;
        self.first_font
            .get_or_insert_with(|| {
                let mut found = None;
                query.matches_with(|font| {
                    if font.charmap().is_some()
                        && font_has_usable_em(font.blob.as_ref(), font.index)
                    {
                        found = Some(font.clone());
                        QueryStatus::Stop
                    } else {
                        QueryStatus::Continue
                    }
                });
                found
            })
            .as_ref()
    }

    /// The first usable font: the one a text is shaped in before it is
    /// known what of the text the font lacks, which is read from what it
    /// shaped. [`FontSelector::select`] is asked for what it lacks.
    pub(crate) fn first_font(&mut self) -> Option<SelectedFont> {
        // Author stacks honor per-cluster `unicode-range` filtering and lazy
        // load notifications, so skip single-font speculative shaping.
        if self.has_author_family {
            return None;
        }
        let font = SelectedFont::from_query(self.first_usable()?);
        self.fast_path_hits = self.fast_path_hits.wrapping_add(1);
        Some(font)
    }

    pub(crate) fn saw_unloaded(&self) -> bool {
        self.saw_unloaded
    }

    fn select_with_author(&mut self, cluster_text: &str) -> Option<SelectedFont> {
        let doc_fonts = self.document_fonts?;
        let mut best: Option<(SelectedFont, Coverage)> = None;
        let mut saw_blocking = false;
        self.query.set_attributes(self.attrs);
        for i in 0..self.families.len() {
            let id = self.families[i];
            if let Some(slot) = doc_fonts.slot_of(id) {
                match doc_fonts.match_cluster(
                    slot,
                    self.attrs,
                    cluster_text,
                    self.pending_web_fonts,
                ) {
                    AuthorClusterMatch::Complete(font) => {
                        return Some(font.with_loading_fallback(saw_blocking));
                    }
                    AuthorClusterMatch::Partial(font, cov) => {
                        if best.as_ref().is_none_or(|(_, prev)| cov > *prev) {
                            best = Some((font.with_loading_fallback(saw_blocking), cov));
                        }
                    }
                    AuthorClusterMatch::Pending { block, unloaded } => {
                        self.saw_unloaded |= unloaded;
                        saw_blocking |= block;
                    }
                    AuthorClusterMatch::None => {}
                }
                continue;
            }
            self.query.set_families([QueryFamily::Id(id)]);
            if let Some(font) = best_font_in_explicit(&mut self.query, id, cluster_text) {
                let cov = cluster_coverage(&font, cluster_text);
                let selected = SelectedFont::from_query(&font).with_loading_fallback(saw_blocking);
                if cov.is_complete() {
                    return Some(selected);
                }
                if best.as_ref().is_none_or(|(_, prev)| cov > *prev) {
                    best = Some((selected, cov));
                }
            }
        }
        if self.is_emoji {
            self.query
                .set_families([QueryFamily::Generic(FontiqueGenericFamily::Emoji)]);
        } else {
            self.query
                .set_families(std::iter::empty::<QueryFamily<'_>>());
        }
        if let Some(font) = best_font(&mut self.query, cluster_text) {
            let cov = cluster_coverage(&font, cluster_text);
            let selected = SelectedFont::from_query(&font).with_loading_fallback(saw_blocking);
            if cov.is_complete() || best.as_ref().is_none_or(|(_, prev)| cov > *prev) {
                return Some(selected);
            }
        }
        best.map(|(font, _)| font).or_else(|| {
            find_any_usable_font(&mut self.query).map(|f| f.with_loading_fallback(saw_blocking))
        })
    }

    /// Picks the best font for `cluster_text` under the configured query.
    pub(crate) fn select(&mut self, cluster_text: &str) -> Option<SelectedFont> {
        if self.has_author_family {
            self.full_queries = self.full_queries.wrapping_add(1);
            return self.select_with_author(cluster_text);
        }
        if self.first_usable().is_none() {
            if matches!(self.last_resort, LastResort::Unresolved) {
                let fallback = find_any_usable_font(&mut self.query);
                // Restore current family list because `find_any_usable_font`
                // overwrote it on `self.query`.
                if self.is_emoji {
                    let iter =
                        self.families
                            .iter()
                            .copied()
                            .map(QueryFamily::Id)
                            .chain(std::iter::once(QueryFamily::Generic(
                                FontiqueGenericFamily::Emoji,
                            )));
                    self.query.set_families(iter);
                } else {
                    self.query
                        .set_families(self.families.iter().copied().map(QueryFamily::Id));
                }
                self.last_resort = LastResort::Resolved(fallback);
            }
            return match &self.last_resort {
                LastResort::Resolved(font) => font.clone(),
                LastResort::Unresolved => None,
            };
        }

        // Primary font fast path: when the first usable font covers the whole
        // cluster, the full query would stop on it immediately.
        if let Some(Some(first)) = &self.first_font
            && cluster_coverage(first, cluster_text).is_complete()
        {
            #[cfg(debug_assertions)]
            {
                let queried = best_font(&mut self.query, cluster_text);
                assert!(
                    queried
                        .as_ref()
                        .is_some_and(|font| font.family == first.family
                            && font.blob.id() == first.blob.id()
                            && font.index == first.index
                            && font.synthesis == first.synthesis),
                    "first_font fast path diverged from full query for {cluster_text:?}"
                );
            }
            self.fast_path_hits = self.fast_path_hits.wrapping_add(1);
            return Some(SelectedFont::from_query(first));
        }

        self.full_queries = self.full_queries.wrapping_add(1);
        best_font(&mut self.query, cluster_text).map(|font| SelectedFont::from_query(&font))
    }

    /// `(fast_path_hits, full_queries)` counters for diagnostics and tests.
    pub(crate) fn stats(&self) -> (usize, usize) {
        (self.fast_path_hits, self.full_queries)
    }
}

/// Like [`best_font`], restricted strictly to faces belonging to `family_id`
/// so script fallback families do not preempt a later `@font-face` entry in the
/// author's CSS `font-family` stack.
fn best_font_in_explicit(
    query: &mut Query<'_>,
    family_id: FamilyId,
    cluster_text: &str,
) -> Option<QueryFont> {
    let mut selected: Option<QueryFont> = None;
    let mut best_cov = Coverage::NONE;
    query.matches_with(|font| {
        if font.family.0 != family_id {
            return QueryStatus::Stop;
        }
        if font.charmap().is_none() || !font_has_usable_em(font.blob.as_ref(), font.index) {
            return QueryStatus::Continue;
        }
        let cov = cluster_coverage(font, cluster_text);
        if cov.covered > 0 && cov > best_cov {
            selected = Some(font.clone());
            best_cov = cov;
            if cov.is_complete() {
                return QueryStatus::Stop;
            }
        } else if cov.is_complete() && selected.is_none() {
            selected = Some(font.clone());
            return QueryStatus::Stop;
        }
        QueryStatus::Continue
    });
    selected
}

/// Returns the first usable font that covers `cluster_text` completely, else
/// the usable font covering the most characters.
fn best_font(query: &mut Query<'_>, cluster_text: &str) -> Option<QueryFont> {
    let mut selected: Option<QueryFont> = None;
    let mut best_cov = Coverage::NONE;

    query.matches_with(|font| {
        if font.charmap().is_none() || !font_has_usable_em(font.blob.as_ref(), font.index) {
            return QueryStatus::Continue;
        }
        let cov = cluster_coverage(font, cluster_text);
        if cov > best_cov {
            selected = Some(font.clone());
            best_cov = cov;
            if cov.is_complete() {
                QueryStatus::Stop
            } else {
                QueryStatus::Continue
            }
        } else {
            if selected.is_none() {
                selected = Some(font.clone());
            }
            QueryStatus::Continue
        }
    });

    selected
}

/// Last-resort scan across all generic families if the configured query
/// matched no usable font.
fn find_any_usable_font(query: &mut Query<'_>) -> Option<SelectedFont> {
    query.set_families(
        FontiqueGenericFamily::all()
            .iter()
            .copied()
            .map(QueryFamily::Generic),
    );
    let mut found = None;
    query.matches_with(|font| {
        if font.charmap().is_some() && font_has_usable_em(font.blob.as_ref(), font.index) {
            found = Some(SelectedFont::from_query(font));
            QueryStatus::Stop
        } else {
            QueryStatus::Continue
        }
    });
    found
}

#[cfg(test)]
mod tests {
    use super::{Attributes, FontContext, FontSelector, SelectedFont};

    /// A selector over the test fonts named, in that order.
    fn selector<'a>(fonts: &'a mut FontContext, names: &[&str]) -> FontSelector<'a> {
        let families: Vec<gfx::FontFamily> = names
            .iter()
            .map(|name| gfx::FontFamily::named(*name))
            .collect();
        let families = fonts.resolve_families_direct(&families);
        assert_eq!(families.len(), names.len());
        let mut selector = fonts.selector();
        selector.configure(&families, Attributes::default(), false);
        selector
    }

    /// The font each of `clusters` is given, asked about one at a time.
    fn each(selector: &mut FontSelector<'_>, clusters: &[&str]) -> Vec<SelectedFont> {
        clusters
            .iter()
            .map(|cluster| selector.select(cluster).expect("a font"))
            .collect()
    }

    #[test]
    fn the_first_font_is_the_one_a_cluster_it_has_is_given() {
        let mut fonts = FontContext::new_test_fonts();
        let mut selector = selector(&mut fonts, &["Ahem", "Lato"]);

        let first = selector.first_font().expect("Ahem");
        assert_eq!(selector.stats(), (1, 0), "one asking, and no query");
        for font in each(&mut selector, &["H", "e", "l", "l", "o"]) {
            assert!(first.same_face(&font));
        }
        assert_eq!(selector.stats(), (6, 0));

        // U+20AC is in Lato and not in Ahem; so is U+0301, which is no
        // cluster of its own.
        let fonts = each(&mut selector, &["A", "\u{20AC}", "B", "a\u{301}"]);
        assert!(fonts[0].same_face(&first));
        assert!(fonts[2].same_face(&first));
        assert!(!fonts[1].same_face(&first));
        assert!(fonts[3].same_face(&fonts[1]));
        assert_eq!(selector.stats(), (8, 2), "looked for, where it is lacking");
    }

    #[test]
    fn a_cluster_with_a_variation_selector_is_in_the_font_of_what_it_follows() {
        let mut fonts = FontContext::new_test_fonts();
        let mut selector = selector(&mut fonts, &["Lato"]);

        // Lato has neither selector, and has what comes before each.
        let _ = each(&mut selector, &["a\u{FE0F}", "a\u{FE0E}", "\u{FE0F}"]);
        assert_eq!(selector.stats(), (3, 0), "each is in the first font");
    }

    #[test]
    fn a_character_no_font_draws_is_in_the_first_font_with_none_looked_for() {
        let mut fonts = FontContext::new_test_fonts();
        let mut selector = selector(&mut fonts, &["Ahem", "Lato"]);
        let first = selector.first_font().expect("Ahem");

        // Neither font has U+2060 WORD JOINER, which is default-ignorable,
        // nor a tab, which is shaped as the space both have, nor a line
        // feed, a carriage return or a form feed, which nothing draws.
        let clusters = ["\u{2060}", "\t", "\n", "\r\n", "\u{C}", "\u{85}"];
        for font in each(&mut selector, &clusters) {
            assert!(first.same_face(&font));
        }
        assert_eq!(selector.stats().1, 0, "no query for any of them");
    }

    #[test]
    fn scaled_metrics_and_glyph_advances() {
        let ahem = super::scaled_metrics(super::AHEM, 0, 20.0, &[]);
        assert_eq!(ahem.x_height, Some(16.0));
        assert_eq!(ahem.ascent, 16.0);
        assert_eq!(ahem.descent, 4.0);

        let lato = super::scaled_metrics(super::LATO, 0, 20.0, &[]);
        assert!(lato.x_height.is_some_and(|v| v > 0.0));
        assert!(lato.cap_height.is_some_and(|v| v > 0.0));

        let mut fonts = super::FontContext::new_test_fonts();
        let ahem_id = fonts
            .collection
            .family_id("Ahem")
            .expect("Ahem in test fonts");
        let ahem_face = fonts
            .font_for_char_in_families(&[ahem_id], super::Attributes::default(), '0')
            .expect("Ahem maps '0'");
        assert_eq!(
            super::selected_font_glyph_advance(&ahem_face, '0', 20.0, &[]),
            Some(20.0)
        );
        assert_eq!(
            super::selected_font_glyph_advance(&ahem_face, '\u{6C34}', 20.0, &[]),
            Some(20.0)
        );

        let lato_id = fonts
            .collection
            .family_id("Lato")
            .expect("Lato in test fonts");
        let lato_face = fonts
            .font_for_char_in_families(&[lato_id], super::Attributes::default(), '0')
            .expect("Lato maps '0'");
        let zero = super::selected_font_glyph_advance(&lato_face, '0', 20.0, &[])
            .expect("Lato '0' advance");
        assert!(zero > 8.0 && zero < 16.0, "Lato '0' advance = {zero}");
        assert_eq!(
            super::selected_font_glyph_advance(&lato_face, '\u{6C34}', 20.0, &[]),
            None
        );

        // Non-positive font size produces zeroed default metrics.
        assert_eq!(
            super::scaled_metrics(super::AHEM, 0, 0.0, &[]),
            super::ScaledMetrics::default()
        );
    }
}
