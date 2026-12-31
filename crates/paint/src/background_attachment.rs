//! What a background moves with (`background-attachment`): `scroll`, the box
//! it is of; `fixed`, nothing, its frame's viewport showing through the box;
//! `local`, the content the box scrolls.
//!
//! A fixed one is painted under a transform node fixed to the viewport, as
//! big as that, and cut to the box by a clip node in the box's space
//! (Blink's `kFixedAttachmentBackground` items, under the `BackgroundClip`
//! property node): the compositor scrolls the clip over it, so scrolling
//! paints nothing again. Blink does so where it is the box's only
//! background and square, and otherwise paints the box again each time the
//! viewport scrolls, which the scroll then waits for; machopo's compositor
//! never waits for the main thread, so every fixed one is painted this way.

use computed_style::{BackgroundAttachment, BackgroundBox, BackgroundClip, ComputedStyle, Sides};
use gfx::{PointF, RRectF, RectF, SizeF, Transform};
use layout::{BoxFragment, BoxRole, FragmentLink, InlineBoxFragment, LineFragment};
use rustc_hash::FxHashMap;

use crate::property_trees::{NodeKey, NodeRole};
use crate::{
    BoxGeometry, ClipNodeId, FragmentProperties, PrePaint, PropertyTreeState, TransformNodeId,
    WalkContext, border_radii, column_cells, inside_border, snap, table_cells, table_grid,
    table_part, theme,
};

/// Which of the backgrounds painted with a fragment one is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum BackgroundPart {
    /// The canvas's, of a layout view.
    Canvas,
    /// Its box's own.
    Own,
    /// A row group's or row's, in a cell of it, by its place among them.
    Cell(usize),
    /// A table's column's, in a cell that starts in it: each by its place.
    Column { column: usize, cell: usize },
    /// An inline element's, on a line: each by its place.
    Inline { line: usize, inline_box: usize },
}

/// The state a fragment's backgrounds fixed to its frame's viewport are
/// painted under.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FixedBackgrounds {
    /// What the viewport doesn't scroll.
    transform: TransformNodeId,
    /// The viewport, there: what they are placed and sized in.
    pub(crate) viewport: RectF,
    /// What cuts each to where it is painted: one for each box a layer is
    /// clipped to. The canvas's has none.
    clips: FxHashMap<(BackgroundPart, BackgroundBox), ClipNodeId>,
}

impl FixedBackgrounds {
    /// What the layers of `part` clipped to `clip` are painted under, where
    /// its others are under `state`. `None` if they aren't fixed.
    pub(crate) fn state(
        &self,
        part: BackgroundPart,
        clip: BackgroundClip,
        state: PropertyTreeState,
    ) -> Option<PropertyTreeState> {
        let clip = match (part, clip) {
            (BackgroundPart::Canvas, _) => state.clip,
            (_, BackgroundClip::Box(clip)) => *self.clips.get(&(part, clip))?,
            // Its mask, the text, scrolls where it would stay: they can't be
            // one item. It scrolls with the text.
            (_, BackgroundClip::Text) => return None,
        };
        Some(PropertyTreeState {
            transform: self.transform,
            clip,
            ..state
        })
    }

    /// The clip nodes, by what they are of. For debug builds' checks.
    #[cfg(debug_assertions)]
    pub(crate) fn clips(&self) -> &FxHashMap<(BackgroundPart, BackgroundBox), ClipNodeId> {
        &self.clips
    }

    #[cfg(debug_assertions)]
    pub(crate) fn transform(&self) -> TransformNodeId {
        self.transform
    }
}

/// Where a scroll container's `local` backgrounds are painted: under its
/// contents' state, in a box around all it scrolls.
pub(crate) struct LocalBackgrounds {
    pub(crate) geometry: BoxGeometry,
    pub(crate) state: PropertyTreeState,
    /// Whether the user can scroll it: what it scrolls may be a layer.
    pub(crate) scrolled_by_user: bool,
}

/// Where the layers of one background are painted.
#[derive(Clone, Copy)]
pub(crate) struct BackgroundPlace<'a> {
    /// What those that move with the box are painted under.
    pub(crate) state: PropertyTreeState,
    pub(crate) fixed: Option<(&'a FixedBackgrounds, BackgroundPart)>,
    pub(crate) local: Option<&'a LocalBackgrounds>,
}

/// The root element and the element whose background the canvas takes: the
/// root's, or else `<body>`'s (css-backgrounds, "the canvas background and
/// the root element"); not `<body>`'s if either has containment
/// (css-contain 2).
pub(crate) fn canvas_source(layout_view: &BoxFragment) -> Option<(&BoxFragment, &BoxFragment)> {
    let root = layout_view
        .children
        .first()
        .map(|link: &FragmentLink| &*link.fragment)
        .filter(|f| f.role == BoxRole::RootElement)?;
    if root.style.resolve(&root.style.background_color).a != 0 || root.style.has_background_image()
    {
        return Some((root, root));
    }
    let body = root
        .children
        .iter()
        .map(|link| &*link.fragment)
        .find(|f| f.role == BoxRole::Body)?;
    let contained = |f: &BoxFragment| layout::applies_any_containment(&f.style);
    (!contained(root) && !contained(body)).then_some((root, body))
}

/// The box `fragment`'s own background, border and shadows go around, its
/// border box at `offset`: a table's around its grid, not its captions, and a
/// fieldset's from where its legend is over the middle of its border.
pub(crate) fn own_geometry(fragment: &BoxFragment, offset: PointF) -> BoxGeometry {
    let mut rect = RectF::new(
        offset.x,
        offset.y,
        fragment.size.width,
        fragment.size.height,
    );
    if table_part(fragment) == Some(computed_style::TableDisplay::Table) {
        let grid = table_grid(fragment);
        rect = RectF::new(rect.x + grid.x, rect.y + grid.y, grid.width, grid.height);
    }
    if let Some(legend) = fragment.legend_on_border() {
        rect.y += legend.border_start;
        rect.height -= legend.border_start;
    }
    BoxGeometry {
        border_box: rect,
        border: fragment.border,
        padding: fragment.padding,
        radii: border_radii(&fragment.style, rect.size()),
        // Collapsed, its table draws its border, and where another's
        // wins, not as its style says; and a legend leaves a gap in it, where
        // the background shows.
        has_own_border: !fragment.border_collapsed && fragment.legend_on_border().is_none(),
    }
}

/// The box of the part of an inline element on one line, of a block at
/// `origin`: each line's on its own (`box-decoration-break: slice`), the
/// start's corners only where it starts, the end's where it ends.
pub(crate) fn inline_geometry(inline_box: &InlineBoxFragment, origin: PointF) -> BoxGeometry {
    let r = inline_box.rect;
    let mut radii = border_radii(&inline_box.style, r.size());
    if !inline_box.first {
        radii[0] = SizeF::new(0.0, 0.0);
        radii[3] = SizeF::new(0.0, 0.0);
    }
    if !inline_box.last {
        radii[1] = SizeF::new(0.0, 0.0);
        radii[2] = SizeF::new(0.0, 0.0);
    }
    BoxGeometry {
        border_box: RectF::new(origin.x + r.x, origin.y + r.y, r.width, r.height),
        border: inline_box.border,
        padding: inline_box.padding,
        radii,
        has_own_border: true,
    }
}

/// The box of a table part that isn't a box of its own to paint: a row
/// group, a row, a column or a column group.
pub(crate) fn part_geometry(rect: RectF) -> BoxGeometry {
    BoxGeometry {
        border_box: rect,
        border: Sides::all(0.0),
        padding: Sides::all(0.0),
        radii: [SizeF::new(0.0, 0.0); 4],
        has_own_border: false,
    }
}

/// Where in `geometry` a layer clipped to `clip` is painted; `within`, all of
/// that area instead (a cell, for its row's).
pub(crate) fn painting_area(
    style: &ComputedStyle,
    geometry: &BoxGeometry,
    within: Option<RectF>,
    clip: BackgroundClip,
    dsf: f32,
) -> RRectF {
    match (within, clip) {
        (Some(within), _) => RRectF::from_rect(snap(within, dsf)),
        (None, BackgroundClip::Box(BackgroundBox::BorderBox))
            if geometry.border_obscures_background(style, dsf) =>
        {
            geometry.shrunk_border_box(dsf)
        }
        (None, BackgroundClip::Box(clip)) => geometry.rrect(clip, dsf),
        // One clipped to the text is to the border box as well.
        (None, BackgroundClip::Text) => geometry.rrect(BackgroundBox::BorderBox, dsf),
    }
}

/// How many of `style`'s layers, from the top, are `local`.
pub(crate) fn local_on_top(style: &ComputedStyle) -> usize {
    style
        .background_layers()
        .iter()
        .take_while(|layer| layer.attachment == BackgroundAttachment::Local)
        .count()
}

impl PrePaint {
    /// The nodes of the backgrounds painted with `fragment` (at `properties`)
    /// that are fixed to its frame's viewport, if any is: its box's own
    /// under `local`, its inline elements' under `contents`. None of what is
    /// `transformed`, itself or by a box around it in its frame: a fixed
    /// background scrolls there (css-transforms 1; Blink's
    /// `BoxBackgroundPaintContext::HasBackgroundFixedToViewport`).
    pub(crate) fn fixed_backgrounds_of(
        &mut self,
        fragment: &BoxFragment,
        properties: &FragmentProperties,
        transformed: bool,
        context: &WalkContext<'_>,
        key: impl Fn(NodeRole) -> Option<NodeKey>,
    ) -> Option<Box<FixedBackgrounds>> {
        let FragmentProperties {
            offset,
            local,
            contents,
            ..
        } = *properties;
        let dsf = self.device_scale_factor;
        if fragment.role == BoxRole::LayoutView {
            let (_, source) = canvas_source(fragment)?;
            return source.style.has_fixed_background_image().then(|| {
                Box::new(FixedBackgrounds {
                    transform: self.fixed_background_transform(&key, context),
                    viewport: snap(RectF::from_size(context.viewport), dsf),
                    clips: FxHashMap::default(),
                })
            });
        }
        if transformed {
            return None;
        }
        // Where each is painted, and under what.
        let mut areas: Vec<(BackgroundPart, BackgroundBox, RRectF, PropertyTreeState)> = Vec::new();
        let mut add = |part, style: &ComputedStyle, geometry: &BoxGeometry, within, state| {
            for layer in style.background_layers() {
                let BackgroundClip::Box(clip) = layer.clip else {
                    continue;
                };
                if !layer.is_fixed() || areas.iter().any(|&(p, c, ..)| (p, c) == (part, clip)) {
                    continue;
                }
                let mut area = painting_area(style, geometry, within, layer.clip, dsf);
                if area.is_rect() && within.is_none() && clip == BackgroundBox::BorderBox {
                    area.rect = geometry.unobscured_border_box(style, dsf);
                }
                areas.push((part, clip, area, state));
            }
        };
        let fixed =
            |style: &ComputedStyle| style.has_fixed_background_image() && style.is_visible();
        if fixed(&fragment.style) {
            use computed_style::TableDisplay::{Row, RowGroup};
            if matches!(table_part(fragment), Some(RowGroup | Row)) {
                let rect = RectF::new(
                    offset.x,
                    offset.y,
                    fragment.size.width,
                    fragment.size.height,
                );
                let mut cells = Vec::new();
                table_cells(fragment, offset, &mut cells);
                for (index, cell) in cells.iter().enumerate() {
                    let part = BackgroundPart::Cell(index);
                    let geometry = part_geometry(rect);
                    add(part, &fragment.style, &geometry, Some(cell.rect), local);
                }
            } else if !theme::has_native_look(fragment) {
                let geometry = own_geometry(fragment, offset);
                let within = fragment
                    .background_inside_border
                    .then(|| inside_border(geometry.border_box, fragment.border));
                add(
                    BackgroundPart::Own,
                    &fragment.style,
                    &geometry,
                    within,
                    local,
                );
            }
        }
        if fragment.columns.iter().any(|column| fixed(&column.style)) {
            for at in column_cells(fragment, offset) {
                let style = &at.column.style;
                if fixed(style) {
                    let geometry = part_geometry(at.rect);
                    add(at.part, style, &geometry, Some(at.cell.rect), local);
                }
            }
        }
        let lines: &[LineFragment] = if fragment.fixed_background_on_lines {
            &fragment.lines
        } else {
            &[]
        };
        for (line, on_line) in lines.iter().enumerate() {
            for (inline_box, part) in on_line.boxes.iter().enumerate() {
                if fixed(&part.style) {
                    let geometry = inline_geometry(part, offset);
                    let part_of = BackgroundPart::Inline { line, inline_box };
                    add(part_of, &part.style, &geometry, None, contents);
                }
            }
        }
        if areas.is_empty() {
            return None;
        }
        let clips = areas
            .into_iter()
            .map(|(part, clip, area, state)| {
                let node = self.clip_node(
                    key(NodeRole::BackgroundClip(part, clip)),
                    state.clip,
                    state.transform,
                    area,
                );
                ((part, clip), node)
            })
            .collect();
        Some(Box::new(FixedBackgrounds {
            transform: self.fixed_background_transform(&key, context),
            viewport: snap(RectF::from_size(context.viewport), dsf),
            clips,
        }))
    }

    /// The space the viewport of the walk's frame doesn't scroll: above the
    /// scroll translation of a child frame's; in the main frame, a node that
    /// says so ([`WalkContext::fixed`]).
    fn fixed_background_transform(
        &mut self,
        key: impl Fn(NodeRole) -> Option<NodeKey>,
        context: &WalkContext<'_>,
    ) -> TransformNodeId {
        let around = context.fixed.transform;
        if context.frame.is_some() {
            return around;
        }
        let key = key(NodeRole::FixedBackground);
        self.transform_node(key, around, Transform::IDENTITY, true)
    }

    /// Where the `local` backgrounds of `fragment` are painted, if it has any
    /// and scrolls its content: as big as that and its own border around it
    /// (Blink's `BoxFragmentPainter::PaintBoxDecorationBackground` in the
    /// contents space), which its overflow clip cuts away, with its corners.
    /// Its own clip then does nothing at the border box.
    pub(crate) fn local_backgrounds(
        &self,
        fragment: &BoxFragment,
        properties: &FragmentProperties,
    ) -> Option<LocalBackgrounds> {
        if !fragment.style.has_local_background() {
            return None;
        }
        let scroll = self.trees.scroll(properties.scroll?);
        if fragment.pseudo.is_some() || fragment.node != Some(scroll.element) {
            return None;
        }
        let b = &fragment.border;
        Some(LocalBackgrounds {
            geometry: BoxGeometry {
                border_box: RectF::new(
                    scroll.container.x - scroll.origin.x - b.left,
                    scroll.container.y - scroll.origin.y - b.top,
                    scroll.contents.width.max(scroll.container.width) + b.left + b.right,
                    scroll.contents.height.max(scroll.container.height) + b.top + b.bottom,
                ),
                border: *b,
                padding: fragment.padding,
                radii: [SizeF::new(0.0, 0.0); 4],
                has_own_border: false,
            },
            state: properties.contents,
            scrolled_by_user: scroll.user_can_scroll(),
        })
    }
}
