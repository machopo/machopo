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

/// How many characters of text are shaped or used again before the cache is
/// full: the texts neither shaped nor used since it was last full are dropped
/// then. Up to as many again are kept from before it was last full, so a page
/// of this much text has none of its shaping dropped while it is laid out
/// again.
const CHARACTERS: usize = 1 << 19;

/// Maximum distinct font-selection style keys before clearing IDs and words.
const FONT_STYLES: usize = 1 << 12;

/// Cached shaped paragraphs and stable font-style IDs for the word cache.
///
/// The paragraphs are in two generations: a text is dropped only when the
/// cache has filled twice with it not asked for. Dropping every text when
/// the cache fills would drop the ones a page still lays out, and a page
/// with more text than the cache holds would shape all of it each time.
/// (Blink's `NGShapeCache` stops taking texts when full, and never drops
/// those it has; a long text's shaping stays with its block's
/// `InlineNodeData`.)
#[derive(Default)]
pub(crate) struct ShapeCache {
    /// The texts shaped or used since the cache was last full, of
    /// `characters` characters.
    entries: FxHashMap<u64, Vec<Entry>>,
    /// The texts that were in it when it was last full, less those used
    /// since.
    older: FxHashMap<u64, Vec<Entry>>,
    characters: usize,
    pub(crate) reused: usize,
    font_styles: FxHashMap<FontStyleKey, u32>,
}

/// Subset of a style read by font selection (`families`, `width`, `weight`,
/// `style`). It reads the language too, which a word is kept by anyway
/// (`words.rs`' `OptionsKey`).
#[derive(PartialEq, Eq, Hash)]
struct FontStyleKey {
    doc_fonts_id: u64,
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
    doc_fonts_id: u64,
    text: Box<str>,
    /// How many characters `text` has.
    chars: usize,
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
    doc_fonts_id: u64,
    text: &'a str,
    scale: u32,
    styles: &'a [ShapeStyle<'a>],
    /// Where each run of one style ends, in bytes, and the index in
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
        doc_fonts_id: u64,
        hasher: &impl BuildHasher,
    ) -> Self {
        let chars = input.text.chars().count();
        let mut runs: SmallVec<[(usize, usize); 4]> = SmallVec::new();
        // The style of the run being read, made once a range has to be
        // compared with it: a text in one range compares nothing.
        let mut run_style: Option<RunStyle> = None;
        for (end, index) in input.style_ends() {
            let goes_on = runs.last().is_some_and(|&(_, last)| {
                input
                    .styles
                    .get(last)
                    .zip(input.styles.get(index))
                    .is_some_and(|(last, style)| {
                        run_style
                            .get_or_insert_with(|| RunStyle::of(last))
                            .is(style)
                    })
            });
            if !goes_on {
                runs.push((end, index));
                run_style = None;
            }
            if let Some(run) = runs.last_mut() {
                run.0 = end;
            }
        }

        let scale_bits = input.scale.to_bits();
        let mut state = hasher.build_hasher();
        doc_fonts_id.hash(&mut state);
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
            doc_fonts_id,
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
        self.doc_fonts_id == key.doc_fonts_id
            && &*self.text == key.text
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
    pub(crate) fn font_styles(
        &mut self,
        styles: &[ShapeStyle<'_>],
        doc_fonts_id: u64,
        words: &mut Words,
    ) -> Vec<u32> {
        if self.font_styles.len().saturating_add(styles.len()) > FONT_STYLES {
            self.font_styles.clear();
            words.clear();
        }
        styles
            .iter()
            .map(|style| {
                let key = FontStyleKey {
                    doc_fonts_id,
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
        self.older.clear();
        self.characters = 0;
        self.font_styles.clear();
        words.clear();
    }

    pub(crate) fn hasher(&self) -> &impl BuildHasher {
        self.entries.hasher()
    }

    /// The shaping kept for `key`. One kept from before the cache was last
    /// full is used since, and kept as one shaped now is.
    pub(crate) fn get(&mut self, key: &CacheKey<'_>) -> Option<Arc<ShapedText>> {
        if let Some(entry) = self
            .entries
            .get(&key.hash)
            .and_then(|entries| entries.iter().find(|entry| entry.matches(key)))
        {
            return Some(Arc::clone(&entry.shaped));
        }
        let entries = self.older.get_mut(&key.hash)?;
        let entry = entries.swap_remove(entries.iter().position(|entry| entry.matches(key))?);
        let shaped = Arc::clone(&entry.shaped);
        self.keep(key.hash, entry);
        Some(shaped)
    }

    /// Keeps `entry` among the texts shaped or used since the cache was last
    /// full. When it fills the cache, those are all it keeps: the ones from
    /// before that are dropped.
    fn keep(&mut self, hash: u64, entry: Entry) {
        if self.characters.saturating_add(entry.chars) > CHARACTERS {
            self.older = std::mem::take(&mut self.entries);
            self.characters = 0;
        }
        self.characters = self.characters.saturating_add(entry.chars);
        self.entries.entry(hash).or_default().push(entry);
    }

    pub(crate) fn insert(&mut self, key: CacheKey<'_>, shaped: Arc<ShapedText>) {
        // Skip caching a single entry larger than the entire cache budget;
        // otherwise it would evict every smaller entry and stay pinned until
        // another oversized run arrived.
        if key.chars > CHARACTERS {
            return;
        }
        let entry = Entry {
            doc_fonts_id: key.doc_fonts_id,
            text: key.text.into(),
            chars: key.chars,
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
        };
        self.keep(key.hash, entry);
    }
}

/// Checks whether two shaped texts are bit-for-bit equivalent (ignoring
/// pointer identity of font byte blobs if they hold identical font bytes).
#[cfg(debug_assertions)]
pub(crate) fn same_shaping(a: &ShapedText, b: &ShapedText) -> bool {
    a.runs == b.runs
        && a.glyphs == b.glyphs
        && a.offsets == b.offsets
        && a.normalized_coords == b.normalized_coords
        && a.analysis == b.analysis
        && a.has_safe_to_concat_flags == b.has_safe_to_concat_flags
        && a.fonts.len() == b.fonts.len()
        && a.fonts.iter().zip(&b.fonts).all(|(fa, fb)| {
            let (ba, bb) = (fa.blob.data(), fb.blob.data());
            fa.index == fb.index
                && fa.synthesis == fb.synthesis
                && fa.is_loading_fallback == fb.is_loading_fallback
                && (std::ptr::eq(ba, bb) || ba == bb)
        })
}

#[cfg(test)]
mod tests {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::Arc;

    use fontique::FontWeight;

    use super::{CHARACTERS, CacheKey, ShapeCache};
    use crate::analysis::{AnalysisOptions, BaseDirection, LineBreakRule};
    use crate::shape::{ShapeInput, ShapeStyle, ShapedText, StyleRange};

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

    fn range(start: u32, style: u32) -> StyleRange {
        StyleRange { start, style }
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
        // key.
        let inputs: [(ShapeInput<'_>, &[LineBreakRule]); 10] = [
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
                    styles: &styles,
                    style_ranges: &[range(0, 0), range(4, 1)],
                    ..base
                },
                &[],
            ),
            (
                ShapeInput {
                    styles: &styles,
                    style_ranges: &[range(0, 0), range(3, 1)],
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
            let key = CacheKey::new(input, rules, 0, &OneHash);
            assert!(cache.get(&key).is_none(), "input {index}");
            cache.insert(key, Arc::clone(shaped));
        }
        for (index, ((input, rules), shaped)) in inputs.iter().zip(&shaped).enumerate() {
            let key = CacheKey::new(input, rules, 0, &OneHash);
            let found = cache.get(&key).expect("it was put in");
            assert!(Arc::ptr_eq(&found, shaped), "input {index}");
        }

        // And as well once the cache has filled, and they are from before
        // that: the last first, which isn't the first under the hash.
        for letter in ['x', 'y'] {
            let text = half(letter);
            let input = ShapeInput::single(&text, &style, AnalysisOptions::default());
            let key = CacheKey::new(&input, &[], 0, &OneHash);
            cache.insert(key, Arc::new(ShapedText::default()));
        }
        for (index, ((input, rules), shaped)) in inputs.iter().zip(&shaped).enumerate().rev() {
            let key = CacheKey::new(input, rules, 0, &OneHash);
            let found = cache.get(&key).expect("it was put in");
            assert!(Arc::ptr_eq(&found, shaped), "input {index}, from before");
        }
    }

    /// A cache and whether it has `text`'s shaping, which asking uses.
    fn has(cache: &mut ShapeCache, text: &str) -> bool {
        let style = ShapeStyle::new(&[], 20.0);
        let input = ShapeInput::single(text, &style, AnalysisOptions::default());
        let hasher = cache.hasher();
        let key = CacheKey::new(&input, &[], 0, hasher);
        cache.get(&key).is_some()
    }

    fn put(cache: &mut ShapeCache, text: &str) {
        let style = ShapeStyle::new(&[], 20.0);
        let input = ShapeInput::single(text, &style, AnalysisOptions::default());
        let hasher = cache.hasher();
        let key = CacheKey::new(&input, &[], 0, hasher);
        cache.insert(key, Arc::new(ShapedText::default()));
    }

    /// A text of more than half of what fills the cache: two of them fill
    /// it.
    fn half(letter: char) -> String {
        std::iter::repeat_n(letter, CHARACTERS / 2 + 1).collect()
    }

    #[test]
    fn a_text_used_since_the_cache_was_full_is_kept_when_it_fills_again() {
        let mut cache = ShapeCache::default();
        put(&mut cache, "used");
        put(&mut cache, "unused");
        put(&mut cache, &half('a'));
        // Full: the three are from before it now.
        put(&mut cache, &half('b'));
        assert!(
            has(&mut cache, "used"),
            "dropped when the cache first filled"
        );
        // Not full again for texts this short.
        for text in ["one", "two", "three"] {
            put(&mut cache, text);
        }
        // Full again: what wasn't asked for since the first time goes.
        put(&mut cache, &half('c'));
        assert!(has(&mut cache, "used"), "used, and dropped");
        assert!(
            has(&mut cache, "one"),
            "shaped since it was full, and dropped"
        );
        assert!(
            has(&mut cache, &half('b')),
            "shaped since it was full, and dropped"
        );
        assert!(!has(&mut cache, "unused"), "kept through two fills, unused");
        assert!(
            !has(&mut cache, &half('a')),
            "kept through two fills, unused"
        );
    }

    #[test]
    fn texts_of_just_what_fills_the_cache_don_t_fill_it() {
        let exactly_half =
            |letter| -> String { std::iter::repeat_n(letter, CHARACTERS / 2).collect() };
        let mut cache = ShapeCache::default();
        put(&mut cache, &exactly_half('a'));
        put(&mut cache, &exactly_half('b'));
        // Full with this one: had the two filled it, the first would go now.
        put(&mut cache, &exactly_half('c'));
        assert!(has(&mut cache, &exactly_half('a')));
    }

    #[test]
    fn a_text_used_again_counts_toward_filling_the_cache() {
        let mut cache = ShapeCache::default();
        put(&mut cache, "small");
        put(&mut cache, &half('a'));
        // Full: both are from before it now.
        put(&mut cache, &half('b'));
        // Used again, it fills the cache with the one in it: the cache
        // never holds more than twice what fills it.
        assert!(has(&mut cache, &half('a')));
        assert!(
            has(&mut cache, &half('b')),
            "the one it filled the cache with"
        );
        assert!(
            !has(&mut cache, "small"),
            "kept past a fill by a text used again"
        );
    }

    #[test]
    fn clearing_drops_both_generations() {
        let mut cache = ShapeCache::default();
        let mut words = crate::shape::words::Words::default();
        put(&mut cache, "before");
        put(&mut cache, &half('a'));
        put(&mut cache, &half('b'));
        put(&mut cache, "after");
        cache.clear(&mut words);
        assert!(!has(&mut cache, "before"));
        assert!(!has(&mut cache, "after"));
    }

    #[test]
    fn oversized_single_entry_is_not_cached_and_does_not_evict() {
        let mut cache = ShapeCache::default();
        put(&mut cache, "keep");
        let over: String = std::iter::repeat_n('x', CHARACTERS + 1).collect();
        put(&mut cache, &over);
        assert!(
            !has(&mut cache, &over),
            "single entry larger than CHARACTERS must not be cached"
        );
        assert!(
            has(&mut cache, "keep"),
            "oversized entry must not evict existing cached entries"
        );

        let exact: String = std::iter::repeat_n('y', CHARACTERS).collect();
        put(&mut cache, &exact);
        assert!(
            has(&mut cache, &exact),
            "entry at exact CHARACTERS boundary is still cached"
        );
    }
}
