//! Iterative Binary Space Partitioning tree for 3D rendering contexts in Viz
//! (Chromium's `components/viz/service/display/bsp_tree.{h,cc}`).
//!
//! All tree construction and back-to-front traversal use explicit heap stacks
//! (zero recursion) and enforce strict polygon-count and tree-depth limits so
//! an untrusted renderer sending adversarial intersecting 3D quads cannot
//! trigger stack overflow, OOM, or unbounded CPU time on the browser's Viz
//! thread.

use crate::draw_polygon::{DrawPolygon, PlaneRelation, SplitResult};

/// Maximum total polygons (originals plus BSP-split fragments) allowed inside
/// one sorting context before splitting stops and remaining polygons degrade
/// to paint order.
pub(crate) const MAX_BSP_POLYGONS: usize = 16_384;

/// Maximum BSP tree depth before remaining polygons are grouped into a single
/// leaf sorted by original paint order.
pub(crate) const MAX_BSP_DEPTH: usize = 64;

/// Number of pivot candidates sampled when choosing a splitting plane.
const PIVOT_SAMPLES: usize = 5;

/// Weight penalizing polygon splits relative to front/back imbalance when
/// selecting a splitting plane.
const SPLIT_COST_WEIGHT: usize = 8;

struct BspNode {
    normal: [f64; 3],
    /// Polygons coplanar with this node's splitting plane (or all remaining
    /// polygons in a capped leaf), ordered back-to-front by `order_index`.
    coplanar: Vec<DrawPolygon>,
    back: Option<usize>,
    front: Option<usize>,
}

enum ChildSlot {
    Root,
    Back(usize),
    Front(usize),
}

struct BuildTask {
    slot: ChildSlot,
    depth: usize,
    polygons: Vec<DrawPolygon>,
}

/// Arena-backed, explicit-stack BSP tree (`viz::BspTree`).
pub(crate) struct BspTree {
    nodes: Vec<BspNode>,
    root: Option<usize>,
    #[cfg(test)]
    total_polygons: usize,
    #[cfg(test)]
    hit_cap: bool,
}

impl BspTree {
    /// Builds a BSP tree from `polygons` using the default safety limits
    /// ([`MAX_BSP_POLYGONS`], [`MAX_BSP_DEPTH`]).
    pub(crate) fn new(polygons: Vec<DrawPolygon>) -> Self {
        Self::with_limits(polygons, MAX_BSP_POLYGONS, MAX_BSP_DEPTH)
    }

    /// Builds a BSP tree with explicit polygon-count and depth caps.
    pub(crate) fn with_limits(
        polygons: Vec<DrawPolygon>,
        max_polygons: usize,
        max_depth: usize,
    ) -> Self {
        if polygons.is_empty() {
            return Self {
                nodes: Vec::new(),
                root: None,
                #[cfg(test)]
                total_polygons: 0,
                #[cfg(test)]
                hit_cap: false,
            };
        }

        let mut total_polygons = polygons.len();
        #[cfg(test)]
        let mut hit_cap = total_polygons >= max_polygons;
        let mut nodes: Vec<BspNode> = Vec::with_capacity(polygons.len().min(max_polygons));
        let mut root: Option<usize> = None;

        let mut stack = Vec::with_capacity(max_depth.saturating_add(1).min(128));
        stack.push(BuildTask {
            slot: ChildSlot::Root,
            depth: 0,
            polygons,
        });

        while let Some(task) = stack.pop() {
            let mut polys = task.polygons;
            if polys.is_empty() {
                continue;
            }
            if polys.len() == 1 || task.depth >= max_depth || total_polygons >= max_polygons {
                #[cfg(test)]
                if polys.len() > 1 && (task.depth >= max_depth || total_polygons >= max_polygons) {
                    hit_cap = true;
                }
                polys.sort_by_key(DrawPolygon::order_index);
                let normal = polys.first().map_or([0.0, 0.0, 1.0], DrawPolygon::normal);
                let node_idx = nodes.len();
                nodes.push(BspNode {
                    normal,
                    coplanar: polys,
                    back: None,
                    front: None,
                });
                attach_child(&mut nodes, &mut root, task.slot, node_idx);
                continue;
            }

            let pivot_idx = choose_pivot(&polys);
            let pivot = polys.swap_remove(pivot_idx);
            let plane_origin = pivot.origin();
            let plane_normal = pivot.normal();

            let mut coplanar = vec![pivot];
            let mut front_list = Vec::new();
            let mut back_list = Vec::new();

            for poly in polys {
                match poly.classify_against(plane_origin, plane_normal) {
                    PlaneRelation::Coplanar => coplanar.push(poly),
                    PlaneRelation::Front => front_list.push(poly),
                    PlaneRelation::Back => back_list.push(poly),
                    PlaneRelation::Spanning => {
                        if total_polygons < max_polygons {
                            match poly.split_by_plane(plane_origin, plane_normal) {
                                SplitResult::Coplanar(p) => coplanar.push(p),
                                SplitResult::Front(p) => front_list.push(p),
                                SplitResult::Back(p) => back_list.push(p),
                                SplitResult::Split { front, back } => {
                                    total_polygons = total_polygons.saturating_add(1);
                                    front_list.push(front);
                                    back_list.push(back);
                                }
                            }
                        } else {
                            // Cap reached mid-partition: degrade gracefully by
                            // keeping unsplit spanning polygons in this node's
                            // coplanar list without dropping any quad.
                            #[cfg(test)]
                            {
                                hit_cap = true;
                            }
                            coplanar.push(poly);
                        }
                    }
                }
            }

            coplanar.sort_by_key(DrawPolygon::order_index);
            let node_idx = nodes.len();
            nodes.push(BspNode {
                normal: plane_normal,
                coplanar,
                back: None,
                front: None,
            });
            attach_child(&mut nodes, &mut root, task.slot, node_idx);

            let next_depth = task.depth.saturating_add(1);
            if !front_list.is_empty() {
                stack.push(BuildTask {
                    slot: ChildSlot::Front(node_idx),
                    depth: next_depth,
                    polygons: front_list,
                });
            }
            if !back_list.is_empty() {
                stack.push(BuildTask {
                    slot: ChildSlot::Back(node_idx),
                    depth: next_depth,
                    polygons: back_list,
                });
            }
        }

        Self {
            nodes,
            root,
            #[cfg(test)]
            total_polygons,
            #[cfg(test)]
            hit_cap,
        }
    }

    /// Visits every polygon in the tree from farthest to nearest relative to a
    /// viewer looking from `+z` toward `-z` (explicit stack, zero recursion).
    pub(crate) fn traverse_back_to_front(&self, mut visitor: impl FnMut(&DrawPolygon)) {
        let Some(root) = self.root else {
            return;
        };

        enum VisitStep {
            Enter(usize),
            Emit(usize),
        }

        let mut stack = Vec::with_capacity(self.nodes.len().min(MAX_BSP_DEPTH.saturating_mul(2)));
        stack.push(VisitStep::Enter(root));

        while let Some(step) = stack.pop() {
            match step {
                VisitStep::Enter(idx) => {
                    let Some(node) = self.nodes.get(idx) else {
                        continue;
                    };
                    // Viewer sits at +z: when `normal.z >= 0`, `back` is farther
                    // and `front` is nearer; reverse if a normal faces -z.
                    let (far, near) = if node.normal[2] >= 0.0 {
                        (node.back, node.front)
                    } else {
                        (node.front, node.back)
                    };
                    // Push in reverse LIFO order so execution runs far -> self -> near.
                    if let Some(near_idx) = near {
                        stack.push(VisitStep::Enter(near_idx));
                    }
                    stack.push(VisitStep::Emit(idx));
                    if let Some(far_idx) = far {
                        stack.push(VisitStep::Enter(far_idx));
                    }
                }
                VisitStep::Emit(idx) => {
                    let Some(node) = self.nodes.get(idx) else {
                        continue;
                    };
                    for poly in &node.coplanar {
                        visitor(poly);
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn total_polygons(&self) -> usize {
        self.total_polygons
    }

    #[cfg(test)]
    pub(crate) fn hit_cap(&self) -> bool {
        self.hit_cap
    }

    #[cfg(test)]
    pub(crate) fn max_depth(&self) -> usize {
        let Some(root) = self.root else {
            return 0;
        };
        let mut max_d = 0_usize;
        let mut stack = vec![(root, 0_usize)];
        while let Some((idx, depth)) = stack.pop() {
            max_d = max_d.max(depth);
            if let Some(node) = self.nodes.get(idx) {
                if let Some(f) = node.front {
                    stack.push((f, depth.saturating_add(1)));
                }
                if let Some(b) = node.back {
                    stack.push((b, depth.saturating_add(1)));
                }
            }
        }
        max_d
    }
}

fn attach_child(
    nodes: &mut [BspNode],
    root: &mut Option<usize>,
    slot: ChildSlot,
    child_idx: usize,
) {
    match slot {
        ChildSlot::Root => *root = Some(child_idx),
        ChildSlot::Back(parent) => {
            if let Some(node) = nodes.get_mut(parent) {
                node.back = Some(child_idx);
            }
        }
        ChildSlot::Front(parent) => {
            if let Some(node) = nodes.get_mut(parent) {
                node.front = Some(child_idx);
            }
        }
    }
}

/// Picks a splitting pivot index from `polys` by sampling up to
/// [`PIVOT_SAMPLES`] evenly spaced candidates and minimizing
/// `splits * SPLIT_COST_WEIGHT + |front - back|`.
///
/// Sampling the midpoint keeps sorted parallel stacks (e.g., 100 `translateZ`
/// cards) balanced at `O(log n)` depth instead of degenerating into a chain
/// that would prematurely hit [`MAX_BSP_DEPTH`].
fn choose_pivot(polys: &[DrawPolygon]) -> usize {
    let n = polys.len();
    if n <= 2 {
        return 0;
    }
    let last = n.saturating_sub(1);
    let sample_count = n.min(PIVOT_SAMPLES);
    let denom = sample_count.saturating_sub(1).max(1);
    let mut best_idx = n / 2;
    let mut best_score = usize::MAX;
    for s in 0..sample_count {
        let idx = s.saturating_mul(last).checked_div(denom).unwrap_or(0);
        let Some(candidate) = polys.get(idx) else {
            continue;
        };
        let origin = candidate.origin();
        let normal = candidate.normal();
        let (mut front, mut back, mut splits) = (0_usize, 0_usize, 0_usize);
        for (j, other) in polys.iter().enumerate() {
            if j == idx {
                continue;
            }
            match other.classify_against(origin, normal) {
                PlaneRelation::Coplanar => {}
                PlaneRelation::Front => front = front.saturating_add(1),
                PlaneRelation::Back => back = back.saturating_add(1),
                PlaneRelation::Spanning => splits = splits.saturating_add(1),
            }
        }
        let score = splits
            .saturating_mul(SPLIT_COST_WEIGHT)
            .saturating_add(front.abs_diff(back));
        if score < best_score {
            best_score = score;
            best_idx = idx;
            if score == 0 {
                break;
            }
        }
    }
    best_idx
}

#[cfg(test)]
mod tests {
    use super::*;
    use gfx::{RectF, Transform};

    fn quad_at(rect: RectF, transform: &Transform, id: usize, order: usize) -> DrawPolygon {
        DrawPolygon::from_quad(rect, transform, id, order).expect("valid quad")
    }

    #[test]
    fn parallel_stack_sorts_strictly_back_to_front_with_logarithmic_depth() {
        // 100 parallel planes submitted in reverse depth order (nearest first).
        let rect = RectF::new(0.0, 0.0, 50.0, 50.0);
        let polys: Vec<DrawPolygon> = (0..100_usize)
            .map(|i| {
                let z = (99 - i) as f64;
                quad_at(rect, &Transform::translate_3d(0.0, 0.0, z), 99 - i, i)
            })
            .collect();
        let tree = BspTree::new(polys);
        assert!(!tree.hit_cap());
        // Balanced pivot keeps 100 planes far below MAX_BSP_DEPTH (64).
        assert!(
            tree.max_depth() <= 10,
            "expected logarithmic depth, got {}",
            tree.max_depth()
        );
        let mut visited = Vec::new();
        tree.traverse_back_to_front(|p| visited.push(p.quad_index()));
        let expected: Vec<usize> = (0..100).collect();
        assert_eq!(visited, expected);
    }

    #[test]
    fn coplanar_polygons_preserve_original_paint_order() {
        let rect = RectF::new(0.0, 0.0, 80.0, 80.0);
        let rot = Transform::rotate_y(30.0);
        // Submit 5 coplanar quads with shuffled positions but explicit paint order 0..5.
        let polys: Vec<DrawPolygon> = [3_usize, 1, 4, 0, 2]
            .into_iter()
            .map(|order| {
                let t = rot.then(&Transform::translate((order as f64) * 5.0, 0.0));
                quad_at(rect, &t, order, order)
            })
            .collect();
        let tree = BspTree::new(polys);
        assert_eq!(tree.total_polygons(), 5);
        let mut orders = Vec::new();
        tree.traverse_back_to_front(|p| orders.push(p.order_index()));
        assert_eq!(orders, vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn intersecting_x_planes_split_and_emit_back_half_before_front_half() {
        let centered = |deg: f64| {
            Transform::translate(50.0, 50.0)
                .then(&Transform::perspective(500.0))
                .then(&Transform::rotate_y(deg))
                .then(&Transform::translate(-50.0, -50.0))
        };
        let rect = RectF::new(0.0, 0.0, 100.0, 100.0);
        let a = quad_at(rect, &centered(45.0), 0, 0);
        let b = quad_at(rect, &centered(-45.0), 1, 1);
        let tree = BspTree::new(vec![a, b]);
        assert!(!tree.hit_cap());
        assert_eq!(tree.total_polygons(), 3);

        // Emit order must be: back half of split quad -> splitter -> front half of split quad.
        let mut emitted = Vec::new();
        tree.traverse_back_to_front(|p| {
            let avg_z: f64 =
                p.vertices().iter().map(|v| v.sz).sum::<f64>() / (p.vertices().len() as f64);
            emitted.push((p.quad_index(), avg_z));
        });
        assert_eq!(emitted.len(), 3);
        // Back half has negative average z; front half has positive average z.
        assert!(
            emitted[0].1 < -1.0,
            "expected back piece first: {emitted:?}"
        );
        assert!(emitted[2].1 > 1.0, "expected front piece last: {emitted:?}");
        assert_eq!(emitted[0].0, emitted[2].0);
        assert_ne!(emitted[0].0, emitted[1].0);
    }

    #[test]
    fn three_way_cyclic_overlap_resolves_cleanly_via_splits() {
        // Three mutually intersecting rotated planes around the same center.
        let rect = RectF::new(-40.0, -40.0, 80.0, 80.0);
        let make = |rx: f64, ry: f64, id: usize| {
            let t = Transform::translate(50.0, 50.0)
                .then(&Transform::perspective(600.0))
                .then(&Transform::rotate_x(rx))
                .then(&Transform::rotate_y(ry));
            quad_at(rect, &t, id, id)
        };
        let polys = vec![
            make(35.0, 20.0, 0),
            make(-25.0, 40.0, 1),
            make(15.0, -45.0, 2),
        ];
        let tree = BspTree::new(polys);
        assert!(!tree.hit_cap());
        let mut count = 0_usize;
        tree.traverse_back_to_front(|p| {
            assert!(p.vertices().len() >= 3);
            count += 1;
        });
        assert!(count > 3, "expected splits across 3 intersecting planes");
    }

    #[test]
    fn adversarial_intersecting_quads_respect_polygon_and_depth_caps_without_panic() {
        // 200 criss-crossing tilted quads would explode exponentially without caps.
        let rect = RectF::new(-50.0, -50.0, 100.0, 100.0);
        let polys: Vec<DrawPolygon> = (0..200_usize)
            .map(|i| {
                let angle_x = ((i * 37) % 140) as f64 - 70.0;
                let angle_y = ((i * 53) % 140) as f64 - 70.0;
                let dz = ((i % 11) as f64 - 5.0) * 2.0;
                let t = Transform::translate(100.0, 100.0)
                    .then(&Transform::perspective(500.0))
                    .then(&Transform::translate_3d(0.0, 0.0, dz))
                    .then(&Transform::rotate_x(angle_x))
                    .then(&Transform::rotate_y(angle_y));
                quad_at(rect, &t, i, i)
            })
            .collect();
        let tree = BspTree::with_limits(polys.clone(), 512, 16);
        assert!(tree.hit_cap());
        assert!(tree.total_polygons() <= 512);
        assert!(tree.max_depth() <= 16);

        let mut emitted = 0_usize;
        let mut seen_ids = std::collections::HashSet::new();
        tree.traverse_back_to_front(|p| {
            emitted += 1;
            seen_ids.insert(p.quad_index());
        });
        assert_eq!(emitted, tree.total_polygons());
        // Every original quad must still be drawn (graceful degradation, never dropped).
        assert_eq!(seen_ids.len(), 200);

        // Also test default production cap with 200 adversarial quads: completes quickly, no panic.
        let prod_tree = BspTree::new(polys);
        assert!(prod_tree.total_polygons() <= MAX_BSP_POLYGONS);
        assert!(prod_tree.max_depth() <= MAX_BSP_DEPTH);
    }
}
