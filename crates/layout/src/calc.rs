//! `calc()` lengths for taffy. A computed mixed length-percentage
//! (`LengthPercentage::Calc` or `LengthPercentage::Expr`) has no taffy value of
//! its own: taffy takes an opaque handle for it and asks the tree to resolve
//! the handle against a basis (`LayoutPartialTree::resolve_calc_value`). The
//! handles are indexes into the box tree's table of values, deduplicated once.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use computed_style::CalcExpression;
use taffy::{MaybeResolve, ResolveOrZero};

/// The `calc()` values of a box tree's taffy styles.
#[derive(Debug, Default)]
pub(crate) struct CalcValues {
    values: RefCell<Vec<CalcEntry>>,
    /// Each linear value's index, by its bits.
    linear_index: RefCell<HashMap<(u32, u32, bool), usize>>,
    /// Each expression tree's index, by structural `Eq`/`Hash`.
    expr_index: RefCell<HashMap<Arc<CalcExpression>, usize>>,
}

#[derive(Debug, Clone)]
enum CalcEntry {
    Linear {
        px: f32,
        percent: f32,
        non_negative: bool,
    },
    Expr(Arc<CalcExpression>),
}

/// taffy keeps its tag in a handle's low 3 bits.
const SHIFT: u32 = 3;

impl CalcValues {
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "index is one of the values kept, far fewer than u64::MAX >> SHIFT"
    )]
    fn make_handle(index: usize) -> taffy::CalcHandle {
        let slot = u64::try_from(index + 1).expect("calc table index fits in u64");
        taffy::CalcHandle::from_bits(slot << SHIFT)
    }

    /// The handle for `px` plus `percent` of the basis: never zero, its
    /// low bits clear, as taffy needs.
    pub(crate) fn handle(&self, px: f32, percent: f32, non_negative: bool) -> taffy::CalcHandle {
        let key = (px.to_bits(), percent.to_bits(), non_negative);
        let index = *self
            .linear_index
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| {
                let mut values = self.values.borrow_mut();
                let index = values.len();
                values.push(CalcEntry::Linear {
                    px,
                    percent,
                    non_negative,
                });
                index
            });
        Self::make_handle(index)
    }

    /// The handle for a computed [`CalcExpression`] tree, structurally
    /// deduplicated so equal expressions share one taffy handle.
    pub(crate) fn handle_expr(&self, expr: &Arc<CalcExpression>) -> taffy::CalcHandle {
        let mut expr_index = self.expr_index.borrow_mut();
        let index = if let Some(&index) = expr_index.get(expr) {
            index
        } else {
            let mut values = self.values.borrow_mut();
            let index = values.len();
            values.push(CalcEntry::Expr(Arc::clone(expr)));
            expr_index.insert(Arc::clone(expr), index);
            index
        };
        Self::make_handle(index)
    }

    /// The length `handle` stands for, its percentage of `basis`.
    pub(crate) fn resolve(&self, handle: taffy::CalcHandle, basis: f32) -> f32 {
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "a handle `handle` made is at least 1 << SHIFT"
        )]
        let slot = (handle.to_bits() >> SHIFT) - 1;
        let index = usize::try_from(slot).expect("handle came from a Vec index in this process");
        match &self.values.borrow()[index] {
            CalcEntry::Linear {
                px,
                percent,
                non_negative,
            } => {
                let v = *px + *percent / 100.0 * basis;
                if *non_negative { v.max(0.0) } else { v }
            }
            CalcEntry::Expr(expr) => expr.evaluate(basis),
        }
    }

    /// `style`, for taffy's leaf in a containing block `parent` big, if a
    /// length that a leaf goes by is a `calc()`: with those resolved, as taffy
    /// would. For one whose content is measured with the whole box tree, which
    /// taffy can't ask for their values meanwhile ([`none_left`]).
    #[inline]
    pub(crate) fn resolved_for_leaf(
        &self,
        style: &taffy::Style,
        parent: taffy::Size<Option<f32>>,
    ) -> Option<Box<taffy::Style>> {
        let is_calc = |size: &taffy::Size<taffy::Dimension>| {
            size.width.into_raw().is_plain_calc() | size.height.into_raw().is_plain_calc()
        };
        let any = any_in_rect(&style.padding)
            | is_calc(&style.size)
            | is_calc(&style.min_size)
            | is_calc(&style.max_size);
        any.then(|| self.resolve_for_leaf(style, parent))
    }

    #[cold]
    #[inline(never)]
    fn resolve_for_leaf(
        &self,
        style: &taffy::Style,
        parent: taffy::Size<Option<f32>>,
    ) -> Box<taffy::Style> {
        let taffy::Style {
            padding,
            size,
            min_size,
            max_size,
            ..
        } = style;
        let sizes = [size, min_size, max_size];
        let calc = |handle, basis| self.resolve(handle, basis);
        let length = |size: taffy::Dimension, basis| match size.maybe_resolve(basis, calc) {
            Some(length) if size.into_raw().is_plain_calc() => taffy::Dimension::length(length),
            // One of a basis that isn't known stays, as a percentage does:
            // taffy doesn't ask for it.
            _ => size,
        };
        let lengths = |size: &taffy::Size<taffy::Dimension>| taffy::Size {
            width: length(size.width, parent.width),
            height: length(size.height, parent.height),
        };
        let mut resolved = Box::new(style.clone());
        resolved.padding = padding
            .resolve_or_zero(parent.width, calc)
            .map(taffy::LengthPercentage::length);
        [resolved.size, resolved.min_size, resolved.max_size] = sizes.map(lengths);
        resolved
    }
}

/// Whether any of `sides` is a `calc()`.
#[inline]
pub(crate) fn any_in_rect(sides: &taffy::Rect<taffy::LengthPercentage>) -> bool {
    let is_calc = |side: taffy::LengthPercentage| side.into_raw().is_plain_calc();
    is_calc(sides.left) | is_calc(sides.right) | is_calc(sides.top) | is_calc(sides.bottom)
}

/// What taffy asks for the values of the `calc()`s of a style with, where
/// [`CalcValues::resolved_for_leaf`] has left none it asks for.
pub(crate) fn none_left(_: taffy::CalcHandle, _: f32) -> f32 {
    unreachable!("a leaf's calc()s are resolved before")
}

#[cfg(test)]
mod tests {
    use computed_style::CalcExprNode;

    use super::*;

    #[test]
    fn handles_are_aligned_shared_and_resolve() {
        let values = CalcValues::default();
        let a = values.handle(10.0, 50.0, false);
        let b = values.handle(-20.0, 100.0, true);
        assert_eq!(values.handle(10.0, 50.0, false), a, "the same value, once");
        assert_ne!(a, b);
        for handle in [a, b] {
            assert_ne!(handle.to_bits(), 0);
            assert_eq!(handle.to_bits() & 0b111, 0);
        }
        assert_eq!(values.resolve(a, 200.0), 110.0);
        assert_eq!(values.resolve(b, 200.0), 180.0);
        // Clamped at 0 when it takes no negative value.
        assert_eq!(values.resolve(b, 10.0), 0.0);
    }

    #[test]
    fn expr_handles_deduplicate_structurally_and_resolve() {
        let values = CalcValues::default();
        let expr1 = Arc::new(CalcExpression::new(
            CalcExprNode::min(vec![CalcExprNode::Percent(100.0), CalcExprNode::Px(600.0)]),
            true,
        ));
        // Structurally identical but distinct Arc instance.
        let expr2 = Arc::new(CalcExpression::new(
            CalcExprNode::min(vec![CalcExprNode::Percent(100.0), CalcExprNode::Px(600.0)]),
            true,
        ));
        let expr3 = Arc::new(CalcExpression::new(
            CalcExprNode::min(vec![CalcExprNode::Percent(100.0), CalcExprNode::Px(600.0)]),
            false,
        ));
        let h1 = values.handle_expr(&expr1);
        let h2 = values.handle_expr(&expr2);
        let h3 = values.handle_expr(&expr3);
        assert_eq!(h1, h2, "structurally equal expressions share a handle");
        assert_ne!(h1, h3, "non_negative distinguishes handles");
        assert_eq!(h1.to_bits() & 0b111, 0);
        assert_eq!(values.resolve(h1, 400.0), 400.0);
        assert_eq!(values.resolve(h1, 900.0), 600.0);
    }
}
