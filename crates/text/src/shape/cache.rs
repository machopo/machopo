//! Layout/paragraph-level shaping cache.
//!
//! Keeps the `Arc<ShapedText>` produced for a paragraph keyed by its text,
//! scale, coalesced shaping-relevant styles, out-of-flow split points, and
//! what its Unicode analysis is made from. Layouts that differ only in paint
//! or line-breaking styles (color, decorations, line-height, alignment) reuse
//! the cached `Arc<ShapedText>` directly without re-shaping or copying, and
//! without analyzing the text: the analysis is in the `ShapedText`, and the
//! key holds its inputs rather than its result so that a lookup doesn't need
//! it.

use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::Arc;

use fontique::{FamilyId, FontStyle};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::analysis::{AnalysisOptions, LineBreakRule};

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

    /// Whether this is what [`Self::of`] makes of `style`, without making it.
    fn is(&self, style: &ShapeStyle<'_>) -> bool {
        // Every field by name: one added to the struct doesn't compile until
        // it is compared here.
        let Self {
            families,
            font_size,
            font_width,
            font_style,
            font_weight,
            variations,
            features,
            language,
            letter_spacing,
            word_spacing,
        } = self;
        **families == *style.families
            && *font_size == style.font_size.to_bits()
            && *font_width == style.font_width.ratio().to_bits()
            && *font_style == encode_font_style(style.font_style)
            && *font_weight == style.font_weight.value().to_bits()
            && variations.len() == style.variations.len()
            && variations
                .iter()
                .zip(style.variations)
                .all(|(kept, v)| kept.0 == v.tag && kept.1 == v.value.to_bits())
            && **features == *style.features
            && language.as_deref() == style.language
            && *letter_spacing == style.letter_spacing.to_bits()
            && *word_spacing == style.word_spacing.to_bits()
    }
}

struct Entry {
    text: Box<str>,
    scale: u32,
    runs: Vec<(usize, RunStyle)>,
    out_of_flow_boxes: Vec<usize>,
    analysis: AnalysisOptions,
    char_line_breaks: Box<[LineBreakRule]>,
    produce_unsafe_to_concat: bool,
    shaped: Arc<ShapedText>,
}

/// What a text's shaping follows from: the text, the styles of its runs, and
/// everything its analysis is made from (the text again, `analysis` and
/// `char_line_breaks`). Borrowed from the input, so that looking a text up
/// copies no style.
pub(crate) struct CacheKey<'a> {
    text: &'a str,
    scale: u32,
    styles: &'a [ShapeStyle<'a>],
    /// Where each run of one style ends, in characters, and the index in
    /// `styles` of a style it has. Neighbors never have styles alike.
    runs: SmallVec<[(usize, usize); 4]>,
    out_of_flow_boxes: &'a [usize],
    analysis: AnalysisOptions,
    char_line_breaks: &'a [LineBreakRule],
    produce_unsafe_to_concat: bool,
    chars: usize,
    hash: u64,
}

impl<'a> CacheKey<'a> {
    /// `input.styles` must not be empty.
    pub(crate) fn new(
        input: &ShapeInput<'a>,
        char_line_breaks: &'a [LineBreakRule],
        hasher: &impl BuildHasher,
    ) -> Self {
        let chars = input.text.chars().count();
        let mut runs: SmallVec<[(usize, usize); 4]> = SmallVec::new();
        if input.char_style_indices.is_empty() {
            if chars > 0 {
                runs.push((chars, 0));
            }
        } else {
            // The style of the run being read, made once a character under
            // another index has to be compared with it: characters under one
            // index, nearly all of them, compare nothing.
            let mut run_style: Option<RunStyle> = None;
            let mut covered: usize = 0;
            for (i, &style_index) in input.char_style_indices.iter().take(chars).enumerate() {
                covered = i.saturating_add(1);
                let index = usize::try_from(style_index)
                    .ok()
                    .filter(|&k| k < input.styles.len())
                    .unwrap_or(0);
                let Some(&(_, last)) = runs.last() else {
                    runs.push((covered, index));
                    continue;
                };
                if last == index {
                    continue;
                }
                let (Some(last_style), Some(style)) =
                    (input.styles.get(last), input.styles.get(index))
                else {
                    continue;
                };
                if run_style
                    .get_or_insert_with(|| RunStyle::of(last_style))
                    .is(style)
                {
                    continue;
                }
                if let Some(run) = runs.last_mut() {
                    run.0 = i;
                }
                runs.push((covered, index));
                run_style = None;
            }
            if let Some(run) = runs.last_mut() {
                run.0 = covered;
            }
        }

        let scale_bits = input.scale.to_bits();
        let mut state = hasher.build_hasher();
        input.text.hash(&mut state);
        scale_bits.hash(&mut state);
        input.out_of_flow_boxes.hash(&mut state);
        input.analysis.hash(&mut state);
        char_line_breaks.hash(&mut state);
        input.produce_unsafe_to_concat.hash(&mut state);
        for &(end, index) in &runs {
            end.hash(&mut state);
            if let Some(style) = input.styles.get(index) {
                style.families.hash(&mut state);
                style.font_size.to_bits().hash(&mut state);
                style.font_weight.value().to_bits().hash(&mut state);
            }
        }

        Self {
            text: input.text,
            scale: scale_bits,
            styles: input.styles,
            runs,
            out_of_flow_boxes: input.out_of_flow_boxes,
            analysis: input.analysis,
            char_line_breaks,
            produce_unsafe_to_concat: input.produce_unsafe_to_concat,
            chars,
            hash: state.finish(),
        }
    }
}

impl Entry {
    fn matches(&self, key: &CacheKey<'_>) -> bool {
        &*self.text == key.text
            && self.scale == key.scale
            && self.out_of_flow_boxes == key.out_of_flow_boxes
            && self.analysis == key.analysis
            && *self.char_line_breaks == *key.char_line_breaks
            && self.produce_unsafe_to_concat == key.produce_unsafe_to_concat
            && self.runs.len() == key.runs.len()
            && self
                .runs
                .iter()
                .zip(&key.runs)
                .all(|((end, style), &(key_end, index))| {
                    *end == key_end && key.styles.get(index).is_some_and(|s| style.is(s))
                })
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
        let char_count = key.chars;
        if self.characters.saturating_add(char_count) > CHARACTERS {
            self.entries.clear();
            self.characters = 0;
        }
        self.characters = self.characters.saturating_add(char_count);
        self.entries.entry(key.hash).or_default().push(Entry {
            text: key.text.into(),
            scale: key.scale,
            runs: key
                .runs
                .iter()
                .filter_map(|&(end, index)| Some((end, RunStyle::of(key.styles.get(index)?))))
                .collect(),
            out_of_flow_boxes: key.out_of_flow_boxes.to_vec(),
            analysis: key.analysis,
            char_line_breaks: key.char_line_breaks.into(),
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

#[cfg(test)]
mod tests {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::Arc;

    use fontique::FontWeight;

    use super::{CacheKey, ShapeCache};
    use crate::analysis::{AnalysisOptions, BaseDirection, LineBreakRule};
    use crate::shape::{ShapeInput, ShapeStyle, ShapedText};

    /// Every key under one hash: only comparing tells two of them apart,
    /// as it has to when two hashes happen to be one.
    struct OneHash;

    struct Zero;

    impl Hasher for Zero {
        fn finish(&self) -> u64 {
            0
        }

        fn write(&mut self, _: &[u8]) {}
    }

    impl BuildHasher for OneHash {
        type Hasher = Zero;

        fn build_hasher(&self) -> Zero {
            Zero
        }
    }

    #[test]
    fn texts_under_one_hash_are_told_apart() {
        let style = ShapeStyle::new(&[], 20.0);
        let bold = ShapeStyle {
            font_weight: FontWeight::BOLD,
            ..style
        };
        let styles = [style, bold];
        let rules = [LineBreakRule::BreakAll; 7];
        let base = ShapeInput::single("aaa bbb", &style, AnalysisOptions::default());
        // The first, and others each differing from it in one part of the
        // key. The one with styles for its first four characters only comes
        // before the one whose first run is those four.
        let inputs: [(ShapeInput<'_>, &[LineBreakRule]); 11] = [
            (base, &[]),
            (
                ShapeInput {
                    text: "aaa bbc",
                    ..base
                },
                &[],
            ),
            (ShapeInput { scale: 2.0, ..base }, &[]),
            (
                ShapeInput {
                    out_of_flow_boxes: &[3],
                    ..base
                },
                &[],
            ),
            (
                ShapeInput {
                    analysis: AnalysisOptions {
                        base_direction: BaseDirection::Rtl,
                        ..AnalysisOptions::default()
                    },
                    ..base
                },
                &[],
            ),
            (base, &rules),
            (
                ShapeInput {
                    produce_unsafe_to_concat: true,
                    ..base
                },
                &[],
            ),
            (
                ShapeInput {
                    char_style_indices: &[0, 0, 0, 0],
                    ..base
                },
                &[],
            ),
            (
                ShapeInput {
                    styles: &styles,
                    char_style_indices: &[0, 0, 0, 0, 1, 1, 1],
                    ..base
                },
                &[],
            ),
            (
                ShapeInput {
                    styles: &styles,
                    char_style_indices: &[0, 0, 0, 1, 1, 1, 1],
                    ..base
                },
                &[],
            ),
            (
                ShapeInput {
                    styles: &styles[1..],
                    ..base
                },
                &[],
            ),
        ];

        let mut cache = ShapeCache::default();
        let shaped: Vec<Arc<ShapedText>> = inputs
            .iter()
            .map(|_| Arc::new(ShapedText::default()))
            .collect();
        for (index, ((input, rules), shaped)) in inputs.iter().zip(&shaped).enumerate() {
            let key = CacheKey::new(input, rules, &OneHash);
            assert!(cache.get(&key).is_none(), "input {index}");
            cache.insert(key, Arc::clone(shaped));
        }
        for (index, ((input, rules), shaped)) in inputs.iter().zip(&shaped).enumerate() {
            let key = CacheKey::new(input, rules, &OneHash);
            let found = cache.get(&key).expect("it was put in");
            assert!(Arc::ptr_eq(found, shaped), "input {index}");
        }
    }
}
