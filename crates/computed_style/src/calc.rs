//! Computed CSS Values 4 math expression trees (`blink::CalculationValue` /
//! `blink::CalculationExpressionNode`) and shared scalar math functions.
//!
//! Absolute and element-relative lengths (`em`, `rem`, `vw`, ...) are already
//! resolved to `Px` during cascade. Only expressions whose value still depends
//! on a layout/paint percentage basis remain here as [`CalcExpression`].

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use base::numerics::f32_from_f64;

use crate::{LengthPercentage, clamp_css_length};

/// Rounding mode for `round()` (CSS Values 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CalcRounding {
    Nearest,
    Up,
    Down,
    ToZero,
}

/// Scalar CSS Values 4 math function shared by computed `<length-percentage>`
/// expression trees and unresolved CSS Color 5 relative color channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CalcMathFn {
    Round(CalcRounding),
    Mod,
    Rem,
    Abs,
    Sign,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Pow,
    Sqrt,
    Hypot,
    Log,
    Exp,
}

impl CalcMathFn {
    /// Canonical lowercase CSS function name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Round(_) => "round",
            Self::Mod => "mod",
            Self::Rem => "rem",
            Self::Abs => "abs",
            Self::Sign => "sign",
            Self::Sin => "sin",
            Self::Cos => "cos",
            Self::Tan => "tan",
            Self::Asin => "asin",
            Self::Acos => "acos",
            Self::Atan => "atan",
            Self::Atan2 => "atan2",
            Self::Pow => "pow",
            Self::Sqrt => "sqrt",
            Self::Hypot => "hypot",
            Self::Log => "log",
            Self::Exp => "exp",
        }
    }

    /// Applies this math function to evaluated `f64` operands (`angle_arg` is
    /// `true` when trigonometric inputs are degrees rather than radians).
    pub fn apply(self, angle_arg: bool, values: &[f64]) -> f64 {
        let a = values.first().copied().unwrap_or(f64::NAN);
        let b = values.get(1).copied();
        let radians = |v: f64| if angle_arg { v.to_radians() } else { v };
        match self {
            Self::Round(rounding) => css_round(rounding, a, b.unwrap_or(1.0)),
            Self::Mod => css_modulus(a, b.unwrap_or(f64::NAN), true),
            Self::Rem => css_modulus(a, b.unwrap_or(f64::NAN), false),
            Self::Abs => a.abs(),
            // Preserve the sign of ±0 per CSS Values 4.
            Self::Sign => {
                if a == 0.0 || a.is_nan() {
                    a
                } else {
                    a.signum()
                }
            }
            Self::Sin => radians(a).sin(),
            Self::Cos => radians(a).cos(),
            // Exact ±infinity at degree asymptotes (radians cannot represent
            // π/2 exactly).
            Self::Tan => {
                let degrees = angle_arg.then(|| a.rem_euclid(360.0));
                if degrees == Some(90.0) {
                    f64::INFINITY
                } else if degrees == Some(270.0) {
                    f64::NEG_INFINITY
                } else {
                    radians(a).tan()
                }
            }
            Self::Asin => a.asin().to_degrees(),
            Self::Acos => a.acos().to_degrees(),
            Self::Atan => a.atan().to_degrees(),
            Self::Atan2 => a.atan2(b.unwrap_or(f64::NAN)).to_degrees(),
            Self::Pow => a.powf(b.unwrap_or(f64::NAN)),
            Self::Sqrt => a.sqrt(),
            Self::Hypot => values.iter().fold(0.0, |sum: f64, v| sum.hypot(*v)),
            Self::Log => match b {
                Some(base) => a.ln() / base.ln(),
                None => a.ln(),
            },
            Self::Exp => a.exp(),
        }
    }

    /// Whether this function returns the same unit/dimension as its arguments.
    const fn preserves_arg_unit(self) -> bool {
        matches!(
            self,
            Self::Round(_) | Self::Mod | Self::Rem | Self::Abs | Self::Hypot
        )
    }

    /// Whether this function returns an angle in degrees.
    const fn returns_angle(self) -> bool {
        matches!(self, Self::Asin | Self::Acos | Self::Atan | Self::Atan2)
    }
}

/// `round(rounding, a, b)` per CSS Values 4, preserving signed zeros and
/// IEEE/CSS infinity and NaN edge cases.
pub fn css_round(rounding: CalcRounding, a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() || b == 0.0 || (a.is_infinite() && b.is_infinite()) {
        return f64::NAN;
    }
    if a.is_infinite() {
        return a;
    }
    if b.is_infinite() {
        let zero = if a.is_sign_negative() { -0.0 } else { 0.0 };
        return match rounding {
            CalcRounding::Up if a > 0.0 => f64::INFINITY,
            CalcRounding::Down if a < 0.0 => f64::NEG_INFINITY,
            _ => zero,
        };
    }
    let b = b.abs();
    let lower = (a / b).floor() * b;
    if lower == a {
        return a;
    }
    let upper = lower + b;
    let rounded = match rounding {
        CalcRounding::Up => upper,
        CalcRounding::Down => lower,
        CalcRounding::ToZero if a < 0.0 => upper,
        CalcRounding::ToZero => lower,
        // Halfway ties round toward +infinity.
        CalcRounding::Nearest if a - lower < upper - a => lower,
        CalcRounding::Nearest => upper,
    };
    if rounded != 0.0 {
        rounded
    } else if rounded == upper {
        -0.0
    } else {
        0.0
    }
}

/// `mod(a, b)` (`floored = true`) or `rem(a, b)` (`floored = false`) per
/// CSS Values 4.
pub fn css_modulus(a: f64, b: f64, floored: bool) -> f64 {
    if b == 0.0 || a.is_infinite() {
        return f64::NAN;
    }
    if b.is_infinite() {
        return if floored && a.is_sign_negative() != b.is_sign_negative() {
            f64::NAN
        } else {
            a
        };
    }
    let r = a % b;
    if !floored {
        r
    } else if r == 0.0 {
        0.0_f64.copysign(b)
    } else if (r < 0.0) != (b < 0.0) {
        r + b
    } else {
        r
    }
}

/// CSS Values 4 `min(a, b)` in `f64`: NaN propagates, `-0.0 < +0.0`.
#[inline]
pub fn nan_min_f64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_negative() { a } else { b }
    } else {
        a.min(b)
    }
}

/// CSS Values 4 `max(a, b)` in `f64`: NaN propagates, `+0.0 > -0.0`.
#[inline]
pub fn nan_max_f64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_positive() { a } else { b }
    } else {
        a.max(b)
    }
}

/// CSS Values 4 `min(a, b)` in `f32`: NaN propagates, `-0.0 < +0.0`.
#[inline]
pub fn nan_min_f32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_negative() { a } else { b }
    } else {
        a.min(b)
    }
}

/// CSS Values 4 `max(a, b)` in `f32`: NaN propagates, `+0.0 > -0.0`.
#[inline]
pub fn nan_max_f32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_positive() { a } else { b }
    } else {
        a.max(b)
    }
}

/// Canonicalizes NaN payloads while keeping `-0.0` distinct from `+0.0` so
/// bitwise `Eq`/`Hash` stays reflexive and matches signed-zero evaluation
/// (`sign(-0)`, `1 / -0`, `atan2(-0, -1)`).
#[inline]
fn f32_bits(v: f32) -> u32 {
    if v.is_nan() {
        f32::NAN.to_bits()
    } else {
        v.to_bits()
    }
}

/// One node in a computed `<length-percentage>` math expression tree
/// (`blink::CalculationExpressionNode`).
#[derive(Debug, Clone)]
pub enum CalcExprNode {
    /// Resolved pixel length (may hold `±infinity` or `NaN` until final
    /// evaluation so `min(1px, -infinity * 1%)` evaluates and serializes
    /// per CSS Values 4).
    Px(f32),
    /// Percentage value (`50%` is `50.0`), resolved as `percent / 100 * basis`.
    Percent(f32),
    /// Dimensionless number (e.g. from `sign()` or factors in a product).
    Number(f32),
    /// Angle in degrees (e.g. from `atan2()` inside trig functions).
    Angle(f32),
    /// Sum of 2+ terms (flattened, same-unit leaves merged in CSS Values 4
    /// canonical order).
    Sum(Box<[Self]>),
    /// Subtracted non-leaf term inside a sum (`10px - min(50%, 20px)`).
    Negate(Box<Self>),
    /// Scalar factor times a non-leaf node (`0.5 * min(50%, 100px)`).
    Product(f32, Box<Self>),
    /// Product of 2+ factors involving a percentage-dependent number
    /// (`10px * sign(50% - 100px)`).
    Multiply(Box<[Self]>),
    /// Quotient `[numerator, denominator]` where the denominator depends on `%`.
    Divide(Box<[Self; 2]>),
    /// `min(a, b, ...)`
    Min(Box<[Self]>),
    /// `max(a, b, ...)`
    Max(Box<[Self]>),
    /// `clamp(lo, value, hi)`
    Clamp(Box<[Self; 3]>),
    /// CSS Values 4 math function (`round`, `mod`, `rem`, `abs`, `sign`,
    /// `hypot`, `atan2`, trig, exp/log). `angle_arg` is `true` when
    /// trigonometric inputs are degrees rather than radians.
    Call {
        func: CalcMathFn,
        angle_arg: bool,
        args: Box<[Self]>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum LeafKind {
    Number,
    Percent,
    Angle,
    Px,
}

impl CalcExprNode {
    fn leaf_kind(&self) -> Option<LeafKind> {
        match self {
            Self::Number(_) => Some(LeafKind::Number),
            Self::Percent(_) => Some(LeafKind::Percent),
            Self::Angle(_) => Some(LeafKind::Angle),
            Self::Px(_) => Some(LeafKind::Px),
            _ => None,
        }
    }

    fn leaf_value(&self) -> Option<f32> {
        match *self {
            Self::Number(v) | Self::Percent(v) | Self::Angle(v) | Self::Px(v) => Some(v),
            _ => None,
        }
    }

    fn leaf_mut(&mut self) -> Option<&mut f32> {
        match self {
            Self::Number(v) | Self::Percent(v) | Self::Angle(v) | Self::Px(v) => Some(v),
            _ => None,
        }
    }

    fn make_leaf(kind: LeafKind, value: f32) -> Self {
        match kind {
            LeafKind::Number => Self::Number(value),
            LeafKind::Percent => Self::Percent(value),
            LeafKind::Angle => Self::Angle(value),
            LeafKind::Px => Self::Px(value),
        }
    }

    /// Converts a computed [`LengthPercentage`] into an expression node for
    /// algebraic combination (interpolation, `100% - v`, `xywh()`/`rect()`).
    pub fn from_length_percentage(lp: &LengthPercentage) -> Self {
        match lp {
            LengthPercentage::Px(px) => Self::Px(*px),
            LengthPercentage::Percent(percent) => Self::Percent(*percent),
            LengthPercentage::Calc { px, percent, .. } => {
                Self::Sum(Box::new([Self::Percent(*percent), Self::Px(*px)]))
            }
            LengthPercentage::Expr(expr) => expr.root.clone(),
        }
    }

    /// Lowers a simplified expression tree back to [`LengthPercentage`], using
    /// the zero-allocation inline variants whenever the result is a single
    /// `Px`, a single `Percent`, or a linear `Percent + Px` sum.
    pub fn into_length_percentage(self, non_negative: bool) -> LengthPercentage {
        match self {
            Self::Px(px) => {
                let v = clamp_css_length(px);
                LengthPercentage::Px(if non_negative { v.max(0.0) } else { v })
            }
            Self::Percent(percent) => {
                let v = clamp_css_length(percent);
                LengthPercentage::Percent(if non_negative { v.max(0.0) } else { v })
            }
            Self::Sum(ref terms) if terms.len() == 2 => match (&terms[0], &terms[1]) {
                (Self::Percent(percent), Self::Px(px)) | (Self::Px(px), Self::Percent(percent)) => {
                    LengthPercentage::Calc {
                        px: clamp_css_length(*px),
                        percent: clamp_css_length(*percent),
                        non_negative,
                    }
                }
                _ => LengthPercentage::Expr(Arc::new(CalcExpression::new(self, non_negative))),
            },
            other => LengthPercentage::Expr(Arc::new(CalcExpression::new(other, non_negative))),
        }
    }

    /// Evaluates this node against a percentage `basis` in `f64` precision.
    pub fn eval(&self, basis: f64) -> f64 {
        match self {
            Self::Px(v) | Self::Number(v) | Self::Angle(v) => f64::from(*v),
            Self::Percent(p) => f64::from(*p) / 100.0 * basis,
            Self::Sum(terms) => terms
                .iter()
                .map(|t| t.eval(basis))
                .reduce(|a, b| a + b)
                .unwrap_or(0.0),
            Self::Negate(inner) => -inner.eval(basis),
            Self::Product(k, inner) => f64::from(*k) * inner.eval(basis),
            Self::Multiply(factors) => factors
                .iter()
                .map(|f| f.eval(basis))
                .reduce(|a, b| a * b)
                .unwrap_or(1.0),
            Self::Divide(pair) => pair[0].eval(basis) / pair[1].eval(basis),
            Self::Min(items) => items
                .iter()
                .map(|i| i.eval(basis))
                .reduce(nan_min_f64)
                .unwrap_or(f64::NAN),
            Self::Max(items) => items
                .iter()
                .map(|i| i.eval(basis))
                .reduce(nan_max_f64)
                .unwrap_or(f64::NAN),
            Self::Clamp(triple) => {
                let lo = triple[0].eval(basis);
                let val = triple[1].eval(basis);
                let hi = triple[2].eval(basis);
                nan_max_f64(lo, nan_min_f64(val, hi))
            }
            Self::Call {
                func,
                angle_arg,
                args,
            } => match args.as_ref() {
                [a] => func.apply(*angle_arg, &[a.eval(basis)]),
                [a, b] => func.apply(*angle_arg, &[a.eval(basis), b.eval(basis)]),
                [a, b, c] => func.apply(*angle_arg, &[a.eval(basis), b.eval(basis), c.eval(basis)]),
                more => {
                    let vals: Vec<f64> = more.iter().map(|arg| arg.eval(basis)).collect();
                    func.apply(*angle_arg, &vals)
                }
            },
        }
    }

    /// Simplified sum: flattens nested sums, merges leaves of the same kind,
    /// and sorts leaves in CSS Values 4 canonical order (`Number`, `Percent`,
    /// `Angle`, `Px`) ahead of non-leaf terms.
    pub fn sum(terms: Vec<Self>) -> Self {
        let mut leaves: Vec<Self> = Vec::new();
        let mut others: Vec<Self> = Vec::new();
        let mut push_term = |term: Self| {
            let Some(kind) = term.leaf_kind() else {
                others.push(term);
                return;
            };
            let value = term.leaf_value().unwrap_or(0.0);
            if let Some(existing) = leaves.iter_mut().find(|l| l.leaf_kind() == Some(kind)) {
                if let Some(slot) = existing.leaf_mut() {
                    *slot += value;
                }
            } else {
                leaves.push(term);
            }
        };
        for term in terms {
            match term {
                Self::Sum(inner) => {
                    for item in inner {
                        push_term(item);
                    }
                }
                other => push_term(other),
            }
        }
        leaves.sort_by_key(Self::leaf_kind);
        let mut combined = leaves;
        combined.extend(others);
        match combined.len() {
            0 => Self::Px(0.0),
            1 => combined.into_iter().next().unwrap_or(Self::Px(0.0)),
            _ => Self::Sum(combined.into_boxed_slice()),
        }
    }

    /// Negates this node (used for `-` terms in sums and `100% - v`).
    pub fn negate(self) -> Self {
        match self {
            node if node.leaf_kind().is_some() => node.scale(-1.0),
            Self::Sum(terms) => Self::sum(terms.into_iter().map(Self::negate).collect()),
            Self::Negate(inner) => *inner,
            other => Self::Negate(Box::new(other)),
        }
    }

    /// Multiplies this node by scalar `k`.
    pub fn scale(self, k: f32) -> Self {
        match self {
            Self::Number(v) => Self::Number(v * k),
            Self::Percent(v) => Self::Percent(v * k),
            Self::Angle(v) => Self::Angle(v * k),
            Self::Px(v) => Self::Px(v * k),
            // Do not distribute over sums with non-leaf terms (e.g. `min()`) so
            // CSS Values 4 § 10.9.1 keeps `2 * (10px + min(10%, 30px))` factored,
            // and never distribute non-finite factors over sums.
            Self::Sum(terms) if k.is_finite() && terms.iter().all(|t| t.leaf_kind().is_some()) => {
                Self::sum(terms.into_iter().map(|t| t.scale(k)).collect())
            }
            Self::Product(j, inner) => inner.scale(j * k),
            Self::Multiply(factors) => {
                let mut all = Vec::with_capacity(factors.len().saturating_add(1));
                all.push(Self::Number(k));
                all.extend(factors);
                Self::multiply(all)
            }
            Self::Negate(inner) => Self::Negate(Box::new(inner.scale(k))),
            Self::Divide(parts) => {
                let [numerator, denominator] = *parts;
                Self::divide(numerator.scale(k), denominator)
            }
            other => {
                if k == 1.0 {
                    other
                } else {
                    Self::Product(k, Box::new(other))
                }
            }
        }
    }

    /// Simplified product of `factors` (at most one non-Number leaf).
    pub fn multiply(factors: Vec<Self>) -> Self {
        let mut leaf: Option<Self> = None;
        let mut others: Vec<Self> = Vec::new();
        let mut take = |factor: Self| {
            let Some(val) = factor.leaf_value() else {
                others.push(factor);
                return;
            };
            leaf = Some(match leaf.take() {
                None => factor,
                Some(Self::Number(n)) => factor.scale(n),
                Some(existing) => existing.scale(val),
            });
        };
        for factor in factors {
            match factor {
                Self::Multiply(inner) => {
                    for item in inner {
                        take(item);
                    }
                }
                Self::Product(k, inner) => {
                    take(Self::Number(k));
                    take(*inner);
                }
                other => take(other),
            }
        }
        let leaf = leaf.filter(|l| !matches!(l, Self::Number(n) if *n == 1.0) || others.is_empty());
        if others.is_empty() {
            return leaf.unwrap_or(Self::Number(1.0));
        }
        if others.len() == 1
            && let Some(Self::Number(k)) = leaf
        {
            return others
                .into_iter()
                .next()
                .unwrap_or(Self::Number(1.0))
                .scale(k);
        }
        let mut out = Vec::with_capacity(others.len().saturating_add(usize::from(leaf.is_some())));
        if let Some(l) = leaf {
            out.push(l);
        }
        out.extend(others);
        if out.len() == 1 {
            out.into_iter().next().unwrap_or(Self::Number(1.0))
        } else {
            Self::Multiply(out.into_boxed_slice())
        }
    }

    /// Simplified quotient `numerator / denominator`.
    pub fn divide(numerator: Self, denominator: Self) -> Self {
        if let Self::Number(n) = denominator {
            numerator.scale(1.0 / n)
        } else {
            Self::Divide(Box::new([numerator, denominator]))
        }
    }

    /// Simplified `min(args...)`: flattens nested `Min` and merges same-unit
    /// leaves in place.
    pub fn min(args: Vec<Self>) -> Self {
        Self::min_max(args, true)
    }

    /// Simplified `max(args...)`: flattens nested `Max` and merges same-unit
    /// leaves in place.
    pub fn max(args: Vec<Self>) -> Self {
        Self::min_max(args, false)
    }

    fn min_max(args: Vec<Self>, is_min: bool) -> Self {
        let pick = if is_min { nan_min_f32 } else { nan_max_f32 };
        let mut out: Vec<Self> = Vec::with_capacity(args.len());
        let mut push_arg = |arg: Self| {
            let Some(kind) = arg.leaf_kind() else {
                out.push(arg);
                return;
            };
            let val = arg.leaf_value().unwrap_or(f32::NAN);
            if let Some(existing) = out.iter_mut().find(|n| n.leaf_kind() == Some(kind)) {
                if let Some(slot) = existing.leaf_mut() {
                    *slot = pick(*slot, val);
                }
            } else {
                out.push(arg);
            }
        };
        for arg in args {
            match (is_min, arg) {
                (true, Self::Min(inner)) | (false, Self::Max(inner)) => {
                    for item in inner {
                        push_arg(item);
                    }
                }
                (_, other) => push_arg(other),
            }
        }
        if out.len() == 1 {
            return out.into_iter().next().unwrap_or(Self::Px(f32::NAN));
        }
        if is_min {
            Self::Min(out.into_boxed_slice())
        } else {
            Self::Max(out.into_boxed_slice())
        }
    }

    /// Simplified `clamp(lo, value, hi)`.
    pub fn clamp(lo: Self, value: Self, hi: Self) -> Self {
        if let (Some(k), Some(lo_v), Some(val_v), Some(hi_v)) = (
            value.leaf_kind(),
            lo.leaf_value(),
            value.leaf_value(),
            hi.leaf_value(),
        ) && lo.leaf_kind() == Some(k)
            && hi.leaf_kind() == Some(k)
        {
            return Self::make_leaf(k, nan_max_f32(lo_v, nan_min_f32(val_v, hi_v)));
        }
        Self::Clamp(Box::new([lo, value, hi]))
    }

    /// Simplified CSS Values 4 math function call. Folds immediately when all
    /// arguments are same-unit leaves that can be evaluated without a basis
    /// (`Px`, `Number`, `Angle`, or all-`Percent` for scale-invariant functions
    /// such as `round`/`mod`/`rem`/`abs`/`hypot`).
    pub fn call(func: CalcMathFn, angle_arg: bool, args: Vec<Self>) -> Self {
        let first_kind = args.first().and_then(Self::leaf_kind);
        let can_fold = match first_kind {
            Some(LeafKind::Px | LeafKind::Number | LeafKind::Angle) => {
                args.iter().all(|a| a.leaf_kind() == first_kind)
            }
            Some(LeafKind::Percent) if func.preserves_arg_unit() => args
                .iter()
                .all(|a| a.leaf_kind() == Some(LeafKind::Percent)),
            _ => false,
        };
        if can_fold && let Some(arg_kind) = first_kind {
            let vals: Vec<f64> = args
                .iter()
                .map(|a| f64::from(a.leaf_value().unwrap_or(f32::NAN)))
                .collect();
            let result = f32_from_f64(func.apply(angle_arg || arg_kind == LeafKind::Angle, &vals));
            let result_kind = if func.preserves_arg_unit() {
                arg_kind
            } else if func.returns_angle() {
                LeafKind::Angle
            } else {
                LeafKind::Number
            };
            return Self::make_leaf(result_kind, result);
        }
        Self::Call {
            func,
            angle_arg,
            args: args.into_boxed_slice(),
        }
    }
}

impl PartialEq for CalcExprNode {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Px(a), Self::Px(b))
            | (Self::Percent(a), Self::Percent(b))
            | (Self::Number(a), Self::Number(b))
            | (Self::Angle(a), Self::Angle(b)) => f32_bits(*a) == f32_bits(*b),
            (Self::Sum(a), Self::Sum(b))
            | (Self::Multiply(a), Self::Multiply(b))
            | (Self::Min(a), Self::Min(b))
            | (Self::Max(a), Self::Max(b)) => a == b,
            (Self::Negate(a), Self::Negate(b)) => a == b,
            (Self::Product(ka, a), Self::Product(kb, b)) => {
                f32_bits(*ka) == f32_bits(*kb) && a == b
            }
            (Self::Divide(a), Self::Divide(b)) => a == b,
            (Self::Clamp(a), Self::Clamp(b)) => a == b,
            (
                Self::Call {
                    func: fa,
                    angle_arg: aa,
                    args: xa,
                },
                Self::Call {
                    func: fb,
                    angle_arg: ab,
                    args: xb,
                },
            ) => fa == fb && aa == ab && xa == xb,
            _ => false,
        }
    }
}

impl Eq for CalcExprNode {}

impl Hash for CalcExprNode {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::Px(v) | Self::Percent(v) | Self::Number(v) | Self::Angle(v) => {
                f32_bits(*v).hash(state);
            }
            Self::Sum(items) | Self::Multiply(items) | Self::Min(items) | Self::Max(items) => {
                items.hash(state);
            }
            Self::Negate(inner) => inner.hash(state),
            Self::Product(k, inner) => {
                f32_bits(*k).hash(state);
                inner.hash(state);
            }
            Self::Divide(pair) => pair.hash(state),
            Self::Clamp(triple) => triple.hash(state),
            Self::Call {
                func,
                angle_arg,
                args,
            } => {
                func.hash(state);
                angle_arg.hash(state);
                args.hash(state);
            }
        }
    }
}

/// Computed `<length-percentage>` expression tree retained behind `Arc` on
/// [`LengthPercentage::Expr`] (`blink::CalculationValue`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CalcExpression {
    pub root: CalcExprNode,
    /// Whether the property forbids negative lengths (result clamped to `>= 0`).
    pub non_negative: bool,
}

impl CalcExpression {
    pub fn new(root: CalcExprNode, non_negative: bool) -> Self {
        Self { root, non_negative }
    }

    /// Evaluates this expression against a percentage `basis`, clamping the
    /// final length into [`clamp_css_length`]'s range and enforcing
    /// `non_negative`.
    pub fn evaluate(&self, basis: f32) -> f32 {
        let raw = f32_from_f64(self.root.eval(f64::from(basis)));
        let clamped = clamp_css_length(raw);
        if self.non_negative {
            clamped.max(0.0)
        } else {
            clamped
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::hash_map::DefaultHasher;

    fn hash_of<T: Hash>(value: &T) -> u64 {
        let mut h = DefaultHasher::new();
        value.hash(&mut h);
        h.finish()
    }

    #[test]
    fn evaluate_min_max_clamp_mixed() {
        let min_expr = CalcExpression::new(
            CalcExprNode::min(vec![CalcExprNode::Percent(100.0), CalcExprNode::Px(600.0)]),
            true,
        );
        assert_eq!(min_expr.evaluate(400.0), 400.0);
        assert_eq!(min_expr.evaluate(800.0), 600.0);
        assert_eq!(min_expr.evaluate(0.0), 0.0);

        let max_expr = CalcExpression::new(
            CalcExprNode::max(vec![CalcExprNode::Percent(50.0), CalcExprNode::Px(100.0)]),
            true,
        );
        assert_eq!(max_expr.evaluate(100.0), 100.0);
        assert_eq!(max_expr.evaluate(400.0), 200.0);

        let clamp_expr = CalcExpression::new(
            CalcExprNode::clamp(
                CalcExprNode::Px(16.0),
                CalcExprNode::Percent(10.0),
                CalcExprNode::Px(64.0),
            ),
            true,
        );
        assert_eq!(clamp_expr.evaluate(100.0), 16.0);
        assert_eq!(clamp_expr.evaluate(400.0), 40.0);
        assert_eq!(clamp_expr.evaluate(1000.0), 64.0);

        // Negate (`100% - min(10%, 20px)`) and Product (`2 * min(50%, 100px)`).
        let negated = CalcExpression::new(
            CalcExprNode::sum(vec![
                CalcExprNode::Percent(100.0),
                CalcExprNode::min(vec![CalcExprNode::Percent(10.0), CalcExprNode::Px(20.0)])
                    .negate(),
            ]),
            false,
        );
        assert_eq!(negated.evaluate(100.0), 90.0);
        assert_eq!(negated.evaluate(500.0), 480.0);

        let scaled = CalcExpression::new(
            CalcExprNode::min(vec![CalcExprNode::Percent(50.0), CalcExprNode::Px(100.0)])
                .scale(2.0),
            false,
        );
        assert_eq!(scaled.evaluate(100.0), 100.0);
        assert_eq!(scaled.evaluate(400.0), 200.0);
    }

    #[test]
    fn evaluate_stepped_sign_abs_hypot_and_trig() {
        // round(up, 50%, 16px)
        let round_expr = CalcExpression::new(
            CalcExprNode::call(
                CalcMathFn::Round(CalcRounding::Up),
                false,
                vec![CalcExprNode::Percent(50.0), CalcExprNode::Px(16.0)],
            ),
            false,
        );
        assert_eq!(round_expr.evaluate(50.0), 32.0); // 25 -> 32
        assert_eq!(round_expr.evaluate(64.0), 32.0); // 32 -> 32

        // mod(50%, 30px) and rem(-50%, 30px)
        let mod_expr = CalcExpression::new(
            CalcExprNode::call(
                CalcMathFn::Mod,
                false,
                vec![CalcExprNode::Percent(50.0), CalcExprNode::Px(30.0)],
            ),
            false,
        );
        assert_eq!(mod_expr.evaluate(100.0), 20.0);

        let rem_expr = CalcExpression::new(
            CalcExprNode::call(
                CalcMathFn::Rem,
                false,
                vec![CalcExprNode::Percent(-50.0), CalcExprNode::Px(30.0)],
            ),
            false,
        );
        assert_eq!(rem_expr.evaluate(100.0), -20.0);

        // abs(50% - 100px)
        let abs_expr = CalcExpression::new(
            CalcExprNode::call(
                CalcMathFn::Abs,
                false,
                vec![CalcExprNode::sum(vec![
                    CalcExprNode::Percent(50.0),
                    CalcExprNode::Px(-100.0),
                ])],
            ),
            false,
        );
        assert_eq!(abs_expr.evaluate(100.0), 50.0);
        assert_eq!(abs_expr.evaluate(300.0), 50.0);

        // hypot(50%, 40px) at basis 60 => hypot(30, 40) = 50
        let hypot_expr = CalcExpression::new(
            CalcExprNode::call(
                CalcMathFn::Hypot,
                false,
                vec![CalcExprNode::Percent(50.0), CalcExprNode::Px(40.0)],
            ),
            false,
        );
        assert_eq!(hypot_expr.evaluate(60.0), 50.0);

        // 10px * sign(50% - 100px)
        let sign_expr = CalcExpression::new(
            CalcExprNode::multiply(vec![
                CalcExprNode::Px(10.0),
                CalcExprNode::call(
                    CalcMathFn::Sign,
                    false,
                    vec![CalcExprNode::sum(vec![
                        CalcExprNode::Percent(50.0),
                        CalcExprNode::Px(-100.0),
                    ])],
                ),
            ]),
            false,
        );
        assert_eq!(sign_expr.evaluate(100.0), -10.0);
        assert_eq!(sign_expr.evaluate(200.0), 0.0);
        assert_eq!(sign_expr.evaluate(300.0), 10.0);

        // 100px * cos(atan2(50%, 100px)) at basis 200 => atan2(100, 100)=45deg => ~70.71px
        let trig_expr = CalcExpression::new(
            CalcExprNode::multiply(vec![
                CalcExprNode::Px(100.0),
                CalcExprNode::call(
                    CalcMathFn::Cos,
                    true,
                    vec![CalcExprNode::call(
                        CalcMathFn::Atan2,
                        false,
                        vec![CalcExprNode::Percent(50.0), CalcExprNode::Px(100.0)],
                    )],
                ),
            ]),
            false,
        );
        assert!((trig_expr.evaluate(200.0) - 70.71068).abs() < 1e-3);
    }

    #[test]
    fn non_negative_and_non_finite_clamping() {
        let neg_min = CalcExpression::new(
            CalcExprNode::min(vec![CalcExprNode::Percent(50.0), CalcExprNode::Px(-10.0)]),
            true,
        );
        assert_eq!(neg_min.evaluate(100.0), 0.0);

        let neg_inf = CalcExpression::new(
            CalcExprNode::min(vec![
                CalcExprNode::Px(1.0),
                CalcExprNode::Percent(f32::NEG_INFINITY),
            ]),
            false,
        );
        assert_eq!(neg_inf.evaluate(100.0), -crate::MAX_CSS_LENGTH);
        // -inf * 0 = NaN -> min(1, NaN) = NaN -> clamped to 0.
        assert_eq!(neg_inf.evaluate(0.0), 0.0);

        let nan_min = CalcExpression::new(
            CalcExprNode::min(vec![
                CalcExprNode::Px(f32::NAN),
                CalcExprNode::Percent(50.0),
            ]),
            false,
        );
        assert_eq!(nan_min.evaluate(100.0), 0.0);

        // `round(±infinity, NaN)` and `round(±infinity, 0)` produce NaN per CSS Values 4.
        assert!(css_round(CalcRounding::Nearest, f64::INFINITY, f64::NAN).is_nan());
        assert!(css_round(CalcRounding::Nearest, f64::INFINITY, 0.0).is_nan());
        assert!(css_round(CalcRounding::Nearest, f64::NEG_INFINITY, 0.0).is_nan());
    }

    #[test]
    fn structural_eq_and_hash_for_nan_and_signed_zero() {
        let a = CalcExpression::new(
            CalcExprNode::min(vec![
                CalcExprNode::Px(f32::NAN),
                CalcExprNode::Percent(50.0),
            ]),
            false,
        );
        let b = CalcExpression::new(
            CalcExprNode::min(vec![
                CalcExprNode::Px(f32::NAN),
                CalcExprNode::Percent(50.0),
            ]),
            false,
        );
        assert_eq!(a, b);
        assert_eq!(hash_of(&a), hash_of(&b));

        // Signed zeros remain distinct because `sign(-0)` and `1 / -0` differ.
        let pos_zero = CalcExpression::new(
            CalcExprNode::min(vec![CalcExprNode::Px(0.0), CalcExprNode::Percent(50.0)]),
            false,
        );
        let neg_zero = CalcExpression::new(
            CalcExprNode::min(vec![CalcExprNode::Px(-0.0), CalcExprNode::Percent(50.0)]),
            false,
        );
        assert_ne!(pos_zero, neg_zero);
    }

    #[test]
    fn linear_and_single_unit_trees_fold_without_expr_allocation() {
        assert_eq!(
            CalcExprNode::min(vec![CalcExprNode::Px(20.0), CalcExprNode::Px(10.0)])
                .into_length_percentage(false),
            LengthPercentage::Px(10.0)
        );
        assert_eq!(
            CalcExprNode::min(vec![
                CalcExprNode::Percent(50.0),
                CalcExprNode::Percent(25.0)
            ])
            .into_length_percentage(false),
            LengthPercentage::Percent(25.0)
        );
        assert_eq!(
            CalcExprNode::sum(vec![CalcExprNode::Px(10.0), CalcExprNode::Percent(50.0)])
                .into_length_percentage(true),
            LengthPercentage::Calc {
                px: 10.0,
                percent: 50.0,
                non_negative: true,
            }
        );
        // Nested min flattens and merges same-unit leaves.
        let flattened = CalcExprNode::min(vec![
            CalcExprNode::Percent(100.0),
            CalcExprNode::min(vec![CalcExprNode::Percent(50.0), CalcExprNode::Px(200.0)]),
            CalcExprNode::Px(300.0),
        ]);
        assert_eq!(
            flattened,
            CalcExprNode::Min(Box::new([
                CalcExprNode::Percent(50.0),
                CalcExprNode::Px(200.0)
            ]))
        );
    }
}
