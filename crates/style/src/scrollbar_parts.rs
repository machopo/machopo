//! The parts of an element's scrollbars: what its `::-webkit-scrollbar`
//! rules come to.
//!
//! Blink keeps a style of each part and works it out again as the pointer
//! moves (`CustomScrollbar`), which takes its bars off the compositor. Here
//! the compositor draws them, with no styles: what a bar looks like in each
//! situation there is for it is worked out with its element's style, and
//! goes along (`gfx::ScrollbarStyle`).

use std::cell::Cell;
use std::sync::Arc;

use computed_style::{
    BackgroundBox, BackgroundClip, BackgroundImage, ComputedStyle, Display, LengthPercentage,
    MaxSize, Size, UnitFlags, Visibility,
};
use css::rule_set::CascadeLayerMap;
use css::selector::{Impl, PseudoClass, ScrollbarPart, ScrollbarState, scrollbar_part};
use css::stylesheet::Origin;
use css::values::ContainerUnitAxes;
use css::{FontMetricsLookup, RootFontMetrics};
use dom::{LocalToken, NodeId, NodeRef, names};
use gfx::{Color, ScrollbarBarStyle, ScrollbarStyle, ScrollbarThickness, ScrollbarThumbStyle};
use selectors::context::SelectorCaches;
use selectors::matching::{
    MatchingContext, MatchingForInvalidation, MatchingMode, NeedsSelectorFlags,
    QuirksMode as SelectorsQuirksMode, matches_selector,
};
use selectors::parser::{Component, Selector};
use smallvec::SmallVec;
use style_resolver::animation_style::Recascade;
use style_resolver::cascade::{
    Block, BlockSource, Blocks, CascadeFonts, CascadePriority, Environment, all_longhands,
    push_block,
};

use crate::matcher::{MatchContext, MatchMode, MatchSink, NoopSink};
use crate::scope::ScopeActivation;
use crate::selector::{DomMatchElement, DomSink, StyleElement};
use crate::{
    Source, Walk, Which, container, element_is_root, fallback_match_prelude, opaque_in_chain,
    resolve_dom_implicit_root,
};

/// A selector for a part of an element's scrollbars.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScrollbarRule {
    /// Its rule's order in the index, and its own in the rule.
    rule: u32,
    selector: u32,
    /// Where in it its element's compounds begin, in match order.
    element_at: u16,
    /// Which of `SITUATIONS` its part's compound matches.
    situations: u16,
}

impl ScrollbarRule {
    /// `selector`'s, if it is for a part that is drawn, and can match it.
    pub(crate) fn of(selector: &Selector<Impl>, rule: u32, at: u32) -> Option<Self> {
        let (part, components) = scrollbar_part(selector)?;
        let situations = SITUATIONS
            .iter()
            .enumerate()
            .filter(|(_, situation)| {
                situation.part == part
                    && selector
                        .iter_raw_match_order()
                        .take(components)
                        .all(|component| situation.matches(component))
            })
            .fold(0, |mask, (index, _)| mask | bit(index));
        (situations != 0).then_some(Self {
            rule,
            selector: at,
            // A part's compound longer than that is for no page to write.
            element_at: u16::try_from(components).ok()?,
            situations,
        })
    }
}

fn bit(situation: usize) -> u16 {
    u32::try_from(situation)
        .ok()
        .and_then(|situation| 1u16.checked_shl(situation))
        .unwrap_or(0)
}

/// A part of a bar, as a rule's selector may tell it apart.
#[derive(Debug, Clone, Copy)]
struct Situation {
    part: ScrollbarPart,
    /// Which bar's; `None` before there is one.
    vertical: Option<bool>,
    hovered: bool,
    pressed: bool,
}

/// How many of `SITUATIONS` are one bar's.
const PER_BAR: usize = 7;

/// Where in `SITUATIONS` the bar is that there isn't yet: a rule must match
/// it for the page's bars to take the place of the browser's (Blink asks
/// `HasCustomScrollbarStyle` with no bar at hand, which is in no state: a
/// rule for `::-webkit-scrollbar:vertical` alone does nothing, nor does one
/// for `:not(:vertical)`).
const ANY_BAR: usize = PER_BAR * 2;

/// Each one that is drawn, the vertical bar's and then the horizontal's, and
/// `ANY_BAR`. The track is only under the pointer there, and so is what the
/// bar itself fills in its place; how thick a bar is doesn't change with the
/// pointer.
const SITUATIONS: [Situation; ANY_BAR + 1] = {
    const fn of(part: ScrollbarPart, hovered: bool, pressed: bool) -> Situation {
        Situation {
            part,
            vertical: None,
            hovered,
            pressed,
        }
    }
    let one = [
        of(ScrollbarPart::Bar, false, false),
        of(ScrollbarPart::Bar, true, false),
        of(ScrollbarPart::Thumb, false, false),
        of(ScrollbarPart::Thumb, true, false),
        of(ScrollbarPart::Thumb, true, true),
        of(ScrollbarPart::Track, true, false),
        of(ScrollbarPart::TrackPiece, false, false),
    ];
    let mut all = [of(ScrollbarPart::Bar, false, false); ANY_BAR + 1];
    let mut index = 0;
    while index < ANY_BAR {
        all[index] = Situation {
            vertical: Some(index < PER_BAR),
            ..one[index % PER_BAR]
        };
        index += 1;
    }
    all
};

impl Situation {
    /// Whether the part is what `component`, of its own compound, says
    /// (Blink's `SelectorChecker::CheckScrollbarPseudoClass`).
    fn matches(self, component: &Component<Impl>) -> bool {
        let any = |list: &selectors::SelectorList<Impl>| {
            list.slice().iter().any(|selector| {
                selector
                    .iter_raw_match_order()
                    .all(|component| self.matches(component))
            })
        };
        match component {
            Component::PseudoElement(_) | Component::Combinator(_) => true,
            _ if self.vertical.is_none() => false,
            Component::NonTSPseudoClass(class) => self.is(class),
            Component::Is(list) | Component::Where(list) => any(list),
            Component::Negation(list) => !any(list),
            _ => false,
        }
    }

    fn is(self, class: &PseudoClass) -> bool {
        // The track is taken for its piece after the thumb, the longer one
        // until the content is scrolled half way. There are no buttons, which
        // the other parts are asked of.
        let after_thumb = self.part == ScrollbarPart::TrackPiece;
        match class {
            PseudoClass::Hover => self.hovered,
            PseudoClass::Active => self.pressed,
            PseudoClass::Enabled => true,
            PseudoClass::Scrollbar(state) => match state {
                ScrollbarState::Vertical => self.vertical == Some(true),
                ScrollbarState::Horizontal => self.vertical == Some(false),
                ScrollbarState::End | ScrollbarState::Increment | ScrollbarState::SingleButton => {
                    after_thumb
                }
                ScrollbarState::Start
                | ScrollbarState::Decrement
                | ScrollbarState::DoubleButton
                | ScrollbarState::NoButton
                | ScrollbarState::CornerPresent => false,
            },
            _ => false,
        }
    }
}

/// What one bar's rules say of it: `styles`, its `SITUATIONS`', each none if
/// no rule is for it.
fn bar(styles: &[Option<Arc<ComputedStyle>>], vertical: bool) -> ScrollbarBarStyle {
    let [
        shape,
        hovered,
        thumb,
        thumb_hovered,
        thumb_pressed,
        track,
        piece,
    ] = styles
    else {
        return ScrollbarBarStyle::default();
    };
    let thickness = shape
        .as_deref()
        .map_or(ScrollbarThickness::Auto, |shape| thickness(shape, vertical));
    if thickness == ScrollbarThickness::None {
        return ScrollbarBarStyle {
            thickness,
            ..ScrollbarBarStyle::default()
        };
    }
    let painted = |part: &Option<Arc<ComputedStyle>>| {
        part.as_deref().map(background).filter(|color| color.a != 0)
    };
    ScrollbarBarStyle {
        thickness,
        thumb: thumb_style(
            [
                thumb.as_deref(),
                thumb_hovered.as_deref(),
                thumb_pressed.as_deref(),
            ],
            vertical,
        ),
        track: Some(
            painted(piece)
                .or_else(|| painted(track))
                .or_else(|| painted(hovered))
                .unwrap_or(Color::TRANSPARENT),
        ),
    }
}

/// How thick `style`, a bar's, makes it: as wide as it says if it is
/// `vertical`, as high if not.
fn thickness(style: &ComputedStyle, vertical: bool) -> ScrollbarThickness {
    if style.display == Display::None {
        return ScrollbarThickness::None;
    }
    let boxes = &style.box_data;
    let (size, min, max) = if vertical {
        (&boxes.width, &boxes.min_width, &boxes.max_width)
    } else {
        (&boxes.height, &boxes.min_height, &boxes.max_height)
    };
    // A percentage is of nothing.
    let length = |size: &Size| size.resolve(0.0);
    let max = match *max {
        MaxSize::Px(px) => px,
        _ => f32::INFINITY,
    };
    match length(size) {
        None => ScrollbarThickness::Auto,
        Some(px) => {
            let px = px.min(max).max(length(min).unwrap_or(0.0));
            if px > 0.0 {
                ScrollbarThickness::Px(px)
            } else {
                ScrollbarThickness::None
            }
        }
    }
}

/// The thumb, as it is and under the pointer and held by it: nothing to see
/// where no rule is for it, or none fills it. The browser's own (`None`) if
/// it is filled with what isn't read here, an image or a shadow, alone.
fn thumb_style(
    situations: [Option<&ComputedStyle>; 3],
    vertical: bool,
) -> Option<ScrollbarThumbStyle> {
    let fill = |style: Option<&ComputedStyle>| style.map_or(Color::TRANSPARENT, background);
    let [color, hovered, active] = situations.map(fill);
    // What it is like but for its colors doesn't follow the pointer.
    let Some(style) = situations.into_iter().flatten().next() else {
        return Some(ScrollbarThumbStyle::of_color(Color::TRANSPARENT));
    };
    if color.a == 0
        && style.display != Display::None
        && (!style.effects.box_shadow.is_empty()
            || style
                .backgrounds
                .background_image
                .iter()
                .any(|image| *image != BackgroundImage::None))
    {
        return None;
    }
    Some(ScrollbarThumbStyle {
        color,
        hovered,
        active,
        radius: Some(radius(&style.rare.border_radius.top_left.x)),
        inset: inset(style, vertical),
    })
}

/// What `style`, a part's, fills it with.
fn background(style: &ComputedStyle) -> Color {
    if style.display == Display::None || style.visibility != Visibility::Visible {
        return Color::TRANSPARENT;
    }
    style.background_color.resolve_srgb(&style.color)
}

/// How far a thumb of `radius` is rounded, in CSS px. A percentage is of the
/// thumb's size, which changes as the content does: from half of it on, as
/// far as it goes, and none for less.
fn radius(radius: &LengthPercentage) -> f32 {
    if radius.resolve(1.0) >= 0.5 && radius.has_percent() {
        f32::MAX
    } else {
        radius.resolve(0.0).max(0.0)
    }
}

/// How much narrower than its bar `style` makes its thumb: by its border on
/// both sides, where that leaves the background out (`background-clip`) or
/// is drawn itself, which it isn't here.
fn inset(style: &ComputedStyle, vertical: bool) -> f32 {
    let clipped = matches!(
        style.backgrounds.background_clip.last(),
        Some(BackgroundClip::Box(
            BackgroundBox::PaddingBox | BackgroundBox::ContentBox
        ))
    );
    let border = &style.border;
    let sides = if vertical {
        [
            (border.width.left, &border.color.left),
            (border.width.right, &border.color.right),
        ]
    } else {
        [
            (border.width.top, &border.color.top),
            (border.width.bottom, &border.color.bottom),
        ]
    };
    sides
        .into_iter()
        .filter(|(_, color)| clipped || color.resolve_srgb(&style.color).a != 0)
        .map(|(width, _)| width)
        .sum()
}

/// What an element's `::-webkit-scrollbar` rules come to, and the units
/// they use of what may change without the element.
pub(crate) type WebkitScrollbars = (Arc<ScrollbarStyle>, UnitFlags);

/// Has `style` have `scrollbars`. Whether it hadn't.
pub(crate) fn set(style: &mut Arc<ComputedStyle>, scrollbars: Option<WebkitScrollbars>) -> bool {
    let (scrollbars, units) = match scrollbars {
        Some((scrollbars, units)) => (Some(scrollbars), units),
        None => (None, UnitFlags::NONE),
    };
    let rare = &style.rare;
    let changed = rare.webkit_scrollbars != scrollbars || rare.webkit_scrollbar_units != units;
    if changed {
        let rare = Arc::make_mut(style).rare_mut();
        rare.webkit_scrollbars = scrollbars;
        rare.webkit_scrollbar_units = units;
    }
    changed
}

impl<'s, 'a, 'gc> Walk<'s, 'a, 'gc> {
    /// What the `::-webkit-scrollbar` rules `element` matches, of those in
    /// `sources`, come to with `style`, its own: none if it has no
    /// scrollbars, or has them as the standard properties say, or if no rule
    /// is for the bar itself, whatever there is for its parts.
    pub(crate) fn webkit_scrollbars(
        &mut self,
        element: NodeRef<'gc>,
        style: &ComputedStyle,
        sources: &[Source<'s, 'gc>],
        direct_parent: Option<(NodeId, &ComputedStyle)>,
        token: Option<&LocalToken>,
    ) -> Option<WebkitScrollbars> {
        if sources
            .iter()
            .all(|source| source.index.scrollbars.is_empty())
            || style.display == Display::None
            || style.uses_standard_scrollbar_style()
            || !self.may_have_scrollbars(element, style)
        {
            return None;
        }
        let matched = self.matched_scrollbar_rules(element, sources, direct_parent, token);
        if matched
            .iter()
            .all(|(situations, _)| situations & bit(ANY_BAR) == 0)
        {
            return None;
        }

        // The root element's `rem` is its own font's.
        let is_root = element_is_root(self.cx, element);
        let root_env;
        let env = if is_root {
            root_env = Environment {
                root_font: if self.font_metrics.is_some() {
                    RootFontMetrics::unresolved(style.font.size)
                } else {
                    RootFontMetrics::fallback(style.font.size)
                },
                ..self.env
            };
            &root_env
        } else {
            &self.env
        };
        let root_style = if is_root {
            Some(style)
        } else {
            self.root_style.as_deref()
        };
        let (container_sizes, inline_owner, block_owner) =
            container::resolve_container_unit_sizes(&self.active_containers, None);
        let container_units = Cell::new(ContainerUnitAxes::NONE);
        let provider: Option<&dyn FontMetricsLookup> = self.font_metrics;
        // A part inherits from the element, whichever part it is in.
        let cascade = |blocks: &[Block<'_>]| {
            Recascade {
                blocks,
                parent: style,
                layout_parent: style,
                is_root: false,
                env,
                control: None,
                applies: all_longhands,
                shared_parent: None,
                blocking_wheel: false,
                inert: None,
                in_top_layer: false,
                pseudo: None,
                fonts: CascadeFonts {
                    provider,
                    root_source: root_style
                        .filter(|_| !env.root_font.resolved)
                        .map(|root| (&*root.font, root.line_height)),
                    container_sizes,
                    container_units_used: Some(&container_units),
                    property_registry: self.active_property_registry(),
                },
            }
            .cascade(None, None, None)
        };
        let mut units = UnitFlags::NONE;
        let mut styles: [Option<Arc<ComputedStyle>>; ANY_BAR] = Default::default();
        for situation in 0..styles.len() {
            let has = |at: usize, situations: u16| situations & bit(at) != 0;
            // The bar across, or the thumb under the pointer, has the same
            // rules more often than not.
            let same = (0..situation).find(|&before| {
                matched
                    .iter()
                    .all(|(of, _)| has(before, *of) == has(situation, *of))
            });
            styles[situation] = match same {
                Some(same) => styles[same].clone(),
                None => {
                    let blocks: Blocks<'_> = matched
                        .iter()
                        .filter(|(of, _)| has(situation, *of))
                        .map(|(_, block)| *block)
                        .collect();
                    (!blocks.is_empty()).then(|| cascade(&blocks))
                }
            };
            if let Some(style) = &styles[situation] {
                units = units.union(style.unit_flags);
            }
        }
        self.record_container_unit_usage(container_units.get(), inline_owner, block_owner);
        let (vertical, horizontal) = styles.split_at(PER_BAR);
        let scrollbars = ScrollbarStyle {
            vertical: bar(vertical, true),
            horizontal: bar(horizontal, false),
        };
        Some((Arc::new(scrollbars), units))
    }

    /// Whether `element`, of this style, may have scrollbars, or give the
    /// viewport its own, as the root element and `<body>` do, scrollers or
    /// not.
    fn may_have_scrollbars(&self, element: NodeRef<'gc>, style: &ComputedStyle) -> bool {
        style.overflow_x.user_scrollable()
            || style.overflow_y.user_scrollable()
            || element_is_root(self.cx, element)
            || self.cx.qualified_name(element).is_some_and(|name| {
                let name = name.ids();
                name.local == names::local::BODY && name.namespace == names::HTML_NAMESPACE
            })
    }

    /// Has `style`, `element`'s as a worker made it, have what its
    /// `::-webkit-scrollbar` rules come to. Whether it hadn't.
    pub(crate) fn sets_webkit_scrollbars(
        &mut self,
        element: NodeRef<'gc>,
        style: &mut Arc<ComputedStyle>,
        token: &LocalToken,
    ) -> bool {
        if style.rare.webkit_scrollbars.is_none() && !self.may_have_scrollbars(element, style) {
            return false;
        }
        let sources = self.sources(element);
        // (A document with style queries isn't styled by the workers.)
        let scrollbars = self.webkit_scrollbars(element, style, &sources, None, Some(token));
        if let Some((_, units)) = &scrollbars {
            self.viewport_used |= units.has_viewport();
            self.font_metrics_used |= units.has_font_metric();
            self.root_font_metrics_used |= units.has_root_font_metric();
        }
        set(style, scrollbars)
    }

    /// The declarations of the rules for `element`'s scrollbars that it
    /// matches, in cascade order, with the situations each is for.
    fn matched_scrollbar_rules(
        &mut self,
        element: NodeRef<'gc>,
        sources: &[Source<'s, 'gc>],
        direct_parent: Option<(NodeId, &ComputedStyle)>,
        token: Option<&LocalToken>,
    ) -> SmallVec<[(u16, Block<'s>); 8]> {
        let ua_rules = self.ua.set.rules().len();
        let mut matched: SmallVec<[(u16, Block<'s>); 8]> = SmallVec::new();
        for source in sources {
            // What is assigned to a slot, or is a part of a UA shadow tree,
            // matches with no part of a scrollbar after it.
            if !matches!(source.which, Which::Tree | Which::Host) {
                continue;
            }
            // (The UA's sheet has none: its rules would be of another origin.)
            debug_assert!(!std::ptr::eq(source.index, self.ua) || self.ua.scrollbars.is_empty());
            let set = &source.index.set;
            for rule in &source.index.scrollbars {
                let order = rule.rule as usize;
                let Some(proximity) = self.matches_scrollbar_rule(element, source, rule) else {
                    continue;
                };
                if let Some(query) = set.container_query_id(order)
                    && !self.contained(source, query, direct_parent, token)
                {
                    continue;
                }
                let active = &set.rules()[order];
                push_block(
                    |block| matched.push((rule.situations, block)),
                    Origin::Author,
                    source.tree_order,
                    false,
                    CascadeLayerMap::map_layer(source.layer_map, active.local_layer),
                    set.rule_selectors(order).slice()[rule.selector as usize].specificity(),
                    proximity,
                    ua_rules.saturating_add(source.first).saturating_add(order),
                    &active.block,
                    BlockSource::Rule(&active.block),
                );
            }
        }
        matched.sort_by_key(|(_, (priority, ..))| *priority);
        matched
    }

    /// Whether the containers around `element` are as the query `query` of
    /// `source`'s asks.
    fn contained(
        &mut self,
        source: &Source<'s, 'gc>,
        query: u32,
        direct_parent: Option<(NodeId, &ComputedStyle)>,
        token: Option<&LocalToken>,
    ) -> bool {
        container::evaluate_container_chain(
            &source.index.set,
            query,
            &self.active_containers,
            None,
            direct_parent,
            self.containers,
            &mut self.anon_style_cache,
            self.record_container_cache,
            &mut container::EvalContext {
                cx: self.cx,
                token,
                env: &self.env,
                font_metrics: self.font_metrics,
                root_style: self.root_style.as_deref(),
                property_registry: self.property_registry,
                viewport_used: &mut self.viewport_used,
                font_metrics_used: &mut self.font_metrics_used,
                root_font_metrics_used: &mut self.root_font_metrics_used,
            },
        )
    }

    /// How near the scope `rule` matches `element` in is, if it does
    /// (`CascadePriority::proximity`).
    fn matches_scrollbar_rule(
        &mut self,
        element: NodeRef<'gc>,
        source: &Source<'s, 'gc>,
        rule: &ScrollbarRule,
    ) -> Option<u16> {
        let cx = self.cx;
        let set = &source.index.set;
        let scope = set.rule_scope_id(rule.rule as usize);
        let scopes: SmallVec<[ScopeActivation<usize>; 4]> = if scope == 0 {
            SmallVec::new()
        } else if self.selector_flags == NeedsSelectorFlags::Yes {
            let mut sink = DomSink::new(cx, element);
            let scopes = self.scopes_around(element, source, scope, &mut sink);
            sink.flush();
            scopes
        } else {
            self.scopes_around(element, source, scope, &mut NoopSink)
        };
        let (caches, _) = self
            .fallback_caches
            .get_or_insert_with(|| (SelectorCaches::default(), SelectorCaches::default()));
        let mut context = MatchingContext::new(
            MatchingMode::Normal,
            None,
            caches,
            if self.quirks {
                SelectorsQuirksMode::Quirks
            } else {
                SelectorsQuirksMode::NoQuirks
            },
            self.selector_flags,
            MatchingForInvalidation::No,
        );
        context.current_host = source
            .host
            .map(|host| selectors::OpaqueElement::new(host.into_ref()));
        context.featureless = source.which == Which::Host;
        let matched = StyleElement {
            cx,
            node: element,
            serial: self.serial,
            shadow_pseudo: false,
            selection: false,
            #[cfg(debug_assertions)]
            verify_only: false,
        };
        let selector = &set.rule_selectors(rule.rule as usize).slice()[rule.selector as usize];
        let mut matches = |scope_element| {
            context.scope_element = scope_element;
            matches_selector(
                selector,
                usize::from(rule.element_at),
                None,
                &matched,
                &mut context,
            )
        };
        if scope == 0 {
            return matches(None).then_some(CascadePriority::UNSCOPED_PROXIMITY);
        }
        scopes
            .iter()
            .find(|scope| matches(opaque_in_chain(cx, element, scope.root)))
            .map(|scope| CascadePriority::proximity(scope.hops))
    }

    /// The elements `scope`, an `@scope` of `source`'s, is active from
    /// around `element`, the nearest first.
    fn scopes_around<S: MatchSink<DomMatchElement<'a, 'gc>>>(
        &mut self,
        element: NodeRef<'gc>,
        source: &Source<'s, 'gc>,
        scope: u32,
        sink: &mut S,
    ) -> SmallVec<[ScopeActivation<usize>; 4]> {
        let (cx, serial, selector_flags) = (self.cx, self.serial, self.selector_flags);
        let quirks = if self.quirks {
            SelectorsQuirksMode::Quirks
        } else {
            SelectorsQuirksMode::NoQuirks
        };
        let is_host = source.which == Which::Host;
        let roots = source.implicit_roots;
        let mut context = MatchContext {
            is_html_document: self.is_html_document,
            is_quirks: self.quirks,
            has_forced_pseudo_classes: self.has_forced_pseudo_classes,
            mode: MatchMode::Normal,
            current_host: source.host.map(DomMatchElement::node_id_addr),
            featureless: is_host,
            scope_element: None,
            in_scope_prelude: false,
            relative_anchor: None,
            nesting_level: 0,
            subject_id: Some(DomMatchElement::node_id_addr(element)),
            subject_keys: None,
            caches: &mut self.match_caches,
        };
        let fallback_caches = &mut self.fallback_caches;
        let current_host = source
            .host
            .map(|host| selectors::OpaqueElement::new(host.into_ref()));
        self.scope_frame
            .activations(
                DomMatchElement::new(cx, element),
                0,
                is_host,
                source.index,
                scope,
                roots.map_or(0, |roots| roots.as_ptr().addr()),
                |sheet| resolve_dom_implicit_root(cx, roots, sheet),
                &mut context,
                sink,
                |list, candidate, scope, featureless| {
                    fallback_match_prelude(
                        cx,
                        serial,
                        quirks,
                        selector_flags,
                        current_host,
                        fallback_caches,
                        list,
                        candidate.node,
                        scope,
                        featureless,
                    )
                },
            )
            .iter()
            .copied()
            .collect()
    }
}
