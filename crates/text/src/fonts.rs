//! Font collection management, `unitsPerEm == 0` filtering, font metrics,
//! and cluster-level font selection (`//third_party/blink/renderer/platform/fonts/`).

use std::sync::Arc;

use fontique::{
    Attributes, Blob, Collection, CollectionOptions, FallbackKey, FamilyId, FontInfo,
    FontInfoOverride, GenericFamily as FontiqueGenericFamily, Query, QueryFamily, QueryFont,
    QueryStatus, Script, SourceCache, Synthesis,
};
use icu_properties::CodePointSetData;
use icu_properties::props::DefaultIgnorableCodePoint;
use read_fonts::types::Tag;
use read_fonts::{FontRef, TableProvider};
use rustc_hash::FxHashMap;
use skrifa::MetadataProvider;
use smallvec::SmallVec;

use crate::font_families::{FontFallbackMap, FontFamily};
use crate::font_service::{FontDataService, FontNames, ServedFonts};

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
    let loc = skrifa::instance::LocationRef::new(coords);
    let m = font.metrics(skrifa::instance::Size::new(size), loc);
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
    /// Incremented whenever fonts or generic mappings change so shaping caches
    /// invalidate automatically.
    generation: u64,
    metrics: KeptMetrics,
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
            generation: 0,
            metrics: KeptMetrics::default(),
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
            generation: 0,
            metrics: KeptMetrics::default(),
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
    /// shaping `text`.
    pub fn resolve_text(&mut self, text: &str) {
        if let Some(served) = &mut self.served {
            let before = served.loaded_counts();
            served.prepare_text(&mut self.collection, text);
            if served.loaded_counts() != before {
                self.bump_generation();
            }
        }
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

    /// Starts a font selector query over this context's collection.
    pub(crate) fn selector(&mut self) -> FontSelector<'_> {
        FontSelector::new(self.collection.query(&mut self.source_cache))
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
            .iter()
            .map(|(tag, value)| (skrifa::Tag::new(&tag.to_be_bytes()), *value))
            .chain(
                variations
                    .iter()
                    .map(|v| (skrifa::Tag::new(&v.tag), v.value)),
            ),
    );
    let m = face.metrics(skrifa::instance::Size::new(size), &location);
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

/// A selected concrete font face ready for shaping.
#[derive(Clone, Debug)]
pub struct SelectedFont {
    pub family: FamilyId,
    pub blob: Blob<u8>,
    pub index: u32,
    pub synthesis: Synthesis,
}

impl SelectedFont {
    fn from_query(font: &QueryFont) -> Self {
        Self {
            family: font.family.0,
            blob: font.blob.clone(),
            index: font.index,
            synthesis: font.synthesis,
        }
    }

    /// Converts into `gfx::FontData` sharing the underlying `Blob` allocation.
    pub fn to_gfx_font(&self) -> gfx::FontData {
        gfx::FontData {
            bytes: Arc::new(self.blob.clone()),
            index: self.index,
            id: self.blob.id(),
        }
    }

    /// True if two selections refer to the exact same face and synthesis.
    pub fn same_face(&self, other: &Self) -> bool {
        self.blob.id() == other.blob.id()
            && self.index == other.index
            && self.synthesis == other.synthesis
    }
}

/// How well a font covers a cluster's characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Coverage {
    /// Complete coverage beats partial coverage, which beats none.
    complete: bool,
    covered: u32,
}

impl Coverage {
    const NONE: Self = Self {
        complete: false,
        covered: 0,
    };

    fn is_complete(self) -> bool {
        self.complete
    }
}

/// Computes `font`'s glyph coverage for `cluster_text` (a single grapheme
/// cluster). Handles VS15 (`U+FE0E`) / VS16 (`U+FE0F`) variation selectors
/// and skips default-ignorable code points unless the cluster contains only
/// ignorables.
fn cluster_coverage(font: &QueryFont, cluster_text: &str) -> Coverage {
    let Some(charmap) = font.charmap() else {
        return Coverage::NONE;
    };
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
            let variant_mapped = FontRef::from_index(font.blob.as_ref(), font.index)
                .ok()
                .and_then(|f| f.charmap().map_variant(ch, vs))
                .is_some_and(|v| !matches!(v, skrifa::charmap::MapVariant::UseDefault));
            let mapped = variant_mapped || charmap.map(ch).is_some_and(|g| g != 0);
            if mapped {
                covered = covered.saturating_add(1);
            }
            continue;
        }
        if ignorables.contains(ch) {
            any_ignorable = true;
            if charmap.map(ch).is_some_and(|g| g != 0) {
                ignorable_covered = ignorable_covered.saturating_add(1);
            }
            continue;
        }
        // Control characters / spaces: tab is shaped as space later, so check
        // space for `\t`.
        let lookup = if ch == '\t' { ' ' } else { ch };
        total = total.saturating_add(1);
        if charmap.map(lookup).is_some_and(|g| g != 0) {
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

/// Whether `font` has every character of `text`, so that
/// [`cluster_coverage`] is complete for each of its grapheme clusters, told
/// in one pass with one look at the font's character map. `false` of a text
/// with a variation selector: one is judged with the character before it,
/// which is for its cluster to say.
fn covers_whole(font: &QueryFont, text: &str) -> bool {
    let Some(charmap) = font.charmap() else {
        return false;
    };
    let has = |ch: char| charmap.map(ch).is_some_and(|g| g != 0);
    let ignorables = CodePointSetData::new::<DefaultIgnorableCodePoint>();
    text.chars().all(|ch| {
        if ch.is_ascii() {
            // No ASCII character is default-ignorable, and a tab is shaped
            // as a space.
            return has(if ch == '\t' { ' ' } else { ch });
        }
        // A default-ignorable character never leaves a cluster uncovered.
        !matches!(ch, '\u{FE0E}' | '\u{FE0F}') && (ignorables.contains(ch) || has(ch))
    })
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
    families: Vec<FamilyId>,
    is_emoji: bool,
    attrs: Attributes,
    script: Script,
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
    pub(crate) fn new(query: Query<'a>) -> Self {
        Self {
            query,
            families: Vec::new(),
            is_emoji: false,
            attrs: Attributes::default(),
            script: Script::from_bytes(*b"Latn"),
            first_font: None,
            last_resort: LastResort::Unresolved,
            fast_path_hits: 0,
            full_queries: 0,
        }
    }

    /// Configures the fallback script for the upcoming segment.
    pub(crate) fn set_script(&mut self, script: Script) {
        if self.script != script {
            self.script = script;
            self.query.set_fallbacks(FallbackKey::new(script, None));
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
            if is_emoji {
                let iter = families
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

    /// The font of every grapheme cluster of `text` when that is the first
    /// usable font for all of them: what [`FontSelector::select`] gives for
    /// each, asked once and with one font handed out. `None` when some
    /// cluster is to be asked about on its own: a character the first font
    /// lacks, a variation selector, or no first font.
    ///
    /// Blink's `HarfBuzzShaper` goes further and shapes with the primary font
    /// before knowing what it lacks; here the character map is asked first,
    /// so what is picked stays what a cluster at a time picks.
    pub(crate) fn select_whole(&mut self, text: &str) -> Option<SelectedFont> {
        let first = self.first_usable()?;
        if !covers_whole(first, text) {
            return None;
        }
        let font = SelectedFont::from_query(first);
        self.fast_path_hits = self.fast_path_hits.wrapping_add(1);
        Some(font)
    }

    /// Whether [`FontSelector::select`] gives the first usable font for
    /// `cluster_text`: what [`FontSelector::select_whole`] said of a text
    /// this is a cluster of.
    #[cfg(debug_assertions)]
    pub(crate) fn first_covers(&mut self, cluster_text: &str) -> bool {
        self.first_usable()
            .is_some_and(|first| cluster_coverage(first, cluster_text).is_complete())
    }

    /// Picks the best font for `cluster_text` under the configured query.
    pub(crate) fn select(&mut self, cluster_text: &str) -> Option<SelectedFont> {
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
    fn a_text_wholly_in_the_first_font_is_given_it_in_one_asking() {
        let mut fonts = FontContext::new_test_fonts();
        let mut selector = selector(&mut fonts, &["Ahem", "Lato"]);

        let whole = selector.select_whole("Hello").expect("Ahem has all of it");
        assert_eq!(selector.stats(), (1, 0), "one asking, and no query");
        for font in each(&mut selector, &["H", "e", "l", "l", "o"]) {
            assert!(whole.same_face(&font));
        }
        assert_eq!(selector.stats(), (6, 0));
    }

    #[test]
    fn a_text_the_first_font_lacks_a_character_of_is_left_to_its_clusters() {
        let mut fonts = FontContext::new_test_fonts();
        let mut selector = selector(&mut fonts, &["Ahem", "Lato"]);

        // U+20AC is in Lato and not in Ahem, at the end, in the middle and
        // at the start; so is U+0301, which is no cluster of its own.
        for text in ["A\u{20AC}", "A\u{20AC}B", "\u{20AC}B", "a\u{301}"] {
            assert!(selector.select_whole(text).is_none(), "{text:?}");
        }
        assert_eq!(selector.stats(), (0, 0), "nothing was given");

        let fonts = each(&mut selector, &["A", "\u{20AC}", "B"]);
        assert!(fonts[0].same_face(&fonts[2]));
        assert!(!fonts[0].same_face(&fonts[1]));
    }

    #[test]
    fn a_text_with_a_variation_selector_is_left_to_its_clusters() {
        let mut fonts = FontContext::new_test_fonts();
        let mut selector = selector(&mut fonts, &["Lato"]);

        // Lato has neither selector, and has what comes before each: the
        // cluster is covered, which is for the cluster to say.
        for text in ["a\u{FE0F}", "a\u{FE0E}b", "\u{FE0F}"] {
            assert!(selector.select_whole(text).is_none(), "{text:?}");
        }
        assert_eq!(selector.stats(), (0, 0));
        let _ = each(&mut selector, &["a\u{FE0F}", "a\u{FE0E}", "\u{FE0F}"]);
        assert_eq!(selector.stats(), (3, 0), "each is in the first font");
    }

    #[test]
    fn a_character_no_font_has_a_glyph_for_leaves_a_text_whole() {
        let mut fonts = FontContext::new_test_fonts();
        let mut selector = selector(&mut fonts, &["Ahem", "Lato"]);

        // Neither font has U+2060 WORD JOINER, which is default-ignorable,
        // nor a tab, which is shaped as the space both have.
        for text in ["a\u{2060}b", "\u{2060}", "a\tb"] {
            let whole = selector.select_whole(text).expect("the first font");
            let clusters: Vec<String> = text.chars().map(String::from).collect();
            let clusters: Vec<&str> = clusters.iter().map(String::as_str).collect();
            for font in each(&mut selector, &clusters) {
                assert!(whole.same_face(&font), "{text:?}");
            }
        }
        assert_eq!(selector.stats().1, 0, "no query for any of them");
    }
}
