//! The cascade of an element's declaration blocks into its computed
//! style (Blink's `StyleCascade` and `StyleAdjuster`), and the matched
//! properties cache: what doesn't read the DOM. The blocks come from the
//! rules matched, the presentation attributes and the `style` attribute,
//! which the style engine (`style`) collects from the DOM.

use std::sync::Arc;

use computed_style::{
    BoxOrient, ComputedStyle, Content, Display, Float, HighlightStyle, LengthPercentage,
    ListStylePosition, PseudoId, StyleColor,
};
use css::properties::{self, CssWideKeyword, Declaration, LonghandId, Value};
use css::stylesheet::Origin;
use css::values::{ComputeContext, SpecifiedColor};
use css::variables::{CustomDeclared, UnparsedValue, compute_custom_properties};
use css::{CssPropertyValueSet, StyleRule};
use gfx::SizeF;

use crate::theme;

/// What every element's cascade in a recalc shares: the frame's viewport
/// (viewport units), the platform's system colors and the document's link
/// colors.
#[derive(Clone, Copy, PartialEq)]
pub struct Environment {
    pub viewport: SizeF,
    pub system_colors: gfx::SystemColors,
    pub link_colors: css::values::TextLinkColors,
}

/// Where a block of declarations sits in the cascade: sorted by these
/// fields in order, later wins (css-cascade's cascade sorting order, without
/// layers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CascadePriority {
    /// UA normal < author normal < animations < author `!important` < UA
    /// `!important` (css-cascade 4's origins; transitions, the highest,
    /// are applied after the cascade).
    pub level: u8,
    /// Which tree's: for normal declarations the outer tree's win, for
    /// `!important` ones the inner tree's (css-scoping 3; Blink's
    /// `EncodeTreeOrder`). See [`CascadePriority::tree`].
    pub tree: u32,
    /// A `style` attribute beats any rule of the same level.
    pub style_attribute: bool,
    pub specificity: u32,
    /// Index of the rule in cascade order.
    pub order: usize,
}

impl CascadePriority {
    /// The `tree` of a declaration of the element's `tree_order`th tree
    /// (see `RuleSource`).
    pub fn tree(tree_order: u32, important: bool) -> u32 {
        // `u32::MAX - tree_order`, which is its bitwise not.
        if important { tree_order } else { !tree_order }
    }

    pub fn level(origin: Origin, important: bool) -> u8 {
        match (origin, important) {
            (Origin::UserAgent, false) => 0,
            (Origin::Author, false) => 1,
            (Origin::Author, true) => 3,
            (Origin::UserAgent, true) => 4,
        }
    }

    #[inline]
    pub fn is_author(self) -> bool {
        self.level == Self::level(Origin::Author, false)
            || self.level == Self::level(Origin::Author, true)
    }

    /// The animation origin's: a CSS animation's keyframe's declarations.
    pub const ANIMATION: Self = Self {
        level: 2,
        tree: 0,
        style_attribute: false,
        specificity: 0,
        order: 0,
    };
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
    root_font_size: f32,
    env: Environment,
) -> (HighlightStyle, Option<computed_style::StyleVariables>) {
    debug_assert!(
        blocks.is_sorted_by_key(|(priority, ..)| *priority),
        "cascade_highlight expects blocks sorted by CascadePriority"
    );
    let inherited = parent.cloned().unwrap_or_else(HighlightStyle::initial);
    // What `inherit` takes: the element's style with the parent's
    // highlight's values.
    let mut from = element.clone();
    inherited.apply_to(&mut from);
    let cascaded = cascade_declarations(
        blocks,
        &from,
        root_font_size,
        env,
        LonghandId::applies_to_highlight,
        None,
    )
    .style;
    // Each property's winning declaration, as `cascade_declarations`
    // finds it: from the highest priority down, each block from its end.
    let winner = |id: LonghandId| {
        blocks.iter().rev().find_map(|(_, block, important, _)| {
            block
                .declarations(*important)
                .rev()
                .find(|declaration| declaration.id.physical() == id)
        })
    };
    let own = HighlightStyle::of(&cascaded);
    let declared = |id: LonghandId| winner(id).is_some();
    let color = match winner(LonghandId::Color).map(|declaration| &declaration.value) {
        None | Some(Value::CssWide(CssWideKeyword::Inherit | CssWideKeyword::Unset)) => {
            inherited.color
        }
        Some(Value::Color(SpecifiedColor::CurrentColor)) => StyleColor::CurrentColor,
        Some(_) => own.color,
    };
    let mut highlight = inherited;
    highlight.color = color;
    highlight.author_colors |= declared(LonghandId::Color) || declared(LonghandId::BackgroundColor);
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
    (highlight, custom.then(|| cascaded.variables.clone()))
}

/// The style of a pseudo-element no rule matches, of an element whose
/// style is `element`: what cascading no declarations gives (Blink's
/// `EnsureComputedStyle` computes it when asked), with no `content` (a
/// marker's `normal`).
pub fn pseudo_style_without_rules(element: &ComputedStyle, pseudo: PseudoId) -> ComputedStyle {
    // No declaration uses a font size, the viewport or a system color.
    let mut style = Arc::unwrap_or_clone(cascade_blocks(
        &[],
        element,
        element,
        Position {
            is_root: false,
            in_flex_or_grid: element.display.blockifies_children(),
            in_webkit_box: element.display.is_webkit_box(),
            control: None,
            blocking_wheel: false,
            pseudo: None,
        },
        element.font.size,
        Environment {
            viewport: SizeF::default(),
            system_colors: gfx::SystemColors::DEFAULT,
            link_colors: css::values::TextLinkColors::DEFAULT,
        },
        |_| true,
        None,
        None,
        None,
    ));
    if pseudo != PseudoId::Marker {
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
    root_font_size: f32,
    env: Environment,
    applies: fn(LonghandId) -> bool,
    animated_font_size: Option<f32>,
    shared_parent: Option<&Arc<ComputedStyle>>,
    cache: Option<&mut MatchedPropertiesCache>,
) -> Arc<ComputedStyle> {
    debug_assert!(
        blocks.is_sorted_by_key(|(priority, ..)| *priority),
        "cascade_blocks expects blocks sorted by CascadePriority"
    );
    let declarations = || {
        cascade_declarations(
            blocks,
            parent,
            root_font_size,
            env,
            applies,
            animated_font_size,
        )
    };
    let styled = || Arc::new(adjust(declarations(), parent, layout_parent, position));
    let cache = cache.filter(|_| {
        animated_font_size.is_none() && MatchedPropertiesCache::takes(blocks, position)
    });
    let Some(cache) = cache else {
        return styled();
    };
    debug_assert!(
        cache.has_environment(&env),
        "MatchedPropertiesCache::sync_environment must be called before cascade_blocks"
    );
    let key = CacheKey {
        blocks,
        parent,
        shared_parent,
        position,
        root_font_size,
        applies,
    };
    let (base_hash, full_hash) = MatchedPropertiesCache::hashes(&key);
    let found = cache
        .find_hashed(&key, full_hash)
        .or_else(|| cache.find_partial_hashed(&key, base_hash, full_hash, env));
    match found {
        Some(style) => {
            // What the cache gives (full or partial hit) is what cascading gives, adjusted.
            debug_assert_eq!(*style, *styled());
            style
        }
        None => {
            let (cascaded, deps_flags) = cascade_declarations_with_deps(
                blocks,
                parent,
                root_font_size,
                env,
                applies,
                animated_font_size,
            );
            let (style, adjust_flags) =
                adjust_with_flags(cascaded, parent, layout_parent, position);
            let style = Arc::new(style);
            cache.add_with_hashes(
                &key,
                base_hash,
                full_hash,
                &style,
                deps_flags | adjust_flags,
            );
            style
        }
    }
}

/// Parallel worker variant of [`cascade_blocks`]: queries a thread-private `l1`
/// cache first, then lock-free read-only `l2` (full and partial hits), writing
/// misses and partial-hit backfills only into `l1` so parallel workers suffer
/// zero lock contention.
#[expect(
    clippy::too_many_arguments,
    reason = "style cascade entry point takes the distinct cascade inputs plus L1/L2 caches"
)]
pub fn cascade_blocks_l1_l2(
    blocks: &[Block<'_>],
    parent: &ComputedStyle,
    layout_parent: &ComputedStyle,
    position: Position,
    root_font_size: f32,
    env: Environment,
    applies: fn(LonghandId) -> bool,
    shared_parent: Option<&Arc<ComputedStyle>>,
    l1: &mut MatchedPropertiesCache,
    l2: &MatchedPropertiesCache,
) -> Arc<ComputedStyle> {
    debug_assert!(
        blocks.is_sorted_by_key(|(priority, ..)| *priority),
        "cascade_blocks_l1_l2 expects blocks sorted by CascadePriority"
    );
    let styled = || {
        Arc::new(adjust(
            cascade_declarations(blocks, parent, root_font_size, env, applies, None),
            parent,
            layout_parent,
            position,
        ))
    };
    if !MatchedPropertiesCache::takes(blocks, position) {
        return styled();
    }
    debug_assert!(
        l1.has_environment(&env) && l2.has_environment(&env),
        "MatchedPropertiesCache::sync_environment must be called before cascade_blocks_l1_l2"
    );
    let key = CacheKey {
        blocks,
        parent,
        shared_parent,
        position,
        root_font_size,
        applies,
    };
    let (base_hash, full_hash) = MatchedPropertiesCache::hashes(&key);
    let found = l1
        .find_hashed(&key, full_hash)
        .or_else(|| {
            let hit = l2.find_hashed_readonly(&key, full_hash)?;
            l1.hits = l1.hits.wrapping_add(1);
            Some(hit)
        })
        .or_else(|| l1.find_partial_hashed(&key, base_hash, full_hash, env))
        .or_else(|| {
            let hit = l2.find_partial_hashed_readonly(&key, base_hash, env)?;
            l1.backfill_partial(&key, full_hash, &hit);
            l1.partial_hits = l1.partial_hits.wrapping_add(1);
            Some(hit.into_style())
        });
    match found {
        Some(style) => {
            debug_assert_eq!(*style, *styled());
            style
        }
        None => {
            let (cascaded, deps_flags) =
                cascade_declarations_with_deps(blocks, parent, root_font_size, env, applies, None);
            let (style, adjust_flags) =
                adjust_with_flags(cascaded, parent, layout_parent, position);
            let style = Arc::new(style);
            l1.add_with_hashes(
                &key,
                base_hash,
                full_hash,
                &style,
                deps_flags | adjust_flags,
            );
            style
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
    root_font_size: f32,
    env: Environment,
    applies: fn(LonghandId) -> bool,
    animated_font_size: Option<f32>,
) -> Cascaded {
    cascade_declarations_with_deps(
        blocks,
        parent,
        root_font_size,
        env,
        applies,
        animated_font_size,
    )
    .0
}

/// [`cascade_declarations`] together with `ENTRY_HAS_*` dependency flags
/// recorded during the cascade for partial-hit validation.
fn cascade_declarations_with_deps(
    blocks: &[Block<'_>],
    parent: &ComputedStyle,
    root_font_size: f32,
    env: Environment,
    applies: fn(LonghandId) -> bool,
    animated_font_size: Option<f32>,
) -> (Cascaded, u8) {
    let parents = parent.writing_direction();
    let (cascaded, deps) = cascade_as(
        blocks,
        parent,
        root_font_size,
        env,
        applies,
        animated_font_size,
        parents,
    );
    let own = cascaded.style.writing_direction();
    if deps & ENTRY_HAS_FLOW_RELATIVE == 0 || own == parents {
        return (cascaded, deps);
    }
    cascade_as(
        blocks,
        parent,
        root_font_size,
        env,
        applies,
        animated_font_size,
        own,
    )
}

/// Applies one winning declaration to `style`, substituting `var()` against
/// `variables` and memoizing shared shorthand `UnparsedValue`s in `substituted`.
fn apply_declaration(
    style: &mut ComputedStyle,
    id: LonghandId,
    declaration: &Declaration,
    parent: &ComputedStyle,
    variables: &computed_style::StyleVariables,
    cx: &ComputeContext,
    substituted: &mut Vec<(Arc<UnparsedValue>, Option<Vec<Declaration>>)>,
) {
    let Value::Unparsed(unparsed) = &declaration.value else {
        properties::apply(style, id, declaration, parent, cx);
        return;
    };
    // A shorthand's longhands share one value: substitute and parse it once
    // for them all.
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
    let resolved = substituted[i]
        .1
        .as_ref()
        .and_then(|declarations| declarations.iter().find(|d| d.id == declaration.id));
    // Invalid at computed-value time: `unset`, which is where the cascade
    // started (inherited, or initial), as only the winning declaration of
    // each property is applied.
    if let Some(resolved) = resolved {
        properties::apply(style, id, resolved, parent, cx);
    }
}

/// [`cascade_declarations`] with the flow-relative longhands mapped by
/// `writing_direction`; whether one was declared.
///
/// Walks `blocks` from highest priority down and applies each winning
/// declaration directly into `style` (guarded by a 32-byte `Declared` bitset,
/// as in Stylo and Ladybird) rather than materializing a full per-longhand
/// winners table on the stack. Only custom properties and `font-size` are
/// resolved in a fast pre-pass (skipping blocks without them in O(1)) since
/// `properties::apply` has no other intra-element dependencies; cross-property
/// effects live in `properties::finish`.
fn cascade_as(
    blocks: &[Block<'_>],
    parent: &ComputedStyle,
    root_font_size: f32,
    env: Environment,
    applies: fn(LonghandId) -> bool,
    animated_font_size: Option<f32>,
    writing_direction: computed_style::WritingDirectionMode,
) -> (Cascaded, u8) {
    // Pass 1: collect winning custom properties (for `var()`) and the highest-
    // priority `font-size` declaration (every other `em` is relative to it;
    // Blink's high-priority properties). Most blocks carry neither and skip in
    // O(1) via precomputed flags.
    let mut custom: Vec<(&Arc<str>, CustomDeclared<'_>)> = Vec::new();
    let mut custom_seen: Option<rustc_hash::FxHashSet<&str>> = None;
    let mut font_size_decl: Option<&Declaration> = None;
    let want_font_size = animated_font_size.is_none() && applies(LonghandId::FontSize);
    for (_, block, important, _) in blocks.iter().rev() {
        if block.has_custom(*important) {
            for (name, value) in block.custom_declarations(*important) {
                let is_new = match &mut custom_seen {
                    Some(set) => set.insert(name),
                    None if custom.len() < 8 => {
                        !custom.iter().any(|(existing, _)| ***existing == **name)
                    }
                    None => {
                        let mut set: rustc_hash::FxHashSet<&str> =
                            custom.iter().map(|(existing, _)| &***existing).collect();
                        let inserted = set.insert(name);
                        custom_seen = Some(set);
                        inserted
                    }
                };
                if is_new {
                    custom.push((name, CustomDeclared::new(value)));
                }
            }
        }
        if want_font_size && font_size_decl.is_none() && block.has_font_size(*important) {
            font_size_decl = block
                .declarations(*important)
                .rev()
                .find(|declaration| declaration.id == LonghandId::FontSize);
        }
    }

    let mut style = properties::cascade_start(parent);
    // Keep newly computed custom properties in a local until after `apply` so
    // `apply_declaration` can borrow `&variables` without cloning `StyleVariables`
    // (when no custom properties are declared, `style.variables` already holds
    // `parent.variables` from `cascade_start`).
    let own_variables =
        (!custom.is_empty()).then(|| compute_custom_properties(&parent.variables, &custom));
    let variables = own_variables.as_ref().unwrap_or(&parent.variables);

    let mut substituted: Vec<(Arc<UnparsedValue>, Option<Vec<Declaration>>)> = Vec::new();
    let inherited_viewport_used = std::cell::Cell::new(false);
    let non_inherited_viewport_used = std::cell::Cell::new(false);
    let non_inherited_em_used = std::cell::Cell::new(false);
    let font_cx = ComputeContext {
        font_size: parent.font.size,
        parent_font_size: parent.font.size,
        root_font_size,
        em_used: None,
        viewport: Some((env.viewport, &inherited_viewport_used)),
        system_colors: &env.system_colors,
        link_colors: env.link_colors,
    };

    let mut seen = Declared::default();
    // An animation's `font-size` wins over every declaration (it is applied
    // over the cascade's, `!important` ones too, which a CSS animation's
    // keyframes already have), and the `em`s follow it.
    if let Some(font_size) = animated_font_size {
        if style.font.size != font_size {
            style.font_mut().size = font_size;
        }
        seen.insert(LonghandId::FontSize.index());
    } else if let Some(declaration) = font_size_decl {
        apply_declaration(
            &mut style,
            LonghandId::FontSize,
            declaration,
            parent,
            variables,
            &font_cx,
            &mut substituted,
        );
        // Mark `FontSize` seen even if `var()` failed at computed-value time
        // so lower-priority `font-size` rules do not fall through (`unset`).
        seen.insert(LonghandId::FontSize.index());
    }

    // Pass 2: apply all remaining winning longhands directly from highest
    // priority down, each block from its end so the later of a flow-relative
    // property and its physical counterpart wins. `style.font.size` is final
    // now, so separate inherited / non-inherited `ComputeContext`s track
    // non-inherited `em` and viewport-unit usage independently for partial hits.
    let cx_inherited = ComputeContext {
        font_size: style.font.size,
        ..font_cx
    };
    let cx_non_inherited = ComputeContext {
        font_size: style.font.size,
        em_used: Some(&non_inherited_em_used),
        viewport: Some((env.viewport, &non_inherited_viewport_used)),
        ..font_cx
    };
    let mut flow_relative = false;
    // What the author set of a form control's background and border (Blink's
    // `HasAuthorBackground`, `HasAuthorBorder`, `HasAuthorBorderRadius`): with
    // them it is drawn as CSS does.
    let mut author = theme::AuthorStyled::default();
    for (priority, block, important, _) in blocks.iter().rev() {
        let is_author = priority.is_author();
        for declaration in block.declarations(*important).rev() {
            let id = declaration.id.physical_for(writing_direction);
            flow_relative |= id != declaration.id;
            let index = id.index();
            if !seen.contains(index) && applies(id) {
                seen.insert(index);
                let cx = if id.is_inherited() {
                    &cx_inherited
                } else {
                    &cx_non_inherited
                };
                apply_declaration(
                    &mut style,
                    id,
                    declaration,
                    parent,
                    variables,
                    cx,
                    &mut substituted,
                );
                if is_author {
                    author.background |= id.is_background();
                    author.border |= id.is_border();
                    author.border_radius |= id.is_border_radius();
                }
            }
        }
    }

    if let Some(own) = own_variables {
        style.variables = own;
    }
    properties::finish(&mut style, parent);
    let non_inherited_viewport = non_inherited_viewport_used.get();
    style.has_viewport_units = inherited_viewport_used.get() || non_inherited_viewport;
    let mut deps = 0;
    if non_inherited_em_used.get() {
        deps |= ENTRY_HAS_NON_INHERITED_EM;
    }
    if flow_relative {
        deps |= ENTRY_HAS_FLOW_RELATIVE;
    }
    if non_inherited_viewport {
        deps |= ENTRY_HAS_NON_INHERITED_VIEWPORT;
    }
    (Cascaded { style, author }, deps)
}

/// Applies only custom properties and inherited longhand declarations from
/// `blocks` onto `style` (which already holds `parent`'s inherited values and
/// a cached entry's non-inherited fields) for an MPC partial hit.
fn cascade_inherited_only(
    style: &mut ComputedStyle,
    blocks: &[Block<'_>],
    parent: &ComputedStyle,
    root_font_size: f32,
    env: Environment,
    applies: fn(LonghandId) -> bool,
) {
    let mut custom: Vec<(&Arc<str>, CustomDeclared<'_>)> = Vec::new();
    let mut custom_seen: Option<rustc_hash::FxHashSet<&str>> = None;
    let mut font_size_decl: Option<&Declaration> = None;
    let want_font_size = applies(LonghandId::FontSize);
    for (_, block, important, _) in blocks.iter().rev() {
        if block.has_custom(*important) {
            for (name, value) in block.custom_declarations(*important) {
                let is_new = match &mut custom_seen {
                    Some(set) => set.insert(name),
                    None if custom.len() < 8 => {
                        !custom.iter().any(|(existing, _)| ***existing == **name)
                    }
                    None => {
                        let mut set: rustc_hash::FxHashSet<&str> =
                            custom.iter().map(|(existing, _)| &***existing).collect();
                        let inserted = set.insert(name);
                        custom_seen = Some(set);
                        inserted
                    }
                };
                if is_new {
                    custom.push((name, CustomDeclared::new(value)));
                }
            }
        }
        if want_font_size && font_size_decl.is_none() && block.has_font_size(*important) {
            font_size_decl = block
                .declarations(*important)
                .rev()
                .find(|declaration| declaration.id == LonghandId::FontSize);
        }
    }

    let own_variables =
        (!custom.is_empty()).then(|| compute_custom_properties(&parent.variables, &custom));
    let variables = own_variables.as_ref().unwrap_or(&parent.variables);

    let mut substituted: Vec<(Arc<UnparsedValue>, Option<Vec<Declaration>>)> = Vec::new();
    let inherited_viewport_used = std::cell::Cell::new(false);
    let font_cx = ComputeContext {
        font_size: parent.font.size,
        parent_font_size: parent.font.size,
        root_font_size,
        em_used: None,
        viewport: Some((env.viewport, &inherited_viewport_used)),
        system_colors: &env.system_colors,
        link_colors: env.link_colors,
    };

    let mut seen = Declared::default();
    if let Some(declaration) = font_size_decl {
        apply_declaration(
            style,
            LonghandId::FontSize,
            declaration,
            parent,
            variables,
            &font_cx,
            &mut substituted,
        );
        seen.insert(LonghandId::FontSize.index());
    }

    let cx = ComputeContext {
        font_size: style.font.size,
        ..font_cx
    };
    for (_, block, important, _) in blocks.iter().rev() {
        if !block.has_inherited(*important) {
            continue;
        }
        for declaration in block.declarations(*important).rev() {
            let id = declaration.id;
            if !id.is_inherited() {
                continue;
            }
            let index = id.index();
            if !seen.contains(index) && applies(id) {
                seen.insert(index);
                apply_declaration(
                    style,
                    id,
                    declaration,
                    parent,
                    variables,
                    &cx,
                    &mut substituted,
                );
            }
        }
    }

    if let Some(own) = own_variables {
        style.variables = own;
    }
    if inherited_viewport_used.get() {
        style.has_viewport_units = true;
    }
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
) -> (ComputedStyle, u8) {
    let Position {
        is_root,
        in_flex_or_grid,
        in_webkit_box,
        control,
        blocking_wheel,
        pseudo,
    } = position;
    debug_assert_eq!(in_flex_or_grid, layout_parent.display.blockifies_children());
    debug_assert_eq!(in_webkit_box, layout_parent.display.is_webkit_box());
    let Cascaded { mut style, author } = cascaded;
    style.inside_blocking_wheel_event_handler |= blocking_wheel;
    style.effective_appearance = theme::effective_appearance(control, style.appearance, author);
    if control.is_some_and(theme::Control::is_menu_list_inner) {
        theme::adjust_menu_list_inner(&mut style, parent);
    }
    // The theme's `display` comes after the text decorations' check, as
    // Blink adjusts it after `StyleAdjuster::AdjustComputedStyle`.
    let mut display = style.display;
    theme::adjust_style(&mut style);
    style.original_display = style.display;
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
    // `contents` isn't blockified, but the root element has a box
    // (css-display 3).
    if is_root && style.display == Display::Contents {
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
    // effective value.
    let effective_z_index = if style.is_positioned() || in_flex_or_grid || in_webkit_box {
        style.box_data.z_index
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
        // `normal` is `none` on `::before` and `::after` (css-content 3).
        Some(_) if style.rare.content == Content::Normal => {
            style.rare_mut().content = Content::None
        }
        _ => {}
    }
    let mut flags = 0;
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
    /// A rule's: one rule's block is always the same.
    Rule(&'a Arc<StyleRule>),
    /// The presentational hints, shared as an `Arc` so caching clones only the
    /// handle, with a digest of the attributes they are of (`hints_digest`).
    Hints(&'a Arc<CssPropertyValueSet>, u64),
    /// A `style` attribute's, each element's own, or an animation's
    /// keyframe (what an animation cascades again isn't another
    /// element's): never kept.
    Own,
}

#[allow(clippy::too_many_arguments)]
pub fn push_block<'a>(
    mut push: impl FnMut(Block<'a>),
    origin: Origin,
    tree_order: u32,
    style_attribute: bool,
    specificity: u32,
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
            specificity,
            order,
        };
        push((priority, block, important, source));
    }
}

/// Ways per set and number of sets in [`MatchedPropertiesCache`] (4,096 main
/// full-hit slots + 2,048 non-inherited partial-hit slots, both lazily
/// allocated on first insert; set-associative layout with packed tags).
const CACHE_WAYS: usize = 4;
const PARTIAL_WAYS: usize = 2;
const CACHE_SETS: usize = 1024;

/// Dependency and adjustment flags stored on each [`CacheEntry`] for partial
/// hit validation (all 6 bits pack into one `u8`).
const ENTRY_HAS_NON_INHERITED_EM: u8 = 1 << 0;
const ENTRY_HAS_FLOW_RELATIVE: u8 = 1 << 1;
const ENTRY_HAS_NON_INHERITED_VAR: u8 = 1 << 2;
const ENTRY_HAS_NON_INHERITED_VIEWPORT: u8 = 1 << 3;
const ENTRY_STOP_PROPAGATE_DECORATIONS: u8 = 1 << 4;
const ENTRY_HAS_INHERITED_OR_CUSTOM: u8 = 1 << 5;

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
pub struct CacheKey<'k, 'a> {
    pub blocks: &'k [Block<'a>],
    pub parent: &'k ComputedStyle,
    pub shared_parent: Option<&'k Arc<ComputedStyle>>,
    pub position: Position,
    pub root_font_size: f32,
    pub applies: fn(LonghandId) -> bool,
}

/// A cascade the matched properties cache has: its key's, owned.
pub struct CacheEntry {
    pub blocks: smallvec::SmallVec<[CachedBlock; 4]>,
    /// Of which only the inherited values count (all the cascade reads of
    /// it): the same one has them.
    pub parent: Arc<ComputedStyle>,
    pub position: Position,
    pub root_font_size: f32,
    pub applies: fn(LonghandId) -> bool,
    /// Adjusted for its position: what each element with the key gets,
    /// shared.
    pub style: Arc<ComputedStyle>,
    /// Packed `ENTRY_*` dependency and adjustment flags for partial hits.
    flags: u8,
}

/// A block of a cached cascade: only the `(is_author, important, source)`
/// fields that `cascade_declarations` actually reads (16 bytes total). Slice
/// order already fixes cascade order, so `CascadePriority`'s `tree`,
/// `specificity`, `order`, and `style_attribute` need not be stored.
#[derive(Clone)]
pub enum CachedBlock {
    RuleUaNormal(Arc<StyleRule>),
    RuleUaImportant(Arc<StyleRule>),
    RuleAuthorNormal(Arc<StyleRule>),
    RuleAuthorImportant(Arc<StyleRule>),
    HintsNormal(Arc<CssPropertyValueSet>),
    HintsImportant(Arc<CssPropertyValueSet>),
}

impl CachedBlock {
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
        match (source, priority.is_author(), important) {
            (BlockSource::Rule(rule), false, false) => Self::RuleUaNormal((*rule).clone()),
            (BlockSource::Rule(rule), false, true) => Self::RuleUaImportant((*rule).clone()),
            (BlockSource::Rule(rule), true, false) => Self::RuleAuthorNormal((*rule).clone()),
            (BlockSource::Rule(rule), true, true) => Self::RuleAuthorImportant((*rule).clone()),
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
        match (self, source, priority.is_author(), important) {
            (Self::RuleUaNormal(cached), BlockSource::Rule(rule), false, false)
            | (Self::RuleUaImportant(cached), BlockSource::Rule(rule), false, true)
            | (Self::RuleAuthorNormal(cached), BlockSource::Rule(rule), true, false)
            | (Self::RuleAuthorImportant(cached), BlockSource::Rule(rule), true, true) => {
                Arc::ptr_eq(cached, rule)
            }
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
            (Self::RuleUaNormal(a), Self::RuleUaNormal(b))
            | (Self::RuleUaImportant(a), Self::RuleUaImportant(b))
            | (Self::RuleAuthorNormal(a), Self::RuleAuthorNormal(b))
            | (Self::RuleAuthorImportant(a), Self::RuleAuthorImportant(b)) => Arc::ptr_eq(a, b),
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
    pub fn sync_environment(&mut self, env: Environment) {
        if self.env != Some(env) {
            if !self.is_empty() {
                self.clear();
            }
            self.env = Some(env);
        }
    }

    /// Whether `sync_environment` has matched `env`.
    pub fn has_environment(&self, env: &Environment) -> bool {
        self.env.as_ref() == Some(env)
    }

    /// Whether what `blocks` give may be kept: not with a block of the
    /// element's own, nor for a menu list's inner element, whose
    /// adjustments take its select's values that aren't inherited.
    pub fn takes(blocks: &[Block<'_>], position: Position) -> bool {
        !position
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
            hasher.write_u8(CachedBlock::tag(*priority, *important, source));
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
            pseudo,
        } = key.position;
        (
            is_root,
            in_flex_or_grid,
            in_webkit_box,
            control,
            blocking_wheel,
            pseudo,
        )
            .hash(&mut hasher);
        let root_font_bits = if key.root_font_size == 0.0 {
            0
        } else {
            key.root_font_size.to_bits()
        };
        hasher.write_u32(root_font_bits);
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
        env: Environment,
    ) -> Option<PartialHit> {
        if self.partial_buckets.is_empty() {
            return None;
        }
        let bucket = &self.partial_buckets[set_index(base_hash, self.set_mask)];
        for way in 0..PARTIAL_WAYS {
            if bucket.hashes[way] == base_hash
                && let Some(entry) = bucket.entries[way].as_ref()
                && entry.matches_base(key)
                && let Some(style) = try_partial_hit(entry, key, env)
            {
                return Some(PartialHit {
                    style,
                    template: Arc::clone(entry),
                });
            }
        }
        None
    }

    /// Backfills a [`PartialHit`] (for example from a shared L2 read-only
    /// lookup) into `self`'s main full-hit table.
    pub fn backfill_partial(&mut self, key: &CacheKey<'_, '_>, full_hash: u64, hit: &PartialHit) {
        if hit.style.explicit_inheritance {
            return;
        }
        let main_entry = Arc::new(CacheEntry {
            blocks: hit.template.blocks.clone(),
            parent: key
                .shared_parent
                .cloned()
                .unwrap_or_else(|| Arc::new(key.parent.clone())),
            position: key.position,
            root_font_size: key.root_font_size,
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
        env: Environment,
    ) -> Option<Arc<ComputedStyle>> {
        if self.partial_buckets.is_empty() {
            return None;
        }
        let partial_idx = set_index(base_hash, self.set_mask);
        let mut matched: Option<(usize, Arc<ComputedStyle>, Arc<CacheEntry>)> = None;
        {
            let bucket = &self.partial_buckets[partial_idx];
            for way in 0..PARTIAL_WAYS {
                if bucket.hashes[way] == base_hash
                    && let Some(entry) = bucket.entries[way].as_ref()
                    && entry.matches_base(key)
                    && let Some(style) = try_partial_hit(entry, key, env)
                {
                    matched = Some((way, style, entry.clone()));
                    break;
                }
            }
        }
        let (way, style, template) = matched?;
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
        if !style.explicit_inheritance {
            let main_entry = Arc::new(CacheEntry {
                blocks: template.blocks.clone(),
                parent: key
                    .shared_parent
                    .cloned()
                    .unwrap_or_else(|| Arc::new(key.parent.clone())),
                position: key.position,
                root_font_size: key.root_font_size,
                applies: key.applies,
                style: style.clone(),
                flags: template.flags,
            });
            self.insert_main_entry_with_hot(full_hash, main_entry, true);
        }
        Some(style)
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
        if style.explicit_inheritance {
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
        cascade_flags: u8,
    ) {
        if style.explicit_inheritance {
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
        self.insert_partial_entry(base_hash, entry.clone());
        self.insert_main_entry(full_hash, entry);
    }

    fn build_entry(
        &self,
        key: &CacheKey<'_, '_>,
        style: &Arc<ComputedStyle>,
        flags: u8,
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
            root_font_size: key.root_font_size,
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

/// Attempts a partial hit against `entry` for `key`: copies non-inherited
/// fields from `entry.style` onto `key.parent`'s inherited fields, cascades
/// any inherited or custom declarations in `key.blocks`, verifies the four
/// non-inherited dependency conditions (`em`, flow-relative, `var()`, and
/// `::marker`), and runs inherited post-cascade adjustments.
fn try_partial_hit(
    entry: &CacheEntry,
    key: &CacheKey<'_, '_>,
    env: Environment,
) -> Option<Arc<ComputedStyle>> {
    if entry.has_non_inherited_var() && key.parent.variables != entry.parent.variables {
        return None;
    }
    if key.position.pseudo == Some(PseudoId::Marker)
        && key.parent.rare_inherited.list_style_position
            != entry.parent.rare_inherited.list_style_position
    {
        return None;
    }

    let has_inherited = entry.has_inherited_or_custom();
    if !has_inherited {
        if entry.has_non_inherited_em() && key.parent.font.size != entry.style.font.size {
            return None;
        }
        if entry.has_flow_relative()
            && key.parent.writing_direction() != entry.style.writing_direction()
        {
            return None;
        }
    }

    let mut style = ComputedStyle::from_inherited_and_non_inherited(
        key.parent,
        &entry.style,
        entry.has_non_inherited_viewport(),
    );
    if has_inherited {
        cascade_inherited_only(
            &mut style,
            key.blocks,
            key.parent,
            key.root_font_size,
            env,
            key.applies,
        );
        if entry.has_non_inherited_em() && style.font.size != entry.style.font.size {
            return None;
        }
        if entry.has_flow_relative() && style.writing_direction() != entry.style.writing_direction()
        {
            return None;
        }
    }

    style.inside_blocking_wheel_event_handler |= key.position.blocking_wheel;
    if matches!(
        style.effective_appearance,
        computed_style::EffectiveAppearance::Menulist
            | computed_style::EffectiveAppearance::MenulistButton
    ) {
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
    Some(Arc::new(style))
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

    /// Whether `self` and `other` represent the same partial-hit template
    /// (same base key and same dependency values), so inserting `other` can
    /// overwrite `self` in place without evicting the other way.
    fn same_partial_slot(&self, other: &Self) -> bool {
        self.flags == other.flags
            && self.position == other.position
            && self.root_font_size.to_bits() == other.root_font_size.to_bits()
            && std::ptr::fn_addr_eq(self.applies, other.applies)
            && self.blocks.len() == other.blocks.len()
            && self
                .blocks
                .iter()
                .zip(&other.blocks)
                .all(|(a, b)| a.same(b))
            && (!self.has_non_inherited_em() || self.style.font.size == other.style.font.size)
            && (!self.has_flow_relative()
                || self.style.writing_direction() == other.style.writing_direction())
            && (!self.has_non_inherited_var() || self.parent.variables == other.parent.variables)
            && (self.position.pseudo != Some(PseudoId::Marker)
                || self.parent.rare_inherited.list_style_position
                    == other.parent.rare_inherited.list_style_position)
    }

    pub fn matches_base(&self, key: &CacheKey<'_, '_>) -> bool {
        self.blocks.len() == key.blocks.len()
            && self.position == key.position
            && self.root_font_size.to_bits() == key.root_font_size.to_bits()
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
        }
    }

    fn test_position() -> Position {
        Position {
            is_root: false,
            in_flex_or_grid: false,
            in_webkit_box: false,
            control: None,
            blocking_wheel: false,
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
            root_font_size: 16.0,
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

        // Distinct `root_font_size` hashes separately.
        let mut other_rem = key_for(&parent);
        other_rem.root_font_size = 20.0;
        assert_ne!(
            MatchedPropertiesCache::hash(&key),
            MatchedPropertiesCache::hash(&other_rem)
        );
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
                specificity: 0,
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
        let cascaded = cascade_declarations(&blocks, &parent, 16.0, test_env(), |_| true, None);
        assert_eq!(cascaded.style.font.size, 24.0);
        assert_eq!(
            cascaded.style.box_data.width,
            computed_style::Size::LengthPercentage(LengthPercentage::Px(48.0))
        );

        // Invalid `font-size: var(--missing)` wins and becomes `unset` (= parent's 16px),
        // NOT falling back to the lower-priority `font-size: 30px`.
        let invalid = CssPropertyValueSet::parse("font-size: var(--missing);");
        let blocks = [
            block_of(Origin::Author, 0, &low, false),
            block_of(Origin::Author, 1, &invalid, false),
        ];
        let cascaded = cascade_declarations(&blocks, &parent, 16.0, test_env(), |_| true, None);
        assert_eq!(cascaded.style.font.size, 16.0);
        assert_eq!(
            cascaded.style.box_data.width,
            computed_style::Size::LengthPercentage(LengthPercentage::Px(32.0))
        );

        // Relative `font-size: calc(2em + 0px)` evaluates `em` via `cx.font_size`;
        // it must apply once in Pass 1 against `parent.font.size` (16 -> 32px)
        // and be skipped in Pass 2 so it is NOT doubled to 64px.
        let rel_fs = CssPropertyValueSet::parse("font-size: calc(2em + 0px); width: 2em;");
        let blocks = [block_of(Origin::Author, 0, &rel_fs, false)];
        let cascaded = cascade_declarations(&blocks, &parent, 16.0, test_env(), |_| true, None);
        assert_eq!(cascaded.style.font.size, 32.0);
        assert_eq!(
            cascaded.style.box_data.width,
            computed_style::Size::LengthPercentage(LengthPercentage::Px(64.0))
        );

        // Animated `font-size` wins even over `!important` declarations and drives `em`.
        let important_fs = CssPropertyValueSet::parse("font-size: 40px !important; width: 2em;");
        let blocks = [
            block_of(Origin::Author, 0, &important_fs, false),
            block_of(Origin::Author, 0, &important_fs, true),
        ];
        let cascaded =
            cascade_declarations(&blocks, &parent, 16.0, test_env(), |_| true, Some(20.0));
        assert_eq!(cascaded.style.font.size, 20.0);
        assert_eq!(
            cascaded.style.box_data.width,
            computed_style::Size::LengthPercentage(LengthPercentage::Px(40.0))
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
        let cascaded = cascade_declarations(&blocks, &parent, 16.0, test_env(), |_| true, None);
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
                    specificity,
                    order,
                },
                &rule.block,
                important,
                BlockSource::Rule(rule),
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
                root_font_size: 16.0,
                applies: |_| true,
            }
        }

        let env1 = test_env();
        cache.sync_environment(env1);
        let k_low = key_with(&author_normal_low, &parent);
        let k_low_hash = MatchedPropertiesCache::hash(&k_low);
        cache.add(&k_low, &style);
        assert_eq!(cache.len(), 1);

        // Re-syncing the identical environment keeps cached entries intact.
        cache.sync_environment(env1);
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
        cache.sync_environment(env2);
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
        cache.sync_environment(env3);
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
                    specificity: 10,
                    order,
                },
                &rule.block,
                important,
                BlockSource::Rule(rule),
            )
        }
        let parent_with = |mutate: fn(&mut ComputedStyle)| {
            let mut s = ComputedStyle::initial();
            mutate(&mut s);
            Arc::new(s)
        };
        let env = test_env();
        let mut cache = MatchedPropertiesCache::default();
        cache.sync_environment(env);

        let run = |cache: &mut MatchedPropertiesCache,
                   blocks: &[Block<'_>],
                   parent: &Arc<ComputedStyle>,
                   position: Position| {
            cascade_blocks(
                blocks,
                parent,
                parent,
                position,
                16.0,
                env,
                |_| true,
                None,
                Some(parent),
                Some(cache),
            )
        };

        // 1. Pure non-inherited rule: partial hit shares all non-inherited Arcs,
        // backfills main table for subsequent siblings, and keeps original parent full-hitting.
        let r_box = parse_rule(
            ".a { width: 50px; padding: 8px; border: 1px solid red; flex-grow: 2; transform: rotate(1deg); }",
        );
        let b_box = [block_of(&r_box, 1, false)];
        let p_red = parent_with(|s| s.color = gfx::Color::rgb(255, 0, 0));
        let p_blue = parent_with(|s| s.color = gfx::Color::rgb(0, 0, 255));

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
            s.color = gfx::Color::rgb(1, 0, 0);
        });
        let p16_b = parent_with(|s| {
            s.font_mut().size = 16.0;
            s.color = gfx::Color::rgb(2, 0, 0);
        });
        let p20_a = parent_with(|s| {
            s.font_mut().size = 20.0;
            s.color = gfx::Color::rgb(3, 0, 0);
        });
        let p16_c = parent_with(|s| {
            s.font_mut().size = 16.0;
            s.color = gfx::Color::rgb(4, 0, 0);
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
        assert_eq!(
            se3.box_data.width,
            computed_style::Size::LengthPercentage(LengthPercentage::Px(40.0))
        );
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
        assert_eq!(
            sr2.box_data.width,
            computed_style::Size::LengthPercentage(LengthPercentage::Px(80.0))
        );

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
            s.color = gfx::Color::rgb(10, 0, 0);
        });
        let p_w10_b = parent_with(|s| {
            s.variables.set("--w".into(), Some("10px".into()));
            s.color = gfx::Color::rgb(20, 0, 0);
        });
        let p_w20 = parent_with(|s| {
            s.variables.set("--w".into(), Some("20px".into()));
            s.color = gfx::Color::rgb(30, 0, 0);
        });
        let snv1 = run(&mut cache, &b_nvar, &p_w10_a, test_position());
        let before = cache.partial_hits;
        let snv2 = run(&mut cache, &b_nvar, &p_w10_b, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert!(Arc::ptr_eq(&snv1.box_data, &snv2.box_data));
        let before = cache.partial_hits;
        let snv3 = run(&mut cache, &b_nvar, &p_w20, test_position());
        assert_eq!(cache.partial_hits, before);
        assert_eq!(
            snv3.box_data.width,
            computed_style::Size::LengthPercentage(LengthPercentage::Px(20.0))
        );

        // 6. `::marker` guard (list-style-position) + inherited text-indent zeroing.
        let r_marker = parse_rule(".m { padding: 2px; }");
        let b_marker = [block_of(&r_marker, 1, false)];
        let marker_pos = Position {
            pseudo: Some(PseudoId::Marker),
            ..test_position()
        };
        let p_out_indent = parent_with(|s| {
            s.color = gfx::Color::rgb(0, 128, 0);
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
            s.color = gfx::Color::rgb(5, 5, 5);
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
            s.color = gfx::Color::rgb(7, 7, 7);
        });
        let siv1 = run(&mut cache, &b_ivw, &p_vw, test_position());
        assert!(siv1.has_viewport_units);
        let before = cache.partial_hits;
        let siv2 = run(&mut cache, &b_ivw, &p_px, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert!(!siv2.has_viewport_units);
        let siv3 = run(&mut cache, &b_ivw, &p_vw2, test_position());
        assert_eq!(cache.partial_hits, before + 2);
        assert!(siv3.has_viewport_units);
        let r_nvw = parse_rule(".nvw { width: 10vw; }");
        let b_nvw = [block_of(&r_nvw, 1, false)];
        let snvw1 = run(&mut cache, &b_nvw, &p_red, test_position());
        assert!(snvw1.has_viewport_units);
        let before = cache.partial_hits;
        let snvw2 = run(&mut cache, &b_nvw, &p_blue, test_position());
        assert_eq!(cache.partial_hits, before + 1);
        assert!(snvw2.has_viewport_units);

        // `clear()` clears `partial_buckets` too (verify against `b_nvw`,
        // which just partial-hit above so it is guaranteed present before `clear()`).
        cache.clear();
        cache.sync_environment(env);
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
                    specificity: 10,
                    order: 1,
                },
                &rule.block,
                false,
                BlockSource::Rule(rule),
            )
        }
        let parent_with_color = |r, g, b| {
            let mut s = ComputedStyle::initial();
            s.color = gfx::Color::rgb(r, g, b);
            Arc::new(s)
        };

        let env = test_env();
        let mut l2 = MatchedPropertiesCache::default();
        l2.sync_environment(env);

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
            root_font_size: 16.0,
            applies: all_apply,
        };
        let k_blue = CacheKey {
            blocks: &b_box,
            parent: &p_blue,
            shared_parent: Some(&p_blue),
            position: test_position(),
            root_font_size: 16.0,
            applies: all_apply,
        };
        let (base_blue, full_blue) = MatchedPropertiesCache::hashes(&k_blue);

        // Empty L2 returns None for both full and partial read-only lookups.
        assert!(l2.find_readonly(&k_red).is_none());
        assert!(
            l2.find_partial_hashed_readonly(&k_blue, base_blue, env)
                .is_none()
        );

        // Populate L2 with `p_red`.
        let s_red = cascade_blocks(
            &b_box,
            &p_red,
            &p_red,
            test_position(),
            16.0,
            env,
            all_apply,
            None,
            Some(&p_red),
            Some(&mut l2),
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
            root_font_size: 16.0,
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

                let partial = l2
                    .find_partial_hashed_readonly(&k_blue, base_blue, env)
                    .expect("partial readonly hit");
                assert_eq!(partial.style().color, p_blue.color);
                assert!(Arc::ptr_eq(&partial.style().box_data, &s_red.box_data));

                let mut worker_l1 = MatchedPropertiesCache::default();
                worker_l1.sync_environment(env);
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
        exp_l1.sync_environment(env);
        let mut exp_style = (*s_blue).clone();
        exp_style.explicit_inheritance = true;
        let fake_partial = PartialHit {
            style: Arc::new(exp_style),
            template: l2
                .find_partial_hashed_readonly(&k_blue, base_blue, env)
                .unwrap()
                .template,
        };
        exp_l1.backfill_partial(&k_blue, full_blue, &fake_partial);
        assert!(exp_l1.is_empty());

        // `merge_from` ignores mismatched environment.
        let mut other_env_l1 = MatchedPropertiesCache::default();
        let mut env2 = env;
        env2.viewport = SizeF::new(1024.0, 768.0);
        other_env_l1.sync_environment(env2);
        let _ = cascade_blocks(
            &b_box,
            &p_green,
            &p_green,
            test_position(),
            16.0,
            env2,
            all_apply,
            None,
            Some(&p_green),
            Some(&mut other_env_l1),
        );
        l2.merge_from(&other_env_l1);
        let k_green = CacheKey {
            blocks: &b_box,
            parent: &p_green,
            shared_parent: Some(&p_green),
            position: test_position(),
            root_font_size: 16.0,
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
                    specificity: 10,
                    order: 1,
                },
                &rule.block,
                false,
                BlockSource::Rule(rule),
            )
        }
        fn all_apply(_: LonghandId) -> bool {
            true
        }

        let env = test_env();
        let pos = test_position();
        let mut p_red = ComputedStyle::initial();
        p_red.color = gfx::Color::rgb(200, 0, 0);
        let p_red = Arc::new(p_red);

        let mut p_blue = ComputedStyle::initial();
        p_blue.color = gfx::Color::rgb(0, 0, 200);
        let p_blue = Arc::new(p_blue);

        let r_margin = parse_rule("div { width: 40px; margin-top: 12px }");
        let r_pad = parse_rule("div { height: 24px; padding-left: 8px }");
        let b_margin = [rule_block(&r_margin)];
        let b_pad = [rule_block(&r_pad)];

        let mut l2 = MatchedPropertiesCache::default();
        l2.sync_environment(env);
        let s_l2 = cascade_blocks(
            &b_margin,
            &p_red,
            &p_red,
            pos,
            16.0,
            env,
            all_apply,
            None,
            Some(&p_red),
            Some(&mut l2),
        );
        assert_eq!(l2.len(), 1);

        let mut l1 = MatchedPropertiesCache::with_sets(16);
        l1.sync_environment(env);

        // 1. L2 full hit: returns same Arc, increments L1 hits without mutating L1 len.
        let hit_l2 = cascade_blocks_l1_l2(
            &b_margin,
            &p_red,
            &p_red,
            pos,
            16.0,
            env,
            all_apply,
            Some(&p_red),
            &mut l1,
            &l2,
        );
        assert!(Arc::ptr_eq(&hit_l2, &s_l2));
        assert_eq!(l1.hits, 1);
        assert_eq!(l1.len(), 0);

        // 2. L2 partial hit under `p_blue`: backfills L1 main table and shares non-inherited group.
        let partial_l2 = cascade_blocks_l1_l2(
            &b_margin,
            &p_blue,
            &p_blue,
            pos,
            16.0,
            env,
            all_apply,
            Some(&p_blue),
            &mut l1,
            &l2,
        );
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
            16.0,
            env,
            all_apply,
            Some(&p_blue),
            &mut l1,
            &l2,
        );
        assert!(Arc::ptr_eq(&hit_l1, &partial_l2));
        assert_eq!(l1.hits, 2);

        // 4. Full miss cascades and populates L1 (L2 remains read-only).
        let miss_l1 = cascade_blocks_l1_l2(
            &b_pad,
            &p_red,
            &p_red,
            pos,
            16.0,
            env,
            all_apply,
            Some(&p_red),
            &mut l1,
            &l2,
        );
        assert_eq!(l1.len(), 2);
        assert_eq!(l2.len(), 1);

        // 5. L1 partial hit under `p_blue` (not present in L2): hits L1 partial table.
        let partial_l1 = cascade_blocks_l1_l2(
            &b_pad,
            &p_blue,
            &p_blue,
            pos,
            16.0,
            env,
            all_apply,
            Some(&p_blue),
            &mut l1,
            &l2,
        );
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
            root_font_size: 16.0,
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
                    specificity: 10,
                    order: 1,
                },
                &rule.block,
                false,
                BlockSource::Rule(rule),
            )
        }
        fn all_apply(_: LonghandId) -> bool {
            true
        }

        let env = test_env();
        let pos = test_position();
        let p_a = Arc::new(ComputedStyle::initial());
        let mut p_b = ComputedStyle::initial();
        p_b.color = gfx::Color::rgb(10, 20, 30);
        let p_b = Arc::new(p_b);

        let rules: Vec<Arc<StyleRule>> = (0..20)
            .map(|i| parse_rule(&format!("div {{ margin-top: {i}px; }}")))
            .collect();

        let mut l2 = MatchedPropertiesCache::default();
        l2.sync_environment(env);
        let mut l1 = MatchedPropertiesCache::with_sets(64);
        l1.sync_environment(env);

        // Insert 20 unique entries (> MERGE_ALL_MAX_LEN = 16).
        for rule in &rules {
            let b = [rule_block(rule)];
            let _ = cascade_blocks_l1_l2(
                &b,
                &p_a,
                &p_a,
                pos,
                16.0,
                env,
                all_apply,
                Some(&p_a),
                &mut l1,
                &l2,
            );
        }
        // Reuse rule 0 via full hit, and rule 1 via partial hit under `p_b`.
        let b0 = [rule_block(&rules[0])];
        let s0 = cascade_blocks_l1_l2(
            &b0,
            &p_a,
            &p_a,
            pos,
            16.0,
            env,
            all_apply,
            Some(&p_a),
            &mut l1,
            &l2,
        );
        let b1 = [rule_block(&rules[1])];
        let s1_b = cascade_blocks_l1_l2(
            &b1,
            &p_b,
            &p_b,
            pos,
            16.0,
            env,
            all_apply,
            Some(&p_b),
            &mut l1,
            &l2,
        );
        assert!(l1.len() > MERGE_ALL_MAX_LEN);

        l2.merge_hot_from(&l1);
        assert_eq!(l2.hits, 1);
        assert_eq!(l2.partial_hits, 1);
        // Reused rule 0 (full hit) and rule 1 (partial-hit backfill) are in L2.
        let k0 = CacheKey {
            blocks: &b0,
            parent: &p_a,
            shared_parent: Some(&p_a),
            position: pos,
            root_font_size: 16.0,
            applies: all_apply,
        };
        assert_eq!(l2.find_readonly(&k0).as_deref(), Some(&*s0));
        let k1_b = CacheKey {
            blocks: &b1,
            parent: &p_b,
            shared_parent: Some(&p_b),
            position: pos,
            root_font_size: 16.0,
            applies: all_apply,
        };
        assert_eq!(l2.find_readonly(&k1_b).as_deref(), Some(&*s1_b));
        // One-shot rules (e.g. rule 15) were NOT promoted into L2.
        let b15 = [rule_block(&rules[15])];
        let k15 = CacheKey {
            blocks: &b15,
            parent: &p_a,
            shared_parent: Some(&p_a),
            position: pos,
            root_font_size: 16.0,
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
            16.0,
            env,
            all_apply,
            Some(&p_a),
            &mut l1,
            &l2,
        );
        assert!(l1.len() <= MERGE_ALL_MAX_LEN);
        l2.merge_hot_from(&l1);
        assert!(l2.find_readonly(&k15).is_some());
    }
}
