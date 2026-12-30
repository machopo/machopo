//! Per-document immutable `@font-face` snapshot and CSS Fonts 4 § 5.2 style
//! matching (Blink's `CSSFontSelector` / `FontFaceCache` /
//! `CSSSegmentedFontFace`).
//!
//! Kept outside the renderer thread's shared `fontique::Collection` so sibling
//! documents and iframes stay strictly isolated, release loaded `Blob<u8>`s as
//! soon as their `Arc<DocumentFontSet>` drops, and share the shaping caches
//! keyed by `DocumentFontSet::id()` without evicting one another.

use std::cmp::{Ordering, Reverse};
use std::num::NonZeroU64;
use std::sync::Arc;

use fontique::{
    Attributes, Blob, FamilyId, FontInfo, FontStyle, SourceId, SourceInfo, SourceKind, Synthesis,
};
use icu_properties::CodePointSetData;
use icu_properties::props::DefaultIgnorableCodePoint;
use read_fonts::{FontRef, TableProvider};
use rustc_hash::FxHashMap;
use skrifa::MetadataProvider as _;
use smallvec::SmallVec;

use crate::fonts::{
    Coverage, SelectedFont, blob_cluster_coverage, font_has_usable_em, is_undrawn_control,
};

/// Default CSS oblique slant angle in degrees (CSS Fonts 4 § 2.4).
const DEFAULT_OBLIQUE_DEG: f32 = 14.0;
/// Threshold in degrees separating slight and true oblique faces (CSS Fonts 4 § 5.2).
const OBLIQUE_THRESHOLD_DEG: f32 = 11.0;

/// Active rendering period derived from `font-display` and elapsed time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuthorFontDisplayPeriod {
    /// Shape with fallback metrics but omit glyph drawing (FOIT).
    Block,
    /// Render visibly with fallback glyphs until the web font loads (FOUT).
    Swap,
    /// Stop waiting and skip this face for the document.
    Failure,
}

/// Lifecycle state of one `@font-face` rule inside a [`DocumentFontSet`].
#[derive(Debug, Clone)]
pub enum AuthorFontState {
    Unloaded,
    Loading,
    Loaded { blob: Blob<u8>, index: u32 },
    Failed,
}

/// Specified style descriptor range for an [`AuthorFontFace`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AuthorFontStyle {
    Normal,
    Italic,
    /// Ascending `(min_deg, max_deg)` oblique angle range.
    Oblique(f32, f32),
}

/// Inclusive Unicode code-point interval (`start <= end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AuthorUnicodeRange {
    pub start: u32,
    pub end: u32,
}

/// Input descriptor and load status for one valid `@font-face` entry.
#[derive(Debug, Clone)]
pub struct AuthorFontFace {
    /// Per-document identifier reported back via `FontContext::take_pending_web_fonts`.
    pub id: u64,
    /// Declared unquoted `font-family` name (matched ASCII case-insensitively).
    pub family: String,
    /// Ascending `(min, max)` stretch percentages, or `None` for `auto`.
    pub stretch: Option<(f32, f32)>,
    /// Declared style range, or `None` for `auto`.
    pub style: Option<AuthorFontStyle>,
    /// Ascending `(min, max)` weights (`1..=1000`), or `None` for `auto`.
    pub weight: Option<(f32, f32)>,
    /// Sorted, merged inclusive `unicode-range` intervals; empty matches all code points.
    pub unicode_ranges: Vec<AuthorUnicodeRange>,
    pub state: AuthorFontState,
    pub display_period: AuthorFontDisplayPeriod,
}

struct StoredFace {
    id: u64,
    stretch: (f32, f32),
    style: AuthorFontStyle,
    weight: (f32, f32),
    unicode_ranges: Box<[AuthorUnicodeRange]>,
    state: AuthorFontState,
    display_period: AuthorFontDisplayPeriod,
    /// Precomputed `fontique` metadata for loaded faces so variable-font axis
    /// overrides and faux bold/oblique synthesis match system faces.
    info: Option<FontInfo>,
}

impl StoredFace {
    fn from_input(face: AuthorFontFace) -> Self {
        let (info, auto_stretch, auto_style, auto_weight) = match &face.state {
            AuthorFontState::Loaded { blob, index }
                if font_has_usable_em(blob.as_ref(), *index) =>
            {
                let source = SourceInfo::new(SourceId::new(), SourceKind::Memory(blob.clone()));
                let info = FontInfo::from_source(source, *index);
                let (stretch, style, weight) = auto_ranges_from_font(blob.as_ref(), *index);
                (info, stretch, style, weight)
            }
            _ => (
                None,
                (100.0, 100.0),
                AuthorFontStyle::Normal,
                (400.0, 400.0),
            ),
        };
        let stretch = face
            .stretch
            .map_or(auto_stretch, |(a, b)| (a.min(b), a.max(b)));
        let style = match face.style.unwrap_or(auto_style) {
            AuthorFontStyle::Oblique(a, b) => AuthorFontStyle::Oblique(a.min(b), a.max(b)),
            other => other,
        };
        let weight = face
            .weight
            .map_or(auto_weight, |(a, b)| (a.min(b), a.max(b)));
        Self {
            id: face.id,
            stretch,
            style,
            weight,
            unicode_ranges: face.unicode_ranges.into_boxed_slice(),
            state: face.state,
            display_period: face.display_period,
            info,
        }
    }

    fn is_eligible(&self) -> bool {
        match self.state {
            AuthorFontState::Failed => false,
            AuthorFontState::Loaded { .. }
            | AuthorFontState::Unloaded
            | AuthorFontState::Loading => self.display_period != AuthorFontDisplayPeriod::Failure,
        }
    }

    fn synthesis(&self, attrs: Attributes) -> Synthesis {
        self.info.as_ref().map_or_else(Synthesis::default, |info| {
            info.synthesis(attrs.width, attrs.style, attrs.weight)
        })
    }

    fn matches_code_point(&self, code_point: u32) -> bool {
        if self.unicode_ranges.is_empty() {
            return true;
        }
        self.unicode_ranges
            .binary_search_by(|range| {
                if code_point < range.start {
                    Ordering::Greater
                } else if code_point > range.end {
                    Ordering::Less
                } else {
                    Ordering::Equal
                }
            })
            .is_ok()
    }
}

fn auto_ranges_from_font(bytes: &[u8], index: u32) -> ((f32, f32), AuthorFontStyle, (f32, f32)) {
    let mut stretch = (100.0, 100.0);
    let mut style = AuthorFontStyle::Normal;
    let mut weight = (400.0, 400.0);
    let Ok(font) = FontRef::from_index(bytes, index) else {
        return (stretch, style, weight);
    };
    if font.fvar().is_err() {
        return (stretch, style, weight);
    }
    for axis in font.axes().iter() {
        match &axis.tag().to_be_bytes() {
            b"wdth" => stretch = (axis.min_value().max(0.0), axis.max_value().max(0.0)),
            b"wght" => {
                weight = (
                    axis.min_value().clamp(1.0, 1000.0),
                    axis.max_value().clamp(1.0, 1000.0),
                );
            }
            // OpenType `slnt` uses negative degrees for clockwise slant,
            // opposite CSS `oblique` angles (CSS Fonts 4 § 4.4).
            b"slnt" => {
                let a = (-axis.max_value()).clamp(-90.0, 90.0);
                let b = (-axis.min_value()).clamp(-90.0, 90.0);
                style = AuthorFontStyle::Oblique(a.min(b), a.max(b));
            }
            _ => {}
        }
    }
    (stretch, style, weight)
}

struct AuthorFamilyGroup {
    family_id: FamilyId,
    /// Faces in ascending cascade/declaration order (higher index wins ties).
    faces: Vec<StoredFace>,
}

/// Outcome of matching one grapheme cluster against an author font family.
pub(crate) enum AuthorClusterMatch {
    Complete(SelectedFont),
    Partial(SelectedFont, Coverage),
    Pending { block: bool, unloaded: bool },
    None,
}

/// Immutable snapshot of a single document's active `@font-face` rules.
pub struct DocumentFontSet {
    id: u64,
    by_name: FxHashMap<Box<str>, usize>,
    by_id: FxHashMap<FamilyId, usize>,
    groups: Vec<AuthorFamilyGroup>,
}

impl DocumentFontSet {
    /// Builds a new immutable font set identified by a caller-supplied
    /// monotonic non-zero `id` (scoped to one renderer thread's font store, so
    /// no process-global counter is needed) from `faces` in ascending cascade
    /// and declaration order. Returns `None` when `faces` is empty so documents
    /// without `@font-face` keep `doc_fonts_id == 0`.
    pub fn new(id: NonZeroU64, faces: Vec<AuthorFontFace>) -> Option<Arc<Self>> {
        if faces.is_empty() {
            return None;
        }
        let mut by_name: FxHashMap<Box<str>, usize> = FxHashMap::default();
        let mut by_id: FxHashMap<FamilyId, usize> = FxHashMap::default();
        let mut groups: Vec<AuthorFamilyGroup> = Vec::new();
        for face in faces {
            let key: Box<str> = face.family.to_ascii_lowercase().into_boxed_str();
            let slot = if let Some(&existing) = by_name.get(&key) {
                existing
            } else {
                let slot = groups.len();
                let family_id = FamilyId::new();
                by_name.insert(key, slot);
                by_id.insert(family_id, slot);
                groups.push(AuthorFamilyGroup {
                    family_id,
                    faces: Vec::new(),
                });
                slot
            };
            groups[slot].faces.push(StoredFace::from_input(face));
        }
        Some(Arc::new(Self {
            id: id.get(),
            by_name,
            by_id,
            groups,
        }))
    }

    /// Monotonic non-zero identifier embedded in layout and shaping cache keys.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Returns the ordered, deduplicated author face IDs matching `families`,
    /// `attrs`, and `text` using CSS Fonts 4 § 5.2 distance ranking (for CSS
    /// Font Loading 3 `FontFaceSet.load()` / `check()`).
    ///
    /// Unlike rendering eligibility in [`StoredFace::is_eligible`], faces whose
    /// `font-display` swap window elapsed into `Failure` (or that failed to
    /// load) remain selectable here so script observes their true load status.
    pub fn match_font_faces(&self, families: &[&str], attrs: Attributes, text: &str) -> Vec<u64> {
        let mut matched = Vec::new();
        if text.is_empty() || families.is_empty() {
            return matched;
        }
        let family_slots: SmallVec<[usize; 4]> = families
            .iter()
            .filter_map(|name| {
                let key = name.to_ascii_lowercase();
                self.by_name.get(key.as_str()).copied()
            })
            .collect();
        if family_slots.is_empty() {
            return matched;
        }
        let mut seen_code_points = rustc_hash::FxHashSet::default();
        for ch in text.chars() {
            let cp = u32::from(ch);
            if !seen_code_points.insert(cp) {
                continue;
            }
            for &slot in &family_slots {
                let faces = &self.groups[slot].faces;
                let mut candidates: SmallVec<[usize; 4]> = faces
                    .iter()
                    .enumerate()
                    .filter(|(_, face)| face.matches_code_point(cp))
                    .map(|(idx, _)| idx)
                    .collect();
                if candidates.is_empty() {
                    continue;
                }
                sort_faces_by_distance(faces, attrs, &mut candidates);
                let face_id = faces[candidates[0]].id;
                if !matched.contains(&face_id) {
                    matched.push(face_id);
                }
                break;
            }
        }
        matched
    }

    /// Synthetic unique [`FamilyId`] shadowing any system family of the same
    /// ASCII case-insensitive name within this document.
    pub(crate) fn family_id(&self, name: &str) -> Option<FamilyId> {
        let key = name.to_ascii_lowercase();
        let &slot = self.by_name.get(key.as_str())?;
        Some(self.groups[slot].family_id)
    }

    pub(crate) fn slot_of(&self, id: FamilyId) -> Option<usize> {
        self.by_id.get(&id).copied()
    }

    /// Best already-loaded face covering `U+0020` for CSS "first available
    /// font" line-box strut metrics, without marking unloaded faces as pending.
    pub(crate) fn first_loaded_font(&self, slot: usize, attrs: Attributes) -> Option<SelectedFont> {
        let group = self.groups.get(slot)?;
        let ranked = rank_matching_faces(&group.faces, attrs, " ");
        for idx in ranked {
            let face = &group.faces[idx];
            if let AuthorFontState::Loaded { blob, index } = &face.state
                && font_has_usable_em(blob.as_ref(), *index)
            {
                return Some(SelectedFont {
                    family: group.family_id,
                    blob: blob.clone(),
                    index: *index,
                    synthesis: face.synthesis(attrs),
                    is_loading_fallback: false,
                });
            }
        }
        None
    }

    /// Best already-loaded face covering `U+0020` for CSS font-relative metric
    /// queries (`ex`, `cap`, `lh`), queueing any matching `Unloaded` face into
    /// `pending` so empty elements still trigger `@font-face` downloads
    /// (CSS Fonts 4 § 4.5).
    pub(crate) fn first_metric_font(
        &self,
        slot: usize,
        attrs: Attributes,
        pending: &mut Vec<u64>,
    ) -> Option<SelectedFont> {
        let group = self.groups.get(slot)?;
        let ranked = rank_matching_faces(&group.faces, attrs, " ");
        for idx in ranked {
            let face = &group.faces[idx];
            match &face.state {
                AuthorFontState::Loaded { blob, index }
                    if font_has_usable_em(blob.as_ref(), *index) =>
                {
                    return Some(SelectedFont {
                        family: group.family_id,
                        blob: blob.clone(),
                        index: *index,
                        synthesis: face.synthesis(attrs),
                        is_loading_fallback: false,
                    });
                }
                AuthorFontState::Unloaded => {
                    if !pending.contains(&face.id) {
                        pending.push(face.id);
                    }
                    return None;
                }
                AuthorFontState::Loading => return None,
                AuthorFontState::Loaded { .. } | AuthorFontState::Failed => {}
            }
        }
        None
    }

    /// Matches `cluster_text` against the author family at `slot` using CSS
    /// Fonts 4 § 5.2 distance ranking and reverse cascade order, appending any
    /// encountered `Unloaded` face ID to `pending`.
    pub(crate) fn match_cluster(
        &self,
        slot: usize,
        attrs: Attributes,
        cluster_text: &str,
        pending: &mut Vec<u64>,
    ) -> AuthorClusterMatch {
        let Some(group) = self.groups.get(slot) else {
            return AuthorClusterMatch::None;
        };
        let ranked = rank_matching_faces(&group.faces, attrs, cluster_text);
        let mut best: Option<(SelectedFont, Coverage)> = None;
        for idx in ranked {
            let face = &group.faces[idx];
            match &face.state {
                AuthorFontState::Loaded { blob, index } => {
                    if !font_has_usable_em(blob.as_ref(), *index) {
                        continue;
                    }
                    let coverage = blob_cluster_coverage(blob, *index, cluster_text);
                    if coverage.covered == 0 && !coverage.is_complete() {
                        continue;
                    }
                    let selected = SelectedFont {
                        family: group.family_id,
                        blob: blob.clone(),
                        index: *index,
                        synthesis: face.synthesis(attrs),
                        is_loading_fallback: false,
                    };
                    if coverage.is_complete() {
                        return AuthorClusterMatch::Complete(selected);
                    }
                    if best.as_ref().is_none_or(|(_, prev)| coverage > *prev) {
                        best = Some((selected, coverage));
                    }
                }
                AuthorFontState::Unloaded => {
                    if !pending.contains(&face.id) {
                        pending.push(face.id);
                    }
                    return AuthorClusterMatch::Pending {
                        block: face.display_period == AuthorFontDisplayPeriod::Block,
                        unloaded: true,
                    };
                }
                AuthorFontState::Loading => {
                    return AuthorClusterMatch::Pending {
                        block: face.display_period == AuthorFontDisplayPeriod::Block,
                        unloaded: false,
                    };
                }
                AuthorFontState::Failed => {}
            }
        }
        match best {
            Some((font, coverage)) => AuthorClusterMatch::Partial(font, coverage),
            None => AuthorClusterMatch::None,
        }
    }
}

fn cluster_intersects_face(face: &StoredFace, cluster_text: &str) -> bool {
    let ignorables = CodePointSetData::new::<DefaultIgnorableCodePoint>();
    let mut saw_meaningful = false;
    let mut saw_ignorable = false;
    let mut ignorable_hit = false;
    for ch in cluster_text.chars() {
        if is_undrawn_control(ch) {
            continue;
        }
        let lookup = if ch == '\t' { ' ' } else { ch };
        let cp = u32::from(lookup);
        if ignorables.contains(ch) {
            saw_ignorable = true;
            if face.matches_code_point(cp) {
                ignorable_hit = true;
            }
            continue;
        }
        saw_meaningful = true;
        if face.matches_code_point(cp) {
            return true;
        }
    }
    !saw_meaningful && saw_ignorable && ignorable_hit
}

fn rank_matching_faces(
    faces: &[StoredFace],
    attrs: Attributes,
    cluster_text: &str,
) -> SmallVec<[usize; 4]> {
    let mut indices: SmallVec<[usize; 4]> = faces
        .iter()
        .enumerate()
        .filter(|(_, face)| face.is_eligible() && cluster_intersects_face(face, cluster_text))
        .map(|(idx, _)| idx)
        .collect();
    sort_faces_by_distance(faces, attrs, &mut indices);
    indices
}

fn sort_faces_by_distance(faces: &[StoredFace], attrs: Attributes, indices: &mut [usize]) {
    let req_stretch = attrs.width.percentage();
    let req_weight = attrs.weight.value();
    indices.sort_by_key(|&idx| {
        let face = &faces[idx];
        (
            stretch_distance(face.stretch, req_stretch),
            style_distance(face.style, attrs.style),
            weight_distance(face.weight, req_weight),
            Reverse(idx),
        )
    });
}

fn ordered_nonneg(value: f32) -> u32 {
    value.max(0.0).to_bits()
}

/// CSS Fonts 4 § 5.2 step 4a (`font-stretch` / `font-width`).
fn stretch_distance((min, max): (f32, f32), requested: f32) -> (u8, u32) {
    if (min..=max).contains(&requested) {
        return (0, 0);
    }
    if requested <= 100.0 {
        if max < requested {
            (1, ordered_nonneg(requested - max))
        } else {
            (2, ordered_nonneg(min - requested))
        }
    } else if min > requested {
        (1, ordered_nonneg(min - requested))
    } else {
        (2, ordered_nonneg(requested - max))
    }
}

/// CSS Fonts 4 § 5.2 step 4b (`font-style`).
fn style_distance(face: AuthorFontStyle, requested: FontStyle) -> (u8, u32) {
    match requested {
        FontStyle::Normal => oblique_zero_distance(face),
        FontStyle::Italic => match face {
            AuthorFontStyle::Italic => (0, 0),
            AuthorFontStyle::Oblique(min, max) if max >= OBLIQUE_THRESHOLD_DEG => {
                let chosen = min.max(OBLIQUE_THRESHOLD_DEG);
                (1, ordered_nonneg(chosen - OBLIQUE_THRESHOLD_DEG))
            }
            AuthorFontStyle::Oblique(_, max) if max > 0.0 => {
                (2, ordered_nonneg(OBLIQUE_THRESHOLD_DEG - max))
            }
            AuthorFontStyle::Oblique(_, max) if max < 0.0 => (3, ordered_nonneg(-max)),
            AuthorFontStyle::Normal | AuthorFontStyle::Oblique(..) => (4, 0),
        },
        FontStyle::Oblique(angle) => {
            let target = angle.unwrap_or(DEFAULT_OBLIQUE_DEG);
            if target == 0.0 {
                return oblique_zero_distance(face);
            }
            if target > 0.0 {
                positive_oblique_distance(face, target)
            } else {
                let mirrored = match face {
                    AuthorFontStyle::Oblique(min, max) => AuthorFontStyle::Oblique(-max, -min),
                    other => other,
                };
                positive_oblique_distance(mirrored, -target)
            }
        }
    }
}

fn oblique_zero_distance(face: AuthorFontStyle) -> (u8, u32) {
    match face {
        AuthorFontStyle::Normal => (0, 0),
        AuthorFontStyle::Oblique(min, max) if (min..=max).contains(&0.0) => (0, 0),
        AuthorFontStyle::Oblique(min, _) if min > 0.0 => (1, ordered_nonneg(min)),
        AuthorFontStyle::Italic => (2, 0),
        AuthorFontStyle::Oblique(_, max) => (3, ordered_nonneg(-max)),
    }
}

fn positive_oblique_distance(face: AuthorFontStyle, target: f32) -> (u8, u32) {
    match face {
        AuthorFontStyle::Oblique(min, max) if (min..=max).contains(&target) => (0, 0),
        AuthorFontStyle::Oblique(min, max) if target >= OBLIQUE_THRESHOLD_DEG => {
            if min > target {
                (1, ordered_nonneg(min - target))
            } else if max > 0.0 {
                (2, ordered_nonneg(target - max))
            } else if max < 0.0 {
                (4, ordered_nonneg(-max))
            } else {
                (6, 0)
            }
        }
        AuthorFontStyle::Oblique(min, max) => {
            if max > 0.0 && max < target {
                (1, ordered_nonneg(target - max))
            } else if min > target {
                (2, ordered_nonneg(min - target))
            } else if max < 0.0 {
                (4, ordered_nonneg(-max))
            } else {
                (6, 0)
            }
        }
        AuthorFontStyle::Italic => (3, 0),
        AuthorFontStyle::Normal => (6, 0),
    }
}

/// CSS Fonts 4 § 5.2 step 4c (`font-weight`).
fn weight_distance((min, max): (f32, f32), requested: f32) -> (u8, u32) {
    if (min..=max).contains(&requested) {
        return (0, 0);
    }
    if (400.0..=500.0).contains(&requested) {
        if min > requested && min <= 500.0 {
            (1, ordered_nonneg(min - requested))
        } else if max < requested {
            (2, ordered_nonneg(requested - max))
        } else {
            (3, ordered_nonneg(min - requested))
        }
    } else if requested < 400.0 {
        if max < requested {
            (1, ordered_nonneg(requested - max))
        } else {
            (2, ordered_nonneg(min - requested))
        }
    } else if min > requested {
        (1, ordered_nonneg(min - requested))
    } else {
        (2, ordered_nonneg(requested - max))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::analysis::AnalysisOptions;
    use crate::font_service::{
        FontDataService, FontFamilyFaces, FontFileBytes, FontNames, ServedFonts,
        extract_unique_font_names,
    };
    use crate::fonts::{AHEM, FontContext, LATO};
    use crate::shape::{ShapeContext, ShapeInput, ShapeStyle};
    use crate::{FONT_UNIQUE_NAME_MAX_BYTES, FontFamily, GenericFamily};

    fn blob_of(bytes: &'static [u8]) -> Blob<u8> {
        Blob::new(Arc::new(bytes))
    }

    fn font_set(id: u64, faces: Vec<AuthorFontFace>) -> Arc<DocumentFontSet> {
        DocumentFontSet::new(NonZeroU64::new(id).unwrap(), faces).unwrap()
    }

    fn face(id: u64, family: &str, state: AuthorFontState) -> AuthorFontFace {
        AuthorFontFace {
            id,
            family: family.to_owned(),
            stretch: None,
            style: None,
            weight: None,
            unicode_ranges: Vec::new(),
            state,
            display_period: AuthorFontDisplayPeriod::Block,
        }
    }

    fn shape_text(
        shaper: &mut ShapeContext,
        fonts: &mut FontContext,
        families: &[FontFamily],
        text: &str,
        size: f32,
        attrs: Attributes,
    ) -> Arc<crate::ShapedText> {
        let resolved = fonts.resolve_family_stack(families);
        let mut shape_style = ShapeStyle::new(&resolved, size);
        shape_style.font_weight = attrs.weight;
        shape_style.font_style = attrs.style;
        shape_style.font_width = attrs.width;
        let styles = [shape_style];
        shaper.shape(
            fonts,
            &ShapeInput {
                text,
                styles: &styles,
                style_ranges: &[],
                out_of_flow_boxes: &[],
                scale: 1.0,
                analysis: AnalysisOptions::default(),
                produce_unsafe_to_concat: false,
            },
        )
    }

    fn total_advance(shaped: &crate::ShapedText) -> f32 {
        shaped
            .clusters_for_testing()
            .iter()
            .map(|c| c.advance)
            .sum()
    }

    #[test]
    fn matching_orders_stretch_style_weight_and_declaration_order() {
        // Stretch <= 100% prefers narrower before wider.
        assert!(stretch_distance((75.0, 75.0), 90.0) < stretch_distance((105.0, 105.0), 90.0));
        // Stretch > 100% prefers wider before narrower.
        assert!(stretch_distance((125.0, 125.0), 110.0) < stretch_distance((95.0, 95.0), 110.0));
        assert_eq!(stretch_distance((80.0, 120.0), 100.0), (0, 0));

        // Style matching: normal == oblique 0 -> slight oblique -> italic -> oblique >= 11 -> negative oblique.
        let normal_req = FontStyle::Normal;
        assert_eq!(
            style_distance(AuthorFontStyle::Normal, normal_req),
            style_distance(AuthorFontStyle::Oblique(0.0, 0.0), normal_req)
        );
        assert!(
            style_distance(AuthorFontStyle::Oblique(0.0, 0.0), normal_req)
                < style_distance(AuthorFontStyle::Oblique(5.0, 5.0), normal_req)
        );
        assert!(
            style_distance(AuthorFontStyle::Oblique(5.0, 5.0), normal_req)
                < style_distance(AuthorFontStyle::Oblique(14.0, 14.0), normal_req)
        );
        assert!(
            style_distance(AuthorFontStyle::Oblique(14.0, 14.0), normal_req)
                < style_distance(AuthorFontStyle::Italic, normal_req)
        );
        assert!(
            style_distance(AuthorFontStyle::Italic, normal_req)
                < style_distance(AuthorFontStyle::Oblique(-10.0, -10.0), normal_req)
        );

        // Style matching: italic -> oblique >= 11 -> slight positive oblique -> negative oblique -> normal.
        let italic_req = FontStyle::Italic;
        assert!(
            style_distance(AuthorFontStyle::Italic, italic_req)
                < style_distance(AuthorFontStyle::Oblique(14.0, 14.0), italic_req)
        );
        assert!(
            style_distance(AuthorFontStyle::Oblique(14.0, 14.0), italic_req)
                < style_distance(AuthorFontStyle::Oblique(6.0, 6.0), italic_req)
        );
        assert!(
            style_distance(AuthorFontStyle::Oblique(6.0, 6.0), italic_req)
                < style_distance(AuthorFontStyle::Oblique(-14.0, -14.0), italic_req)
        );
        assert!(
            style_distance(AuthorFontStyle::Oblique(-14.0, -14.0), italic_req)
                < style_distance(AuthorFontStyle::Normal, italic_req)
        );

        // Style matching: oblique 14deg prefers >= 14 before 0..14 before italic before negative before normal.
        let oblique_req = FontStyle::Oblique(Some(14.0));
        assert!(
            style_distance(AuthorFontStyle::Oblique(20.0, 20.0), oblique_req)
                < style_distance(AuthorFontStyle::Oblique(10.0, 10.0), oblique_req)
        );
        assert!(
            style_distance(AuthorFontStyle::Oblique(10.0, 10.0), oblique_req)
                < style_distance(AuthorFontStyle::Italic, oblique_req)
        );

        // Style matching: negative oblique -14deg prefers <= -14 before -14..0 before italic.
        let neg_req = FontStyle::Oblique(Some(-14.0));
        assert!(
            style_distance(AuthorFontStyle::Oblique(-20.0, -20.0), neg_req)
                < style_distance(AuthorFontStyle::Oblique(-8.0, -8.0), neg_req)
        );

        // Weight 400..=500 prefers ascending in [req, 500], then descending < req, then > 500.
        assert!(weight_distance((500.0, 500.0), 450.0) < weight_distance((400.0, 400.0), 450.0));
        assert!(weight_distance((300.0, 300.0), 450.0) < weight_distance((600.0, 600.0), 450.0));
        // Weight < 400 prefers lighter before heavier.
        assert!(weight_distance((200.0, 200.0), 300.0) < weight_distance((400.0, 400.0), 300.0));
        // Weight > 500 prefers heavier before lighter.
        assert!(weight_distance((800.0, 800.0), 700.0) < weight_distance((600.0, 600.0), 700.0));
        assert_eq!(weight_distance((300.0, 700.0), 500.0), (0, 0));

        // Later declaration wins ties (Reverse(idx)).
        let earlier = face(
            1,
            "Tie",
            AuthorFontState::Loaded {
                blob: blob_of(LATO),
                index: 0,
            },
        );
        let later = face(
            2,
            "Tie",
            AuthorFontState::Loaded {
                blob: blob_of(AHEM),
                index: 0,
            },
        );
        let set = font_set(1, vec![earlier, later]);
        let mut fonts = FontContext::new_test_fonts();
        let mut shaper = ShapeContext::new();
        let fams = [FontFamily::Named("Tie".into())];
        let shaped = fonts.with_document_fonts(Some(set), |fonts| {
            shape_text(
                &mut shaper,
                fonts,
                &fams,
                "iiii",
                20.0,
                Attributes::default(),
            )
        });
        assert!((total_advance(&shaped) - 80.0).abs() < 0.01);
    }

    #[test]
    fn unicode_range_filtering_and_control_characters() {
        let mut ranged = face(42, "Ranged", AuthorFontState::Unloaded);
        ranged.unicode_ranges = vec![AuthorUnicodeRange {
            start: 'A' as u32,
            end: 'B' as u32,
        }];
        let unrestricted = face(43, "AnyRange", AuthorFontState::Unloaded);
        let set = font_set(2, vec![ranged, unrestricted]);
        let mut fonts = FontContext::new_test_fonts();
        let mut shaper = ShapeContext::new();
        let fams = [
            FontFamily::Named("Ranged".into()),
            FontFamily::Generic(GenericFamily::SansSerif),
        ];
        let any_fams = [
            FontFamily::Named("AnyRange".into()),
            FontFamily::Generic(GenericFamily::SansSerif),
        ];
        fonts.with_document_fonts(Some(Arc::clone(&set)), |fonts| {
            let _ = shape_text(
                &mut shaper,
                fonts,
                &fams,
                "C\n",
                16.0,
                Attributes::default(),
            );
            let _ = shape_text(
                &mut shaper,
                fonts,
                &any_fams,
                "\n\r",
                16.0,
                Attributes::default(),
            );
        });
        assert!(fonts.take_pending_web_fonts().is_empty());

        fonts.with_document_fonts(Some(set), |fonts| {
            let _ = shape_text(&mut shaper, fonts, &fams, "B", 16.0, Attributes::default());
        });
        assert_eq!(fonts.take_pending_web_fonts(), vec![42]);
    }

    #[test]
    fn author_family_shadows_system_and_preserves_explicit_stack_order() {
        let shadow = face(
            1,
            "lato",
            AuthorFontState::Loaded {
                blob: blob_of(AHEM),
                index: 0,
            },
        );
        let mut first = face(
            2,
            "First",
            AuthorFontState::Loaded {
                blob: blob_of(LATO),
                index: 0,
            },
        );
        first.unicode_ranges = vec![AuthorUnicodeRange {
            start: 'a' as u32,
            end: 'a' as u32,
        }];
        let second = face(
            3,
            "Second",
            AuthorFontState::Loaded {
                blob: blob_of(AHEM),
                index: 0,
            },
        );
        let set = font_set(3, vec![shadow, first, second]);
        let mut fonts = FontContext::new_test_fonts();
        let mut shaper = ShapeContext::new();

        // System Lato shadowed case-insensitively by author Ahem face.
        let shadowed = fonts.with_document_fonts(Some(Arc::clone(&set)), |fonts| {
            shape_text(
                &mut shaper,
                fonts,
                &[FontFamily::Named("Lato".into())],
                "iiii",
                20.0,
                Attributes::default(),
            )
        });
        assert!((total_advance(&shadowed) - 80.0).abs() < 0.01);

        // Missing glyph from `First` must advance to explicit `Second` rather than script fallback.
        let stacked = fonts.with_document_fonts(Some(set), |fonts| {
            shape_text(
                &mut shaper,
                fonts,
                &[
                    FontFamily::Named("First".into()),
                    FontFamily::Named("Second".into()),
                    FontFamily::Generic(GenericFamily::SansSerif),
                ],
                "i",
                20.0,
                Attributes::default(),
            )
        });
        assert!((total_advance(&stacked) - 20.0).abs() < 0.01);
    }

    #[test]
    fn unloaded_face_reports_pending_uncached_and_splits_block_period_runs() {
        let mut unloaded = face(7, "Pending", AuthorFontState::Unloaded);
        unloaded.unicode_ranges = vec![AuthorUnicodeRange {
            start: 'A' as u32,
            end: 'A' as u32,
        }];
        let unloaded_set = font_set(4, vec![unloaded]);
        let mut fonts = FontContext::new_test_fonts();
        let mut shaper = ShapeContext::new();
        let fams = [
            FontFamily::Named("Pending".into()),
            FontFamily::Generic(GenericFamily::SansSerif),
        ];

        for _ in 0..2 {
            let shaped = fonts.with_document_fonts(Some(Arc::clone(&unloaded_set)), |fonts| {
                shape_text(&mut shaper, fonts, &fams, "AB", 16.0, Attributes::default())
            });
            assert_eq!(fonts.take_pending_web_fonts(), vec![7]);
            let flags: Vec<bool> = shaped
                .runs
                .iter()
                .map(|r| shaped.fonts[r.font_index].is_loading_fallback)
                .collect();
            assert_eq!(flags, vec![true, false]);
        }

        // Loading in Swap period must not report pending or hide fallback glyphs.
        let mut swap = face(7, "Pending", AuthorFontState::Loading);
        swap.display_period = AuthorFontDisplayPeriod::Swap;
        let swap_set = font_set(5, vec![swap]);
        let shaped_swap = fonts.with_document_fonts(Some(swap_set), |fonts| {
            shape_text(&mut shaper, fonts, &fams, "AB", 16.0, Attributes::default())
        });
        assert!(fonts.take_pending_web_fonts().is_empty());
        assert!(
            shaped_swap
                .runs
                .iter()
                .all(|r| !shaped_swap.fonts[r.font_index].is_loading_fallback)
        );
    }

    #[test]
    fn document_fonts_id_isolates_shape_cache_without_bumping_generation() {
        let doc_a = font_set(
            6,
            vec![face(
                1,
                "Brand",
                AuthorFontState::Loaded {
                    blob: blob_of(AHEM),
                    index: 0,
                },
            )],
        );
        let doc_b = font_set(
            7,
            vec![face(
                2,
                "Brand",
                AuthorFontState::Loaded {
                    blob: blob_of(LATO),
                    index: 0,
                },
            )],
        );
        let mut fonts = FontContext::new_test_fonts();
        assert_eq!(fonts.document_fonts_id(), 0);
        let gen_before = fonts.generation();
        let mut shaper = ShapeContext::new();
        let fams = [
            FontFamily::Named("Brand".into()),
            FontFamily::Generic(GenericFamily::SansSerif),
        ];
        for _ in 0..2 {
            let a = fonts.with_document_fonts(Some(Arc::clone(&doc_a)), |fonts| {
                assert_eq!(fonts.document_fonts_id(), 6);
                shape_text(
                    &mut shaper,
                    fonts,
                    &fams,
                    "iiii",
                    20.0,
                    Attributes::default(),
                )
            });
            let b = fonts.with_document_fonts(Some(Arc::clone(&doc_b)), |fonts| {
                assert_eq!(fonts.document_fonts_id(), 7);
                shape_text(
                    &mut shaper,
                    fonts,
                    &fams,
                    "iiii",
                    20.0,
                    Attributes::default(),
                )
            });
            assert!((total_advance(&a) - 80.0).abs() < 0.01);
            assert!(total_advance(&b) < 40.0);
        }
        assert_eq!(fonts.generation(), gen_before);
    }

    #[test]
    fn first_loaded_font_skips_unloaded_without_queueing_pending() {
        let loaded = face(
            1,
            "Mixed",
            AuthorFontState::Loaded {
                blob: blob_of(AHEM),
                index: 0,
            },
        );
        let unloaded = face(2, "Mixed", AuthorFontState::Unloaded);
        let set = font_set(8, vec![loaded, unloaded]);
        let mut fonts = FontContext::new_test_fonts();
        let chosen = fonts.with_document_fonts(Some(set), |fonts| {
            let resolved = fonts.resolve_family_stack(&[FontFamily::Named("Mixed".into())]);
            fonts.first_available_font(&resolved, Attributes::default())
        });
        assert!(chosen.is_some());
        assert_eq!(chosen.unwrap().blob.data(), AHEM);
        assert!(fonts.take_pending_web_fonts().is_empty());
    }

    #[test]
    fn first_metric_font_queues_unloaded_and_font_for_char_honors_unicode_range() {
        let unloaded = face(10, "LazyMetric", AuthorFontState::Unloaded);
        let mut no_digits = face(
            11,
            "NoDigits",
            AuthorFontState::Loaded {
                blob: blob_of(AHEM),
                index: 0,
            },
        );
        no_digits.unicode_ranges = vec![
            AuthorUnicodeRange {
                start: 0x0000,
                end: 0x002F,
            },
            AuthorUnicodeRange {
                start: 0x003A,
                end: 0x007F,
            },
        ];
        let fallback_digits = face(
            12,
            "FallbackDigits",
            AuthorFontState::Loaded {
                blob: blob_of(LATO),
                index: 0,
            },
        );
        let set = font_set(9, vec![unloaded, no_digits, fallback_digits]);
        let mut fonts = FontContext::new_test_fonts();
        fonts.with_document_fonts(Some(set), |fonts| {
            // Not loaded yet, the standard font is the one measured with, as
            // for a system family that isn't there.
            let lazy = fonts.resolve_family_stack(&[FontFamily::Named("LazyMetric".into())]);
            let missing = fonts.resolve_family_stack(&[FontFamily::Named("Missing".into())]);
            let standard = fonts
                .first_available_font_for_metrics(&missing, Attributes::default())
                .expect("the standard font");
            assert!(fonts.take_pending_web_fonts().is_empty());
            let metrics = fonts
                .first_available_font_for_metrics(&lazy, Attributes::default())
                .expect("the standard font");
            assert_eq!(metrics.family, standard.family);
            assert_eq!(fonts.take_pending_web_fonts(), vec![10]);

            let stack = fonts.resolve_family_stack(&[
                FontFamily::Named("NoDigits".into()),
                FontFamily::Named("FallbackDigits".into()),
            ]);
            // `NoDigits` covers space (U+0020) -> first available font is Ahem.
            let first = fonts
                .first_available_font_for_metrics(&stack, Attributes::default())
                .expect("NoDigits covers space");
            assert_eq!(first.blob.data(), AHEM);
            // `NoDigits` excludes `'0'` (U+0030) -> `'0'` resolves to `FallbackDigits` (Lato).
            let zero = fonts
                .font_for_char_in_families(&stack, Attributes::default(), '0')
                .expect("FallbackDigits covers '0'");
            assert_eq!(zero.blob.data(), LATO);
            // Neither covers `'水'` (U+6C34) (NoDigits excludes it; Lato lacks U+6C34) -> None.
            assert!(
                fonts
                    .font_for_char_in_families(&stack, Attributes::default(), '\u{6C34}')
                    .is_none()
            );
        });
    }

    /// A document with an `@font-face`, used or not, finds the fonts of a
    /// list as one without does: a family that isn't there leaves its turn
    /// to the next one, not to the standard font, which comes once, last
    /// (Blink's `FontFallbackList`).
    #[test]
    fn a_missing_family_leaves_its_turn_to_the_next_beside_author_fonts() {
        let named = |name: &str| FontFamily::Named(name.into());
        let mut fonts = FontContext::new_test_fonts();
        let lists = [
            vec![named("Missing"), named("Ahem")],
            vec![named("Missing"), named("Missing too"), named("Ahem")],
            vec![named("Ahem"), named("Missing")],
            vec![
                named("Missing"),
                FontFamily::Generic(GenericFamily::SansSerif),
                named("Ahem"),
            ],
            vec![named("Missing")],
        ];
        let without: Vec<_> = lists
            .iter()
            .map(|list| fonts.resolve_family_stack(list))
            .collect();
        let ahem = fonts.resolve_families_direct(&[named("Ahem")])[0];
        let standard = without[4][0];
        assert_ne!(ahem, standard);
        assert_eq!(without[0], [ahem, standard]);

        let set = font_set(
            13,
            vec![face(
                20,
                "Brand",
                AuthorFontState::Loaded {
                    blob: blob_of(LATO),
                    index: 0,
                },
            )],
        );
        let brand = set.family_id("brand").expect("the set's own family");
        fonts.with_document_fonts(Some(set), |fonts| {
            for (list, without) in lists.iter().zip(&without) {
                assert_eq!(&fonts.resolve_family_stack(list), without, "{list:?}");
            }
            // The author's, in its place in the list, each family once.
            assert_eq!(
                fonts.resolve_family_stack(&[
                    named("Missing"),
                    named("BRAND"),
                    named("Ahem"),
                    named("brand"),
                    named("Ahem"),
                ]),
                [brand, ahem, standard]
            );
        });
    }

    #[test]
    fn local_unique_name_lookup_and_served_fonts_bounds_and_caching() {
        let lato_names = extract_unique_font_names(LATO);
        assert!(lato_names.iter().any(|(name, _)| name == "lato-medium"));
        assert!(extract_unique_font_names(b"not a font").is_empty());

        let mut fonts = FontContext::new_test_fonts();
        assert!(fonts.lookup_local_font("AHEM").is_some());
        assert!(fonts.lookup_local_font("lato-medium").is_some());
        assert!(fonts.lookup_local_font("").is_none());
        assert!(
            fonts
                .lookup_local_font("definitely-not-installed")
                .is_none()
        );
        let too_long = "a".repeat(FONT_UNIQUE_NAME_MAX_BYTES + 1);
        assert!(fonts.lookup_local_font(&too_long).is_none());

        struct CountingService(Arc<AtomicUsize>);
        impl FontDataService for CountingService {
            fn family(&mut self, _family: u32) -> Option<FontFamilyFaces> {
                None
            }
            fn fallback(
                &mut self,
                _script: [u8; 4],
                _language: Option<gfx::HanLanguage>,
            ) -> Vec<u32> {
                Vec::new()
            }
            fn files(&mut self, _files: &[u32]) -> Vec<Option<FontFileBytes>> {
                Vec::new()
            }
            fn unique_name(&mut self, _name: &str) -> Option<(u32, u32)> {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "test asserts at most a single unique_name lookup"
                )]
                self.0.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let names = FontNames {
            names: Vec::new(),
            generics: Default::default(),
            families: 0,
        };
        let mut served = ServedFonts::new(names, Box::new(CountingService(Arc::clone(&calls))));
        assert!(served.unique_name("").is_none());
        assert!(served.unique_name(&too_long).is_none());
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert!(served.unique_name("MissingFace").is_none());
        assert!(served.unique_name("missingface").is_none());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn match_font_faces_ranks_dedups_and_shaping_skips_loaded_in_failure_period() {
        let mut timed_out = face(
            10,
            "TimedOut",
            AuthorFontState::Loaded {
                blob: blob_of(AHEM),
                index: 0,
            },
        );
        timed_out.display_period = AuthorFontDisplayPeriod::Failure;
        let failed = face(11, "Errored", AuthorFontState::Failed);
        let mut regular = face(12, "Ranked", AuthorFontState::Unloaded);
        regular.weight = Some((400.0, 400.0));
        let mut bold = face(13, "Ranked", AuthorFontState::Unloaded);
        bold.weight = Some((700.0, 700.0));
        bold.unicode_ranges = vec![AuthorUnicodeRange {
            start: 'A' as u32,
            end: 'Z' as u32,
        }];
        let set = font_set(99, vec![timed_out, failed, regular, bold]);

        // `match_font_faces` keeps Loaded-in-Failure and Failed faces and deduplicates
        // repeated code points in encounter order.
        assert_eq!(
            set.match_font_faces(&["TimedOut"], Attributes::default(), "aaa"),
            vec![10]
        );
        assert_eq!(
            set.match_font_faces(&["Errored"], Attributes::default(), "a"),
            vec![11]
        );
        let bold_attrs = Attributes {
            weight: fontique::FontWeight::BOLD,
            ..Attributes::default()
        };
        assert_eq!(
            set.match_font_faces(&["Ranked"], bold_attrs, "AB"),
            vec![13]
        );
        assert_eq!(
            set.match_font_faces(&["Ranked"], bold_attrs, "AaA"),
            vec![13, 12]
        );
        assert!(
            set.match_font_faces(&["Unknown"], Attributes::default(), "a")
                .is_empty()
        );

        // Shaping must skip a `Loaded` face whose display period is `Failure`.
        let mut fonts = FontContext::new_test_fonts();
        let mut shaper = ShapeContext::new();
        let fams = [
            FontFamily::Named("TimedOut".into()),
            FontFamily::Generic(GenericFamily::SansSerif),
        ];
        let fallback_only = [FontFamily::Generic(GenericFamily::SansSerif)];
        let shaped = fonts.with_document_fonts(Some(set), |fonts| {
            shape_text(
                &mut shaper,
                fonts,
                &fams,
                "iiii",
                20.0,
                Attributes::default(),
            )
        });
        let baseline = shape_text(
            &mut shaper,
            &mut fonts,
            &fallback_only,
            "iiii",
            20.0,
            Attributes::default(),
        );
        assert!((total_advance(&shaped) - total_advance(&baseline)).abs() < 0.01);
    }
}
