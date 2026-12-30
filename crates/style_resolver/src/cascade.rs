//! The cascade of an element's declaration blocks into its computed
//! style (Blink's `StyleCascade` and `StyleAdjuster`), and the matched
//! properties cache: what doesn't read the DOM. The blocks come from the
//! rules matched, the presentation attributes and the `style` attribute,
//! which the style engine (`style`) collects from the DOM.

use std::sync::Arc;

use computed_style::{
    BoxOrient, ComputedStyle, Content, Display, Float, HighlightStyle, LengthPercentage,
    ListStylePosition, PseudoId, StyleColor, UnitFlags,
};
use css::CssPropertyValueSet;
#[cfg(test)]
use css::StyleRule;
use css::properties::{self, CssWideKeyword, Declaration, LonghandId, Value};
use css::stylesheet::Origin;
use css::values::{
    ComputeContext, ContainerUnitAxes, ContainerUnitSizes, FontMetricsLookup, RareComputeContext,
    RootFontMetrics, SpecifiedColor,
};
use css::variables::{CustomDeclared, UnparsedValue, compute_custom_properties_with_rollback};
use gfx::SizeF;

use crate::theme;

/// What every element's cascade in a recalc shares: the frame's viewport
/// (viewport units), the platform's system colors, the document's link colors,
/// the root element's resolved font metrics (`rem`, `rex`, `rcap`, `rch`,
/// `ric`, `rlh`), and the font context generation pair (invalidating cached
/// font-metric styles when fonts or `@font-face` rules change).
#[derive(Clone, Copy)]
pub struct Environment {
    pub viewport: SizeF,
    pub system_colors: gfx::SystemColors,
    pub link_colors: css::values::TextLinkColors,
    pub root_font: RootFontMetrics,
    pub font_generation: (u64, u64),
    /// Monotonic generation of the document's active [`css::PropertyRegistry`]
    /// (`0` when empty); invalidates `MatchedPropertiesCache` whenever
    /// `@property` rules or `CSS.registerProperty()` registrations change.
    pub property_registry_generation: u64,
}

impl PartialEq for Environment {
    fn eq(&self, other: &Self) -> bool {
        self.viewport == other.viewport
            && self.system_colors == other.system_colors
            && self.link_colors == other.link_colors
            && self.root_font.bits_eq(other.root_font)
            && self.font_generation == other.font_generation
            && self.property_registry_generation == other.property_registry_generation
    }
}

/// Where a block of declarations sits in the cascade: sorted by these
/// fields in order, later wins (CSS Cascade 5 § 6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CascadePriority {
    /// UA normal (0) < presentational hints (1) < author normal (2)
    /// < animations (3) < author `!important` (4) < UA `!important` (5).
    /// Transitions, the highest, are applied after the cascade.
    pub level: u8,
    /// Which tree's: for normal declarations the outer tree's win, for
    /// `!important` ones the inner tree's (css-scoping 3; Blink's
    /// `EncodeTreeOrder`). See [`CascadePriority::tree`].
    pub tree: u32,
    /// A `style` attribute beats any rule of the same `(level, tree)` (for
    /// both normal and `!important` declarations).
    pub style_attribute: bool,
    /// Cascade layer order within `(level, tree, style_attribute)`:
    /// for normal declarations, explicit layers `1..` come before unlayered
    /// (`u16::MAX`); for `!important` declarations, the order is inverted via
    /// `!order` so earlier layers beat later layers and unlayered (`0`).
    pub layer: u16,
    pub specificity: u32,
    /// Inverted `@scope` proximity (CSS Cascade 6 § 6.1): `0` for unscoped
    /// rules (`UNSCOPED_PROXIMITY`), `u16::MAX` for 0 hops (scoping root
    /// itself), and `u16::MAX - hops.min(65534)` for deeper descendants. Not
    /// inverted by `!important`.
    pub proximity: u16,
    /// Index of the rule in cascade order.
    pub order: usize,
}

const _: () = assert!(std::mem::size_of::<CascadePriority>() == 24);

impl CascadePriority {
    pub const LEVEL_UA_NORMAL: u8 = 0;
    pub const LEVEL_PRESENTATIONAL_HINTS: u8 = 1;
    pub const LEVEL_AUTHOR_NORMAL: u8 = 2;
    pub const LEVEL_ANIMATION: u8 = 3;
    pub const LEVEL_AUTHOR_IMPORTANT: u8 = 4;
    pub const LEVEL_UA_IMPORTANT: u8 = 5;
    pub const LEVEL_TRANSITION: u8 = 6;

    /// Unlayered author/UA rules sit above every explicit `@layer` for normal
    /// declarations (and below every explicit `@layer` for `!important` via
    /// bitwise inversion).
    pub const UNLAYERED_LAYER: u16 = u16::MAX;

    /// Proximity value for rules outside any `@scope` (loses to every scoped
    /// rule of equal specificity, regardless of hop distance).
    pub const UNSCOPED_PROXIMITY: u16 = 0;

    /// Encoded `proximity` for an `@scope` match `hops` DOM tree edges below
    /// its scoping root (`0` = scoping root itself -> `u16::MAX`; clamped so
    /// even `hops >= 65535` yields `1 > UNSCOPED_PROXIMITY`). Not inverted by
    /// `!important`.
    #[inline]
    pub const fn proximity(hops: u32) -> u16 {
        const MAX_HOPS: u32 = (u16::MAX - 1) as u32;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "clamped to MAX_HOPS == u16::MAX - 1"
        )]
        let clamped = if hops > MAX_HOPS {
            MAX_HOPS as u16
        } else {
            hops as u16
        };
        u16::MAX.saturating_sub(clamped)
    }

    /// The `tree` of a declaration of the element's `tree_order`th tree
    /// (see `RuleSource`).
    pub fn tree(tree_order: u32, important: bool) -> u32 {
        // `u32::MAX - tree_order`, which is its bitwise not.
        if important { tree_order } else { !tree_order }
    }

    /// Encoded `layer` priority for a declaration at `layer_order` (`1..` for
    /// explicit layers, [`Self::UNLAYERED_LAYER`] for unlayered rules).
    #[inline]
    pub const fn layer(layer_order: u16, important: bool) -> u16 {
        if important { !layer_order } else { layer_order }
    }

    pub fn level(origin: Origin, important: bool) -> u8 {
        match (origin, important) {
            (Origin::UserAgent, false) => Self::LEVEL_UA_NORMAL,
            (Origin::Author, false) => Self::LEVEL_AUTHOR_NORMAL,
            (Origin::Author, true) => Self::LEVEL_AUTHOR_IMPORTANT,
            (Origin::UserAgent, true) => Self::LEVEL_UA_IMPORTANT,
        }
    }

    #[inline]
    pub fn is_author(self) -> bool {
        matches!(
            self.level,
            Self::LEVEL_PRESENTATIONAL_HINTS
                | Self::LEVEL_AUTHOR_NORMAL
                | Self::LEVEL_AUTHOR_IMPORTANT
        )
    }

    /// Priority of HTML/SVG presentational hints: sits between UA normal and
    /// all author rules (rolled back by `revert`, preserved as rollback target
    /// by `revert-layer`).
    pub const PRESENTATIONAL_HINT: Self = Self {
        level: Self::LEVEL_PRESENTATIONAL_HINTS,
        tree: !0,
        style_attribute: false,
        layer: 0,
        specificity: 0,
        proximity: Self::UNSCOPED_PROXIMITY,
        order: 0,
    };

    /// The animation origin's: a CSS animation's keyframe's declarations.
    pub const ANIMATION: Self = Self {
        level: Self::LEVEL_ANIMATION,
        tree: 0,
        style_attribute: false,
        layer: 0,
        specificity: 0,
        proximity: Self::UNSCOPED_PROXIMITY,
        order: 0,
    };

    /// The transition origin's: an active CSS transition's declarations
    /// (outranks author `!important` per CSS Cascade 4 § 6.1).
    pub const TRANSITION: Self = Self {
        level: Self::LEVEL_TRANSITION,
        tree: 0,
        style_attribute: false,
        layer: 0,
        specificity: 0,
        proximity: Self::UNSCOPED_PROXIMITY,
        order: 0,
    };
}

/// Cascade rollback boundary established by `revert` or `revert-layer`
/// (CSS Cascade 5 § 7.3.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RevertCutoff {
    /// Strict upper bound on `(level, tree, style_attribute, layer)` for
    /// surviving candidate blocks.
    upper_bound: (u8, u32, bool, u16),
    /// Set by `revert-layer !important` in an inline `style` attribute so a
    /// subsequent `revert-layer` in an animation cannot unmask the element's
    /// own normal inline `style` declarations.
    skip_inline_style: bool,
}

impl RevertCutoff {
    fn from_priority(priority: CascadePriority, keyword: CssWideKeyword) -> Self {
        match keyword {
            CssWideKeyword::Revert => match priority.level {
                CascadePriority::LEVEL_UA_NORMAL | CascadePriority::LEVEL_UA_IMPORTANT => Self {
                    upper_bound: (0, 0, false, 0),
                    skip_inline_style: false,
                },
                CascadePriority::LEVEL_PRESENTATIONAL_HINTS
                | CascadePriority::LEVEL_AUTHOR_NORMAL
                | CascadePriority::LEVEL_ANIMATION
                | CascadePriority::LEVEL_AUTHOR_IMPORTANT => Self {
                    // Roll back past all author rules, animations, and
                    // presentational hints to UA normal (`level == 0`).
                    upper_bound: (CascadePriority::LEVEL_PRESENTATIONAL_HINTS, 0, false, 0),
                    skip_inline_style: false,
                },
                _ => Self {
                    upper_bound: (0, 0, false, 0),
                    skip_inline_style: false,
                },
            },
            CssWideKeyword::RevertLayer => match priority.level {
                CascadePriority::LEVEL_UA_NORMAL => Self {
                    upper_bound: (
                        CascadePriority::LEVEL_UA_NORMAL,
                        priority.tree,
                        priority.style_attribute,
                        priority.layer,
                    ),
                    skip_inline_style: false,
                },
                CascadePriority::LEVEL_PRESENTATIONAL_HINTS => Self {
                    upper_bound: (CascadePriority::LEVEL_PRESENTATIONAL_HINTS, 0, false, 0),
                    skip_inline_style: false,
                },
                CascadePriority::LEVEL_AUTHOR_NORMAL => Self {
                    upper_bound: (
                        CascadePriority::LEVEL_AUTHOR_NORMAL,
                        priority.tree,
                        priority.style_attribute,
                        priority.layer,
                    ),
                    skip_inline_style: false,
                },
                CascadePriority::LEVEL_ANIMATION => Self {
                    // Animation origin has no layers; roll back to author
                    // normal (and below).
                    upper_bound: (CascadePriority::LEVEL_ANIMATION, 0, false, 0),
                    skip_inline_style: false,
                },
                CascadePriority::LEVEL_AUTHOR_IMPORTANT => {
                    if priority.style_attribute {
                        // Important inline `style` reverts out of the style
                        // attribute to stylesheet `!important` (and below),
                        // without letting normal inline `style` win later.
                        Self {
                            upper_bound: (u8::MAX, u32::MAX, true, u16::MAX),
                            skip_inline_style: true,
                        }
                    } else {
                        // CSS Cascade 5 § 7.3.5: roll back the current layer
                        // and everything between its `!important` and normal
                        // levels, landing strictly below its normal level.
                        Self {
                            upper_bound: (
                                CascadePriority::LEVEL_AUTHOR_NORMAL,
                                !priority.tree,
                                false,
                                !priority.layer,
                            ),
                            skip_inline_style: false,
                        }
                    }
                }
                CascadePriority::LEVEL_UA_IMPORTANT => Self {
                    upper_bound: (
                        CascadePriority::LEVEL_UA_NORMAL,
                        !priority.tree,
                        false,
                        !priority.layer,
                    ),
                    skip_inline_style: false,
                },
                _ => Self {
                    upper_bound: (0, 0, false, 0),
                    skip_inline_style: false,
                },
            },
            _ => unreachable!("only Revert and RevertLayer create a RevertCutoff"),
        }
    }

    #[inline]
    pub(crate) fn combine(
        previous: Option<Self>,
        priority: CascadePriority,
        keyword: CssWideKeyword,
    ) -> Self {
        let next = Self::from_priority(priority, keyword);
        match previous {
            Some(prev) => Self {
                upper_bound: prev.upper_bound.min(next.upper_bound),
                skip_inline_style: prev.skip_inline_style || next.skip_inline_style,
            },
            None => next,
        }
    }

    #[inline]
    pub(crate) fn allows(self, candidate: CascadePriority) -> bool {
        !(self.skip_inline_style && candidate.style_attribute)
            && (
                candidate.level,
                candidate.tree,
                candidate.style_attribute,
                candidate.layer,
            ) < self.upper_bound
    }
}

/// Per-longhand rollback cutoffs: stays completely empty on cascades without
/// `revert`/`revert-layer`, stores up to 8 entries inline without heap
/// allocation, and promotes to a direct-indexed table for `all: revert*`.
#[derive(Default)]
pub(crate) struct RevertCutoffs {
    inline: smallvec::SmallVec<[(LonghandId, RevertCutoff); 8]>,
    table: Option<Box<[Option<RevertCutoff>; LonghandId::COUNT]>>,
}

impl RevertCutoffs {
    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.inline.is_empty() && self.table.is_none()
    }

    #[inline]
    pub(crate) fn allows(&self, id: LonghandId, priority: CascadePriority) -> bool {
        if let Some(table) = &self.table {
            return table[id.index()].is_none_or(|cutoff| cutoff.allows(priority));
        }
        self.inline
            .iter()
            .find(|(c_id, _)| *c_id == id)
            .is_none_or(|(_, cutoff)| cutoff.allows(priority))
    }

    pub(crate) fn record(
        &mut self,
        id: LonghandId,
        priority: CascadePriority,
        keyword: CssWideKeyword,
    ) {
        if let Some(table) = &mut self.table {
            let slot = &mut table[id.index()];
            *slot = Some(RevertCutoff::combine(*slot, priority, keyword));
            return;
        }
        if let Some((_, existing)) = self.inline.iter_mut().find(|(c_id, _)| *c_id == id) {
            *existing = RevertCutoff::combine(Some(*existing), priority, keyword);
            return;
        }
        if self.inline.len() < 8 {
            self.inline
                .push((id, RevertCutoff::combine(None, priority, keyword)));
            return;
        }
        let mut table = Box::new([None; LonghandId::COUNT]);
        for (existing_id, existing_cutoff) in self.inline.drain(..) {
            table[existing_id.index()] = Some(existing_cutoff);
        }
        table[id.index()] = Some(RevertCutoff::combine(None, priority, keyword));
        self.table = Some(table);
    }
}

/// Optional lazy font-metrics and size-container inputs for a cascade pass
/// (`Default` on lock-free parallel workers and provider-less tests).
#[derive(Clone, Copy, Default)]
pub struct CascadeFonts<'a> {
    pub provider: Option<&'a dyn FontMetricsLookup>,
    /// Root element's `(font, line_height)` used to lazily resolve
    /// `env.root_font` when `!env.root_font.resolved` and a declaration
    /// evaluates `rex`/`rcap`/`rch`/`ric`/`rlh`.
    pub root_source: Option<(
        &'a computed_style::FontDescription,
        computed_style::LineHeight,
    )>,
    /// Nearest eligible ancestor container sizes per axis for `cq*` length
    /// units (`ContainerUnitSizes::NONE` when outside every size container,
    /// falling back to the small viewport size).
    pub container_sizes: ContainerUnitSizes,
    /// Optional accumulator recording which `cq*` axes were evaluated during
    /// this cascade for per-container invalidation tracking.
    pub container_units_used: Option<&'a std::cell::Cell<ContainerUnitAxes>>,
    /// Active document [`css::PropertyRegistry`], if non-empty (`None` keeps
    /// the zero-overhead fast path in `cascade_as`).
    pub property_registry: Option<&'a css::PropertyRegistry>,
}

impl<'a> CascadeFonts<'a> {
    pub const fn with_provider(provider: &'a dyn FontMetricsLookup) -> Self {
        Self {
            provider: Some(provider),
            root_source: None,
            container_sizes: ContainerUnitSizes::NONE,
            container_units_used: None,
            property_registry: None,
        }
    }
}

/// The `::selection` style of an element whose style is `element`, from
/// its own `::selection` rules' `blocks` and the parent's highlight style
/// `parent` (the root's initial one if `None`): a property they declare
/// as they declare it (`inherit` the parent's), and the others the
/// parent's, as all of a highlight's inherit (css-pseudo 4's highlight
/// inheritance; Blink's `StyleResolver::ResolveHighlightStyles`). Lengths
/// are of the element's font. `color: currentcolor` stays the keyword
/// (the originating element's `color`, each element's own as it
/// inherits), which a computed `color` can't be. With its custom
/// properties if the blocks declare some (`RareNonInherited::
/// highlight_variables`).
pub fn cascade_highlight(
    blocks: &[Block<'_>],
    element: &ComputedStyle,
    parent: Option<&HighlightStyle>,
    env: &Environment,
    fonts: CascadeFonts<'_>,
) -> (HighlightStyle, Option<computed_style::StyleVariables>) {
    let (highlight, variables, _) = cascade_highlight_inner(blocks, element, parent, env, fonts);
    (highlight, variables)
}

/// Parallel worker variant of [`cascade_highlight`]: returns `None` if a
/// `var()` expansion resolved a local font-metric unit (`ex`/`cap`/`ch`/`ic`
/// or `lh` under `normal`) or an unresolved root font-metric unit that requires
/// the main thread's font provider.
pub fn try_cascade_highlight(
    blocks: &[Block<'_>],
    element: &ComputedStyle,
    parent: Option<&HighlightStyle>,
    env: &Environment,
    property_registry: Option<&css::PropertyRegistry>,
) -> Option<(HighlightStyle, Option<computed_style::StyleVariables>)> {
    let fonts = CascadeFonts {
        property_registry,
        ..CascadeFonts::default()
    };
    let (highlight, variables, needs_font_provider) =
        cascade_highlight_inner(blocks, element, parent, env, fonts);
    (!needs_font_provider).then_some((highlight, variables))
}

fn cascade_highlight_inner(
    blocks: &[Block<'_>],
    element: &ComputedStyle,
    parent: Option<&HighlightStyle>,
    env: &Environment,
    fonts: CascadeFonts<'_>,
) -> (HighlightStyle, Option<computed_style::StyleVariables>, bool) {
    debug_assert!(
        blocks.is_sorted_by_key(|(priority, ..)| *priority),
        "cascade_highlight expects blocks sorted by CascadePriority"
    );
    let inherited = parent.cloned().unwrap_or_else(HighlightStyle::initial);
    // What `inherit` takes: the element's style with the parent's
    // highlight's values.
    let mut from = element.clone();
    inherited.apply_to(&mut from);
    let outcome = cascade_declarations_with_deps(
        blocks,
        &from,
        false,
        env,
        LonghandId::applies_to_highlight,
        None,
        fonts,
    );
    let cascaded = outcome.cascaded.style;
    let needs_font_provider = outcome.needs_font_provider;
    // Each property's winning declaration after `revert` / `revert-layer` and
    // `var()` resolution, matching `cascade_declarations`: if a highlight
    // property reverts past every matching block, it is not author-declared.
    enum HighlightWinner {
        InheritOrUnset,
        CurrentColor,
        Declared,
    }
    let winner = |id: LonghandId| -> Option<HighlightWinner> {
        let mut cutoff: Option<RevertCutoff> = None;
        for (priority, block, important, _) in blocks.iter().rev() {
            if let Some(active) = cutoff
                && !active.allows(*priority)
            {
                continue;
            }
            for declaration in block.declarations(*important).rev() {
                if declaration.id.physical() != id {
                    continue;
                }
                match &declaration.value {
                    Value::CssWide(kw @ (CssWideKeyword::Revert | CssWideKeyword::RevertLayer)) => {
                        cutoff = Some(RevertCutoff::combine(cutoff, *priority, *kw));
                        break;
                    }
                    Value::CssWide(CssWideKeyword::Inherit | CssWideKeyword::Unset) => {
                        return Some(HighlightWinner::InheritOrUnset);
                    }
                    Value::Color(SpecifiedColor::CurrentColor) => {
                        return Some(HighlightWinner::CurrentColor);
                    }
                    Value::Unparsed(unparsed) => {
                        let resolved = match fonts.property_registry.filter(|r| !r.is_empty()) {
                            Some(registry) => {
                                let viewport_used = std::cell::Cell::new(false);
                                let mut cx = ComputeContext::plain(cascaded.font.size);
                                cx.viewport = Some((env.viewport, &viewport_used));
                                cx.system_colors = &env.system_colors;
                                cx.link_colors = env.link_colors;
                                cx.color_scheme = cascaded.used_color_scheme();
                                unparsed.resolve_with_lookup(declaration.id, &mut |name| {
                                    crate::registered_cascade::lookup_var_after_custom(
                                        name,
                                        &cascaded.variables,
                                        cascaded.non_inherited_variables(),
                                        registry,
                                        &cx,
                                    )
                                })
                            }
                            None => unparsed.resolve(declaration.id, &cascaded.variables),
                        };
                        let resolved = resolved.as_ref().and_then(|decls| {
                            if unparsed.is_all_shorthand() {
                                decls.first()
                            } else {
                                decls.iter().find(|d| d.id == declaration.id)
                            }
                        });
                        match resolved.map(|d| &d.value) {
                            Some(Value::CssWide(
                                kw @ (CssWideKeyword::Revert | CssWideKeyword::RevertLayer),
                            )) => {
                                cutoff = Some(RevertCutoff::combine(cutoff, *priority, *kw));
                                break;
                            }
                            None
                            | Some(Value::CssWide(
                                CssWideKeyword::Inherit | CssWideKeyword::Unset,
                            )) => return Some(HighlightWinner::InheritOrUnset),
                            Some(Value::Color(SpecifiedColor::CurrentColor)) => {
                                return Some(HighlightWinner::CurrentColor);
                            }
                            Some(_) => return Some(HighlightWinner::Declared),
                        }
                    }
                    _ => return Some(HighlightWinner::Declared),
                }
            }
        }
        None
    };
    let own = HighlightStyle::of(&cascaded);
    let declared = |id: LonghandId| winner(id).is_some();
    let color_winner = winner(LonghandId::Color);
    let mut highlight = inherited;
    match color_winner {
        None | Some(HighlightWinner::InheritOrUnset) => {}
        Some(HighlightWinner::CurrentColor) => highlight.color = StyleColor::CurrentColor,
        Some(HighlightWinner::Declared) => highlight.color = own.color,
    }
    highlight.author_colors |= color_winner.is_some() || declared(LonghandId::BackgroundColor);
    if declared(LonghandId::BackgroundColor) {
        highlight.background_color = own.background_color;
    }
    if declared(LonghandId::TextDecorationLine) {
        highlight.text_decoration_line = own.text_decoration_line;
    }
    if declared(LonghandId::TextDecorationStyle) {
        highlight.text_decoration_style = own.text_decoration_style;
    }
    if declared(LonghandId::TextDecorationColor) {
        highlight.text_decoration_color = own.text_decoration_color;
    }
    if declared(LonghandId::TextDecorationThickness) {
        highlight.text_decoration_thickness = own.text_decoration_thickness;
    }
    if declared(LonghandId::TextUnderlineOffset) {
        highlight.text_underline_offset = own.text_underline_offset;
    }
    if declared(LonghandId::TextShadow) {
        highlight.text_shadow = own.text_shadow;
    }
    if declared(LonghandId::Fill) {
        highlight.fill = own.fill;
    }
    if declared(LonghandId::Stroke) {
        highlight.stroke = own.stroke;
    }
    if declared(LonghandId::StrokeWidth) {
        highlight.stroke_width = own.stroke_width;
    }
    let custom = blocks
        .iter()
        .any(|(_, block, important, _)| block.has_custom(*important));
    (
        highlight,
        custom.then(|| cascaded.variables.clone()),
        needs_font_provider,
    )
}

/// Canonical `applies` predicate allowing every CSS longhand: shared across
/// main-thread and parallel-worker cascades so `MatchedPropertiesCache` entries
/// compare equal by function pointer address across threads and call sites.
///
/// Kept out-of-line (`#[inline(never)]`) so every codegen unit resolves the
/// exact same symbol address when compared via `std::ptr::fn_addr_eq`.
#[inline(never)]
pub fn all_longhands(_: LonghandId) -> bool {
    true
}

/// The style of a pseudo-element no rule matches, of an element whose
/// style is `element`: what cascading no declarations gives (Blink's
/// `EnsureComputedStyle` computes it when asked), with no `content` (a
/// marker's `normal`).
pub fn pseudo_style_without_rules(element: &ComputedStyle, pseudo: PseudoId) -> ComputedStyle {
    // `::backdrop` lives directly in the top layer (initial containing block),
    // not inside its originating element's flex/grid container, though it still
    // inherits from its originating element.
    let initial = (pseudo == PseudoId::Backdrop).then(ComputedStyle::initial);
    let layout_parent = initial.as_ref().unwrap_or(element);
    // No declaration uses a font size, the viewport or a system color.
    let mut style = Arc::unwrap_or_clone(cascade_blocks(
        &[],
        element,
        layout_parent,
        Position {
            is_root: false,
            in_flex_or_grid: layout_parent.display.blockifies_children(),
            in_webkit_box: layout_parent.display.is_webkit_box(),
            control: None,
            blocking_wheel: false,
            inert: None,
            in_top_layer: false,
            pseudo: None,
        },
        &Environment {
            viewport: SizeF::default(),
            system_colors: gfx::SystemColors::DEFAULT,
            link_colors: css::values::TextLinkColors::DEFAULT,
            root_font: RootFontMetrics::fallback(element.font.size),
            font_generation: (0, 0),
            property_registry_generation: 0,
        },
        all_longhands,
        None,
        None,
        None,
        CascadeFonts::default(),
    ));
    if !matches!(pseudo, PseudoId::Marker | PseudoId::Backdrop) {
        style.rare_mut().content = Content::None;
    }
    style
}

/// The computed style the declaration `blocks` give an element whose
/// parent's style is `parent` (a pseudo-element's is its element's), of
/// the properties that `applies` says apply to it. `layout_parent` is the
/// style of the box its box would go in: `parent`'s, or for a child of a
/// `display: contents` element, its nearest ancestor's that isn't one
/// (Blink's `layout_parent_style`). `control` is the form control the
/// element is, whose native look the declarations decide. `animated_font_size`
/// is an animation's `font-size`, which wins over the declarations. With
/// `cache`, what the declarations give is looked for there first, and kept
/// there (with `shared_parent`, `parent` as it is shared, if it is).
#[expect(
    clippy::too_many_arguments,
    reason = "style cascade entry point takes the distinct cascade inputs without bundling temporary state"
)]
pub fn cascade_blocks(
    blocks: &[Block<'_>],
    parent: &ComputedStyle,
    layout_parent: &ComputedStyle,
    position: Position,
    env: &Environment,
    applies: fn(LonghandId) -> bool,
    animated_font_size: Option<f32>,
    shared_parent: Option<&Arc<ComputedStyle>>,
    cache: Option<&mut MatchedPropertiesCache>,
    fonts: CascadeFonts<'_>,
) -> Arc<ComputedStyle> {
    cascade_blocks_animated(
        blocks,
        parent,
        layout_parent,
        position,
        env,
        applies,
        animated_font_size,
        &[],
        shared_parent,
        cache,
        fonts,
    )
}

/// [`cascade_blocks`] with optional sampled animated custom property overrides
/// injected at the animation/transition cascade origin (`Recascade`).
#[expect(
    clippy::too_many_arguments,
    reason = "style cascade entry point takes the distinct cascade inputs plus animated custom property overrides"
)]
pub(crate) fn cascade_blocks_animated(
    blocks: &[Block<'_>],
    parent: &ComputedStyle,
    layout_parent: &ComputedStyle,
    position: Position,
    env: &Environment,
    applies: fn(LonghandId) -> bool,
    animated_font_size: Option<f32>,
    animated_custom: &[animation::AnimatedCustomProperty],
    shared_parent: Option<&Arc<ComputedStyle>>,
    cache: Option<&mut MatchedPropertiesCache>,
    fonts: CascadeFonts<'_>,
) -> Arc<ComputedStyle> {
    debug_assert!(
        blocks.is_sorted_by_key(|(priority, ..)| *priority),
        "cascade_blocks expects blocks sorted by CascadePriority"
    );
    let declarations = || {
        cascade_declarations_with_deps_animated(
            blocks,
            parent,
            position.is_root,
            env,
            applies,
            animated_font_size,
            animated_custom,
            fonts,
        )
        .cascaded
    };
    let styled = || Arc::new(adjust(declarations(), parent, layout_parent, position));
    let cache = cache.filter(|_| {
        animated_font_size.is_none()
            && animated_custom.is_empty()
            && MatchedPropertiesCache::takes(blocks, position)
    });
    let Some(cache) = cache else {
        return styled();
    };
    debug_assert!(
        cache.has_environment(env),
        "MatchedPropertiesCache::sync_environment must be called before cascade_blocks"
    );
    let key = CacheKey {
        blocks,
        parent,
        shared_parent,
        position,
        applies,
    };
    let (base_hash, full_hash) = MatchedPropertiesCache::hashes(&key);
    let found = cache.find_hashed(&key, full_hash).or_else(|| {
        match cache.find_partial_hashed(&key, base_hash, full_hash, env, fonts) {
            PartialLookup::Hit(style) => Some(style),
            PartialLookup::Miss | PartialLookup::NeedsFontProvider => None,
        }
    });
    match found {
        Some(style) => {
            // What the cache gives (full or partial hit) is what cascading gives, adjusted.
            debug_assert_eq!(*style, *styled());
            style
        }
        None => {
            let outcome = cascade_declarations_with_deps(
                blocks,
                parent,
                position.is_root,
                env,
                applies,
                animated_font_size,
                fonts,
            );
            let (style, adjust_flags) =
                adjust_with_flags(outcome.cascaded, parent, layout_parent, position);
            let style = Arc::new(style);
            cache.add_with_hashes(
                &key,
                base_hash,
                full_hash,
                &style,
                outcome.deps | adjust_flags,
            );
            style
        }
    }
}

/// Parallel worker variant of [`cascade_blocks`]: queries a thread-private `l1`
/// cache first, then lock-free read-only `l2` (full and partial hits), writing
/// misses and partial-hit backfills only into `l1` so parallel workers suffer
/// zero lock contention.
///
/// Returns `None` if resolving the element (e.g. after `var()` substitution)
/// requires a main-thread [`css::FontMetricsProvider`] (`ex`/`cap`/`ch`/`ic`
/// or `lh` under `line-height: normal`), signaling the worker to delegate this
/// element to the main thread without polluting `l1`.
#[expect(
    clippy::too_many_arguments,
    reason = "style cascade entry point takes the distinct cascade inputs plus L1/L2 caches"
)]
pub fn cascade_blocks_l1_l2(
    blocks: &[Block<'_>],
    parent: &ComputedStyle,
    layout_parent: &ComputedStyle,
    position: Position,
    env: &Environment,
    applies: fn(LonghandId) -> bool,
    shared_parent: Option<&Arc<ComputedStyle>>,
    l1: &mut MatchedPropertiesCache,
    l2: &MatchedPropertiesCache,
    property_registry: Option<&css::PropertyRegistry>,
) -> Option<Arc<ComputedStyle>> {
    debug_assert!(
        blocks.is_sorted_by_key(|(priority, ..)| *priority),
        "cascade_blocks_l1_l2 expects blocks sorted by CascadePriority"
    );
    let worker_fonts = CascadeFonts {
        property_registry,
        ..CascadeFonts::default()
    };
    if !MatchedPropertiesCache::takes(blocks, position) {
        let outcome = cascade_declarations_with_deps(
            blocks,
            parent,
            position.is_root,
            env,
            applies,
            None,
            worker_fonts,
        );
        if outcome.needs_font_provider {
            return None;
        }
        return Some(Arc::new(adjust(
            outcome.cascaded,
            parent,
            layout_parent,
            position,
        )));
    }
    debug_assert!(
        l1.has_environment(env) && l2.has_environment(env),
        "MatchedPropertiesCache::sync_environment must be called before cascade_blocks_l1_l2"
    );
    let key = CacheKey {
        blocks,
        parent,
        shared_parent,
        position,
        applies,
    };
    let (base_hash, full_hash) = MatchedPropertiesCache::hashes(&key);
    let mut found = l1.find_hashed(&key, full_hash).or_else(|| {
        let hit = l2.find_hashed_readonly(&key, full_hash)?;
        l1.hits = l1.hits.wrapping_add(1);
        Some(hit)
    });
    if found.is_none() {
        match l1.find_partial_hashed(&key, base_hash, full_hash, env, worker_fonts) {
            PartialLookup::Hit(style) => found = Some(style),
            PartialLookup::NeedsFontProvider => return None,
            PartialLookup::Miss => {}
        }
    }
    if found.is_none() {
        match l2.find_partial_hashed_readonly(&key, base_hash, env) {
            PartialReadonlyLookup::Hit(hit) => {
                l1.backfill_partial(&key, full_hash, &hit);
                l1.partial_hits = l1.partial_hits.wrapping_add(1);
                found = Some(hit.into_style());
            }
            PartialReadonlyLookup::NeedsFontProvider => return None,
            PartialReadonlyLookup::Miss => {}
        }
    }
    match found {
        Some(style) => {
            #[cfg(debug_assertions)]
            {
                let check = cascade_declarations_with_deps(
                    blocks,
                    parent,
                    position.is_root,
                    env,
                    applies,
                    None,
                    worker_fonts,
                );
                // When an L2 hit holds real main-thread font metrics, the
                // provider-less worker check cannot reproduce them.
                if !check.needs_font_provider {
                    let expected = adjust(check.cascaded, parent, layout_parent, position);
                    assert_eq!(*style, expected);
                }
            }
            Some(style)
        }
        None => {
            let outcome = cascade_declarations_with_deps(
                blocks,
                parent,
                position.is_root,
                env,
                applies,
                None,
                worker_fonts,
            );
            if outcome.needs_font_provider {
                return None;
            }
            let (style, adjust_flags) =
                adjust_with_flags(outcome.cascaded, parent, layout_parent, position);
            let style = Arc::new(style);
            l1.add_with_hashes(
                &key,
                base_hash,
                full_hash,
                &style,
                outcome.deps | adjust_flags,
            );
            Some(style)
        }
    }
}

/// What the adjustments of a cascade (`adjust`) take of where its element
/// is and what it is: part of a matched properties cache key, so that its
/// entries are adjusted and shared as they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub is_root: bool,
    /// Its layout parent is a flex or grid container: it is blockified
    /// and its `z-index` applies.
    pub in_flex_or_grid: bool,
    /// Its layout parent is a `-webkit-box`: its `z-index` applies, but it
    /// isn't blockified (Blink's `BlockifiesChildren` leaves `-webkit-box`
    /// out; its inline content goes into anonymous items).
    pub in_webkit_box: bool,
    /// The form control it is, if any (a pseudo-element is none).
    pub control: Option<theme::Control>,
    /// It has a blocking `wheel` listener of its own (a pseudo-element
    /// inherits its element's): what it adds to what it inherits of
    /// `inside_blocking_wheel_event_handler`.
    pub blocking_wheel: bool,
    /// Forced inertness override: `Some(true)` on an HTML element with `inert`
    /// or the document root while a modal dialog is active; `Some(false)` on
    /// the active topmost modal dialog without its own `inert` attribute (so it
    /// escapes an inert ancestor); `None` inherits `parent.is_inert`.
    pub inert: Option<bool>,
    /// Whether this element (or `::backdrop`) is currently in the document's
    /// top layer (CSS Position 4: `static`/`relative`/`sticky` -> `absolute`,
    /// `float: none`, blockified, `contents` -> `block`).
    pub in_top_layer: bool,
    /// The pseudo-element it is of its parent, if it is one.
    pub pseudo: Option<PseudoId>,
}

/// What cascading declaration blocks gives, before the adjustments for
/// where the element is (Blink's style before `StyleAdjuster`): what the
/// matched properties cache keeps.
#[derive(Debug, Clone, PartialEq)]
pub struct Cascaded {
    pub style: ComputedStyle,
    /// What the author set of a form control's background and border.
    pub author: theme::AuthorStyled,
}

pub(crate) struct CascadeOutcome {
    pub(crate) cascaded: Cascaded,
    pub(crate) deps: u16,
    pub(crate) needs_font_provider: bool,
}

/// The cascade of `blocks` (sorted), as [`cascade_blocks`] says, short of
/// the adjustments. A flow-relative longhand sets the physical one of the
/// element's writing direction (Blink's `CSSDirectionAwareResolver`): it
/// is taken to be its parent's, and the cascade done again if the
/// element's own `direction` turns out another and a flow-relative
/// declaration was mapped by the wrong one (Blink cascades `direction`
/// first, as a high-priority property).
pub fn cascade_declarations(
    blocks: &[Block<'_>],
    parent: &ComputedStyle,
    is_root: bool,
    env: &Environment,
    applies: fn(LonghandId) -> bool,
    animated_font_size: Option<f32>,
    fonts: CascadeFonts<'_>,
) -> Cascaded {
    cascade_declarations_with_deps(
        blocks,
        parent,
        is_root,
        env,
        applies,
        animated_font_size,
        fonts,
    )
    .cascaded
}

/// [`cascade_declarations`] together with `ENTRY_HAS_*` dependency flags
/// recorded during the cascade for partial-hit validation and a flag indicating
/// whether a provider-less parallel worker hit a local font-metric lookup.
fn cascade_declarations_with_deps(
    blocks: &[Block<'_>],
    parent: &ComputedStyle,
    is_root: bool,
    env: &Environment,
    applies: fn(LonghandId) -> bool,
    animated_font_size: Option<f32>,
    fonts: CascadeFonts<'_>,
) -> CascadeOutcome {
    cascade_declarations_with_deps_animated(
        blocks,
        parent,
        is_root,
        env,
        applies,
        animated_font_size,
        &[],
        fonts,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal cascade driver threads animated custom property overrides"
)]
fn cascade_declarations_with_deps_animated(
    blocks: &[Block<'_>],
    parent: &ComputedStyle,
    is_root: bool,
    env: &Environment,
    applies: fn(LonghandId) -> bool,
    animated_font_size: Option<f32>,
    animated_custom: &[animation::AnimatedCustomProperty],
    fonts: CascadeFonts<'_>,
) -> CascadeOutcome {
    let parents = parent.writing_direction();
    let outcome = cascade_as(
        blocks,
        parent,
        is_root,
        env,
        applies,
        animated_font_size,
        animated_custom,
        fonts,
        parents,
    );
    if outcome.needs_font_provider {
        return outcome;
    }
    let own = outcome.cascaded.style.writing_direction();
    if outcome.deps & ENTRY_HAS_FLOW_RELATIVE == 0 || own == parents {
        return outcome;
    }
    cascade_as(
        blocks,
        parent,
        is_root,
        env,
        applies,
        animated_font_size,
        animated_custom,
        fonts,
        own,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ApplyOutcome {
    /// Applied a concrete value, `initial`/`inherit`/`unset`, or IACVT (`unset`).
    Applied,
    /// Declaration evaluated to `revert` or `revert-layer` (directly or via
    /// `var()` substitution); caller rolls back the cascade for this property.
    Revert(CssWideKeyword),
}

/// Applies one declaration to `style`, substituting `var()` against `variables`
/// and memoizing shared shorthand `UnparsedValue`s in `substituted`. Returns
/// [`ApplyOutcome::Revert`] without mutating `style` when the declaration
/// resolves to `revert` or `revert-layer`.
fn apply_declaration(
    style: &mut ComputedStyle,
    id: LonghandId,
    declaration: &Declaration,
    parent: &ComputedStyle,
    variables: &computed_style::StyleVariables,
    cx: &ComputeContext,
    substituted: &mut Vec<(Arc<UnparsedValue>, Option<Vec<Declaration>>)>,
) -> ApplyOutcome {
    match &declaration.value {
        Value::CssWide(kw @ (CssWideKeyword::Revert | CssWideKeyword::RevertLayer)) => {
            return ApplyOutcome::Revert(*kw);
        }
        Value::Unparsed(unparsed) => {
            // A shorthand's longhands share one value: substitute and parse it
            // once for them all.
            let i = match substituted
                .iter()
                .position(|(u, _)| Arc::ptr_eq(u, unparsed))
            {
                Some(i) => i,
                None => {
                    let resolved = unparsed.resolve(declaration.id, variables);
                    let index = substituted.len();
                    substituted.push((unparsed.clone(), resolved));
                    index
                }
            };
            let resolved = substituted[i].1.as_ref().and_then(|declarations| {
                if unparsed.is_all_shorthand() {
                    declarations.first()
                } else {
                    declarations.iter().find(|d| d.id == declaration.id)
                }
            });
            // Invalid at computed-value time: `unset`, which is where the
            // cascade started (inherited, or initial), as only the winning
            // declaration of each property is applied.
            if let Some(resolved) = resolved {
                if let Value::CssWide(kw @ (CssWideKeyword::Revert | CssWideKeyword::RevertLayer)) =
                    resolved.value
                {
                    return ApplyOutcome::Revert(kw);
                }
                properties::apply(style, id, resolved, parent, cx);
            }
            return ApplyOutcome::Applied;
        }
        _ => {}
    }
    properties::apply(style, id, declaration, parent, cx);
    ApplyOutcome::Applied
}

/// Collects custom property candidates across `blocks` in descending priority
/// order and computes the element's `StyleVariables` (supporting `revert` /
/// `revert-layer` directly and after `var()` substitution). Returns `None`
/// when no block declares any custom property.
fn compute_element_variables(
    blocks: &[Block<'_>],
    parent: &computed_style::StyleVariables,
) -> Option<computed_style::StyleVariables> {
    let mut candidates: Vec<(&Arc<str>, CascadePriority, CustomDeclared<'_>)> = Vec::new();
    // Names whose highest-priority declaration cannot roll back (neither
    // `revert*` nor `var()`): lower-priority blocks can skip them immediately.
    let mut finalized_small: smallvec::SmallVec<[&str; 8]> = smallvec::SmallVec::new();
    let mut finalized_set: Option<rustc_hash::FxHashSet<&str>> = None;
    // Names whose highest-priority declaration might roll back: retain every
    // lower-priority candidate so a same-layer declaration cannot hide a
    // surviving declaration in an earlier layer.
    let mut rollback_small: smallvec::SmallVec<[&str; 4]> = smallvec::SmallVec::new();
    let mut rollback_set: Option<rustc_hash::FxHashSet<&str>> = None;
    for (priority, block, important, _) in blocks.iter().rev() {
        if !block.has_custom(*important) {
            continue;
        }
        for (name, value) in block.custom_declarations(*important) {
            let is_finalized = match &finalized_set {
                Some(set) => set.contains(&**name),
                None => finalized_small.iter().any(|&existing| existing == &**name),
            };
            if is_finalized {
                continue;
            }
            let declared = CustomDeclared::new(value);
            let is_rollback = match &rollback_set {
                Some(set) => set.contains(&**name),
                None => rollback_small.iter().any(|&existing| existing == &**name),
            };
            if !is_rollback {
                if declared.may_revert() {
                    match &mut rollback_set {
                        Some(set) => {
                            set.insert(name);
                        }
                        None if rollback_small.len() < 4 => {
                            rollback_small.push(name);
                        }
                        None => {
                            let mut set: rustc_hash::FxHashSet<&str> =
                                rollback_small.iter().copied().collect();
                            set.insert(name);
                            rollback_set = Some(set);
                        }
                    }
                } else {
                    match &mut finalized_set {
                        Some(set) => {
                            set.insert(name);
                        }
                        None if finalized_small.len() < 8 => {
                            finalized_small.push(name);
                        }
                        None => {
                            let mut set: rustc_hash::FxHashSet<&str> =
                                finalized_small.iter().copied().collect();
                            set.insert(name);
                            finalized_set = Some(set);
                        }
                    }
                }
            }
            candidates.push((name, *priority, declared));
        }
    }
    (!candidates.is_empty()).then(|| {
        compute_custom_properties_with_rollback(
            parent,
            &candidates,
            RevertCutoff::combine,
            RevertCutoff::allows,
        )
    })
}

/// Resolves `font-size` across `blocks` in descending priority order (scanning
/// only blocks with `has_font_size`), honoring `revert` / `revert-layer` both
/// directly and after `var()` substitution.
fn apply_font_size(
    blocks: &[Block<'_>],
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    variables: &computed_style::StyleVariables,
    font_cx: &ComputeContext,
    substituted: &mut Vec<(Arc<UnparsedValue>, Option<Vec<Declaration>>)>,
) {
    let mut cutoff: Option<RevertCutoff> = None;
    for (priority, block, important, _) in blocks.iter().rev() {
        if !block.has_font_size(*important) {
            continue;
        }
        if let Some(active) = cutoff
            && !active.allows(*priority)
        {
            continue;
        }
        let Some(declaration) = block
            .declarations(*important)
            .rev()
            .find(|declaration| declaration.id == LonghandId::FontSize)
        else {
            continue;
        };
        match apply_declaration(
            style,
            LonghandId::FontSize,
            declaration,
            parent,
            variables,
            font_cx,
            substituted,
        ) {
            ApplyOutcome::Applied => return,
            ApplyOutcome::Revert(keyword) => {
                cutoff = Some(RevertCutoff::combine(cutoff, *priority, keyword));
            }
        }
    }
}

/// Resolves the `FontDescription` metric properties (`font-family`,
/// `font-weight`, `font-style`, `font-stretch`, `font-variation-settings`,
/// `font-feature-settings`, `font-optical-sizing`, `font-size-adjust`) across
/// `blocks` in descending priority order, honoring `revert` / `revert-layer`
/// so `ex`/`cap`/`ch`/`ic` and `lh` see the element's final font regardless of
/// declaration order.
#[expect(
    clippy::too_many_arguments,
    reason = "cascade stage helper shares active cascade state directly"
)]
fn apply_font_metric_properties(
    blocks: &[Block<'_>],
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    variables: &computed_style::StyleVariables,
    cx: &ComputeContext,
    applies: fn(LonghandId) -> bool,
    seen: &mut Declared,
    substituted: &mut Vec<(Arc<UnparsedValue>, Option<Vec<Declaration>>)>,
) {
    let mut cutoffs = RevertCutoffs::default();
    for (priority, block, important, _) in blocks.iter().rev() {
        if !block.has_font_metric_prop(*important) {
            continue;
        }
        for declaration in block.declarations(*important).rev() {
            let id = declaration.id;
            if !id.is_font_metric_property() {
                continue;
            }
            let index = id.index();
            if seen.contains(index) || !applies(id) {
                continue;
            }
            if !cutoffs.is_empty() && !cutoffs.allows(id, *priority) {
                continue;
            }
            match apply_declaration(style, id, declaration, parent, variables, cx, substituted) {
                ApplyOutcome::Applied => {
                    seen.insert(index);
                }
                ApplyOutcome::Revert(keyword) => {
                    cutoffs.record(id, *priority, keyword);
                }
            }
        }
    }
    // Every `has_font_metric_prop` block was scanned; mark all applicable
    // font-metric properties seen so Pass 2 skips them even if all
    // declarations reverted.
    for id in LonghandId::FONT_METRIC_PROPS {
        if applies(id) {
            seen.insert(id.index());
        }
    }
}

/// Resolves `line-height` across `blocks` in descending priority order
/// (scanning only blocks with `has_line_height`), honoring `revert` /
/// `revert-layer` so `lh` reads the element's own computed `line-height`
/// regardless of declaration order.
fn apply_line_height(
    blocks: &[Block<'_>],
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    variables: &computed_style::StyleVariables,
    cx: &ComputeContext,
    substituted: &mut Vec<(Arc<UnparsedValue>, Option<Vec<Declaration>>)>,
) {
    let mut cutoff: Option<RevertCutoff> = None;
    for (priority, block, important, _) in blocks.iter().rev() {
        if !block.has_line_height(*important) {
            continue;
        }
        if let Some(active) = cutoff
            && !active.allows(*priority)
        {
            continue;
        }
        let Some(declaration) = block
            .declarations(*important)
            .rev()
            .find(|declaration| declaration.id == LonghandId::LineHeight)
        else {
            continue;
        };
        match apply_declaration(
            style,
            LonghandId::LineHeight,
            declaration,
            parent,
            variables,
            cx,
            substituted,
        ) {
            ApplyOutcome::Applied => return,
            ApplyOutcome::Revert(keyword) => {
                cutoff = Some(RevertCutoff::combine(cutoff, *priority, keyword));
            }
        }
    }
}

/// Pre-pass summary of `blocks` in O(blocks) bit-checks so `cascade_as` and
/// `cascade_inherited_only` skip unused high-priority passes, `Arc::clone(&style.font)`,
/// and `RareComputeContext` stack initialization on the common fast path.
#[derive(Clone, Copy)]
struct BlockNeeds {
    has_font_size: bool,
    has_font_metric_prop: bool,
    has_line_height: bool,
    has_color_scheme: bool,
    needs_high_priority_font: bool,
    needs_pass2_font_metrics: bool,
    needs_rare: bool,
}

#[inline]
fn scan_block_needs(blocks: &[Block<'_>], is_root: bool) -> BlockNeeds {
    let mut has_font_size = false;
    let mut has_font_metric_prop = false;
    let mut has_line_height = false;
    let mut has_color_scheme = false;
    let mut uses_local = false;
    let mut uses_rare = false;
    let mut has_unparsed = false;
    for (_, block, important, _) in blocks {
        has_font_size |= block.has_font_size(*important);
        has_font_metric_prop |= block.has_font_metric_prop(*important);
        has_line_height |= block.has_line_height(*important);
        has_color_scheme |= block.has_color_scheme(*important);
        uses_local |= block.uses_local_font_metric();
        uses_rare |= block.uses_rare_unit();
        has_unparsed |= block.has_unparsed();
    }
    let has_font_or_lh = has_font_metric_prop || has_line_height;
    let needs_high_priority_font = is_root || uses_local || (has_unparsed && has_font_or_lh);
    let needs_pass2_font_metrics = is_root || uses_local || has_unparsed;
    let needs_rare = is_root || uses_rare || has_unparsed;
    BlockNeeds {
        has_font_size,
        has_font_metric_prop,
        has_line_height,
        has_color_scheme,
        needs_high_priority_font,
        needs_pass2_font_metrics,
        needs_rare,
    }
}

/// Resolves `color-scheme` across `blocks` in descending priority order
/// (scanning only blocks with `has_color_scheme`), honoring `revert` /
/// `revert-layer`, so `light-dark()` and system colors read the element's own
/// used color scheme regardless of declaration order.
fn apply_color_scheme(
    blocks: &[Block<'_>],
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    variables: &computed_style::StyleVariables,
    cx: &ComputeContext,
    substituted: &mut Vec<(Arc<UnparsedValue>, Option<Vec<Declaration>>)>,
) {
    let mut cutoff: Option<RevertCutoff> = None;
    for (priority, block, important, _) in blocks.iter().rev() {
        if !block.has_color_scheme(*important) {
            continue;
        }
        if let Some(active) = cutoff
            && !active.allows(*priority)
        {
            continue;
        }
        let Some(declaration) = block
            .declarations(*important)
            .rev()
            .find(|declaration| declaration.id == LonghandId::ColorScheme)
        else {
            continue;
        };
        match apply_declaration(
            style,
            LonghandId::ColorScheme,
            declaration,
            parent,
            variables,
            cx,
            substituted,
        ) {
            ApplyOutcome::Applied => return,
            ApplyOutcome::Revert(keyword) => {
                cutoff = Some(RevertCutoff::combine(cutoff, *priority, keyword));
            }
        }
    }
}

/// [`cascade_declarations`] with the flow-relative longhands mapped by
/// `writing_direction`; records `ENTRY_HAS_*` dependency flags and whether a
/// provider-less worker encountered a local font-metric lookup.
///
/// Walks `blocks` from highest priority down and applies each winning
/// declaration directly into `style` (guarded by a `Declared` bitset, as in
/// Stylo and Ladybird) rather than materializing a full per-longhand winners
/// table on the stack. Custom properties, `font-size`, and `color-scheme` are
/// resolved in a fast pre-pass; when any block uses local font-metric units
/// (or combines `var()` with font/line-height declarations), or on `:root`,
/// `FontDescription` metric properties and `line-height` are also resolved in
/// CSS Values 4 § 6.1.1 high-priority order before Pass 2.
#[expect(
    clippy::too_many_arguments,
    reason = "internal cascade driver passes resolved cascade inputs directly"
)]
fn cascade_as(
    blocks: &[Block<'_>],
    parent: &ComputedStyle,
    is_root: bool,
    env: &Environment,
    applies: fn(LonghandId) -> bool,
    animated_font_size: Option<f32>,
    animated_custom: &[animation::AnimatedCustomProperty],
    fonts: CascadeFonts<'_>,
    writing_direction: computed_style::WritingDirectionMode,
) -> CascadeOutcome {
    if fonts.property_registry.is_some_and(|r| !r.is_empty()) || !animated_custom.is_empty() {
        let empty;
        let registry = match fonts.property_registry {
            Some(reg) if !reg.is_empty() => reg,
            _ => {
                empty = css::PropertyRegistry::empty();
                &empty
            }
        };
        return crate::registered_cascade::cascade_as_registered(
            blocks,
            parent,
            is_root,
            env,
            applies,
            animated_font_size,
            fonts,
            writing_direction,
            registry,
            animated_custom,
        );
    }
    let font_metrics = fonts.provider;
    let mut style = properties::cascade_start(parent);
    // Keep newly computed custom properties in a local until after `apply` so
    // `apply_declaration` can borrow `&variables` without cloning `StyleVariables`
    // (when no custom properties are declared, `style.variables` already holds
    // `parent.variables` from `cascade_start`).
    let own_variables = compute_element_variables(blocks, &parent.variables);
    let variables = own_variables.as_ref().unwrap_or(&parent.variables);

    let needs = scan_block_needs(blocks, is_root);

    let mut substituted: Vec<(Arc<UnparsedValue>, Option<Vec<Declaration>>)> = Vec::new();
    let inherited_viewport_used = std::cell::Cell::new(false);
    let non_inherited_viewport_used = std::cell::Cell::new(false);
    let non_inherited_em_used = std::cell::Cell::new(false);
    let non_inherited_color_scheme_used = std::cell::Cell::new(false);
    let inherited_font_metric_used = std::cell::Cell::new(false);
    let non_inherited_font_metric_used = std::cell::Cell::new(false);
    let non_inherited_lh_used = std::cell::Cell::new(false);
    let inherited_root_font_metric_used = std::cell::Cell::new(false);
    let non_inherited_root_font_metric_used = std::cell::Cell::new(false);
    let container_units_used = std::cell::Cell::new(ContainerUnitAxes::NONE);
    let needs_font_provider = std::cell::Cell::new(false);
    let needs_provider_cell = font_metrics.is_none().then_some(&needs_font_provider);
    let stage_a_root_source = if is_root {
        Some((&*parent.font, parent.line_height))
    } else {
        fonts.root_source
    };

    let mut seen = Declared::default();
    let mut resolved_non_root = env.root_font;

    // Stage A / B / D pre-pass: only build `font_cx` (and its cold `RareComputeContext`)
    // when at least one block actually declares `font-size`, a font-metric
    // property, or `color-scheme`.
    let run_font_size =
        animated_font_size.is_none() && needs.has_font_size && applies(LonghandId::FontSize);
    let run_font_metrics = needs.needs_high_priority_font && needs.has_font_metric_prop;
    let run_color_scheme = needs.has_color_scheme && applies(LonghandId::ColorScheme);
    if let Some(font_size) = animated_font_size {
        if style.font.size != font_size {
            style.font_mut().size = font_size;
        }
        seen.insert(LonghandId::FontSize.index());
    }
    if run_font_size || run_font_metrics || run_color_scheme {
        let font_rare = needs.needs_rare.then(|| RareComputeContext {
            root_font: env.root_font,
            root_font_source: stage_a_root_source,
            root_lh_source: None,
            resolved_root_font: std::cell::Cell::new(None),
            font_metrics,
            font_for_metrics: Some(&parent.font),
            cached_font_metrics: std::cell::Cell::new(None),
            lh_line_height: parent.line_height,
            lh_font_for_metrics: Some(&parent.font),
            font_metric_used: Some(&inherited_font_metric_used),
            lh_used: None,
            root_font_metric_used: Some(&inherited_root_font_metric_used),
            needs_font_provider: needs_provider_cell,
            container_sizes: fonts.container_sizes,
            container_units_used: Some(&container_units_used),
        });
        let font_cx = ComputeContext {
            font_size: parent.font.size,
            parent_font_size: parent.font.size,
            root_font_size: env.root_font.font_size,
            color_scheme: parent.used_color_scheme(),
            link_colors: env.link_colors,
            system_colors: &env.system_colors,
            viewport: Some((env.viewport, &inherited_viewport_used)),
            em_used: None,
            color_scheme_used: None,
            rare: font_rare.as_ref(),
        };
        if run_font_size {
            apply_font_size(
                blocks,
                &mut style,
                parent,
                variables,
                &font_cx,
                &mut substituted,
            );
            seen.insert(LonghandId::FontSize.index());
        }
        if run_font_metrics {
            apply_font_metric_properties(
                blocks,
                &mut style,
                parent,
                variables,
                &font_cx,
                applies,
                &mut seen,
                &mut substituted,
            );
        }
        if run_color_scheme {
            apply_color_scheme(
                blocks,
                &mut style,
                parent,
                variables,
                &font_cx,
                &mut substituted,
            );
            seen.insert(LonghandId::ColorScheme.index());
        }
        if !is_root && let Some(r) = font_rare.as_ref().and_then(|r| r.resolved_root_font.get()) {
            resolved_non_root = r;
        }
    }

    // `style.font` is final now; clone its `Arc` only when Stage C or Pass 2
    // can actually query font metrics (zero atomic ops on the common fast path).
    let own_font = needs
        .needs_pass2_font_metrics
        .then(|| Arc::clone(&style.font));

    // Stage C: `line-height` when needed and at least one block declares it.
    let mut lh_cached_metrics = None;
    let mut lh_resolved_root = None;
    if needs.needs_high_priority_font && needs.has_line_height && applies(LonghandId::LineHeight) {
        let (lh_root_font, lh_root_source, lh_root_lh_source) = if is_root {
            if font_metrics.is_some() {
                (
                    RootFontMetrics::unresolved(style.font.size),
                    own_font.as_deref().map(|f| (f, style.line_height)),
                    Some((&*parent.font, parent.line_height)),
                )
            } else {
                let metrics = if Arc::ptr_eq(&style.font, &parent.font) {
                    env.root_font.as_font_relative_metrics()
                } else {
                    css::FontRelativeMetrics::fallback(style.font.size)
                };
                (
                    RootFontMetrics {
                        font_size: style.font.size,
                        ex: metrics.x_height,
                        cap: metrics.cap_height,
                        ch: metrics.zero_advance,
                        ic: metrics.ideograph_advance,
                        lh: env.root_font.lh,
                        resolved: true,
                    },
                    None,
                    None,
                )
            }
        } else {
            (resolved_non_root, fonts.root_source, None)
        };
        let lh_rare = RareComputeContext {
            root_font: lh_root_font,
            root_font_source: lh_root_source,
            root_lh_source: lh_root_lh_source,
            resolved_root_font: std::cell::Cell::new(None),
            font_metrics,
            font_for_metrics: own_font.as_deref(),
            cached_font_metrics: std::cell::Cell::new(None),
            lh_line_height: parent.line_height,
            lh_font_for_metrics: Some(&parent.font),
            font_metric_used: Some(&inherited_font_metric_used),
            lh_used: None,
            root_font_metric_used: Some(&inherited_root_font_metric_used),
            needs_font_provider: needs_provider_cell,
            container_sizes: fonts.container_sizes,
            container_units_used: Some(&container_units_used),
        };
        let lh_cx = ComputeContext {
            font_size: style.font.size,
            parent_font_size: parent.font.size,
            root_font_size: lh_root_font.font_size,
            color_scheme: parent.used_color_scheme(),
            link_colors: env.link_colors,
            system_colors: &env.system_colors,
            viewport: Some((env.viewport, &inherited_viewport_used)),
            em_used: None,
            color_scheme_used: None,
            rare: Some(&lh_rare),
        };
        apply_line_height(
            blocks,
            &mut style,
            parent,
            variables,
            &lh_cx,
            &mut substituted,
        );
        seen.insert(LonghandId::LineHeight.index());
        lh_cached_metrics = lh_rare.cached_font_metrics.get();
        lh_resolved_root = lh_rare.resolved_root_font.get();
    }

    // Pass 2: apply all remaining winning longhands directly from highest
    // priority down, each block from its end so the later of a flow-relative
    // property and its physical counterpart wins.
    let (pass2_root_font, pass2_root_source) = if is_root {
        if font_metrics.is_some() {
            let own_metrics = lh_cached_metrics
                .or_else(|| lh_resolved_root.map(RootFontMetrics::as_font_relative_metrics));
            match own_metrics {
                Some(metrics) => (
                    RootFontMetrics::from_font(style.font.size, style.line_height, metrics),
                    None,
                ),
                None => (
                    RootFontMetrics::unresolved(style.font.size),
                    own_font.as_deref().map(|f| (f, style.line_height)),
                ),
            }
        } else {
            let metrics = if Arc::ptr_eq(&style.font, &parent.font) {
                env.root_font.as_font_relative_metrics()
            } else {
                css::FontRelativeMetrics::fallback(style.font.size)
            };
            (
                RootFontMetrics::from_font(style.font.size, style.line_height, metrics),
                None,
            )
        }
    } else {
        (
            lh_resolved_root.unwrap_or(resolved_non_root),
            fonts.root_source,
        )
    };
    let used_color_scheme = style.used_color_scheme();
    let rare_inherited = needs.needs_rare.then(|| RareComputeContext {
        root_font: pass2_root_font,
        root_font_source: pass2_root_source,
        root_lh_source: None,
        resolved_root_font: std::cell::Cell::new(None),
        font_metrics,
        font_for_metrics: own_font.as_deref(),
        cached_font_metrics: std::cell::Cell::new(lh_cached_metrics),
        lh_line_height: style.line_height,
        lh_font_for_metrics: own_font.as_deref(),
        font_metric_used: Some(&inherited_font_metric_used),
        lh_used: None,
        root_font_metric_used: Some(&inherited_root_font_metric_used),
        needs_font_provider: needs_provider_cell,
        container_sizes: fonts.container_sizes,
        container_units_used: Some(&container_units_used),
    });
    let cx_inherited = ComputeContext {
        font_size: style.font.size,
        parent_font_size: parent.font.size,
        root_font_size: pass2_root_font.font_size,
        color_scheme: used_color_scheme,
        link_colors: env.link_colors,
        system_colors: &env.system_colors,
        viewport: Some((env.viewport, &inherited_viewport_used)),
        em_used: None,
        color_scheme_used: None,
        rare: rare_inherited.as_ref(),
    };
    let rare_non_inherited = needs.needs_rare.then(|| RareComputeContext {
        root_font: pass2_root_font,
        root_font_source: pass2_root_source,
        root_lh_source: None,
        resolved_root_font: std::cell::Cell::new(None),
        font_metrics,
        font_for_metrics: own_font.as_deref(),
        cached_font_metrics: std::cell::Cell::new(lh_cached_metrics),
        lh_line_height: style.line_height,
        lh_font_for_metrics: own_font.as_deref(),
        font_metric_used: Some(&non_inherited_font_metric_used),
        lh_used: Some(&non_inherited_lh_used),
        root_font_metric_used: Some(&non_inherited_root_font_metric_used),
        needs_font_provider: needs_provider_cell,
        container_sizes: fonts.container_sizes,
        container_units_used: Some(&container_units_used),
    });
    let cx_non_inherited = ComputeContext {
        font_size: style.font.size,
        parent_font_size: parent.font.size,
        root_font_size: pass2_root_font.font_size,
        color_scheme: used_color_scheme,
        link_colors: env.link_colors,
        system_colors: &env.system_colors,
        viewport: Some((env.viewport, &non_inherited_viewport_used)),
        em_used: Some(&non_inherited_em_used),
        color_scheme_used: Some(&non_inherited_color_scheme_used),
        rare: rare_non_inherited.as_ref(),
    };
    let mut flow_relative = false;
    // What the author set of a form control's background and border (Blink's
    // `HasAuthorBackground`, `HasAuthorBorder`, `HasAuthorBorderRadius`): with
    // them it is drawn as CSS does.
    let mut author = theme::AuthorStyled::default();
    let mut cutoffs = RevertCutoffs::default();
    let filter_applies = !std::ptr::fn_addr_eq(applies, all_longhands as fn(LonghandId) -> bool);
    for (priority, block, important, _) in blocks.iter().rev() {
        let is_author = priority.is_author();
        for declaration in block.declarations(*important).rev() {
            let id = declaration.id.physical_for(writing_direction);
            flow_relative |= id != declaration.id;
            let index = id.index();
            if seen.contains(index) || (filter_applies && !applies(id)) {
                continue;
            }
            if !cutoffs.is_empty() && !cutoffs.allows(id, *priority) {
                continue;
            }
            let cx = if id.is_inherited() {
                &cx_inherited
            } else {
                &cx_non_inherited
            };
            match apply_declaration(
                &mut style,
                id,
                declaration,
                parent,
                variables,
                cx,
                &mut substituted,
            ) {
                ApplyOutcome::Applied => {
                    seen.insert(index);
                    if is_author {
                        author.background |= id.is_background();
                        author.border |= id.is_border();
                        author.border_radius |= id.is_border_radius();
                    }
                }
                ApplyOutcome::Revert(keyword) => {
                    cutoffs.record(id, *priority, keyword);
                }
            }
        }
    }

    if let Some(own) = own_variables {
        style.variables = own;
    }
    properties::finish(&mut style, parent);
    let non_inherited_viewport = non_inherited_viewport_used.get();
    let non_inherited_font_metric = non_inherited_font_metric_used.get();
    let non_inherited_root_font_metric = non_inherited_root_font_metric_used.get();
    let mut unit_flags = UnitFlags::NONE;
    if inherited_viewport_used.get() || non_inherited_viewport {
        unit_flags = unit_flags.union(UnitFlags::VIEWPORT);
    }
    if inherited_font_metric_used.get() || non_inherited_font_metric {
        unit_flags = unit_flags.union(UnitFlags::FONT_METRIC);
    }
    if inherited_root_font_metric_used.get() || non_inherited_root_font_metric {
        unit_flags = unit_flags.union(UnitFlags::ROOT_FONT_METRIC);
    }
    let used_container_axes = container_units_used.get();
    if !used_container_axes.is_empty() {
        unit_flags = unit_flags.union(UnitFlags::CONTAINER_UNITS);
        if let Some(sink) = fonts.container_units_used {
            sink.set(sink.get().union(used_container_axes));
        }
    }
    style.unit_flags = unit_flags;
    let mut deps: u16 = 0;
    if non_inherited_em_used.get() {
        deps |= ENTRY_HAS_NON_INHERITED_EM;
    }
    if flow_relative {
        deps |= ENTRY_HAS_FLOW_RELATIVE;
    }
    if non_inherited_viewport {
        deps |= ENTRY_HAS_NON_INHERITED_VIEWPORT;
    }
    if non_inherited_color_scheme_used.get() {
        deps |= ENTRY_HAS_NON_INHERITED_COLOR_SCHEME;
    }
    if non_inherited_font_metric {
        deps |= ENTRY_HAS_NON_INHERITED_FONT_METRIC;
    }
    if non_inherited_lh_used.get() {
        deps |= ENTRY_HAS_NON_INHERITED_LH;
    }
    if non_inherited_root_font_metric {
        deps |= ENTRY_HAS_NON_INHERITED_ROOT_FONT_METRIC;
    }
    CascadeOutcome {
        cascaded: Cascaded { style, author },
        deps,
        needs_font_provider: needs_font_provider.get(),
    }
}

/// Applies only custom properties and inherited longhand declarations from
/// `blocks` onto `style` (which already holds `parent`'s inherited values and
/// a cached entry's non-inherited fields) for an MPC partial hit (never called
/// for `:root`). Returns `true` if a provider-less worker encountered a local
/// font-metric lookup and must delegate to the main thread.
fn cascade_inherited_only(
    style: &mut ComputedStyle,
    blocks: &[Block<'_>],
    parent: &ComputedStyle,
    env: &Environment,
    applies: fn(LonghandId) -> bool,
    fonts: CascadeFonts<'_>,
) -> bool {
    let font_metrics = fonts.provider;
    let own_variables = compute_element_variables(blocks, &parent.variables);
    let variables = own_variables.as_ref().unwrap_or(&parent.variables);

    let needs = scan_block_needs(blocks, false);

    let mut substituted: Vec<(Arc<UnparsedValue>, Option<Vec<Declaration>>)> = Vec::new();
    let inherited_viewport_used = std::cell::Cell::new(false);
    let inherited_font_metric_used = std::cell::Cell::new(false);
    let inherited_root_font_metric_used = std::cell::Cell::new(false);
    let container_units_used = std::cell::Cell::new(ContainerUnitAxes::NONE);
    let needs_font_provider = std::cell::Cell::new(false);
    let needs_provider_cell = font_metrics.is_none().then_some(&needs_font_provider);

    let mut seen = Declared::default();
    let mut resolved_root = env.root_font;
    let run_font_size = needs.has_font_size && applies(LonghandId::FontSize);
    let run_font_metrics = needs.needs_high_priority_font && needs.has_font_metric_prop;
    let run_color_scheme = needs.has_color_scheme && applies(LonghandId::ColorScheme);
    if run_font_size || run_font_metrics || run_color_scheme {
        let font_rare = needs.needs_rare.then(|| RareComputeContext {
            root_font: env.root_font,
            root_font_source: fonts.root_source,
            root_lh_source: None,
            resolved_root_font: std::cell::Cell::new(None),
            font_metrics,
            font_for_metrics: Some(&parent.font),
            cached_font_metrics: std::cell::Cell::new(None),
            lh_line_height: parent.line_height,
            lh_font_for_metrics: Some(&parent.font),
            font_metric_used: Some(&inherited_font_metric_used),
            lh_used: None,
            root_font_metric_used: Some(&inherited_root_font_metric_used),
            needs_font_provider: needs_provider_cell,
            container_sizes: fonts.container_sizes,
            container_units_used: Some(&container_units_used),
        });
        let font_cx = ComputeContext {
            font_size: parent.font.size,
            parent_font_size: parent.font.size,
            root_font_size: env.root_font.font_size,
            color_scheme: parent.used_color_scheme(),
            link_colors: env.link_colors,
            system_colors: &env.system_colors,
            viewport: Some((env.viewport, &inherited_viewport_used)),
            em_used: None,
            color_scheme_used: None,
            rare: font_rare.as_ref(),
        };
        if run_font_size {
            apply_font_size(blocks, style, parent, variables, &font_cx, &mut substituted);
            seen.insert(LonghandId::FontSize.index());
        }
        if run_font_metrics {
            apply_font_metric_properties(
                blocks,
                style,
                parent,
                variables,
                &font_cx,
                applies,
                &mut seen,
                &mut substituted,
            );
        }
        if run_color_scheme {
            apply_color_scheme(blocks, style, parent, variables, &font_cx, &mut substituted);
            seen.insert(LonghandId::ColorScheme.index());
        }
        if let Some(r) = font_rare.as_ref().and_then(|r| r.resolved_root_font.get()) {
            resolved_root = r;
        }
    }

    let own_font = needs
        .needs_pass2_font_metrics
        .then(|| Arc::clone(&style.font));
    let mut lh_cached_metrics = None;
    let mut lh_resolved_root = None;
    if needs.needs_high_priority_font && needs.has_line_height && applies(LonghandId::LineHeight) {
        let lh_rare = RareComputeContext {
            root_font: resolved_root,
            root_font_source: fonts.root_source,
            root_lh_source: None,
            resolved_root_font: std::cell::Cell::new(None),
            font_metrics,
            font_for_metrics: own_font.as_deref(),
            cached_font_metrics: std::cell::Cell::new(None),
            lh_line_height: parent.line_height,
            lh_font_for_metrics: Some(&parent.font),
            font_metric_used: Some(&inherited_font_metric_used),
            lh_used: None,
            root_font_metric_used: Some(&inherited_root_font_metric_used),
            needs_font_provider: needs_provider_cell,
            container_sizes: fonts.container_sizes,
            container_units_used: Some(&container_units_used),
        };
        let lh_cx = ComputeContext {
            font_size: style.font.size,
            parent_font_size: parent.font.size,
            root_font_size: resolved_root.font_size,
            color_scheme: parent.used_color_scheme(),
            link_colors: env.link_colors,
            system_colors: &env.system_colors,
            viewport: Some((env.viewport, &inherited_viewport_used)),
            em_used: None,
            color_scheme_used: None,
            rare: Some(&lh_rare),
        };
        apply_line_height(blocks, style, parent, variables, &lh_cx, &mut substituted);
        seen.insert(LonghandId::LineHeight.index());
        lh_cached_metrics = lh_rare.cached_font_metrics.get();
        lh_resolved_root = lh_rare.resolved_root_font.get();
    }

    let pass2_root = lh_resolved_root.unwrap_or(resolved_root);
    let rare = needs.needs_rare.then(|| RareComputeContext {
        root_font: pass2_root,
        root_font_source: fonts.root_source,
        root_lh_source: None,
        resolved_root_font: std::cell::Cell::new(None),
        font_metrics,
        font_for_metrics: own_font.as_deref(),
        cached_font_metrics: std::cell::Cell::new(lh_cached_metrics),
        lh_line_height: style.line_height,
        lh_font_for_metrics: own_font.as_deref(),
        font_metric_used: Some(&inherited_font_metric_used),
        lh_used: None,
        root_font_metric_used: Some(&inherited_root_font_metric_used),
        needs_font_provider: needs_provider_cell,
        container_sizes: fonts.container_sizes,
        container_units_used: Some(&container_units_used),
    });
    let cx = ComputeContext {
        font_size: style.font.size,
        parent_font_size: parent.font.size,
        root_font_size: pass2_root.font_size,
        color_scheme: style.used_color_scheme(),
        link_colors: env.link_colors,
        system_colors: &env.system_colors,
        viewport: Some((env.viewport, &inherited_viewport_used)),
        em_used: None,
        color_scheme_used: None,
        rare: rare.as_ref(),
    };
    let mut cutoffs = RevertCutoffs::default();
    let filter_applies = !std::ptr::fn_addr_eq(applies, all_longhands as fn(LonghandId) -> bool);
    for (priority, block, important, _) in blocks.iter().rev() {
        if !block.has_inherited(*important) {
            continue;
        }
        for declaration in block.declarations(*important).rev() {
            let id = declaration.id;
            if !id.is_inherited() {
                continue;
            }
            let index = id.index();
            if seen.contains(index) || (filter_applies && !applies(id)) {
                continue;
            }
            if !cutoffs.is_empty() && !cutoffs.allows(id, *priority) {
                continue;
            }
            match apply_declaration(
                style,
                id,
                declaration,
                parent,
                variables,
                &cx,
                &mut substituted,
            ) {
                ApplyOutcome::Applied => {
                    seen.insert(index);
                }
                ApplyOutcome::Revert(keyword) => {
                    cutoffs.record(id, *priority, keyword);
                }
            }
        }
    }

    if let Some(own) = own_variables {
        style.variables = own;
    }
    let mut inherited_flags = UnitFlags::NONE;
    if inherited_viewport_used.get() {
        inherited_flags = inherited_flags.union(UnitFlags::VIEWPORT);
    }
    if inherited_font_metric_used.get() {
        inherited_flags = inherited_flags.union(UnitFlags::FONT_METRIC);
    }
    if inherited_root_font_metric_used.get() {
        inherited_flags = inherited_flags.union(UnitFlags::ROOT_FONT_METRIC);
    }
    let used_container_axes = container_units_used.get();
    if !used_container_axes.is_empty() {
        inherited_flags = inherited_flags.union(UnitFlags::CONTAINER_UNITS);
        if let Some(sink) = fonts.container_units_used {
            sink.set(sink.get().union(used_container_axes));
        }
    }
    style.unit_flags = style.unit_flags.union(inherited_flags);
    needs_font_provider.get()
}

/// The longhands a cascade has a winning declaration for (Blink's
/// `CascadeMap::native_property_bits_`), by their index: a few for most
/// elements, of some two hundred and fifty longhands.
#[derive(Default)]
pub struct Declared([u64; Declared::WORDS]);

impl Declared {
    pub const WORDS: usize = LonghandId::COUNT.div_ceil(64);

    #[inline]
    pub fn contains(&self, index: usize) -> bool {
        self.0[index / 64] & (1 << (index % 64)) != 0
    }

    #[inline]
    pub fn insert(&mut self, index: usize) {
        self.0[index / 64] |= 1 << (index % 64);
    }

    /// The indexes, in order.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "`bits` isn't 0 there; `word * 64 + bit` is an index that was inserted"
    )]
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(word, &bits)| {
            let mut bits = bits;
            std::iter::from_fn(move || {
                (bits != 0).then(|| {
                    let bit = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    word * 64 + bit
                })
            })
        })
    }
}

/// `cascaded`'s adjustments for where the element is and what it is
/// (Blink's `StyleAdjuster::AdjustComputedStyle`), as [`cascade_blocks`]
/// says.
pub fn adjust(
    cascaded: Cascaded,
    parent: &ComputedStyle,
    layout_parent: &ComputedStyle,
    position: Position,
) -> ComputedStyle {
    adjust_with_flags(cascaded, parent, layout_parent, position).0
}

fn adjust_with_flags(
    cascaded: Cascaded,
    parent: &ComputedStyle,
    layout_parent: &ComputedStyle,
    position: Position,
) -> (ComputedStyle, u16) {
    let Position {
        is_root,
        in_flex_or_grid,
        in_webkit_box,
        control,
        blocking_wheel,
        inert,
        in_top_layer,
        pseudo,
    } = position;
    debug_assert_eq!(in_flex_or_grid, layout_parent.display.blockifies_children());
    debug_assert_eq!(in_webkit_box, layout_parent.display.is_webkit_box());
    let Cascaded { mut style, author } = cascaded;
    style.inside_blocking_wheel_event_handler |= blocking_wheel;
    if let Some(inert) = inert {
        style.is_inert = inert;
    }
    style.effective_appearance = theme::effective_appearance(control, style.appearance, author);
    if control.is_some_and(theme::Control::is_menu_list_inner) {
        theme::adjust_menu_list_inner(&mut style, parent);
    }
    // The theme's `display` comes after the text decorations' check, as
    // Blink adjusts it after `StyleAdjuster::AdjustComputedStyle`.
    let mut display = style.display;
    theme::adjust_style(&mut style);
    style.original_display = style.display;
    // Non-root top-layer boxes are always out of flow (CSS Position 4 "Top
    // Layer", Blink's `StyleAdjuster::AdjustComputedStyle`): `static`,
    // `relative`, and `sticky` compute to `absolute`, which also forces
    // `float: none`, blockification, and text-decoration stopping below. The
    // root element stays in-flow when fullscreened so offset properties on
    // `:root` remain no-ops.
    if in_top_layer
        && !is_root
        && matches!(
            style.position,
            computed_style::Position::Static
                | computed_style::Position::Relative
                | computed_style::Position::Sticky
        )
    {
        style.position = computed_style::Position::Absolute;
    }
    // An out-of-flow box doesn't float (CSS 2 § 9.7; Blink's
    // `StyleAdjuster::AdjustComputedStyle`).
    if style.is_out_of_flow() {
        style.float = Float::None;
    }
    // The root element, flex and grid items, out-of-flow boxes and floats
    // are blockified (css-display, "automatic box type transformations";
    // Blink's `StyleAdjuster::AdjustStyleForDisplay`). A container's
    // children are styled again with it, so they follow when its `display`
    // changes.
    if is_root || in_flex_or_grid || style.is_out_of_flow() || style.float != Float::None {
        style.display = style.display.blockified();
        display = display.blockified();
    }
    // An ancestor's text decorations aren't drawn in an atomic inline, a
    // float or an out-of-flow box, which start with their own (css-text-
    // decor 3, "Line Decoration"; Blink's `StopPropagateTextDecorations`).
    let stop_propagate =
        display.is_atomic_inline() || style.float != Float::None || style.is_out_of_flow();
    if stop_propagate {
        let empty = ComputedStyle::empty_applied_text_decorations();
        let decorations = style.applied_text_decorations_from(&empty);
        if decorations != style.rare_inherited.applied_text_decorations {
            style.rare_inherited_mut().applied_text_decorations = decorations;
        }
    }
    // `contents` isn't blockified, but the root element and top-layer boxes
    // always generate a box (css-display 3 / css-position 4).
    if (is_root || in_top_layer) && style.display == Display::Contents {
        style.display = Display::Block;
    }
    // A `-webkit-box` with a vertical `-webkit-line-clamp` is a line clamp
    // container: a `flow-root` (an `inline-block`), which remembers it was
    // a `-webkit-box` (Blink's `StyleAdjuster::AdjustComputedStyle` and
    // `IsSpecifiedDisplayWebkitBox`). Only that box clamps: one specified
    // `flow-root` doesn't.
    if style.rare.box_orient == BoxOrient::Vertical
        && style.rare.line_clamp.is_some()
        && style.display.is_webkit_box()
    {
        let display = match style.display {
            Display::WebkitBox => Display::FlowRoot,
            _ => Display::InlineBlock,
        };
        style.display = display;
        style.rare_mut().specified_display_webkit_box = true;
    }
    // `z-index` applies to positioned boxes and to flex and grid items, a
    // `-webkit-box`'s items too: Blink's `StyleAdjuster` sets its
    // effective value. Where it applies, `will-change: z-index` makes a
    // stacking context of the box before it has one: at level 0, where a
    // box with `auto` is painted.
    let effective_z_index = if style.is_positioned() || in_flex_or_grid || in_webkit_box {
        style.box_data.z_index.or_else(|| {
            style
                .will_change(computed_style::WillChangeEffects::Z_INDEX)
                .then_some(0)
        })
    } else {
        None
    };
    if style.box_data.effective_z_index != effective_z_index {
        style.box_data_mut().effective_z_index = effective_z_index;
    }
    match pseudo {
        // A marker is laid out as its position says, whatever its
        // `display` (which doesn't apply to it): an outside one as an
        // inline-block, an inside one as an inline box; and it doesn't
        // take its list item's indent (Blink's `StyleAdjuster::
        // AdjustStyleForMarker`). Its `content: normal` is its
        // `list-style-type`'s.
        Some(PseudoId::Marker) => {
            style.display = match parent.rare_inherited.list_style_position {
                ListStylePosition::Outside => Display::InlineBlock,
                ListStylePosition::Inside => Display::Inline,
            };
            if style.rare_inherited.text_indent != LengthPercentage::Px(0.0) {
                style.rare_inherited_mut().text_indent = LengthPercentage::Px(0.0);
            }
        }
        // `::backdrop` generates a box without requiring `content` (CSS
        // Position 4).
        Some(PseudoId::Backdrop) => {}
        // `normal` is `none` on `::before` and `::after` (css-content 3).
        Some(_) if style.rare.content == Content::Normal => {
            style.rare_mut().content = Content::None
        }
        _ => {}
    }
    let mut flags: u16 = 0;
    if stop_propagate {
        flags |= ENTRY_STOP_PROPAGATE_DECORATIONS;
    }
    // `theme::adjust_style` computes `SearchFieldCancelButton`'s auto size
    // from `style.font.size`.
    if style.effective_appearance == computed_style::EffectiveAppearance::SearchFieldCancelButton {
        flags |= ENTRY_HAS_NON_INHERITED_EM;
    }
    (style, flags)
}

/// A declaration block in the cascade: where it sorts, whether it adds its
/// `!important` declarations, what its `url()`s resolve against, and whose
/// it is.
pub type Block<'a> = (
    CascadePriority,
    &'a CssPropertyValueSet,
    bool,
    BlockSource<'a>,
);

/// An element's (or pseudo-element's) blocks, on the stack while they are
/// as few as most elements have.
pub type Blocks<'a> = smallvec::SmallVec<[Block<'a>; 16]>;

/// Whose a declaration block is, for the matched properties cache.
#[derive(Clone, Copy)]
pub enum BlockSource<'a> {
    /// A rule's (style rule or `CSSNestedDeclarations`): one rule's block is
    /// shared as an immutable `Arc`.
    Rule(&'a Arc<CssPropertyValueSet>),
    /// The presentational hints, shared as an `Arc` so caching clones only the
    /// handle, with a digest of the attributes they are of (`hints_digest`).
    Hints(&'a Arc<CssPropertyValueSet>, u64),
    /// A `style` attribute's, each element's own, or an animation's
    /// keyframe (what an animation cascades again isn't another
    /// element's): never kept.
    Own,
}

#[expect(
    clippy::too_many_arguments,
    reason = "cascade priority fields are passed directly without an intermediate builder struct"
)]
pub fn push_block<'a>(
    mut push: impl FnMut(Block<'a>),
    origin: Origin,
    tree_order: u32,
    style_attribute: bool,
    layer_order: u16,
    specificity: u32,
    proximity: u16,
    order: usize,
    block: &'a CssPropertyValueSet,
    source: BlockSource<'a>,
) {
    for important in [false, true] {
        if important && !block.has_important() {
            continue;
        }
        let priority = CascadePriority {
            level: CascadePriority::level(origin, important),
            tree: CascadePriority::tree(tree_order, important),
            style_attribute,
            layer: CascadePriority::layer(layer_order, important),
            specificity,
            proximity,
            order,
        };
        push((priority, block, important, source));
    }
}

/// Pushes an element's HTML/SVG presentational hints block at
/// [`CascadePriority::PRESENTATIONAL_HINT`].
pub fn push_presentational_hints<'a>(
    mut push: impl FnMut(Block<'a>),
    block: &'a CssPropertyValueSet,
    source: BlockSource<'a>,
) {
    debug_assert!(
        !block.has_important(),
        "presentation hints must not contain !important declarations"
    );
    push((CascadePriority::PRESENTATIONAL_HINT, block, false, source));
}

/// Ways per set and number of sets in [`MatchedPropertiesCache`] (4,096 main
/// full-hit slots + 2,048 non-inherited partial-hit slots, both lazily
/// allocated on first insert; set-associative layout with packed tags).
const CACHE_WAYS: usize = 4;
const PARTIAL_WAYS: usize = 2;
const CACHE_SETS: usize = 1024;

/// Dependency and adjustment flags stored on each [`CacheEntry`] for partial
/// hit validation (packed into one `u16`).
pub(crate) const ENTRY_HAS_NON_INHERITED_EM: u16 = 1 << 0;
pub(crate) const ENTRY_HAS_FLOW_RELATIVE: u16 = 1 << 1;
const ENTRY_HAS_NON_INHERITED_VAR: u16 = 1 << 2;
pub(crate) const ENTRY_HAS_NON_INHERITED_VIEWPORT: u16 = 1 << 3;
const ENTRY_STOP_PROPAGATE_DECORATIONS: u16 = 1 << 4;
const ENTRY_HAS_INHERITED_OR_CUSTOM: u16 = 1 << 5;
pub(crate) const ENTRY_HAS_NON_INHERITED_COLOR_SCHEME: u16 = 1 << 6;
pub(crate) const ENTRY_HAS_NON_INHERITED_FONT_METRIC: u16 = 1 << 7;
pub(crate) const ENTRY_HAS_NON_INHERITED_LH: u16 = 1 << 8;
pub(crate) const ENTRY_HAS_NON_INHERITED_ROOT_FONT_METRIC: u16 = 1 << 9;
pub(crate) const ENTRY_HAS_NON_INHERITED_CUSTOM: u16 = 1 << 10;

/// Maximum number of cascades [`MatchedPropertiesCache`] retains at once in
/// its main full-hit table.
pub const MATCHED_PROPERTIES_CACHE_SIZE: usize = CACHE_SETS * CACHE_WAYS;

#[derive(Default)]
struct CacheBucket {
    /// Full 64-bit hashes of each way in MRU order (index 0 is most recent);
    /// `0` marks an empty way so misses scan one cache line without touching
    /// any `Arc<CacheEntry>`.
    hashes: [u64; CACHE_WAYS],
    entries: [Option<Arc<CacheEntry>>; CACHE_WAYS],
}

#[derive(Default)]
struct PartialBucket {
    /// Non-inherited 64-bit base hashes of each way in MRU order; `0` marks an
    /// empty way (32 bytes per bucket, sharing `Arc<CacheEntry>` with the main
    /// table).
    hashes: [u64; PARTIAL_WAYS],
    entries: [Option<Arc<CacheEntry>>; PARTIAL_WAYS],
}

/// Maximum set count for which [`MatchedPropertiesCache`] maintains per-way
/// reuse tracking (`hit_ways`) so [`MatchedPropertiesCache::merge_hot_from`]
/// can skip one-shot entries when merging a worker L1 cache into L2.
const HIT_TRACK_MAX_SETS: usize = 128;

/// Small-L1 threshold below which [`MatchedPropertiesCache::merge_hot_from`]
/// merges every stored entry to warm L2 across low-cardinality HTML passes.
const MERGE_ALL_MAX_LEN: usize = 16;

/// What cascading sets of declaration blocks gave (Blink's
/// `MatchedPropertiesCache`), supporting both full hits (same rules, position,
/// root font size, and parent inherited values) and non-inherited partial hits
/// (same rules, position, and root font size under a different parent).
///
/// Uses a dual set-associative layout with prefix-reused hashing:
/// - Main table (`1024 × 4` = 64 KB by default, or smaller power-of-two sets
///   for worker-private L1 caches via [`MatchedPropertiesCache::with_sets`]):
///   keyed on the full hash including `parent.hash_inherited_summary()`,
///   preserving multi-parent full hits with zero thrashing and zero
///   partial-table touches on full hit.
/// - Partial table (`sets × 2`): keyed on the non-inherited base hash
///   (reusing the same `FxHasher` prefix) and sharing `Arc<CacheEntry>` with
///   the main table; consulted only on full miss, with partial-hit results
///   backfilled into the main table so subsequent siblings full-hit.
pub struct MatchedPropertiesCache {
    buckets: Vec<CacheBucket>,
    partial_buckets: Vec<PartialBucket>,
    /// Per-set reuse bits for compact worker L1 caches (`set_count <= 128`,
    /// empty on the 1,024-set L2 cache): bits `0..4` mark reused main ways and
    /// bits `4..6` mark reused partial ways.
    hit_ways: Vec<u8>,
    /// Bitmask (`sets - 1`, always `power_of_two - 1`) selecting set indices.
    set_mask: usize,
    len: usize,
    /// Environment all currently stored entries were cascaded under; when
    /// viewport, system colors, or link colors change, the cache clears.
    env: Option<Environment>,
    /// How many full-hit cascades it has given so far (for tests).
    pub hits: usize,
    /// How many partial-hit cascades it has given so far (for tests).
    pub partial_hits: usize,
}

impl Default for MatchedPropertiesCache {
    fn default() -> Self {
        Self::with_sets(CACHE_SETS)
    }
}

/// What a cascade is looked for in the matched properties cache with.
/// Root font metrics and font generation are verified once per walk via
/// [`MatchedPropertiesCache::sync_environment`].
pub struct CacheKey<'k, 'a> {
    pub blocks: &'k [Block<'a>],
    pub parent: &'k ComputedStyle,
    pub shared_parent: Option<&'k Arc<ComputedStyle>>,
    pub position: Position,
    pub applies: fn(LonghandId) -> bool,
}

/// A cascade the matched properties cache has: its key's, owned.
pub struct CacheEntry {
    pub blocks: smallvec::SmallVec<[CachedBlock; 4]>,
    /// Of which only the inherited values count (all the cascade reads of
    /// it): the same one has them.
    pub parent: Arc<ComputedStyle>,
    pub position: Position,
    pub applies: fn(LonghandId) -> bool,
    /// Adjusted for its position: what each element with the key gets,
    /// shared.
    pub style: Arc<ComputedStyle>,
    /// Packed `ENTRY_*` dependency and adjustment flags for partial hits.
    flags: u16,
}

/// A block of a cached cascade: stores `(origin, important, layer, tree_low16,
/// source)` — everything `cascade_declarations` and `revert-layer` read (16
/// bytes total). Slice order fixes rule order, so `specificity` and `order`
/// need not be stored.
#[derive(Clone)]
pub enum CachedBlock {
    RuleUaNormal(Arc<CssPropertyValueSet>, u16, u16),
    RuleUaImportant(Arc<CssPropertyValueSet>, u16, u16),
    RuleAuthorNormal(Arc<CssPropertyValueSet>, u16, u16),
    RuleAuthorImportant(Arc<CssPropertyValueSet>, u16, u16),
    HintsNormal(Arc<CssPropertyValueSet>),
    HintsImportant(Arc<CssPropertyValueSet>),
}

const _: () = assert!(std::mem::size_of::<CachedBlock>() == 16);

impl CachedBlock {
    #[inline]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "tree_order is bounded by DOM shadow nesting depth (< 65,535), so low 16 bits preserve distinct tree scopes"
    )]
    fn tree_key(tree: u32) -> u16 {
        tree as u16
    }

    #[inline]
    fn tag(priority: CascadePriority, important: bool, source: &BlockSource<'_>) -> u8 {
        match (source, priority.is_author(), important) {
            (BlockSource::Rule(_), false, false) => 0,
            (BlockSource::Rule(_), false, true) => 1,
            (BlockSource::Rule(_), true, false) => 2,
            (BlockSource::Rule(_), true, true) => 3,
            (BlockSource::Hints(..), _, false) => 4,
            (BlockSource::Hints(..), _, true) => 5,
            (BlockSource::Own, _, _) => 6,
        }
    }

    fn from_block(
        priority: CascadePriority,
        block: &CssPropertyValueSet,
        important: bool,
        source: &BlockSource<'_>,
    ) -> Self {
        let layer = priority.layer;
        let tree = Self::tree_key(priority.tree);
        match (source, priority.is_author(), important) {
            (BlockSource::Rule(rule), false, false) => {
                Self::RuleUaNormal((*rule).clone(), layer, tree)
            }
            (BlockSource::Rule(rule), false, true) => {
                Self::RuleUaImportant((*rule).clone(), layer, tree)
            }
            (BlockSource::Rule(rule), true, false) => {
                Self::RuleAuthorNormal((*rule).clone(), layer, tree)
            }
            (BlockSource::Rule(rule), true, true) => {
                Self::RuleAuthorImportant((*rule).clone(), layer, tree)
            }
            (BlockSource::Hints(hints, _), _, false) => {
                debug_assert!(priority.is_author(), "hints are author-level");
                Self::HintsNormal((*hints).clone())
            }
            (BlockSource::Hints(hints, _), _, true) => {
                debug_assert!(priority.is_author(), "hints are author-level");
                Self::HintsImportant((*hints).clone())
            }
            (BlockSource::Own, _, false) => Self::HintsNormal(Arc::new(block.clone())),
            (BlockSource::Own, _, true) => Self::HintsImportant(Arc::new(block.clone())),
        }
    }

    #[inline]
    fn matches(
        &self,
        priority: CascadePriority,
        block: &CssPropertyValueSet,
        important: bool,
        source: &BlockSource<'_>,
    ) -> bool {
        let layer = priority.layer;
        let tree = Self::tree_key(priority.tree);
        match (self, source, priority.is_author(), important) {
            (
                Self::RuleUaNormal(cached, cached_layer, cached_tree),
                BlockSource::Rule(rule),
                false,
                false,
            )
            | (
                Self::RuleUaImportant(cached, cached_layer, cached_tree),
                BlockSource::Rule(rule),
                false,
                true,
            )
            | (
                Self::RuleAuthorNormal(cached, cached_layer, cached_tree),
                BlockSource::Rule(rule),
                true,
                false,
            )
            | (
                Self::RuleAuthorImportant(cached, cached_layer, cached_tree),
                BlockSource::Rule(rule),
                true,
                true,
            ) => *cached_layer == layer && *cached_tree == tree && Arc::ptr_eq(cached, rule),
            (Self::HintsNormal(cached), BlockSource::Hints(hints, _), true, false)
            | (Self::HintsImportant(cached), BlockSource::Hints(hints, _), true, true) => {
                Arc::ptr_eq(cached, hints) || **cached == *block
            }
            _ => false,
        }
    }

    #[inline]
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::RuleUaNormal(a, la, ta), Self::RuleUaNormal(b, lb, tb))
            | (Self::RuleUaImportant(a, la, ta), Self::RuleUaImportant(b, lb, tb))
            | (Self::RuleAuthorNormal(a, la, ta), Self::RuleAuthorNormal(b, lb, tb))
            | (Self::RuleAuthorImportant(a, la, ta), Self::RuleAuthorImportant(b, lb, tb)) => {
                la == lb && ta == tb && Arc::ptr_eq(a, b)
            }
            (Self::HintsNormal(a), Self::HintsNormal(b))
            | (Self::HintsImportant(a), Self::HintsImportant(b)) => Arc::ptr_eq(a, b) || **a == **b,
            _ => false,
        }
    }
}

#[inline]
#[expect(
    clippy::cast_possible_truncation,
    reason = "masked with `set_mask` (`sets - 1`), always < `sets`"
)]
fn set_index(hash: u64, set_mask: usize) -> usize {
    ((hash ^ hash.wrapping_shr(32)) as usize) & set_mask
}

/// Result of a read-only partial hit against a shared [`MatchedPropertiesCache`]:
/// carries the resulting style together with the matched template so a worker's
/// private L1 cache can backfill the full-hit entry via
/// [`MatchedPropertiesCache::backfill_partial`].
pub struct PartialHit {
    style: Arc<ComputedStyle>,
    template: Arc<CacheEntry>,
}

impl PartialHit {
    #[inline]
    pub fn style(&self) -> &Arc<ComputedStyle> {
        &self.style
    }

    #[inline]
    pub fn into_style(self) -> Arc<ComputedStyle> {
        self.style
    }
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<MatchedPropertiesCache>();
    assert_send_sync::<PartialHit>();
};

impl MatchedPropertiesCache {
    /// Creates an empty cache with `sets` sets (`sets` must be a non-zero power
    /// of two; `CACHE_SETS = 1024` for the main L2 cache, smaller values such
    /// as `128` for compact L1d-resident parallel worker caches).
    pub fn with_sets(sets: usize) -> Self {
        assert!(
            sets.is_power_of_two(),
            "MatchedPropertiesCache set count must be a non-zero power of two"
        );
        Self {
            buckets: Vec::new(),
            partial_buckets: Vec::new(),
            hit_ways: Vec::new(),
            set_mask: sets.saturating_sub(1),
            len: 0,
            env: None,
            hits: 0,
            partial_hits: 0,
        }
    }

    #[inline]
    fn set_count(&self) -> usize {
        self.set_mask.saturating_add(1)
    }

    /// How many cached cascades are currently stored across all sets.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Ensures every entry stored in the cache was cascaded under `env`,
    /// clearing the cache if viewport, system colors, or link colors changed.
    /// Call once per style walk before `cascade_blocks` (verified by debug
    /// assertion) so per-element lookups pay zero `Environment` comparison cost.
    pub fn sync_environment(&mut self, env: &Environment) {
        if self.env.as_ref() != Some(env) {
            if !self.is_empty() {
                self.clear();
            }
            self.env = Some(*env);
        }
    }

    /// Stamps `font_generation` onto the cached environment without clearing
    /// entries when a walk transitions from no font-metric units to using them
    /// (every entry already in the cache was resolved under `font_generation`
    /// or did not depend on font metrics).
    pub fn adopt_font_generation(&mut self, font_generation: (u64, u64)) {
        if let Some(env) = self.env.as_mut() {
            env.font_generation = font_generation;
        }
    }

    /// Whether `sync_environment` has matched `env`.
    pub fn has_environment(&self, env: &Environment) -> bool {
        self.env.as_ref() == Some(env)
    }

    /// Whether what `blocks` give may be kept: not for the root element (which
    /// resolves `rem`/`r*` against initial metrics and is unique per document),
    /// not with a block of the element's own, nor for a menu list's inner
    /// element, whose adjustments take its select's values that aren't
    /// inherited.
    pub fn takes(blocks: &[Block<'_>], position: Position) -> bool {
        !position.is_root
            && !position
                .control
                .is_some_and(theme::Control::is_menu_list_inner)
            && blocks
                .iter()
                .all(|(.., source)| !matches!(source, BlockSource::Own))
    }

    /// Computes `(base_hash, full_hash)` in a single pass over `key.blocks`
    /// and `key.position`: `base_hash` omits `parent` (for partial-hit lookup),
    /// and `full_hash` continues the same `FxHasher` with `parent`'s core
    /// inherited summary (for multi-parent full-hit lookup).
    pub fn hashes(key: &CacheKey<'_, '_>) -> (u64, u64) {
        use std::hash::{Hash, Hasher};
        let mut hasher = rustc_hash::FxHasher::default();
        for (priority, _, important, source) in key.blocks {
            let tag = u64::from(CachedBlock::tag(*priority, *important, source));
            let packed = (tag << 32)
                | (u64::from(priority.layer) << 16)
                | u64::from(CachedBlock::tree_key(priority.tree));
            hasher.write_u64(packed);
            match source {
                BlockSource::Rule(rule) => hasher.write_usize(Arc::as_ptr(rule) as usize),
                BlockSource::Hints(_, digest) => hasher.write_u64(*digest),
                BlockSource::Own => {}
            }
        }
        // Each position its own entry: a list's items in and out of a flex
        // container don't take turns.
        let Position {
            is_root,
            in_flex_or_grid,
            in_webkit_box,
            control,
            blocking_wheel,
            inert,
            in_top_layer,
            pseudo,
        } = key.position;
        (
            is_root,
            in_flex_or_grid,
            in_webkit_box,
            control,
            blocking_wheel,
            inert,
            in_top_layer,
            pseudo,
        )
            .hash(&mut hasher);
        let base_raw = hasher.finish();
        // Reserve `0` for empty bucket ways.
        let base_hash = if base_raw == 0 { 1 } else { base_raw };
        key.parent.hash_inherited_summary(&mut hasher);
        let full_raw = hasher.finish();
        let full_hash = if full_raw == 0 { 1 } else { full_raw };
        (base_hash, full_hash)
    }

    pub fn hash(key: &CacheKey<'_, '_>) -> u64 {
        Self::hashes(key).1
    }

    pub fn find(&mut self, key: &CacheKey<'_, '_>) -> Option<Arc<ComputedStyle>> {
        let hash = Self::hash(key);
        self.find_hashed(key, hash)
    }

    /// Lock-free read-only full-hit lookup without mutating LRU order or hit
    /// counters: for parallel style workers reading a shared L2 cache.
    pub fn find_readonly(&self, key: &CacheKey<'_, '_>) -> Option<Arc<ComputedStyle>> {
        let hash = Self::hash(key);
        self.find_hashed_readonly(key, hash)
    }

    /// Lock-free read-only full-hit lookup using a precomputed `full_hash`.
    pub fn find_hashed_readonly(
        &self,
        key: &CacheKey<'_, '_>,
        hash: u64,
    ) -> Option<Arc<ComputedStyle>> {
        if self.buckets.is_empty() {
            return None;
        }
        let bucket = &self.buckets[set_index(hash, self.set_mask)];
        for way in 0..CACHE_WAYS {
            if bucket.hashes[way] == hash
                && let Some(entry) = bucket.entries[way].as_deref()
                && entry.matches(key)
            {
                return Some(entry.style.clone());
            }
        }
        None
    }

    /// Lock-free read-only partial-hit lookup against the partial table without
    /// mutating LRU order or backfilling `self`.
    pub fn find_partial_hashed_readonly(
        &self,
        key: &CacheKey<'_, '_>,
        base_hash: u64,
        env: &Environment,
    ) -> PartialReadonlyLookup {
        if self.partial_buckets.is_empty() {
            return PartialReadonlyLookup::Miss;
        }
        let bucket = &self.partial_buckets[set_index(base_hash, self.set_mask)];
        for way in 0..PARTIAL_WAYS {
            if bucket.hashes[way] == base_hash
                && let Some(entry) = bucket.entries[way].as_ref()
                && entry.matches_base(key)
            {
                match try_partial_hit(entry, key, env, CascadeFonts::default()) {
                    PartialOutcome::Hit(style) => {
                        return PartialReadonlyLookup::Hit(PartialHit {
                            style,
                            template: Arc::clone(entry),
                        });
                    }
                    PartialOutcome::NeedsFontProvider => {
                        return PartialReadonlyLookup::NeedsFontProvider;
                    }
                    PartialOutcome::Miss => {}
                }
            }
        }
        PartialReadonlyLookup::Miss
    }

    /// Backfills a [`PartialHit`] (for example from a shared L2 read-only
    /// lookup) into `self`'s main full-hit table.
    pub fn backfill_partial(&mut self, key: &CacheKey<'_, '_>, full_hash: u64, hit: &PartialHit) {
        if hit.style.explicit_inheritance || hit.style.unit_flags.has_container_units() {
            return;
        }
        let main_entry = Arc::new(CacheEntry {
            blocks: hit.template.blocks.clone(),
            parent: key
                .shared_parent
                .cloned()
                .unwrap_or_else(|| Arc::new(key.parent.clone())),
            position: key.position,
            applies: key.applies,
            style: Arc::clone(&hit.style),
            flags: hit.template.flags,
        });
        self.insert_main_entry_with_hot(full_hash, main_entry, true);
    }

    /// Deterministically merges cached entries from `other` (e.g. a parallel
    /// worker's thread-private L1 cache) into `self`, preserving MRU priority
    /// within each set when `self` and `other` share the same environment.
    pub fn merge_from(&mut self, other: &Self) {
        if self.env != other.env {
            return;
        }
        if other.len > 0 {
            for bucket in &other.partial_buckets {
                for way in (0..PARTIAL_WAYS).rev() {
                    if let Some(entry) = &bucket.entries[way] {
                        self.insert_partial_entry(bucket.hashes[way], Arc::clone(entry));
                    }
                }
            }
            for bucket in &other.buckets {
                for way in (0..CACHE_WAYS).rev() {
                    if let Some(entry) = &bucket.entries[way] {
                        self.insert_main_entry(bucket.hashes[way], Arc::clone(entry));
                    }
                }
            }
        }
        self.hits = self.hits.wrapping_add(other.hits);
        self.partial_hits = self.partial_hits.wrapping_add(other.partial_hits);
    }

    /// Reuse-filtered variant of [`merge_from`](Self::merge_from) for parallel
    /// worker L1 caches: merges all entries when `other.len <= 16` (warming L2
    /// on low-cardinality pages), and otherwise promotes only entries that
    /// proved reuse inside `other` (`hit_ways != 0`) so one-shot unique
    /// geometries (such as per-bar SVG elements) neither waste merge time nor
    /// evict hot entries from L2.
    pub fn merge_hot_from(&mut self, other: &Self) {
        if self.env != other.env {
            return;
        }
        if other.len > 0 {
            if other.len <= MERGE_ALL_MAX_LEN || other.hit_ways.is_empty() {
                self.merge_from(other);
                return;
            }
            const PARTIAL_BIT: [u8; PARTIAL_WAYS] = [1 << 4, 1 << 5];
            const MAIN_BIT: [u8; CACHE_WAYS] = [1 << 0, 1 << 1, 1 << 2, 1 << 3];
            for (set_idx, &bits) in other.hit_ways.iter().enumerate() {
                if bits == 0 {
                    continue;
                }
                if bits & 0x30 != 0
                    && let Some(bucket) = other.partial_buckets.get(set_idx)
                {
                    for way in (0..PARTIAL_WAYS).rev() {
                        if bits & PARTIAL_BIT[way] != 0
                            && let Some(entry) = &bucket.entries[way]
                        {
                            self.insert_partial_entry(bucket.hashes[way], Arc::clone(entry));
                        }
                    }
                }
                if bits & 0x0F != 0
                    && let Some(bucket) = other.buckets.get(set_idx)
                {
                    for way in (0..CACHE_WAYS).rev() {
                        if bits & MAIN_BIT[way] != 0
                            && let Some(entry) = &bucket.entries[way]
                        {
                            self.insert_main_entry(bucket.hashes[way], Arc::clone(entry));
                        }
                    }
                }
            }
        }
        self.hits = self.hits.wrapping_add(other.hits);
        self.partial_hits = self.partial_hits.wrapping_add(other.partial_hits);
    }

    /// Clears stored entries and resets hit counters while retaining bucket
    /// storage and keeping `env` unchanged (for reusing a worker L1 cache
    /// across parallel recalcs).
    pub fn reset_entries(&mut self) {
        if self.len > 0 {
            for bucket in &mut self.buckets {
                if bucket.hashes[0] != 0 {
                    *bucket = CacheBucket::default();
                }
            }
            for bucket in &mut self.partial_buckets {
                if bucket.hashes[0] != 0 {
                    *bucket = PartialBucket::default();
                }
            }
            if !self.hit_ways.is_empty() {
                self.hit_ways.fill(0);
            }
            self.len = 0;
        }
        self.hits = 0;
        self.partial_hits = 0;
    }

    pub fn find_hashed(&mut self, key: &CacheKey<'_, '_>, hash: u64) -> Option<Arc<ComputedStyle>> {
        if self.buckets.is_empty() {
            return None;
        }
        let set = set_index(hash, self.set_mask);
        let bucket = &mut self.buckets[set];
        for way in 0..CACHE_WAYS {
            if bucket.hashes[way] == hash
                && let Some(entry) = bucket.entries[way].as_deref()
                && entry.matches(key)
            {
                let style = entry.style.clone();
                if way != 0 {
                    bucket.hashes[..=way].rotate_right(1);
                    bucket.entries[..=way].rotate_right(1);
                }
                if let Some(bits) = self.hit_ways.get_mut(set) {
                    promote_main_hit_bits(bits, way);
                }
                // A statistic: wrapping only miscounts.
                self.hits = self.hits.wrapping_add(1);
                return Some(style);
            }
        }
        None
    }

    /// Looks up a non-inherited template in the partial table on full miss,
    /// applies inherited declarations and adjustments for `key.parent`, and
    /// backfills the resulting style into the main full-hit table so
    /// subsequent siblings with the same parent take the O(1) full-hit path.
    fn find_partial_hashed(
        &mut self,
        key: &CacheKey<'_, '_>,
        base_hash: u64,
        full_hash: u64,
        env: &Environment,
        fonts: CascadeFonts<'_>,
    ) -> PartialLookup {
        if self.partial_buckets.is_empty() {
            return PartialLookup::Miss;
        }
        let partial_idx = set_index(base_hash, self.set_mask);
        let mut matched: Option<(usize, Arc<ComputedStyle>, Arc<CacheEntry>)> = None;
        {
            let bucket = &self.partial_buckets[partial_idx];
            for way in 0..PARTIAL_WAYS {
                if bucket.hashes[way] == base_hash
                    && let Some(entry) = bucket.entries[way].as_ref()
                    && entry.matches_base(key)
                {
                    match try_partial_hit(entry, key, env, fonts) {
                        PartialOutcome::Hit(style) => {
                            matched = Some((way, style, entry.clone()));
                            break;
                        }
                        PartialOutcome::NeedsFontProvider => {
                            return PartialLookup::NeedsFontProvider;
                        }
                        PartialOutcome::Miss => {}
                    }
                }
            }
        }
        let Some((way, style, template)) = matched else {
            return PartialLookup::Miss;
        };
        if way != 0 {
            let bucket = &mut self.partial_buckets[partial_idx];
            bucket.hashes.swap(0, way);
            bucket.entries.swap(0, way);
        }
        if let Some(bits) = self.hit_ways.get_mut(partial_idx) {
            promote_partial_hit_bits(bits, way);
        }
        self.partial_hits = self.partial_hits.wrapping_add(1);
        // Backfill the main full-hit table so subsequent elements under the
        // same parent hit the main table in O(1) without touching the partial
        // table. Leave `partial_buckets` untouched: `template` already sits at
        // way 0 for this `(base_hash, dependency signature)`.
        if !style.explicit_inheritance && !style.unit_flags.has_container_units() {
            let main_entry = Arc::new(CacheEntry {
                blocks: template.blocks.clone(),
                parent: key
                    .shared_parent
                    .cloned()
                    .unwrap_or_else(|| Arc::new(key.parent.clone())),
                position: key.position,
                applies: key.applies,
                style: style.clone(),
                flags: template.flags,
            });
            self.insert_main_entry_with_hot(full_hash, main_entry, true);
        }
        PartialLookup::Hit(style)
    }

    fn insert_main_entry(&mut self, full_hash: u64, entry: Arc<CacheEntry>) {
        self.insert_main_entry_with_hot(full_hash, entry, false);
    }

    fn insert_main_entry_with_hot(
        &mut self,
        full_hash: u64,
        entry: Arc<CacheEntry>,
        initial_hot: bool,
    ) {
        if self.buckets.is_empty() {
            let count = self.set_count();
            self.buckets = (0..count).map(|_| CacheBucket::default()).collect();
            if count <= HIT_TRACK_MAX_SETS && self.hit_ways.is_empty() {
                self.hit_ways = vec![0; count];
            }
        }
        let set = set_index(full_hash, self.set_mask);
        let bucket = &mut self.buckets[set];
        if bucket.entries[CACHE_WAYS - 1].is_none() {
            self.len = self.len.saturating_add(1);
        }
        bucket.hashes.rotate_right(1);
        bucket.entries.rotate_right(1);
        bucket.hashes[0] = full_hash;
        bucket.entries[0] = Some(entry);
        if let Some(bits) = self.hit_ways.get_mut(set) {
            let main = ((*bits & 0x0F) << 1) & 0x0F | u8::from(initial_hot);
            *bits = (*bits & 0xF0) | main;
        }
    }

    fn insert_partial_entry(&mut self, base_hash: u64, entry: Arc<CacheEntry>) {
        if self.partial_buckets.is_empty() {
            let count = self.set_count();
            self.partial_buckets = (0..count).map(|_| PartialBucket::default()).collect();
            if count <= HIT_TRACK_MAX_SETS && self.hit_ways.is_empty() {
                self.hit_ways = vec![0; count];
            }
        }
        let set = set_index(base_hash, self.set_mask);
        let bucket = &mut self.partial_buckets[set];
        // If way 0 already holds an entry with the exact same base key and
        // dependency signature, replace it in place rather than evicting way 1.
        if bucket.hashes[0] == base_hash
            && let Some(existing) = bucket.entries[0].as_deref()
            && existing.same_partial_slot(&entry)
        {
            bucket.entries[0] = Some(entry);
            return;
        }
        bucket.hashes.rotate_right(1);
        bucket.entries.rotate_right(1);
        bucket.hashes[0] = base_hash;
        bucket.entries[0] = Some(entry);
        if let Some(bits) = self.hit_ways.get_mut(set) {
            let p0 = (*bits >> 4) & 1;
            *bits = (*bits & 0x0F) | (p0 << 5);
        }
    }

    /// Keeps what `key`'s blocks gave at the MRU slot of its set (evicting
    /// the LRU slot if full), except for an explicit `inherit` of a
    /// non-inherited property where the parent's non-inherited values count.
    pub fn add(&mut self, key: &CacheKey<'_, '_>, style: &Arc<ComputedStyle>) {
        let hash = Self::hash(key);
        self.add_hashed(key, hash, style);
    }

    pub fn add_hashed(&mut self, key: &CacheKey<'_, '_>, hash: u64, style: &Arc<ComputedStyle>) {
        if style.explicit_inheritance || style.unit_flags.has_container_units() {
            return;
        }
        let entry = self.build_entry(key, style, 0);
        self.insert_main_entry(hash, entry);
    }

    fn add_with_hashes(
        &mut self,
        key: &CacheKey<'_, '_>,
        base_hash: u64,
        full_hash: u64,
        style: &Arc<ComputedStyle>,
        cascade_flags: u16,
    ) {
        if style.explicit_inheritance || style.unit_flags.has_container_units() {
            return;
        }
        let mut flags = cascade_flags;
        for (_, block, important, _) in key.blocks {
            if block.has_non_inherited_var() {
                flags |= ENTRY_HAS_NON_INHERITED_VAR;
            }
            if block.has_inherited(*important) || block.has_custom(*important) {
                flags |= ENTRY_HAS_INHERITED_OR_CUSTOM;
            }
        }
        let entry = self.build_entry(key, style, flags);
        if flags & ENTRY_HAS_NON_INHERITED_CUSTOM == 0 {
            self.insert_partial_entry(base_hash, entry.clone());
        }
        self.insert_main_entry(full_hash, entry);
    }

    fn build_entry(
        &self,
        key: &CacheKey<'_, '_>,
        style: &Arc<ComputedStyle>,
        flags: u16,
    ) -> Arc<CacheEntry> {
        let blocks = key
            .blocks
            .iter()
            .map(|(priority, block, important, source)| {
                CachedBlock::from_block(*priority, block, *important, source)
            })
            .collect();
        Arc::new(CacheEntry {
            blocks,
            parent: key
                .shared_parent
                .cloned()
                .unwrap_or_else(|| Arc::new(key.parent.clone())),
            position: key.position,
            applies: key.applies,
            style: style.clone(),
            flags,
        })
    }

    pub fn clear(&mut self) {
        for bucket in &mut self.buckets {
            *bucket = CacheBucket::default();
        }
        for bucket in &mut self.partial_buckets {
            *bucket = PartialBucket::default();
        }
        if !self.hit_ways.is_empty() {
            self.hit_ways.fill(0);
        }
        self.len = 0;
        self.env = None;
    }
}

#[inline]
fn promote_main_hit_bits(bits: &mut u8, way: usize) {
    let main = *bits & 0x0F;
    let next = match way {
        0 => main | 1,
        1 => (main & 0b1100) | ((main & 0b0001) << 1) | 1,
        2 => (main & 0b1000) | ((main & 0b0011) << 1) | 1,
        _ => ((main & 0b0111) << 1) | 1,
    };
    *bits = (*bits & 0xF0) | next;
}

#[inline]
fn promote_partial_hit_bits(bits: &mut u8, way: usize) {
    if way == 0 {
        *bits |= 1 << 4;
    } else {
        let p0 = (*bits >> 4) & 1;
        *bits = (*bits & 0x0F) | (p0 << 5) | (1 << 4);
    }
}

enum PartialLookup {
    Hit(Arc<ComputedStyle>),
    Miss,
    NeedsFontProvider,
}

/// Result of a lock-free read-only partial lookup on a shared L2 cache.
pub enum PartialReadonlyLookup {
    Hit(PartialHit),
    Miss,
    NeedsFontProvider,
}

enum PartialOutcome {
    Hit(Arc<ComputedStyle>),
    Miss,
    NeedsFontProvider,
}

#[inline]
fn same_font(
    a: &Arc<computed_style::FontDescription>,
    b: &Arc<computed_style::FontDescription>,
) -> bool {
    Arc::ptr_eq(a, b) || a == b
}

#[inline]
fn is_menulist_appearance(appearance: computed_style::EffectiveAppearance) -> bool {
    matches!(
        appearance,
        computed_style::EffectiveAppearance::Menulist
            | computed_style::EffectiveAppearance::MenulistButton
    )
}

#[inline]
fn same_lh_deps(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    if a.line_height != b.line_height {
        return false;
    }
    match a.line_height {
        computed_style::LineHeight::Px(_) => true,
        computed_style::LineHeight::Number(_) => a.font.size == b.font.size,
        computed_style::LineHeight::Normal => same_font(&a.font, &b.font),
    }
}

/// Attempts a partial hit against `entry` for `key`: copies non-inherited
/// fields from `entry.style` onto `key.parent`'s inherited fields, cascades
/// any inherited or custom declarations in `key.blocks`, verifies the
/// non-inherited dependency conditions (`em`, font metrics, `lh`, flow-relative,
/// `color-scheme`, `var()`, and `::marker`), and runs inherited post-cascade
/// adjustments.
fn try_partial_hit(
    entry: &CacheEntry,
    key: &CacheKey<'_, '_>,
    env: &Environment,
    fonts: CascadeFonts<'_>,
) -> PartialOutcome {
    debug_assert!(
        !entry.has_non_inherited_custom(),
        "entries touching custom properties under a non-empty registry must stay out of partial_buckets"
    );
    if entry.has_non_inherited_var() && key.parent.variables != entry.parent.variables {
        return PartialOutcome::Miss;
    }
    if key.position.pseudo == Some(PseudoId::Marker)
        && key.parent.rare_inherited.list_style_position
            != entry.parent.rare_inherited.list_style_position
    {
        return PartialOutcome::Miss;
    }
    // `theme::adjust_style` overrides `line_height` to `Normal` on menulist
    // controls after cascade, so `entry.style.line_height` no longer reflects
    // the pre-adjust `line-height` that `lh` resolved against.
    if entry.has_non_inherited_lh() && is_menulist_appearance(entry.style.effective_appearance) {
        return PartialOutcome::Miss;
    }

    let has_inherited = entry.has_inherited_or_custom();
    if !has_inherited {
        if entry.has_non_inherited_em() && key.parent.font.size != entry.style.font.size {
            return PartialOutcome::Miss;
        }
        if entry.has_non_inherited_font_metric() && !same_font(&key.parent.font, &entry.style.font)
        {
            return PartialOutcome::Miss;
        }
        if entry.has_non_inherited_lh() && !same_lh_deps(key.parent, &entry.style) {
            return PartialOutcome::Miss;
        }
        if entry.has_flow_relative()
            && key.parent.writing_direction() != entry.style.writing_direction()
        {
            return PartialOutcome::Miss;
        }
        if entry.has_non_inherited_color_scheme()
            && key.parent.used_color_scheme() != entry.style.used_color_scheme()
        {
            return PartialOutcome::Miss;
        }
    }

    let mut style = ComputedStyle::from_inherited_and_non_inherited(
        key.parent,
        &entry.style,
        entry.non_inherited_unit_flags(),
    );
    if has_inherited {
        let needs_provider =
            cascade_inherited_only(&mut style, key.blocks, key.parent, env, key.applies, fonts);
        if needs_provider {
            return PartialOutcome::NeedsFontProvider;
        }
        if entry.has_non_inherited_em() && style.font.size != entry.style.font.size {
            return PartialOutcome::Miss;
        }
        if entry.has_non_inherited_font_metric() && !same_font(&style.font, &entry.style.font) {
            return PartialOutcome::Miss;
        }
        if entry.has_non_inherited_lh() && !same_lh_deps(&style, &entry.style) {
            return PartialOutcome::Miss;
        }
        if entry.has_flow_relative() && style.writing_direction() != entry.style.writing_direction()
        {
            return PartialOutcome::Miss;
        }
        if entry.has_non_inherited_color_scheme()
            && style.used_color_scheme() != entry.style.used_color_scheme()
        {
            return PartialOutcome::Miss;
        }
    }

    style.inside_blocking_wheel_event_handler |= key.position.blocking_wheel;
    if let Some(inert) = key.position.inert {
        style.is_inert = inert;
    }
    if is_menulist_appearance(style.effective_appearance) {
        style.line_height = computed_style::LineHeight::Normal;
    }
    if entry.stop_propagate_decorations() {
        if !style.rare_inherited.applied_text_decorations.is_empty()
            || !style.text_decoration_line.is_none()
        {
            let empty = ComputedStyle::empty_applied_text_decorations();
            let decorations = style.applied_text_decorations_from(&empty);
            if decorations != style.rare_inherited.applied_text_decorations {
                style.rare_inherited_mut().applied_text_decorations = decorations;
            }
        }
    } else if !style.text_decoration_line.is_none() {
        let decorations = style
            .applied_text_decorations_from(&key.parent.rare_inherited.applied_text_decorations);
        if !Arc::ptr_eq(&decorations, &style.rare_inherited.applied_text_decorations) {
            style.rare_inherited_mut().applied_text_decorations = decorations;
        }
    }
    if key.position.pseudo == Some(PseudoId::Marker)
        && style.rare_inherited.text_indent != LengthPercentage::Px(0.0)
    {
        style.rare_inherited_mut().text_indent = LengthPercentage::Px(0.0);
    }
    PartialOutcome::Hit(Arc::new(style))
}

impl CacheEntry {
    #[inline]
    fn has_non_inherited_em(&self) -> bool {
        self.flags & ENTRY_HAS_NON_INHERITED_EM != 0
    }

    #[inline]
    fn has_flow_relative(&self) -> bool {
        self.flags & ENTRY_HAS_FLOW_RELATIVE != 0
    }

    #[inline]
    fn has_non_inherited_var(&self) -> bool {
        self.flags & ENTRY_HAS_NON_INHERITED_VAR != 0
    }

    #[inline]
    fn has_non_inherited_viewport(&self) -> bool {
        self.flags & ENTRY_HAS_NON_INHERITED_VIEWPORT != 0
    }

    #[inline]
    fn stop_propagate_decorations(&self) -> bool {
        self.flags & ENTRY_STOP_PROPAGATE_DECORATIONS != 0
    }

    #[inline]
    fn has_inherited_or_custom(&self) -> bool {
        self.flags & ENTRY_HAS_INHERITED_OR_CUSTOM != 0
    }

    #[inline]
    fn has_non_inherited_color_scheme(&self) -> bool {
        self.flags & ENTRY_HAS_NON_INHERITED_COLOR_SCHEME != 0
    }

    #[inline]
    fn has_non_inherited_font_metric(&self) -> bool {
        self.flags & ENTRY_HAS_NON_INHERITED_FONT_METRIC != 0
    }

    #[inline]
    fn has_non_inherited_lh(&self) -> bool {
        self.flags & ENTRY_HAS_NON_INHERITED_LH != 0
    }

    #[inline]
    fn has_non_inherited_root_font_metric(&self) -> bool {
        self.flags & ENTRY_HAS_NON_INHERITED_ROOT_FONT_METRIC != 0
    }

    #[inline]
    fn has_non_inherited_custom(&self) -> bool {
        self.flags & ENTRY_HAS_NON_INHERITED_CUSTOM != 0
    }

    #[inline]
    fn non_inherited_unit_flags(&self) -> UnitFlags {
        let mut flags = UnitFlags::NONE;
        if self.has_non_inherited_viewport() {
            flags = flags.union(UnitFlags::VIEWPORT);
        }
        if self.has_non_inherited_font_metric() {
            flags = flags.union(UnitFlags::FONT_METRIC);
        }
        if self.has_non_inherited_root_font_metric() {
            flags = flags.union(UnitFlags::ROOT_FONT_METRIC);
        }
        flags
    }

    /// Whether `self` and `other` represent the same partial-hit template
    /// (same base key and same dependency values), so inserting `other` can
    /// overwrite `self` in place without evicting the other way.
    fn same_partial_slot(&self, other: &Self) -> bool {
        self.flags == other.flags
            && self.position == other.position
            && std::ptr::fn_addr_eq(self.applies, other.applies)
            && self.blocks.len() == other.blocks.len()
            && self
                .blocks
                .iter()
                .zip(&other.blocks)
                .all(|(a, b)| a.same(b))
            && (!self.has_non_inherited_em() || self.style.font.size == other.style.font.size)
            && (!self.has_non_inherited_font_metric()
                || same_font(&self.style.font, &other.style.font))
            && (!self.has_non_inherited_lh()
                || (!is_menulist_appearance(self.style.effective_appearance)
                    && same_lh_deps(&self.style, &other.style)))
            && (!self.has_flow_relative()
                || self.style.writing_direction() == other.style.writing_direction())
            && (!self.has_non_inherited_color_scheme()
                || self.style.used_color_scheme() == other.style.used_color_scheme())
            && (!self.has_non_inherited_var() || self.parent.variables == other.parent.variables)
            && (self.position.pseudo != Some(PseudoId::Marker)
                || self.parent.rare_inherited.list_style_position
                    == other.parent.rare_inherited.list_style_position)
    }

    pub fn matches_base(&self, key: &CacheKey<'_, '_>) -> bool {
        self.blocks.len() == key.blocks.len()
            && self.position == key.position
            && std::ptr::fn_addr_eq(self.applies, key.applies)
            && self.blocks.iter().zip(key.blocks).all(
                |(cached, (priority, block, important, source))| {
                    cached.matches(*priority, block, *important, source)
                },
            )
    }

    pub fn matches(&self, key: &CacheKey<'_, '_>) -> bool {
        self.matches_base(key)
            && (key
                .shared_parent
                .is_some_and(|parent| Arc::ptr_eq(parent, &self.parent))
                || self.parent.same_inherited(key.parent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_env() -> Environment {
        Environment {
            viewport: SizeF::new(800.0, 600.0),
            system_colors: gfx::SystemColors::DEFAULT,
            link_colors: css::values::TextLinkColors::DEFAULT,
            root_font: RootFontMetrics::INITIAL_FALLBACK,
            font_generation: (0, 0),
            property_registry_generation: 0,
        }
    }

    fn test_position() -> Position {
        Position {
            is_root: false,
            in_flex_or_grid: false,
            in_webkit_box: false,
            control: None,
            blocking_wheel: false,
            inert: None,
            in_top_layer: false,
            pseudo: None,
        }
    }

    fn parent_with_letter_spacing(px: f32) -> Arc<ComputedStyle> {
        let mut style = ComputedStyle::initial();
        style.rare_inherited_mut().letter_spacing = Some(px);
        Arc::new(style)
    }

    fn key_for<'a>(parent: &'a Arc<ComputedStyle>) -> CacheKey<'a, 'a> {
        CacheKey {
            blocks: &[],
            parent,
            shared_parent: Some(parent),
            position: test_position(),
            applies: |_| true,
        }
    }

    #[test]
    fn four_way_lru_evicts_least_recently_used_and_promotes_on_hit() {
        let mut cache = MatchedPropertiesCache::default();
        assert!(cache.is_empty());
        let parents: Vec<Arc<ComputedStyle>> = (1..=5)
            .map(|i| parent_with_letter_spacing(i as f32))
            .collect();
        // All 5 differ only in `rare_inherited.letter_spacing`, so they map to
        // the exact same hash and share one 4-way set.
        let hash = MatchedPropertiesCache::hash(&key_for(&parents[0]));
        assert_ne!(hash, 0);
        for parent in &parents[1..] {
            assert_eq!(MatchedPropertiesCache::hash(&key_for(parent)), hash);
        }

        // Insert 4 distinct entries into the same 4-way set.
        for parent in &parents[..4] {
            let key = key_for(parent);
            assert!(cache.find_hashed(&key, hash).is_none());
            cache.add_hashed(&key, hash, parent);
        }
        assert_eq!(cache.len(), 4);
        assert_eq!(cache.hits, 0);

        // Touch `parents[0]` (currently LRU at way 3) to promote it to MRU (way 0);
        // `parents[1]` becomes the new LRU.
        let hit = cache.find_hashed(&key_for(&parents[0]), hash);
        assert!(hit.is_some_and(|s| Arc::ptr_eq(&s, &parents[0])));
        assert_eq!(cache.hits, 1);

        // Insert 5th entry: evicts `parents[1]` (LRU), keeps `parents[0]`, `[2]`, `[3]`, `[4]`.
        cache.add_hashed(&key_for(&parents[4]), hash, &parents[4]);
        assert_eq!(cache.len(), 4);
        assert!(cache.find_hashed(&key_for(&parents[1]), hash).is_none());
        for idx in [0, 2, 3, 4] {
            let found = cache.find_hashed(&key_for(&parents[idx]), hash);
            assert!(
                found.is_some_and(|s| Arc::ptr_eq(&s, &parents[idx])),
                "entry {idx} should still be cached"
            );
        }

        cache.clear();
        assert!(cache.is_empty());
        assert!(cache.find_hashed(&key_for(&parents[0]), hash).is_none());
    }

    #[test]
    fn explicit_inheritance_is_not_cached() {
        let mut cache = MatchedPropertiesCache::default();
        let parent = Arc::new(ComputedStyle::initial());
        let mut style = ComputedStyle::initial();
        style.explicit_inheritance = true;
        let style = Arc::new(style);
        let key = key_for(&parent);
        cache.add(&key, &style);
        assert!(cache.is_empty());
        assert!(cache.find(&key).is_none());

        // Root element skips MPC caching altogether (`MatchedPropertiesCache::takes`).
        assert!(!MatchedPropertiesCache::takes(
            &[],
            Position {
                is_root: true,
                ..test_position()
            }
        ));
    }

    fn block_of<'a>(
        origin: Origin,
        order: usize,
        set: &'a CssPropertyValueSet,
        important: bool,
    ) -> Block<'a> {
        (
            CascadePriority {
                level: CascadePriority::level(origin, important),
                tree: CascadePriority::tree(0, important),
                style_attribute: false,
                layer: CascadePriority::layer(CascadePriority::UNLAYERED_LAYER, important),
                specificity: 0,
                proximity: 0,
                order,
            },
            set,
            important,
            BlockSource::Own,
        )
    }

    #[test]
    fn direct_cascade_font_size_var_and_invalid_var_do_not_fall_through() {
        let mut parent = ComputedStyle::initial();
        parent.font_mut().size = 16.0;

        // Own custom property feeds `font-size: var(--fs)`, which feeds `width: 2em`.
        let low = CssPropertyValueSet::parse("font-size: 30px; width: 2em;");
        let high = CssPropertyValueSet::parse("--fs: 24px; font-size: var(--fs);");
        let blocks = [
            block_of(Origin::Author, 0, &low, false),
            block_of(Origin::Author, 1, &high, false),
        ];
        let cascaded = cascade_declarations(
            &blocks,
            &parent,
            false,
            &test_env(),
            |_| true,
            None,
            CascadeFonts::default(),
        );
        assert_eq!(cascaded.style.font.size, 24.0);
        assert_eq!(
            cascaded.style.box_data.width,
            computed_style::Size::Px(48.0)
        );

        // Invalid `font-size: var(--missing)` wins and becomes `unset` (= parent's 16px),
        // NOT falling back to the lower-priority `font-size: 30px`.
        let invalid = CssPropertyValueSet::parse("font-size: var(--missing);");
        let blocks = [
            block_of(Origin::Author, 0, &low, false),
            block_of(Origin::Author, 1, &invalid, false),
        ];
        let cascaded = cascade_declarations(
            &blocks,
            &parent,
            false,
            &test_env(),
            |_| true,
            None,
            CascadeFonts::default(),
        );
        assert_eq!(cascaded.style.font.size, 16.0);
        assert_eq!(
            cascaded.style.box_data.width,
            computed_style::Size::Px(32.0)
        );

        // Relative `font-size: calc(2em + 0px)` evaluates `em` via `cx.font_size`;
        // it must apply once in Pass 1 against `parent.font.size` (16 -> 32px)
        // and be skipped in Pass 2 so it is NOT doubled to 64px.
        let rel_fs = CssPropertyValueSet::parse("font-size: calc(2em + 0px); width: 2em;");
        let blocks = [block_of(Origin::Author, 0, &rel_fs, false)];
        let cascaded = cascade_declarations(
            &blocks,
            &parent,
            false,
            &test_env(),
            |_| true,
            None,
            CascadeFonts::default(),
        );
        assert_eq!(cascaded.style.font.size, 32.0);
        assert_eq!(
            cascaded.style.box_data.width,
            computed_style::Size::Px(64.0)
        );

        // Animated `font-size` wins even over `!important` declarations and drives `em`.
        let important_fs = CssPropertyValueSet::parse("font-size: 40px !important; width: 2em;");
        let blocks = [
            block_of(Origin::Author, 0, &important_fs, false),
            block_of(Origin::Author, 0, &important_fs, true),
        ];
        let cascaded = cascade_declarations(
            &blocks,
            &parent,
            false,
            &test_env(),
            |_| true,
            Some(20.0),
            CascadeFonts::default(),
        );
        assert_eq!(cascaded.style.font.size, 20.0);
        assert_eq!(
            cascaded.style.box_data.width,
            computed_style::Size::Px(40.0)
        );
    }

    #[test]
    fn direct_cascade_many_custom_properties_flow_relative_and_author_styled() {
        let parent = ComputedStyle::initial();
        let low = CssPropertyValueSet::parse(
            "--c0: 0; --c1: 1; --c2: 2; --c3: 3; --c4: 4; --c5: 5; \
             --c6: 6; --c7: 7; --c8: 8; --c9: 9; --c10: 10; \
             background-color: red; border-top-style: solid; border-top-left-radius: 4px;",
        );
        let high = CssPropertyValueSet::parse(
            "--c0: override0; --c8: override8; --c11: 11; \
             direction: rtl; margin-inline-start: 12px; margin-right: 5px;",
        );
        let ua_important = CssPropertyValueSet::parse("background-color: blue !important;");
        let blocks = [
            block_of(Origin::Author, 0, &low, false),
            block_of(Origin::Author, 1, &high, false),
            block_of(Origin::UserAgent, 2, &ua_important, true),
        ];
        let cascaded = cascade_declarations(
            &blocks,
            &parent,
            false,
            &test_env(),
            |_| true,
            None,
            CascadeFonts::default(),
        );
        assert_eq!(
            cascaded.style.variables.get("--c0").map(|v| &**v),
            Some("override0")
        );
        assert_eq!(
            cascaded.style.variables.get("--c7").map(|v| &**v),
            Some("7")
        );
        assert_eq!(
            cascaded.style.variables.get("--c8").map(|v| &**v),
            Some("override8")
        );
        assert_eq!(
            cascaded.style.variables.get("--c11").map(|v| &**v),
            Some("11")
        );
        // In RTL, `margin-inline-start` maps to `margin-right`, which is later in `high`.
        assert_eq!(
            cascaded.style.surround.margin.right,
            computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(5.0))
        );
        // UA `!important` beat author `background-color`, so `author.background` is false;
        // author still won `border` and `border_radius`.
        assert!(!cascaded.author.background);
        assert!(cascaded.author.border);
        assert!(cascaded.author.border_radius);
    }

    #[test]
    fn compact_cached_block_distinguishes_origin_importance_and_clears_on_env_change() {
        assert_eq!(std::mem::size_of::<CachedBlock>(), 16);
        let sheet = css::stylesheet::Stylesheet::parse(
            ".a { color: red; background-color: blue !important; }",
            Origin::Author,
            &mut css::stylesheet::ParseLog::default(),
        );
        let css::CssRule::Style(rule) = &sheet.rules[0] else {
            panic!("expected style rule");
        };
        let parent = Arc::new(ComputedStyle::initial());
        let style = Arc::new(ComputedStyle::initial());
        let mut cache = MatchedPropertiesCache::default();

        let make_block = |origin, specificity, order, important| {
            (
                CascadePriority {
                    level: CascadePriority::level(origin, important),
                    tree: CascadePriority::tree(0, important),
                    style_attribute: false,
                    layer: CascadePriority::layer(CascadePriority::UNLAYERED_LAYER, important),
                    specificity,
                    proximity: 0,
                    order,
                },
                rule.block.as_ref(),
                important,
                BlockSource::Rule(&rule.block),
            )
        };

        let author_normal_low = [make_block(Origin::Author, 10, 1, false)];
        let author_normal_high = [make_block(Origin::Author, 100, 99, false)];
        let ua_normal = [make_block(Origin::UserAgent, 10, 1, false)];
        let author_important = [make_block(Origin::Author, 10, 1, true)];

        fn key_with<'k, 'a>(
            blocks: &'k [Block<'a>],
            parent: &'k Arc<ComputedStyle>,
        ) -> CacheKey<'k, 'a> {
            CacheKey {
                blocks,
                parent,
                shared_parent: Some(parent),
                position: test_position(),
                applies: |_| true,
            }
        }

        let env1 = test_env();
        cache.sync_environment(&env1);
        let k_low = key_with(&author_normal_low, &parent);
        let k_low_hash = MatchedPropertiesCache::hash(&k_low);
        cache.add(&k_low, &style);
        assert_eq!(cache.len(), 1);

        // Re-syncing the identical environment keeps cached entries intact.
        cache.sync_environment(&env1);
        assert_eq!(cache.len(), 1);

        // Same rule, origin, and importance with different specificity/order shares entry.
        let k_high = key_with(&author_normal_high, &parent);
        assert_eq!(k_low_hash, MatchedPropertiesCache::hash(&k_high));
        assert!(cache.find(&k_high).is_some());

        // Different origin (UA vs Author) or different importance (normal vs !important)
        // must miss even under a simulated hash collision (directly exercising `CachedBlock::matches`).
        assert!(
            cache
                .find_hashed(&key_with(&ua_normal, &parent), k_low_hash)
                .is_none()
        );
        assert!(
            cache
                .find_hashed(&key_with(&author_important, &parent), k_low_hash)
                .is_none()
        );

        // Environment change clears the whole cache and adopts the new env.
        let env2 = Environment {
            viewport: SizeF::new(1024.0, 768.0),
            ..env1
        };
        cache.sync_environment(&env2);
        assert!(cache.is_empty());
        assert!(cache.find(&key_with(&author_normal_low, &parent)).is_none());
        cache.add(&key_with(&author_normal_low, &parent), &style);
        assert_eq!(cache.len(), 1);
        assert!(cache.find(&key_with(&author_normal_low, &parent)).is_some());

        // A third env also clears prior entries.
        let env3 = Environment {
            viewport: SizeF::new(1280.0, 720.0),
            ..env1
        };
        cache.sync_environment(&env3);
        assert!(cache.is_empty());
        cache.add(&key_with(&author_normal_high, &parent), &style);
        assert_eq!(cache.len(), 1);
        assert!(cache.find(&key_with(&author_normal_low, &parent)).is_some());
    }

    #[test]
    fn partial_hit_shares_non_inherited_groups_backfills_main_and_guards_deps() {
        let parse_rule = |css: &str| {
            let sheet = css::stylesheet::Stylesheet::parse(
                css,
                Origin::Author,
                &mut css::stylesheet::ParseLog::default(),
            );
            match &sheet.rules[0] {
                css::CssRule::Style(rule) => rule.clone(),
                _ => panic!("expected style rule"),
            }
        };
        fn block_of(rule: &Arc<StyleRule>, order: usize, important: bool) -> Block<'_> {
            (
                CascadePriority {
                    level: CascadePriority::level(Origin::Author, important),
                    tree: CascadePriority::tree(0, important),
                    style_attribute: false,
                    layer: CascadePriority::layer(CascadePriority::UNLAYERED_LAYER, important),
                    specificity: 10,
                    proximity: 0,
                    order,
                },
                rule.block.as_ref(),
                important,
                BlockSource::Rule(&rule.block),
            )
        }
        let parent_with = |mutate: fn(&mut ComputedStyle)| {
            let mut s = ComputedStyle::initial();
            mutate(&mut s);
            Arc::new(s)
        };
        let env = test_env();
        let mut cache = MatchedPropertiesCache::default();
        cache.sync_environment(&env);

        let run = |cache: &mut MatchedPropertiesCache,
                   blocks: &[Block<'_>],
                   parent: &Arc<ComputedStyle>,
                   position: Position| {
            cascade_blocks(
                blocks,
                parent,
                parent,
                position,
                &env,
                |_| true,
                None,
                Some(parent),
                Some(cache),
                CascadeFonts::default(),
            )
        };

        // 1. Pure non-inherited rule: partial hit shares all non-inherited Arcs,
        // backfills main table for subsequent siblings, and keeps original parent full-hitting.
        let r_box = parse_rule(
            ".a { width: 50px; padding: 8px; border: 1px solid red; flex-grow: 2; transform: rotate(1deg); }",
        );
        let b_box = [block_of(&r_box, 1, false)];
        let p_red = parent_with(|s| {
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(255, 0, 0))
        });
        let p_blue = parent_with(|s| {
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(0, 0, 255))
        });

        let s1 = run(&mut cache, &b_box, &p_red, test_position());
        assert_eq!((cache.hits, cache.partial_hits), (0, 0));
        let s2 = run(&mut cache, &b_box, &p_blue, test_position());
        assert_eq!((cache.hits, cache.partial_hits), (0, 1));
        assert_eq!(s2.color, p_blue.color);
        assert!(Arc::ptr_eq(&s1.box_data, &s2.box_data));
        assert!(Arc::ptr_eq(&s1.surround, &s2.surround));
        assert!(Arc::ptr_eq(&s1.border, &s2.border));
        assert!(Arc::ptr_eq(&s1.flex, &s2.flex));
        assert!(Arc::ptr_eq(&s1.effects, &s2.effects));
        // Backfilled into main table: second blue sibling full-hits; red parent still full-hits.
        let s3 = run(&mut cache, &b_box, &p_blue, test_position());
        assert_eq!((cache.hits, cache.partial_hits), (1, 1));
        assert!(Arc::ptr_eq(&s2, &s3));
        let s4 = run(&mut cache, &b_box, &p_red, test_position());
        assert_eq!((cache.hits, cache.partial_hits), (2, 1));
        assert!(Arc::ptr_eq(&s1, &s4));

        // 2. Inherited + custom + inherited `var()` rule: still partial-hits even
        // when parent's custom property changes, and invalid `font-size: var(--bad)`
        // does not fall through to lower priority.
        let r_low = parse_rule(".i { font-size: 24px; color: black; padding: 4px; }");
        let r_high = parse_rule(".i { --x: 1; font-size: var(--bad); color: var(--fg); }");
        let b_inh = [block_of(&r_low, 1, false), block_of(&r_high, 2, false)];
        let p_var1 = parent_with(|s| s.variables.set("--fg".into(), Some("red".into())));
        let p_var2 = parent_with(|s| s.variables.set("--fg".into(), Some("lime".into())));
        let si1 = run(&mut cache, &b_inh, &p_var1, test_position());
        let before = cache.partial_hits;
        let si2 = run(&mut cache, &b_inh, &p_var2, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert!(Arc::ptr_eq(&si1.surround, &si2.surround));
        assert_eq!(si2.color, gfx::Color::rgb(0, 255, 0));
        assert_eq!(si2.font.size, 16.0);
        assert_eq!(si2.variables.get("--x").map(|v| &**v), Some("1"));

        // Relative `font-size: calc(2em + 0px)` evaluates `em` via `cx.font_size`;
        // Pass 1 must mark `FontSize` seen so Pass 2 does not double it.
        let r_calc_fs = parse_rule(".cfs { font-size: calc(2em + 0px); padding: 4px; }");
        let b_calc_fs = [block_of(&r_calc_fs, 1, false)];
        let _scfs1 = run(&mut cache, &b_calc_fs, &p_red, test_position());
        let before = cache.partial_hits;
        let scfs2 = run(&mut cache, &b_calc_fs, &p_blue, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert_eq!(scfs2.font.size, 32.0);

        // 3. `em` dependency guard + 2-way partial bucket keeping two font sizes alive.
        let r_em = parse_rule(".e { width: 2em; padding: 3px; }");
        let b_em = [block_of(&r_em, 1, false)];
        let p16_a = parent_with(|s| {
            s.font_mut().size = 16.0;
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(1, 0, 0));
        });
        let p16_b = parent_with(|s| {
            s.font_mut().size = 16.0;
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(2, 0, 0));
        });
        let p20_a = parent_with(|s| {
            s.font_mut().size = 20.0;
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(3, 0, 0));
        });
        let p16_c = parent_with(|s| {
            s.font_mut().size = 16.0;
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(4, 0, 0));
        });
        let se1 = run(&mut cache, &b_em, &p16_a, test_position());
        let before = cache.partial_hits;
        let se2 = run(&mut cache, &b_em, &p16_b, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert!(Arc::ptr_eq(&se1.box_data, &se2.box_data));
        // Different font size declines partial hit and stores 20px in way 0 (16px moves to way 1).
        let before = cache.partial_hits;
        let se3 = run(&mut cache, &b_em, &p20_a, test_position());
        assert_eq!(cache.partial_hits, before);
        assert_eq!(se3.box_data.width, computed_style::Size::Px(40.0));
        // 16px still hits way 1 in the 2-way partial bucket!
        let se4 = run(&mut cache, &b_em, &p16_c, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert!(Arc::ptr_eq(&se1.box_data, &se4.box_data));

        // Rule overriding `font-size` to fixed 20px with `width: 2em`: partial-hits
        // across parents with different font sizes because own `font.size` matches.
        let r_fixed_em = parse_rule(".fe { font-size: 20px; width: 2em; }");
        let b_fixed_em = [block_of(&r_fixed_em, 1, false)];
        let sf1 = run(&mut cache, &b_fixed_em, &p16_a, test_position());
        let before = cache.partial_hits;
        let sf2 = run(&mut cache, &b_fixed_em, &p20_a, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert!(Arc::ptr_eq(&sf1.box_data, &sf2.box_data));

        // Rule with `font-size: 2em; width: 2em;`: declines partial hit when own `font.size` differs.
        let r_rel_em = parse_rule(".re { font-size: 2em; width: 2em; }");
        let b_rel_em = [block_of(&r_rel_em, 1, false)];
        let _sr1 = run(&mut cache, &b_rel_em, &p16_a, test_position());
        let before = cache.partial_hits;
        let sr2 = run(&mut cache, &b_rel_em, &p20_a, test_position());
        assert_eq!(cache.partial_hits, before);
        assert_eq!(sr2.box_data.width, computed_style::Size::Px(80.0));

        // `SearchFieldCancelButton` sizes from `style.font.size`: declines partial hit on font-size change.
        let r_auto = parse_rule(".btn { appearance: auto; }");
        let b_auto = [block_of(&r_auto, 1, false)];
        let cancel_pos = Position {
            control: theme::Control::for_part("-webkit-search-cancel-button"),
            ..test_position()
        };
        let sc1 = run(&mut cache, &b_auto, &p16_a, cancel_pos);
        let before = cache.partial_hits;
        let sc2 = run(&mut cache, &b_auto, &p20_a, cancel_pos);
        assert_eq!(cache.partial_hits, before);
        assert_ne!(sc1.box_data.width, sc2.box_data.width);

        // 4. Flow-relative guard: declines when writing direction differs, succeeds when same.
        let r_flow = parse_rule(".fl { margin-inline-start: 10px; }");
        let b_flow = [block_of(&r_flow, 1, false)];
        let p_rtl = parent_with(|s| {
            s.rare_inherited_mut().direction = computed_style::Direction::Rtl;
        });
        let sfl1 = run(&mut cache, &b_flow, &p_red, test_position());
        let before = cache.partial_hits;
        let sfl2 = run(&mut cache, &b_flow, &p_blue, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert!(Arc::ptr_eq(&sfl1.surround, &sfl2.surround));
        let before = cache.partial_hits;
        let sfl3 = run(&mut cache, &b_flow, &p_rtl, test_position());
        assert_eq!(cache.partial_hits, before);
        assert_eq!(
            sfl3.surround.margin.right,
            computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(10.0))
        );

        // Flow-relative + inherited property (`color: red`) without `direction`:
        // declines partial hit when parent's direction differs (tests post-inherited check).
        let r_flow_inh = parse_rule(".fli { color: red; margin-inline-start: 14px; }");
        let b_flow_inh = [block_of(&r_flow_inh, 1, false)];
        let _sfli1 = run(&mut cache, &b_flow_inh, &p_red, test_position());
        let before = cache.partial_hits;
        let sfli2 = run(&mut cache, &b_flow_inh, &p_rtl, test_position());
        assert_eq!(cache.partial_hits, before);
        assert_eq!(
            sfli2.surround.margin.right,
            computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(14.0))
        );

        // Flow-relative + `direction: rtl` in rule: partial-hits across LTR/RTL parents.
        let r_flow_rtl = parse_rule(".flr { direction: rtl; margin-inline-start: 12px; }");
        let b_flow_rtl = [block_of(&r_flow_rtl, 1, false)];
        let sflr1 = run(&mut cache, &b_flow_rtl, &p_red, test_position());
        let before = cache.partial_hits;
        let sflr2 = run(&mut cache, &b_flow_rtl, &p_rtl, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert!(Arc::ptr_eq(&sflr1.surround, &sflr2.surround));

        // 5. Non-inherited `var()` guard: partial-hits when variables match, declines when they differ.
        let r_nvar = parse_rule(".nv { width: var(--w); }");
        let b_nvar = [block_of(&r_nvar, 1, false)];
        let p_w10_a = parent_with(|s| {
            s.variables.set("--w".into(), Some("10px".into()));
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(10, 0, 0));
        });
        let p_w10_b = parent_with(|s| {
            s.variables.set("--w".into(), Some("10px".into()));
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(20, 0, 0));
        });
        let p_w20 = parent_with(|s| {
            s.variables.set("--w".into(), Some("20px".into()));
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(30, 0, 0));
        });
        let snv1 = run(&mut cache, &b_nvar, &p_w10_a, test_position());
        let before = cache.partial_hits;
        let snv2 = run(&mut cache, &b_nvar, &p_w10_b, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert!(Arc::ptr_eq(&snv1.box_data, &snv2.box_data));
        let before = cache.partial_hits;
        let snv3 = run(&mut cache, &b_nvar, &p_w20, test_position());
        assert_eq!(cache.partial_hits, before);
        assert_eq!(snv3.box_data.width, computed_style::Size::Px(20.0));

        // 6. `::marker` guard (list-style-position) + inherited text-indent zeroing.
        let r_marker = parse_rule(".m { padding: 2px; }");
        let b_marker = [block_of(&r_marker, 1, false)];
        let marker_pos = Position {
            pseudo: Some(PseudoId::Marker),
            ..test_position()
        };
        let p_out_indent = parent_with(|s| {
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(0, 128, 0));
            s.rare_inherited_mut().text_indent = LengthPercentage::Px(15.0);
        });
        let p_inside = parent_with(|s| {
            s.rare_inherited_mut().list_style_position = ListStylePosition::Inside;
        });
        let sm1 = run(&mut cache, &b_marker, &p_red, marker_pos);
        assert_eq!(sm1.display, Display::InlineBlock);
        let before = cache.partial_hits;
        let sm2 = run(&mut cache, &b_marker, &p_out_indent, marker_pos);
        assert_eq!(cache.partial_hits, before + 1);
        assert_eq!(sm2.display, Display::InlineBlock);
        assert_eq!(sm2.rare_inherited.text_indent, LengthPercentage::Px(0.0));
        let before = cache.partial_hits;
        let sm3 = run(&mut cache, &b_marker, &p_inside, marker_pos);
        assert_eq!(cache.partial_hits, before);
        assert_eq!(sm3.display, Display::Inline);

        // 7. Inherited post-cascade adjustments on partial hit:
        // blocking wheel, Menulist line-height reset, text-decoration propagation & stopping,
        // and inherited vs non-inherited viewport-unit tracking.
        let wheel_pos = Position {
            blocking_wheel: true,
            ..test_position()
        };
        let _sw1 = run(&mut cache, &b_box, &p_red, wheel_pos);
        let before = cache.partial_hits;
        let sw2 = run(&mut cache, &b_box, &p_blue, wheel_pos);
        assert_eq!(cache.partial_hits, before + 1);
        assert!(sw2.inside_blocking_wheel_event_handler);

        let menu_pos = Position {
            control: theme::Control::for_element("select", "", true),
            ..test_position()
        };
        let p_lh = parent_with(|s| {
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(5, 5, 5));
            s.line_height = computed_style::LineHeight::Px(30.0);
        });
        let _sml1 = run(&mut cache, &b_auto, &p_red, menu_pos);
        let before = cache.partial_hits;
        let sml2 = run(&mut cache, &b_auto, &p_lh, menu_pos);
        assert_eq!(cache.partial_hits, before + 1);
        assert_eq!(sml2.line_height, computed_style::LineHeight::Normal);

        // Text-decoration propagation (`stop_propagate = false`) and stopping (`inline-block`).
        let r_under = parse_rule(".u { text-decoration: underline; }");
        let b_under = [block_of(&r_under, 1, false)];
        let r_ib = parse_rule(".ib { display: inline-block; }");
        let b_ib = [block_of(&r_ib, 1, false)];
        let p_under = run(&mut cache, &b_under, &p_red, test_position());
        let before = cache.partial_hits;
        let su2 = run(&mut cache, &b_under, &p_blue, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert_eq!(su2.rare_inherited.applied_text_decorations.len(), 1);
        assert_eq!(
            su2.rare_inherited.applied_text_decorations[0].color,
            p_blue.color
        );
        let _sib1 = run(&mut cache, &b_ib, &p_red, test_position());
        let before = cache.partial_hits;
        let sib2 = run(&mut cache, &b_ib, &p_under, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert!(sib2.rare_inherited.applied_text_decorations.is_empty());

        // Viewport-unit separation: inherited `font-size: var(--s)` with `5vw` vs `10px`,
        // and non-inherited `width: 10vw`.
        let r_ivw = parse_rule(".ivw { font-size: var(--s); padding: 2px; }");
        let b_ivw = [block_of(&r_ivw, 1, false)];
        let p_vw = parent_with(|s| s.variables.set("--s".into(), Some("5vw".into())));
        let p_px = parent_with(|s| s.variables.set("--s".into(), Some("10px".into())));
        let p_vw2 = parent_with(|s| {
            s.variables.set("--s".into(), Some("6vw".into()));
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(7, 7, 7));
        });
        let siv1 = run(&mut cache, &b_ivw, &p_vw, test_position());
        assert!(siv1.has_viewport_units());
        let before = cache.partial_hits;
        let siv2 = run(&mut cache, &b_ivw, &p_px, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert!(!siv2.has_viewport_units());
        let siv3 = run(&mut cache, &b_ivw, &p_vw2, test_position());
        assert_eq!(cache.partial_hits, before + 2);
        assert!(siv3.has_viewport_units());
        let r_nvw = parse_rule(".nvw { width: 10vw; }");
        let b_nvw = [block_of(&r_nvw, 1, false)];
        let snvw1 = run(&mut cache, &b_nvw, &p_red, test_position());
        assert!(snvw1.has_viewport_units());
        let before = cache.partial_hits;
        let snvw2 = run(&mut cache, &b_nvw, &p_blue, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert!(snvw2.has_viewport_units());

        // `clear()` clears `partial_buckets` too (verify against `b_nvw`,
        // which just partial-hit above so it is guaranteed present before `clear()`).
        cache.clear();
        cache.sync_environment(&env);
        let before = cache.partial_hits;
        let _after_clear = run(&mut cache, &b_nvw, &p_blue, test_position());
        assert_eq!(cache.partial_hits, before);
    }

    #[test]
    fn readonly_lookup_partial_backfill_and_deterministic_l1_l2_merge() {
        let parse_rule = |css: &str| {
            let mut log = css::stylesheet::ParseLog::default();
            let sheet = css::stylesheet::Stylesheet::parse(css, Origin::Author, &mut log);
            match &sheet.rules[0] {
                css::CssRule::Style(rule) => rule.clone(),
                _ => panic!("expected style rule"),
            }
        };
        fn block_of(rule: &Arc<StyleRule>) -> Block<'_> {
            (
                CascadePriority {
                    level: CascadePriority::level(Origin::Author, false),
                    tree: CascadePriority::tree(0, false),
                    style_attribute: false,
                    layer: CascadePriority::UNLAYERED_LAYER,
                    specificity: 10,
                    proximity: 0,
                    order: 1,
                },
                &rule.block,
                false,
                BlockSource::Rule(&rule.block),
            )
        }
        let parent_with_color = |r, g, b| {
            let mut s = ComputedStyle::initial();
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(r, g, b));
            Arc::new(s)
        };

        let env = test_env();
        let mut l2 = MatchedPropertiesCache::default();
        l2.sync_environment(&env);

        let r_box = parse_rule(".card { width: 42px; padding: 6px; }");
        let b_box = [block_of(&r_box)];
        let p_red = parent_with_color(255, 0, 0);
        let p_blue = parent_with_color(0, 0, 255);
        let p_green = parent_with_color(0, 255, 0);

        fn all_apply(_: LonghandId) -> bool {
            true
        }
        let k_red = CacheKey {
            blocks: &b_box,
            parent: &p_red,
            shared_parent: Some(&p_red),
            position: test_position(),
            applies: all_apply,
        };
        let k_blue = CacheKey {
            blocks: &b_box,
            parent: &p_blue,
            shared_parent: Some(&p_blue),
            position: test_position(),
            applies: all_apply,
        };
        let (base_blue, full_blue) = MatchedPropertiesCache::hashes(&k_blue);

        // Empty L2 returns None for both full and partial read-only lookups.
        assert!(l2.find_readonly(&k_red).is_none());
        assert!(matches!(
            l2.find_partial_hashed_readonly(&k_blue, base_blue, &env),
            PartialReadonlyLookup::Miss
        ));

        // Populate L2 with `p_red`.
        let s_red = cascade_blocks(
            &b_box,
            &p_red,
            &p_red,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_red),
            Some(&mut l2),
            CascadeFonts::default(),
        );
        assert_eq!((l2.hits, l2.partial_hits), (0, 0));

        // Construct a parent differing only in `rare_inherited.letter_spacing`
        // so it hashes to the exact same `full_hash` and bucket as `k_red`.
        let mut p_red_ls = (*p_red).clone();
        p_red_ls.rare_inherited_mut().letter_spacing = Some(3.0);
        let p_red_ls = Arc::new(p_red_ls);
        let k_red_ls = CacheKey {
            blocks: &b_box,
            parent: &p_red_ls,
            shared_parent: Some(&p_red_ls),
            position: test_position(),
            applies: all_apply,
        };
        assert_eq!(
            MatchedPropertiesCache::hash(&k_red),
            MatchedPropertiesCache::hash(&k_red_ls)
        );

        // Concurrent workers read L2 lock-free (full hit on `p_red`, miss on
        // same-hash different-parent `p_red_ls`, partial hit on `p_blue`) and
        // backfill into L1.
        let l1 = std::thread::scope(|scope| {
            let h1 = scope.spawn(|| {
                let hit = l2.find_readonly(&k_red).expect("full readonly hit");
                assert!(Arc::ptr_eq(&hit, &s_red));
                assert!(l2.find_readonly(&k_red_ls).is_none());
                assert!(l2.find_readonly(&k_blue).is_none());

                let PartialReadonlyLookup::Hit(partial) =
                    l2.find_partial_hashed_readonly(&k_blue, base_blue, &env)
                else {
                    panic!("expected partial readonly hit");
                };
                assert_eq!(partial.style().color, p_blue.color);
                assert!(Arc::ptr_eq(&partial.style().box_data, &s_red.box_data));

                let mut worker_l1 = MatchedPropertiesCache::default();
                worker_l1.sync_environment(&env);
                worker_l1.backfill_partial(&k_blue, full_blue, &partial);
                let style = partial.into_style();
                let backfilled = worker_l1
                    .find_hashed_readonly(&k_blue, full_blue)
                    .expect("backfilled in L1");
                assert!(Arc::ptr_eq(&backfilled, &style));
                worker_l1.hits = 1;
                worker_l1.partial_hits = 1;
                (worker_l1, style)
            });
            h1.join().expect("worker joined")
        });
        let (worker_l1, s_blue) = l1;
        // Read-only queries did not mutate L2 counters or insert `p_blue`.
        assert_eq!((l2.hits, l2.partial_hits), (0, 0));
        assert!(l2.find_readonly(&k_blue).is_none());

        // `backfill_partial` skips `explicit_inheritance` styles.
        let mut exp_l1 = MatchedPropertiesCache::default();
        exp_l1.sync_environment(&env);
        let mut exp_style = (*s_blue).clone();
        exp_style.explicit_inheritance = true;
        let PartialReadonlyLookup::Hit(template_hit) =
            l2.find_partial_hashed_readonly(&k_blue, base_blue, &env)
        else {
            panic!("expected partial readonly hit");
        };
        let fake_partial = PartialHit {
            style: Arc::new(exp_style),
            template: template_hit.template,
        };
        exp_l1.backfill_partial(&k_blue, full_blue, &fake_partial);
        assert!(exp_l1.is_empty());

        // `merge_from` ignores mismatched environment.
        let mut other_env_l1 = MatchedPropertiesCache::default();
        let mut env2 = env;
        env2.viewport = SizeF::new(1024.0, 768.0);
        other_env_l1.sync_environment(&env2);
        let _ = cascade_blocks(
            &b_box,
            &p_green,
            &p_green,
            test_position(),
            &env2,
            all_apply,
            None,
            Some(&p_green),
            Some(&mut other_env_l1),
            CascadeFonts::default(),
        );
        l2.merge_from(&other_env_l1);
        let k_green = CacheKey {
            blocks: &b_box,
            parent: &p_green,
            shared_parent: Some(&p_green),
            position: test_position(),
            applies: all_apply,
        };
        assert!(l2.find_readonly(&k_green).is_none());

        // `merge_from` with matching environment transfers `p_blue` and hit counts.
        l2.merge_from(&worker_l1);
        assert_eq!((l2.hits, l2.partial_hits), (1, 1));
        let merged_blue = l2.find_readonly(&k_blue).expect("merged into L2");
        assert!(Arc::ptr_eq(&merged_blue, &s_blue));
        // Original `p_red` remains intact in the 4-way set.
        let still_red = l2.find_readonly(&k_red).expect("red preserved in L2");
        assert!(Arc::ptr_eq(&still_red, &s_red));
    }

    #[test]
    fn cascade_blocks_l1_l2_probes_full_partial_and_merges_across_set_counts() {
        let parse_rule = |css: &str| {
            let mut log = css::stylesheet::ParseLog::default();
            let sheet = css::stylesheet::Stylesheet::parse(css, Origin::Author, &mut log);
            match &sheet.rules[0] {
                css::CssRule::Style(rule) => rule.clone(),
                _ => panic!("expected style rule"),
            }
        };
        fn rule_block(rule: &Arc<StyleRule>) -> Block<'_> {
            (
                CascadePriority {
                    level: CascadePriority::level(Origin::Author, false),
                    tree: CascadePriority::tree(0, false),
                    style_attribute: false,
                    layer: CascadePriority::UNLAYERED_LAYER,
                    specificity: 10,
                    proximity: 0,
                    order: 1,
                },
                &rule.block,
                false,
                BlockSource::Rule(&rule.block),
            )
        }
        fn all_apply(_: LonghandId) -> bool {
            true
        }

        let env = test_env();
        let pos = test_position();
        let mut p_red = ComputedStyle::initial();
        p_red.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(200, 0, 0));
        let p_red = Arc::new(p_red);

        let mut p_blue = ComputedStyle::initial();
        p_blue.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(0, 0, 200));
        let p_blue = Arc::new(p_blue);

        let r_margin = parse_rule("div { width: 40px; margin-top: 12px }");
        let r_pad = parse_rule("div { height: 24px; padding-left: 8px }");
        let b_margin = [rule_block(&r_margin)];
        let b_pad = [rule_block(&r_pad)];

        let mut l2 = MatchedPropertiesCache::default();
        l2.sync_environment(&env);
        let s_l2 = cascade_blocks(
            &b_margin,
            &p_red,
            &p_red,
            pos,
            &env,
            all_apply,
            None,
            Some(&p_red),
            Some(&mut l2),
            CascadeFonts::default(),
        );
        assert_eq!(l2.len(), 1);

        let mut l1 = MatchedPropertiesCache::with_sets(16);
        l1.sync_environment(&env);

        // 1. L2 full hit: returns same Arc, increments L1 hits without mutating L1 len.
        let hit_l2 = cascade_blocks_l1_l2(
            &b_margin,
            &p_red,
            &p_red,
            pos,
            &env,
            all_apply,
            Some(&p_red),
            &mut l1,
            &l2,
            None,
        )
        .expect("no local font metrics");
        assert!(Arc::ptr_eq(&hit_l2, &s_l2));
        assert_eq!(l1.hits, 1);
        assert_eq!(l1.len(), 0);

        // 2. L2 partial hit under `p_blue`: backfills L1 main table and shares non-inherited group.
        let partial_l2 = cascade_blocks_l1_l2(
            &b_margin,
            &p_blue,
            &p_blue,
            pos,
            &env,
            all_apply,
            Some(&p_blue),
            &mut l1,
            &l2,
            None,
        )
        .expect("no local font metrics");
        assert_eq!(partial_l2.color, p_blue.color);
        assert!(Arc::ptr_eq(&partial_l2.box_data, &s_l2.box_data));
        assert_eq!(l1.partial_hits, 1);
        assert_eq!(l1.len(), 1);

        // 3. Subsequent identical call full-hits L1 directly.
        let hit_l1 = cascade_blocks_l1_l2(
            &b_margin,
            &p_blue,
            &p_blue,
            pos,
            &env,
            all_apply,
            Some(&p_blue),
            &mut l1,
            &l2,
            None,
        )
        .expect("no local font metrics");
        assert!(Arc::ptr_eq(&hit_l1, &partial_l2));
        assert_eq!(l1.hits, 2);

        // 4. Full miss cascades and populates L1 (L2 remains read-only).
        let miss_l1 = cascade_blocks_l1_l2(
            &b_pad,
            &p_red,
            &p_red,
            pos,
            &env,
            all_apply,
            Some(&p_red),
            &mut l1,
            &l2,
            None,
        )
        .expect("no local font metrics");
        assert_eq!(l1.len(), 2);
        assert_eq!(l2.len(), 1);

        // 5. L1 partial hit under `p_blue` (not present in L2): hits L1 partial table.
        let partial_l1 = cascade_blocks_l1_l2(
            &b_pad,
            &p_blue,
            &p_blue,
            pos,
            &env,
            all_apply,
            Some(&p_blue),
            &mut l1,
            &l2,
            None,
        )
        .expect("no local font metrics");
        assert_eq!(partial_l1.color, p_blue.color);
        assert!(Arc::ptr_eq(&partial_l1.box_data, &miss_l1.box_data));
        assert_eq!(l1.partial_hits, 2);
        assert_eq!(l1.len(), 3);

        // 6. Merge 16-set L1 into 1,024-set L2 and reset L1 while preserving env.
        l2.merge_from(&l1);
        assert!(l2.len() >= 4);
        assert_eq!(l2.hits, 2);
        assert_eq!(l2.partial_hits, 2);
        let k_pad = CacheKey {
            blocks: &b_pad,
            parent: &p_red,
            shared_parent: Some(&p_red),
            position: pos,
            applies: all_apply,
        };
        assert_eq!(l2.find(&k_pad).as_deref(), Some(&*miss_l1));

        l1.reset_entries();
        assert_eq!(l1.len(), 0);
        assert_eq!(l1.hits, 0);
        assert_eq!(l1.partial_hits, 0);
        assert!(l1.has_environment(&env));
    }

    #[test]
    fn merge_hot_from_promotes_reused_entries_and_skips_one_shots() {
        let parse_rule = |css: &str| {
            let mut log = css::stylesheet::ParseLog::default();
            let sheet = css::stylesheet::Stylesheet::parse(css, Origin::Author, &mut log);
            match &sheet.rules[0] {
                css::CssRule::Style(rule) => rule.clone(),
                _ => panic!("expected style rule"),
            }
        };
        fn rule_block(rule: &Arc<StyleRule>) -> Block<'_> {
            (
                CascadePriority {
                    level: CascadePriority::level(Origin::Author, false),
                    tree: CascadePriority::tree(0, false),
                    style_attribute: false,
                    layer: CascadePriority::UNLAYERED_LAYER,
                    specificity: 10,
                    proximity: 0,
                    order: 1,
                },
                &rule.block,
                false,
                BlockSource::Rule(&rule.block),
            )
        }
        fn all_apply(_: LonghandId) -> bool {
            true
        }

        let env = test_env();
        let pos = test_position();
        let p_a = Arc::new(ComputedStyle::initial());
        let mut p_b = ComputedStyle::initial();
        p_b.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(10, 20, 30));
        let p_b = Arc::new(p_b);

        let rules: Vec<Arc<StyleRule>> = (0..20)
            .map(|i| parse_rule(&format!("div {{ margin-top: {i}px; }}")))
            .collect();

        let mut l2 = MatchedPropertiesCache::default();
        l2.sync_environment(&env);
        let mut l1 = MatchedPropertiesCache::with_sets(64);
        l1.sync_environment(&env);

        // Insert 20 unique entries (> MERGE_ALL_MAX_LEN = 16).
        for rule in &rules {
            let b = [rule_block(rule)];
            let _ = cascade_blocks_l1_l2(
                &b,
                &p_a,
                &p_a,
                pos,
                &env,
                all_apply,
                Some(&p_a),
                &mut l1,
                &l2,
                None,
            );
        }
        // Reuse rule 18 via full hit, and rule 19 via partial hit under `p_b`.
        // The set an entry is in goes by its rule's address: only the last two
        // are sure to be there still, whichever rules share a set.
        let b18 = [rule_block(&rules[18])];
        let s18 = cascade_blocks_l1_l2(
            &b18,
            &p_a,
            &p_a,
            pos,
            &env,
            all_apply,
            Some(&p_a),
            &mut l1,
            &l2,
            None,
        )
        .expect("no local font metrics");
        let b19 = [rule_block(&rules[19])];
        let s19_b = cascade_blocks_l1_l2(
            &b19,
            &p_b,
            &p_b,
            pos,
            &env,
            all_apply,
            Some(&p_b),
            &mut l1,
            &l2,
            None,
        )
        .expect("no local font metrics");
        assert!(l1.len() > MERGE_ALL_MAX_LEN);

        l2.merge_hot_from(&l1);
        assert_eq!(l2.hits, 1);
        assert_eq!(l2.partial_hits, 1);
        // Reused rule 18 (full hit) and rule 19 (partial-hit backfill) are in L2.
        let k18 = CacheKey {
            blocks: &b18,
            parent: &p_a,
            shared_parent: Some(&p_a),
            position: pos,
            applies: all_apply,
        };
        assert_eq!(l2.find_readonly(&k18).as_deref(), Some(&*s18));
        let k19_b = CacheKey {
            blocks: &b19,
            parent: &p_b,
            shared_parent: Some(&p_b),
            position: pos,
            applies: all_apply,
        };
        assert_eq!(l2.find_readonly(&k19_b).as_deref(), Some(&*s19_b));
        // One-shot rules (e.g. rule 15) were NOT promoted into L2.
        let b15 = [rule_block(&rules[15])];
        let k15 = CacheKey {
            blocks: &b15,
            parent: &p_a,
            shared_parent: Some(&p_a),
            position: pos,
            applies: all_apply,
        };
        assert!(l2.find_readonly(&k15).is_none());

        // After `reset_entries()`, reuse bits are cleared too.
        l1.reset_entries();
        assert!(l1.hit_ways.iter().all(|&b| b == 0));

        // Low-cardinality L1 (`<= MERGE_ALL_MAX_LEN`) merges all entries even on 1st sight.
        let _ = cascade_blocks_l1_l2(
            &b15,
            &p_a,
            &p_a,
            pos,
            &env,
            all_apply,
            Some(&p_a),
            &mut l1,
            &l2,
            None,
        );
        assert!(l1.len() <= MERGE_ALL_MAX_LEN);
        l2.merge_hot_from(&l1);
        assert!(l2.find_readonly(&k15).is_some());
    }

    #[test]
    fn revert_and_revert_layer_across_origins_layers_inline_animation_and_hints() {
        fn make(
            origin: Origin,
            tree_order: u32,
            style_attribute: bool,
            layer_order: u16,
            order: usize,
            set: &CssPropertyValueSet,
            important: bool,
        ) -> Block<'_> {
            (
                CascadePriority {
                    level: CascadePriority::level(origin, important),
                    tree: CascadePriority::tree(tree_order, important),
                    style_attribute,
                    layer: CascadePriority::layer(layer_order, important),
                    specificity: 0,
                    proximity: 0,
                    order,
                },
                set,
                important,
                BlockSource::Own,
            )
        }
        fn hint(set: &CssPropertyValueSet) -> Block<'_> {
            (
                CascadePriority::PRESENTATIONAL_HINT,
                set,
                false,
                BlockSource::Own,
            )
        }
        fn anim(set: &CssPropertyValueSet) -> Block<'_> {
            (CascadePriority::ANIMATION, set, false, BlockSource::Own)
        }
        let cascade_sorted = |mut blocks: Vec<Block<'_>>, parent: &ComputedStyle| {
            blocks.sort_by_key(|(p, ..)| *p);
            cascade_declarations(
                &blocks,
                parent,
                false,
                &test_env(),
                |_| true,
                None,
                CascadeFonts::default(),
            )
        };

        let mut parent = ComputedStyle::initial();
        parent.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(1, 2, 3));
        parent.font_mut().size = 16.0;

        // 1. `revert` in Author (normal, !important) and Animation skips presentational hints
        //    and rolls back to UA normal; does NOT mark `AuthorStyled`.
        let ua = CssPropertyValueSet::parse("display: block; background-color: rgb(10, 20, 30);");
        let hints = CssPropertyValueSet::parse("width: 44px; background-color: rgb(40, 50, 60);");
        let author_revert = CssPropertyValueSet::parse(
            "display: inline; display: revert; width: revert; background-color: red; background-color: revert;",
        );
        let res = cascade_sorted(
            vec![
                make(
                    Origin::UserAgent,
                    0,
                    false,
                    CascadePriority::UNLAYERED_LAYER,
                    0,
                    &ua,
                    false,
                ),
                hint(&hints),
                make(
                    Origin::Author,
                    0,
                    false,
                    CascadePriority::UNLAYERED_LAYER,
                    1,
                    &author_revert,
                    false,
                ),
            ],
            &parent,
        );
        assert_eq!(res.style.display, Display::Block);
        assert_eq!(res.style.box_data.width, computed_style::Size::Auto);
        assert_eq!(
            res.style.background_color,
            StyleColor::Rgba(gfx::Color::rgb(10, 20, 30))
        );
        assert!(!res.author.background);

        // `revert` in Animation skips Author normal & hints, landing on UA normal.
        let author_normal = CssPropertyValueSet::parse("display: flex; width: 99px;");
        let anim_revert = CssPropertyValueSet::parse("display: revert; width: revert;");
        let res = cascade_sorted(
            vec![
                make(
                    Origin::UserAgent,
                    0,
                    false,
                    CascadePriority::UNLAYERED_LAYER,
                    0,
                    &ua,
                    false,
                ),
                hint(&hints),
                make(
                    Origin::Author,
                    0,
                    false,
                    CascadePriority::UNLAYERED_LAYER,
                    1,
                    &author_normal,
                    false,
                ),
                anim(&anim_revert),
            ],
            &parent,
        );
        assert_eq!(res.style.display, Display::Block);
        assert_eq!(res.style.box_data.width, computed_style::Size::Auto);

        // `revert` in UA normal & UA !important has no lower origin -> `unset` (inherit for `color`, initial for `display`).
        let ua_revert = CssPropertyValueSet::parse("display: revert; color: revert !important;");
        let res = cascade_sorted(
            vec![
                make(
                    Origin::UserAgent,
                    0,
                    false,
                    CascadePriority::UNLAYERED_LAYER,
                    0,
                    &ua_revert,
                    false,
                ),
                make(
                    Origin::UserAgent,
                    0,
                    false,
                    CascadePriority::UNLAYERED_LAYER,
                    0,
                    &ua_revert,
                    true,
                ),
            ],
            &parent,
        );
        assert_eq!(res.style.display, Display::Inline);
        assert_eq!(res.style.color, gfx::Color::rgb(1, 2, 3));

        // 2. `revert-layer` chain across explicit layers L3 -> L2 -> L1 -> hints -> UA,
        //    including TWO blocks in the same layer (must skip the earlier same-layer block)
        //    and shadow `:host` beating `PRESENTATIONAL_HINT`.
        let l1 = CssPropertyValueSet::parse("color: rgb(0, 128, 0);");
        let l2_earlier = CssPropertyValueSet::parse("color: rgb(255, 0, 0);");
        let l2 = CssPropertyValueSet::parse("color: revert-layer; width: revert-layer;");
        let l3 =
            CssPropertyValueSet::parse("color: blue; color: revert-layer; display: revert-layer;");
        let res = cascade_sorted(
            vec![
                make(
                    Origin::UserAgent,
                    0,
                    false,
                    CascadePriority::UNLAYERED_LAYER,
                    0,
                    &ua,
                    false,
                ),
                hint(&hints),
                make(Origin::Author, 0, false, 1, 1, &l1, false),
                make(Origin::Author, 0, false, 2, 2, &l2_earlier, false),
                make(Origin::Author, 0, false, 2, 3, &l2, false),
                make(Origin::Author, 0, false, 3, 4, &l3, false),
            ],
            &parent,
        );
        assert_eq!(res.style.color, gfx::Color::rgb(0, 128, 0));
        assert_eq!(res.style.box_data.width, computed_style::Size::Px(44.0));
        assert_eq!(res.style.display, Display::Block);

        // Shadow `:host` (`tree_order = 1`, `tree = !1`) must still outrank `PRESENTATIONAL_HINT`.
        let host_width = CssPropertyValueSet::parse("width: 100px;");
        let res_host_hint = cascade_sorted(
            vec![
                hint(&hints),
                make(
                    Origin::Author,
                    1,
                    false,
                    CascadePriority::UNLAYERED_LAYER,
                    1,
                    &host_width,
                    false,
                ),
            ],
            &parent,
        );
        assert_eq!(
            res_host_hint.style.box_data.width,
            computed_style::Size::Px(100.0)
        );

        // 3. CSS Cascade 5 § 7.3.5 (`revert-layer-005`): `!important` `revert-layer` in L2 skips
        //    L2 `!important`, L3 `!important`, L3 normal, and L2 normal, landing on L1 normal!
        let l1_n = CssPropertyValueSet::parse("background-color: rgb(0, 128, 0);");
        let l2_imp = CssPropertyValueSet::parse(
            "background-color: red; background-color: red !important; background-color: revert-layer !important;",
        );
        let l3_imp =
            CssPropertyValueSet::parse("background-color: red; background-color: red !important;");
        let res = cascade_sorted(
            vec![
                make(Origin::Author, 0, false, 1, 1, &l1_n, false),
                make(Origin::Author, 0, false, 2, 2, &l2_imp, false),
                make(Origin::Author, 0, false, 2, 2, &l2_imp, true),
                make(Origin::Author, 0, false, 3, 3, &l3_imp, false),
                make(Origin::Author, 0, false, 3, 3, &l3_imp, true),
            ],
            &parent,
        );
        assert_eq!(
            res.style.background_color,
            StyleColor::Rgba(gfx::Color::rgb(0, 128, 0))
        );

        // 4. Inline `style` `revert-layer` (normal & !important) + monotonic combination with animation!
        let sheet_imp = CssPropertyValueSet::parse("color: rgb(0, 128, 0) !important;");
        let inline_imp =
            CssPropertyValueSet::parse("color: red !important; color: revert-layer !important;");
        let res = cascade_sorted(
            vec![
                make(
                    Origin::Author,
                    0,
                    false,
                    CascadePriority::UNLAYERED_LAYER,
                    1,
                    &sheet_imp,
                    true,
                ),
                make(
                    Origin::Author,
                    0,
                    true,
                    CascadePriority::UNLAYERED_LAYER,
                    2,
                    &inline_imp,
                    true,
                ),
            ],
            &parent,
        );
        assert_eq!(res.style.color, gfx::Color::rgb(0, 128, 0));

        // Inline `!important` `revert-layer` on a physical property must skip a normal
        // flow-relative counterpart in the same `style` attribute, BOTH directly and when
        // combined with a subsequent animation `revert-layer` (`skip_inline_style` monotonic!).
        let sheet_margin = CssPropertyValueSet::parse("margin-left: 10px;");
        let inline_logical_physical = CssPropertyValueSet::parse(
            "margin-inline-start: 99px; margin-left: revert-layer !important;",
        );
        let res_direct = cascade_sorted(
            vec![
                make(
                    Origin::Author,
                    0,
                    false,
                    CascadePriority::UNLAYERED_LAYER,
                    1,
                    &sheet_margin,
                    false,
                ),
                make(
                    Origin::Author,
                    0,
                    true,
                    CascadePriority::UNLAYERED_LAYER,
                    2,
                    &inline_logical_physical,
                    false,
                ),
                make(
                    Origin::Author,
                    0,
                    true,
                    CascadePriority::UNLAYERED_LAYER,
                    2,
                    &inline_logical_physical,
                    true,
                ),
            ],
            &parent,
        );
        assert_eq!(
            res_direct.style.surround.margin.left,
            computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(10.0))
        );
        let anim_rl = CssPropertyValueSet::parse("margin-left: revert-layer;");
        let res_anim = cascade_sorted(
            vec![
                make(
                    Origin::Author,
                    0,
                    false,
                    CascadePriority::UNLAYERED_LAYER,
                    1,
                    &sheet_margin,
                    false,
                ),
                make(
                    Origin::Author,
                    0,
                    true,
                    CascadePriority::UNLAYERED_LAYER,
                    2,
                    &inline_logical_physical,
                    false,
                ),
                make(
                    Origin::Author,
                    0,
                    true,
                    CascadePriority::UNLAYERED_LAYER,
                    2,
                    &inline_logical_physical,
                    true,
                ),
                anim(&anim_rl),
            ],
            &parent,
        );
        assert_eq!(
            res_anim.style.surround.margin.left,
            computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(10.0))
        );

        // 5. Shadow DOM tree scope rollback (`tree_order = 0` outer -> `tree_order = 1` inner `:host`).
        let shadow_host = CssPropertyValueSet::parse("color: rgb(0, 128, 0);");
        let outer_rl = CssPropertyValueSet::parse("color: red; color: revert-layer;");
        let res = cascade_sorted(
            vec![
                make(
                    Origin::Author,
                    1,
                    false,
                    CascadePriority::UNLAYERED_LAYER,
                    0,
                    &shadow_host,
                    false,
                ),
                make(
                    Origin::Author,
                    0,
                    false,
                    CascadePriority::UNLAYERED_LAYER,
                    1,
                    &outer_rl,
                    false,
                ),
            ],
            &parent,
        );
        assert_eq!(res.style.color, gfx::Color::rgb(0, 128, 0));
    }

    #[test]
    fn revert_custom_properties_font_size_var_cycles_and_all_shorthand() {
        fn make(
            origin: Origin,
            layer_order: u16,
            order: usize,
            set: &CssPropertyValueSet,
        ) -> Block<'_> {
            (
                CascadePriority {
                    level: CascadePriority::level(origin, false),
                    tree: CascadePriority::tree(0, false),
                    style_attribute: false,
                    layer: CascadePriority::layer(layer_order, false),
                    specificity: 0,
                    proximity: 0,
                    order,
                },
                set,
                false,
                BlockSource::Own,
            )
        }
        let mut parent = ComputedStyle::initial();
        parent.font_mut().size = 16.0;
        parent.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(7, 8, 9));
        parent
            .variables
            .set(Arc::from("--inherited"), Some(Arc::from("from-parent")));

        // 1. Custom property rollback via `var(--unknown, revert-layer)` + `font-size: var(--fs)` rollback
        //    feeding `width: 2em`, plus > 8 finalized custom properties.
        let ua = CssPropertyValueSet::parse("font-size: 12px;");
        let l1 = CssPropertyValueSet::parse(
            "--x: PASS; --fs: 20px; font-size: 25px; --cycle-b: PASS; --cycle-self: PASS; --indep: PASS;",
        );
        let l2 = CssPropertyValueSet::parse(concat!(
            "--x: var(--unknown, revert-layer); ",
            "--only-revert: revert; ",
            "--inherited: revert; ",
            "--fs: var(--unknown, revert-layer); ",
            "font-size: var(--unknown, revert-layer); ",
            "width: 2em; ",
            // Cross-property cycle after rollback: --cy1 -> revert-layer -> var(--cy2) -> var(--cy1)
            "--cy1: var(--unknown, revert-layer); --cy2: var(--cy1); ",
            // Self-cycle with revert-layer fallback must stay invalid (NOT roll back to L1)
            "--cycle-self: var(--cycle-self, revert-layer); ",
            // Independent cycle in fallback DOES allow `--indep` to fall back to `revert-layer` -> L1!
            "--indep: var(--dead-a, revert-layer); --dead-a: var(--dead-b); --dead-b: var(--dead-a); ",
            // > 8 finalized custom properties to exercise FxHashSet promotion
            "--p1: 1; --p2: 2; --p3: 3; --p4: 4; --p5: 5; --p6: 6; --p7: 7; --p8: 8; --p9: 9;",
        ));
        let l1_cy = CssPropertyValueSet::parse("--cy1: var(--cy2);");
        // Earlier block in Layer 2 must be skipped by Layer 2's `revert-layer` for both
        // custom properties (`--x`) and `font-size`.
        let l2_earlier = CssPropertyValueSet::parse("--x: FAIL; font-size: 99px;");
        let blocks = [
            make(Origin::UserAgent, CascadePriority::UNLAYERED_LAYER, 0, &ua),
            make(Origin::Author, 1, 1, &l1),
            make(Origin::Author, 1, 2, &l1_cy),
            make(Origin::Author, 2, 3, &l2_earlier),
            make(Origin::Author, 2, 4, &l2),
        ];
        let res = cascade_declarations(
            &blocks,
            &parent,
            false,
            &test_env(),
            |_| true,
            None,
            CascadeFonts::default(),
        );
        assert_eq!(res.style.variables.get("--x").map(|s| &**s), Some("PASS"));
        assert!(!res.style.variables.contains("--only-revert"));
        assert_eq!(
            res.style.variables.get("--inherited").map(|s| &**s),
            Some("from-parent")
        );
        assert_eq!(res.style.variables.get("--fs").map(|s| &**s), Some("20px"));
        assert_eq!(res.style.font.size, 25.0);
        assert_eq!(res.style.box_data.width, computed_style::Size::Px(50.0));
        assert_eq!(res.style.variables.get("--cy1"), None);
        assert_eq!(res.style.variables.get("--cy2"), None);
        assert_eq!(res.style.variables.get("--cycle-self"), None);
        assert_eq!(
            res.style.variables.get("--indep").map(|s| &**s),
            Some("PASS")
        );
        assert_eq!(res.style.variables.get("--p9").map(|s| &**s), Some("9"));

        // 2. `all: revert-layer` + `all: var(--k)` (exercises RevertCutoffs table promotion > 8 entries).
        let l1_all = CssPropertyValueSet::parse(
            "display: block; width: 100px; height: 50px; padding-top: 4px; direction: rtl; unicode-bidi: embed; --keep: yes;",
        );
        let l2_all = CssPropertyValueSet::parse(
            "display: flex; width: 200px; all: var(--unknown, revert-layer);",
        );
        let blocks_all = [
            make(Origin::Author, 1, 0, &l1_all),
            make(Origin::Author, 2, 1, &l2_all),
        ];
        let res_all = cascade_declarations(
            &blocks_all,
            &parent,
            false,
            &test_env(),
            |_| true,
            None,
            CascadeFonts::default(),
        );
        assert_eq!(res_all.style.display, Display::Block);
        assert_eq!(
            res_all.style.box_data.width,
            computed_style::Size::Px(100.0)
        );
        assert_eq!(
            res_all.style.rare_inherited.direction,
            computed_style::Direction::Rtl
        );
        assert_eq!(
            res_all.style.unicode_bidi,
            computed_style::UnicodeBidi::Embed
        );
        assert_eq!(
            res_all.style.variables.get("--keep").map(|s| &**s),
            Some("yes")
        );

        // 3. `all: var(--bad)` where `--bad: 10px` is IACVT -> `unset` (NOT rolling back to L1!).
        let l2_iacvt = CssPropertyValueSet::parse("--bad: 10px; all: var(--bad);");
        let blocks_iacvt = [
            make(Origin::Author, 1, 0, &l1_all),
            make(Origin::Author, 2, 1, &l2_iacvt),
        ];
        let res_iacvt = cascade_declarations(
            &blocks_iacvt,
            &parent,
            false,
            &test_env(),
            |_| true,
            None,
            CascadeFonts::default(),
        );
        assert_eq!(res_iacvt.style.display, Display::Inline);
        assert_eq!(res_iacvt.style.box_data.width, computed_style::Size::Auto);
        assert_eq!(res_iacvt.style.color, gfx::Color::rgb(7, 8, 9));
        // `direction` is untouched by `all: var(--bad)`.
        assert_eq!(
            res_iacvt.style.rare_inherited.direction,
            computed_style::Direction::Rtl
        );
    }

    #[test]
    fn highlight_revert_and_mpc_layer_tree_and_partial_hit_rollback() {
        let parse_rule = |css: &str| {
            let mut log = css::stylesheet::ParseLog::default();
            let sheet = css::stylesheet::Stylesheet::parse(css, Origin::Author, &mut log);
            match &sheet.rules[0] {
                css::CssRule::Style(rule) => rule.clone(),
                _ => panic!("expected style rule"),
            }
        };
        fn rule_block(
            rule: &Arc<StyleRule>,
            tree_order: u32,
            layer_order: u16,
            order: usize,
        ) -> Block<'_> {
            (
                CascadePriority {
                    level: CascadePriority::level(Origin::Author, false),
                    tree: CascadePriority::tree(tree_order, false),
                    style_attribute: false,
                    layer: CascadePriority::layer(layer_order, false),
                    specificity: 10,
                    proximity: 0,
                    order,
                },
                &rule.block,
                false,
                BlockSource::Rule(&rule.block),
            )
        }

        // 1. `cascade_highlight`: `::selection { background-color: red; background-color: revert; }`
        //    must keep `author_colors == false`; `revert-layer` rolls back to L1; `var(--c)` -> `currentcolor`.
        let elem = ComputedStyle::initial();
        let hl_revert =
            parse_rule("::selection { background-color: red; background-color: revert; }");
        let (hl, _) = cascade_highlight(
            &[rule_block(
                &hl_revert,
                0,
                CascadePriority::UNLAYERED_LAYER,
                0,
            )],
            &elem,
            None,
            &test_env(),
            CascadeFonts::default(),
        );
        assert!(!hl.author_colors);

        let hl_var_revert = parse_rule(
            "::selection { background-color: var(--unknown, revert); color: var(--c); --c: currentcolor; }",
        );
        let (hl2, _) = cascade_highlight(
            &[rule_block(
                &hl_var_revert,
                0,
                CascadePriority::UNLAYERED_LAYER,
                0,
            )],
            &elem,
            None,
            &test_env(),
            CascadeFonts::default(),
        );
        assert_eq!(hl2.color, StyleColor::CurrentColor);
        assert!(hl2.author_colors);

        let hl_l1 = parse_rule("::selection { background-color: rgb(0, 128, 0); }");
        let hl_l2 = parse_rule("::selection { background-color: revert-layer; }");
        let (hl3, _) = cascade_highlight(
            &[rule_block(&hl_l1, 0, 1, 0), rule_block(&hl_l2, 0, 2, 1)],
            &elem,
            None,
            &test_env(),
            CascadeFonts::default(),
        );
        assert!(hl3.author_colors);
        assert_eq!(
            hl3.background_color,
            StyleColor::Rgba(gfx::Color::rgb(0, 128, 0))
        );

        // 2. MPC must distinguish identical `Arc<StyleRule>` slices whose `(layer, tree)` differs!
        let r1 = parse_rule("div { color: rgb(0, 128, 0); width: 20px; }");
        let r2 = parse_rule("div { color: revert-layer; }");
        let same_layer = [rule_block(&r1, 0, 1, 0), rule_block(&r2, 0, 1, 1)];
        let diff_layer = [rule_block(&r1, 0, 1, 0), rule_block(&r2, 0, 2, 1)];
        let diff_tree = [rule_block(&r1, 1, 1, 0), rule_block(&r2, 0, 1, 1)];

        let mut p_a = ComputedStyle::initial();
        p_a.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(11, 22, 33));
        let p_a = Arc::new(p_a);
        let mut p_b = ComputedStyle::initial();
        p_b.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(44, 55, 66));
        let p_b = Arc::new(p_b);

        let env = test_env();
        let mut cache = MatchedPropertiesCache::default();
        cache.sync_environment(&env);

        fn all_apply(_: LonghandId) -> bool {
            true
        }

        let s_same = cascade_blocks(
            &same_layer,
            &p_a,
            &p_a,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_a),
            Some(&mut cache),
            CascadeFonts::default(),
        );
        // Same layer: `r2`'s `revert-layer` skips `r1`, inherits `p_a.color`.
        assert_eq!(s_same.color, gfx::Color::rgb(11, 22, 33));

        // Different layer: `r2`'s `revert-layer` rolls back to `r1` (`green`) — MUST NOT hit `s_same`!
        let s_diff_layer = cascade_blocks(
            &diff_layer,
            &p_a,
            &p_a,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_a),
            Some(&mut cache),
            CascadeFonts::default(),
        );
        assert_eq!(s_diff_layer.color, gfx::Color::rgb(0, 128, 0));

        // Different tree scope: `r2` (outer tree 0) rolls back to `r1` (inner tree 1) -> `green`!
        let s_diff_tree = cascade_blocks(
            &diff_tree,
            &p_a,
            &p_a,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_a),
            Some(&mut cache),
            CascadeFonts::default(),
        );
        assert_eq!(s_diff_tree.color, gfx::Color::rgb(0, 128, 0));

        // Partial hit (`cascade_inherited_only`) under a different parent `p_b` MUST still
        // execute `revert-layer` identically to full cascade!
        let partial_before = cache.partial_hits;
        let s_same_pb = cascade_blocks(
            &same_layer,
            &p_b,
            &p_b,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_b),
            Some(&mut cache),
            CascadeFonts::default(),
        );
        assert_eq!(cache.partial_hits, partial_before + 1);
        assert_eq!(s_same_pb.color, gfx::Color::rgb(44, 55, 66));

        let s_diff_pb = cascade_blocks(
            &diff_layer,
            &p_b,
            &p_b,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_b),
            Some(&mut cache),
            CascadeFonts::default(),
        );
        assert_eq!(cache.partial_hits, partial_before + 2);
        assert_eq!(s_diff_pb.color, gfx::Color::rgb(0, 128, 0));

        // Direct collision check on `CachedBlock::matches` (same hash, different layer/tree).
        let k_same = CacheKey {
            blocks: &same_layer,
            parent: &p_a,
            shared_parent: Some(&p_a),
            position: test_position(),
            applies: all_apply,
        };
        let k_diff_layer = CacheKey {
            blocks: &diff_layer,
            ..k_same
        };
        let k_diff_tree = CacheKey {
            blocks: &diff_tree,
            ..k_same
        };
        let h_same = MatchedPropertiesCache::hash(&k_same);
        assert_ne!(h_same, MatchedPropertiesCache::hash(&k_diff_layer));
        assert_ne!(h_same, MatchedPropertiesCache::hash(&k_diff_tree));
        assert!(cache.find_hashed(&k_diff_layer, h_same).is_none());
        assert!(cache.find_hashed(&k_diff_tree, h_same).is_none());
    }

    #[test]
    fn top_layer_backdrop_and_inert_adjustments_and_partial_cache_hits() {
        let mut cache = MatchedPropertiesCache::default();
        let env = test_env();
        cache.sync_environment(&env);
        let all_apply: fn(LonghandId) -> bool = |_| true;
        let p_inert = Arc::new({
            let mut s = ComputedStyle::initial();
            s.is_inert = true;
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(1, 2, 3));
            s
        });
        let p_inert2 = Arc::new({
            let mut s = ComputedStyle::initial();
            s.is_inert = true;
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(4, 5, 6));
            s
        });
        let p_flex = Arc::new({
            let mut s = ComputedStyle::initial();
            s.display = Display::Flex;
            s
        });

        let parse_block = |decls: &str| Arc::new(CssPropertyValueSet::parse(decls));
        fn rule_block(block: &Arc<CssPropertyValueSet>, order: usize) -> Block<'_> {
            (
                CascadePriority {
                    level: CascadePriority::LEVEL_AUTHOR_NORMAL,
                    tree: CascadePriority::tree(0, false),
                    style_attribute: false,
                    layer: CascadePriority::UNLAYERED_LAYER,
                    specificity: 1,
                    proximity: 0,
                    order,
                },
                block.as_ref(),
                false,
                BlockSource::Rule(block),
            )
        }

        // Top-layer coercion: static/relative/sticky -> absolute, float -> none,
        // inline & contents -> block; fixed preserved.
        let r_inline = parse_block("display: inline; float: left; position: relative;");
        let b_inline = [rule_block(&r_inline, 1)];
        let tl_pos = Position {
            in_top_layer: true,
            ..test_position()
        };
        let s_tl = cascade_blocks(
            &b_inline,
            &p_inert,
            &p_inert,
            tl_pos,
            &env,
            all_apply,
            None,
            Some(&p_inert),
            Some(&mut cache),
            CascadeFonts::default(),
        );
        assert_eq!(s_tl.position, computed_style::Position::Absolute);
        assert_eq!(s_tl.float, Float::None);
        assert_eq!(s_tl.display, Display::Block);

        let r_contents = parse_block("display: contents; position: fixed;");
        let b_contents = [rule_block(&r_contents, 2)];
        let s_contents = cascade_blocks(
            &b_contents,
            &p_inert,
            &p_inert,
            tl_pos,
            &env,
            all_apply,
            None,
            Some(&p_inert),
            Some(&mut cache),
            CascadeFonts::default(),
        );
        assert_eq!(s_contents.position, computed_style::Position::Fixed);
        assert_eq!(s_contents.display, Display::Block);

        // `Position::inert = Some(false)` escapes an inert parent on both full
        // cascade and partial cache hit.
        let r_box = parse_block("padding: 4px;");
        let b_box = [rule_block(&r_box, 3)];
        let escape_pos = Position {
            inert: Some(false),
            ..test_position()
        };
        let s1 = cascade_blocks(
            &b_box,
            &p_inert,
            &p_inert,
            escape_pos,
            &env,
            all_apply,
            None,
            Some(&p_inert),
            Some(&mut cache),
            CascadeFonts::default(),
        );
        assert!(!s1.is_inert);
        let partial_before = cache.partial_hits;
        let s2 = cascade_blocks(
            &b_box,
            &p_inert2,
            &p_inert2,
            escape_pos,
            &env,
            all_apply,
            None,
            Some(&p_inert2),
            Some(&mut cache),
            CascadeFonts::default(),
        );
        assert_eq!(cache.partial_hits, partial_before + 1);
        assert!(!s2.is_inert);

        // `::backdrop` keeps `content: normal` (unlike `::before`) and is not
        // blockified by a flex originating element in `pseudo_style_without_rules`.
        let backdrop_no_rules = pseudo_style_without_rules(&p_flex, PseudoId::Backdrop);
        assert_eq!(backdrop_no_rules.rare.content, Content::Normal);
        assert_eq!(backdrop_no_rules.display, Display::Inline);
    }

    #[test]
    fn high_priority_font_metrics_root_rules_mpc_guards_and_worker_bailout() {
        use computed_style::FontFamily;
        use css::{FontMetricsCell, FontMetricsProvider, FontRelativeMetrics};

        struct MockFonts;
        impl FontMetricsProvider for MockFonts {
            fn font_metrics(
                &mut self,
                font: &computed_style::FontDescription,
            ) -> FontRelativeMetrics {
                let is_ahem = font.family.first().is_some_and(
                    |f| matches!(f, FontFamily::Named(n) if n.eq_ignore_ascii_case("ahem")),
                );
                if is_ahem {
                    FontRelativeMetrics {
                        x_height: 0.8 * font.size,
                        cap_height: 0.8 * font.size,
                        zero_advance: font.size,
                        ideograph_advance: font.size,
                        normal_line_height: font.size,
                    }
                } else {
                    FontRelativeMetrics {
                        x_height: 0.45 * font.size,
                        cap_height: 0.7 * font.size,
                        zero_advance: 0.6 * font.size,
                        ideograph_advance: font.size,
                        normal_line_height: 1.25 * font.size,
                    }
                }
            }
        }

        let parse_rule = |css: &str| {
            let sheet = css::stylesheet::Stylesheet::parse(
                css,
                Origin::Author,
                &mut css::stylesheet::ParseLog::default(),
            );
            match &sheet.rules[0] {
                css::CssRule::Style(rule) => rule.clone(),
                _ => panic!("expected style rule"),
            }
        };
        fn rule_block(rule: &Arc<StyleRule>, layer: u16, order: usize) -> Block<'_> {
            (
                CascadePriority {
                    level: CascadePriority::LEVEL_AUTHOR_NORMAL,
                    tree: CascadePriority::tree(0, false),
                    style_attribute: false,
                    layer: CascadePriority::layer(layer, false),
                    specificity: 10,
                    proximity: 0,
                    order,
                },
                &rule.block,
                false,
                BlockSource::Rule(&rule.block),
            )
        }
        fn all_apply(_: LonghandId) -> bool {
            true
        }

        let mut provider = MockFonts;
        let cell = FontMetricsCell::new(&mut provider);
        let initial = ComputedStyle::initial();
        let initial_metrics = cell.as_lookup().lookup_font_metrics(&initial.font);
        let initial_root =
            RootFontMetrics::from_font(initial.font.size, initial.line_height, initial_metrics);
        let env = Environment {
            root_font: initial_root,
            ..test_env()
        };

        // 1. High-priority order: `width: 10ch; height: 2lh;` written BEFORE
        //    `font-family: Ahem; font-size: 20px; line-height: 2em;` must use the
        //    element's final Ahem 20px metrics and 40px line-height.
        let r_order = parse_rule(
            "div { width: 10ch; height: 2lh; margin-left: 5ex; font-family: Ahem; font-size: 20px; line-height: 2em; }",
        );
        let b_order = [rule_block(&r_order, CascadePriority::UNLAYERED_LAYER, 1)];
        let res = cascade_declarations(
            &b_order,
            &initial,
            false,
            &env,
            all_apply,
            None,
            CascadeFonts::with_provider(cell.as_lookup()),
        );
        assert_eq!(res.style.box_data.width, computed_style::Size::Px(200.0));
        assert_eq!(res.style.box_data.height, computed_style::Size::Px(80.0));
        assert_eq!(
            res.style.surround.margin.left,
            computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(80.0))
        );
        assert!(res.style.has_font_metric_units());
        assert!(!res.style.has_root_font_metric_units());

        // 2. `revert-layer` on `font-family` and `line-height` rolls back to L1
        //    before `width: 10ch; height: 2lh;` resolves!
        let r_l1 = parse_rule("div { font-family: Ahem; font-size: 20px; line-height: 30px; }");
        let r_l2 = parse_rule(
            "div { width: 10ch; height: 2lh; font-family: Other; font-family: revert-layer; line-height: 99px; line-height: revert-layer; }",
        );
        let b_revert = [rule_block(&r_l1, 1, 1), rule_block(&r_l2, 2, 2)];
        let res_rev = cascade_declarations(
            &b_revert,
            &initial,
            false,
            &env,
            all_apply,
            None,
            CascadeFonts::with_provider(cell.as_lookup()),
        );
        assert_eq!(
            res_rev.style.box_data.width,
            computed_style::Size::Px(200.0)
        );
        assert_eq!(
            res_rev.style.box_data.height,
            computed_style::Size::Px(60.0)
        );

        // 3. `:root` rules (CSS Values 4 § 6.1.1):
        //    - `font-size: 50px` sets own font size
        //    - `line-height: 1rlh` resolves against initial lh (1.25 * 16 = 20px)
        //    - `padding-left: 2rlh` resolves against `:root`'s OWN line-height (40px)!
        let r_root_rlh = parse_rule(
            ":root { font-family: Ahem; font-size: 50px; line-height: 1rlh; padding-left: 2rlh; width: 2rch; }",
        );
        let b_root_rlh = [rule_block(&r_root_rlh, CascadePriority::UNLAYERED_LAYER, 1)];
        let root_res = cascade_declarations(
            &b_root_rlh,
            &initial,
            true,
            &env,
            all_apply,
            None,
            CascadeFonts::with_provider(cell.as_lookup()),
        );
        assert_eq!(root_res.style.font.size, 50.0);
        assert_eq!(
            root_res.style.line_height,
            computed_style::LineHeight::Px(20.0)
        );
        assert_eq!(
            root_res.style.surround.padding.left,
            LengthPercentage::Px(40.0)
        );
        assert_eq!(
            root_res.style.box_data.width,
            computed_style::Size::Px(100.0)
        );
        assert!(root_res.style.has_root_font_metric_units());

        // `:root { font-size: 50px; line-height: 2rem; padding-left: 2rlh; }`
        // -> `line-height` uses own 50px (`100px`), `padding-left` uses own 100px (`200px`).
        let r_root_rem =
            parse_rule(":root { font-size: 50px; line-height: 2rem; padding-left: 2rlh; }");
        let b_root_rem = [rule_block(&r_root_rem, CascadePriority::UNLAYERED_LAYER, 1)];
        let root_rem = cascade_declarations(
            &b_root_rem,
            &initial,
            true,
            &env,
            all_apply,
            None,
            CascadeFonts::with_provider(cell.as_lookup()),
        );
        assert_eq!(
            root_rem.style.line_height,
            computed_style::LineHeight::Px(100.0)
        );
        assert_eq!(
            root_rem.style.surround.padding.left,
            LengthPercentage::Px(200.0)
        );

        // 4. MPC partial-hit guards for `ch` (`font-family`) and `lh` (`line-height`
        //    and unitless `line-height` + `font-size`), plus `font_generation` env clear.
        let mut cache = MatchedPropertiesCache::default();
        cache.sync_environment(&env);
        let p_ahem_red = Arc::new({
            let mut s = ComputedStyle::initial();
            s.font_mut().family = Arc::new([FontFamily::Named("Ahem".into())]);
            s.font_mut().size = 20.0;
            s.line_height = computed_style::LineHeight::Number(2.0);
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(255, 0, 0));
            s
        });
        let p_ahem_blue = Arc::new({
            let mut s = (*p_ahem_red).clone();
            s.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(0, 0, 255));
            s
        });
        let p_other_red = Arc::new({
            let mut s = (*p_ahem_red).clone();
            s.font_mut().family = Arc::new([FontFamily::Named("Other".into())]);
            s
        });
        let p_ahem_fs30 = Arc::new({
            let mut s = (*p_ahem_red).clone();
            s.font_mut().size = 30.0;
            s
        });

        let r_ch = parse_rule(".c { width: 10ch; }");
        let b_ch = [rule_block(&r_ch, CascadePriority::UNLAYERED_LAYER, 1)];
        let sc1 = cascade_blocks(
            &b_ch,
            &p_ahem_red,
            &p_ahem_red,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_ahem_red),
            Some(&mut cache),
            CascadeFonts::with_provider(cell.as_lookup()),
        );
        assert_eq!(sc1.box_data.width, computed_style::Size::Px(200.0));
        // Same font, different color -> partial hit!
        let before = cache.partial_hits;
        let sc2 = cascade_blocks(
            &b_ch,
            &p_ahem_blue,
            &p_ahem_blue,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_ahem_blue),
            Some(&mut cache),
            CascadeFonts::with_provider(cell.as_lookup()),
        );
        assert_eq!(cache.partial_hits, before + 1);
        assert!(sc2.has_font_metric_units());
        assert!(Arc::ptr_eq(&sc1.box_data, &sc2.box_data));
        // Different font family -> MUST miss partial hit and compute Other's `ch` (0.6 * 20 * 10 = 120px)!
        let before = cache.partial_hits;
        let sc3 = cascade_blocks(
            &b_ch,
            &p_other_red,
            &p_other_red,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_other_red),
            Some(&mut cache),
            CascadeFonts::with_provider(cell.as_lookup()),
        );
        assert_eq!(cache.partial_hits, before);
        assert_eq!(sc3.box_data.width, computed_style::Size::Px(120.0));

        // `lh` with unitless `line-height: 2`: same line-height + different color partial-hits;
        // same unitless `line-height: 2` + different `font-size` (30px vs 20px) MUST miss!
        let r_lh = parse_rule(".l { height: 2lh; }");
        let b_lh = [rule_block(&r_lh, CascadePriority::UNLAYERED_LAYER, 1)];
        let sl1 = cascade_blocks(
            &b_lh,
            &p_ahem_red,
            &p_ahem_red,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_ahem_red),
            Some(&mut cache),
            CascadeFonts::with_provider(cell.as_lookup()),
        );
        assert_eq!(sl1.box_data.height, computed_style::Size::Px(80.0));
        let before = cache.partial_hits;
        let _sl2 = cascade_blocks(
            &b_lh,
            &p_ahem_blue,
            &p_ahem_blue,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_ahem_blue),
            Some(&mut cache),
            CascadeFonts::with_provider(cell.as_lookup()),
        );
        assert_eq!(cache.partial_hits, before + 1);
        let before = cache.partial_hits;
        let sl3 = cascade_blocks(
            &b_lh,
            &p_ahem_fs30,
            &p_ahem_fs30,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_ahem_fs30),
            Some(&mut cache),
            CascadeFonts::with_provider(cell.as_lookup()),
        );
        assert_eq!(cache.partial_hits, before);
        assert_eq!(sl3.box_data.height, computed_style::Size::Px(120.0));

        // `font_generation` change clears MPC.
        let env_gen2 = Environment {
            font_generation: (1, 0),
            ..env
        };
        cache.sync_environment(&env_gen2);
        assert!(cache.is_empty());

        // 5. Parallel worker `cascade_blocks_l1_l2`: `var()` expanding to `10ch`
        //    returns `None` on miss without polluting L1, yet returns `Some` on
        //    an L2 full hit pre-populated on the main thread!
        let r_var_ch = parse_rule(".vc { --w: 10ch; width: var(--w); }");
        let b_var_ch = [rule_block(&r_var_ch, CascadePriority::UNLAYERED_LAYER, 1)];
        let mut l2 = MatchedPropertiesCache::default();
        let mut l1 = MatchedPropertiesCache::with_sets(16);
        l2.sync_environment(&env);
        l1.sync_environment(&env);
        assert!(
            cascade_blocks_l1_l2(
                &b_var_ch,
                &p_ahem_red,
                &p_ahem_red,
                test_position(),
                &env,
                all_apply,
                Some(&p_ahem_red),
                &mut l1,
                &l2,
                None,
            )
            .is_none()
        );
        assert!(l1.is_empty(), "bailed worker must not pollute L1");
        let s_main = cascade_blocks(
            &b_var_ch,
            &p_ahem_red,
            &p_ahem_red,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_ahem_red),
            Some(&mut l2),
            CascadeFonts::with_provider(cell.as_lookup()),
        );
        assert_eq!(s_main.box_data.width, computed_style::Size::Px(200.0));
        let s_worker = cascade_blocks_l1_l2(
            &b_var_ch,
            &p_ahem_red,
            &p_ahem_red,
            test_position(),
            &env,
            all_apply,
            Some(&p_ahem_red),
            &mut l1,
            &l2,
            None,
        )
        .expect("L2 full hit with main-thread metrics succeeds lock-free");
        assert!(Arc::ptr_eq(&s_worker, &s_main));
    }

    #[test]
    fn container_units_bypass_mpc_and_record_axes() {
        let parse_rule = |css: &str| {
            let sheet = css::stylesheet::Stylesheet::parse(
                css,
                Origin::Author,
                &mut css::stylesheet::ParseLog::default(),
            );
            match &sheet.rules[0] {
                css::CssRule::Style(rule) => rule.clone(),
                _ => panic!("expected style rule"),
            }
        };
        fn rule_block(rule: &Arc<StyleRule>, layer: u16, order: usize) -> Block<'_> {
            (
                CascadePriority {
                    level: CascadePriority::LEVEL_AUTHOR_NORMAL,
                    tree: CascadePriority::tree(0, false),
                    style_attribute: false,
                    layer: CascadePriority::layer(layer, false),
                    specificity: 10,
                    proximity: 0,
                    order,
                },
                &rule.block,
                false,
                BlockSource::Rule(&rule.block),
            )
        }
        fn all_apply(_: LonghandId) -> bool {
            true
        }

        let parent = Arc::new(ComputedStyle::initial());
        let env = Environment {
            viewport: SizeF::new(800.0, 600.0),
            system_colors: gfx::SystemColors::DEFAULT,
            link_colors: css::values::TextLinkColors::DEFAULT,
            root_font: RootFontMetrics::fallback(16.0),
            font_generation: (0, 0),
            property_registry_generation: 0,
        };
        let mut cache = MatchedPropertiesCache::default();
        cache.sync_environment(&env);

        // Rule using `cqw` resolves against `container_sizes`, sets
        // `UnitFlags::CONTAINER_UNITS`, records axes, and stays out of MPC.
        let rule = parse_rule(".cq { width: 10cqw; height: 20cqh; }");
        let blocks = [rule_block(&rule, CascadePriority::UNLAYERED_LAYER, 0)];
        let axes = std::cell::Cell::new(ContainerUnitAxes::NONE);
        let s1 = cascade_blocks(
            &blocks,
            &parent,
            &parent,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&parent),
            Some(&mut cache),
            CascadeFonts {
                container_sizes: ContainerUnitSizes {
                    inline: Some(200.0),
                    block: Some(100.0),
                },
                container_units_used: Some(&axes),
                ..CascadeFonts::default()
            },
        );
        assert_eq!(s1.box_data.width, computed_style::Size::Px(20.0));
        assert_eq!(s1.box_data.height, computed_style::Size::Px(20.0));
        assert!(s1.unit_flags.has_container_units());
        assert_eq!(axes.get(), ContainerUnitAxes::BOTH);
        assert!(cache.is_empty(), "cq* styles must never enter MPC");

        // Same rule under different container sizes must resolve fresh (no stale MPC hit).
        let s2 = cascade_blocks(
            &blocks,
            &parent,
            &parent,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&parent),
            Some(&mut cache),
            CascadeFonts {
                container_sizes: ContainerUnitSizes {
                    inline: Some(500.0),
                    block: None,
                },
                ..CascadeFonts::default()
            },
        );
        assert_eq!(s2.box_data.width, computed_style::Size::Px(50.0));
        // `cqh` falls back to small viewport height (600px) when block is None.
        assert_eq!(s2.box_data.height, computed_style::Size::Px(120.0));
        assert!(s2.unit_flags.has_container_units());
        assert!(s2.unit_flags.has_viewport());
        assert!(cache.is_empty());

        // Inherited `var()` expanding to `10cqw` via partial-hit path must not backfill MPC.
        let r_inh = parse_rule(".inh { font-size: var(--fs); padding-left: 4px; }");
        let b_inh = [rule_block(&r_inh, CascadePriority::UNLAYERED_LAYER, 0)];
        let r_p_px = parse_rule(".p1 { --fs: 20px; }");
        let p_px = cascade_blocks(
            &[rule_block(&r_p_px, CascadePriority::UNLAYERED_LAYER, 0)],
            &parent,
            &parent,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&parent),
            None,
            CascadeFonts::default(),
        );
        let _seed = cascade_blocks(
            &b_inh,
            &p_px,
            &p_px,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_px),
            Some(&mut cache),
            CascadeFonts::default(),
        );
        assert!(!cache.is_empty());

        let r_p_cq = parse_rule(".p2 { --fs: 10cqw; }");
        let p_cq = cascade_blocks(
            &[rule_block(&r_p_cq, CascadePriority::UNLAYERED_LAYER, 0)],
            &parent,
            &parent,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&parent),
            None,
            CascadeFonts::default(),
        );
        let inh_axes = std::cell::Cell::new(ContainerUnitAxes::NONE);
        let s_inh_1 = cascade_blocks(
            &b_inh,
            &p_cq,
            &p_cq,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_cq),
            Some(&mut cache),
            CascadeFonts {
                container_sizes: ContainerUnitSizes {
                    inline: Some(300.0),
                    block: None,
                },
                container_units_used: Some(&inh_axes),
                ..CascadeFonts::default()
            },
        );
        assert_eq!(s_inh_1.font.size, 30.0);
        assert!(s_inh_1.unit_flags.has_container_units());
        assert_eq!(inh_axes.get(), ContainerUnitAxes::INLINE);

        // Next lookup with same `p_cq` but different container width must NOT full-hit `s_inh_1`!
        let s_inh_2 = cascade_blocks(
            &b_inh,
            &p_cq,
            &p_cq,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_cq),
            Some(&mut cache),
            CascadeFonts {
                container_sizes: ContainerUnitSizes {
                    inline: Some(450.0),
                    block: None,
                },
                ..CascadeFonts::default()
            },
        );
        assert_eq!(s_inh_2.font.size, 45.0);
    }

    #[test]
    fn registered_custom_properties_unit_cycles_inheritance_and_mpc_guards() {
        let parse_rule = |css: &str| {
            let sheet = css::stylesheet::Stylesheet::parse(
                css,
                Origin::Author,
                &mut css::stylesheet::ParseLog::default(),
            );
            match &sheet.rules[0] {
                css::CssRule::Style(rule) => rule.clone(),
                _ => panic!("expected style rule"),
            }
        };
        fn rule_block(rule: &Arc<StyleRule>, layer: u16, order: usize) -> Block<'_> {
            (
                CascadePriority {
                    level: CascadePriority::LEVEL_AUTHOR_NORMAL,
                    tree: CascadePriority::tree(0, false),
                    style_attribute: false,
                    layer: CascadePriority::layer(layer, false),
                    specificity: 10,
                    proximity: 0,
                    order,
                },
                &rule.block,
                false,
                BlockSource::Rule(&rule.block),
            )
        }
        fn all_apply(_: LonghandId) -> bool {
            true
        }
        let reg = |name: &str, syntax: &str, inherits: bool, initial: Option<&str>| {
            Arc::new(
                css::PropertyRegistration::new(name, syntax, inherits, initial, None)
                    .expect("valid registration"),
            )
        };

        let regs = [
            reg("--em", "<length>", false, Some("3px")),
            reg("--rem", "<length>", false, Some("4px")),
            reg("--lh", "<length>", false, Some("5px")),
            reg("--non-inh", "<length>", false, Some("10px")),
            reg("--inh-len", "<length>", true, Some("7px")),
            reg("--univ", "*", false, Some("circle")),
            reg("--univ-inh", "*", true, Some("square")),
            reg(
                "--ld-inh",
                "<color>",
                true,
                Some("light-dark(white, black)"),
            ),
            reg("--color", "<color>", false, Some("currentcolor")),
        ];
        let registry = css::PropertyRegistry::build(regs.iter(), std::iter::empty(), 1);
        let env = Environment {
            property_registry_generation: registry.generation(),
            ..test_env()
        };
        let fonts = CascadeFonts {
            property_registry: Some(&registry),
            ..CascadeFonts::default()
        };
        let mut parent = ComputedStyle::initial();
        parent.font_mut().size = 16.0;
        parent.line_height = computed_style::LineHeight::Px(20.0);
        let parent = Arc::new(parent);

        // 1. `font-size: var(--em, 42px)` with `--em: 2em` is a unit cycle:
        //    `font-size` stays unset (16px, NOT 42px fallback) and `--em` falls back to 3px.
        let r_em = parse_rule("#a { --em: 2em; font-size: var(--em, 42px); }");
        let b_em = [rule_block(&r_em, CascadePriority::UNLAYERED_LAYER, 0)];
        let s_em = cascade_declarations(&b_em, &parent, false, &env, all_apply, None, fonts);
        assert_eq!(s_em.style.font.size, 16.0);
        assert_eq!(
            css::computed_value_with_registry(
                &s_em.style,
                "--em",
                &registry,
                env.viewport,
                &env.system_colors,
            )
            .as_deref(),
            Some("3px")
        );

        // 2. Transitive cycle `font-size -> --y -> --em -> font-size`:
        //    `--em` settles to initial `3px` (no fallback on `--zx`), while
        //    unregistered `--y` becomes guaranteed-invalid (fallback `5px` on `--zy`).
        let r_trans = parse_rule(
            "#b { --em: 3em; --y: var(--em); font-size: var(--y); --zx: var(--em, 5px); --zy: var(--y, 5px); }",
        );
        let b_trans = [rule_block(&r_trans, CascadePriority::UNLAYERED_LAYER, 0)];
        let s_trans = cascade_declarations(&b_trans, &parent, false, &env, all_apply, None, fonts);
        assert_eq!(s_trans.style.font.size, 16.0);
        assert_eq!(
            s_trans.style.variables.get("--zx").map(|s| &**s),
            Some("3px")
        );
        assert_eq!(
            s_trans.style.variables.get("--zy").map(|s| &**s),
            Some("5px")
        );

        // 3. `rem` in `font-size`: cycle on `:root`, valid on non-root!
        let r_rem = parse_rule("#c { --rem: 2rem; font-size: var(--rem, 42px); }");
        let b_rem = [rule_block(&r_rem, CascadePriority::UNLAYERED_LAYER, 0)];
        let s_root_rem = cascade_declarations(&b_rem, &parent, true, &env, all_apply, None, fonts);
        assert_eq!(s_root_rem.style.font.size, 16.0);
        assert_eq!(
            css::computed_value_with_registry(
                &s_root_rem.style,
                "--rem",
                &registry,
                env.viewport,
                &env.system_colors,
            )
            .as_deref(),
            Some("4px")
        );
        let s_non_root_rem =
            cascade_declarations(&b_rem, &parent, false, &env, all_apply, None, fonts);
        assert_eq!(s_non_root_rem.style.font.size, 32.0);
        assert_eq!(
            s_non_root_rem
                .style
                .non_inherited_variables()
                .get("--rem")
                .map(|s| &**s),
            Some("32px")
        );

        // 4. `lh` cycle on `line-height` and `font-size`.
        let r_lh = parse_rule("#d { --lh: 2lh; line-height: var(--lh, 42px); }");
        let b_lh = [rule_block(&r_lh, CascadePriority::UNLAYERED_LAYER, 0)];
        let s_lh = cascade_declarations(&b_lh, &parent, false, &env, all_apply, None, fonts);
        assert_eq!(s_lh.style.line_height, computed_style::LineHeight::Px(20.0));
        assert_eq!(
            css::computed_value_with_registry(
                &s_lh.style,
                "--lh",
                &registry,
                env.viewport,
                &env.system_colors,
            )
            .as_deref(),
            Some("5px")
        );

        // 5. Universal `*` IACVT -> guaranteed-invalid (`""`, overriding `circle`/`square`),
        //    while non-universal `<length>` `unset` vs `inherit` respects `inherits: false`.
        let r_parent = parse_rule(
            "#p { --non-inh: 50px; --inh-len: 60px; --univ: hello; --univ-inh: world; }",
        );
        let s_p = Arc::new(
            cascade_declarations(
                &[rule_block(&r_parent, CascadePriority::UNLAYERED_LAYER, 0)],
                &parent,
                false,
                &env,
                all_apply,
                None,
                fonts,
            )
            .style,
        );
        assert_eq!(
            s_p.non_inherited_variables().get("--non-inh").map(|s| &**s),
            Some("50px")
        );
        let r_child_unset = parse_rule(
            "#u { --non-inh: unset; --univ: var(--missing); --univ-inh: var(--missing); }",
        );
        let s_child_unset = cascade_declarations(
            &[rule_block(
                &r_child_unset,
                CascadePriority::UNLAYERED_LAYER,
                0,
            )],
            &s_p,
            false,
            &env,
            all_apply,
            None,
            fonts,
        );
        assert_eq!(
            css::computed_value_with_registry(
                &s_child_unset.style,
                "--non-inh",
                &registry,
                env.viewport,
                &env.system_colors,
            )
            .as_deref(),
            Some("10px")
        );
        assert_eq!(
            css::computed_value_with_registry(
                &s_child_unset.style,
                "--univ",
                &registry,
                env.viewport,
                &env.system_colors,
            )
            .as_deref(),
            Some("")
        );
        assert_eq!(
            css::computed_value_with_registry(
                &s_child_unset.style,
                "--univ-inh",
                &registry,
                env.viewport,
                &env.system_colors,
            )
            .as_deref(),
            Some("")
        );

        // 6. Explicit `inherit` on `inherits: false` reads parent's non-inherited value
        //    and sets `explicit_inheritance = true` so MPC never falsely reuses across parents.
        let r_child_inh = parse_rule("#i { --non-inh: inherit; }");
        let b_child_inh = [rule_block(
            &r_child_inh,
            CascadePriority::UNLAYERED_LAYER,
            0,
        )];
        let mut cache = MatchedPropertiesCache::default();
        cache.sync_environment(&env);
        let s_inh_a = cascade_blocks(
            &b_child_inh,
            &s_p,
            &s_p,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&s_p),
            Some(&mut cache),
            fonts,
        );
        assert!(s_inh_a.explicit_inheritance);
        assert_eq!(
            s_inh_a
                .non_inherited_variables()
                .get("--non-inh")
                .map(|s| &**s),
            Some("50px")
        );
        // Same inherited fields on parent `s_p2`, different `--non-inh: 99px` -> must NOT hit!
        let r_parent2 = parse_rule(
            "#p2 { --non-inh: 99px; --inh-len: 60px; --univ: hello; --univ-inh: world; }",
        );
        let s_p2 = Arc::new(
            cascade_declarations(
                &[rule_block(&r_parent2, CascadePriority::UNLAYERED_LAYER, 0)],
                &parent,
                false,
                &env,
                all_apply,
                None,
                fonts,
            )
            .style,
        );
        let s_inh_b = cascade_blocks(
            &b_child_inh,
            &s_p2,
            &s_p2,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&s_p2),
            Some(&mut cache),
            fonts,
        );
        assert_eq!(
            s_inh_b
                .non_inherited_variables()
                .get("--non-inh")
                .map(|s| &**s),
            Some("99px")
        );

        // 7. `:root` materializes inherited `light-dark()` initial value so a dark child
        //    inherits `:root`'s light value (`rgb(255, 255, 255)`), not `rgb(0, 0, 0)`.
        let r_root_light = parse_rule(":root { color-scheme: light; }");
        let s_root_light = Arc::new(
            cascade_declarations(
                &[rule_block(
                    &r_root_light,
                    CascadePriority::UNLAYERED_LAYER,
                    0,
                )],
                &parent,
                true,
                &env,
                all_apply,
                None,
                fonts,
            )
            .style,
        );
        let r_dark_child = parse_rule("#dark { color-scheme: dark; }");
        let s_dark_child = cascade_declarations(
            &[rule_block(
                &r_dark_child,
                CascadePriority::UNLAYERED_LAYER,
                0,
            )],
            &s_root_light,
            false,
            &env,
            all_apply,
            None,
            fonts,
        );
        assert_eq!(
            css::computed_value_with_registry(
                &s_dark_child.style,
                "--ld-inh",
                &registry,
                env.viewport,
                &env.system_colors,
            )
            .as_deref(),
            Some("rgb(255, 255, 255)")
        );

        // 8. MPC guards:
        //    - Plain elements (no custom props, no `var()`) STILL partial-hit under non-empty registry.
        //    - Elements with custom props / `var()` full-hit under same parent and NEVER partial-hit
        //      under a different parent.
        //    - Bumping `property_registry_generation` clears MPC.
        let mut p_red = ComputedStyle::initial();
        p_red.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(255, 0, 0));
        let p_red = Arc::new(p_red);
        let mut p_blue = ComputedStyle::initial();
        p_blue.color = computed_style::ComputedColor::Rgba(gfx::Color::rgb(0, 0, 255));
        let p_blue = Arc::new(p_blue);

        let r_plain = parse_rule(".plain { margin-top: 12px; }");
        let b_plain = [rule_block(&r_plain, CascadePriority::UNLAYERED_LAYER, 0)];
        let sp1 = cascade_blocks(
            &b_plain,
            &p_red,
            &p_red,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_red),
            Some(&mut cache),
            fonts,
        );
        let before_partial = cache.partial_hits;
        let sp2 = cascade_blocks(
            &b_plain,
            &p_blue,
            &p_blue,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_blue),
            Some(&mut cache),
            fonts,
        );
        assert_eq!(cache.partial_hits, before_partial + 1);
        assert!(Arc::ptr_eq(&sp1.surround, &sp2.surround));

        // Non-inherited custom property element: full hits on same parent, misses partial hit on different parent.
        let r_custom = parse_rule(".c { --non-inh: 2em; width: var(--non-inh); }");
        let b_custom = [rule_block(&r_custom, CascadePriority::UNLAYERED_LAYER, 0)];
        let sc1 = cascade_blocks(
            &b_custom,
            &p_red,
            &p_red,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_red),
            Some(&mut cache),
            fonts,
        );
        let before_full = cache.hits;
        let sc1_again = cascade_blocks(
            &b_custom,
            &p_red,
            &p_red,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_red),
            Some(&mut cache),
            fonts,
        );
        assert_eq!(cache.hits, before_full + 1);
        assert!(Arc::ptr_eq(&sc1, &sc1_again));

        let before_partial = cache.partial_hits;
        let sc2 = cascade_blocks(
            &b_custom,
            &p_blue,
            &p_blue,
            test_position(),
            &env,
            all_apply,
            None,
            Some(&p_blue),
            Some(&mut cache),
            fonts,
        );
        assert_eq!(cache.partial_hits, before_partial);
        assert_eq!(
            sc2.non_inherited_variables().get("--non-inh").map(|s| &**s),
            Some("32px")
        );

        let env_gen2 = Environment {
            property_registry_generation: 2,
            ..env
        };
        cache.sync_environment(&env_gen2);
        assert!(cache.is_empty());

        // 9. `getComputedStyle` `<color>` `currentcolor` resolution and enumeration.
        let r_col = parse_rule("#col { color: rgb(0, 128, 0); }");
        let s_col = cascade_declarations(
            &[rule_block(&r_col, CascadePriority::UNLAYERED_LAYER, 0)],
            &parent,
            false,
            &env,
            all_apply,
            None,
            fonts,
        );
        assert_eq!(
            css::computed_value_with_registry(
                &s_col.style,
                "--color",
                &registry,
                env.viewport,
                &env.system_colors,
            )
            .as_deref(),
            Some("rgb(0, 128, 0)")
        );
        let enumerated = css::custom_property_names_with_registry(&s_col.style, &registry);
        assert!(enumerated.iter().any(|n| n == "--color"));
        assert!(enumerated.iter().any(|n| n == "--non-inh"));
    }

    #[test]
    fn cascade_priority_proximity_ordering_and_importance() {
        assert_eq!(std::mem::size_of::<CascadePriority>(), 24);
        assert_eq!(CascadePriority::UNSCOPED_PROXIMITY, 0);
        assert_eq!(CascadePriority::proximity(0), u16::MAX);
        assert_eq!(CascadePriority::proximity(1), u16::MAX - 1);
        assert_eq!(CascadePriority::proximity(u32::MAX), 1);
        assert!(CascadePriority::proximity(0) > CascadePriority::proximity(1));
        assert!(CascadePriority::proximity(1) > CascadePriority::proximity(10));
        assert!(CascadePriority::proximity(u32::MAX) > CascadePriority::UNSCOPED_PROXIMITY);

        let make = |important: bool, layer: u16, specificity: u32, proximity: u16, order: usize| {
            CascadePriority {
                level: CascadePriority::level(Origin::Author, important),
                tree: CascadePriority::tree(0, important),
                style_attribute: false,
                layer: CascadePriority::layer(layer, important),
                specificity,
                proximity,
                order,
            }
        };

        // Closer proximity beats source order for both normal and `!important` declarations.
        for important in [false, true] {
            let closer_earlier = make(
                important,
                CascadePriority::UNLAYERED_LAYER,
                10,
                CascadePriority::proximity(1),
                0,
            );
            let farther_later = make(
                important,
                CascadePriority::UNLAYERED_LAYER,
                10,
                CascadePriority::proximity(2),
                99,
            );
            let unscoped_later = make(
                important,
                CascadePriority::UNLAYERED_LAYER,
                10,
                CascadePriority::UNSCOPED_PROXIMITY,
                999,
            );
            assert!(closer_earlier > farther_later);
            assert!(farther_later > unscoped_later);

            // Higher specificity beats closer proximity.
            let higher_spec_farther = make(
                important,
                CascadePriority::UNLAYERED_LAYER,
                11,
                CascadePriority::UNSCOPED_PROXIMITY,
                0,
            );
            assert!(higher_spec_farther > closer_earlier);
        }

        // Cascade layer beats proximity (normal: higher layer wins; `!important`: earlier layer wins).
        let outer_layer_closer = make(false, 1, 10, CascadePriority::proximity(0), 99);
        let unlayered_unscoped = make(
            false,
            CascadePriority::UNLAYERED_LAYER,
            10,
            CascadePriority::UNSCOPED_PROXIMITY,
            0,
        );
        assert!(unlayered_unscoped > outer_layer_closer);
        let imp_layer1_unscoped = make(true, 1, 10, CascadePriority::UNSCOPED_PROXIMITY, 0);
        let imp_unlayered_closer = make(
            true,
            CascadePriority::UNLAYERED_LAYER,
            10,
            CascadePriority::proximity(0),
            99,
        );
        assert!(imp_layer1_unscoped > imp_unlayered_closer);

        // `push_block` preserves `proximity` uninverted on both normal and `!important` blocks.
        let set = CssPropertyValueSet::parse("color: red; background-color: green !important;");
        let mut pushed = Vec::new();
        push_block(
            |b| pushed.push(b),
            Origin::Author,
            0,
            false,
            CascadePriority::UNLAYERED_LAYER,
            10,
            CascadePriority::proximity(2),
            5,
            &set,
            BlockSource::Own,
        );
        assert_eq!(pushed.len(), 2);
        assert_eq!(pushed[0].0.proximity, CascadePriority::proximity(2));
        assert_eq!(pushed[1].0.proximity, CascadePriority::proximity(2));
    }
}
