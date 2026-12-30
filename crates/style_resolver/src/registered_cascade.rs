//! On-demand cascade resolver for documents with a non-empty
//! [`css::PropertyRegistry`] (CSS Properties and Values API Level 1 § 2.4;
//! Blink's `StyleCascade` + `CascadeResolver`).
//!
//! When `PropertyRegistry::is_empty()`, `cascade::cascade_as` keeps the zero-
//! overhead fast path untouched. When any `@property` or
//! `CSS.registerProperty()` registration is active, `cascade_as_registered`
//! resolves high-priority standard properties (`font-size`, `FontDescription`
//! metric properties, `line-height`, `color-scheme`) and custom properties on
//! demand on a shared resolution stack so relative-unit dependency cycles
//! (`font-size: var(--em)` where `--em` is a registered `<length>: 2em`,
//! `:root` `rem`/`r*`, `line-height: var(--lh)`, `color-scheme: var(--ld)`)
//! are detected and invalidated per spec.

use std::cell::Cell;
use std::sync::Arc;

use computed_style::{ComputedStyle, StyleVariables, UnitFlags, VariableValue};
use css::UrlContext;
use css::properties::{self, CssWideKeyword, Declaration, LonghandId, Value};
use css::property_registry::{PropertyRegistration, PropertyRegistry, SpecifiedCustomValue};
use css::values::{ComputeContext, ContainerUnitAxes, RareComputeContext, RootFontMetrics};
use css::variables::{
    CustomDeclared, UnparsedValue, VarLookup, has_substitution, substitute_var_lookup,
};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::cascade::{
    ApplyOutcome, Block, CascadeFonts, CascadeOutcome, CascadePriority, Cascaded, Declared,
    ENTRY_HAS_FLOW_RELATIVE, ENTRY_HAS_NON_INHERITED_COLOR_SCHEME, ENTRY_HAS_NON_INHERITED_CUSTOM,
    ENTRY_HAS_NON_INHERITED_EM, ENTRY_HAS_NON_INHERITED_FONT_METRIC, ENTRY_HAS_NON_INHERITED_LH,
    ENTRY_HAS_NON_INHERITED_ROOT_FONT_METRIC, ENTRY_HAS_NON_INHERITED_VIEWPORT, Environment,
    RevertCutoff, RevertCutoffs,
};
use crate::theme;

#[derive(Clone, Copy)]
enum CustomCandidateSource<'a> {
    Declared {
        declared: CustomDeclared<'a>,
        url_context: Option<&'a UrlContext>,
    },
    /// Pre-interpolated value injected from an active animation or transition.
    Animated(Option<&'a VariableValue>),
}

#[derive(Clone, Copy)]
struct CustomCandidate<'a> {
    priority: CascadePriority,
    source: CustomCandidateSource<'a>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HighPriority {
    FontSize = 0,
    FontMetrics = 1,
    LineHeight = 2,
    ColorScheme = 3,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StackItem<'a> {
    HighPriority(HighPriority),
    Custom(&'a str),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HpState {
    Pending,
    Done,
}

#[derive(Clone)]
enum ResolvedCustomProp {
    /// Inherit from `parent.variables` (only for `inherits: true` or
    /// unregistered properties).
    Inherit,
    /// Explicitly guaranteed-invalid (`Some(None)` in the target
    /// `StyleVariables`, overriding any universal `*` initial value).
    GuaranteedInvalid,
    /// Concrete value (`Some(Some(val))` in the target `StyleVariables`).
    Value(VariableValue),
    /// Registered initial value default for `inherits: false` (left absent from
    /// `RareNonInherited::non_inherited_variables` so lookups consult the
    /// registry without copying initial values onto every element).
    InitialDefault,
}

struct CascadeTrackers {
    inherited_viewport_used: Cell<bool>,
    non_inherited_viewport_used: Cell<bool>,
    non_inherited_em_used: Cell<bool>,
    non_inherited_color_scheme_used: Cell<bool>,
    inherited_font_metric_used: Cell<bool>,
    non_inherited_font_metric_used: Cell<bool>,
    non_inherited_lh_used: Cell<bool>,
    inherited_root_font_metric_used: Cell<bool>,
    non_inherited_root_font_metric_used: Cell<bool>,
    container_units_used: Cell<ContainerUnitAxes>,
    needs_font_provider: Cell<bool>,
}

impl Default for CascadeTrackers {
    fn default() -> Self {
        Self {
            inherited_viewport_used: Cell::new(false),
            non_inherited_viewport_used: Cell::new(false),
            non_inherited_em_used: Cell::new(false),
            non_inherited_color_scheme_used: Cell::new(false),
            inherited_font_metric_used: Cell::new(false),
            non_inherited_font_metric_used: Cell::new(false),
            non_inherited_lh_used: Cell::new(false),
            inherited_root_font_metric_used: Cell::new(false),
            non_inherited_root_font_metric_used: Cell::new(false),
            container_units_used: Cell::new(ContainerUnitAxes::NONE),
            needs_font_provider: Cell::new(false),
        }
    }
}

/// Looks up a custom property after Pass 1 custom property resolution has
/// populated `inherited` (`style.variables`) and `non_inherited`
/// (`style.rare.non_inherited_variables`), falling back to `registry`'s
/// registered initial value evaluated against `cx`.
pub(crate) fn lookup_var_after_custom(
    name: &str,
    inherited: &StyleVariables,
    non_inherited: &StyleVariables,
    registry: &PropertyRegistry,
    cx: &ComputeContext<'_>,
) -> VarLookup {
    let reg = registry.get(name);
    let is_inherited = reg.is_none_or(|r| r.inherits);
    let state = if is_inherited {
        inherited.get_state(name)
    } else {
        non_inherited.get_state(name)
    };
    match state {
        Some(Some(val)) => VarLookup::Value(Arc::clone(val.css_text())),
        Some(None) => VarLookup::Invalid,
        None => match reg.and_then(|r| r.compute_initial(cx)) {
            Some(val) => VarLookup::Value(Arc::clone(val.css_text())),
            None => VarLookup::Invalid,
        },
    }
}

/// Cascade driver used when `registry` is non-empty (Blink's `StyleCascade` +
/// `CascadeResolver` for registered custom properties).
#[expect(
    clippy::too_many_arguments,
    reason = "internal cascade driver mirrors cascade_as inputs plus active PropertyRegistry"
)]
pub(crate) fn cascade_as_registered<'a, 'b>(
    blocks: &'a [Block<'b>],
    parent: &'a ComputedStyle,
    is_root: bool,
    env: &'a Environment,
    applies: fn(LonghandId) -> bool,
    animated_font_size: Option<f32>,
    fonts: CascadeFonts<'a>,
    writing_direction: computed_style::WritingDirectionMode,
    registry: &'a PropertyRegistry,
    animated_custom: &'a [animation::AnimatedCustomProperty],
) -> CascadeOutcome {
    let mut candidates: Vec<CustomCandidate<'a>> = Vec::new();
    let mut spans: FxHashMap<&'a str, (usize, usize)> = FxHashMap::default();
    let mut next: Vec<usize> = Vec::new();
    let mut names: Vec<&'a Arc<str>> = Vec::new();

    for (priority, block, important, _) in blocks.iter().rev() {
        if !block.has_custom(*important) {
            continue;
        }
        for (name, value, url_context) in block.custom_declarations_with_url(*important) {
            let idx = candidates.len();
            candidates.push(CustomCandidate {
                priority: *priority,
                source: CustomCandidateSource::Declared {
                    declared: CustomDeclared::new(value),
                    url_context,
                },
            });
            next.push(usize::MAX);
            match spans.entry(&**name) {
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert((idx, idx));
                    names.push(name);
                }
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    let (_, last) = e.get_mut();
                    next[*last] = idx;
                    *last = idx;
                }
            }
        }
    }

    // Splice sampled animated custom property overrides at their cascade origin
    // (`ANIMATION` below author `!important`, or `TRANSITION` above it). Any
    // block candidate with `priority >= ov_priority` stays ahead so author
    // `!important` wins over CSS/Web Animations and a keyframe block's own
    // declarations beat cross-animation overrides during keyframe cascading.
    for ov in animated_custom {
        let ov_priority = if ov.is_transition {
            CascadePriority::TRANSITION
        } else {
            CascadePriority::ANIMATION
        };
        let idx = candidates.len();
        candidates.push(CustomCandidate {
            priority: ov_priority,
            source: CustomCandidateSource::Animated(ov.value.as_ref()),
        });
        next.push(usize::MAX);
        match spans.entry(&*ov.name) {
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert((idx, idx));
                names.push(&ov.name);
            }
            std::collections::hash_map::Entry::Occupied(mut e) => {
                let (first, last) = e.get_mut();
                if candidates[*first].priority < ov_priority {
                    next[idx] = *first;
                    *first = idx;
                } else {
                    let mut prev = *first;
                    while next[prev] != usize::MAX && candidates[next[prev]].priority >= ov_priority
                    {
                        prev = next[prev];
                    }
                    next[idx] = next[prev];
                    next[prev] = idx;
                    if next[idx] == usize::MAX {
                        *last = idx;
                    }
                }
            }
        }
    }

    let has_any_custom = !names.is_empty();
    let has_any_unparsed = blocks.iter().any(|(_, block, ..)| block.has_unparsed());

    let mut state = RegisteredCascade {
        blocks,
        parent,
        is_root,
        env,
        applies,
        animated_font_size,
        fonts,
        registry,
        candidates,
        spans,
        next,
        style: properties::cascade_start(parent),
        seen: Declared::default(),
        hp_state: [HpState::Pending; 4],
        resolved_non_root: env.root_font,
        lh_cached_metrics: None,
        lh_resolved_root: None,
        stack: SmallVec::new(),
        cycle_start: usize::MAX,
        cycle_end: 0,
        done_custom: FxHashMap::default(),
        trackers: CascadeTrackers::default(),
    };

    // High-priority standard properties in CSS Values 4 § 6.1.1 order; each
    // resolves referenced custom properties on demand on the shared stack.
    state.ensure_high_priority(HighPriority::FontSize);
    if is_root
        || has_any_custom
        || has_any_unparsed
        || blocks.iter().any(|(_, b, ..)| b.uses_local_font_metric())
    {
        state.ensure_high_priority(HighPriority::FontMetrics);
        state.ensure_high_priority(HighPriority::LineHeight);
    }
    state.ensure_high_priority(HighPriority::ColorScheme);

    // Resolve all remaining declared custom properties now that high-priority
    // standard properties are finalized.
    for name in &names {
        let _ = state.resolve_custom(name);
    }

    // Materialize inherited and non-inherited custom property maps.
    let mut own_inherited: Option<StyleVariables> = None;
    let mut own_non_inherited = StyleVariables::new();
    for name in &names {
        let Some(resolved) = state.done_custom.get(&***name).cloned() else {
            continue;
        };
        let reg = registry.get(name);
        let is_inherited = reg.is_none_or(|r| r.inherits);
        if is_inherited {
            match resolved {
                ResolvedCustomProp::Inherit | ResolvedCustomProp::InitialDefault => {}
                ResolvedCustomProp::GuaranteedInvalid => {
                    own_inherited
                        .get_or_insert_with(|| parent.variables.clone())
                        .set_value((*name).clone(), None);
                }
                ResolvedCustomProp::Value(val) => {
                    own_inherited
                        .get_or_insert_with(|| parent.variables.clone())
                        .set_value((*name).clone(), Some(val));
                }
            }
        } else {
            match resolved {
                ResolvedCustomProp::InitialDefault | ResolvedCustomProp::Inherit => {}
                ResolvedCustomProp::GuaranteedInvalid => {
                    own_non_inherited.set_value((*name).clone(), None);
                }
                ResolvedCustomProp::Value(val) => {
                    own_non_inherited.set_value((*name).clone(), Some(val));
                }
            }
        }
    }

    // On `:root`, materialize inherited registrations whose initial value
    // depends on `color-scheme` (e.g. `light-dark(...)` or system colors) so
    // descendants with a different `color-scheme` inherit `:root`'s computed
    // color rather than re-evaluating the initial value under their own scheme.
    if is_root {
        for (name, reg) in registry.iter() {
            if reg.inherits
                && reg.initial_uses_color_scheme()
                && !state.done_custom.contains_key(&**name)
                && let Some(val) = state.compute_reg_initial(reg, true)
            {
                own_inherited
                    .get_or_insert_with(|| parent.variables.clone())
                    .set_value(Arc::clone(name), Some(val));
            }
        }
    }

    let RegisteredCascade {
        mut style,
        mut seen,
        resolved_non_root,
        lh_cached_metrics,
        lh_resolved_root,
        trackers,
        ..
    } = state;

    let inherited_vars = own_inherited.as_ref().unwrap_or(&parent.variables);
    let font_metrics = fonts.provider;
    let needs_provider_cell = font_metrics
        .is_none()
        .then_some(&trackers.needs_font_provider);
    let own_font = Arc::clone(&style.font);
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
                    Some((&*own_font, style.line_height)),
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
    let rare_inherited = RareComputeContext {
        root_font: pass2_root_font,
        root_font_source: pass2_root_source,
        root_lh_source: None,
        resolved_root_font: Cell::new(None),
        font_metrics,
        font_for_metrics: Some(&own_font),
        cached_font_metrics: Cell::new(lh_cached_metrics),
        lh_line_height: style.line_height,
        lh_font_for_metrics: Some(&own_font),
        font_metric_used: Some(&trackers.inherited_font_metric_used),
        lh_used: None,
        root_font_metric_used: Some(&trackers.inherited_root_font_metric_used),
        needs_font_provider: needs_provider_cell,
        container_sizes: fonts.container_sizes,
        container_units_used: Some(&trackers.container_units_used),
    };
    let cx_inherited = ComputeContext {
        font_size: style.font.size,
        parent_font_size: parent.font.size,
        root_font_size: pass2_root_font.font_size,
        em_used: None,
        viewport: Some((env.viewport, &trackers.inherited_viewport_used)),
        system_colors: &env.system_colors,
        link_colors: env.link_colors,
        color_scheme: used_color_scheme,
        color_scheme_used: None,
        rare: Some(&rare_inherited),
    };
    let rare_non_inherited = RareComputeContext {
        root_font: pass2_root_font,
        root_font_source: pass2_root_source,
        root_lh_source: None,
        resolved_root_font: Cell::new(None),
        font_metrics,
        font_for_metrics: Some(&own_font),
        cached_font_metrics: Cell::new(lh_cached_metrics),
        lh_line_height: style.line_height,
        lh_font_for_metrics: Some(&own_font),
        font_metric_used: Some(&trackers.non_inherited_font_metric_used),
        lh_used: Some(&trackers.non_inherited_lh_used),
        root_font_metric_used: Some(&trackers.non_inherited_root_font_metric_used),
        needs_font_provider: needs_provider_cell,
        container_sizes: fonts.container_sizes,
        container_units_used: Some(&trackers.container_units_used),
    };
    let cx_non_inherited = ComputeContext {
        font_size: style.font.size,
        parent_font_size: parent.font.size,
        root_font_size: pass2_root_font.font_size,
        em_used: Some(&trackers.non_inherited_em_used),
        viewport: Some((env.viewport, &trackers.non_inherited_viewport_used)),
        system_colors: &env.system_colors,
        link_colors: env.link_colors,
        color_scheme: used_color_scheme,
        color_scheme_used: Some(&trackers.non_inherited_color_scheme_used),
        rare: Some(&rare_non_inherited),
    };

    let mut substituted: Vec<(Arc<UnparsedValue>, Option<Vec<Declaration>>)> = Vec::new();
    let mut flow_relative = false;
    let mut author = theme::AuthorStyled::default();
    let mut cutoffs = RevertCutoffs::default();
    for (priority, block, important, _) in blocks.iter().rev() {
        let is_author = priority.is_author();
        for declaration in block.declarations(*important).rev() {
            let id = declaration.id.physical_for(writing_direction);
            flow_relative |= id != declaration.id;
            let index = id.index();
            if seen.contains(index) || !applies(id) {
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
            match apply_declaration_with_registry(
                &mut style,
                id,
                declaration,
                parent,
                inherited_vars,
                &own_non_inherited,
                registry,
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

    if let Some(own) = own_inherited {
        style.variables = own;
    }
    if !own_non_inherited.is_empty() {
        style.rare_mut().non_inherited_variables = own_non_inherited;
    }
    properties::finish(&mut style, parent);

    let non_inherited_viewport = trackers.non_inherited_viewport_used.get();
    let non_inherited_font_metric = trackers.non_inherited_font_metric_used.get();
    let non_inherited_root_font_metric = trackers.non_inherited_root_font_metric_used.get();
    let mut unit_flags = UnitFlags::NONE;
    if trackers.inherited_viewport_used.get() || non_inherited_viewport {
        unit_flags = unit_flags.union(UnitFlags::VIEWPORT);
    }
    if trackers.inherited_font_metric_used.get() || non_inherited_font_metric {
        unit_flags = unit_flags.union(UnitFlags::FONT_METRIC);
    }
    if trackers.inherited_root_font_metric_used.get() || non_inherited_root_font_metric {
        unit_flags = unit_flags.union(UnitFlags::ROOT_FONT_METRIC);
    }
    let used_container_axes = trackers.container_units_used.get();
    if !used_container_axes.is_empty() {
        unit_flags = unit_flags.union(UnitFlags::CONTAINER_UNITS);
        if let Some(sink) = fonts.container_units_used {
            sink.set(sink.get().union(used_container_axes));
        }
    }
    style.unit_flags = unit_flags;

    let mut deps: u16 = 0;
    if trackers.non_inherited_em_used.get() {
        deps |= ENTRY_HAS_NON_INHERITED_EM;
    }
    if flow_relative {
        deps |= ENTRY_HAS_FLOW_RELATIVE;
    }
    if non_inherited_viewport {
        deps |= ENTRY_HAS_NON_INHERITED_VIEWPORT;
    }
    if trackers.non_inherited_color_scheme_used.get() {
        deps |= ENTRY_HAS_NON_INHERITED_COLOR_SCHEME;
    }
    if non_inherited_font_metric {
        deps |= ENTRY_HAS_NON_INHERITED_FONT_METRIC;
    }
    if trackers.non_inherited_lh_used.get() {
        deps |= ENTRY_HAS_NON_INHERITED_LH;
    }
    if non_inherited_root_font_metric {
        deps |= ENTRY_HAS_NON_INHERITED_ROOT_FONT_METRIC;
    }
    // Disable MPC partial hits only for entries that actually touch custom
    // properties or `var()` under a non-empty registry; plain elements without
    // custom properties or `var()` retain full partial-hit reuse even when the
    // page registers many `@property` rules.
    if has_any_custom || has_any_unparsed || !style.non_inherited_variables().is_empty() {
        deps |= ENTRY_HAS_NON_INHERITED_CUSTOM;
    }

    CascadeOutcome {
        cascaded: Cascaded { style, author },
        deps,
        needs_font_provider: trackers.needs_font_provider.get(),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Pass-2 declaration apply helper mirrors cascade::apply_declaration with registry lookup"
)]
fn apply_declaration_with_registry(
    style: &mut ComputedStyle,
    id: LonghandId,
    declaration: &Declaration,
    parent: &ComputedStyle,
    inherited: &StyleVariables,
    non_inherited: &StyleVariables,
    registry: &PropertyRegistry,
    cx: &ComputeContext<'_>,
    substituted: &mut Vec<(Arc<UnparsedValue>, Option<Vec<Declaration>>)>,
) -> ApplyOutcome {
    match &declaration.value {
        Value::CssWide(kw @ (CssWideKeyword::Revert | CssWideKeyword::RevertLayer)) => {
            return ApplyOutcome::Revert(*kw);
        }
        Value::Unparsed(unparsed) => {
            let i = match substituted
                .iter()
                .position(|(u, _)| Arc::ptr_eq(u, unparsed))
            {
                Some(i) => i,
                None => {
                    let resolved = unparsed.resolve_with_lookup(declaration.id, &mut |name| {
                        lookup_var_after_custom(name, inherited, non_inherited, registry, cx)
                    });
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

struct RegisteredCascade<'a, 'b> {
    blocks: &'a [Block<'b>],
    parent: &'a ComputedStyle,
    is_root: bool,
    env: &'a Environment,
    applies: fn(LonghandId) -> bool,
    animated_font_size: Option<f32>,
    fonts: CascadeFonts<'a>,
    registry: &'a PropertyRegistry,
    candidates: Vec<CustomCandidate<'b>>,
    spans: FxHashMap<&'b str, (usize, usize)>,
    next: Vec<usize>,
    style: ComputedStyle,
    seen: Declared,
    hp_state: [HpState; 4],
    resolved_non_root: RootFontMetrics,
    lh_cached_metrics: Option<css::FontRelativeMetrics>,
    lh_resolved_root: Option<RootFontMetrics>,
    stack: SmallVec<[StackItem<'b>; 8]>,
    cycle_start: usize,
    cycle_end: usize,
    done_custom: FxHashMap<&'b str, ResolvedCustomProp>,
    trackers: CascadeTrackers,
}

impl<'a, 'b> RegisteredCascade<'a, 'b> {
    /// Ensures high-priority property group `kind` has been cascaded. Returns
    /// `false` if `kind` is currently active on the resolution stack (recording
    /// the cycle span), or `true` once `kind` is finalized.
    fn ensure_high_priority(&mut self, kind: HighPriority) -> bool {
        if self.hp_state[kind as usize] == HpState::Done {
            return true;
        }
        if let Some(i) = self
            .stack
            .iter()
            .position(|item| *item == StackItem::HighPriority(kind))
        {
            self.cycle_start = self.cycle_start.min(i);
            self.cycle_end = self.stack.len();
            return false;
        }
        if kind == HighPriority::LineHeight {
            // `line-height` evaluates `em`/`ex`/`cap`/`ch`/`ic` against the
            // element's own `FontDescription` (and `:root` `rem`/`r*`).
            if !self.ensure_high_priority(HighPriority::FontSize)
                || !self.ensure_high_priority(HighPriority::FontMetrics)
            {
                return false;
            }
        }
        let depth = self.stack.len();
        self.stack.push(StackItem::HighPriority(kind));
        match kind {
            HighPriority::FontSize => self.cascade_font_size(),
            HighPriority::FontMetrics => self.cascade_font_metrics(depth),
            HighPriority::LineHeight => self.cascade_line_height(),
            HighPriority::ColorScheme => self.cascade_color_scheme(),
        }
        self.stack.pop();
        let in_cycle = (self.cycle_start..self.cycle_end).contains(&depth);
        if self.cycle_start >= self.stack.len() {
            self.cycle_start = usize::MAX;
            self.cycle_end = 0;
        }
        self.hp_state[kind as usize] = HpState::Done;
        !in_cycle
    }

    fn resolve_unparsed_on_demand(
        &mut self,
        id: LonghandId,
        unparsed: &UnparsedValue,
    ) -> Option<Declaration> {
        let resolved =
            unparsed.resolve_with_lookup(id, &mut |name| self.lookup_var_for_substitution(name))?;
        if unparsed.is_all_shorthand() {
            resolved.into_iter().next()
        } else {
            resolved.into_iter().find(|d| d.id == id)
        }
    }

    fn cascade_font_size(&mut self) {
        if let Some(font_size) = self.animated_font_size {
            if self.style.font.size != font_size {
                self.style.font_mut().size = font_size;
            }
            self.seen.insert(LonghandId::FontSize.index());
            return;
        }
        if !(self.applies)(LonghandId::FontSize) {
            return;
        }
        let mut cutoff: Option<RevertCutoff> = None;
        for (priority, block, important, _) in self.blocks.iter().rev() {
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
                .find(|d| d.id == LonghandId::FontSize)
            else {
                continue;
            };
            match self.apply_hp_declaration(LonghandId::FontSize, declaration, HpContext::Font) {
                ApplyOutcome::Applied => break,
                ApplyOutcome::Revert(kw) => {
                    cutoff = Some(RevertCutoff::combine(cutoff, *priority, kw));
                }
            }
        }
        self.seen.insert(LonghandId::FontSize.index());
    }

    fn cascade_font_metrics(&mut self, depth: usize) {
        let mut cutoffs = RevertCutoffs::default();
        for (priority, block, important, _) in self.blocks.iter().rev() {
            if !block.has_font_metric_prop(*important) {
                continue;
            }
            for declaration in block.declarations(*important).rev() {
                let id = declaration.id;
                if !id.is_font_metric_property() {
                    continue;
                }
                let index = id.index();
                if self.seen.contains(index) || !(self.applies)(id) {
                    continue;
                }
                if !cutoffs.is_empty() && !cutoffs.allows(id, *priority) {
                    continue;
                }
                match self.apply_hp_declaration(id, declaration, HpContext::Font) {
                    ApplyOutcome::Applied => {
                        self.seen.insert(index);
                    }
                    ApplyOutcome::Revert(kw) => {
                        cutoffs.record(id, *priority, kw);
                    }
                }
                // If a cycle closed at this `FontMetrics` frame, clear it so
                // unrelated sibling `font-*` declarations in the same block do
                // not falsely inherit that cycle state.
                if self.cycle_start == depth {
                    self.cycle_start = usize::MAX;
                    self.cycle_end = 0;
                }
            }
        }
        for id in LonghandId::FONT_METRIC_PROPS {
            if (self.applies)(id) {
                self.seen.insert(id.index());
            }
        }
    }

    fn cascade_line_height(&mut self) {
        if !(self.applies)(LonghandId::LineHeight) {
            return;
        }
        let mut cutoff: Option<RevertCutoff> = None;
        for (priority, block, important, _) in self.blocks.iter().rev() {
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
                .find(|d| d.id == LonghandId::LineHeight)
            else {
                continue;
            };
            match self.apply_hp_declaration(
                LonghandId::LineHeight,
                declaration,
                HpContext::LineHeight,
            ) {
                ApplyOutcome::Applied => break,
                ApplyOutcome::Revert(kw) => {
                    cutoff = Some(RevertCutoff::combine(cutoff, *priority, kw));
                }
            }
        }
        self.seen.insert(LonghandId::LineHeight.index());
    }

    fn cascade_color_scheme(&mut self) {
        if !(self.applies)(LonghandId::ColorScheme) {
            return;
        }
        let mut cutoff: Option<RevertCutoff> = None;
        for (priority, block, important, _) in self.blocks.iter().rev() {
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
                .find(|d| d.id == LonghandId::ColorScheme)
            else {
                continue;
            };
            match self.apply_hp_declaration(LonghandId::ColorScheme, declaration, HpContext::Font) {
                ApplyOutcome::Applied => break,
                ApplyOutcome::Revert(kw) => {
                    cutoff = Some(RevertCutoff::combine(cutoff, *priority, kw));
                }
            }
        }
        self.seen.insert(LonghandId::ColorScheme.index());
    }

    fn apply_hp_declaration(
        &mut self,
        id: LonghandId,
        declaration: &Declaration,
        ctx_kind: HpContext,
    ) -> ApplyOutcome {
        let resolved_owned;
        let active_decl = match &declaration.value {
            Value::CssWide(kw @ (CssWideKeyword::Revert | CssWideKeyword::RevertLayer)) => {
                return ApplyOutcome::Revert(*kw);
            }
            Value::Unparsed(unparsed) => {
                let Some(resolved) = self.resolve_unparsed_on_demand(declaration.id, unparsed)
                else {
                    return ApplyOutcome::Applied;
                };
                if let Value::CssWide(kw @ (CssWideKeyword::Revert | CssWideKeyword::RevertLayer)) =
                    resolved.value
                {
                    return ApplyOutcome::Revert(kw);
                }
                resolved_owned = resolved;
                &resolved_owned
            }
            _ => declaration,
        };

        let font_metrics = self.fonts.provider;
        let needs_provider_cell = font_metrics
            .is_none()
            .then_some(&self.trackers.needs_font_provider);
        match ctx_kind {
            HpContext::Font => {
                let stage_a_root_source = if self.is_root {
                    Some((&*self.parent.font, self.parent.line_height))
                } else {
                    self.fonts.root_source
                };
                let rare = RareComputeContext {
                    root_font: self.env.root_font,
                    root_font_source: stage_a_root_source,
                    root_lh_source: None,
                    resolved_root_font: Cell::new(None),
                    font_metrics,
                    font_for_metrics: Some(&self.parent.font),
                    cached_font_metrics: Cell::new(None),
                    lh_line_height: self.parent.line_height,
                    lh_font_for_metrics: Some(&self.parent.font),
                    font_metric_used: Some(&self.trackers.inherited_font_metric_used),
                    lh_used: None,
                    root_font_metric_used: Some(&self.trackers.inherited_root_font_metric_used),
                    needs_font_provider: needs_provider_cell,
                    container_sizes: self.fonts.container_sizes,
                    container_units_used: Some(&self.trackers.container_units_used),
                };
                let cx = ComputeContext {
                    font_size: self.parent.font.size,
                    parent_font_size: self.parent.font.size,
                    root_font_size: self.env.root_font.font_size,
                    em_used: None,
                    viewport: Some((self.env.viewport, &self.trackers.inherited_viewport_used)),
                    system_colors: &self.env.system_colors,
                    link_colors: self.env.link_colors,
                    color_scheme: self.parent.used_color_scheme(),
                    color_scheme_used: None,
                    rare: Some(&rare),
                };
                properties::apply(&mut self.style, id, active_decl, self.parent, &cx);
                if !self.is_root
                    && let Some(resolved_root) = rare.resolved_root_font.get()
                {
                    self.resolved_non_root = resolved_root;
                }
            }
            HpContext::LineHeight => {
                let own_font = Arc::clone(&self.style.font);
                let (lh_root_font, lh_root_source, lh_root_lh_source) = if self.is_root {
                    if font_metrics.is_some() {
                        (
                            RootFontMetrics::unresolved(self.style.font.size),
                            Some((&*own_font, self.style.line_height)),
                            Some((&*self.parent.font, self.parent.line_height)),
                        )
                    } else {
                        let metrics = if Arc::ptr_eq(&self.style.font, &self.parent.font) {
                            self.env.root_font.as_font_relative_metrics()
                        } else {
                            css::FontRelativeMetrics::fallback(self.style.font.size)
                        };
                        (
                            RootFontMetrics {
                                font_size: self.style.font.size,
                                ex: metrics.x_height,
                                cap: metrics.cap_height,
                                ch: metrics.zero_advance,
                                ic: metrics.ideograph_advance,
                                lh: self.env.root_font.lh,
                                resolved: true,
                            },
                            None,
                            None,
                        )
                    }
                } else {
                    (self.resolved_non_root, self.fonts.root_source, None)
                };
                let rare = RareComputeContext {
                    root_font: lh_root_font,
                    root_font_source: lh_root_source,
                    root_lh_source: lh_root_lh_source,
                    resolved_root_font: Cell::new(None),
                    font_metrics,
                    font_for_metrics: Some(&own_font),
                    cached_font_metrics: Cell::new(None),
                    lh_line_height: self.parent.line_height,
                    lh_font_for_metrics: Some(&self.parent.font),
                    font_metric_used: Some(&self.trackers.inherited_font_metric_used),
                    lh_used: None,
                    root_font_metric_used: Some(&self.trackers.inherited_root_font_metric_used),
                    needs_font_provider: needs_provider_cell,
                    container_sizes: self.fonts.container_sizes,
                    container_units_used: Some(&self.trackers.container_units_used),
                };
                let cx = ComputeContext {
                    font_size: self.style.font.size,
                    parent_font_size: self.parent.font.size,
                    root_font_size: lh_root_font.font_size,
                    em_used: None,
                    viewport: Some((self.env.viewport, &self.trackers.inherited_viewport_used)),
                    system_colors: &self.env.system_colors,
                    link_colors: self.env.link_colors,
                    color_scheme: self.parent.used_color_scheme(),
                    color_scheme_used: None,
                    rare: Some(&rare),
                };
                properties::apply(&mut self.style, id, active_decl, self.parent, &cx);
                if let Some(m) = rare.cached_font_metrics.get() {
                    self.lh_cached_metrics = Some(m);
                }
                if let Some(r) = rare.resolved_root_font.get() {
                    self.lh_resolved_root = Some(r);
                }
            }
        }
        ApplyOutcome::Applied
    }

    fn iacvt_outcome(&self, reg: Option<&PropertyRegistration>) -> ResolvedCustomProp {
        match reg {
            Some(reg) if !reg.syntax.is_universal() => {
                if reg.inherits {
                    ResolvedCustomProp::Inherit
                } else {
                    ResolvedCustomProp::InitialDefault
                }
            }
            // Unregistered and universal (`*`) properties become
            // guaranteed-invalid on invalid `var()` or cycle (CSS Variables 1
            // § 3; CSS Properties and Values 1 § 2.4).
            _ => ResolvedCustomProp::GuaranteedInvalid,
        }
    }

    fn compute_specified_value(
        &mut self,
        spec: &SpecifiedCustomValue,
        is_inherited: bool,
    ) -> computed_style::TypedCustomValue {
        let font_metrics = self.fonts.provider;
        let needs_provider_cell = font_metrics
            .is_none()
            .then_some(&self.trackers.needs_font_provider);
        let own_font = Arc::clone(&self.style.font);
        let (root_font, root_source) = if self.is_root {
            if font_metrics.is_some() {
                match self.lh_cached_metrics {
                    Some(metrics) => (
                        RootFontMetrics::from_font(
                            self.style.font.size,
                            self.style.line_height,
                            metrics,
                        ),
                        None,
                    ),
                    None => (
                        RootFontMetrics::unresolved(self.style.font.size),
                        Some((&*own_font, self.style.line_height)),
                    ),
                }
            } else {
                let metrics = if Arc::ptr_eq(&self.style.font, &self.parent.font) {
                    self.env.root_font.as_font_relative_metrics()
                } else {
                    css::FontRelativeMetrics::fallback(self.style.font.size)
                };
                (
                    RootFontMetrics::from_font(
                        self.style.font.size,
                        self.style.line_height,
                        metrics,
                    ),
                    None,
                )
            }
        } else {
            (
                self.lh_resolved_root.unwrap_or(self.resolved_non_root),
                self.fonts.root_source,
            )
        };
        let rare = RareComputeContext {
            root_font,
            root_font_source: root_source,
            root_lh_source: None,
            resolved_root_font: Cell::new(None),
            font_metrics,
            font_for_metrics: Some(&own_font),
            cached_font_metrics: Cell::new(self.lh_cached_metrics),
            lh_line_height: self.style.line_height,
            lh_font_for_metrics: Some(&own_font),
            font_metric_used: Some(if is_inherited {
                &self.trackers.inherited_font_metric_used
            } else {
                &self.trackers.non_inherited_font_metric_used
            }),
            lh_used: (!is_inherited).then_some(&self.trackers.non_inherited_lh_used),
            root_font_metric_used: Some(if is_inherited {
                &self.trackers.inherited_root_font_metric_used
            } else {
                &self.trackers.non_inherited_root_font_metric_used
            }),
            needs_font_provider: needs_provider_cell,
            container_sizes: self.fonts.container_sizes,
            container_units_used: Some(&self.trackers.container_units_used),
        };
        let cx = ComputeContext {
            font_size: self.style.font.size,
            parent_font_size: self.parent.font.size,
            root_font_size: root_font.font_size,
            em_used: (!is_inherited).then_some(&self.trackers.non_inherited_em_used),
            viewport: Some((
                self.env.viewport,
                if is_inherited {
                    &self.trackers.inherited_viewport_used
                } else {
                    &self.trackers.non_inherited_viewport_used
                },
            )),
            system_colors: &self.env.system_colors,
            link_colors: self.env.link_colors,
            color_scheme: self.style.used_color_scheme(),
            color_scheme_used: (!is_inherited)
                .then_some(&self.trackers.non_inherited_color_scheme_used),
            rare: Some(&rare),
        };
        let typed = spec.compute(&cx);
        if let Some(m) = rare.cached_font_metrics.get() {
            self.lh_cached_metrics = Some(m);
        }
        if !self.is_root
            && let Some(r) = rare.resolved_root_font.get()
        {
            self.resolved_non_root = r;
        }
        typed
    }

    fn compute_reg_initial(
        &self,
        reg: &PropertyRegistration,
        is_inherited: bool,
    ) -> Option<VariableValue> {
        let mut cx = ComputeContext::plain(self.style.font.size);
        cx.viewport = Some((
            self.env.viewport,
            if is_inherited {
                &self.trackers.inherited_viewport_used
            } else {
                &self.trackers.non_inherited_viewport_used
            },
        ));
        cx.system_colors = &self.env.system_colors;
        cx.link_colors = self.env.link_colors;
        cx.color_scheme = self.style.used_color_scheme();
        cx.color_scheme_used =
            (!is_inherited).then_some(&self.trackers.non_inherited_color_scheme_used);
        reg.compute_initial(&cx)
    }

    fn compute_parent_reg_initial(&self, reg: &PropertyRegistration) -> Option<VariableValue> {
        let mut cx = ComputeContext::plain(self.parent.font.size);
        cx.viewport = Some((
            self.env.viewport,
            &self.trackers.non_inherited_viewport_used,
        ));
        cx.system_colors = &self.env.system_colors;
        cx.link_colors = self.env.link_colors;
        cx.color_scheme = self.parent.used_color_scheme();
        reg.compute_initial(&cx)
    }

    fn eval_initial(&mut self, reg: Option<&PropertyRegistration>) -> ResolvedCustomProp {
        let Some(reg) = reg else {
            return ResolvedCustomProp::GuaranteedInvalid;
        };
        if !reg.inherits {
            return ResolvedCustomProp::InitialDefault;
        }
        if reg.initial_uses_color_scheme() && !self.ensure_high_priority(HighPriority::ColorScheme)
        {
            return self.iacvt_outcome(Some(reg));
        }
        match self.compute_reg_initial(reg, true) {
            Some(val) => ResolvedCustomProp::Value(val),
            None => ResolvedCustomProp::GuaranteedInvalid,
        }
    }

    fn eval_explicit_inherit(
        &mut self,
        name: &str,
        reg: Option<&PropertyRegistration>,
    ) -> ResolvedCustomProp {
        let Some(reg) = reg.filter(|r| !r.inherits) else {
            return ResolvedCustomProp::Inherit;
        };
        // Explicit `inherit` of a `inherits: false` custom property reads a
        // non-inherited field on `parent`, so exclude this element from MPC
        // reuse just like `properties::apply` does for standard longhands.
        self.style.explicit_inheritance = true;
        match self.parent.rare.non_inherited_variables.get_state(name) {
            Some(Some(val)) => ResolvedCustomProp::Value(val.clone()),
            Some(None) => ResolvedCustomProp::GuaranteedInvalid,
            None => {
                if reg.initial_uses_color_scheme() {
                    match self.compute_parent_reg_initial(reg) {
                        Some(val) => ResolvedCustomProp::Value(val),
                        None => ResolvedCustomProp::GuaranteedInvalid,
                    }
                } else {
                    ResolvedCustomProp::InitialDefault
                }
            }
        }
    }

    fn lookup_reg_initial_for_var(&mut self, reg: &PropertyRegistration) -> VarLookup {
        if reg.initial_uses_color_scheme() && !self.ensure_high_priority(HighPriority::ColorScheme)
        {
            return VarLookup::Cycle;
        }
        match self.compute_reg_initial(reg, reg.inherits) {
            Some(val) => VarLookup::Value(Arc::clone(val.css_text())),
            None => VarLookup::Invalid,
        }
    }

    fn lookup_var_for_substitution(&mut self, name: &str) -> VarLookup {
        if let Some(i) = self
            .stack
            .iter()
            .position(|item| *item == StackItem::Custom(name))
        {
            self.cycle_start = self.cycle_start.min(i);
            self.cycle_end = self.stack.len();
            return VarLookup::Cycle;
        }
        let resolved = self.resolve_custom(name);
        if self.cycle_start < self.stack.len() {
            return VarLookup::Cycle;
        }
        match resolved {
            ResolvedCustomProp::Value(val) => VarLookup::Value(Arc::clone(val.css_text())),
            ResolvedCustomProp::GuaranteedInvalid => VarLookup::Invalid,
            ResolvedCustomProp::Inherit => match self.parent.variables.get_state(name) {
                Some(Some(val)) => VarLookup::Value(Arc::clone(val.css_text())),
                Some(None) => VarLookup::Invalid,
                None => match self.registry.get(name) {
                    Some(reg) => self.lookup_reg_initial_for_var(reg),
                    None => VarLookup::Invalid,
                },
            },
            ResolvedCustomProp::InitialDefault => match self.registry.get(name) {
                Some(reg) => self.lookup_reg_initial_for_var(reg),
                None => VarLookup::Invalid,
            },
        }
    }

    fn resolve_custom(&mut self, name: &str) -> ResolvedCustomProp {
        let reg = self.registry.get(name).map(Arc::as_ref);
        let Some((&name_key, &(first, _))) = self.spans.get_key_value(name) else {
            return if reg.is_none_or(|r| r.inherits) {
                ResolvedCustomProp::Inherit
            } else {
                ResolvedCustomProp::InitialDefault
            };
        };
        if let Some(done) = self.done_custom.get(name_key) {
            return done.clone();
        }
        if let Some(i) = self
            .stack
            .iter()
            .position(|item| *item == StackItem::Custom(name_key))
        {
            self.cycle_start = self.cycle_start.min(i);
            self.cycle_end = self.stack.len();
            return self.iacvt_outcome(reg);
        }

        let depth = self.stack.len();
        self.stack.push(StackItem::Custom(name_key));
        let mut idx = first;
        let mut cutoff: Option<RevertCutoff> = None;
        let mut computed = loop {
            if idx == usize::MAX {
                break if reg.is_none_or(|r| r.inherits) {
                    ResolvedCustomProp::Inherit
                } else {
                    ResolvedCustomProp::InitialDefault
                };
            }
            let cand = self.candidates[idx];
            idx = self.next[idx];
            if let Some(active) = cutoff
                && !active.allows(cand.priority)
            {
                continue;
            }
            let (declared, url_context) = match cand.source {
                CustomCandidateSource::Animated(val) => {
                    break match val {
                        Some(v) => ResolvedCustomProp::Value(v.clone()),
                        None => ResolvedCustomProp::GuaranteedInvalid,
                    };
                }
                CustomCandidateSource::Declared {
                    declared,
                    url_context,
                } => (declared, url_context),
            };
            let value_text: Arc<str> = match declared {
                CustomDeclared::Revert => {
                    cutoff = Some(RevertCutoff::combine(
                        cutoff,
                        cand.priority,
                        CssWideKeyword::Revert,
                    ));
                    continue;
                }
                CustomDeclared::RevertLayer => {
                    cutoff = Some(RevertCutoff::combine(
                        cutoff,
                        cand.priority,
                        CssWideKeyword::RevertLayer,
                    ));
                    continue;
                }
                CustomDeclared::Initial => break self.eval_initial(reg),
                CustomDeclared::Inherit => break self.eval_explicit_inherit(name_key, reg),
                CustomDeclared::Unset => {
                    break if reg.is_none_or(|r| r.inherits) {
                        ResolvedCustomProp::Inherit
                    } else {
                        ResolvedCustomProp::InitialDefault
                    };
                }
                CustomDeclared::Value(raw) if !has_substitution(raw) => Arc::clone(raw),
                CustomDeclared::Value(raw) => {
                    let substituted = substitute_var_lookup(raw, &mut |ref_name| {
                        self.lookup_var_for_substitution(ref_name)
                    });
                    if (self.cycle_start..self.cycle_end).contains(&depth) {
                        break self.iacvt_outcome(reg);
                    }
                    let Some(text) = substituted else {
                        break self.iacvt_outcome(reg);
                    };
                    let text: Arc<str> = Arc::from(text);
                    match CustomDeclared::new(&text) {
                        CustomDeclared::Revert => {
                            cutoff = Some(RevertCutoff::combine(
                                cutoff,
                                cand.priority,
                                CssWideKeyword::Revert,
                            ));
                            continue;
                        }
                        CustomDeclared::RevertLayer => {
                            cutoff = Some(RevertCutoff::combine(
                                cutoff,
                                cand.priority,
                                CssWideKeyword::RevertLayer,
                            ));
                            continue;
                        }
                        CustomDeclared::Initial => break self.eval_initial(reg),
                        CustomDeclared::Inherit => {
                            break self.eval_explicit_inherit(name_key, reg);
                        }
                        CustomDeclared::Unset => {
                            break if reg.is_none_or(|r| r.inherits) {
                                ResolvedCustomProp::Inherit
                            } else {
                                ResolvedCustomProp::InitialDefault
                            };
                        }
                        CustomDeclared::Value(_) => text,
                    }
                }
            };

            if let Some(reg) = reg
                && !reg.syntax.is_universal()
            {
                let Some(mut spec) =
                    SpecifiedCustomValue::parse_for_syntax(&value_text, &reg.syntax)
                else {
                    break self.iacvt_outcome(Some(reg));
                };
                if spec.has_unresolved_urls()
                    && let Some(url_ctx) = url_context
                {
                    spec.resolve_urls(url_ctx);
                }
                if (spec.uses_local_font_size() || (self.is_root && spec.uses_root_font_size()))
                    && !self.ensure_high_priority(HighPriority::FontSize)
                {
                    break self.iacvt_outcome(Some(reg));
                }
                if (spec.uses_local_font_metrics()
                    || (self.is_root && spec.uses_root_font_metrics()))
                    && !self.ensure_high_priority(HighPriority::FontMetrics)
                {
                    break self.iacvt_outcome(Some(reg));
                }
                if (spec.uses_local_line_height() || (self.is_root && spec.uses_root_line_height()))
                    && !self.ensure_high_priority(HighPriority::LineHeight)
                {
                    break self.iacvt_outcome(Some(reg));
                }
                if spec.uses_color_scheme() && !self.ensure_high_priority(HighPriority::ColorScheme)
                {
                    break self.iacvt_outcome(Some(reg));
                }
                if (self.cycle_start..self.cycle_end).contains(&depth) {
                    break self.iacvt_outcome(Some(reg));
                }
                let typed = self.compute_specified_value(&spec, reg.inherits);
                break ResolvedCustomProp::Value(VariableValue::Typed(Arc::new(typed)));
            }

            break ResolvedCustomProp::Value(VariableValue::Raw(value_text));
        };

        self.stack.pop();
        let in_cycle = (self.cycle_start..self.cycle_end).contains(&depth);
        if self.cycle_start >= self.stack.len() {
            self.cycle_start = usize::MAX;
            self.cycle_end = 0;
        }
        if in_cycle {
            computed = self.iacvt_outcome(reg);
        }
        self.done_custom.insert(name_key, computed.clone());
        computed
    }
}

#[derive(Clone, Copy)]
enum HpContext {
    Font,
    LineHeight,
}
