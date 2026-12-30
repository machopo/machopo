//! CSS Container Queries runtime state and evaluator cache
//! (https://drafts.csswg.org/css-conditional-5/#container-queries;
//! Blink's `ContainerQueryEvaluator` and `StyleEngine` container tracking).

use std::cell::Cell;
use std::sync::Arc;

use computed_style::{ComputedStyle, ContainerName, ContainerType, Display, TableDisplay};
use css::FontMetricsLookup;
use css::container::{
    ContainerQuery, ContainerQueryList, ContainerQuerySize, ParentStyleLookup, StyleEvalContext,
};
use css::rule_set::RuleSet;
use css::values::{ComputeContext, ContainerUnitAxes, ContainerUnitSizes, RareComputeContext};
use dom::{Cx, LocalToken, NodeKind, NodeRef, names};
use gfx::NodeId;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use style_resolver::cascade::Environment;

use crate::Mode;

/// Single-slot per-parent cache for unnamed pure `style()` container
/// evaluations within one `Walk`, keyed by `(Arc::as_ptr(&list) as usize, query_idx)`
/// and storing `(result, uses_viewport, uses_font_metrics, uses_root_font_metrics)`.
pub(crate) type AnonStyleCache =
    Option<(NodeId, FxHashMap<(usize, usize), (bool, bool, bool, bool)>)>;

/// One ancestor (or self, for pseudo-elements) container currently on the
/// style walk's flat-tree stack.
#[derive(Clone)]
pub(crate) struct ActiveContainer {
    pub(crate) id: NodeId,
    pub(crate) kind: ContainerType,
    pub(crate) name: ContainerName,
    /// `None` for `container-type: normal` with a non-`none` `container-name`;
    /// `Some(ContainerQuerySize::Ineligible)` for size containers without an
    /// eligible principal box; `Some(ContainerQuerySize::Sized { .. })` when
    /// laid out.
    pub(crate) size: Option<ContainerQuerySize>,
    /// Full computed style of this container (carries `font`, `line_height`,
    /// `used_color_scheme()`, `variables`, and `rare.non_inherited_variables`).
    pub(crate) style: Arc<ComputedStyle>,
}

/// Cached evaluation of one `<container-query>` item against a container
/// (Blink's `ContainerQueryEvaluator::Results` entry).
#[derive(Clone)]
pub(crate) struct CachedQueryEntry {
    /// Holds a strong reference to the `ContainerQueryList` so its address in
    /// the cache key cannot suffer pointer-reuse ABA after a `RuleSet` drops.
    pub(crate) list: Arc<ContainerQueryList>,
    pub(crate) query_idx: usize,
    pub(crate) result: bool,
    pub(crate) uses_font_metrics: bool,
    pub(crate) uses_viewport: bool,
    pub(crate) uses_root_font_metrics: bool,
    pub(crate) uses_color_scheme: bool,
    pub(crate) uses_style: bool,
    pub(crate) uses_inherit_keyword: bool,
}

/// Deferred work recorded when pre-layout `recalc_style` (or an outer
/// container's subtree recalc) skips an eligible size container until layout
/// resolves its content-box dimensions.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PendingContainerWalk {
    pub(crate) below_mode: Mode,
    pub(crate) moved: bool,
    pub(crate) changed: bool,
    /// True if the container's own style was computed without running its
    /// pseudo-elements yet.
    pub(crate) own_restyled: bool,
    /// True if all descendants must restyle regardless of evaluator cache
    /// (first layout, `container-type`/`container-name` change, or ancestor
    /// container invalidation).
    pub(crate) force_subtree: bool,
    /// True if a viewport resize occurred while this container was deferred,
    /// so descendants using viewport units (or `cq*` small-viewport fallback)
    /// and nested containers with viewport-dependent queries still update.
    pub(crate) viewport_changed: bool,
    /// True if font metrics changed while this container was deferred.
    pub(crate) font_metrics_changed: bool,
    /// True if this container's flat-tree parent changed style while deferred,
    /// so cached `style(--x: inherit)` / `unset` queries must be re-evaluated.
    pub(crate) inherit_parent_changed: bool,
}

/// Per-container state stored in `StyleEngine::containers` (Blink's
/// `ContainerQueryData` + `ContainerQueryEvaluator`).
pub(crate) struct ContainerState {
    pub(crate) kind: ContainerType,
    pub(crate) name: ContainerName,
    /// Last resolved query size (`None` while awaiting initial layout or for
    /// name-only `container-type: normal` containers; `Some(Ineligible)` when
    /// ineligible; `Some(Sized { .. })` when laid out).
    pub(crate) query_size: Option<ContainerQuerySize>,
    /// Last evaluated computed style of this container.
    pub(crate) style: Arc<ComputedStyle>,
    /// Cached `@container` evaluations keyed by `(Arc::as_ptr(&list) as usize, query_idx)`.
    pub(crate) evaluator_cache: FxHashMap<(usize, usize), CachedQueryEntry>,
    /// Axes of this container referenced by descendant `cq*` units (or inner
    /// `@container` preludes containing `cq*` units).
    pub(crate) referenced_units: ContainerUnitAxes,
    /// Pending deferred walk to execute during `lay_out_box` (or post-layout
    /// safety drain if never laid out).
    pub(crate) pending: Option<PendingContainerWalk>,
}

impl ContainerState {
    pub(crate) fn new(
        kind: ContainerType,
        name: ContainerName,
        query_size: Option<ContainerQuerySize>,
        style: Arc<ComputedStyle>,
    ) -> Self {
        Self {
            kind,
            name,
            query_size,
            style,
            evaluator_cache: FxHashMap::default(),
            referenced_units: ContainerUnitAxes::NONE,
            pending: None,
        }
    }

    #[inline]
    pub(crate) fn is_size_container(&self) -> bool {
        self.kind.is_size_container()
    }

    #[inline]
    pub(crate) fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn clear_cache(&mut self) {
        self.evaluator_cache.clear();
        self.referenced_units = ContainerUnitAxes::NONE;
    }

    pub(crate) fn to_active(&self, id: NodeId) -> ActiveContainer {
        ActiveContainer {
            id,
            kind: self.kind,
            name: self.name.clone(),
            size: if self.kind.is_size_container() {
                Some(self.query_size.unwrap_or(ContainerQuerySize::Ineligible))
            } else {
                None
            },
            style: Arc::clone(&self.style),
        }
    }
}

/// Whether `style` declares any query container property (`container-type !=
/// normal` or `container-name != none`).
#[inline]
pub(crate) fn is_container_style(style: &ComputedStyle) -> bool {
    style.rare.container_type != ContainerType::Normal || !style.rare.container_name.is_none()
}

/// Whether `element` with `style` establishes an eligible size-contained
/// principal box (matches `layout::applied_containment` and CSS Conditional 5).
pub(crate) fn is_eligible_size_container<'gc>(
    cx: &Cx<'_, 'gc>,
    element: NodeRef<'gc>,
    style: &ComputedStyle,
    parent_rendered: bool,
) -> bool {
    if !parent_rendered || !style.rare.container_type.is_size_container() {
        return false;
    }
    if matches!(
        style.display,
        Display::None
            | Display::Contents
            | Display::Inline
            | Display::InlineTable
            | Display::Table(
                TableDisplay::Table
                    | TableDisplay::Row
                    | TableDisplay::RowGroup
                    | TableDisplay::HeaderGroup
                    | TableDisplay::FooterGroup
                    | TableDisplay::Column
                    | TableDisplay::ColumnGroup
                    | TableDisplay::Cell
            )
    ) {
        return false;
    }
    // Inner SVG elements have no CSS layout boxes of their own.
    if let Some(qname) = cx.qualified_name(element)
        && qname.namespace() == names::SVG_NAMESPACE
    {
        let parent_is_svg = cx
            .flat_tree_parent(element)
            .and_then(|p| cx.qualified_name(p))
            .is_some_and(|n| n.namespace() == names::SVG_NAMESPACE);
        if parent_is_svg {
            return false;
        }
    }
    true
}

/// Conservative check for whether a style change on a container element itself
/// could alter its laid-out content-box dimensions or container eligibility.
pub(crate) fn layout_affecting_diff(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    old.display != new.display
        || old.position != new.position
        || old.float != new.float
        || old.clear != new.clear
        || old.overflow_x != new.overflow_x
        || old.overflow_y != new.overflow_y
        || old.box_data != new.box_data
        || old.surround != new.surround
        || old.border != new.border
        || old.flex != new.flex
        || old.rare.container_type != new.rare.container_type
        || old.rare.container_name != new.rare.container_name
        || old.rare.contain != new.rare.contain
        || old.rare.content_visibility != new.rare.content_visibility
        || old.rare.contain_intrinsic_width != new.rare.contain_intrinsic_width
        || old.rare.contain_intrinsic_height != new.rare.contain_intrinsic_height
        || old.rare.aspect_ratio != new.rare.aspect_ratio
        || old.rare.grid_template_columns != new.rare.grid_template_columns
        || old.rare.grid_template_rows != new.rare.grid_template_rows
        || old.rare.grid_auto_columns != new.rare.grid_auto_columns
        || old.rare.grid_auto_rows != new.rare.grid_auto_rows
        || old.rare.grid_auto_flow != new.rare.grid_auto_flow
        || old.rare.grid_column_start != new.rare.grid_column_start
        || old.rare.grid_column_end != new.rare.grid_column_end
        || old.rare.grid_row_start != new.rare.grid_row_start
        || old.rare.grid_row_end != new.rare.grid_row_end
}

#[inline]
pub(crate) fn query_size_bits_eq(a: ContainerQuerySize, b: ContainerQuerySize) -> bool {
    match (a, b) {
        (ContainerQuerySize::Ineligible, ContainerQuerySize::Ineligible) => true,
        (
            ContainerQuerySize::Sized {
                width: wa,
                height: ha,
            },
            ContainerQuerySize::Sized {
                width: wb,
                height: hb,
            },
        ) => wa.to_bits() == wb.to_bits() && ha.map(f32::to_bits) == hb.map(f32::to_bits),
        _ => false,
    }
}

/// Whether any container style field observable by `@container` size/style
/// queries (`font`, `line_height`, `variables`, `non_inherited_variables`, or
/// `used_color_scheme`) changed between `old` and `new`.
#[inline]
pub(crate) fn style_query_inputs_differ(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    if std::ptr::eq(old, new) {
        return false;
    }
    old.font != new.font
        || old.line_height != new.line_height
        || old.variables != new.variables
        || old.rare.non_inherited_variables != new.rare.non_inherited_variables
        || old.used_color_scheme() != new.used_color_scheme()
}

/// Target container chosen by [`select_container`] for one `<container-query>`.
enum SelectedContainer<'a> {
    /// Entry in `stack` or `self_container`, tracked in `StyleEngine::containers`.
    Tracked {
        entry: &'a ActiveContainer,
        ancestors_above: &'a [ActiveContainer],
    },
    /// Direct flat-tree parent (or originating element for pseudo-elements)
    /// selected by an unnamed pure `style()` query.
    DirectStyle {
        id: NodeId,
        style: &'a ComputedStyle,
        ancestors_above: &'a [ActiveContainer],
    },
}

/// Selects the innermost matching container per CSS Conditional 5 § 2.2:
/// - Queries containing `<general-enclosed>` / unknown features fail selection.
/// - Unnamed pure `style()` queries target `direct_style_target` (direct
///   flat-tree parent for elements, originating element for pseudo-elements).
/// - Named and size queries search `self_container` then `stack` inner-to-outer.
fn select_container<'a>(
    stack: &'a [ActiveContainer],
    self_container: Option<&'a ActiveContainer>,
    direct_style_target: Option<(NodeId, &'a ComputedStyle)>,
    query: &ContainerQuery,
) -> Option<SelectedContainer<'a>> {
    if query.has_unknown_feature() {
        return None;
    }
    if query.is_unnamed_pure_style() {
        let (id, style) = direct_style_target?;
        // Ancestor size containers for `cq*` units inside `style(...)` must
        // exclude the queried container itself if it sits on top of `stack`.
        let ancestors_above = if stack.last().is_some_and(|e| e.id == id) {
            &stack[..stack.len().saturating_sub(1)]
        } else {
            stack
        };
        return Some(SelectedContainer::DirectStyle {
            id,
            style,
            ancestors_above,
        });
    }
    let matches_entry = |entry: &ActiveContainer| -> bool {
        if let Some(req_name) = query.name()
            && !entry.name.matches(req_name)
        {
            return false;
        }
        if query.condition().is_none() {
            // Name-only query (`@container foo {}`) matches any container
            // matching the name, including `container-type: normal`.
            return true;
        }
        query.required_axes().matches_type(entry.kind)
    };
    if let Some(sc) = self_container
        && matches_entry(sc)
    {
        return Some(SelectedContainer::Tracked {
            entry: sc,
            ancestors_above: stack,
        });
    }
    for (idx, entry) in stack.iter().enumerate().rev() {
        if matches_entry(entry) {
            return Some(SelectedContainer::Tracked {
                entry,
                ancestors_above: &stack[..idx],
            });
        }
    }
    None
}

/// Resolves the nearest eligible size container dimensions for `cq*` length
/// units along `stack` (plus optional `self_container`), returning both the
/// resolved `ContainerUnitSizes` and the `NodeId` of the container supplying
/// each axis (for `referenced_units` invalidation tracking).
pub(crate) fn resolve_container_unit_sizes(
    stack: &[ActiveContainer],
    self_container: Option<&ActiveContainer>,
) -> (ContainerUnitSizes, Option<NodeId>, Option<NodeId>) {
    let mut inline: Option<(f32, NodeId)> = None;
    let mut block: Option<(f32, NodeId)> = None;
    for entry in self_container.into_iter().chain(stack.iter().rev()) {
        if let Some(ContainerQuerySize::Sized { width, height }) = entry.size {
            if inline.is_none() {
                inline = Some((width, entry.id));
            }
            if block.is_none()
                && let Some(h) = height
            {
                block = Some((h, entry.id));
            }
            if inline.is_some() && block.is_some() {
                break;
            }
        }
    }
    (
        ContainerUnitSizes {
            inline: inline.map(|(w, _)| w),
            block: block.map(|(h, _)| h),
        },
        inline.map(|(_, id)| id),
        block.map(|(_, id)| id),
    )
}

/// Inputs required to evaluate `@container` size and style features.
pub(crate) struct EvalContext<'a, 'b, 'gc> {
    pub(crate) cx: &'a Cx<'b, 'gc>,
    pub(crate) token: Option<&'a LocalToken>,
    pub(crate) env: &'a Environment,
    pub(crate) font_metrics: Option<&'a dyn FontMetricsLookup>,
    pub(crate) root_style: Option<&'a ComputedStyle>,
    pub(crate) property_registry: &'a css::PropertyRegistry,
    pub(crate) viewport_used: &'a mut bool,
    pub(crate) font_metrics_used: &'a mut bool,
    pub(crate) root_font_metrics_used: &'a mut bool,
}

struct QueryEvalResult {
    result: bool,
    uses_viewport: bool,
    uses_font_metrics: bool,
    uses_root_font_metrics: bool,
    uses_color_scheme: bool,
    cq_axes: ContainerUnitAxes,
    inline_owner: Option<NodeId>,
    block_owner: Option<NodeId>,
}

/// Lazily looks up the flat-tree parent element's computed style for a
/// container (`style(--x: inherit)` / `unset`).
fn lookup_container_parent_style<'gc>(
    cx: &Cx<'_, 'gc>,
    token: Option<&LocalToken>,
    container_id: NodeId,
) -> Option<Arc<ComputedStyle>> {
    let token = token?;
    let node = cx.node_by_id(container_id)?;
    let parent = cx.flat_tree_parent(node)?;
    if cx.kind(parent) != NodeKind::Element {
        return None;
    }
    cx.computed_style(parent, token).cloned()
}

fn evaluate_query_against(
    query: &ContainerQuery,
    entry_id: NodeId,
    entry_size: ContainerQuerySize,
    entry_style: &ComputedStyle,
    ancestors_above: &[ActiveContainer],
    eval_cx: &mut EvalContext<'_, '_, '_>,
) -> QueryEvalResult {
    let vp_cell = Cell::new(false);
    let fm_cell = Cell::new(false);
    let rfm_cell = Cell::new(false);
    let cs_cell = Cell::new(false);
    let cq_cell = Cell::new(ContainerUnitAxes::NONE);
    let (ancestor_cq_sizes, inline_owner, block_owner) = if query.uses_container_units() {
        resolve_container_unit_sizes(ancestors_above, None)
    } else {
        (ContainerUnitSizes::NONE, None, None)
    };
    let root_font_source = (!eval_cx.env.root_font.resolved)
        .then(|| eval_cx.root_style.map(|rs| (&*rs.font, rs.line_height)))
        .flatten();
    let root_lh_source = eval_cx.root_style.map(|rs| (&*rs.font, rs.line_height));
    let rare_cx = RareComputeContext {
        root_font: eval_cx.env.root_font,
        root_font_source,
        root_lh_source,
        resolved_root_font: Cell::new(None),
        font_metrics: eval_cx.font_metrics,
        font_for_metrics: Some(&entry_style.font),
        cached_font_metrics: Cell::new(None),
        lh_line_height: entry_style.line_height,
        lh_font_for_metrics: Some(&entry_style.font),
        font_metric_used: Some(&fm_cell),
        lh_used: None,
        root_font_metric_used: Some(&rfm_cell),
        needs_font_provider: None,
        container_sizes: ancestor_cq_sizes,
        container_units_used: Some(&cq_cell),
    };
    let compute_cx = ComputeContext {
        font_size: entry_style.font.size,
        parent_font_size: entry_style.font.size,
        root_font_size: eval_cx.env.root_font.font_size,
        em_used: None,
        viewport: Some((eval_cx.env.viewport, &vp_cell)),
        system_colors: &eval_cx.env.system_colors,
        link_colors: eval_cx.env.link_colors,
        color_scheme: entry_style.used_color_scheme(),
        color_scheme_used: Some(&cs_cell),
        rare: Some(&rare_cx),
    };
    let result = if query.has_style_feature() {
        let cx = eval_cx.cx;
        let token = eval_cx.token;
        let mut parent_lookup = || lookup_container_parent_style(cx, token, entry_id);
        let mut style_cx = StyleEvalContext {
            style: entry_style,
            parent_style: ParentStyleLookup::Lazy(&mut parent_lookup),
            registry: eval_cx.property_registry,
        };
        query.evaluate_with_style(entry_size, &compute_cx, Some(&mut style_cx))
    } else {
        query.evaluate(entry_size, &compute_cx)
    };
    let vp = vp_cell.get();
    let fm = fm_cell.get();
    let rfm = rfm_cell.get();
    let cs = cs_cell.get();
    let cq_axes = cq_cell.get();
    *eval_cx.viewport_used |= vp;
    *eval_cx.font_metrics_used |= fm;
    *eval_cx.root_font_metrics_used |= rfm;
    QueryEvalResult {
        result,
        uses_viewport: vp,
        uses_font_metrics: fm,
        uses_root_font_metrics: rfm,
        uses_color_scheme: cs,
        cq_axes,
        inline_owner,
        block_owner,
    }
}

fn record_cq_axes(
    containers: &mut FxHashMap<NodeId, ContainerState>,
    cq_axes: ContainerUnitAxes,
    inline_owner: Option<NodeId>,
    block_owner: Option<NodeId>,
) {
    if cq_axes.has_inline()
        && let Some(owner) = inline_owner
        && let Some(owner_state) = containers.get_mut(&owner)
    {
        owner_state.referenced_units = owner_state
            .referenced_units
            .union(ContainerUnitAxes::INLINE);
    }
    if cq_axes.has_block()
        && let Some(owner) = block_owner
        && let Some(owner_state) = containers.get_mut(&owner)
    {
        owner_state.referenced_units = owner_state.referenced_units.union(ContainerUnitAxes::BLOCK);
    }
}

/// Evaluates the full nested `@container` prefix chain for `query_id` in
/// `rule_set` against `stack`, optional `self_container`, and optional
/// `direct_style_target`, reading from and populating `containers`'s
/// `evaluator_cache` (and per-walk `anon_cache` for unnamed pure `style()`
/// queries) when `record_cache` is true.
#[expect(
    clippy::too_many_arguments,
    reason = "evaluates nested @container chain with tracked container and anonymous style caches"
)]
pub(crate) fn evaluate_container_chain(
    rule_set: &RuleSet,
    query_id: u32,
    stack: &[ActiveContainer],
    self_container: Option<&ActiveContainer>,
    direct_style_target: Option<(NodeId, &ComputedStyle)>,
    containers: &mut FxHashMap<NodeId, ContainerState>,
    anon_cache: &mut AnonStyleCache,
    record_cache: bool,
    eval_cx: &mut EvalContext<'_, '_, '_>,
) -> bool {
    if stack.is_empty() && self_container.is_none() && direct_style_target.is_none() {
        return false;
    }
    // Collect outer-to-inner chain so outer mismatches short-circuit cleanly.
    let mut chain: SmallVec<[&Arc<ContainerQueryList>; 4]> = SmallVec::new();
    let mut cursor = query_id;
    while cursor != 0 {
        let node = rule_set.container_query_node(cursor);
        chain.push(&node.query);
        cursor = node.parent;
    }
    for list in chain.into_iter().rev() {
        let mut any_matched = false;
        let list_ptr = Arc::as_ptr(list) as usize;
        for (query_idx, query) in list.queries().iter().enumerate() {
            let Some(selected) =
                select_container(stack, self_container, direct_style_target, query)
            else {
                continue;
            };
            let key = (list_ptr, query_idx);
            match selected {
                SelectedContainer::DirectStyle {
                    id,
                    style,
                    ancestors_above,
                } => {
                    let can_use_anon_cache = record_cache && !query.uses_container_units();
                    if can_use_anon_cache
                        && let Some((cached_id, map)) = anon_cache.as_ref()
                        && *cached_id == id
                        && let Some(&(res, vp, fm, rfm)) = map.get(&key)
                    {
                        *eval_cx.viewport_used |= vp;
                        *eval_cx.font_metrics_used |= fm;
                        *eval_cx.root_font_metrics_used |= rfm;
                        if res {
                            any_matched = true;
                            break;
                        }
                        continue;
                    }
                    let eval = evaluate_query_against(
                        query,
                        id,
                        ContainerQuerySize::Ineligible,
                        style,
                        ancestors_above,
                        eval_cx,
                    );
                    if record_cache {
                        record_cq_axes(
                            containers,
                            eval.cq_axes,
                            eval.inline_owner,
                            eval.block_owner,
                        );
                        if can_use_anon_cache {
                            let val = (
                                eval.result,
                                eval.uses_viewport,
                                eval.uses_font_metrics,
                                eval.uses_root_font_metrics,
                            );
                            match anon_cache {
                                Some((cached_id, map)) if *cached_id == id => {
                                    map.insert(key, val);
                                }
                                Some((cached_id, map)) => {
                                    map.clear();
                                    *cached_id = id;
                                    map.insert(key, val);
                                }
                                None => {
                                    let mut map = FxHashMap::default();
                                    map.insert(key, val);
                                    *anon_cache = Some((id, map));
                                }
                            }
                        }
                    }
                    if eval.result {
                        any_matched = true;
                        break;
                    }
                }
                SelectedContainer::Tracked {
                    entry,
                    ancestors_above,
                } => {
                    let entry_id = entry.id;
                    if record_cache
                        && let Some(state) = containers.get(&entry_id)
                        && let Some(cached) = state.evaluator_cache.get(&key)
                    {
                        *eval_cx.viewport_used |= cached.uses_viewport;
                        *eval_cx.font_metrics_used |= cached.uses_font_metrics;
                        *eval_cx.root_font_metrics_used |= cached.uses_root_font_metrics;
                        if cached.result {
                            any_matched = true;
                            break;
                        }
                        continue;
                    }
                    let entry_size = entry.size.unwrap_or(ContainerQuerySize::Ineligible);
                    let eval = evaluate_query_against(
                        query,
                        entry_id,
                        entry_size,
                        &entry.style,
                        ancestors_above,
                        eval_cx,
                    );
                    if record_cache {
                        record_cq_axes(
                            containers,
                            eval.cq_axes,
                            eval.inline_owner,
                            eval.block_owner,
                        );
                        if let Some(state) = containers.get_mut(&entry_id) {
                            state.evaluator_cache.insert(
                                key,
                                CachedQueryEntry {
                                    list: Arc::clone(list),
                                    query_idx,
                                    result: eval.result,
                                    uses_font_metrics: eval.uses_font_metrics,
                                    uses_viewport: eval.uses_viewport,
                                    uses_root_font_metrics: eval.uses_root_font_metrics,
                                    uses_color_scheme: eval.uses_color_scheme,
                                    uses_style: query.has_style_feature(),
                                    uses_inherit_keyword: query.uses_inherit_keyword(),
                                },
                            );
                        }
                    }
                    if eval.result {
                        any_matched = true;
                        break;
                    }
                }
            }
        }
        if !any_matched {
            return false;
        }
    }
    true
}

/// Checks whether changing a container's size, font, style custom properties,
/// color scheme, or parent style invalidates any cached `@container` query
/// result or referenced `cq*` unit axis (Blink's
/// `ContainerQueryEvaluator::ContainerChanged`).
///
/// Returns `false` when no breakpoint or style query flipped and no referenced
/// `cq*` axis changed, allowing O(1) zero-restyle skip.
pub(crate) fn container_evaluator_changed(
    state: &ContainerState,
    container_id: NodeId,
    new_size: Option<ContainerQuerySize>,
    new_style: &ComputedStyle,
    inherit_parent_changed: bool,
    ancestors_above: &[ActiveContainer],
    eval_cx: &mut EvalContext<'_, '_, '_>,
) -> bool {
    if state.is_size_container() && state.query_size.is_none() {
        return true;
    }
    let size_changed = match (state.query_size, new_size) {
        (None, None) => false,
        (Some(old), Some(new)) => !query_size_bits_eq(old, new),
        _ => true,
    };
    let font_changed =
        state.style.font != new_style.font || state.style.line_height != new_style.line_height;
    let vars_changed = state.style.variables != new_style.variables
        || state.style.rare.non_inherited_variables != new_style.rare.non_inherited_variables;
    let color_scheme_changed = state.style.used_color_scheme() != new_style.used_color_scheme();
    let inherit_dirty = inherit_parent_changed
        && state
            .evaluator_cache
            .values()
            .any(|c| c.uses_inherit_keyword);
    if !size_changed && !font_changed && !vars_changed && !color_scheme_changed && !inherit_dirty {
        return false;
    }
    if size_changed {
        let (old_w, old_h) = match state.query_size {
            Some(ContainerQuerySize::Sized { width, height }) => (Some(width), height),
            _ => (None, None),
        };
        let (new_w, new_h) = match new_size {
            Some(ContainerQuerySize::Sized { width, height }) => (Some(width), height),
            _ => (None, None),
        };
        if state.referenced_units.has_inline() && old_w.map(f32::to_bits) != new_w.map(f32::to_bits)
        {
            return true;
        }
        if state.referenced_units.has_block() && old_h.map(f32::to_bits) != new_h.map(f32::to_bits)
        {
            return true;
        }
    }
    let effective_size = new_size.unwrap_or(ContainerQuerySize::Ineligible);
    for cached in state.evaluator_cache.values() {
        let relevant = size_changed
            || font_changed
            || (vars_changed && cached.uses_style)
            || (color_scheme_changed && cached.uses_color_scheme)
            || (inherit_parent_changed && cached.uses_inherit_keyword);
        if !relevant {
            continue;
        }
        let Some(query) = cached.list.queries().get(cached.query_idx) else {
            return true;
        };
        let eval = evaluate_query_against(
            query,
            container_id,
            effective_size,
            new_style,
            ancestors_above,
            eval_cx,
        );
        if eval.result != cached.result {
            return true;
        }
    }
    false
}
