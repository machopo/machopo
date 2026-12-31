//! Cross-process hit-test aggregation and query (`viz::HitTestAggregator` and
//! `viz::HitTestQuery`).
//!
//! During `Display::draw_and_swap`, [`HitTestAggregator::aggregate`] walks the
//! authorized `FrameSinkHierarchy` starting from the display root and flattens
//! each surface's [`HitTestRegionList`] into a pre-order array of
//! [`AggregatedHitTestRegion`]s. The browser UI thread queries that immutable
//! snapshot through [`HitTestQuery`] without locking Viz.

use std::collections::HashSet;
use std::sync::Arc;

use gfx::{PointF, RectF, Transform};
use protocol::viz::{
    AggregatedHitTestRegion, CompositorFrame, FrameSinkId, HitTestFlags,
    MAX_AGGREGATED_HIT_TEST_REGIONS,
};

use crate::surface_aggregator::SurfaceManager;

/// Maximum total entries in one aggregated hit-test snapshot. Keeps memory
/// bounded and prevents `u32` `child_count` overflow even under deep nesting;
/// the browser refuses a longer one from a GPU process.
const MAX_AGGREGATED_REGIONS: usize = MAX_AGGREGATED_HIT_TEST_REGIONS;

/// Projected depth tie-breaking tolerance (in parent physical pixel units)
/// within which coplanar sibling hit-test regions in the same 3D sorting
/// context preserve front-to-back paint order.
const DEPTH_EPS: f64 = 1e-4;

fn valid_dsf(dsf: f32) -> f32 {
    if dsf.is_finite() && dsf > 0.0 {
        dsf
    } else {
        1.0
    }
}

fn point_is_finite(p: PointF) -> bool {
    p.x.is_finite() && p.y.is_finite()
}

fn transform_is_finite(t: Transform) -> bool {
    t.is_finite()
}

/// Flattens per-surface [`protocol::viz::HitTestRegionList`]s held in a
/// [`SurfaceManager`] into a pre-order [`AggregatedHitTestRegion`] snapshot
/// (`viz::HitTestAggregator`).
pub struct HitTestAggregator;

impl HitTestAggregator {
    /// Aggregates hit-test regions starting from `root_sink`.
    ///
    /// Returns both the pre-order aggregated array and the set of authorized
    /// child sinks referenced by any `HitTestRegionList` (including `opacity: 0`
    /// surfaces omitted from render passes, so `Display` still knows to
    /// redraw/re-aggregate when one submits a new frame).
    pub fn aggregate(
        manager: &SurfaceManager,
        root_sink: FrameSinkId,
    ) -> (Vec<AggregatedHitTestRegion>, HashSet<FrameSinkId>) {
        let Some(root_frame) = manager.latest(root_sink) else {
            return (Vec::new(), HashSet::new());
        };
        let (flags, rect) = match &root_frame.hit_test {
            Some(list) => (list.flags, list.bounds),
            None => (
                HitTestFlags::MINE,
                root_frame
                    .root_pass()
                    .map_or(RectF::default(), |p| p.output_rect),
            ),
        };
        let dsf = valid_dsf(root_frame.metadata.device_scale_factor);
        let mut out = vec![AggregatedHitTestRegion {
            frame_sink_id: root_sink,
            flags,
            rect,
            child_count: 0,
            transform: Transform::IDENTITY,
            device_scale_factor: dsf,
            sorting_context_id: 0,
        }];
        let mut embedded = HashSet::new();
        let mut visited = vec![root_sink];
        Self::append_children(
            manager,
            root_sink,
            root_frame,
            dsf,
            0,
            &mut out,
            &mut embedded,
            &mut visited,
        );
        (out, embedded)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "recursive pre-order aggregation threads shared output and cycle state"
    )]
    fn append_children(
        manager: &SurfaceManager,
        parent_sink: FrameSinkId,
        parent_frame: &CompositorFrame,
        parent_dsf: f32,
        parent_index: usize,
        out: &mut Vec<AggregatedHitTestRegion>,
        embedded: &mut HashSet<FrameSinkId>,
        visited: &mut Vec<FrameSinkId>,
    ) {
        let Some(list) = &parent_frame.hit_test else {
            return;
        };
        for region in &list.regions {
            if out.len() >= MAX_AGGREGATED_REGIONS {
                break;
            }
            for id in region.surface_range.surface_ids() {
                if manager.allows_embed(parent_sink, id.frame_sink_id) {
                    embedded.insert(id.frame_sink_id);
                }
            }
            let primary_sink = region.surface_range.end.frame_sink_id;
            let resolved: Option<(FrameSinkId, Option<&CompositorFrame>)> = match manager
                .resolve_surface_range_excluding(parent_sink, region.surface_range, visited)
            {
                Some((child_sink, surface)) => Some((child_sink, Some(surface.frame()))),
                None if manager.allows_embed(parent_sink, primary_sink)
                    && !visited.contains(&primary_sink) =>
                {
                    Some((primary_sink, None))
                }
                None => None,
            };

            let Some((child_sink, child_frame)) = resolved else {
                continue;
            };
            let child_dsf =
                child_frame.map_or(parent_dsf, |f| valid_dsf(f.metadata.device_scale_factor));
            let child_index = out.len();
            out.push(AggregatedHitTestRegion {
                frame_sink_id: child_sink,
                flags: region.flags,
                rect: region.rect,
                child_count: 0,
                transform: region.transform,
                device_scale_factor: child_dsf,
                sorting_context_id: region.sorting_context_id,
            });
            if let Some(child_frame) = child_frame {
                visited.push(child_sink);
                Self::append_children(
                    manager,
                    child_sink,
                    child_frame,
                    child_dsf,
                    child_index,
                    out,
                    embedded,
                    visited,
                );
                visited.pop();
            }
        }
        let descendants = out.len().saturating_sub(parent_index.saturating_add(1));
        if let Some(parent_entry) = out.get_mut(parent_index) {
            parent_entry.child_count = u32::try_from(descendants).unwrap_or(u32::MAX);
        }
    }
}

/// Result of [`HitTestQuery::find_target_for_location`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitTestTarget {
    /// Target `FrameSinkId`, or the parent `FrameSinkId` to query with exact
    /// renderer hit testing when `ask` is true.
    pub frame_sink_id: FrameSinkId,
    /// Coordinates in `frame_sink_id`'s CSS pixel space.
    pub local_css_point: PointF,
    /// When true, `frame_sink_id` cannot be resolved from compositor geometry
    /// alone and the browser must ask `frame_sink_id`'s renderer at
    /// `local_css_point`.
    pub ask: bool,
    /// Affine transform mapping CSS coordinates in the queried subtree root
    /// directly into `frame_sink_id`'s CSS pixel space (usable as a fallback
    /// transform during pointer capture).
    pub tab_css_to_target_css: Transform,
}

/// Browser-side query wrapper over an [`AggregatedHitTestRegion`] snapshot
/// (`viz::HitTestQuery`).
#[derive(Debug, Clone, Default)]
pub struct HitTestQuery {
    regions: Arc<[AggregatedHitTestRegion]>,
}

impl HitTestQuery {
    pub fn new(regions: Arc<[AggregatedHitTestRegion]>) -> Self {
        Self { regions }
    }

    pub fn set_regions(&mut self, regions: Arc<[AggregatedHitTestRegion]>) {
        self.regions = regions;
    }

    pub fn regions(&self) -> &[AggregatedHitTestRegion] {
        &self.regions
    }

    /// Resolves `root_css_point` (in `root_sink`'s CSS pixel space) down the
    /// subtree rooted at `root_sink`.
    ///
    /// Works identically whether the display tree has 3 levels
    /// (`BrowserView -> Tab -> Child`) or 2 levels (headless `Tab -> Child`),
    /// and can also resume from an intermediate OOPIF `B` after an `ASK`
    /// round-trip returns a child point inside `B`.
    pub fn find_target_for_location(
        &self,
        root_sink: FrameSinkId,
        root_css_point: PointF,
    ) -> Option<HitTestTarget> {
        if !point_is_finite(root_css_point) {
            return None;
        }
        let root_index = self
            .regions
            .iter()
            .position(|r| r.frame_sink_id == root_sink)?;
        let root = *self.regions.get(root_index)?;
        let root_dsf = valid_dsf(root.device_scale_factor);
        let root_phys = PointF::new(root_css_point.x * root_dsf, root_css_point.y * root_dsf);
        if !point_is_finite(root_phys) {
            return None;
        }
        let tab_to_root_phys = Transform::scale(f64::from(root_dsf), f64::from(root_dsf));
        self.find_in_subtree(root_index, root_phys, tab_to_root_phys)
    }

    fn find_in_subtree(
        &self,
        node_index: usize,
        cur_phys: PointF,
        tab_to_cur_phys: Transform,
    ) -> Option<HitTestTarget> {
        let node = *self.regions.get(node_index)?;
        let node_dsf = valid_dsf(node.device_scale_factor);
        let children_start = node_index.checked_add(1)?;
        let subtree_len = usize::try_from(node.child_count).ok()?;
        let subtree_end = children_start
            .saturating_add(subtree_len)
            .min(self.regions.len());

        let mut idx = children_start;
        while idx < subtree_end {
            let Some(child) = self.regions.get(idx).copied() else {
                break;
            };
            if child.sorting_context_id != 0 {
                // Evaluate the contiguous run of direct siblings sharing this
                // 3D sorting context and pick the candidate nearest to the
                // camera along the ray through `cur_phys` (preserving earlier
                // front-to-back paint order within `DEPTH_EPS`).
                let ctx = child.sorting_context_id;
                let mut best: Option<(usize, AggregatedHitTestRegion, PointF, f64)> = None;
                while idx < subtree_end {
                    let Some(sibling) = self.regions.get(idx).copied() else {
                        break;
                    };
                    if sibling.sorting_context_id != ctx {
                        break;
                    }
                    let skip = usize::try_from(sibling.child_count).unwrap_or(usize::MAX);
                    let next_idx = idx.saturating_add(1).saturating_add(skip);
                    if sibling.transform.is_invertible()
                        && let Some((child_phys, depth_z)) =
                            sibling.transform.project_point_3d(cur_phys)
                        && depth_z.is_finite()
                        && sibling.rect.contains(child_phys)
                    {
                        let beats_best = match best {
                            None => true,
                            Some((_, _, _, best_depth)) => depth_z > best_depth + DEPTH_EPS,
                        };
                        if beats_best {
                            best = Some((idx, sibling, child_phys, depth_z));
                        }
                    }
                    if next_idx <= idx {
                        idx = subtree_end;
                        break;
                    }
                    idx = next_idx;
                }
                if let Some((win_idx, win_child, win_phys, _)) = best {
                    if win_child.flags.contains(HitTestFlags::ASK) {
                        let inv_dsf = 1.0 / f64::from(node_dsf);
                        let tab_css_to_target_css =
                            Transform::scale(inv_dsf, inv_dsf).then(&tab_to_cur_phys);
                        return Some(HitTestTarget {
                            frame_sink_id: node.frame_sink_id,
                            local_css_point: PointF::new(
                                cur_phys.x / node_dsf,
                                cur_phys.y / node_dsf,
                            ),
                            ask: true,
                            tab_css_to_target_css,
                        });
                    }
                    if let Some(parent_to_child) = win_child.transform.inverse_2d_projection() {
                        let next_tab_to_phys = parent_to_child.then(&tab_to_cur_phys);
                        return self.find_in_subtree(win_idx, win_phys, next_tab_to_phys);
                    }
                }
                continue;
            }
            let skip = usize::try_from(child.child_count).unwrap_or(usize::MAX);
            let next_idx = idx.saturating_add(1).saturating_add(skip);
            if child.transform.is_invertible()
                && let Some(parent_to_child) = child.transform.inverse_2d_projection()
                && let Some(child_phys) = parent_to_child.map_point_2d(cur_phys)
                && child.rect.contains(child_phys)
            {
                if child.flags.contains(HitTestFlags::ASK) {
                    let inv_dsf = 1.0 / f64::from(node_dsf);
                    let tab_css_to_target_css =
                        Transform::scale(inv_dsf, inv_dsf).then(&tab_to_cur_phys);
                    return Some(HitTestTarget {
                        frame_sink_id: node.frame_sink_id,
                        local_css_point: PointF::new(cur_phys.x / node_dsf, cur_phys.y / node_dsf),
                        ask: true,
                        tab_css_to_target_css,
                    });
                }
                let next_tab_to_phys = parent_to_child.then(&tab_to_cur_phys);
                return self.find_in_subtree(idx, child_phys, next_tab_to_phys);
            }
            if next_idx <= idx {
                break;
            }
            idx = next_idx;
        }

        let inv_dsf = 1.0 / f64::from(node_dsf);
        let tab_css_to_target_css = Transform::scale(inv_dsf, inv_dsf).then(&tab_to_cur_phys);
        Some(HitTestTarget {
            frame_sink_id: node.frame_sink_id,
            local_css_point: PointF::new(cur_phys.x / node_dsf, cur_phys.y / node_dsf),
            ask: false,
            tab_css_to_target_css,
        })
    }

    /// Returns the affine transform mapping CSS coordinates in `root_sink`
    /// into `target_sink`'s CSS pixel space (ignoring region clipping bounds,
    /// suitable for pointer capture drags outside the target's rect).
    ///
    /// Returns `None` if `root_sink` or `target_sink` is not present in the
    /// subtree or if any transform along the path is singular.
    pub fn transform_to_target(
        &self,
        root_sink: FrameSinkId,
        target_sink: FrameSinkId,
    ) -> Option<Transform> {
        let root_index = self
            .regions
            .iter()
            .position(|r| r.frame_sink_id == root_sink)?;
        if root_sink == target_sink {
            return Some(Transform::IDENTITY);
        }
        let root = *self.regions.get(root_index)?;
        let root_dsf = valid_dsf(root.device_scale_factor);
        self.find_transform_in_subtree(
            root_index,
            target_sink,
            Transform::scale(f64::from(root_dsf), f64::from(root_dsf)),
        )
    }

    fn find_transform_in_subtree(
        &self,
        node_index: usize,
        target_sink: FrameSinkId,
        tab_to_cur_phys: Transform,
    ) -> Option<Transform> {
        let node = *self.regions.get(node_index)?;
        let children_start = node_index.checked_add(1)?;
        let subtree_len = usize::try_from(node.child_count).ok()?;
        let subtree_end = children_start
            .saturating_add(subtree_len)
            .min(self.regions.len());

        let mut idx = children_start;
        while idx < subtree_end {
            let Some(child) = self.regions.get(idx).copied() else {
                break;
            };
            let skip = usize::try_from(child.child_count).unwrap_or(usize::MAX);
            let next_idx = idx.saturating_add(1).saturating_add(skip);
            if let Some(parent_to_child) = child.transform.inverse_2d_projection() {
                let next_tab_to_phys = parent_to_child.then(&tab_to_cur_phys);
                if transform_is_finite(next_tab_to_phys) {
                    if child.frame_sink_id == target_sink {
                        let inv_dsf = 1.0 / f64::from(valid_dsf(child.device_scale_factor));
                        let css_tx = Transform::scale(inv_dsf, inv_dsf).then(&next_tab_to_phys);
                        return transform_is_finite(css_tx).then_some(css_tx);
                    }
                    if let Some(found) =
                        self.find_transform_in_subtree(idx, target_sink, next_tab_to_phys)
                    {
                        return Some(found);
                    }
                }
            }
            if next_idx <= idx {
                break;
            }
            idx = next_idx;
        }
        None
    }

    /// Maps `root_css_point` (in `root_sink`'s CSS pixel space) directly into
    /// `target_sink`'s CSS pixel space without testing region bounds.
    pub fn transform_point_to_target(
        &self,
        root_sink: FrameSinkId,
        target_sink: FrameSinkId,
        root_css_point: PointF,
    ) -> Option<PointF> {
        if !point_is_finite(root_css_point) {
            return None;
        }
        let tx = self.transform_to_target(root_sink, target_sink)?;
        tx.map_point_2d(root_css_point)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use gfx::{Color, PointF, RectF, Transform};
    use protocol::viz::{
        CompositorFrame, CompositorFrameMetadata, CompositorRenderPass, EmbedToken, FrameSinkId,
        HitTestFlags, HitTestRegion, HitTestRegionList, LocalSurfaceId, RenderPassId,
        SharedQuadState, SurfaceId, SurfaceRange,
    };

    use super::*;

    fn sink(client_id: u32, sink_id: u32) -> FrameSinkId {
        FrameSinkId { client_id, sink_id }
    }

    fn sid(frame_sink_id: FrameSinkId, token: u8) -> SurfaceId {
        SurfaceId {
            frame_sink_id,
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([token; 16]),
            },
        }
    }

    fn frame_with_hit_test(
        dsf: f32,
        size: (f32, f32),
        regions: Option<Vec<HitTestRegion>>,
    ) -> CompositorFrame {
        let area = RectF::new(0.0, 0.0, size.0, size.1);
        CompositorFrame {
            metadata: CompositorFrameMetadata {
                device_scale_factor: dsf,
                frame_token: 1,
                root_background_color: Color::WHITE,
                ..Default::default()
            },
            resource_list: Vec::new(),
            render_pass_list: vec![CompositorRenderPass {
                filters: Vec::new(),
                backdrop_filters: Vec::new(),
                backdrop_filter_bounds: None,
                backdrop_mask: None,
                id: RenderPassId(1),
                output_rect: area,
                damage_rect: area,
                shared_quad_state_list: vec![SharedQuadState::default()],
                quad_list: Vec::new(),
            }],
            hit_test: regions.map(|regions| {
                Box::new(HitTestRegionList {
                    flags: HitTestFlags::MINE,
                    bounds: area,
                    regions,
                })
            }),
        }
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn three_level_window_and_two_level_headless_query_from_tab_root() {
        let browser = sink(0, 1);
        let tab = sink(1, 1);
        let child = sink(2, 1);
        let tab_sid = sid(tab, 0x01);
        let child_sid = sid(child, 0x02);

        let mut manager = SurfaceManager::default();
        manager.register_hierarchy(browser, tab);
        manager.register_hierarchy(tab, child);

        // Browser UI places Tab at physical (0, 100) at DSF 2.0 (chrome height 50 CSS px).
        manager.submit(
            browser,
            LocalSurfaceId::default(),
            frame_with_hit_test(
                2.0,
                (800.0, 600.0),
                Some(vec![HitTestRegion {
                    surface_range: SurfaceRange::single(tab_sid),
                    flags: HitTestFlags::CHILD_SURFACE,
                    rect: RectF::new(0.0, 0.0, 800.0, 500.0),
                    transform: Transform::translate(0.0, 100.0),
                    sorting_context_id: 0,
                }]),
            ),
            HashMap::new(),
        );
        // Tab places Child at physical (40, 60) -> CSS (20, 30) with size 100x80 CSS (200x160 phys).
        manager.submit(
            tab,
            tab_sid.local_surface_id,
            frame_with_hit_test(
                2.0,
                (800.0, 500.0),
                Some(vec![HitTestRegion {
                    surface_range: SurfaceRange::single(child_sid),
                    flags: HitTestFlags::CHILD_SURFACE,
                    rect: RectF::new(0.0, 0.0, 200.0, 160.0),
                    transform: Transform::translate(40.0, 60.0),
                    sorting_context_id: 0,
                }]),
            ),
            HashMap::new(),
        );
        // Leaf child has hit_test: None.
        manager.submit(
            child,
            child_sid.local_surface_id,
            frame_with_hit_test(2.0, (200.0, 160.0), None),
            HashMap::new(),
        );

        // 3-level aggregation from Browser root.
        let (window_regions, embedded) = HitTestAggregator::aggregate(&manager, browser);
        assert_eq!(window_regions.len(), 3);
        assert_eq!(window_regions[0].child_count, 2);
        assert_eq!(window_regions[1].child_count, 1);
        assert_eq!(window_regions[2].child_count, 0);
        assert!(embedded.contains(&tab));
        assert!(embedded.contains(&child));

        // 2-level aggregation from Tab root (headless).
        let (headless_regions, _) = HitTestAggregator::aggregate(&manager, tab);
        assert_eq!(headless_regions.len(), 2);
        assert_eq!(headless_regions[0].child_count, 1);

        // Querying by `tab` CSS coordinates produces identical results in both!
        for regions in [window_regions, headless_regions] {
            let query = HitTestQuery::new(Arc::from(regions));
            // Inside child: tab CSS (35, 50) -> child CSS (15, 20).
            let hit = query
                .find_target_for_location(tab, PointF::new(35.0, 50.0))
                .unwrap();
            assert_eq!(hit.frame_sink_id, child);
            assert!(!hit.ask);
            assert_eq!(hit.local_css_point, PointF::new(15.0, 20.0));
            assert_eq!(
                hit.tab_css_to_target_css
                    .map_point_2d(PointF::new(35.0, 50.0)),
                Some(PointF::new(15.0, 20.0))
            );
            // Outside child: tab CSS (10, 10) -> hits tab itself.
            let miss = query
                .find_target_for_location(tab, PointF::new(10.0, 10.0))
                .unwrap();
            assert_eq!(miss.frame_sink_id, tab);
            assert!(!miss.ask);
            assert_eq!(miss.local_css_point, PointF::new(10.0, 10.0));
            // Pointer capture outside child bounds still maps accurately!
            let dragged = query
                .transform_point_to_target(tab, child, PointF::new(5.0, 10.0))
                .unwrap();
            assert_eq!(dragged, PointF::new(-15.0, -20.0));
        }
    }

    #[test]
    fn deep_nesting_a_b_c_and_same_client_a1_b_a2_and_ask_propagation() {
        let a1 = sink(1, 1);
        let b = sink(2, 1);
        let a2 = sink(1, 2); // Same process/client as a1, distinct sink_id.
        let b_sid = sid(b, 0x10);
        let a2_sid = sid(a2, 0x20);

        let mut manager = SurfaceManager::default();
        manager.register_hierarchy(a1, b);
        manager.register_hierarchy(b, a2);

        // First case: B has ASK = false, A2 inside B has ASK = true.
        manager.submit(
            a1,
            LocalSurfaceId::default(),
            frame_with_hit_test(
                1.0,
                (400.0, 400.0),
                Some(vec![HitTestRegion {
                    surface_range: SurfaceRange::single(b_sid),
                    flags: HitTestFlags::CHILD_SURFACE,
                    rect: RectF::new(0.0, 0.0, 200.0, 200.0),
                    transform: Transform::translate(50.0, 50.0),
                    sorting_context_id: 0,
                }]),
            ),
            HashMap::new(),
        );
        manager.submit(
            b,
            b_sid.local_surface_id,
            frame_with_hit_test(
                1.0,
                (200.0, 200.0),
                Some(vec![HitTestRegion {
                    surface_range: SurfaceRange::single(a2_sid),
                    flags: HitTestFlags::CHILD_SURFACE.union(HitTestFlags::ASK),
                    rect: RectF::new(0.0, 0.0, 80.0, 80.0),
                    transform: Transform::translate(20.0, 30.0),
                    sorting_context_id: 0,
                }]),
            ),
            HashMap::new(),
        );
        manager.submit(
            a2,
            a2_sid.local_surface_id,
            frame_with_hit_test(1.0, (80.0, 80.0), None),
            HashMap::new(),
        );

        let (regions, _) = HitTestAggregator::aggregate(&manager, a1);
        let query = HitTestQuery::new(Arc::from(regions));

        // Point inside A2 (a1 (80, 95) -> b (30, 45) -> a2 (10, 15)) asks B directly!
        let hit = query
            .find_target_for_location(a1, PointF::new(80.0, 95.0))
            .unwrap();
        assert_eq!(hit.frame_sink_id, b);
        assert!(hit.ask);
        assert_eq!(hit.local_css_point, PointF::new(30.0, 45.0));

        // Point inside B outside A2 (a1 (60, 60) -> b (10, 10)) resolves fast to B!
        let b_hit = query
            .find_target_for_location(a1, PointF::new(60.0, 60.0))
            .unwrap();
        assert_eq!(b_hit.frame_sink_id, b);
        assert!(!b_hit.ask);
        assert_eq!(b_hit.local_css_point, PointF::new(10.0, 10.0));

        // Second case: B itself has ASK = true, A2 inside B is clean.
        // Querying from A1 stops at A1 with ASK = true; once A1 replies B at (30, 45),
        // resuming query from B resolves A2 on the fast path!
        manager.submit(
            a1,
            LocalSurfaceId::default(),
            frame_with_hit_test(
                1.0,
                (400.0, 400.0),
                Some(vec![HitTestRegion {
                    surface_range: SurfaceRange::single(b_sid),
                    flags: HitTestFlags::CHILD_SURFACE.union(HitTestFlags::ASK),
                    rect: RectF::new(0.0, 0.0, 200.0, 200.0),
                    transform: Transform::translate(50.0, 50.0),
                    sorting_context_id: 0,
                }]),
            ),
            HashMap::new(),
        );
        manager.submit(
            b,
            b_sid.local_surface_id,
            frame_with_hit_test(
                1.0,
                (200.0, 200.0),
                Some(vec![HitTestRegion {
                    surface_range: SurfaceRange::single(a2_sid),
                    flags: HitTestFlags::CHILD_SURFACE,
                    rect: RectF::new(0.0, 0.0, 80.0, 80.0),
                    transform: Transform::translate(20.0, 30.0),
                    sorting_context_id: 0,
                }]),
            ),
            HashMap::new(),
        );
        let (regions, _) = HitTestAggregator::aggregate(&manager, a1);
        let query = HitTestQuery::new(Arc::from(regions));
        let stop_at_a1 = query
            .find_target_for_location(a1, PointF::new(80.0, 95.0))
            .unwrap();
        assert_eq!(stop_at_a1.frame_sink_id, a1);
        assert!(stop_at_a1.ask);
        assert_eq!(stop_at_a1.local_css_point, PointF::new(80.0, 95.0));

        let resume_at_b = query
            .find_target_for_location(b, PointF::new(30.0, 45.0))
            .unwrap();
        assert_eq!(resume_at_b.frame_sink_id, a2);
        assert!(!resume_at_b.ask);
        assert_eq!(resume_at_b.local_css_point, PointF::new(10.0, 15.0));
    }

    #[test]
    fn rotated_scaled_singular_clipped_and_overlapping_children() {
        let root = sink(1, 1);
        let singular = sink(2, 1);
        let top = sink(3, 1);
        let rotated = sink(4, 1);

        let mut manager = SurfaceManager::default();
        for c in [singular, top, rotated] {
            manager.register_hierarchy(root, c);
        }

        // Rotate 90 degrees CCW (or CW in y-down: (x, y) -> (-y, x)) + scale(2) + translate(100, 100).
        let angle = 90.0_f64;
        let rot_scale = Transform::translate(100.0, 100.0)
            .then(&Transform::rotate(angle))
            .then(&Transform::scale(2.0, 2.0));

        // Front-to-back: singular (skipped safely), top (at x=10..50, y=30..80, top 30px clipped),
        // rotated (underneath).
        manager.submit(
            root,
            LocalSurfaceId::default(),
            frame_with_hit_test(
                1.0,
                (400.0, 400.0),
                Some(vec![
                    HitTestRegion {
                        surface_range: SurfaceRange::single(sid(singular, 1)),
                        flags: HitTestFlags::CHILD_SURFACE,
                        rect: RectF::new(0.0, 0.0, 400.0, 400.0),
                        transform: Transform::scale(0.0, 1.0),
                        sorting_context_id: 0,
                    },
                    HitTestRegion {
                        surface_range: SurfaceRange::single(sid(top, 2)),
                        flags: HitTestFlags::CHILD_SURFACE,
                        rect: RectF::new(0.0, 30.0, 40.0, 50.0),
                        transform: Transform::translate(10.0, 0.0),
                        sorting_context_id: 0,
                    },
                    HitTestRegion {
                        surface_range: SurfaceRange::single(sid(rotated, 3)),
                        flags: HitTestFlags::CHILD_SURFACE,
                        rect: RectF::new(0.0, 0.0, 50.0, 50.0),
                        transform: rot_scale,
                        sorting_context_id: 0,
                    },
                ]),
            ),
            HashMap::new(),
        );

        let (regions, _) = HitTestAggregator::aggregate(&manager, root);
        let query = HitTestQuery::new(Arc::from(regions));

        // Singular matrix returns None for transform_point_to_target and never panics.
        assert_eq!(
            query.transform_point_to_target(root, singular, PointF::new(10.0, 10.0)),
            None
        );

        // Top-left clipped child: y=20 is clipped out, y=40 hits with child y=40.
        let clipped_miss = query
            .find_target_for_location(root, PointF::new(25.0, 20.0))
            .unwrap();
        assert_eq!(clipped_miss.frame_sink_id, root);
        let clipped_hit = query
            .find_target_for_location(root, PointF::new(25.0, 40.0))
            .unwrap();
        assert_eq!(clipped_hit.frame_sink_id, top);
        assert_eq!(clipped_hit.local_css_point, PointF::new(15.0, 40.0));

        // Rotated + scaled child: child point (10, 20) maps to parent point `rot_scale.map_point((10, 20))`.
        let parent_pt = rot_scale.map_point_2d(PointF::new(10.0, 20.0)).unwrap();
        let rot_hit = query.find_target_for_location(root, parent_pt).unwrap();
        assert_eq!(rot_hit.frame_sink_id, rotated);
        assert!(near(rot_hit.local_css_point.x, 10.0));
        assert!(near(rot_hit.local_css_point.y, 20.0));

        // Non-finite query returns None safely.
        assert_eq!(
            query.find_target_for_location(root, PointF::new(f32::NAN, 10.0)),
            None
        );
    }

    #[test]
    fn hierarchy_authorization_embed_token_fallback_and_cycle_protection() {
        let a = sink(1, 1);
        let b = sink(2, 1);
        let c = sink(3, 1);
        let unauth = sink(9, 1);
        let b_sid = sid(b, 0xaa);
        let b_stale_sid = sid(b, 0xbb);
        let c_sid = sid(c, 0xcc);

        let mut manager = SurfaceManager::default();
        manager.register_hierarchy(a, b);
        manager.register_hierarchy(a, c);
        manager.register_hierarchy(b, a); // Deliberate cycle A -> B -> A.

        // A embeds: unauth (not registered -> dropped), b with fallback c.
        manager.submit(
            a,
            LocalSurfaceId::default(),
            frame_with_hit_test(
                1.0,
                (200.0, 200.0),
                Some(vec![
                    HitTestRegion {
                        surface_range: SurfaceRange::single(sid(unauth, 1)),
                        flags: HitTestFlags::CHILD_SURFACE,
                        rect: RectF::new(0.0, 0.0, 200.0, 200.0),
                        transform: Transform::IDENTITY,
                        sorting_context_id: 0,
                    },
                    HitTestRegion {
                        surface_range: SurfaceRange::new(Some(c_sid), b_sid),
                        flags: HitTestFlags::CHILD_SURFACE,
                        rect: RectF::new(0.0, 0.0, 100.0, 100.0),
                        transform: Transform::translate(10.0, 10.0),
                        sorting_context_id: 0,
                    },
                ]),
            ),
            HashMap::new(),
        );
        // B has only a frame with a STALE embed token, while fallback C has a matching frame.
        manager.submit(
            b,
            b_stale_sid.local_surface_id,
            frame_with_hit_test(
                1.0,
                (100.0, 100.0),
                Some(vec![HitTestRegion {
                    surface_range: SurfaceRange::single(sid(a, 0x00)),
                    flags: HitTestFlags::CHILD_SURFACE,
                    rect: RectF::new(0.0, 0.0, 100.0, 100.0),
                    transform: Transform::IDENTITY,
                    sorting_context_id: 0,
                }]),
            ),
            HashMap::new(),
        );
        manager.submit(
            c,
            c_sid.local_surface_id,
            frame_with_hit_test(1.0, (100.0, 100.0), None),
            HashMap::new(),
        );

        let (regions, _) = HitTestAggregator::aggregate(&manager, a);
        // Unauthorized sink omitted; stale B falls back to C!
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].frame_sink_id, a);
        assert_eq!(regions[1].frame_sink_id, c);

        // Once B submits with matching embed_token (and embeds A back in a cycle!),
        // B replaces fallback C and the cycle B -> A is cleanly broken without looping.
        manager.submit(
            b,
            b_sid.local_surface_id,
            frame_with_hit_test(
                1.0,
                (100.0, 100.0),
                Some(vec![HitTestRegion {
                    surface_range: SurfaceRange::single(sid(a, 0x00)),
                    flags: HitTestFlags::CHILD_SURFACE,
                    rect: RectF::new(0.0, 0.0, 100.0, 100.0),
                    transform: Transform::IDENTITY,
                    sorting_context_id: 0,
                }]),
            ),
            HashMap::new(),
        );
        let (regions, _) = HitTestAggregator::aggregate(&manager, a);
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].frame_sink_id, a);
        assert_eq!(regions[1].frame_sink_id, b);
        assert_eq!(regions[1].child_count, 0);
    }

    #[test]
    fn hit_test_resolves_same_allocation_surface_range_consistently() {
        let browser = sink(0, 1);
        let tab = sink(1, 1);
        let child_a = sink(2, 1);
        let child_b = sink(3, 1);
        let tab_sid = |seq| SurfaceId {
            frame_sink_id: tab,
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: seq,
                child_sequence_number: 0,
                embed_token: EmbedToken([0x11; 16]),
            },
        };
        let child_a_sid = sid(child_a, 0xaa);
        let child_b_sid = sid(child_b, 0xbb);

        let mut manager = SurfaceManager::default();
        manager.register_hierarchy(browser, tab);
        manager.register_hierarchy(tab, child_a);
        manager.register_hierarchy(tab, child_b);

        manager.submit(
            child_a,
            child_a_sid.local_surface_id,
            frame_with_hit_test(1.0, (100.0, 100.0), None),
            HashMap::new(),
        );
        manager.submit(
            child_b,
            child_b_sid.local_surface_id,
            frame_with_hit_test(1.0, (100.0, 100.0), None),
            HashMap::new(),
        );
        // Tab version 1 embeds child_a; version 2 embeds child_b.
        manager.submit(
            tab,
            tab_sid(1).local_surface_id,
            frame_with_hit_test(
                1.0,
                (100.0, 100.0),
                Some(vec![HitTestRegion {
                    surface_range: SurfaceRange::single(child_a_sid),
                    flags: HitTestFlags::CHILD_SURFACE,
                    rect: RectF::new(0.0, 0.0, 100.0, 100.0),
                    transform: Transform::IDENTITY,
                    sorting_context_id: 0,
                }]),
            ),
            HashMap::new(),
        );
        manager.submit(
            tab,
            tab_sid(2).local_surface_id,
            frame_with_hit_test(
                1.0,
                (100.0, 100.0),
                Some(vec![HitTestRegion {
                    surface_range: SurfaceRange::single(child_b_sid),
                    flags: HitTestFlags::CHILD_SURFACE,
                    rect: RectF::new(0.0, 0.0, 100.0, 100.0),
                    transform: Transform::IDENTITY,
                    sorting_context_id: 0,
                }]),
            ),
            HashMap::new(),
        );

        let embed_range = |manager: &mut SurfaceManager, range: SurfaceRange| {
            manager.submit(
                browser,
                LocalSurfaceId::default(),
                frame_with_hit_test(
                    1.0,
                    (100.0, 100.0),
                    Some(vec![HitTestRegion {
                        surface_range: range,
                        flags: HitTestFlags::CHILD_SURFACE,
                        rect: RectF::new(0.0, 0.0, 100.0, 100.0),
                        transform: Transform::IDENTITY,
                        sorting_context_id: 0,
                    }]),
                ),
                HashMap::new(),
            );
            let (regions, _) = HitTestAggregator::aggregate(manager, browser);
            HitTestQuery::new(Arc::from(regions))
                .find_target_for_location(browser, PointF::new(50.0, 50.0))
                .unwrap()
                .frame_sink_id
        };

        // Exact [1..=1] hits child_a from version 1 even though version 2 is active.
        assert_eq!(
            embed_range(
                &mut manager,
                SurfaceRange::new(Some(tab_sid(1)), tab_sid(1))
            ),
            child_a
        );
        // Range [1..=3] falls back to version 2 (newest <= 3) and hits child_b.
        assert_eq!(
            embed_range(
                &mut manager,
                SurfaceRange::new(Some(tab_sid(1)), tab_sid(3))
            ),
            child_b
        );
        // Exact single(3) has no version 3 yet: emits authorized leaf `tab`, never downgrading to child_b.
        assert_eq!(
            embed_range(&mut manager, SurfaceRange::single(tab_sid(3))),
            tab
        );
    }

    #[test]
    fn perspective_3d_rotate_y_and_scale_z_zero_oopif_hit_testing() {
        let tab = sink(1, 1);
        let persp_child = sink(2, 1);
        let ortho_rot_child = sink(3, 1);
        let flat_z_child = sink(4, 1);
        let grandchild = sink(5, 1);

        let mut manager = SurfaceManager::default();
        manager.register_hierarchy(tab, persp_child);
        manager.register_hierarchy(tab, ortho_rot_child);
        manager.register_hierarchy(tab, flat_z_child);
        manager.register_hierarchy(persp_child, grandchild);

        // Perspective-tilted child at (100, 100) with perspective(400) * rotateY(45deg).
        let persp_tx = Transform::translate(100.0, 100.0)
            .then(&Transform::perspective(400.0))
            .then(&Transform::rotate_y(45.0));
        // Orthographic rotateY(60deg): foreshortens X by 0.5; naive 4x4 inverse would err by 4x.
        let ortho_tx = Transform::translate(250.0, 100.0).then(&Transform::rotate_y(60.0));
        // Singular in Z (`scaleZ(0)`) still hits on z = 0.
        let flat_z_tx = Transform::translate(10.0, 260.0).then(&Transform::scale_3d(1.0, 1.0, 0.0));

        manager.submit(
            tab,
            LocalSurfaceId::default(),
            frame_with_hit_test(
                1.0,
                (500.0, 500.0),
                Some(vec![
                    HitTestRegion {
                        surface_range: SurfaceRange::single(sid(persp_child, 1)),
                        flags: HitTestFlags::CHILD_SURFACE,
                        rect: RectF::new(0.0, 0.0, 100.0, 100.0),
                        transform: persp_tx,
                        sorting_context_id: 0,
                    },
                    HitTestRegion {
                        surface_range: SurfaceRange::single(sid(ortho_rot_child, 2)),
                        flags: HitTestFlags::CHILD_SURFACE,
                        rect: RectF::new(0.0, 0.0, 100.0, 100.0),
                        transform: ortho_tx,
                        sorting_context_id: 0,
                    },
                    HitTestRegion {
                        surface_range: SurfaceRange::single(sid(flat_z_child, 3)),
                        flags: HitTestFlags::CHILD_SURFACE,
                        rect: RectF::new(0.0, 0.0, 80.0, 80.0),
                        transform: flat_z_tx,
                        sorting_context_id: 0,
                    },
                ]),
            ),
            HashMap::new(),
        );
        manager.submit(
            persp_child,
            sid(persp_child, 1).local_surface_id,
            frame_with_hit_test(
                1.0,
                (100.0, 100.0),
                Some(vec![HitTestRegion {
                    surface_range: SurfaceRange::single(sid(grandchild, 4)),
                    flags: HitTestFlags::CHILD_SURFACE,
                    rect: RectF::new(0.0, 0.0, 40.0, 40.0),
                    transform: Transform::translate(30.0, 20.0),
                    sorting_context_id: 0,
                }]),
            ),
            HashMap::new(),
        );
        manager.submit(
            grandchild,
            sid(grandchild, 4).local_surface_id,
            frame_with_hit_test(1.0, (40.0, 40.0), None),
            HashMap::new(),
        );
        manager.submit(
            ortho_rot_child,
            sid(ortho_rot_child, 2).local_surface_id,
            frame_with_hit_test(1.0, (100.0, 100.0), None),
            HashMap::new(),
        );
        manager.submit(
            flat_z_child,
            sid(flat_z_child, 3).local_surface_id,
            frame_with_hit_test(1.0, (80.0, 80.0), None),
            HashMap::new(),
        );

        let (regions, _) = HitTestAggregator::aggregate(&manager, tab);
        let query = HitTestQuery::new(Arc::from(regions));

        // 1. Perspective child hit + nested grandchild hit.
        let child_pt = PointF::new(15.0, 75.0);
        let screen_child = persp_tx.map_point_2d(child_pt).unwrap();
        let hit = query
            .find_target_for_location(tab, screen_child)
            .expect("hits perspective child");
        assert_eq!(hit.frame_sink_id, persp_child);
        assert!(near(hit.local_css_point.x, 15.0) && near(hit.local_css_point.y, 75.0));

        // Grandchild at child (45, 35) -> grandchild (15, 15).
        let screen_gc = persp_tx.map_point_2d(PointF::new(45.0, 35.0)).unwrap();
        let hit_gc = query
            .find_target_for_location(tab, screen_gc)
            .expect("hits nested grandchild");
        assert_eq!(hit_gc.frame_sink_id, grandchild);
        assert!(near(hit_gc.local_css_point.x, 15.0) && near(hit_gc.local_css_point.y, 15.0));
        let drag_gc = query
            .transform_point_to_target(tab, grandchild, screen_gc)
            .unwrap();
        assert!(near(drag_gc.x, 15.0) && near(drag_gc.y, 15.0));

        // 2. Orthographic rotateY(60deg): local (80, 30) projects to (250 + 40, 130) = (290, 130).
        let ortho_hit = query
            .find_target_for_location(tab, PointF::new(290.0, 130.0))
            .expect("hits ortho rotated child");
        assert_eq!(ortho_hit.frame_sink_id, ortho_rot_child);
        assert!(
            near(ortho_hit.local_css_point.x, 80.0) && near(ortho_hit.local_css_point.y, 30.0),
            "got {:?}",
            ortho_hit.local_css_point
        );

        // 3. Singular `scaleZ(0)` child is skipped (falls through to tab root).
        let flat_hit = query
            .find_target_for_location(tab, PointF::new(35.0, 290.0))
            .expect("falls through to tab root");
        assert_eq!(flat_hit.frame_sink_id, tab);
    }

    #[test]
    fn sorting_context_3d_depth_ordering_for_oopif_hit_testing() {
        let tab = sink(1, 1);
        let plane_a = sink(2, 1);
        let plane_b = sink(3, 1);
        let coplanar_top = sink(4, 1);
        let coplanar_bot = sink(5, 1);
        let ask_front = sink(6, 1);

        let mut manager = SurfaceManager::default();
        for c in [plane_a, plane_b, coplanar_top, coplanar_bot, ask_front] {
            manager.register_hierarchy(tab, c);
            manager.submit(
                c,
                sid(c, c.client_id as u8).local_surface_id,
                frame_with_hit_test(1.0, (100.0, 100.0), None),
                HashMap::new(),
            );
        }

        // Two intersecting 100x100 OOPIFs centered at (100, 100) tilted +45deg and -45deg:
        // plane_a (+45deg around Y): x < 100 has z > 0 (closer), x > 100 has z < 0 (farther).
        // plane_b (-45deg around Y): x > 100 has z > 0 (closer), x < 100 has z < 0 (farther).
        let tilted = |deg: f64| {
            Transform::translate(100.0, 100.0)
                .then(&Transform::perspective(500.0))
                .then(&Transform::rotate_y(deg))
                .then(&Transform::translate(-50.0, -50.0))
        };
        let a_tx = tilted(45.0);
        let b_tx = tilted(-45.0);

        // Front-to-back in paint order:
        // - Context 1: plane_a (listed first) and plane_b (listed second) intersect in an X.
        // - Context 2: coplanar_top and coplanar_bot at z = 20 (coplanar -> paint order wins),
        //   plus ask_front at z = 40 (listed LAST in paint order, but closer in 3D -> ASK wins!).
        manager.submit(
            tab,
            LocalSurfaceId::default(),
            frame_with_hit_test(
                1.0,
                (400.0, 400.0),
                Some(vec![
                    HitTestRegion {
                        surface_range: SurfaceRange::single(sid(plane_a, 2)),
                        flags: HitTestFlags::CHILD_SURFACE,
                        rect: RectF::new(0.0, 0.0, 100.0, 100.0),
                        transform: a_tx,
                        sorting_context_id: 1,
                    },
                    HitTestRegion {
                        surface_range: SurfaceRange::single(sid(plane_b, 3)),
                        flags: HitTestFlags::CHILD_SURFACE,
                        rect: RectF::new(0.0, 0.0, 100.0, 100.0),
                        transform: b_tx,
                        sorting_context_id: 1,
                    },
                    HitTestRegion {
                        surface_range: SurfaceRange::single(sid(coplanar_top, 4)),
                        flags: HitTestFlags::CHILD_SURFACE,
                        rect: RectF::new(0.0, 0.0, 80.0, 80.0),
                        transform: Transform::translate_3d(250.0, 50.0, 20.0),
                        sorting_context_id: 2,
                    },
                    HitTestRegion {
                        surface_range: SurfaceRange::single(sid(coplanar_bot, 5)),
                        flags: HitTestFlags::CHILD_SURFACE,
                        rect: RectF::new(0.0, 0.0, 80.0, 80.0),
                        transform: Transform::translate_3d(250.0, 50.0, 20.0),
                        sorting_context_id: 2,
                    },
                    HitTestRegion {
                        surface_range: SurfaceRange::single(sid(ask_front, 6)),
                        flags: HitTestFlags::CHILD_SURFACE.union(HitTestFlags::ASK),
                        rect: RectF::new(0.0, 0.0, 40.0, 40.0),
                        transform: Transform::translate_3d(250.0, 50.0, 40.0),
                        sorting_context_id: 2,
                    },
                ]),
            ),
            HashMap::new(),
        );

        let (regions, _) = HitTestAggregator::aggregate(&manager, tab);
        let query = HitTestQuery::new(Arc::from(regions));

        // Left of X intersection (x = 80, y = 100): plane_a is closer -> hits plane_a.
        let left_hit = query
            .find_target_for_location(tab, PointF::new(80.0, 100.0))
            .expect("hits left half");
        assert_eq!(left_hit.frame_sink_id, plane_a);
        assert!(!left_hit.ask);

        // Right of X intersection (x = 120, y = 100): plane_b is closer -> hits plane_b despite
        // plane_a being earlier in front-to-back paint order!
        let right_hit = query
            .find_target_for_location(tab, PointF::new(120.0, 100.0))
            .expect("hits right half");
        assert_eq!(right_hit.frame_sink_id, plane_b);
        assert!(!right_hit.ask);

        // Context 2 outside ask_front (x = 310, y = 110): coplanar -> earlier paint order wins.
        let coplanar_hit = query
            .find_target_for_location(tab, PointF::new(310.0, 110.0))
            .expect("hits coplanar top");
        assert_eq!(coplanar_hit.frame_sink_id, coplanar_top);
        assert!(!coplanar_hit.ask);

        // Context 2 inside ask_front (x = 265, y = 65): ask_front is at z = 40 > 20 -> asks tab!
        let ask_hit = query
            .find_target_for_location(tab, PointF::new(265.0, 65.0))
            .expect("hits ask front");
        assert_eq!(ask_hit.frame_sink_id, tab);
        assert!(ask_hit.ask);
    }
}
