//! Fonts, Unicode text analysis, OpenType shaping, shaping caches, and
//! single-line text layout (`//third_party/blink/renderer/platform/fonts/`).

#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

pub mod analysis;
pub mod document_fonts;
pub mod font_families;
pub mod font_service;
pub mod fonts;
mod han;
pub mod ink;
pub mod line;
pub mod shape;
pub mod web_font;

pub use analysis::{
    AnalysisOptions, AnalysisRun, Analyzer, BaseDirection, BidiAnalysis, CharFlags, LineBreakRule,
    TextAnalysis, next_grapheme_boundary, next_word_boundary, prev_grapheme_boundary,
    prev_word_boundary, reorder_visual,
};
pub use document_fonts::{
    AuthorFontDisplayPeriod, AuthorFontFace, AuthorFontState, AuthorFontStyle, AuthorUnicodeRange,
    DocumentFontSet,
};
pub use font_families::{FamilyLookup, FamilyName, FontFallbackMap, FontFamily, GenericFamily};
pub use font_service::{
    FONT_FILES_PER_CALL, FONT_UNIQUE_NAME_MAX_BYTES, FaceStyle, FontDataService, FontFace,
    FontFamilyFaces, FontFileBytes, FontNames, ServedFonts, SystemFontManager,
};
pub use fontique::{
    Attributes, Blob, FamilyId, FontInfoOverride, FontStyle, FontWeight, FontWidth, Script,
    Synthesis,
};
pub use fonts::{
    AHEM, FontContext, LATO, ScaledMetrics, SelectedFont, SystemFonts, font_has_usable_em,
    gfx_font_metrics, needs_synthetic_bold, scaled_metrics, selected_font_glyph_advance,
    selected_font_metrics,
};
pub use ink::{GlyphInk, InkBounds, StrikeInk};
pub use line::{LineRun, ShapedLine, shape_line, shape_line_ranged};
pub use shape::{
    Cluster, ClusterPosition, Clusters, FontFeature, GlyphSpan, GlyphsKeepingLine, LineRoom,
    PlainCluster, PlainEnd, PlainStretch, RunParts, RunSpacing, RunStart, ShapeContext, ShapeInput,
    ShapeStats, ShapeStyle, ShapedGlyph, ShapedRun, ShapedText, SpanCluster, Stretch, StretchPlace,
    StyleRange, sums_apart,
};
pub use web_font::{
    DecodedWebFont, MAX_WEB_FONT_COLLECTION_FACES, MAX_WEB_FONT_INPUT_BYTES,
    MAX_WEB_FONT_OUTPUT_BYTES, MAX_WEB_FONT_TABLES, WebFontError, WebFontFormat, decode_web_font,
};
