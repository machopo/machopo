//! `<fieldset>` and its rendered legend (HTML's rendering section, "The
//! fieldset and legend elements"; Blink's `LayoutFieldset` and
//! `FieldsetLayoutAlgorithm`).
//!
//! A fieldset with a rendered legend has two children: the legend, laid out
//! across the fieldset's border at the block start, and an anonymous box with
//! everything else, which is as its `display` says inside (a flex or grid
//! fieldset is one there) and has its padding. Without one it is laid out as
//! any flow root, flex or grid container is, with no box in between.
//!
//! The fieldset is a leaf to taffy, as a table is. Its padding stays its own
//! there, so that taffy sizes it as it does any box: the legend is laid out in
//! its content box, and the room the legend takes past the border is content
//! above the rest's.

use std::sync::Arc;

use computed_style::{
    ComputedStyle, Contain, Display, LengthPercentageOrAuto, OverflowClipMargin, ScrollBehavior,
    Sides,
};
use gfx::{PointF, RectF, SizeF};
use taffy::{
    AlignItemsKeyword, AvailableSpace, LayoutInput, LayoutOutput, OofCandidates,
    OofPositioningArea, RequestedAxis, ResolveOrZero, RunMode, SizingMode, compute_leaf_layout,
};

use crate::inline::{Edge, relative_offset};
use crate::logical::{
    BoxStrut, LogicalOffset, LogicalSize, PhysicalSide, WritingModeConverter, start_sides,
};
use crate::{
    BoxRole, BoxTree, Child, ContentContext, LayoutBox, LayoutDriver, LegendOnBorder, RareBox,
    applied_containment, content_box_inset, definite_height, physical_sides, physical_size, table,
    taffy_direction, visible_overflow,
};

/// The style a fieldset's box goes by: whatever its `display`, a flow root or
/// an atomic one, or if `lays_out_contents`, with no content box to do it, the
/// flex or grid container that `display` says. That box scrolls them too, not
/// this one; and neither clips them anywhere but at its padding box, whatever
/// its `overflow-clip-margin`, as in Blink. The computed values stay.
pub(crate) fn fieldset_style(
    style: Arc<ComputedStyle>,
    lays_out_contents: bool,
) -> Arc<ComputedStyle> {
    let style = without_clip_margin(style);
    let display = match style.display {
        Display::None | Display::Contents => return style,
        Display::Flex | Display::Grid | Display::InlineFlex | Display::InlineGrid
            if lays_out_contents =>
        {
            return style;
        }
        Display::Inline
        | Display::InlineBlock
        | Display::InlineFlex
        | Display::InlineGrid
        | Display::WebkitInlineBox
        | Display::InlineTable => Display::InlineBlock,
        _ => Display::FlowRoot,
    };
    let style = with_display(style, display);
    if lays_out_contents || !style.clips_overflow() {
        return style;
    }
    visible_overflow(&style)
}

fn without_clip_margin(mut style: Arc<ComputedStyle>) -> Arc<ComputedStyle> {
    let none = OverflowClipMargin::initial();
    if style.rare.overflow_clip_margin != none {
        Arc::make_mut(&mut style).rare_mut().overflow_clip_margin = none;
    }
    style
}

/// The style a rendered legend's box goes by: blockified, though not its
/// computed value.
pub(crate) fn legend_style(style: Arc<ComputedStyle>) -> Arc<ComputedStyle> {
    let display = style.display.blockified();
    with_display(style, display)
}

fn with_display(style: Arc<ComputedStyle>, display: Display) -> Arc<ComputedStyle> {
    if style.display == display {
        return style;
    }
    Arc::new(ComputedStyle {
        display,
        ..ComputedStyle::clone(&style)
    })
}

/// The style of the box with a fieldset's contents but its rendered legend:
/// what HTML says it has of the fieldset's computed `style` (Blink's
/// `LayoutFieldset::UpdateAnonymousChildStyle`).
pub(crate) fn content_style(style: &ComputedStyle) -> Arc<ComputedStyle> {
    let display = match style.display {
        Display::Flex | Display::InlineFlex => Display::Flex,
        Display::Grid | Display::InlineGrid => Display::Grid,
        _ => Display::FlowRoot,
    };
    let mut content = ComputedStyle::clone(&table::anonymous_style(style, display));
    content.unicode_bidi = style.unicode_bidi;
    content.overflow_x = style.overflow_x;
    content.overflow_y = style.overflow_y;
    content.text_overflow = style.text_overflow;
    content.surround_mut().padding = style.surround.padding.clone();
    if style.has_border_radius() {
        content.rare_mut().border_radius = style.rare.border_radius.clone();
    }
    if style.rare.scroll_behavior != ScrollBehavior::Auto {
        content.rare_mut().scroll_behavior = style.rare.scroll_behavior;
    }
    // Its scrollbars are the fieldset's, whose `scrollbar-color` it inherits.
    if style.rare.scrollbar_width != content.rare.scrollbar_width
        || style.rare.webkit_scrollbars.is_some()
    {
        let rare = content.rare_mut();
        rare.scrollbar_width = style.rare.scrollbar_width;
        rare.webkit_scrollbars = style.rare.webkit_scrollbars.clone();
    }
    let flex = content.flex_mut();
    flex.align_content = style.flex.align_content;
    flex.align_items = style.flex.align_items;
    flex.justify_content = style.flex.justify_content;
    flex.justify_items = style.flex.justify_items;
    flex.flex_direction = style.flex.flex_direction;
    flex.flex_wrap = style.flex.flex_wrap;
    flex.row_gap = style.flex.row_gap.clone();
    flex.column_gap = style.flex.column_gap.clone();
    if display == Display::Grid {
        let rare = content.rare_mut();
        rare.grid_template_columns = style.rare.grid_template_columns.clone();
        rare.grid_template_rows = style.rare.grid_template_rows.clone();
        rare.grid_template_areas = style.rare.grid_template_areas.clone();
        rare.grid_auto_columns = style.rare.grid_auto_columns.clone();
        rare.grid_auto_rows = style.rare.grid_auto_rows.clone();
        rare.grid_auto_flow = style.rare.grid_auto_flow;
    }
    Arc::new(content)
}

/// The two boxes in a fieldset that has a rendered legend.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FieldsetParts {
    pub(crate) legend: usize,
    /// The one with the rest of its contents (Blink's
    /// `LayoutFieldset::FindAnonymousFieldsetContentBox`).
    pub(crate) content: usize,
}

impl BoxTree {
    /// Box `index`'s, if it is a fieldset's with a rendered legend.
    pub(crate) fn fieldset_parts(&self, index: usize) -> Option<FieldsetParts> {
        let &[legend, content] = self.boxes[index].children.as_slice() else {
            return None;
        };
        let (legend, content) = (usize::from(legend), usize::from(content));
        matches!(self.boxes[content].role, BoxRole::FieldsetContent(_))
            .then_some(FieldsetParts { legend, content })
    }

    /// The box that holds the content of box `index`'s element: itself, but
    /// for a fieldset's with a rendered legend.
    pub(crate) fn content_holder(&self, index: usize) -> usize {
        self.fieldset_parts(index)
            .map_or(index, |parts| parts.content)
    }

    /// Gives a fieldset's box `index` its rendered `legend` and the rest of
    /// its `content`, in a box in `style` ([`content_style`]).
    pub(crate) fn set_fieldset_content(
        &mut self,
        cx: &mut ContentContext<'_>,
        index: usize,
        legend: taffy::NodeId,
        style: Arc<ComputedStyle>,
        content: Vec<Child>,
    ) {
        cx.stats.built = cx.stats.built.wrapping_add(1);
        let fieldset = self.boxes[index].node.expect("a fieldset's box");
        let anonymous = self.allocate(LayoutBox::new(
            None,
            BoxRole::FieldsetContent(fieldset),
            style,
            &self.calcs,
        ));
        self.boxes[anonymous].parent = Some(index);
        self.set_content(cx, anonymous, content);
        self.boxes[usize::from(legend)].parent = Some(index);
        self.boxes[index].children = vec![legend, anonymous.into()];
        for child in [usize::from(legend), anonymous] {
            self.resolve_in_container(child);
        }
    }
}

/// Where a rendered legend goes along its fieldset's block direction.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LegendBlockPlace {
    /// Its border box's start, from the fieldset's border box's.
    offset: f32,
    /// How far its margin box goes past the fieldset's border, which is how
    /// far down the rest of the contents start.
    past_border: f32,
    /// How far down the border is painted: where the legend is over its
    /// middle, within the room the legend takes.
    border_start: f32,
}

/// Where a legend whose border box is `size` high goes over a fieldset's
/// border `border` high: its border box is centred on it, as long as its
/// margin box stays in the room there is, the border's or as much more as it
/// takes itself. Its margins count, as HTML has it and Gecko
/// (`nsFieldSetFrame::Reflow`) and WebKit do; Blink leaves out the one at the
/// start.
fn place_legend_block(border: f32, size: f32, margin: BoxStrut) -> LegendBlockPlace {
    let centred = (border - size) / 2.0;
    let past_border = (margin.block_start + size + margin.block_end - border).max(0.0);
    LegendBlockPlace {
        offset: centred
            .min(border - margin.block_end - size)
            .max(margin.block_start),
        past_border,
        border_start: (margin.block_start - centred).min(past_border).max(0.0),
    }
}

/// What is known of a fieldset with its width, which its contents are laid out
/// by.
pub(crate) struct FieldsetBox {
    padding: taffy::Rect<f32>,
    border: taffy::Rect<f32>,
    /// Both.
    inset: taffy::Rect<f32>,
    /// Its content box's width.
    width: f32,
    /// Its content box's height, if it has one of its own.
    height: Option<f32>,
}

/// A rendered legend laid out in its fieldset, which has yet to have its size.
pub(crate) struct PlacedLegend {
    /// Its border box's corner in the fieldset's border box.
    offset: LogicalOffset,
    /// Its border box's.
    size: SizeF,
    /// Its edges, its `auto` margins what they came to.
    edge: Edge,
    /// How far its `position: relative` moves it.
    relative: PointF,
    /// [`LegendBlockPlace::past_border`].
    past_border: f32,
    /// [`LegendBlockPlace::border_start`].
    border_start: f32,
}

/// Fieldsets' layout, for each way the tree is laid out.
pub(crate) trait FieldsetCompute: LayoutDriver + Sized {
    /// Lays out box `index`, a fieldset's with a rendered legend.
    fn compute_fieldset(
        &mut self,
        index: usize,
        parts: FieldsetParts,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        let style = self.tree().boxes[index].taffy_style.clone();
        // As wide as the wider of the two asks for, in the room there is.
        let (min, max) = if inputs.known_dimensions.width.is_some() {
            (0.0, 0.0)
        } else {
            (
                self.fieldset_contents_width(parts, AvailableSpace::MinContent),
                self.fieldset_contents_width(parts, AvailableSpace::MaxContent),
            )
        };
        let calc = |handle, basis| self.resolve_calc_value(handle, basis);
        let output = compute_leaf_layout(
            LayoutInput {
                run_mode: RunMode::ComputeSize,
                axis: RequestedAxis::Horizontal,
                ..inputs
            },
            &style,
            calc,
            |_, available| taffy::Size {
                width: match available.width {
                    AvailableSpace::Definite(room) => room.min(max).max(min),
                    AvailableSpace::MinContent => min,
                    AvailableSpace::MaxContent => max,
                },
                height: 0.0,
            },
        );
        if inputs.run_mode == RunMode::ComputeSize && inputs.axis == RequestedAxis::Horizontal {
            return output;
        }
        let width = output.size.width;
        let inputs = LayoutInput {
            known_dimensions: taffy::Size {
                width: Some(width),
                ..inputs.known_dimensions
            },
            ..inputs
        };

        let base = inputs.parent_size.width;
        let padding = style.padding.resolve_or_zero(base, calc);
        let border = style.border.resolve_or_zero(base, calc);
        let inset = taffy::Rect {
            left: padding.left + border.left,
            right: padding.right + border.right,
            top: padding.top + border.top,
            bottom: padding.bottom + border.bottom,
        };
        let fieldset = FieldsetBox {
            padding,
            border,
            inset,
            width: (width - inset.left - inset.right).max(0.0),
            height: definite_height(&style, &inputs, inset, calc),
        };
        let legend = self.lay_out_legend(index, parts.legend, &fieldset, inputs.run_mode);
        let content_width = width - border.left - border.right;
        // In `height` of a content box of its own, which is definite, or as
        // much as it takes.
        let content_inputs = |height: Option<f32>| LayoutInput {
            known_dimensions: taffy::Size {
                width: Some(content_width),
                height: height.map(|height| height + padding.top + padding.bottom),
            },
            known_dimensions_are_definite: taffy::Size {
                width: true,
                height: true,
            },
            // Its padding, the fieldset's, is of what that one's is.
            parent_size: taffy::Size {
                width: base,
                height: None,
            },
            available_space: taffy::Size {
                width: AvailableSpace::Definite(content_width),
                height: AvailableSpace::MaxContent,
            },
            sizing_mode: SizingMode::InherentSize,
            run_mode: inputs.run_mode,
            axis: RequestedAxis::Both,
            vertical_margins_are_collapsible: taffy::Line::FALSE,
        };
        // What the legend takes past the border, the rest hasn't.
        let mut own_height = fieldset.height.map(|height| height - legend.past_border);
        // Nor is it less than its contents take where its `aspect-ratio` made
        // it, as a block isn't (CSS Sizing 4 §5.1.1; Blink's fieldsets are).
        let is_at_least_contents = style.aspect_ratio.is_some()
            && style.size.height.is_auto()
            && style.min_size.height.is_auto()
            && !style.overflow.y.is_scroll_container();
        if let Some(height) = own_height.filter(|_| is_at_least_contents) {
            let contents = self
                .compute_child_layout(
                    parts.content.into(),
                    LayoutInput {
                        run_mode: RunMode::ComputeSize,
                        ..content_inputs(None)
                    },
                )
                .size
                .height;
            own_height = Some(height.max(contents - padding.top - padding.bottom));
        }
        let mut content =
            self.compute_child_layout(parts.content.into(), content_inputs(own_height));

        let measured = taffy::Size {
            width: fieldset.width,
            height: legend.past_border + content.size.height - padding.top - padding.bottom,
        };
        let calc = |handle, basis| self.resolve_calc_value(handle, basis);
        let mut output = compute_leaf_layout(inputs, &style, calc, |_, _| measured);
        output.margins_can_collapse_through = false;
        let contain = applied_containment(&self.tree().boxes[index].style);
        // Never without room for the legend; but as if it weren't there with
        // size containment.
        if !contain.contains(Contain::SIZE) {
            output.size.height = output
                .size
                .height
                .max(inset.top + inset.bottom + legend.past_border);
        }
        if inputs.run_mode != RunMode::PerformLayout {
            return output;
        }
        // Where a `max-height` leaves the rest less room than it takes, it is
        // laid out again in that much, which it overflows, or scrolls in; and
        // which its percentages are of, as Blink has it.
        let room = output.size.height - inset.top - inset.bottom - legend.past_border;
        if fieldset.height.is_none() && measured.height - legend.past_border > room {
            content = self.compute_child_layout(parts.content.into(), content_inputs(Some(room)));
        }
        self.tree_mut()
            .place_fieldset_parts(index, parts, &fieldset, legend, content, &mut output);
        if contain.contains(Contain::LAYOUT) {
            output.baselines.first = None;
        }
        output
    }

    /// How wide the content box of a fieldset is by its contents: the wider of
    /// its legend's margin box and the rest.
    fn fieldset_contents_width(&mut self, parts: FieldsetParts, space: AvailableSpace) -> f32 {
        let legend = self.width(parts.legend.into(), space, None);
        let content = self.width(parts.content.into(), space, None);
        // Its padding is the fieldset's, which counts it.
        let inset = content_box_inset(
            &self.tree().boxes[parts.content].taffy_style,
            None,
            &self.tree().calcs,
        );
        legend.max(content - inset.left - inset.right)
    }

    /// Lays out (or only measures, as `run_mode` says) `legend` in the content
    /// box of box `index`, `fieldset`: as wide as its content if its `width` is
    /// `auto`, and put there as a block is, by its margins and its
    /// `justify-self` (HTML; as Gecko does by its `align`. Blink and WebKit go
    /// by its `text-align` instead, inherited or not).
    fn lay_out_legend(
        &mut self,
        index: usize,
        legend: usize,
        fieldset: &FieldsetBox,
        run_mode: RunMode,
    ) -> PlacedLegend {
        let laid_out = self.lay_out_in(
            legend.into(),
            AvailableSpace::Definite(fieldset.width),
            fieldset.height,
            run_mode,
        );
        let container = &self.tree().boxes[index].style;
        let writing_direction = container.writing_direction();
        let b = &self.tree().boxes[legend];
        let mut edge = Edge::of(&b.style, fieldset.width);
        let mut margin = BoxStrut::from_physical(edge.margin, writing_direction);
        let margin_box = LogicalSize::from_physical(laid_out.margin_box, writing_direction);
        let size = LogicalSize::new(
            margin_box.inline_size - margin.inline_sum(),
            margin_box.block_size - margin.block_sum(),
        );
        // What the legend leaves of the room, which its `auto` margins take.
        let left_over = (fieldset.width - margin_box.inline_size).max(0.0);
        let is_auto = |side| {
            let margin = &b.style.surround.margin;
            let margin = match side {
                PhysicalSide::Top => &margin.top,
                PhysicalSide::Right => &margin.right,
                PhysicalSide::Bottom => &margin.bottom,
                PhysicalSide::Left => &margin.left,
            };
            *margin == LengthPercentageOrAuto::Auto
        };
        let (start, _) = start_sides(writing_direction);
        let mut shift = 0.0;
        match (is_auto(start), is_auto(start.opposite())) {
            (true, true) => {
                margin.inline_start = left_over / 2.0;
                margin.inline_end = left_over / 2.0;
            }
            (true, false) => margin.inline_start = left_over,
            (false, true) => margin.inline_end = left_over,
            (false, false) => {
                let justify = b
                    .taffy_style
                    .justify_self
                    .unwrap_or(taffy::AlignItems::NORMAL)
                    .resolve_self_relative(
                        taffy_direction(&b.style),
                        taffy_direction(container),
                        true,
                    );
                shift = match justify.keyword {
                    AlignItemsKeyword::Center => left_over / 2.0,
                    AlignItemsKeyword::End | AlignItemsKeyword::FlexEnd => left_over,
                    _ => 0.0,
                };
            }
        }
        edge.margin = margin.to_physical(writing_direction);
        let inset = BoxStrut::from_physical(physical_sides(fieldset.inset), writing_direction);
        let border = BoxStrut::from_physical(physical_sides(fieldset.border), writing_direction);
        let place = place_legend_block(border.block_start, size.block_size, margin);
        PlacedLegend {
            offset: LogicalOffset::new(
                inset.inline_start + margin.inline_start + shift,
                place.offset,
            ),
            size: size.to_physical(writing_direction),
            edge,
            relative: relative_offset(&b.style, fieldset.width, fieldset.height),
            past_border: place.past_border,
            border_start: place.border_start,
        }
    }
}

impl<D: LayoutDriver> FieldsetCompute for D {}

impl BoxTree {
    /// Puts the boxes in a fieldset where they go now that it, box `index`,
    /// has its size, `output`'s, which takes from them the out-of-flow boxes
    /// they pass up and its baseline: the contents', not the legend's.
    fn place_fieldset_parts(
        &mut self,
        index: usize,
        parts: FieldsetParts,
        fieldset: &FieldsetBox,
        legend: PlacedLegend,
        mut content: LayoutOutput,
        output: &mut LayoutOutput,
    ) {
        let writing_direction = self.boxes[index].style.writing_direction();
        let converter = WritingModeConverter::new(writing_direction, physical_size(output.size));
        let at = converter.to_physical_offset(legend.offset, legend.size);
        let legend_at = taffy::Point {
            x: at.x + legend.relative.x,
            y: at.y + legend.relative.y,
        };
        let size = taffy::Size {
            width: legend.size.width,
            height: legend.size.height,
        };
        self.place(parts.legend, legend_at, size, &legend.edge);

        let border = fieldset.border;
        self.boxes[index].rare = Some(Arc::new(RareBox::Legend(LegendOnBorder {
            border_start: legend.border_start,
            cutout: RectF::new(
                at.x,
                0.0,
                legend.size.width,
                border.top + legend.past_border,
            ),
        })));
        let start = BoxStrut::from_physical(physical_sides(border), writing_direction);
        let at = converter.to_physical_offset(
            LogicalOffset::new(start.inline_start, start.block_start + legend.past_border),
            physical_size(content.size),
        );
        let content_at = taffy::Point { x: at.x, y: at.y };
        let edge = Edge {
            margin: Sides::all(0.0),
            padding: physical_sides(fieldset.padding),
            border: Sides::all(0.0),
        };
        self.place(parts.content, content_at, content.size, &edge);

        let mut candidates = OofCandidates::new();
        let legends = self.boxes[parts.legend].oof_candidates.take();
        for (mut theirs, at) in [
            (legends, legend_at),
            (content.oof_candidates.take(), content_at),
        ] {
            theirs.translate(at);
            candidates.append(&mut theirs);
        }
        output.oof_candidates = candidates;
        output.oof_positioning_area = Some(OofPositioningArea {
            size: taffy::Size {
                width: (output.size.width - border.left - border.right).max(0.0),
                height: (output.size.height - border.top - border.bottom).max(0.0),
            },
            offset: taffy::Point {
                x: border.left,
                y: border.top,
            },
        });
        output.baselines.first = content
            .baselines
            .first
            .map(|baseline| content_at.y + baseline);
    }
}
