//! Layout/paragraph-level shaping cache.
//!
//! Keeps the `Arc<ShapedText>` produced for a paragraph keyed by its text,
//! scale, coalesced shaping-relevant styles, out-of-flow split points, and
//! Unicode analysis. Layouts that differ only in paint or line-breaking styles
//! (color, decorations, line-height, alignment) reuse the cached
//! `Arc<ShapedText>` directly without re-shaping or copying.

use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::Arc;

use fontique::{FamilyId, FontStyle};
use rustc_hash::FxHashMap;

use crate::analysis::{CharInfo, TextAnalysis};

use super::words::Words;
use super::{FontFeature, ShapeInput, ShapeStyle, ShapedText};

/// Maximum cumulative characters kept before clearing the layout shaping cache.
const CHARACTERS: usize = 1 << 18;

/// Maximum distinct font-selection style keys before clearing IDs and words.
const FONT_STYLES: usize = 1 << 12;

/// Cached shaped paragraphs and stable font-style IDs for the word cache.
#[derive(Default)]
pub(crate) struct ShapeCache {
    entries: FxHashMap<u64, Vec<Entry>>,
    characters: usize,
    pub(crate) reused: usize,
    font_styles: FxHashMap<FontStyleKey, u32>,
}

/// Subset of a style read by font selection (`families`, `width`, `weight`,
/// `style`).
#[derive(PartialEq, Eq, Hash)]
struct FontStyleKey {
    families: Vec<FamilyId>,
    width: u32,
    weight: u32,
    style: (u8, u32),
}

fn encode_font_style(style: FontStyle) -> (u8, u32) {
    match style {
        FontStyle::Normal => (0, 0),
        FontStyle::Italic => (1, 0),
        FontStyle::Oblique(None) => (2, 0),
        FontStyle::Oblique(Some(angle)) => (3, angle.to_bits()),
    }
}

/// All shaping-relevant properties of a style run.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct RunStyle {
    families: Vec<FamilyId>,
    font_size: u32,
    font_width: u32,
    font_style: (u8, u32),
    font_weight: u32,
    variations: Vec<([u8; 4], u32)>,
    features: Vec<FontFeature>,
    language: Option<Box<str>>,
    letter_spacing: u32,
    word_spacing: u32,
}

impl RunStyle {
    pub(crate) fn of(style: &ShapeStyle<'_>) -> Self {
        Self {
            families: style.families.to_vec(),
            font_size: style.font_size.to_bits(),
            font_width: style.font_width.ratio().to_bits(),
            font_style: encode_font_style(style.font_style),
            font_weight: style.font_weight.value().to_bits(),
            variations: style
                .variations
                .iter()
                .map(|v| (v.tag, v.value.to_bits()))
                .collect(),
            features: style.features.to_vec(),
            language: style.language.map(Box::from),
            letter_spacing: style.letter_spacing.to_bits(),
            word_spacing: style.word_spacing.to_bits(),
        }
    }
}

struct Entry {
    text: Box<str>,
    scale: u32,
    runs: Vec<(usize, RunStyle)>,
    out_of_flow_boxes: Vec<usize>,
    chars: Vec<CharInfo>,
    paragraph_level: u8,
    produce_unsafe_to_concat: bool,
    shaped: Arc<ShapedText>,
}

pub(crate) struct CacheKey<'a> {
    text: &'a str,
    scale: u32,
    runs: Vec<(usize, RunStyle)>,
    out_of_flow_boxes: &'a [usize],
    analysis: &'a TextAnalysis,
    produce_unsafe_to_concat: bool,
    hash: u64,
}

impl<'a> CacheKey<'a> {
    pub(crate) fn new(
        input: &ShapeInput<'a>,
        analysis: &'a TextAnalysis,
        hasher: &impl BuildHasher,
    ) -> Self {
        let run_styles: Vec<RunStyle> = input.styles.iter().map(RunStyle::of).collect();
        let mut runs: Vec<(usize, RunStyle)> = Vec::new();
        let char_count = analysis.chars.len();
        if input.char_style_indices.is_empty() {
            if let Some(first) = run_styles.first()
                && char_count > 0
            {
                runs.push((char_count, first.clone()));
            }
        } else {
            for (i, &style_index) in input.char_style_indices.iter().take(char_count).enumerate() {
                let idx = usize::try_from(style_index)
                    .ok()
                    .filter(|&k| k < run_styles.len())
                    .unwrap_or(0);
                let style = &run_styles[idx];
                let end_next = i.saturating_add(1);
                match runs.last_mut() {
                    Some((end, last)) if last == style => *end = end_next,
                    _ => runs.push((end_next, style.clone())),
                }
            }
        }

        let scale_bits = input.scale.to_bits();
        let mut state = hasher.build_hasher();
        input.text.hash(&mut state);
        scale_bits.hash(&mut state);
        input.out_of_flow_boxes.hash(&mut state);
        analysis.paragraph_level.hash(&mut state);
        input.produce_unsafe_to_concat.hash(&mut state);
        for (end, style) in &runs {
            end.hash(&mut state);
            style.families.hash(&mut state);
            style.font_size.hash(&mut state);
            style.font_weight.hash(&mut state);
        }

        Self {
            text: input.text,
            scale: scale_bits,
            runs,
            out_of_flow_boxes: input.out_of_flow_boxes,
            analysis,
            produce_unsafe_to_concat: input.produce_unsafe_to_concat,
            hash: state.finish(),
        }
    }
}

impl Entry {
    fn matches(&self, key: &CacheKey<'_>) -> bool {
        &*self.text == key.text
            && self.scale == key.scale
            && self.out_of_flow_boxes == key.out_of_flow_boxes
            && self.runs == key.runs
            && self.chars == key.analysis.chars
            && self.paragraph_level == key.analysis.paragraph_level
            && self.produce_unsafe_to_concat == key.produce_unsafe_to_concat
    }
}

impl ShapeCache {
    /// Assigns stable IDs for the font-selection properties of each style,
    /// resetting IDs together with `words` if the cap is exceeded.
    pub(crate) fn font_styles(&mut self, styles: &[ShapeStyle<'_>], words: &mut Words) -> Vec<u32> {
        if self.font_styles.len().saturating_add(styles.len()) > FONT_STYLES {
            self.font_styles.clear();
            words.clear();
        }
        styles
            .iter()
            .map(|style| {
                let key = FontStyleKey {
                    families: style.families.to_vec(),
                    width: style.font_width.ratio().to_bits(),
                    weight: style.font_weight.value().to_bits(),
                    style: encode_font_style(style.font_style),
                };
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "font_styles.len() <= FONT_STYLES (4096) fits in u32"
                )]
                let next = self.font_styles.len() as u32;
                *self.font_styles.entry(key).or_insert(next)
            })
            .collect()
    }

    pub(crate) fn clear(&mut self, words: &mut Words) {
        self.entries.clear();
        self.characters = 0;
        self.font_styles.clear();
        words.clear();
    }

    pub(crate) fn hasher(&self) -> &impl BuildHasher {
        self.entries.hasher()
    }

    pub(crate) fn get(&self, key: &CacheKey<'_>) -> Option<&Arc<ShapedText>> {
        self.entries
            .get(&key.hash)?
            .iter()
            .find(|entry| entry.matches(key))
            .map(|entry| &entry.shaped)
    }

    pub(crate) fn insert(&mut self, key: CacheKey<'_>, shaped: Arc<ShapedText>) {
        let char_count = key.analysis.chars.len();
        if self.characters.saturating_add(char_count) > CHARACTERS {
            self.entries.clear();
            self.characters = 0;
        }
        self.characters = self.characters.saturating_add(char_count);
        self.entries.entry(key.hash).or_default().push(Entry {
            text: key.text.into(),
            scale: key.scale,
            runs: key.runs,
            out_of_flow_boxes: key.out_of_flow_boxes.to_vec(),
            chars: key.analysis.chars.clone(),
            paragraph_level: key.analysis.paragraph_level,
            produce_unsafe_to_concat: key.produce_unsafe_to_concat,
            shaped,
        });
    }
}

/// Checks whether two shaped texts are bit-for-bit equivalent (ignoring
/// pointer identity of font byte blobs if they hold identical font bytes).
#[cfg(debug_assertions)]
pub(crate) fn same_shaping(a: &ShapedText, b: &ShapedText) -> bool {
    a.runs == b.runs
        && a.clusters == b.clusters
        && a.glyphs == b.glyphs
        && a.normalized_coords == b.normalized_coords
        && a.analysis == b.analysis
        && a.has_safe_to_concat_flags == b.has_safe_to_concat_flags
        && a.fonts.len() == b.fonts.len()
        && a.fonts.iter().zip(&b.fonts).all(|(fa, fb)| {
            let (ba, bb) = (fa.blob.data(), fb.blob.data());
            fa.index == fb.index
                && fa.synthesis == fb.synthesis
                && (std::ptr::eq(ba, bb) || ba == bb)
        })
}
