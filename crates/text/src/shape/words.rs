//! Word-level shaping cache (Gecko's `gfxShapedWord` / WebKit's `WidthCache`).
//!
//! Splits LTR segments on spaces (`' '`) and inline objects (`'\u{FFFC}'`) at
//! grapheme boundaries, caches shaped words by `(options_id, word_text,
//! font_style_id)`, and inspects each font's GSUB/GPOS/`kern` tables via
//! [`space_reach`] so words whose glyphs interact with an adjacent space are
//! transparently reshaped together as one run.

use std::hash::{BuildHasher, Hash, Hasher};
use std::ops::Range;

use fontique::Script;
use read_fonts::FontRef;
use rustc_hash::{FxBuildHasher, FxHashMap};

use crate::fonts::SelectedFont;

use super::space::{SpaceReach, asks_for_rare_features, space_reach};
use super::{FontFeature, HarfGlyph, ShapeStyle};

/// Longest word cached (in Unicode scalar values); longer words rarely repeat.
pub(crate) const MAX_WORD_CHARS: usize = 32;

/// Maximum cached words before resetting the cache.
const MAX_WORDS: usize = 1 << 15;

/// Maximum distinct shaping option sets before resetting options + words.
const MAX_OPTIONS: usize = 1 << 12;

/// Cached word shapings keyed by text, the font-style ID of the word's
/// characters (a word is all in one style: segments end where the style
/// does), and shaping options.
pub(crate) struct Words {
    pub(crate) enabled: bool,
    buckets: FxHashMap<u64, Vec<Word>>,
    word_count: usize,
    hasher: FxBuildHasher,
    options: FxHashMap<OptionsKey, u32>,
    fonts: FxHashMap<(u64, u32), SpaceReach>,
    pub(crate) reused: usize,
    pub(crate) shaped: usize,
    pub(crate) joined: usize,
}

struct Word {
    options: u32,
    text: Box<str>,
    style: u32,
    runs: Box<[WordRun]>,
    glyphs: Box<[HarfGlyph]>,
}

/// One single-font run within a cached shaped word.
pub(crate) struct WordRun {
    pub(crate) font: SelectedFont,
    pub(crate) bytes: usize,
    pub(crate) chars: usize,
    pub(crate) glyphs: Range<usize>,
    pub(crate) coords: Box<[i16]>,
}

#[derive(PartialEq, Eq, Hash)]
struct OptionsKey {
    script: Script,
    is_emoji: bool,
    font_size: u32,
    point_size: u32,
    language: Option<Box<str>>,
    features: Vec<(u32, u16)>,
    variations: Vec<(u32, u32)>,
}

impl Default for Words {
    fn default() -> Self {
        Self {
            enabled: true,
            buckets: FxHashMap::default(),
            word_count: 0,
            hasher: FxBuildHasher,
            options: FxHashMap::default(),
            fonts: FxHashMap::default(),
            reused: 0,
            shaped: 0,
            joined: 0,
        }
    }
}

impl Words {
    /// Whether a segment is eligible for word-by-word shaping before inspecting
    /// its fonts.
    pub(crate) fn may_split(&self, ltr: bool, script: Script, features: &[FontFeature]) -> bool {
        const ARABIC: Script = Script::from_bytes(*b"Arab");
        const SYRIAC: Script = Script::from_bytes(*b"Syrc");
        self.enabled
            && ltr
            && script != ARABIC
            && script != SYRIAC
            && !asks_for_rare_features(features)
    }

    pub(crate) fn options_id(
        &mut self,
        script: Script,
        is_emoji: bool,
        style: &ShapeStyle<'_>,
        scale: f32,
        effective_features: &[FontFeature],
    ) -> u32 {
        let key = OptionsKey {
            script,
            is_emoji,
            font_size: (style.font_size * scale).to_bits(),
            point_size: style.font_size.to_bits(),
            language: style.language.map(Box::from),
            features: effective_features
                .iter()
                .map(|f| (u32::from_be_bytes(f.tag), f.value))
                .collect(),
            variations: style
                .variations
                .iter()
                .map(|v| (u32::from_be_bytes(v.tag), v.value.to_bits()))
                .collect(),
        };
        if let Some(&id) = self.options.get(&key) {
            return id;
        }
        if self.options.len() >= MAX_OPTIONS {
            self.options.clear();
            self.buckets.clear();
            self.word_count = 0;
        }
        #[expect(
            clippy::cast_possible_truncation,
            reason = "self.options.len() < MAX_OPTIONS (4096) fits in u32"
        )]
        let id = self.options.len() as u32;
        self.options.insert(key, id);
        id
    }

    /// Computes (and caches) how far shaping with `font` reaches across a space.
    pub(crate) fn reach(&mut self, font: &SelectedFont) -> &SpaceReach {
        let key = (font.blob.id(), font.index);
        self.fonts.entry(key).or_insert_with(|| {
            FontRef::from_index(font.blob.data(), font.index)
                .map_or(SpaceReach::Across, |face| space_reach(&face))
        })
    }

    /// Returns the previously computed [`SpaceReach`] for `font`, if known.
    pub(crate) fn known_reach(&self, font: &SelectedFont) -> Option<&SpaceReach> {
        self.fonts.get(&(font.blob.id(), font.index))
    }

    fn hash_key(&self, options: u32, text: &str, style: u32) -> u64 {
        let mut state = self.hasher.build_hasher();
        options.hash(&mut state);
        style.hash(&mut state);
        text.hash(&mut state);
        state.finish()
    }

    pub(crate) fn get(
        &self,
        options: u32,
        text: &str,
        style: u32,
    ) -> Option<(&[WordRun], &[HarfGlyph])> {
        let hash = self.hash_key(options, text, style);
        let bucket = self.buckets.get(&hash)?;
        bucket
            .iter()
            .find(|w| w.options == options && w.style == style && &*w.text == text)
            .map(|w| (&*w.runs, &*w.glyphs))
    }

    pub(crate) fn insert(
        &mut self,
        options: u32,
        text: &str,
        style: u32,
        runs: Vec<WordRun>,
        glyphs: &[HarfGlyph],
    ) {
        if self.word_count >= MAX_WORDS {
            self.buckets.clear();
            self.word_count = 0;
        }
        let hash = self.hash_key(options, text, style);
        self.buckets.entry(hash).or_default().push(Word {
            options,
            text: text.into(),
            style,
            runs: runs.into(),
            glyphs: glyphs.into(),
        });
        self.word_count = self.word_count.saturating_add(1);
    }

    pub(crate) fn clear(&mut self) {
        self.buckets.clear();
        self.word_count = 0;
        self.options.clear();
        self.fonts.clear();
    }
}
