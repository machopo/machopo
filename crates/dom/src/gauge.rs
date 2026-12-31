//! What a `<progress>` and a `<meter>` show (Blink's `HTMLProgressElement`
//! and `HTMLMeterElement`): their numbers, each clamped as HTML has them, and
//! what their UA shadow trees' value (`ua_shadow`) is as long as.

use crate::numbers::{number_to_string, parse_float};
use crate::{Cx, NodeRef, names};

/// A meter's boundaries and values, each clamped as HTML has them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Meter {
    pub min: f64,
    pub max: f64,
    pub value: f64,
    pub low: f64,
    pub high: f64,
    pub optimum: f64,
}

/// Where a meter's value is (HTML's "UA requirements for regions of the
/// gauge").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GaugeRegion {
    Optimum,
    Suboptimum,
    EvenLessGood,
}

impl Meter {
    /// How far its value is from its minimum to its maximum, 0 where they are
    /// the same.
    pub fn ratio(&self) -> f64 {
        // Halved: a range of two doubles may be more than one can be.
        let range = self.max / 2.0 - self.min / 2.0;
        if range > 0.0 {
            (self.value / 2.0 - self.min / 2.0) / range
        } else {
            0.0
        }
    }

    /// Which region its value is in: the best is the one `optimum` is in, of
    /// those below `low`, above `high` and between them. With the best one in
    /// the middle both others are as good.
    pub fn region(&self) -> GaugeRegion {
        let Self {
            value, low, high, ..
        } = *self;
        let (best, next) = if self.optimum < low {
            (value <= low, value <= high)
        } else if self.optimum > high {
            (value >= high, value >= low)
        } else {
            (low <= value && value <= high, true)
        };
        if best {
            GaugeRegion::Optimum
        } else if next {
            GaugeRegion::Suboptimum
        } else {
            GaugeRegion::EvenLessGood
        }
    }
}

impl<'gc> Cx<'_, 'gc> {
    pub fn is_progress(&self, node: NodeRef<'gc>) -> bool {
        self.is_html_named(node, names::local::PROGRESS)
    }

    pub fn is_meter(&self, node: NodeRef<'gc>) -> bool {
        self.is_html_named(node, names::local::METER)
    }

    /// An attribute's number by HTML's rules for parsing floating-point
    /// number values, if it has one.
    fn attribute_float(&self, element: NodeRef<'gc>, local: names::NameId) -> Option<f64> {
        self.attribute_value_by_id(element, local)
            .and_then(|value| parse_float(&value.borrow().to_str()))
    }

    /// The numbers of `element`, a `<meter>`.
    pub fn meter(&self, element: NodeRef<'gc>) -> Meter {
        use names::local;
        let number = |name| self.attribute_float(element, name);
        let min = number(local::MIN).unwrap_or(0.0);
        let max = number(local::MAX).unwrap_or(1.0).max(min);
        let value = number(local::VALUE).unwrap_or(0.0).clamp(min, max);
        let low = number(local::LOW).unwrap_or(min).clamp(min, max);
        let high = number(local::HIGH).unwrap_or(max).clamp(low, max);
        let optimum = number(local::OPTIMUM)
            .unwrap_or(min / 2.0 + max / 2.0)
            .clamp(min, max);
        Meter {
            min,
            max,
            value,
            low,
            high,
            optimum,
        }
    }

    /// The maximum of `element`, a `<progress>`: its `max` where that is a
    /// positive number, else 1.
    pub fn progress_max(&self, element: NodeRef<'gc>) -> f64 {
        self.attribute_float(element, names::local::MAX)
            .filter(|max| *max > 0.0)
            .unwrap_or(1.0)
    }

    /// The current value of `element`, a determinate `<progress>` (one with a
    /// `value`): the attribute's number, 0 if it isn't one or is negative, at
    /// most its maximum. None for an indeterminate one.
    pub fn progress_value(&self, element: NodeRef<'gc>) -> Option<f64> {
        self.attribute_value_by_id(element, names::local::VALUE)?;
        let value = self
            .attribute_float(element, names::local::VALUE)
            .filter(|value| *value >= 0.0);
        Some(value.unwrap_or(0.0).min(self.progress_max(element)))
    }

    /// The position of `element`, a `<progress>`: its value over its maximum;
    /// none for an indeterminate one.
    pub fn progress_position(&self, element: NodeRef<'gc>) -> Option<f64> {
        Some(self.progress_value(element)? / self.progress_max(element))
    }

    /// One of the attributes a `<progress>` or a `<meter>` shows changed.
    pub(crate) fn gauge_attribute_changed(&self, element: NodeRef<'gc>) {
        if self.is_progress(element) || self.is_meter(element) {
            self.shadow_tree_changed(element);
            self.control_look_changed(element);
        }
    }
}

/// The inline style of the value in a gauge's UA shadow tree that is `ratio`
/// of it: Blink's, which a page's rules for the pseudo-element don't change.
pub(crate) fn value_style(ratio: f64) -> String {
    let percentage = number_to_string(ratio * 100.0);
    format!("inline-size: {percentage}%; block-size: 100%")
}
