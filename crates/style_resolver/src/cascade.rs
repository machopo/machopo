//! The cascade of an element's declaration blocks into its computed
//! style (Blink's `StyleCascade` and `StyleAdjuster`), and the matched
//! properties cache: what doesn't read the DOM. The blocks come from the
//! rules matched, the presentation attributes and the `style` attribute,
//! which the style engine (`style`) collects from the DOM.

use std::cell::RefCell;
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
#[allow(clippy::too_many_arguments)]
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
    cache: Option<&RefCell<MatchedPropertiesCache>>,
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
        cache.borrow().has_environment(&env),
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
    let hash = MatchedPropertiesCache::hash(&key);
    let found = cache.borrow_mut().find_hashed(&key, hash);
    match found {
        Some(style) => {
            // What the cache gives is what cascading gives, adjusted.
            debug_assert_eq!(*style, *styled());
            style
        }
        None => {
            let style = styled();
            cache.borrow_mut().add_hashed(&key, hash, &style);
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
    let parents = parent.writing_direction();
    let (cascaded, flow_relative) = cascade_as(
        blocks,
        parent,
        root_font_size,
        env,
        applies,
        animated_font_size,
        parents,
    );
    let own = cascaded.style.writing_direction();
    if !flow_relative || own == parents {
        return cascaded;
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
    .0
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
) -> (Cascaded, bool) {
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
    let viewport_used = std::cell::Cell::new(false);
    let font_cx = ComputeContext {
        font_size: parent.font.size,
        parent_font_size: parent.font.size,
        root_font_size,
        viewport: Some((env.viewport, &viewport_used)),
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
    // now, so one `ComputeContext` serves every declaration.
    let cx = ComputeContext {
        font_size: style.font.size,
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
                apply_declaration(
                    &mut style,
                    id,
                    declaration,
                    parent,
                    variables,
                    &cx,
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
    style.has_viewport_units = viewport_used.get();
    (Cascaded { style, author }, flow_relative)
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
    if display.is_atomic_inline() || style.float != Float::None || style.is_out_of_flow() {
        let decorations = style.applied_text_decorations_from(&Default::default());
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
    style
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

/// Ways per set and number of sets in [`MatchedPropertiesCache`] (4,096 slots
/// total, lazily allocated on first insert; set-associative layout with
/// packed tags like Ladybird's `MatchedDeclarationsCache`).
const CACHE_WAYS: usize = 4;
const CACHE_SETS: usize = 1024;
const CACHE_SET_MASK: usize = CACHE_SETS - 1;

/// Maximum number of cascades [`MatchedPropertiesCache`] retains at once.
pub const MATCHED_PROPERTIES_CACHE_SIZE: usize = CACHE_SETS * CACHE_WAYS;

#[derive(Default)]
struct CacheBucket {
    /// Full 64-bit hashes of each way in MRU order (index 0 is most recent);
    /// `0` marks an empty way so misses scan one cache line without touching
    /// any `Box<CacheEntry>`.
    hashes: [u64; CACHE_WAYS],
    entries: [Option<Box<CacheEntry>>; CACHE_WAYS],
}

/// What cascading sets of declaration blocks gave (Blink's
/// `MatchedPropertiesCache`), for an element (or a pseudo-element) whose
/// declarations, parent's inherited values and environment are those of
/// one cascaded before: elements alike (a list's items, each a repeated
/// component) cascade once. Organized as a lazily allocated 4-way
/// set-associative cache with MRU/LRU replacement per set and 1st-hit
/// admission (as Blink and Ladybird), keyed on the blocks, position,
/// root font size and the parent's core inherited scalar values so distinct
/// parents don't thrash one slot while still sharing across parents whose
/// inherited values match. An entry keeps the rules it is of: no other block
/// is at their address while it is here (their `url()`s resolved as they
/// were parsed). Cleared when the document's sheets change (a shadow tree's
/// sheets aren't looked at: many come and go).
#[derive(Default)]
pub struct MatchedPropertiesCache {
    buckets: Vec<CacheBucket>,
    len: usize,
    /// Environment all currently stored entries were cascaded under; when
    /// viewport, system colors, or link colors change, the cache clears.
    env: Option<Environment>,
    /// How many cascades it has given, so far (for tests).
    pub hits: usize,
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
}

/// A block of a cached cascade: only the `(is_author, important, source)`
/// fields that `cascade_declarations` actually reads (16 bytes total). Slice
/// order already fixes cascade order, so `CascadePriority`'s `tree`,
/// `specificity`, `order`, and `style_attribute` need not be stored.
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
}

#[inline]
#[expect(
    clippy::cast_possible_truncation,
    reason = "masked with CACHE_SET_MASK (10 bits), always < CACHE_SETS"
)]
fn set_index(hash: u64) -> usize {
    ((hash ^ hash.wrapping_shr(32)) as usize) & CACHE_SET_MASK
}

impl MatchedPropertiesCache {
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

    pub fn hash(key: &CacheKey<'_, '_>) -> u64 {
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
        key.parent.hash_inherited_summary(&mut hasher);
        let root_font_bits = if key.root_font_size == 0.0 {
            0
        } else {
            key.root_font_size.to_bits()
        };
        hasher.write_u32(root_font_bits);
        let hash = hasher.finish();
        // Reserve `0` for empty bucket ways.
        if hash == 0 { 1 } else { hash }
    }

    pub fn find(&mut self, key: &CacheKey<'_, '_>) -> Option<Arc<ComputedStyle>> {
        let hash = Self::hash(key);
        self.find_hashed(key, hash)
    }

    pub fn find_hashed(&mut self, key: &CacheKey<'_, '_>, hash: u64) -> Option<Arc<ComputedStyle>> {
        if self.buckets.is_empty() {
            return None;
        }
        let bucket = &mut self.buckets[set_index(hash)];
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
                // A statistic: wrapping only miscounts.
                self.hits = self.hits.wrapping_add(1);
                return Some(style);
            }
        }
        None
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
        if self.buckets.is_empty() {
            self.buckets = (0..CACHE_SETS).map(|_| CacheBucket::default()).collect();
        }
        let blocks = key
            .blocks
            .iter()
            .map(|(priority, block, important, source)| {
                CachedBlock::from_block(*priority, block, *important, source)
            })
            .collect();
        let entry = Box::new(CacheEntry {
            blocks,
            parent: key
                .shared_parent
                .cloned()
                .unwrap_or_else(|| Arc::new(key.parent.clone())),
            position: key.position,
            root_font_size: key.root_font_size,
            applies: key.applies,
            style: style.clone(),
        });
        let bucket = &mut self.buckets[set_index(hash)];
        if bucket.entries[CACHE_WAYS - 1].is_none() {
            self.len = self.len.saturating_add(1);
        }
        bucket.hashes.rotate_right(1);
        bucket.entries.rotate_right(1);
        bucket.hashes[0] = hash;
        bucket.entries[0] = Some(entry);
    }

    pub fn clear(&mut self) {
        for bucket in &mut self.buckets {
            *bucket = CacheBucket::default();
        }
        self.len = 0;
        self.env = None;
    }
}

impl CacheEntry {
    pub fn matches(&self, key: &CacheKey<'_, '_>) -> bool {
        self.blocks.len() == key.blocks.len()
            && self.position == key.position
            && self.root_font_size.to_bits() == key.root_font_size.to_bits()
            && std::ptr::fn_addr_eq(self.applies, key.applies)
            && self.blocks.iter().zip(key.blocks).all(
                |(cached, (priority, block, important, source))| {
                    cached.matches(*priority, block, *important, source)
                },
            )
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
}
