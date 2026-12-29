//! Specified values: what a declaration says, before the cascade turns it
//! into a computed value.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use base::numerics::{clamp_floor, clamp_round};
use computed_style::{LengthPercentage as ComputedLengthPercentage, StyleColor, srgb_u8};
use cssparser::{Parser, Token, match_ignore_ascii_case};

use crate::calc::{Calc, Kind as CalcKind};
use gfx::Color;

/// Any parse failure: the declaration is invalid and dropped.
pub type ParseResult<'i, T> = Result<T, cssparser::ParseError<'i, ()>>;

fn invalid<'i, T>(input: &Parser<'i, '_>) -> ParseResult<'i, T> {
    Err(input.new_custom_error(()))
}

/// A non-negative `<length>` (a math function of lengths too) in px,
/// outside an element: `em`/`rem` and font-relative units use `font_size`
/// fallback metrics, viewport units use `viewport`.
pub fn parse_length_px<'i>(
    input: &mut Parser<'i, '_>,
    font_size: f32,
    viewport: gfx::SizeF,
) -> ParseResult<'i, f32> {
    parse_length_px_with_metrics(input, RootFontMetrics::fallback(font_size), viewport)
}

/// Like [`parse_length_px`], resolving `em`/`ex`/`cap`/`ch`/`ic`/`lh` and
/// their root variants against `initial_font` (HTML's `sizes` attribute).
pub fn parse_length_px_with_metrics<'i>(
    input: &mut Parser<'i, '_>,
    initial_font: RootFontMetrics,
    viewport: gfx::SizeF,
) -> ParseResult<'i, f32> {
    let length = Length::parse(input, false)?;
    let used = Cell::new(false);
    let rare = RareComputeContext {
        root_font: initial_font,
        cached_font_metrics: Cell::new(Some(initial_font.as_font_relative_metrics())),
        lh_line_height: computed_style::LineHeight::Px(initial_font.lh),
        ..RareComputeContext::plain()
    };
    let cx = ComputeContext {
        font_size: initial_font.font_size,
        parent_font_size: initial_font.font_size,
        root_font_size: initial_font.font_size,
        viewport: Some((viewport, &used)),
        rare: Some(&rare),
        ..ComputeContext::plain(initial_font.font_size)
    };
    // A math function that works out to NaN or an infinity is no size
    // (`calc(0px / 0)`): a source size of it is skipped, as WPT's
    // `parse-a-sizes-attribute` has it, rather than clamped.
    if let Length::Calc(calc) = &length
        && !calc.evaluate(&cx).px.is_finite()
    {
        return Err(input.new_custom_error(()));
    }
    Ok(length.to_px(&cx))
}

/// `<number>`, or a math function of numbers.
pub(crate) fn parse_number<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, f32> {
    if let Ok(value) = input.try_parse(crate::calc::parse_number) {
        return Ok(value);
    }
    Ok(input.expect_number()?)
}

/// `<number>` at least `min`: a number below it is invalid, a math
/// function's result is clamped to it (css-values-4).
pub(crate) fn parse_number_at_least<'i>(
    input: &mut Parser<'i, '_>,
    min: f32,
) -> ParseResult<'i, f32> {
    if let Ok(value) = input.try_parse(crate::calc::parse_number) {
        return Ok(value.max(min));
    }
    let value = input.expect_number()?;
    if value < min {
        return invalid(input);
    }
    Ok(value)
}

/// `<integer>`, or a math function of numbers, rounded to the nearest
/// integer (halves up).
pub(crate) fn parse_integer<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, i32> {
    if let Ok(value) = input.try_parse(crate::calc::parse_number) {
        return Ok(clamp_floor(value + 0.5));
    }
    Ok(input.expect_integer()?)
}

/// Resolved CSS Values 4 font-relative metrics for one concrete font
/// description at its computed `font-size` (`blink::FontMetrics` subset).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontRelativeMetrics {
    /// `1ex` in px (`x_height` if positive, else `0.5 * font_size`).
    pub x_height: f32,
    /// `1cap` in px (`cap_height` if positive, else `ascent` if positive, else `font_size`).
    pub cap_height: f32,
    /// `1ch` in px (`'0'` advance width if mapped, else `0.5 * font_size`).
    pub zero_advance: f32,
    /// `1ic` in px (`'水'` advance width if mapped, else `font_size`).
    pub ideograph_advance: f32,
    /// `line-height: normal` in px (`ascent.round() + descent.round() + leading.round()`,
    /// or `font_size` if no font is available).
    pub normal_line_height: f32,
}

impl FontRelativeMetrics {
    /// CSS Values 4 § 6.1.1 synthetic fallback metrics when no font face is
    /// available (e.g. unit tests without a [`FontMetricsProvider`]).
    pub const fn fallback(font_size: f32) -> Self {
        Self {
            x_height: 0.5 * font_size,
            cap_height: font_size,
            zero_advance: 0.5 * font_size,
            ideograph_advance: font_size,
            normal_line_height: font_size,
        }
    }

    /// Resolves `1lh` in px for `line_height` and `font_size`, using
    /// `self.normal_line_height` when `line_height == LineHeight::Normal`.
    #[inline]
    pub fn line_height_px(&self, line_height: computed_style::LineHeight, font_size: f32) -> f32 {
        match line_height {
            computed_style::LineHeight::Px(px) => px,
            computed_style::LineHeight::Number(n) => {
                computed_style::LineHeight::number_px(n, font_size)
            }
            computed_style::LineHeight::Normal => self.normal_line_height,
        }
    }
}

/// Pure-`Copy` snapshot of the root element's (or initial font's) resolved
/// font-relative metrics (`rem`, `rex`, `rcap`, `rch`, `ric`, `rlh`), carried
/// lock-free in `Environment`, `ParallelShared`, and `MediaEnvironment`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RootFontMetrics {
    pub font_size: f32,
    pub ex: f32,
    pub cap: f32,
    pub ch: f32,
    pub ic: f32,
    pub lh: f32,
    /// `false` when only `font_size` (`rem`) is known and glyph metrics
    /// (`ex`/`cap`/`ch`/`ic`/`lh`) should be lazily resolved via
    /// [`FontMetricsProvider`] on first use.
    pub resolved: bool,
}

impl RootFontMetrics {
    /// Synthetic CSS Values 4 fallback for the initial 16px font.
    pub const INITIAL_FALLBACK: Self = Self::fallback(16.0);

    pub const fn fallback(font_size: f32) -> Self {
        Self {
            font_size,
            ex: 0.5 * font_size,
            cap: font_size,
            ch: 0.5 * font_size,
            ic: font_size,
            lh: font_size,
            resolved: true,
        }
    }

    /// Root font snapshot carrying only `font_size` (`rem`) so pages without
    /// `rex`/`rcap`/`rch`/`ric`/`rlh` never trigger font loading during style.
    pub const fn unresolved(font_size: f32) -> Self {
        Self {
            font_size,
            ex: 0.5 * font_size,
            cap: font_size,
            ch: 0.5 * font_size,
            ic: font_size,
            lh: font_size,
            resolved: false,
        }
    }

    /// Builds [`RootFontMetrics`] from a root (or initial) style's font size,
    /// line height, and resolved [`FontRelativeMetrics`].
    pub fn from_font(
        font_size: f32,
        line_height: computed_style::LineHeight,
        metrics: FontRelativeMetrics,
    ) -> Self {
        Self {
            font_size,
            ex: metrics.x_height,
            cap: metrics.cap_height,
            ch: metrics.zero_advance,
            ic: metrics.ideograph_advance,
            lh: metrics.line_height_px(line_height, font_size),
            resolved: true,
        }
    }

    /// Projects these metrics as [`FontRelativeMetrics`] (for media queries and
    /// `<img sizes>`, where element-relative and root-relative units both use
    /// the initial font).
    pub const fn as_font_relative_metrics(self) -> FontRelativeMetrics {
        FontRelativeMetrics {
            x_height: self.ex,
            cap_height: self.cap,
            zero_advance: self.ch,
            ideograph_advance: self.ic,
            normal_line_height: self.lh,
        }
    }

    /// Bitwise equality (preserving NaN / `-0.0` stability in MPC `Environment`).
    #[inline]
    pub fn bits_eq(self, other: Self) -> bool {
        self.resolved == other.resolved
            && self.font_size.to_bits() == other.font_size.to_bits()
            && self.ex.to_bits() == other.ex.to_bits()
            && self.cap.to_bits() == other.cap.to_bits()
            && self.ch.to_bits() == other.ch.to_bits()
            && self.ic.to_bits() == other.ic.to_bits()
            && self.lh.to_bits() == other.lh.to_bits()
    }
}

/// Narrow font-metrics callback boundary so `css`, `style_resolver`, and
/// `style` remain independent of `text` / `skrifa` / `fontique`.
pub trait FontMetricsProvider {
    /// Returns CSS Values 4 font-relative metrics for `font` (lazily resolved
    /// and cached by the implementor, e.g. `layout::TextContext`).
    fn font_metrics(&mut self, font: &computed_style::FontDescription) -> FontRelativeMetrics;

    /// Monotonic `(font_context_generation, doc_fonts_id)` pair used by
    /// `MatchedPropertiesCache::sync_environment` to invalidate cached styles
    /// when fonts or `@font-face` rules change.
    fn generation(&self) -> (u64, u64) {
        (0, 0)
    }
}

/// Read-through trait object used by [`ComputeContext`] so wrapping a local
/// [`FontMetricsCell`] keeps `ComputeContext<'a>` covariant in a single
/// lifetime `'a`.
pub trait FontMetricsLookup {
    fn lookup_font_metrics(&self, font: &computed_style::FontDescription) -> FontRelativeMetrics;
}

/// Scoped interior-mutable adapter around `&mut dyn FontMetricsProvider`
/// (created on the stack inside a cascade pass and borrowed as
/// `&dyn FontMetricsLookup` by [`ComputeContext`]).
pub struct FontMetricsCell<'p>(RefCell<&'p mut dyn FontMetricsProvider>);

impl<'p> FontMetricsCell<'p> {
    pub fn new(provider: &'p mut dyn FontMetricsProvider) -> Self {
        Self(RefCell::new(provider))
    }

    #[inline]
    pub fn as_lookup(&self) -> &dyn FontMetricsLookup {
        self
    }
}

impl FontMetricsLookup for FontMetricsCell<'_> {
    fn lookup_font_metrics(&self, font: &computed_style::FontDescription) -> FontRelativeMetrics {
        self.0.borrow_mut().font_metrics(font)
    }
}

/// Cold font-metric (`ex`/`cap`/`ch`/`ic`/`lh`/`rex`/`rcap`/`rch`/`ric`/`rlh`)
/// and query-container (`cq*`) context for [`ComputeContext`], allocated on the
/// stack only when a declaration block may evaluate those units so the hot
/// [`ComputeContext`] stays 72 bytes and `Sync` when `rare` is `None`.
pub struct RareComputeContext<'a> {
    /// What `rem`/`rex`/`rcap`/`rch`/`ric`/`rlh` mean: the root element's
    /// resolved font metrics (for the root itself during `font-size`, the
    /// initial ones).
    pub root_font: RootFontMetrics,
    /// Root (or initial) font description and line-height used to lazily
    /// populate `root_font` when `!root_font.resolved` and a length resolves
    /// `rex`/`rcap`/`rch`/`ric`/`rlh`.
    pub root_font_source: Option<(
        &'a computed_style::FontDescription,
        computed_style::LineHeight,
    )>,
    /// Override source for `rlh` on `:root` during `line-height` (CSS Values 4
    /// § 6.1.1), where `rex`/`rcap`/`rch`/`ric` resolve against `:root`'s own
    /// font while `rlh` still resolves against the initial font's line-height.
    pub root_lh_source: Option<(
        &'a computed_style::FontDescription,
        computed_style::LineHeight,
    )>,
    /// Per-context cache of lazily resolved `root_font` (returned to the
    /// cascade caller so subsequent elements share the resolved snapshot).
    pub resolved_root_font: Cell<Option<RootFontMetrics>>,
    /// Lazy font-metrics provider (borrowed only when a length resolves
    /// `ex`/`cap`/`ch`/`ic`, or `lh` under `line-height: normal`).
    pub font_metrics: Option<&'a dyn FontMetricsLookup>,
    /// Font description used for element-relative glyph units (`ex`, `cap`,
    /// `ch`, `ic`): `parent.font` during `font-size`, `style.font` afterwards.
    pub font_for_metrics: Option<&'a computed_style::FontDescription>,
    /// Single-slot per-context cache for `font_for_metrics` so multiple glyph
    /// units on one element hit [`FontMetricsProvider`] at most once.
    pub cached_font_metrics: Cell<Option<FontRelativeMetrics>>,
    /// `line-height` and font used for `lh`: `(parent.line_height, parent.font)`
    /// during `font-size` and `line-height`, `(style.line_height, style.font)`
    /// in Pass 2.
    pub lh_line_height: computed_style::LineHeight,
    pub lh_font_for_metrics: Option<&'a computed_style::FontDescription>,
    /// Set when an element font-metric unit (`ex`, `cap`, `ch`, `ic`, or `lh`
    /// under `line-height: normal`) is resolved.
    pub font_metric_used: Option<&'a Cell<bool>>,
    /// Set when `lh` is resolved (even for `Px` or `Number` `line-height`, so
    /// MPC partial hits verify `style.line_height`).
    pub lh_used: Option<&'a Cell<bool>>,
    /// Set when a root font-metric unit (`rex`, `rcap`, `rch`, `ric`, `rlh`) is
    /// resolved.
    pub root_font_metric_used: Option<&'a Cell<bool>>,
    /// Set when a parallel worker without `font_metrics` encounters a local
    /// font-metric lookup (`ex`/`cap`/`ch`/`ic`, or `lh` under `normal`) —
    /// including via `var()` expansion — so the worker delegates the node to
    /// the main thread.
    pub needs_font_provider: Option<&'a Cell<bool>>,
    /// Content-box dimensions of the nearest eligible ancestor size query
    /// containers on each axis (`cqw`/`cqi` -> `inline`, `cqh`/`cqb` -> `block`).
    /// `None` on an axis falls back to the small viewport size (marking
    /// `viewport` as used).
    pub container_sizes: ContainerUnitSizes,
    /// Records which container axes were referenced by container-relative
    /// length units (`cqw`, `cqh`, `cqi`, `cqb`, `cqmin`, `cqmax`).
    pub container_units_used: Option<&'a Cell<ContainerUnitAxes>>,
}

impl RareComputeContext<'_> {
    /// Standalone cold context with synthetic fallback root metrics and no
    /// tracking cells or active containers.
    pub const fn plain() -> Self {
        Self {
            root_font: RootFontMetrics::INITIAL_FALLBACK,
            root_font_source: None,
            root_lh_source: None,
            resolved_root_font: Cell::new(None),
            font_metrics: None,
            font_for_metrics: None,
            cached_font_metrics: Cell::new(None),
            lh_line_height: computed_style::LineHeight::Normal,
            lh_font_for_metrics: None,
            font_metric_used: None,
            lh_used: None,
            root_font_metric_used: None,
            needs_font_provider: None,
            container_sizes: ContainerUnitSizes::NONE,
            container_units_used: None,
        }
    }
}

/// What a computed value depends on besides the declaration itself.
pub struct ComputeContext<'a> {
    /// The element's own computed font size: what `em` means everywhere
    /// but in `font-size` itself.
    pub font_size: f32,
    /// What `em` means in `font-size`.
    pub parent_font_size: f32,
    /// What `rem` means: the root element's computed font size (kept inline on
    /// the hot path so `rem` never touches [`RareComputeContext`]).
    pub root_font_size: f32,
    /// The element's resolved `color-scheme` (Blink's `mojom::ColorScheme`),
    /// selecting light vs dark branches of `light-dark()` and system colors.
    pub color_scheme: computed_style::UsedColorScheme,
    /// What `-webkit-link` and `-webkit-activelink` are: the document's.
    pub link_colors: TextLinkColors,
    /// What the system colors (`ButtonFace`...) are: the platform's, from
    /// the browser; outside a document, [`gfx::SystemColors::DEFAULT`].
    pub system_colors: &'a gfx::SystemColors,
    /// What viewport units (`vw`) are of: the frame's viewport in px, and
    /// what to set when one is used (the style then depends on it, Blink's
    /// `ComputedStyle::HasViewportUnits`). `None` outside an element
    /// (canvas), where they are 0.
    pub viewport: Option<(gfx::SizeF, &'a Cell<bool>)>,
    /// Set when an `em` length is resolved against `font_size`, so callers can
    /// tell whether non-inherited values depend on the element's computed
    /// `font-size` (`None` outside non-inherited cascade).
    pub em_used: Option<&'a Cell<bool>>,
    /// Set when a non-inherited property reads `color_scheme` (`light-dark()`
    /// or a scheme-sensitive system color), guarding `MatchedPropertiesCache`
    /// partial hits.
    pub color_scheme_used: Option<&'a Cell<bool>>,
    /// Cold font-metric and query-container context; `None` on the common path
    /// without font-metric or `cq*` units.
    pub rare: Option<&'a RareComputeContext<'a>>,
}

const _: () = assert!(std::mem::size_of::<ComputeContext<'_>>() <= 80);

impl ComputeContext<'_> {
    /// Standalone context with synthetic fallback font metrics, default system
    /// colors, and no tracking cells.
    pub const fn plain(font_size: f32) -> Self {
        Self {
            font_size,
            parent_font_size: font_size,
            root_font_size: RootFontMetrics::INITIAL_FALLBACK.font_size,
            color_scheme: computed_style::UsedColorScheme::Light,
            link_colors: TextLinkColors::DEFAULT,
            system_colors: &gfx::SystemColors::DEFAULT,
            viewport: None,
            em_used: None,
            color_scheme_used: None,
            rare: None,
        }
    }

    /// Reads the element's used color scheme and records the dependency.
    #[inline]
    pub(crate) fn used_color_scheme(&self) -> computed_style::UsedColorScheme {
        if let Some(used) = self.color_scheme_used {
            used.set(true);
        }
        self.color_scheme
    }

    /// Returns the active [`gfx::SystemColors`] table for `self.color_scheme`
    /// and records the color-scheme dependency.
    #[inline]
    pub(crate) fn active_system_colors(&self) -> &gfx::SystemColors {
        match self.used_color_scheme() {
            computed_style::UsedColorScheme::Light => self.system_colors,
            computed_style::UsedColorScheme::Dark => &gfx::SystemColors::DARK,
        }
    }

    /// Lazily resolves [`FontRelativeMetrics`] for `rare.font_for_metrics` and
    /// records `font_metric_used`.
    #[inline]
    pub(crate) fn resolve_font_metrics(&self) -> FontRelativeMetrics {
        let Some(rare) = self.rare else {
            return FontRelativeMetrics::fallback(self.font_size);
        };
        if let Some(used) = rare.font_metric_used {
            used.set(true);
        }
        if let Some(cached) = rare.cached_font_metrics.get() {
            return cached;
        }
        let metrics = match rare.font_for_metrics {
            Some(font) => Self::query_font_metrics(rare, font),
            None => FontRelativeMetrics::fallback(self.font_size),
        };
        rare.cached_font_metrics.set(Some(metrics));
        metrics
    }

    fn query_font_metrics(
        rare: &RareComputeContext<'_>,
        font: &computed_style::FontDescription,
    ) -> FontRelativeMetrics {
        if let Some(provider) = rare.font_metrics {
            provider.lookup_font_metrics(font)
        } else {
            if let Some(needs) = rare.needs_font_provider {
                needs.set(true);
            }
            FontRelativeMetrics::fallback(font.size)
        }
    }

    /// Resolves `1lh` in px against `(rare.lh_line_height, rare.lh_font_for_metrics)`.
    pub(crate) fn resolve_lh(&self) -> f32 {
        let Some(rare) = self.rare else {
            return FontRelativeMetrics::fallback(self.font_size).normal_line_height;
        };
        if let Some(used) = rare.lh_used {
            used.set(true);
        }
        let lh_font_size = rare.lh_font_for_metrics.map_or(self.font_size, |f| f.size);
        match rare.lh_line_height {
            computed_style::LineHeight::Px(px) => px,
            computed_style::LineHeight::Number(n) => {
                computed_style::LineHeight::number_px(n, lh_font_size)
            }
            computed_style::LineHeight::Normal => {
                if let Some(used) = rare.font_metric_used {
                    used.set(true);
                }
                let metrics = match (rare.lh_font_for_metrics, rare.font_for_metrics) {
                    (Some(lh_f), Some(f)) if std::ptr::eq(lh_f, f) => self.resolve_font_metrics(),
                    (Some(lh_f), _) => Self::query_font_metrics(rare, lh_f),
                    (None, _) => {
                        if let Some(cached) = rare.cached_font_metrics.get() {
                            cached
                        } else {
                            FontRelativeMetrics::fallback(lh_font_size)
                        }
                    }
                };
                metrics.normal_line_height
            }
        }
    }

    /// Lazily resolves [`RootFontMetrics`] when `!rare.root_font.resolved`.
    fn resolve_root_font(&self) -> RootFontMetrics {
        let Some(rare) = self.rare else {
            return RootFontMetrics::fallback(self.root_font_size);
        };
        if let Some(used) = rare.root_font_metric_used {
            used.set(true);
        }
        if rare.root_font.resolved {
            return rare.root_font;
        }
        if let Some(cached) = rare.resolved_root_font.get() {
            return cached;
        }
        let resolved = match (rare.font_metrics, rare.root_font_source) {
            (Some(provider), Some((font, line_height))) => {
                let metrics = provider.lookup_font_metrics(font);
                RootFontMetrics::from_font(font.size, line_height, metrics)
            }
            (None, _) => {
                if let Some(needs) = rare.needs_font_provider {
                    needs.set(true);
                }
                rare.root_font
            }
            (Some(_), None) => rare.root_font,
        };
        rare.resolved_root_font.set(Some(resolved));
        resolved
    }

    /// Reads a root font-metric field (`rex`/`rcap`/`rch`/`ric`) and records
    /// `root_font_metric_used`.
    #[inline]
    pub(crate) fn resolve_root_font_metric(
        &self,
        pick: impl FnOnce(&RootFontMetrics) -> f32,
    ) -> f32 {
        let root = self.resolve_root_font();
        pick(&root)
    }

    /// Resolves `1rlh` in px, honoring `root_lh_source` on `:root` during
    /// `line-height` and otherwise reading `resolve_root_font().lh`.
    pub(crate) fn resolve_rlh(&self) -> f32 {
        let Some(rare) = self.rare else {
            return RootFontMetrics::fallback(self.root_font_size).lh;
        };
        if let Some(used) = rare.root_font_metric_used {
            used.set(true);
        }
        if let Some((font, line_height)) = rare.root_lh_source {
            return match line_height {
                computed_style::LineHeight::Px(px) => px,
                computed_style::LineHeight::Number(n) => {
                    computed_style::LineHeight::number_px(n, font.size)
                }
                computed_style::LineHeight::Normal => {
                    Self::query_font_metrics(rare, font).normal_line_height
                }
            };
        }
        self.resolve_root_font().lh
    }
}

/// A document's link colors, which `-webkit-link` and `-webkit-activelink`
/// (the UA stylesheet's links') compute to: its `<body>`'s `link` and
/// `alink`, else the defaults (Blink's `TextLinkColors`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextLinkColors {
    pub link: Color,
    pub active_link: Color,
}

impl TextLinkColors {
    /// Outside a document, and where `<body>` sets none.
    pub const DEFAULT: Self = Self {
        link: Color::from_hex(0x0000ee),
        active_link: Color::from_hex(0xff0000),
    };
}

/// A length unit as written: serialization keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LengthUnit {
    /// `vw`, `vh`, `vmin`, `vmax` and their `s`, `l` and `d` forms (small,
    /// large and dynamic viewports, which are the same on a desktop).
    Viewport(ViewportUnit),
    /// Query container relative length units (`cqw`, `cqh`, `cqi`, `cqb`,
    /// `cqmin`, `cqmax`), kept as flat variants so `LengthUnit` stays 1 byte
    /// via Rust's single-payload-variant niche packing.
    Cqw,
    Cqh,
    Cqi,
    Cqb,
    Cqmin,
    Cqmax,
    Px,
    Em,
    Rem,
    Ex,
    Cap,
    Ch,
    Ic,
    Lh,
    Rex,
    Rcap,
    Rch,
    Ric,
    Rlh,
    In,
    Cm,
    Mm,
    Q,
    Pt,
    Pc,
    /// None: an SVG length written as a plain number, in user units, which
    /// are px (Blink's `CSSPrimitiveValue::UnitType::kUserUnits`).
    Number,
}

const _: () = assert!(std::mem::size_of::<LengthUnit>() == 1);

/// Which side of the viewport a viewport unit is a hundredth of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewportAxis {
    Width,
    Height,
    Min,
    Max,
}

/// One of the 24 viewport length units (`vw`/`vh`/`vi`/`vb`/`vmin`/`vmax` and
/// their `s`/`l`/`d` forms), kept as a 1-byte enum instead of `&'static str` so
/// `LengthUnit` stays 1 byte and `Length`/`LengthPercentage` stay 16 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewportUnit {
    Vw,
    Svw,
    Lvw,
    Dvw,
    Vh,
    Svh,
    Lvh,
    Dvh,
    Vi,
    Svi,
    Lvi,
    Dvi,
    Vb,
    Svb,
    Lvb,
    Dvb,
    Vmin,
    Svmin,
    Lvmin,
    Dvmin,
    Vmax,
    Svmax,
    Lvmax,
    Dvmax,
}

impl ViewportUnit {
    pub fn axis(self) -> ViewportAxis {
        use ViewportAxis::*;
        match self {
            // Horizontal writing mode only: inline axis = width, block axis = height.
            Self::Vw
            | Self::Svw
            | Self::Lvw
            | Self::Dvw
            | Self::Vi
            | Self::Svi
            | Self::Lvi
            | Self::Dvi => Width,
            Self::Vh
            | Self::Svh
            | Self::Lvh
            | Self::Dvh
            | Self::Vb
            | Self::Svb
            | Self::Lvb
            | Self::Dvb => Height,
            Self::Vmin | Self::Svmin | Self::Lvmin | Self::Dvmin => Min,
            Self::Vmax | Self::Svmax | Self::Lvmax | Self::Dvmax => Max,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Vw => "vw",
            Self::Svw => "svw",
            Self::Lvw => "lvw",
            Self::Dvw => "dvw",
            Self::Vh => "vh",
            Self::Svh => "svh",
            Self::Lvh => "lvh",
            Self::Dvh => "dvh",
            Self::Vi => "vi",
            Self::Svi => "svi",
            Self::Lvi => "lvi",
            Self::Dvi => "dvi",
            Self::Vb => "vb",
            Self::Svb => "svb",
            Self::Lvb => "lvb",
            Self::Dvb => "dvb",
            Self::Vmin => "vmin",
            Self::Svmin => "svmin",
            Self::Lvmin => "lvmin",
            Self::Dvmin => "dvmin",
            Self::Vmax => "vmax",
            Self::Svmax => "svmax",
            Self::Lvmax => "lvmax",
            Self::Dvmax => "dvmax",
        }
    }

    fn from_name(unit: &str) -> Option<Self> {
        Some(match_ignore_ascii_case! { unit,
            "vw" => Self::Vw,
            "svw" => Self::Svw,
            "lvw" => Self::Lvw,
            "dvw" => Self::Dvw,
            "vh" => Self::Vh,
            "svh" => Self::Svh,
            "lvh" => Self::Lvh,
            "dvh" => Self::Dvh,
            "vi" => Self::Vi,
            "svi" => Self::Svi,
            "lvi" => Self::Lvi,
            "dvi" => Self::Dvi,
            "vb" => Self::Vb,
            "svb" => Self::Svb,
            "lvb" => Self::Lvb,
            "dvb" => Self::Dvb,
            "vmin" => Self::Vmin,
            "svmin" => Self::Svmin,
            "lvmin" => Self::Lvmin,
            "dvmin" => Self::Dvmin,
            "vmax" => Self::Vmax,
            "svmax" => Self::Svmax,
            "lvmax" => Self::Lvmax,
            "dvmax" => Self::Dvmax,
            _ => return None,
        })
    }
}

/// Bitmask of query container axes referenced by `cq*` length units.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContainerUnitAxes(u8);

impl ContainerUnitAxes {
    pub const NONE: Self = Self(0);
    pub const INLINE: Self = Self(1 << 0);
    pub const BLOCK: Self = Self(1 << 1);
    pub const BOTH: Self = Self(Self::INLINE.0 | Self::BLOCK.0);

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub const fn has_inline(self) -> bool {
        self.0 & Self::INLINE.0 != 0
    }

    #[inline]
    pub const fn has_block(self) -> bool {
        self.0 & Self::BLOCK.0 != 0
    }
}

/// Resolved content-box dimensions of the nearest eligible ancestor size query
/// containers for each axis (`horizontal-tb`: `inline` = width, `block` = height).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ContainerUnitSizes {
    pub inline: Option<f32>,
    pub block: Option<f32>,
}

impl ContainerUnitSizes {
    pub const NONE: Self = Self {
        inline: None,
        block: None,
    };

    #[inline]
    pub fn bits_eq(self, other: Self) -> bool {
        self.inline.map(f32::to_bits) == other.inline.map(f32::to_bits)
            && self.block.map(f32::to_bits) == other.block.map(f32::to_bits)
    }
}

impl LengthUnit {
    pub fn from_name(unit: &str) -> Option<Self> {
        if let Some(viewport) = ViewportUnit::from_name(unit) {
            return Some(Self::Viewport(viewport));
        }
        Some(match_ignore_ascii_case! { unit,
            "px" => Self::Px,
            "em" => Self::Em,
            "rem" => Self::Rem,
            "ex" => Self::Ex,
            "cap" => Self::Cap,
            "ch" => Self::Ch,
            "ic" => Self::Ic,
            "lh" => Self::Lh,
            "rex" => Self::Rex,
            "rcap" => Self::Rcap,
            "rch" => Self::Rch,
            "ric" => Self::Ric,
            "rlh" => Self::Rlh,
            "cqw" => Self::Cqw,
            "cqh" => Self::Cqh,
            "cqi" => Self::Cqi,
            "cqb" => Self::Cqb,
            "cqmin" => Self::Cqmin,
            "cqmax" => Self::Cqmax,
            "in" => Self::In,
            "cm" => Self::Cm,
            "mm" => Self::Mm,
            "q" => Self::Q,
            "pt" => Self::Pt,
            "pc" => Self::Pc,
            _ => return None,
        })
    }

    /// Whether this unit is one of the 6 CSS Conditional 5 container-relative
    /// length units (`cqw`, `cqh`, `cqi`, `cqb`, `cqmin`, `cqmax`).
    #[inline]
    pub const fn is_container_unit(self) -> bool {
        matches!(
            self,
            Self::Cqw | Self::Cqh | Self::Cqi | Self::Cqb | Self::Cqmin | Self::Cqmax
        )
    }

    /// Which query container axes this unit references (`NONE` for non-`cq*`).
    #[inline]
    pub const fn container_axes(self) -> ContainerUnitAxes {
        match self {
            Self::Cqw | Self::Cqi => ContainerUnitAxes::INLINE,
            Self::Cqh | Self::Cqb => ContainerUnitAxes::BLOCK,
            Self::Cqmin | Self::Cqmax => ContainerUnitAxes::BOTH,
            _ => ContainerUnitAxes::NONE,
        }
    }

    /// How many px one of it is, if it is absolute (not relative to a
    /// font).
    pub fn absolute_px(self) -> Option<f32> {
        Some(match self {
            Self::Px | Self::Number => 1.0,
            Self::In => 96.0,
            Self::Cm => 96.0 / 2.54,
            Self::Mm => 96.0 / 25.4,
            Self::Q => 96.0 / 101.6,
            Self::Pt => 96.0 / 72.0,
            Self::Pc => 16.0,
            Self::Em
            | Self::Rem
            | Self::Ex
            | Self::Cap
            | Self::Ch
            | Self::Ic
            | Self::Lh
            | Self::Rex
            | Self::Rcap
            | Self::Rch
            | Self::Ric
            | Self::Rlh
            | Self::Cqw
            | Self::Cqh
            | Self::Cqi
            | Self::Cqb
            | Self::Cqmin
            | Self::Cqmax
            | Self::Viewport(..) => return None,
        })
    }

    /// Whether this unit depends on the element's own font description or
    /// `line-height` (requiring high-priority font/line-height cascade).
    #[inline]
    pub const fn is_local_font_metric(self) -> bool {
        matches!(self, Self::Ex | Self::Cap | Self::Ch | Self::Ic | Self::Lh)
    }

    /// Whether this unit reads [`RareComputeContext`] (local/root font-metric
    /// units or query-container `cq*` units).
    #[inline]
    pub const fn is_rare_unit(self) -> bool {
        matches!(
            self,
            Self::Ex
                | Self::Cap
                | Self::Ch
                | Self::Ic
                | Self::Lh
                | Self::Rex
                | Self::Rcap
                | Self::Rch
                | Self::Ric
                | Self::Rlh
                | Self::Cqw
                | Self::Cqh
                | Self::Cqi
                | Self::Cqb
                | Self::Cqmin
                | Self::Cqmax
        )
    }

    /// Whether this unit is viewport-relative (`vw`, `vh`, `vmin`, `vmax`, ...).
    #[inline]
    pub const fn is_viewport(self) -> bool {
        matches!(self, Self::Viewport(_))
    }

    /// Whether this unit is container-query-relative (`cqw`, `cqh`, ...).
    #[inline]
    pub const fn is_container(self) -> bool {
        matches!(
            self,
            Self::Cqw | Self::Cqh | Self::Cqi | Self::Cqb | Self::Cqmin | Self::Cqmax
        )
    }

    /// Whether this unit is computationally independent per CSS Properties and
    /// Values API Level 1 § 2.4 (absolute units and viewport units; font- and
    /// container-relative units are computationally dependent).
    #[inline]
    pub const fn is_computationally_independent(self) -> bool {
        matches!(
            self,
            Self::Px
                | Self::In
                | Self::Cm
                | Self::Mm
                | Self::Q
                | Self::Pt
                | Self::Pc
                | Self::Number
                | Self::Viewport(_)
        )
    }

    /// The canonical name, lowercase as Chrome serializes it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Px => "px",
            Self::Em => "em",
            Self::Rem => "rem",
            Self::Ex => "ex",
            Self::Cap => "cap",
            Self::Ch => "ch",
            Self::Ic => "ic",
            Self::Lh => "lh",
            Self::Rex => "rex",
            Self::Rcap => "rcap",
            Self::Rch => "rch",
            Self::Ric => "ric",
            Self::Rlh => "rlh",
            Self::In => "in",
            Self::Cm => "cm",
            Self::Mm => "mm",
            Self::Q => "q",
            Self::Pt => "pt",
            Self::Pc => "pc",
            Self::Number => "",
            Self::Viewport(unit) => unit.name(),
            Self::Cqw => "cqw",
            Self::Cqh => "cqh",
            Self::Cqi => "cqi",
            Self::Cqb => "cqb",
            Self::Cqmin => "cqmin",
            Self::Cqmax => "cqmax",
        }
    }
}

/// A length as written (Blink's `CSSNumericLiteralValue` with a length
/// unit): absolute units become px only when computed. Or a math function
/// of lengths (Blink's `CSSMathFunctionValue`).
#[derive(Debug, Clone, PartialEq)]
pub enum Length {
    Dimension { value: f32, unit: LengthUnit },
    Calc(Arc<Calc>),
}

const _: () = assert!(std::mem::size_of::<Length>() == 16);

impl Length {
    /// Whether any length unit within this length satisfies `pred`.
    pub(crate) fn any_unit(&self, pred: fn(LengthUnit) -> bool) -> bool {
        match self {
            Self::Dimension { unit, .. } => pred(*unit),
            Self::Calc(calc) => calc.any_unit(pred),
        }
    }

    pub const fn px(value: f32) -> Self {
        Self::Dimension {
            value,
            unit: LengthUnit::Px,
        }
    }

    /// Whether this is literally `0px` (including bare `0` parsed as `0px`).
    pub(crate) fn is_zero_px(&self) -> bool {
        matches!(
            self,
            Self::Dimension {
                value: 0.0,
                unit: LengthUnit::Px,
            }
        )
    }

    /// In px, as a computed value holds it: within
    /// [`computed_style::clamp_css_length`]'s range (Blink's
    /// `ClampToCSSLengthRange`, as it computes a length).
    pub(crate) fn to_px(&self, cx: &ComputeContext) -> f32 {
        computed_style::clamp_css_length(self.unclamped_px(cx))
    }

    /// In px, before it is clamped: a math function's leaf, which only
    /// the function's result is clamped after.
    pub(crate) fn unclamped_px(&self, cx: &ComputeContext) -> f32 {
        match self {
            Self::Dimension { value: v, unit } => match unit {
                LengthUnit::Em => {
                    if let Some(used) = cx.em_used {
                        used.set(true);
                    }
                    v * cx.font_size
                }
                LengthUnit::Rem => v * cx.root_font_size,
                LengthUnit::Ex => v * cx.resolve_font_metrics().x_height,
                LengthUnit::Cap => v * cx.resolve_font_metrics().cap_height,
                LengthUnit::Ch => v * cx.resolve_font_metrics().zero_advance,
                LengthUnit::Ic => v * cx.resolve_font_metrics().ideograph_advance,
                LengthUnit::Lh => v * cx.resolve_lh(),
                LengthUnit::Rex => v * cx.resolve_root_font_metric(|r| r.ex),
                LengthUnit::Rcap => v * cx.resolve_root_font_metric(|r| r.cap),
                LengthUnit::Rch => v * cx.resolve_root_font_metric(|r| r.ch),
                LengthUnit::Ric => v * cx.resolve_root_font_metric(|r| r.ic),
                LengthUnit::Rlh => v * cx.resolve_rlh(),
                LengthUnit::Viewport(unit) => {
                    let Some((size, used)) = cx.viewport else {
                        return 0.0;
                    };
                    used.set(true);
                    let side = match unit.axis() {
                        ViewportAxis::Width => size.width,
                        ViewportAxis::Height => size.height,
                        ViewportAxis::Min => size.width.min(size.height),
                        ViewportAxis::Max => size.width.max(size.height),
                    };
                    v * side / 100.0
                }
                LengthUnit::Cqw
                | LengthUnit::Cqh
                | LengthUnit::Cqi
                | LengthUnit::Cqb
                | LengthUnit::Cqmin
                | LengthUnit::Cqmax => {
                    let container_sizes = match cx.rare {
                        Some(rare) => {
                            if let Some(used) = rare.container_units_used {
                                used.set(used.get().union(unit.container_axes()));
                            }
                            rare.container_sizes
                        }
                        None => ContainerUnitSizes::NONE,
                    };
                    let fallback_width = || match cx.viewport {
                        Some((size, used)) => {
                            used.set(true);
                            size.width
                        }
                        None => 0.0,
                    };
                    let fallback_height = || match cx.viewport {
                        Some((size, used)) => {
                            used.set(true);
                            size.height
                        }
                        None => 0.0,
                    };
                    // `horizontal-tb`: inline axis is width, block axis is height.
                    let side = match unit {
                        LengthUnit::Cqw | LengthUnit::Cqi => {
                            container_sizes.inline.unwrap_or_else(fallback_width)
                        }
                        LengthUnit::Cqh | LengthUnit::Cqb => {
                            container_sizes.block.unwrap_or_else(fallback_height)
                        }
                        LengthUnit::Cqmin => {
                            let inline = container_sizes.inline.unwrap_or_else(fallback_width);
                            let block = container_sizes.block.unwrap_or_else(fallback_height);
                            inline.min(block)
                        }
                        LengthUnit::Cqmax => {
                            let inline = container_sizes.inline.unwrap_or_else(fallback_width);
                            let block = container_sizes.block.unwrap_or_else(fallback_height);
                            inline.max(block)
                        }
                        _ => unreachable!("matched container unit"),
                    };
                    v * side / 100.0
                }
                unit => v * unit.absolute_px().expect("an absolute unit"),
            },
            Self::Calc(calc) => calc.compute(cx).px,
        }
    }

    pub(crate) fn to_css(&self, dest: &mut String) {
        match self {
            Self::Dimension { value, unit } => {
                write_number(dest, (*value).into());
                dest.push_str(unit.name());
            }
            Self::Calc(calc) => calc.to_css(dest),
        }
    }

    /// `<length>`, negative only if `negative`. A unitless zero is `0px`.
    pub(crate) fn parse<'i>(input: &mut Parser<'i, '_>, negative: bool) -> ParseResult<'i, Self> {
        match LengthPercentage::parse(input, negative)? {
            LengthPercentage::Length(length) => Ok(length),
            LengthPercentage::Percent(_) | LengthPercentage::Calc(_) => invalid(input),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LengthPercentage {
    Length(Length),
    Percent(f32),
    /// A math function with a percentage in it (one of lengths alone is a
    /// `Length`).
    Calc(Arc<Calc>),
}

const _: () = assert!(std::mem::size_of::<LengthPercentage>() == 16);

impl LengthPercentage {
    /// Whether any length unit within this length-percentage satisfies `pred`.
    pub(crate) fn any_unit(&self, pred: fn(LengthUnit) -> bool) -> bool {
        match self {
            Self::Length(length) => length.any_unit(pred),
            Self::Percent(_) => false,
            Self::Calc(calc) => calc.any_unit(pred),
        }
    }

    /// Whether this length-percentage references an element-local font-metric
    /// unit (`ex`, `cap`, `ch`, `ic`, `lh`).
    /// Whether this is literally `0px` (not `0%` or `0em`).
    pub(crate) fn is_zero_px(&self) -> bool {
        matches!(self, Self::Length(length) if length.is_zero_px())
    }

    /// Computed: the length and the percentage each in
    /// [`computed_style::clamp_css_length`]'s range.
    pub(crate) fn compute(&self, cx: &ComputeContext) -> ComputedLengthPercentage {
        use computed_style::clamp_css_length as clamp;
        match self {
            Self::Length(length) => ComputedLengthPercentage::Px(length.to_px(cx)),
            Self::Percent(percent) => ComputedLengthPercentage::Percent(clamp(*percent)),
            Self::Calc(calc) => calc.compute_length_percentage(cx),
        }
    }

    fn is_negative(&self) -> bool {
        match self {
            Self::Length(Length::Dimension { value: v, .. }) | Self::Percent(v) => *v < 0.0,
            // Clamped when computed instead.
            Self::Length(Length::Calc(_)) | Self::Calc(_) => false,
        }
    }

    /// `<length-percentage>`. A unitless zero is a length (`0px`).
    pub(crate) fn parse<'i>(input: &mut Parser<'i, '_>, negative: bool) -> ParseResult<'i, Self> {
        if let Ok(calc) = input.try_parse(|input| {
            let name = input.expect_function()?.clone();
            Calc::parse_function(
                &name,
                input,
                &[CalcKind::Length, CalcKind::Percent, CalcKind::LengthPercent],
                !negative,
            )
        }) {
            return Ok(match calc.kind {
                CalcKind::Length if !calc.contains_percent() => {
                    Self::Length(Length::Calc(Arc::new(calc)))
                }
                _ => Self::Calc(Arc::new(calc)),
            });
        }
        let value = match *input.next()? {
            Token::Dimension {
                value, ref unit, ..
            } => match LengthUnit::from_name(unit) {
                Some(unit) => Self::Length(Length::Dimension {
                    value: finite(value),
                    unit,
                }),
                None => return invalid(input),
            },
            Token::Percentage { unit_value, .. } => Self::Percent(finite(unit_value * 100.0)),
            Token::Number { value: 0.0, .. } => Self::Length(Length::px(0.0)),
            _ => return invalid(input),
        };
        if !negative && value.is_negative() {
            return invalid(input);
        }
        Ok(value)
    }

    /// An SVG property's `<length-percentage> | <number>`: a plain number
    /// is a length in user units (px).
    pub(crate) fn parse_svg<'i>(
        input: &mut Parser<'i, '_>,
        negative: bool,
    ) -> ParseResult<'i, Self> {
        if let Ok(value) = input.try_parse(|i| i.expect_number()) {
            if !negative && value < 0.0 {
                return invalid(input);
            }
            return Ok(Self::Length(Length::Dimension {
                value,
                unit: LengthUnit::Number,
            }));
        }
        Self::parse(input, negative)
    }

    pub(crate) fn to_css(&self, dest: &mut String) {
        match self {
            Self::Length(length) => length.to_css(dest),
            Self::Percent(percent) => {
                write_number(dest, (*percent).into());
                dest.push('%');
            }
            Self::Calc(calc) => calc.to_css(dest),
        }
    }
}

/// `<line-width>` as written: the keywords are serialized as such.
#[derive(Debug, Clone, PartialEq)]
pub enum LineWidth {
    Thin,
    Medium,
    Thick,
    Length(Length),
}

impl LineWidth {
    pub(crate) fn to_px(&self, cx: &ComputeContext) -> f32 {
        match self {
            Self::Thin => 1.0,
            Self::Medium => 3.0,
            Self::Thick => 5.0,
            Self::Length(length) => length.to_px(cx),
        }
    }

    /// As `-webkit-text-stroke-width`, whose keywords are parts of an em
    /// (Blink's `WebkitTextStrokeWidth::ApplyValue`), not px.
    pub(crate) fn to_text_stroke_px(&self, cx: &ComputeContext) -> f32 {
        let em = |value| Length::Dimension {
            value,
            unit: LengthUnit::Em,
        };
        match self {
            Self::Thin => em(1.0 / 48.0).to_px(cx),
            Self::Medium => em(3.0 / 48.0).to_px(cx),
            Self::Thick => em(5.0 / 48.0).to_px(cx),
            Self::Length(length) => length.to_px(cx),
        }
    }

    /// `thin` / `medium` / `thick` or a non-negative length.
    pub(crate) fn parse<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Self> {
        let keyword: ParseResult<'i, Self> = input.try_parse(|i| {
            let location = i.current_source_location();
            let ident = i.expect_ident()?;
            Ok(match_ignore_ascii_case! { ident,
                "thin" => Self::Thin,
                "medium" => Self::Medium,
                "thick" => Self::Thick,
                _ => return Err(location.new_custom_error(())),
            })
        });
        if keyword.is_ok() {
            return keyword;
        }
        match LengthPercentage::parse(input, false)? {
            LengthPercentage::Length(length) => Ok(Self::Length(length)),
            LengthPercentage::Percent(_) | LengthPercentage::Calc(_) => invalid(input),
        }
    }

    pub(crate) fn to_css(&self, dest: &mut String) {
        match self {
            Self::Thin => dest.push_str("thin"),
            Self::Medium => dest.push_str("medium"),
            Self::Thick => dest.push_str("thick"),
            Self::Length(length) => length.to_css(dest),
        }
    }
}

/// A `<color>` or `currentcolor` as written: Chrome keeps a named color's
/// name, collapses resolved legacy sRGB values to `Rgba(Color)`, and keeps
/// non-legacy color spaces, missing (`none`) components, and deferred `calc()`
/// expressions behind `Arc<ExtendedSpecifiedColor>`.
#[derive(Debug, Clone, PartialEq)]
pub enum SpecifiedColor {
    CurrentColor,
    /// A CSS named color, `transparent`, or `-webkit-focus-ring-color`.
    Named(NamedColor),
    /// Legacy hex, `rgb()`, `rgba()`, `hsl()`, `hsla()`, or `hwb()` with no
    /// `none` components or element-dependent `calc()`.
    Rgba(Color),
    /// A system color, which computes to the platform's (Blink's
    /// `StyleColor` keeps the keyword till style resolution, so the same
    /// sheet follows each document's colors).
    System(SystemColor),
    /// Non-legacy color space, legacy color with `none`, or color function
    /// containing preserved `calc()` terms.
    Extended(Arc<crate::color::ExtendedSpecifiedColor>),
}

const _: () = assert!(std::mem::size_of::<SpecifiedColor>() == 16);

impl SpecifiedColor {
    pub(crate) const TRANSPARENT: &str = "transparent";

    pub(crate) fn extended(color: crate::color::ExtendedSpecifiedColor) -> Self {
        Self::Extended(Arc::new(color))
    }

    pub(crate) fn any_unit(&self, pred: fn(LengthUnit) -> bool) -> bool {
        matches!(self, Self::Extended(ext) if ext.any_unit(pred))
    }

    /// Whether computing this color depends on `color-scheme` or platform/link
    /// system colors (`System(_)`, `light-dark(...)`, or nested in `color-mix`/
    /// relative color).
    pub(crate) fn uses_color_scheme(&self) -> bool {
        match self {
            Self::System(_) => true,
            Self::Extended(ext) => ext.uses_color_scheme(),
            Self::CurrentColor | Self::Named(_) | Self::Rgba(_) => false,
        }
    }

    pub(crate) fn compute(&self, cx: &ComputeContext<'_>) -> StyleColor {
        match self {
            Self::CurrentColor => StyleColor::CurrentColor,
            Self::Named(named) => StyleColor::Rgba(named.color()),
            Self::Rgba(color) => StyleColor::Rgba(*color),
            Self::System(SystemColor::WebkitLink) => {
                let color = if cx.used_color_scheme() == computed_style::UsedColorScheme::Dark
                    && cx.link_colors.link == TextLinkColors::DEFAULT.link
                {
                    gfx::SystemColors::DARK.link_text
                } else {
                    cx.link_colors.link
                };
                StyleColor::Rgba(color)
            }
            Self::System(SystemColor::WebkitActiveLink) => {
                let color = if cx.used_color_scheme() == computed_style::UsedColorScheme::Dark
                    && cx.link_colors.active_link == TextLinkColors::DEFAULT.active_link
                {
                    gfx::SystemColors::DARK.active_text
                } else {
                    cx.link_colors.active_link
                };
                StyleColor::Rgba(color)
            }
            Self::System(system) => StyleColor::Rgba(system.color(cx.active_system_colors())),
            Self::Extended(color) => color.compute(cx),
        }
    }

    pub(crate) fn to_css(&self, dest: &mut String) {
        match self {
            Self::CurrentColor => dest.push_str("currentcolor"),
            Self::Named(named) => dest.push_str(named.name()),
            Self::Rgba(color) => write_rgba(dest, *color),
            Self::System(system) => dest.push_str(system.name()),
            Self::Extended(color) => color.to_css(dest),
        }
    }

    /// Whether this specified color uses a legacy sRGB syntax (controls whether
    /// gradient serialization omits `in srgb` vs `in oklab`).
    pub(crate) fn is_legacy(&self) -> bool {
        match self {
            Self::CurrentColor | Self::Named(_) | Self::Rgba(_) | Self::System(_) => true,
            Self::Extended(color) => color.is_legacy(),
        }
    }
}

macro_rules! named_colors {
    ($($variant:ident = ($name:literal, $r:expr, $g:expr, $b:expr, $a:expr),)*) => {
        /// A CSS Color 4 named color, `transparent`, or Chrome's
        /// `-webkit-focus-ring-color`: 1 byte and `Copy`, avoiding per-color
        /// `Arc<str>` allocation.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[repr(u8)]
        pub enum NamedColor {
            $($variant,)*
        }

        impl NamedColor {
            #[cfg(test)]
            const ALL: &'static [Self] = &[$(Self::$variant,)*];

            pub(crate) fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            pub(crate) fn color(self) -> Color {
                match self {
                    $(Self::$variant => Color::rgba($r, $g, $b, $a),)*
                }
            }

            pub(crate) fn from_css_named(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

named_colors! {
    Transparent = ("transparent", 0, 0, 0, 0),
    WebkitFocusRingColor = ("-webkit-focus-ring-color", 16, 16, 16, 255),
    Aliceblue = ("aliceblue", 240, 248, 255, 255),
    Antiquewhite = ("antiquewhite", 250, 235, 215, 255),
    Aqua = ("aqua", 0, 255, 255, 255),
    Aquamarine = ("aquamarine", 127, 255, 212, 255),
    Azure = ("azure", 240, 255, 255, 255),
    Beige = ("beige", 245, 245, 220, 255),
    Bisque = ("bisque", 255, 228, 196, 255),
    Black = ("black", 0, 0, 0, 255),
    Blanchedalmond = ("blanchedalmond", 255, 235, 205, 255),
    Blue = ("blue", 0, 0, 255, 255),
    Blueviolet = ("blueviolet", 138, 43, 226, 255),
    Brown = ("brown", 165, 42, 42, 255),
    Burlywood = ("burlywood", 222, 184, 135, 255),
    Cadetblue = ("cadetblue", 95, 158, 160, 255),
    Chartreuse = ("chartreuse", 127, 255, 0, 255),
    Chocolate = ("chocolate", 210, 105, 30, 255),
    Coral = ("coral", 255, 127, 80, 255),
    Cornflowerblue = ("cornflowerblue", 100, 149, 237, 255),
    Cornsilk = ("cornsilk", 255, 248, 220, 255),
    Crimson = ("crimson", 220, 20, 60, 255),
    Cyan = ("cyan", 0, 255, 255, 255),
    Darkblue = ("darkblue", 0, 0, 139, 255),
    Darkcyan = ("darkcyan", 0, 139, 139, 255),
    Darkgoldenrod = ("darkgoldenrod", 184, 134, 11, 255),
    Darkgray = ("darkgray", 169, 169, 169, 255),
    Darkgreen = ("darkgreen", 0, 100, 0, 255),
    Darkgrey = ("darkgrey", 169, 169, 169, 255),
    Darkkhaki = ("darkkhaki", 189, 183, 107, 255),
    Darkmagenta = ("darkmagenta", 139, 0, 139, 255),
    Darkolivegreen = ("darkolivegreen", 85, 107, 47, 255),
    Darkorange = ("darkorange", 255, 140, 0, 255),
    Darkorchid = ("darkorchid", 153, 50, 204, 255),
    Darkred = ("darkred", 139, 0, 0, 255),
    Darksalmon = ("darksalmon", 233, 150, 122, 255),
    Darkseagreen = ("darkseagreen", 143, 188, 143, 255),
    Darkslateblue = ("darkslateblue", 72, 61, 139, 255),
    Darkslategray = ("darkslategray", 47, 79, 79, 255),
    Darkslategrey = ("darkslategrey", 47, 79, 79, 255),
    Darkturquoise = ("darkturquoise", 0, 206, 209, 255),
    Darkviolet = ("darkviolet", 148, 0, 211, 255),
    Deeppink = ("deeppink", 255, 20, 147, 255),
    Deepskyblue = ("deepskyblue", 0, 191, 255, 255),
    Dimgray = ("dimgray", 105, 105, 105, 255),
    Dimgrey = ("dimgrey", 105, 105, 105, 255),
    Dodgerblue = ("dodgerblue", 30, 144, 255, 255),
    Firebrick = ("firebrick", 178, 34, 34, 255),
    Floralwhite = ("floralwhite", 255, 250, 240, 255),
    Forestgreen = ("forestgreen", 34, 139, 34, 255),
    Fuchsia = ("fuchsia", 255, 0, 255, 255),
    Gainsboro = ("gainsboro", 220, 220, 220, 255),
    Ghostwhite = ("ghostwhite", 248, 248, 255, 255),
    Gold = ("gold", 255, 215, 0, 255),
    Goldenrod = ("goldenrod", 218, 165, 32, 255),
    Gray = ("gray", 128, 128, 128, 255),
    Green = ("green", 0, 128, 0, 255),
    Greenyellow = ("greenyellow", 173, 255, 47, 255),
    Grey = ("grey", 128, 128, 128, 255),
    Honeydew = ("honeydew", 240, 255, 240, 255),
    Hotpink = ("hotpink", 255, 105, 180, 255),
    Indianred = ("indianred", 205, 92, 92, 255),
    Indigo = ("indigo", 75, 0, 130, 255),
    Ivory = ("ivory", 255, 255, 240, 255),
    Khaki = ("khaki", 240, 230, 140, 255),
    Lavender = ("lavender", 230, 230, 250, 255),
    Lavenderblush = ("lavenderblush", 255, 240, 245, 255),
    Lawngreen = ("lawngreen", 124, 252, 0, 255),
    Lemonchiffon = ("lemonchiffon", 255, 250, 205, 255),
    Lightblue = ("lightblue", 173, 216, 230, 255),
    Lightcoral = ("lightcoral", 240, 128, 128, 255),
    Lightcyan = ("lightcyan", 224, 255, 255, 255),
    Lightgoldenrodyellow = ("lightgoldenrodyellow", 250, 250, 210, 255),
    Lightgray = ("lightgray", 211, 211, 211, 255),
    Lightgreen = ("lightgreen", 144, 238, 144, 255),
    Lightgrey = ("lightgrey", 211, 211, 211, 255),
    Lightpink = ("lightpink", 255, 182, 193, 255),
    Lightsalmon = ("lightsalmon", 255, 160, 122, 255),
    Lightseagreen = ("lightseagreen", 32, 178, 170, 255),
    Lightskyblue = ("lightskyblue", 135, 206, 250, 255),
    Lightslategray = ("lightslategray", 119, 136, 153, 255),
    Lightslategrey = ("lightslategrey", 119, 136, 153, 255),
    Lightsteelblue = ("lightsteelblue", 176, 196, 222, 255),
    Lightyellow = ("lightyellow", 255, 255, 224, 255),
    Lime = ("lime", 0, 255, 0, 255),
    Limegreen = ("limegreen", 50, 205, 50, 255),
    Linen = ("linen", 250, 240, 230, 255),
    Magenta = ("magenta", 255, 0, 255, 255),
    Maroon = ("maroon", 128, 0, 0, 255),
    Mediumaquamarine = ("mediumaquamarine", 102, 205, 170, 255),
    Mediumblue = ("mediumblue", 0, 0, 205, 255),
    Mediumorchid = ("mediumorchid", 186, 85, 211, 255),
    Mediumpurple = ("mediumpurple", 147, 112, 219, 255),
    Mediumseagreen = ("mediumseagreen", 60, 179, 113, 255),
    Mediumslateblue = ("mediumslateblue", 123, 104, 238, 255),
    Mediumspringgreen = ("mediumspringgreen", 0, 250, 154, 255),
    Mediumturquoise = ("mediumturquoise", 72, 209, 204, 255),
    Mediumvioletred = ("mediumvioletred", 199, 21, 133, 255),
    Midnightblue = ("midnightblue", 25, 25, 112, 255),
    Mintcream = ("mintcream", 245, 255, 250, 255),
    Mistyrose = ("mistyrose", 255, 228, 225, 255),
    Moccasin = ("moccasin", 255, 228, 181, 255),
    Navajowhite = ("navajowhite", 255, 222, 173, 255),
    Navy = ("navy", 0, 0, 128, 255),
    Oldlace = ("oldlace", 253, 245, 230, 255),
    Olive = ("olive", 128, 128, 0, 255),
    Olivedrab = ("olivedrab", 107, 142, 35, 255),
    Orange = ("orange", 255, 165, 0, 255),
    Orangered = ("orangered", 255, 69, 0, 255),
    Orchid = ("orchid", 218, 112, 214, 255),
    Palegoldenrod = ("palegoldenrod", 238, 232, 170, 255),
    Palegreen = ("palegreen", 152, 251, 152, 255),
    Paleturquoise = ("paleturquoise", 175, 238, 238, 255),
    Palevioletred = ("palevioletred", 219, 112, 147, 255),
    Papayawhip = ("papayawhip", 255, 239, 213, 255),
    Peachpuff = ("peachpuff", 255, 218, 185, 255),
    Peru = ("peru", 205, 133, 63, 255),
    Pink = ("pink", 255, 192, 203, 255),
    Plum = ("plum", 221, 160, 221, 255),
    Powderblue = ("powderblue", 176, 224, 230, 255),
    Purple = ("purple", 128, 0, 128, 255),
    Rebeccapurple = ("rebeccapurple", 102, 51, 153, 255),
    Red = ("red", 255, 0, 0, 255),
    Rosybrown = ("rosybrown", 188, 143, 143, 255),
    Royalblue = ("royalblue", 65, 105, 225, 255),
    Saddlebrown = ("saddlebrown", 139, 69, 19, 255),
    Salmon = ("salmon", 250, 128, 114, 255),
    Sandybrown = ("sandybrown", 244, 164, 96, 255),
    Seagreen = ("seagreen", 46, 139, 87, 255),
    Seashell = ("seashell", 255, 245, 238, 255),
    Sienna = ("sienna", 160, 82, 45, 255),
    Silver = ("silver", 192, 192, 192, 255),
    Skyblue = ("skyblue", 135, 206, 235, 255),
    Slateblue = ("slateblue", 106, 90, 205, 255),
    Slategray = ("slategray", 112, 128, 144, 255),
    Slategrey = ("slategrey", 112, 128, 144, 255),
    Snow = ("snow", 255, 250, 250, 255),
    Springgreen = ("springgreen", 0, 255, 127, 255),
    Steelblue = ("steelblue", 70, 130, 180, 255),
    Tan = ("tan", 210, 180, 140, 255),
    Teal = ("teal", 0, 128, 128, 255),
    Thistle = ("thistle", 216, 191, 216, 255),
    Tomato = ("tomato", 255, 99, 71, 255),
    Turquoise = ("turquoise", 64, 224, 208, 255),
    Violet = ("violet", 238, 130, 238, 255),
    Wheat = ("wheat", 245, 222, 179, 255),
    White = ("white", 255, 255, 255, 255),
    Whitesmoke = ("whitesmoke", 245, 245, 245, 255),
    Yellow = ("yellow", 255, 255, 0, 255),
    Yellowgreen = ("yellowgreen", 154, 205, 50, 255),
}

macro_rules! system_colors {
    ($($variant:ident = $name:literal,)*) => {
        /// A CSS Color 4 system color keyword, the deprecated ones among
        /// them, and the `-webkit-` ones Chrome keeps (Blink's
        /// `StyleColor::IsSystemColor`).
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum SystemColor {
            $($variant,)*
        }

        impl SystemColor {
            /// The keyword in lowercase, as Chrome writes it.
            pub(crate) fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            /// The keyword `name` (lowercase).
            fn from_name(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

system_colors! {
    AccentColor = "accentcolor",
    AccentColorText = "accentcolortext",
    ActiveText = "activetext",
    ButtonBorder = "buttonborder",
    ButtonFace = "buttonface",
    ButtonText = "buttontext",
    Canvas = "canvas",
    CanvasText = "canvastext",
    Field = "field",
    FieldText = "fieldtext",
    GrayText = "graytext",
    Highlight = "highlight",
    HighlightText = "highlighttext",
    LinkText = "linktext",
    Mark = "mark",
    MarkText = "marktext",
    SelectedItem = "selecteditem",
    SelectedItemText = "selecteditemtext",
    VisitedText = "visitedtext",
    ActiveBorder = "activeborder",
    ActiveCaption = "activecaption",
    AppWorkspace = "appworkspace",
    Background = "background",
    ButtonHighlight = "buttonhighlight",
    ButtonShadow = "buttonshadow",
    CaptionText = "captiontext",
    InactiveBorder = "inactiveborder",
    InactiveCaption = "inactivecaption",
    InactiveCaptionText = "inactivecaptiontext",
    InfoBackground = "infobackground",
    InfoText = "infotext",
    Menu = "menu",
    MenuText = "menutext",
    Scrollbar = "scrollbar",
    ThreeDDarkShadow = "threeddarkshadow",
    ThreeDFace = "threedface",
    ThreeDHighlight = "threedhighlight",
    ThreeDLightShadow = "threedlightshadow",
    ThreeDShadow = "threedshadow",
    Window = "window",
    WindowFrame = "windowframe",
    WindowText = "windowtext",
    WebkitLink = "-webkit-link",
    WebkitActiveLink = "-webkit-activelink",
}

impl SystemColor {
    /// The color it is with `colors`, the platform's: the deprecated ones
    /// as CSS Color 4 maps them (Blink's
    /// `LayoutTheme::SystemColorFromColorProvider`), the rest fixed
    /// (`LayoutTheme::DefaultSystemColor`).
    pub fn color(self, colors: &gfx::SystemColors) -> Color {
        use SystemColor::*;
        match self {
            // The platform's accent color only when a page may see it,
            // which is never yet: Chrome's default.
            AccentColor => Color::from_hex(0x0075ff),
            AccentColorText => Color::WHITE,
            ActiveText => colors.active_text,
            ButtonFace | ButtonHighlight | ButtonShadow | ThreeDFace => colors.button_face,
            ButtonText => colors.button_text,
            ButtonBorder | ActiveBorder | InactiveBorder | ThreeDDarkShadow | ThreeDHighlight
            | ThreeDLightShadow | ThreeDShadow | WindowFrame => colors.button_border,
            Canvas | ActiveCaption | AppWorkspace | Background | InactiveCaption
            | InfoBackground | Menu | Scrollbar | Window => colors.canvas,
            CanvasText | CaptionText | InfoText | MenuText | WindowText => colors.canvas_text,
            Field => colors.field,
            FieldText => colors.field_text,
            GrayText => colors.gray_text,
            Highlight => colors.highlight,
            HighlightText => colors.highlight_text,
            LinkText => colors.link_text,
            VisitedText => colors.visited_text,
            SelectedItem => colors.selected_item,
            SelectedItemText => colors.selected_item_text,
            Mark => Color::from_hex(0xffff00),
            MarkText => Color::BLACK,
            // Not one the provider gives: the fixed `GrayText`.
            InactiveCaptionText => Color::from_hex(0x808080),
            // A document's, outside one (`SpecifiedColor::compute` takes
            // the document's).
            WebkitLink => TextLinkColors::DEFAULT.link,
            WebkitActiveLink => TextLinkColors::DEFAULT.active_link,
        }
    }
}

#[inline]
fn is_css_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r')
}

#[inline]
fn trim_css_whitespace(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if !is_css_whitespace(first) {
            break;
        }
        bytes = rest;
    }
    while let Some((&last, rest)) = bytes.split_last() {
        if !is_css_whitespace(last) {
            break;
        }
        bytes = rest;
    }
    bytes
}

/// Parses a simple CSS number in `[+-]?(digits(.digits)? | .digits)` without
/// scientific notation or comments; returns `None` for anything complex so the
/// caller falls back to `cssparser`.
fn parse_simple_css_number(bytes: &[u8]) -> Option<f32> {
    let bytes = trim_css_whitespace(bytes);
    if bytes.is_empty() || bytes.len() > 10 {
        return None;
    }
    let unsigned = match bytes[0] {
        b'+' | b'-' => &bytes[1..],
        _ => bytes,
    };
    if unsigned.is_empty() {
        return None;
    }
    let mut dot = false;
    let mut digits = false;
    let mut digits_after_dot = false;
    for &byte in unsigned {
        if byte.is_ascii_digit() {
            digits = true;
            if dot {
                digits_after_dot = true;
            }
        } else if byte == b'.' && !dot {
            dot = true;
        } else {
            return None;
        }
    }
    if !digits || (dot && !digits_after_dot) {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    text.parse::<f32>().ok().filter(|value| value.is_finite())
}

/// Parses a simple comma-separated channel in `rgb()` / `rgba()`: fast integer
/// path for plain unsigned digits, falling back to `parse_simple_css_number`.
fn parse_simple_rgb_channel(bytes: &[u8]) -> Option<u8> {
    let bytes = trim_css_whitespace(bytes);
    if !bytes.is_empty() && bytes.len() <= 9 && bytes.iter().all(u8::is_ascii_digit) {
        let mut value = 0u32;
        for &byte in bytes {
            let digit = u32::from(byte.wrapping_sub(b'0'));
            // `len <= 9`, so `value <= 999_999_999 < u32::MAX`.
            value = value.wrapping_mul(10).wrapping_add(digit);
        }
        return Some(base::numerics::saturated_cast(value.min(255)));
    }
    let value = parse_simple_css_number(bytes)?;
    Some(clamp_round::<u8>(value.clamp(0.0, 255.0)))
}

/// Parses a simple alpha value in `rgb()` / `rgba()`.
fn parse_simple_rgb_alpha(bytes: &[u8]) -> Option<u8> {
    let bytes = trim_css_whitespace(bytes);
    if !bytes.is_empty() && bytes.len() <= 9 && bytes.iter().all(u8::is_ascii_digit) {
        return Some(if bytes.iter().all(|&b| b == b'0') {
            0
        } else {
            u8::MAX
        });
    }
    let value = parse_simple_css_number(bytes)?;
    Some(srgb_u8(value))
}

/// Parses legacy comma-separated `rgb(r, g, b[, a])` / `rgba(r, g, b[, a])`
/// with plain numeric arguments; anything else returns `None` for fallback.
fn parse_simple_rgb(inner: &[u8]) -> Option<Color> {
    let mut parts = inner.split(|&byte| byte == b',');
    let r = parse_simple_rgb_channel(parts.next()?)?;
    let g = parse_simple_rgb_channel(parts.next()?)?;
    let b = parse_simple_rgb_channel(parts.next()?)?;
    let a = match parts.next() {
        Some(part) => {
            if parts.next().is_some() {
                return None;
            }
            parse_simple_rgb_alpha(part)?
        }
        None => u8::MAX,
    };
    Some(Color::rgba(r, g, b, a))
}

/// Fast ASCII-only parser for common CSS `<color>` / `currentcolor` strings
/// (Blink's `CSSParserFastPaths::ParseColor`). Returns `None` for anything
/// complex, unknown or invalid so callers fall back to `cssparser` and keep
/// exact CSS Syntax / CSS Color parity.
pub fn parse_simple_color(text: &str) -> Option<SpecifiedColor> {
    let bytes = trim_css_whitespace(text.as_bytes());
    let &first = bytes.first()?;
    if first == b'#' {
        let (r, g, b, a) = cssparser::color::parse_hash_color(&bytes[1..]).ok()?;
        return Some(SpecifiedColor::Rgba(Color::rgba(r, g, b, srgb_u8(a))));
    }
    if matches!(first, b'r' | b'R')
        && let Some(without_close) = bytes.strip_suffix(b")")
    {
        let inner = if without_close.len() >= 4 && without_close[..4].eq_ignore_ascii_case(b"rgb(")
        {
            Some(&without_close[4..])
        } else if without_close.len() >= 5 && without_close[..5].eq_ignore_ascii_case(b"rgba(") {
            Some(&without_close[5..])
        } else {
            None
        };
        if let Some(inner) = inner {
            return parse_simple_rgb(inner).map(SpecifiedColor::Rgba);
        }
    }
    if bytes.len() <= 24 && bytes.iter().all(u8::is_ascii_alphabetic) {
        let mut buf = [0u8; 24];
        for (dst, &src) in buf.iter_mut().zip(bytes) {
            *dst = src.to_ascii_lowercase();
        }
        let lower = std::str::from_utf8(&buf[..bytes.len()]).expect("ASCII letters");
        if lower == "currentcolor" {
            return Some(SpecifiedColor::CurrentColor);
        }
        if let Some(system) = SystemColor::from_name(lower) {
            return Some(SpecifiedColor::System(system));
        }
        if let Some(named) = NamedColor::from_css_named(lower) {
            return Some(SpecifiedColor::Named(named));
        }
    }
    None
}

/// `<color>` or `currentcolor`.
pub(crate) fn parse_style_color<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, SpecifiedColor> {
    if input
        .try_parse(|i| i.expect_ident_matching("currentcolor"))
        .is_ok()
    {
        return Ok(SpecifiedColor::CurrentColor);
    }
    parse_color(input)
}

/// `<color>`: named colors, `transparent`, system colors, hex, and CSS Color 4
/// functional notations (`currentcolor` is [`parse_style_color`]'s).
pub(crate) fn parse_color<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, SpecifiedColor> {
    let location = input.current_source_location();
    let token = input.next()?.clone();
    let invalid = || Err(location.new_custom_error(()));
    match token {
        Token::Hash(ref hex) | Token::IDHash(ref hex) => {
            match cssparser::color::parse_hash_color(hex.as_bytes()) {
                Ok((r, g, b, a)) => Ok(SpecifiedColor::Rgba(Color::rgba(r, g, b, srgb_u8(a)))),
                Err(()) => invalid(),
            }
        }
        Token::Ident(ref name) => {
            let name = name.to_ascii_lowercase();
            if let Some(system) = SystemColor::from_name(&name) {
                return Ok(SpecifiedColor::System(system));
            }
            match NamedColor::from_css_named(&name) {
                Some(named) => Ok(SpecifiedColor::Named(named)),
                None => invalid(),
            }
        }
        Token::Function(ref name) => crate::color::parse_color_function(name, input),
        _ => invalid(),
    }
}

/// HTML's rules for parsing a legacy colour value (`bgcolor`, `<font
/// color>`; Blink's `HTMLElement::ParseColorWithLegacyRules`): a named
/// color, `#rgb`, or anything else read as hex digits, three parts of it
/// (`chucknorris` is `#c00000`). `None` for the empty string and
/// `transparent`.
pub fn parse_legacy_color(value: &str) -> Option<Color> {
    let value = value.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\x0c' | '\r'));
    if value.is_empty() || value.eq_ignore_ascii_case(SpecifiedColor::TRANSPARENT) {
        return None;
    }
    if let Ok((r, g, b)) = cssparser::color::parse_named_color(&value.to_ascii_lowercase()) {
        return Some(Color::rgb(r, g, b));
    }
    let bytes = value.as_bytes();
    if bytes.len() == 4 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit) {
        #[expect(
            clippy::arithmetic_side_effects,
            clippy::cast_possible_truncation,
            reason = "a hex digit is at most 15, and 15 * 17 is 255"
        )]
        let digit = |i: usize| (bytes[i] as char).to_digit(16).expect("a hex digit") as u8 * 17;
        return Some(Color::rgb(digit(1), digit(2), digit(3)));
    }
    // Outside the BMP, two zeros (a UTF-16 string's two code units), at
    // most 128 of them, without a leading `#`; what isn't a hex digit, a
    // zero; padded to three equal parts.
    let mut digits: Vec<u8> = Vec::new();
    for c in value.chars() {
        if c as u32 > 0xffff {
            digits.extend(b"00");
        } else {
            digits.push(if c.is_ascii_hexdigit() { c as u8 } else { b'0' });
        }
    }
    digits.truncate(128);
    if value.starts_with('#') {
        digits.remove(0);
    }
    while digits.is_empty() || !digits.len().is_multiple_of(3) {
        digits.push(b'0');
    }
    let mut length = digits.len() / 3;
    let mut parts: Vec<&[u8]> = digits.chunks(length).collect();
    // The last eight digits of each, then leading zeros all three have
    // dropped while longer than two, then the first two.
    if let Some(skip) = length.checked_sub(8).filter(|&skip| skip > 0) {
        for part in &mut parts {
            *part = &part[skip..];
        }
        length = 8;
    }
    while length > 2 && parts.iter().all(|part| part[0] == b'0') {
        for part in &mut parts {
            *part = &part[1..];
        }
        #[expect(clippy::arithmetic_side_effects, reason = "length > 2")]
        {
            length -= 1;
        }
    }
    let component = |part: &[u8]| {
        let part = &part[..part.len().min(2)];
        u8::from_str_radix(std::str::from_utf8(part).expect("ASCII"), 16).expect("hex digits")
    };
    Some(Color::rgb(
        component(parts[0]),
        component(parts[1]),
        component(parts[2]),
    ))
}

/// Writes a number as Chrome does (`String::Number`, like C's `%g`): six
/// significant digits, without trailing zeros, in exponent form below
/// 1e-4 and from 1e6.
/// A number as written, kept finite: one too big for an f32 (which the
/// tokenizer makes infinite) is the biggest there is, as Blink keeps it
/// (`3.40282e+38`); a computed value clamps it further.
pub(crate) fn finite(value: f32) -> f32 {
    value.clamp(-f32::MAX, f32::MAX)
}

pub(crate) fn write_number(dest: &mut String, value: f64) {
    use std::fmt::Write;

    if value == 0.0 || !value.is_finite() {
        // -0 too; there are no infinities among parsed values.
        dest.push('0');
        return;
    }
    // An integer below 1e6 (most of CSS's numbers: `20px`, `700`) has six
    // significant digits at most: itself, with no rounding or exponent to
    // work out (two exact formattings, the slow path's, each a `String`).
    if value.fract() == 0.0 && value.abs() < 1e6 {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "an integer below 1e6 in magnitude: exact as an i32"
        )]
        let integer = value as i32;
        write!(dest, "{integer}").unwrap();
        return;
    }
    let rounded = format!("{value:.5e}");
    let (mantissa, exponent) = rounded.split_once('e').expect("exponent form");
    let exponent: i32 = exponent.parse().expect("an integer exponent");
    if !(-4..6).contains(&exponent) {
        dest.push_str(trim_fraction(mantissa));
        let sign = if exponent < 0 { '-' } else { '+' };
        write!(dest, "e{sign}{:02}", exponent.abs()).unwrap();
        return;
    }
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::cast_sign_loss,
        reason = "-4 <= exponent < 6: 5 - exponent is from 0 to 9"
    )]
    let decimals = (5 - exponent) as usize;
    dest.push_str(trim_fraction(&format!("{value:.decimals$}")));
}

/// `1.500` is `1.5`, `2.000` is `2`.
fn trim_fraction(number: &str) -> &str {
    if number.contains('.') {
        number.trim_end_matches('0').trim_end_matches('.')
    } else {
        number
    }
}

/// Writes the shortest decimal alpha that round-trips back to the same 8-bit
/// byte (CSS Color 4 § 15, "Serializing alpha values").
pub(crate) fn write_alpha(dest: &mut String, alpha: u8) {
    for places in 0..3 {
        let scale = 10f64.powi(places);
        let rounded = (f64::from(alpha) / 255.0 * scale).round() / scale;
        if clamp_round::<u8>(rounded * 255.0) == alpha {
            write_number(dest, rounded);
            return;
        }
    }
    write_number(dest, (f64::from(alpha) / 255.0 * 1000.0).round() / 1000.0);
}

/// `rgb(r, g, b)`, or `rgba(r, g, b, a)` if not opaque (css-color 4,
/// "serializing sRGB values").
pub(crate) fn write_rgba(dest: &mut String, color: Color) {
    use std::fmt::Write;

    let Color { r, g, b, a } = color;
    if a == u8::MAX {
        write!(dest, "rgb({r}, {g}, {b})").unwrap();
        return;
    }
    write!(dest, "rgba({r}, {g}, {b}, ").unwrap();
    write_alpha(dest, a);
    dest.push(')');
}

#[cfg(test)]
mod tests {
    use cssparser::ParserInput;

    use super::*;

    /// Numbers as Chrome writes them (`%g`'s six significant digits): an
    /// integer below 1e6 whole, one from 1e6 in exponent form, fractions
    /// rounded.
    #[test]
    fn numbers_are_written_as_chrome_writes_them() {
        let written = |value: f64| {
            let mut dest = String::new();
            write_number(&mut dest, value);
            dest
        };
        assert_eq!(written(20.0), "20");
        assert_eq!(written(-700.0), "-700");
        assert_eq!(written(999_999.0), "999999");
        assert_eq!(written(1_000_000.0), "1e+06");
        assert_eq!(written(1_234_567.0), "1.23457e+06");
        assert_eq!(written(1.5), "1.5");
        assert_eq!(written(0.000_01), "1e-05");
        assert_eq!(written(0.0), "0");
    }

    fn parse<T>(
        css: &str,
        f: impl for<'i, 't> FnOnce(&mut Parser<'i, 't>) -> ParseResult<'i, T>,
    ) -> Option<T> {
        let mut input = ParserInput::new(css);
        let mut parser = Parser::new(&mut input);
        parser.parse_entirely(|p| f(p)).ok()
    }

    fn color_with(css: &str, system_colors: &gfx::SystemColors) -> Option<Color> {
        let cx = ComputeContext {
            system_colors,
            ..ComputeContext::plain(16.0)
        };
        match parse(css, parse_color)?.compute(&cx) {
            StyleColor::Rgba(color) => Some(color),
            StyleColor::Extended(ext) => {
                Some(ext.resolve_srgb(&computed_style::ComputedColor::BLACK))
            }
            StyleColor::CurrentColor => unreachable!("not a <color>"),
        }
    }

    fn color(css: &str) -> Option<Color> {
        color_with(css, &gfx::SystemColors::DEFAULT)
    }

    #[test]
    fn system_colors() {
        // Written as the keyword (lowercase), computed to the platform's.
        let written = |css| {
            let mut out = String::new();
            parse(css, parse_color)?.to_css(&mut out);
            Some(out)
        };
        assert_eq!(written("ButtonFace").as_deref(), Some("buttonface"));
        assert_eq!(written("-WEBKIT-LINK").as_deref(), Some("-webkit-link"));
        // With no provider (a web test's), Blink's defaults.
        assert_eq!(color("buttonface"), Some(Color::from_hex(0xefefef)));
        assert_eq!(color("buttonborder"), Some(Color::from_hex(0x767676)));
        assert_eq!(color("graytext"), Some(Color::from_hex(0x808080)));
        assert_eq!(color("linktext"), Some(Color::from_hex(0x0000ee)));
        // A platform's, each one apart from the others, so that a keyword
        // that takes the wrong one shows.
        let windows = gfx::SystemColors {
            button_face: Color::rgb(240, 240, 240),
            button_text: Color::rgb(1, 1, 1),
            button_border: Color::rgb(1, 1, 1),
            canvas: Color::rgb(254, 254, 254),
            canvas_text: Color::rgb(2, 2, 2),
            field: Color::rgb(253, 253, 253),
            field_text: Color::rgb(3, 3, 3),
            gray_text: Color::rgb(109, 109, 109),
            highlight: Color::rgb(0, 120, 212),
            highlight_text: Color::rgb(252, 252, 252),
            inactive_highlight: Color::rgb(4, 4, 4),
            inactive_highlight_text: Color::rgb(5, 5, 5),
            link_text: Color::rgb(0, 102, 204),
            visited_text: Color::rgb(0, 102, 205),
            active_text: Color::rgb(0, 102, 206),
            selected_item: Color::rgb(25, 103, 210),
            selected_item_text: Color::rgb(251, 251, 251),
        };
        let platform = |css| color_with(css, &windows);
        for (css, want) in [
            ("buttonface", windows.button_face),
            ("buttontext", windows.button_text),
            ("buttonborder", windows.button_border),
            ("canvas", windows.canvas),
            ("canvastext", windows.canvas_text),
            ("field", windows.field),
            ("fieldtext", windows.field_text),
            ("graytext", windows.gray_text),
            ("highlight", windows.highlight),
            ("highlighttext", windows.highlight_text),
            ("linktext", windows.link_text),
            ("visitedtext", windows.visited_text),
            ("activetext", windows.active_text),
            ("selecteditem", windows.selected_item),
            ("selecteditemtext", windows.selected_item_text),
            // The deprecated ones, as CSS Color 4 maps them.
            ("buttonhighlight", windows.button_face),
            ("buttonshadow", windows.button_face),
            ("threedface", windows.button_face),
            ("activeborder", windows.button_border),
            ("inactiveborder", windows.button_border),
            ("threeddarkshadow", windows.button_border),
            ("threedhighlight", windows.button_border),
            ("threedlightshadow", windows.button_border),
            ("threedshadow", windows.button_border),
            ("windowframe", windows.button_border),
            ("activecaption", windows.canvas),
            ("appworkspace", windows.canvas),
            ("background", windows.canvas),
            ("inactivecaption", windows.canvas),
            ("infobackground", windows.canvas),
            ("menu", windows.canvas),
            ("scrollbar", windows.canvas),
            ("window", windows.canvas),
            ("captiontext", windows.canvas_text),
            ("infotext", windows.canvas_text),
            ("menutext", windows.canvas_text),
            ("windowtext", windows.canvas_text),
            // Fixed whatever the platform: a page never sees its accent
            // color.
            ("accentcolor", Color::from_hex(0x0075ff)),
            ("accentcolortext", Color::WHITE),
            ("mark", Color::from_hex(0xffff00)),
            ("marktext", Color::BLACK),
            ("inactivecaptiontext", Color::from_hex(0x808080)),
            ("-webkit-link", Color::from_hex(0x0000ee)),
            ("-webkit-activelink", Color::from_hex(0xff0000)),
        ] {
            assert_eq!(platform(css), Some(want), "{css}");
        }
    }

    #[test]
    fn colors() {
        let red = Some(Color::rgb(255, 0, 0));
        for css in [
            "red",
            "RED",
            "#f00",
            "#ff0000",
            "rgb(255, 0, 0)",
            "rgb(255 0 0)",
            "rgba(100%, 0%, 0%)",
            "rgb(255 0% 0)",
        ] {
            assert_eq!(color(css), red, "{css}");
        }
        assert_eq!(color("transparent"), Some(Color::TRANSPARENT));
        assert_eq!(color("#0f08"), Some(Color::rgba(0, 255, 0, 136)));
        assert_eq!(color("#00ff0080"), Some(Color::rgba(0, 255, 0, 128)));
        assert_eq!(
            color("rgba(0, 0, 255, 0.5)"),
            Some(Color::rgba(0, 0, 255, 128))
        );
        assert_eq!(
            color("rgb(0 0 255 / 50%)"),
            Some(Color::rgba(0, 0, 255, 128))
        );
        for (css, a) in [
            ("rgba(0, 0, 255, 0.7)", 179),
            ("rgb(0 0 255 / 0.9)", 230),
            ("rgb(0 0 255 / calc(0.9))", 230),
            ("hsl(240 100% 50% / 0.7)", 179),
            ("hwb(240 0% 0% / 90%)", 230),
        ] {
            assert_eq!(color(css), Some(Color::rgba(0, 0, 255, a)), "{css}");
        }
        assert_eq!(color("rgb(300, -5, 0)"), Some(Color::rgb(255, 0, 0)));
        assert_eq!(color("hsl(0, 0%, 0%)"), Some(Color::rgb(0, 0, 0)));
        for css in [
            "#ff",
            "#12345",
            "notacolor",
            "rgb(255, 0%, 0)",
            "rgb(1, 2)",
            "rgb(1 2 3, 4)",
            "currentcolor",
            "hsl(0, 0, 0)",
        ] {
            assert_eq!(color(css), None, "{css}");
        }
    }

    #[test]
    fn lengths() {
        let lp = |css, negative| parse(css, |p| LengthPercentage::parse(p, negative));
        let em_used = Cell::new(false);
        let cx = ComputeContext {
            font_size: 20.0,
            parent_font_size: 10.0,
            em_used: Some(&em_used),
            ..ComputeContext::plain(20.0)
        };
        let px = |css| lp(css, true).map(|v| v.compute(&cx));
        assert_eq!(px("10px"), Some(ComputedLengthPercentage::Px(10.0)));
        assert!(!em_used.get());
        assert_eq!(px("2em"), Some(ComputedLengthPercentage::Px(40.0)));
        assert!(em_used.get());
        em_used.set(false);
        assert_eq!(
            px("calc(1em + 5px)"),
            Some(ComputedLengthPercentage::Px(25.0))
        );
        assert!(em_used.get());
        em_used.set(false);
        assert_eq!(px("2rem"), Some(ComputedLengthPercentage::Px(32.0)));
        assert!(!em_used.get());

        // Viewport units preserve exact axis and lowercase unit name.
        let vp_used = Cell::new(false);
        let vp_cx = ComputeContext {
            font_size: 20.0,
            parent_font_size: 10.0,
            viewport: Some((gfx::SizeF::new(800.0, 600.0), &vp_used)),
            ..ComputeContext::plain(20.0)
        };
        assert_eq!(
            lp("10vw", true).map(|v| v.compute(&vp_cx)),
            Some(ComputedLengthPercentage::Px(80.0))
        );
        assert_eq!(
            lp("10vh", true).map(|v| v.compute(&vp_cx)),
            Some(ComputedLengthPercentage::Px(60.0))
        );
        assert_eq!(
            lp("10vmin", true).map(|v| v.compute(&vp_cx)),
            Some(ComputedLengthPercentage::Px(60.0))
        );
        assert_eq!(
            lp("10vmax", true).map(|v| v.compute(&vp_cx)),
            Some(ComputedLengthPercentage::Px(80.0))
        );
        assert!(vp_used.get());
        let mut serialized = String::new();
        lp("10dvh", true).unwrap().to_css(&mut serialized);
        assert_eq!(serialized, "10dvh");
        assert_eq!(px("1in"), Some(ComputedLengthPercentage::Px(96.0)));
        assert_eq!(px("2.54cm"), Some(ComputedLengthPercentage::Px(96.0)));
        assert_eq!(px("25.4mm"), Some(ComputedLengthPercentage::Px(96.0)));
        assert_eq!(px("101.6q"), Some(ComputedLengthPercentage::Px(96.0)));
        assert_eq!(px("72pt"), Some(ComputedLengthPercentage::Px(96.0)));
        assert_eq!(px("6PC"), Some(ComputedLengthPercentage::Px(96.0)));
        assert_eq!(px("2em"), Some(ComputedLengthPercentage::Px(40.0)));
        assert_eq!(px("2rem"), Some(ComputedLengthPercentage::Px(32.0)));
        assert_eq!(px("0"), Some(ComputedLengthPercentage::Px(0.0)));
        assert_eq!(px("50%"), Some(ComputedLengthPercentage::Percent(50.0)));
        assert_eq!(px("-3px"), Some(ComputedLengthPercentage::Px(-3.0)));
        assert_eq!(lp("-3px", false), None);
        assert_eq!(lp("-1%", false), None);
        for css in ["10", "10vx", "auto"] {
            assert_eq!(lp(css, true), None, "{css}");
        }
        // Math functions: lengths alone compute to px, with a percentage
        // to both; a negative one where none is allowed is clamped.
        assert_eq!(px("calc(1px)"), Some(ComputedLengthPercentage::Px(1.0)));
        assert_eq!(
            px("calc(10px + 2em)"),
            Some(ComputedLengthPercentage::Px(50.0))
        );
        assert_eq!(
            px("calc(50% - 10px)"),
            Some(ComputedLengthPercentage::Calc {
                px: -10.0,
                percent: 50.0,
                non_negative: false,
            })
        );
        assert_eq!(
            lp("calc(-3px)", false).map(|v| v.compute(&cx)),
            Some(ComputedLengthPercentage::Px(0.0))
        );
    }

    #[test]
    fn parse_simple_color_matches_cssparser_and_declines_complex_or_invalid() {
        let slow = |text: &str| parse(text, parse_style_color);
        let fast_cases = [
            "#fff",
            " \t\n\x0c\r#AbCdEf\r\n ",
            "#0f08",
            "#00ff0080",
            "rgb(0, 128, 255)",
            "RGB( 300 , -5 , 127.5 )",
            "rgba(54, 162, 235, 0.2)",
            "RGBA(10, 20, 30, .5)",
            "rgb(10, 20, 30, 0)",
            "rgba(10, 20, 30, 000)",
            "rgba(10, 20, 30, 001)",
            "rgba(10, 20, 30, 1)",
            "rgba(10, 20, 30, +0.25)",
            "rgba(10, 20, 30, -0.5)",
            "rgba(10, 20, 30, 2.5)",
            "rgba(10, 20, 30)",
            "rgb(10, 20, 30, 0.75)",
            "rgba(10, 20, 30, 0.7)",
            "rgba(10, 20, 30, 0.9)",
            "black",
            "ReBeCcApUrPlE",
            "lightgoldenrodyellow",
            "transparent",
            "Transparent",
            "currentColor",
            "CanvasText",
            "InactiveCaptionText",
        ];
        for text in fast_cases {
            let fast = parse_simple_color(text)
                .unwrap_or_else(|| panic!("expected fast path for {text:?}"));
            assert_eq!(Some(fast), slow(text), "fast path diverged for {text:?}");
        }
        for &named in NamedColor::ALL {
            assert_eq!(NamedColor::from_css_named(named.name()), Some(named));
            if matches!(
                named,
                NamedColor::Transparent | NamedColor::WebkitFocusRingColor
            ) {
                continue;
            }
            let (r, g, b) = cssparser::color::parse_named_color(named.name())
                .unwrap_or_else(|()| panic!("unknown named color {}", named.name()));
            assert_eq!(named.color(), Color::rgb(r, g, b), "{}", named.name());
            assert_eq!(
                parse_simple_color(named.name()),
                Some(SpecifiedColor::Named(named))
            );
        }

        // Complex valid syntax, CSS-wide keywords, var(), comments, system
        // hyphenated names, and invalid strings must decline the fast path.
        let fallback_cases = [
            "",
            "   ",
            "\x0b#fff",
            "#ff",
            "#12345",
            "#1234567",
            "#123456789",
            "#ggg",
            "rgb(255 0 0)",
            "rgb(0 0 255 / 50%)",
            "rgba(100%, 0%, 0%)",
            "rgb(255, 0, 0) /* comment */",
            "rgb(1, 2)",
            "rgb(1, 2, 3, 4, 5)",
            "rgb(1, 2, 3, )",
            "rgb(1, 2, 3, 1.)",
            "rgb(1, 2, 3, .)",
            "rgb(1, 2, 3, +)",
            "rgb(1, 2, 3, -)",
            "rgb(1, 2, 3, 1..2)",
            "rgb(1e2, 0, 0)",
            "rgb(12345678901, 0, 0)",
            "rgb(0, 0, 0) + rgb(0, 0, 0)",
            "hsl(0, 0%, 0%)",
            "-webkit-focus-ring-color",
            "-webkit-link",
            "inherit",
            "initial",
            "unset",
            "var(--accent)",
            "red !important",
            "notacolor",
            "reddishbluegreenyellowpurple",
        ];
        for text in fallback_cases {
            assert_eq!(
                parse_simple_color(text),
                None,
                "expected fallback for {text:?}"
            );
        }
    }

    #[test]
    fn cssom_set_property_fast_path_for_all_simple_color_longhands() {
        assert!(!crate::properties::LonghandId::CaretColor.is_simple_color());
        let mut count = 0usize;
        for id in crate::properties::LonghandId::ALL {
            if !id.is_simple_color() {
                continue;
            }
            count += 1;
            let name = id.name();
            let mut set = crate::CssPropertyValueSet::default();
            assert!(set.set_property(name, "rgba(54, 162, 235, 0.2)", ""));
            assert_eq!(set.property_value(name), "rgba(54, 162, 235, 0.2)");
            assert!(set.set_property(name, "ReBeCcApUrPlE", "important"));
            assert_eq!(set.property_value(name), "rebeccapurple");
            assert_eq!(set.property_priority(name), "important");
            // CSS-wide keyword & var() still work via fallback.
            assert!(set.set_property(name, "inherit", ""));
            assert_eq!(set.property_value(name), "inherit");
            assert!(set.set_property(name, "var(--c)", ""));
            assert_eq!(set.property_value(name), "var(--c)");
            // Invalid values are still rejected without overwriting.
            assert!(!set.set_property(name, "red !important", ""));
            assert!(!set.set_property(name, "rgb(1, 2)", ""));
            assert_eq!(set.property_value(name), "var(--c)");
        }
        assert_eq!(count, 12);
    }

    #[test]
    fn font_relative_units_query_provider_lazily_and_track_dependencies() {
        struct CountingProvider {
            calls: usize,
            metrics: FontRelativeMetrics,
        }
        impl FontMetricsProvider for CountingProvider {
            fn font_metrics(
                &mut self,
                _font: &computed_style::FontDescription,
            ) -> FontRelativeMetrics {
                self.calls += 1;
                self.metrics
            }
        }

        let initial = computed_style::ComputedStyle::initial();
        let font = &initial.font;
        let root_font = RootFontMetrics {
            font_size: 20.0,
            ex: 11.0,
            cap: 15.0,
            ch: 12.0,
            ic: 21.0,
            lh: 26.0,
            resolved: true,
        };
        let mut provider = CountingProvider {
            calls: 0,
            metrics: FontRelativeMetrics {
                x_height: 8.5,
                cap_height: 13.0,
                zero_advance: 9.25,
                ideograph_advance: 17.5,
                normal_line_height: 22.0,
            },
        };
        let cell = FontMetricsCell::new(&mut provider);
        let font_metric_used = Cell::new(false);
        let lh_used = Cell::new(false);
        let root_font_metric_used = Cell::new(false);

        let rare = RareComputeContext {
            root_font,
            font_metrics: Some(cell.as_lookup()),
            font_for_metrics: Some(font),
            lh_line_height: computed_style::LineHeight::Normal,
            lh_font_for_metrics: Some(font),
            font_metric_used: Some(&font_metric_used),
            lh_used: Some(&lh_used),
            root_font_metric_used: Some(&root_font_metric_used),
            ..RareComputeContext::plain()
        };
        let ctx = ComputeContext {
            font_size: 16.0,
            parent_font_size: 16.0,
            root_font_size: root_font.font_size,
            rare: Some(&rare),
            ..ComputeContext::plain(16.0)
        };

        let parse = |s: &str| {
            let mut input = ParserInput::new(s);
            let mut parser = Parser::new(&mut input);
            Length::parse(&mut parser, true).expect(s)
        };

        // Root-relative units do not invoke the provider.
        assert_eq!(parse("2rem").to_px(&ctx), 40.0);
        assert!(!root_font_metric_used.get());
        assert_eq!(parse("2rex").to_px(&ctx), 22.0);
        assert!(root_font_metric_used.get());
        assert_eq!(parse("2rcap").to_px(&ctx), 30.0);
        assert_eq!(parse("2rch").to_px(&ctx), 24.0);
        assert_eq!(parse("2ric").to_px(&ctx), 42.0);
        assert_eq!(parse("2rlh").to_px(&ctx), 52.0);
        assert!(!font_metric_used.get());
        assert!(!lh_used.get());
        assert_eq!(provider.calls, 0);

        // Local font-metric units + `lh` under `normal` hit the provider once
        // via `cached_font_metrics`.
        let cell = FontMetricsCell::new(&mut provider);
        let rare = RareComputeContext {
            root_font,
            font_metrics: Some(cell.as_lookup()),
            font_for_metrics: Some(font),
            lh_line_height: computed_style::LineHeight::Normal,
            lh_font_for_metrics: Some(font),
            font_metric_used: Some(&font_metric_used),
            lh_used: Some(&lh_used),
            root_font_metric_used: Some(&root_font_metric_used),
            ..RareComputeContext::plain()
        };
        let ctx = ComputeContext {
            font_size: 16.0,
            parent_font_size: 16.0,
            root_font_size: root_font.font_size,
            rare: Some(&rare),
            ..ComputeContext::plain(16.0)
        };
        assert_eq!(parse("2ex").to_px(&ctx), 17.0);
        assert_eq!(parse("2cap").to_px(&ctx), 26.0);
        assert_eq!(parse("2ch").to_px(&ctx), 18.5);
        assert_eq!(parse("2ic").to_px(&ctx), 35.0);
        assert_eq!(parse("2lh").to_px(&ctx), 44.0);
        assert!(font_metric_used.get());
        assert!(lh_used.get());
        assert_eq!(provider.calls, 1);

        // Without a provider, `lh` with explicit `Px`/`Number` resolves without
        // setting `needs_font_provider`, whereas `ch` or `lh` under `Normal`
        // requests main-thread delegation.
        let needs = Cell::new(false);
        let worker_rare = RareComputeContext {
            lh_line_height: computed_style::LineHeight::Px(30.0),
            lh_font_for_metrics: Some(font),
            font_for_metrics: Some(font),
            needs_font_provider: Some(&needs),
            ..RareComputeContext::plain()
        };
        let worker_ctx = ComputeContext {
            font_size: 16.0,
            rare: Some(&worker_rare),
            ..ComputeContext::plain(16.0)
        };
        assert_eq!(parse("2lh").to_px(&worker_ctx), 60.0);
        assert!(!needs.get());
        assert_eq!(parse("2ch").to_px(&worker_ctx), 16.0);
        assert!(needs.get());

        let needs_normal = Cell::new(false);
        let worker_normal_rare = RareComputeContext {
            lh_line_height: computed_style::LineHeight::Normal,
            lh_font_for_metrics: Some(font),
            font_for_metrics: Some(font),
            needs_font_provider: Some(&needs_normal),
            ..RareComputeContext::plain()
        };
        let worker_normal_ctx = ComputeContext {
            font_size: 16.0,
            rare: Some(&worker_normal_rare),
            ..ComputeContext::plain(16.0)
        };
        assert_eq!(parse("1lh").to_px(&worker_normal_ctx), 16.0);
        assert!(needs_normal.get());

        // When `lh` resolves against a distinct parent font (as in
        // `line-height: 2lh` where `lh_font_for_metrics != font_for_metrics`),
        // `LineHeight::Normal` still marks `font_metric_used`.
        let parent_font = (**font).clone();
        let distinct_font_metric_used = Cell::new(false);
        let distinct_cell = FontMetricsCell::new(&mut provider);
        let distinct_rare = RareComputeContext {
            font_metrics: Some(distinct_cell.as_lookup()),
            font_for_metrics: Some(font),
            lh_line_height: computed_style::LineHeight::Normal,
            lh_font_for_metrics: Some(&parent_font),
            font_metric_used: Some(&distinct_font_metric_used),
            ..RareComputeContext::plain()
        };
        let distinct_ctx = ComputeContext {
            font_size: 16.0,
            rare: Some(&distinct_rare),
            ..ComputeContext::plain(16.0)
        };
        assert_eq!(parse("2lh").to_px(&distinct_ctx), 44.0);
        assert!(distinct_font_metric_used.get());
    }
}
