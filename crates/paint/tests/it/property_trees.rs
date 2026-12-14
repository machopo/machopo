//! What maps one transform node's space into another's.

use gfx::Transform;
use paint::{PropertyTrees, TransformNodeId};

#[test]
fn between_translations_a_node_is_moved_by_their_sum() {
    let mut trees = PropertyTrees::root_only();
    let root = TransformNodeId(0);
    let moved = trees.add_transform(root, Transform::translate(10.0, 20.0));
    let moved_more = trees.add_transform(moved, Transform::translate(0.5, -3.0));
    let turned = trees.add_transform(moved_more, Transform::rotate(30.0));
    let in_turned = trees.add_transform(turned, Transform::translate(4.0, 5.0));
    let inner = trees.add_transform(in_turned, Transform::translate(1.0, 1.0));
    let beside = trees.add_transform(in_turned, Transform::translate(7.0, 0.0));
    trees.update_transforms();

    let moved_by = |x, y| Some(Transform::translate(x, y));
    assert_eq!(trees.to_ancestor(moved_more, root), moved_by(10.5, 17.0));
    assert_eq!(trees.to_ancestor(moved_more, moved), moved_by(0.5, -3.0));
    assert_eq!(trees.to_ancestor(inner, turned), moved_by(5.0, 6.0));
    assert_eq!(trees.to_ancestor(inner, in_turned), moved_by(1.0, 1.0));
    assert_eq!(trees.to_ancestor(inner, inner), Some(Transform::IDENTITY));
    // Translations from the same node apart, but not around each other.
    assert_eq!(trees.to_ancestor(inner, beside), None);
    assert_eq!(trees.to_ancestor(in_turned, inner), None);
    // Through the turn, the matrices multiplied.
    assert_eq!(
        trees.to_ancestor(inner, moved),
        Some(
            Transform::translate(0.5, -3.0)
                .then(&Transform::rotate(30.0))
                .then(&Transform::translate(5.0, 6.0))
        )
    );
}

#[test]
fn what_only_looks_like_a_translation_is_multiplied() {
    let mut trees = PropertyTrees::root_only();
    let root = TransformNodeId(0);
    let skewed = Transform::from_2d_f64(1.0, 0.5, 0.0, 1.0, 0.0, 0.0);
    let deep = Transform::translate_3d(1.0, 2.0, 3.0);
    let a = trees.add_transform(root, Transform::translate(1.0, 0.0));
    let b = trees.add_transform(a, skewed);
    let c = trees.add_transform(b, Transform::translate(2.0, 0.0));
    let d = trees.add_transform(c, deep);
    trees.update_transforms();

    assert_eq!(
        trees.to_ancestor(c, a),
        Some(skewed.then(&Transform::translate(2.0, 0.0)))
    );
    assert_eq!(trees.to_ancestor(d, c), Some(deep));
}
