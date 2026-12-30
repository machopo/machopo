//! CSS inline layout (`//third_party/blink/renderer/core/layout/inline/`):
//! an inline formatting context's content collected and shaped once, broken
//! into lines at a width, and each line built into fragments. A module is a
//! stage, in the order the content goes through them:
//!
//! - `collect`: the items of the content ([`InlineItem`]) and their text,
//!   with white space collapsed, `text-transform` applied and bidi controls
//!   put in (`InlineItemsBuilder`).
//! - `source`: where the text is in its text nodes' data (`OffsetMapping`).
//! - `content`: [`InlineContent`] (`InlineNode`), the content prepared: fonts
//!   found, the text shaped with `text` and cut into the items lines are
//!   broken from; and its lines broken at a width, around floats.
//! - `items`: what the stages hand one another. `PreparedItem` is the flat
//!   logical item stream (`InlineItem`) with first-class `OpenTag` /
//!   `CloseTag` edges, stretches of text in one style, atomic inlines,
//!   out-of-flow static-position markers, and floats; `InlineBreakToken` is
//!   a `Copy` cursor across lines, so a retry beside a float goes back to a
//!   line's start with no heap cloning.
//! - `break_lines`: `InlineLayout`, the pull-based greedy line breaker
//!   (`LineBreaker::NextLine`) handling `white-space`, `overflow-wrap`,
//!   `tab-size`, soft hyphens, hanging whitespace, and inline edge gluing.
//! - `widths`: min-content and max-content widths, without breaking lines.
//! - `line_box`: `StyleMetrics` / `LineBoxMetrics`, CSS 2 §10.8 and CSS
//!   Inline 3 §4.2.3 aligned subtrees (`top`/`bottom`, placed by the line's
//!   height, and `middle`/`text-top`/`text-bottom`, by their own, vs the
//!   other `vertical-align`s) and line-height distribution; bidi
//!   reordering and alignment (`InlineBoxState`, `LogicalLineBuilder`).
//! - `fragments`: the lines turned into text and inline box fragments
//!   (`FragmentItemsBuilder`).
//!
//! An inline element's start and end edges (margin, border, padding) are
//! the `OpenTag` / `CloseTag` items, kept with the content next to them so
//! the edges take room on the line without changing its height. Each line
//! then gets one `InlineBoxFragment` per element on it, sliced at line
//! breaks (`box-decoration-break: slice`).
//!
//! An atomic inline (an `inline-block`, an `<img>`) is a box of the box
//! tree, which lays it out when the lines are broken ([`AtomicInlines`]);
//! here it is a `PreparedItem::Atomic` of its margin box's size, on the
//! baseline.

mod break_lines;
mod collect;
mod content;
mod fragments;
mod items;
mod line_box;
mod source;
#[cfg(test)]
mod tests;
mod widths;

pub(crate) use self::collect::{InlineItem, collapsed_visible_text};
pub(crate) use self::content::{
    AtomicInlines, AtomicLayout, FloatBand, FloatBands, InlineContent, Owner, PassedUp, TextPlaced,
};
pub(crate) use self::fragments::{Edge, relative_offset};
pub(crate) use self::items::TextStyles;
pub(crate) use self::line_box::TextLine;
pub(crate) use self::source::TextSource;
