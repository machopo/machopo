//! CSS Container Queries runtime state and evaluator cache
//! (https://drafts.csswg.org/css-conditional-5/#container-queries;
//! Blink's `ContainerQueryEvaluator` and `StyleEngine` container tracking).

use std::cell::Cell;
use std::sync::Arc;

use computed_style::{
    ComputedStyle, ContainerName, ContainerType, Display, FontDescription, LineHeight, TableDisplay,
};
use css::FontMetricsLookup;
use css::container::{ContainerQuery, ContainerQueryList, ContainerQuerySize};
use css::rule_set::RuleSet;
use css::values::{ComputeContext, ContainerUnitAxes, ContainerUnitSizes};
use dom::{Cx, NodeRef, names};
use gfx::NodeId;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use style_resolver::cascade::Environment;

use crate::Mode;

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
    pub(crate) font: Arc<FontDescription>,
    pub(crate) line_height: LineHeight,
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
}

/// Per-container state stored in `StyleEngine::containers` (Blink's
/// `ContainerQueryData` + `ContainerQueryEvaluator`).
pub(crate) struct ContainerState {
    pub(crate) kind: ContainerType,
    pub(crate) name: ContainerName,
    /// Last resolved query size (`None` while awaiting initial layout;
    /// `Some(Ineligible)` when ineligible; `Some(Sized { .. })` when laid out).
    pub(crate) query_size: Option<ContainerQuerySize>,
    pub(crate) font: Arc<FontDescription>,
    pub(crate) line_height: LineHeight,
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
        font: Arc<FontDescription>,
        line_height: LineHeight,
    ) -> Self {
        Self {
            kind,
            name,
            query_size,
            font,
            line_height,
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
            font: Arc::clone(&self.font),
            line_height: self.line_height,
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

/// Selects the innermost matching container index in `stack` (plus optional
/// `self_container` for pseudo-elements) per CSS Conditional 5 § 2.2.
///
/// Returns `Some((index, is_self))` where `is_self` is `true` if
/// `self_container` was selected, else `index` into `stack`.
pub(crate) fn select_container(
    stack: &[ActiveContainer],
    self_container: Option<&ActiveContainer>,
    query: &ContainerQuery,
) -> Option<(usize, bool)> {
    if query.has_unknown_feature() {
        return None;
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
        return Some((stack.len(), true));
    }
    for (idx, entry) in stack.iter().enumerate().rev() {
        if matches_entry(entry) {
            return Some((idx, false));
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

/// Inputs required to evaluate `@container` size feature lengths.
pub(crate) struct EvalContext<'a> {
    pub(crate) env: Environment,
    pub(crate) font_metrics: Option<&'a dyn FontMetricsLookup>,
    pub(crate) root_style: Option<&'a ComputedStyle>,
    pub(crate) viewport_used: &'a mut bool,
    pub(crate) font_metrics_used: &'a mut bool,
    pub(crate) root_font_metrics_used: &'a mut bool,
}

fn evaluate_query_against(
    query: &ContainerQuery,
    entry_size: ContainerQuerySize,
    entry_font: &FontDescription,
    entry_line_height: LineHeight,
    ancestors_above: &[ActiveContainer],
    eval_cx: &mut EvalContext<'_>,
) -> (
    bool,
    bool,
    bool,
    bool,
    ContainerUnitAxes,
    Option<NodeId>,
    Option<NodeId>,
) {
    let vp_cell = Cell::new(false);
    let fm_cell = Cell::new(false);
    let rfm_cell = Cell::new(false);
    let cq_cell = Cell::new(ContainerUnitAxes::NONE);
    let (ancestor_cq_sizes, inline_owner, block_owner) = if query.uses_container_units() {
        resolve_container_unit_sizes(ancestors_above, None)
    } else {
        (ContainerUnitSizes::NONE, None, None)
    };
    let root_font_source = (!eval_cx.env.root_font.resolved)
        .then(|| eval_cx.root_style.map(|rs| (&*rs.font, rs.line_height)))
        .flatten();
    let compute_cx = ComputeContext {
        font_size: entry_font.size,
        parent_font_size: entry_font.size,
        root_font: eval_cx.env.root_font,
        root_font_source,
        root_lh_source: None,
        resolved_root_font: Cell::new(None),
        font_metrics: eval_cx.font_metrics,
        font_for_metrics: Some(entry_font),
        cached_font_metrics: Cell::new(None),
        lh_line_height: entry_line_height,
        lh_font_for_metrics: Some(entry_font),
        em_used: None,
        font_metric_used: Some(&fm_cell),
        lh_used: None,
        root_font_metric_used: Some(&rfm_cell),
        needs_font_provider: None,
        viewport: Some((eval_cx.env.viewport, &vp_cell)),
        container_sizes: ancestor_cq_sizes,
        container_units_used: Some(&cq_cell),
        system_colors: &eval_cx.env.system_colors,
        link_colors: eval_cx.env.link_colors,
        color_scheme: computed_style::UsedColorScheme::Light,
        color_scheme_used: None,
    };
    let result = query.evaluate(entry_size, &compute_cx);
    let vp = vp_cell.get();
    let fm = fm_cell.get();
    let rfm = rfm_cell.get();
    let cq_axes = cq_cell.get();
    *eval_cx.viewport_used |= vp;
    *eval_cx.font_metrics_used |= fm;
    *eval_cx.root_font_metrics_used |= rfm;
    (result, vp, fm, rfm, cq_axes, inline_owner, block_owner)
}

/// Evaluates the full nested `@container` prefix chain for `query_id` in
/// `rule_set` against `stack` (plus optional `self_container`), reading from
/// and populating `containers`'s `evaluator_cache` when `record_cache` is true.
pub(crate) fn evaluate_container_chain(
    rule_set: &RuleSet,
    query_id: u32,
    stack: &[ActiveContainer],
    self_container: Option<&ActiveContainer>,
    containers: &mut FxHashMap<NodeId, ContainerState>,
    record_cache: bool,
    eval_cx: &mut EvalContext<'_>,
) -> bool {
    if stack.is_empty() && self_container.is_none() {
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
            let Some((sel_idx, is_self)) = select_container(stack, self_container, query) else {
                continue;
            };
            let entry = if is_self {
                self_container.expect("is_self implies Some")
            } else {
                &stack[sel_idx]
            };
            let entry_id = entry.id;
            let key = (list_ptr, query_idx);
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
            let ancestors_above = if is_self { stack } else { &stack[..sel_idx] };
            let entry_size = entry.size.unwrap_or(ContainerQuerySize::Ineligible);
            let (result, vp, fm, rfm, cq_axes, inline_owner, block_owner) = evaluate_query_against(
                query,
                entry_size,
                &entry.font,
                entry.line_height,
                ancestors_above,
                eval_cx,
            );
            if record_cache {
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
                    owner_state.referenced_units =
                        owner_state.referenced_units.union(ContainerUnitAxes::BLOCK);
                }
                if let Some(state) = containers.get_mut(&entry_id) {
                    state.evaluator_cache.insert(
                        key,
                        CachedQueryEntry {
                            list: Arc::clone(list),
                            query_idx,
                            result,
                            uses_font_metrics: fm,
                            uses_viewport: vp,
                            uses_root_font_metrics: rfm,
                        },
                    );
                }
            }
            if result {
                any_matched = true;
                break;
            }
        }
        if !any_matched {
            return false;
        }
    }
    true
}

/// Checks whether changing a container's size or font invalidates any cached
/// `@container` query result or referenced `cq*` unit axis (Blink's
/// `ContainerQueryEvaluator::ContainerChanged`).
///
/// Returns `false` when no breakpoint crossed and no referenced `cq*` axis
/// changed, allowing O(1) zero-restyle skip.
pub(crate) fn container_evaluator_changed(
    state: &ContainerState,
    new_size: ContainerQuerySize,
    new_font: &FontDescription,
    new_line_height: LineHeight,
    ancestors_above: &[ActiveContainer],
    eval_cx: &mut EvalContext<'_>,
) -> bool {
    let Some(old_size) = state.query_size else {
        return true;
    };
    let size_changed = !query_size_bits_eq(old_size, new_size);
    let font_changed = *state.font != *new_font || state.line_height != new_line_height;
    if !size_changed && !font_changed {
        return false;
    }
    if size_changed {
        let (old_w, old_h) = match old_size {
            ContainerQuerySize::Ineligible => (None, None),
            ContainerQuerySize::Sized { width, height } => (Some(width), height),
        };
        let (new_w, new_h) = match new_size {
            ContainerQuerySize::Ineligible => (None, None),
            ContainerQuerySize::Sized { width, height } => (Some(width), height),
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
    for cached in state.evaluator_cache.values() {
        let Some(query) = cached.list.queries().get(cached.query_idx) else {
            return true;
        };
        let (next, ..) = evaluate_query_against(
            query,
            new_size,
            new_font,
            new_line_height,
            ancestors_above,
            eval_cx,
        );
        if next != cached.result {
            return true;
        }
    }
    false
}
