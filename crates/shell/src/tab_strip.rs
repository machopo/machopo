//! The tab strip (Chromium's `TabStrip`, with its `Tab`s and
//! `NewTabButton`): a row above the toolbar, each tab's title and close
//! button, and a button for a new tab, one view of the browser UI's tree.
//! It knows only which tabs there are, their titles and which is active; what
//! a click does goes to the browser view as a message, whose `TabStripModel`
//! has the tabs. It works out where its tabs are itself: they paint into one
//! another (the line between two depends on both, the active one goes over
//! the others). When a tab opens or closes, the others move and get narrower
//! or wider, as Safari's do.

use compositor_paint::{
    ColorInterpolation, DisplayItemList, GradientShader, GradientShaderKind, GradientStop,
    PaintFlags, PaintOp, TileMode,
};
use gfx::{Affine, Color, PointF, RRectF, RectF, SizeF};
use protocol::TabId;
use ui::taffy::{AvailableSpace, Size};
use ui::{
    Animated, AnimationStep, Component, CreateCtx, EventCtx, Handled, MeasureCtx, PaintCtx,
    PointerButton, PointerEvent, TextContexts, View,
};

use crate::browser_view::Command;
use crate::chrome::{BrowserUi, UiMessage};
use crate::theme::{BrowserTheme, ColorToken, SizeToken, motion};

/// CSS px, above the toolbar.
pub const HEIGHT: f32 = 34.0;

/// The theme's sizes the strip lays its tabs out with, CSS px: kept, so
/// that where its parts are can be asked without a context. Every theme has
/// the same.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Metrics {
    /// Where the first tab starts.
    padding: f32,
    /// The tabs' top: the strip's background shows above them.
    tab_top: f32,
    tab_max: f32,
    tab_min: f32,
    /// Narrower tabs have a close button only when active.
    close_min: f32,
    radius: f32,
    title_padding: f32,
    font_size: f32,
    close: f32,
    close_margin: f32,
    new_tab: f32,
    gap: f32,
    /// How far the end of a title too long fades out.
    fade: f32,
}

impl Metrics {
    fn new(theme: &BrowserTheme) -> Self {
        Self {
            padding: theme.size(SizeToken::TabStripPadding),
            tab_top: theme.size(SizeToken::TabTop),
            tab_max: theme.size(SizeToken::TabMaxWidth),
            tab_min: theme.size(SizeToken::TabMinWidth),
            close_min: theme.size(SizeToken::TabCloseMinWidth),
            radius: theme.size(SizeToken::TabRadius),
            title_padding: theme.size(SizeToken::TabTitlePadding),
            font_size: theme.size(SizeToken::TabFontSize),
            close: theme.size(SizeToken::TabClose),
            close_margin: theme.size(SizeToken::TabCloseMargin),
            new_tab: theme.size(SizeToken::NewTabButton),
            gap: theme.size(SizeToken::TabGap),
            fade: theme.size(SizeToken::TabFade),
        }
    }
}

/// What is under a point in the strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Tab(TabId),
    /// A tab's close button.
    Close(TabId),
    NewTab,
    Nothing,
}

/// What a click in the strip asks of the view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Activate(TabId),
    Close(TabId),
    NewTab,
}

/// A tab, and where it is drawn now: where it belongs, or on its way there.
struct Tab {
    id: TabId,
    title: String,
    /// Its left edge.
    x: Animated,
    width: Animated,
}

pub struct TabStrip {
    width: f32,
    m: Metrics,
    tabs: Vec<Tab>,
    /// Where the tabs end, which the new tab button follows. On its way with
    /// them, but not the last one's right edge: once that one is closed, the
    /// next to last has to get there first.
    end: Animated,
    active: usize,
    /// Where the pointer is, over the strip: what is under it changes as the
    /// tabs move.
    pointer: Option<PointF>,
    hovered: Option<Part>,
    /// What a button went down on, and which: the up on the same finishes
    /// the click.
    pressed: Option<(Part, PointerButton)>,
    /// The tab a click asked to close, until the tabs change.
    closing: Option<TabId>,
    /// The tabs' width before some were closed with the mouse, until it
    /// leaves the strip (Chromium's `in_tab_close_`).
    kept_width: Option<f32>,
}

impl TabStrip {
    pub fn new(theme: &BrowserTheme) -> Self {
        Self {
            width: 0.0,
            m: Metrics::new(theme),
            tabs: Vec::new(),
            end: Animated::new(0.0),
            active: 0,
            pointer: None,
            hovered: None,
            pressed: None,
            closing: None,
            kept_width: None,
        }
    }

    /// The strip's width, CSS px. A new one has every tab where it belongs
    /// at once.
    pub fn set_width(&mut self, width: f32) {
        if width != self.width {
            self.width = width;
            self.kept_width = None;
            self.lay_out(Animated::snap_to);
            self.update_hover();
        }
    }

    /// Shows the tabs of `props`; `go` sends an edge or a width of theirs
    /// where it belongs now. Whether the strip shows anything differently.
    pub fn set_tabs(&mut self, props: &TabStripProps, go: impl FnMut(&mut Animated, f32)) -> bool {
        let titles = self.tabs.iter().map(|tab| (tab.id, tab.title.as_str()));
        if self.active == props.active && titles.eq(props.tabs()) {
            return false;
        }
        self.active = props.active;
        if self
            .tabs
            .iter()
            .map(|tab| tab.id)
            .eq(props.tabs.iter().copied())
        {
            for (tab, title) in self.tabs.iter_mut().zip(&props.titles) {
                tab.title.clone_from(title);
            }
        } else {
            self.kept_width = self.width_to_keep(&props.tabs);
            self.closing = None;
            let first = self.tabs.is_empty();
            self.replace_tabs(props);
            if first {
                self.lay_out(Animated::snap_to);
            } else {
                self.lay_out(go);
            }
        }
        self.update_hover();
        true
    }

    /// The width the tabs keep as they become `tabs`, if they do: one was
    /// closed with the mouse, and the next one's close button comes to where
    /// that one's was. Not if it was the last, after which none comes.
    fn width_to_keep(&self, tabs: &[TabId]) -> Option<f32> {
        let closing = self.closing?;
        let others = self
            .tabs
            .iter()
            .map(|tab| tab.id)
            .filter(|&id| id != closing);
        let keeps = self.tabs.last()?.id != closing && others.eq(tabs.iter().copied());
        keeps.then(|| self.tab_width())
    }

    /// Takes the tabs of `props`: those there before where they are drawn
    /// now, a new one where it comes in from, which is where what is after it
    /// is.
    fn replace_tabs(&mut self, props: &TabStripProps) {
        let mut old = std::mem::take(&mut self.tabs);
        let width = self.width_for(props.tabs().count());
        let mut after = self.end;
        for (id, title) in props.tabs().rev() {
            let tab = match old.iter().position(|tab| tab.id == id) {
                Some(at) => Tab {
                    title: title.to_owned(),
                    ..old.swap_remove(at)
                },
                None => Tab {
                    id,
                    title: title.to_owned(),
                    x: after,
                    // It slides in, it isn't stretched.
                    width: Animated::new(width),
                },
            };
            after = tab.x;
            self.tabs.push(tab);
        }
        self.tabs.reverse();
    }

    /// Sends each tab, and the end, where it belongs.
    fn lay_out(&mut self, mut go: impl FnMut(&mut Animated, f32)) {
        let width = self.tab_width();
        let mut at = 0.0;
        for tab in &mut self.tabs {
            go(&mut tab.x, self.m.padding + at * width);
            go(&mut tab.width, width);
            at += 1.0;
        }
        go(&mut self.end, self.m.padding + at * width);
    }

    /// Each that is on its way goes on by `advance`. Whether any changed.
    fn advance(&mut self, mut advance: impl FnMut(&mut Animated) -> bool) -> bool {
        let mut changed = advance(&mut self.end);
        for tab in &mut self.tabs {
            changed |= advance(&mut tab.x);
            changed |= advance(&mut tab.width);
        }
        if changed {
            self.update_hover();
        }
        changed
    }

    /// The tabs' titles, in order.
    pub fn titles(&self) -> Vec<&str> {
        self.tabs.iter().map(|tab| tab.title.as_str()).collect()
    }

    /// Where the tabs have to end: the new tab button stays right of them.
    fn tabs_right(&self) -> f32 {
        (self.width - self.m.new_tab - 2.0 * self.m.gap).max(self.m.padding)
    }

    /// Each tab's width, once it is there: as wide as there is room for,
    /// between the least and the most.
    pub fn tab_width(&self) -> f32 {
        self.width_for(self.tabs.len())
    }

    fn width_for(&self, count: usize) -> f32 {
        self.kept_width.unwrap_or_else(|| {
            let room = self.tabs_right() - self.m.padding;
            (room / count.max(1) as f32).clamp(self.m.tab_min, self.m.tab_max)
        })
    }

    /// Where a tab is now, what shows of it and what is still under the next
    /// one.
    pub fn tab_rect(&self, index: usize) -> RectF {
        let tab = &self.tabs[index];
        RectF::new(
            tab.x.value(),
            self.m.tab_top,
            tab.width.value(),
            HEIGHT - self.m.tab_top,
        )
    }

    /// What shows of a tab: one that comes in is under what is after it.
    fn shown_rect(&self, index: usize) -> RectF {
        let tab = self.tab_rect(index);
        let next = self.tabs.get(index.saturating_add(1));
        let next = next.map_or(self.end, |next| next.x).value();
        let width = tab.width.min(next - tab.x).max(0.0);
        RectF::new(tab.x, tab.y, width, tab.height)
    }

    fn has_close(&self, index: usize) -> bool {
        self.tab_width() >= self.m.close_min || index == self.active
    }

    pub fn close_rect(&self, index: usize) -> RectF {
        let tab = self.tab_rect(index);
        RectF::new(
            tab.right() - self.m.close_margin - self.m.close,
            tab.y + (tab.height - self.m.close) / 2.0,
            self.m.close,
            self.m.close,
        )
    }

    /// Right after the last tab, or at the strip's end once the tabs
    /// overflow it.
    pub fn new_tab_rect(&self) -> RectF {
        RectF::new(
            self.end.value().min(self.tabs_right()) + self.m.gap,
            self.m.tab_top + (HEIGHT - self.m.tab_top - self.m.new_tab) / 2.0,
            self.m.new_tab,
            self.m.new_tab,
        )
    }

    /// Where a tab's title goes: up to its close button, if it has one.
    fn title_rect(&self, index: usize) -> RectF {
        let tab = self.tab_rect(index);
        let right = if self.has_close(index) {
            self.close_rect(index).x - self.m.gap
        } else {
            tab.right() - self.m.title_padding
        };
        let x = tab.x + self.m.title_padding;
        RectF::new(x, tab.y, (right - x).max(0.0), tab.height)
    }

    /// What is drawn at `point` now.
    pub fn part_at(&self, point: PointF) -> Part {
        if self.new_tab_rect().contains(point) {
            return Part::NewTab;
        }
        if point.x >= self.tabs_right() {
            return Part::Nothing;
        }
        let mut tabs = self.tabs.iter().enumerate();
        let Some((index, tab)) = tabs.find(|(index, _)| self.shown_rect(*index).contains(point))
        else {
            return Part::Nothing;
        };
        if self.has_close(index) && self.close_rect(index).inset(-2.0).contains(point) {
            Part::Close(tab.id)
        } else {
            Part::Tab(tab.id)
        }
    }

    /// What is under the pointer may have changed. Whether anything shows
    /// differently.
    fn update_hover(&mut self) -> bool {
        let part = self.pointer.map(|pointer| self.part_at(pointer));
        let hovered = part.filter(|part| *part != Part::Nothing);
        std::mem::replace(&mut self.hovered, hovered) != hovered
    }

    /// The pointer moved to `point`. Whether anything shows differently.
    pub fn mouse_move(&mut self, point: PointF) -> bool {
        self.pointer = Some(point);
        self.update_hover()
    }

    /// The pointer left the strip: the tabs take the room those closed left;
    /// `go` as [`Self::set_tabs`]'s. Whether anything shows differently.
    pub fn mouse_leave(&mut self, go: impl FnMut(&mut Animated, f32)) -> bool {
        self.pointer = None;
        self.closing = None;
        let widens = self.kept_width.take().is_some();
        if widens {
            self.lay_out(go);
        }
        self.update_hover() || widens
    }

    /// A button went down at `point`. The primary one activates a tab at
    /// once, as in Chrome; buttons wait for the up.
    pub fn mouse_down(&mut self, point: PointF, button: PointerButton) -> Option<Action> {
        let part = self.part_at(point);
        match (button, part) {
            (PointerButton::Primary, Part::Tab(tab)) => Some(Action::Activate(tab)),
            (PointerButton::Primary, Part::Close(_) | Part::NewTab)
            | (PointerButton::Middle, Part::Tab(_) | Part::Close(_)) => {
                self.pressed = Some((part, button));
                None
            }
            _ => None,
        }
    }

    /// A button went up at `point`: a click, if it went down on the same
    /// thing. The middle button closes the tab it clicked.
    pub fn mouse_up(&mut self, point: PointF, button: PointerButton) -> Option<Action> {
        let (pressed, with) = self.pressed.take()?;
        let part = self.part_at(point);
        if with != button {
            return None;
        }
        let closed = match (button, pressed, part) {
            (PointerButton::Primary, Part::Close(tab), Part::Close(at)) => (tab, at),
            (PointerButton::Primary, Part::NewTab, Part::NewTab) => return Some(Action::NewTab),
            (
                PointerButton::Middle,
                Part::Tab(tab) | Part::Close(tab),
                Part::Tab(at) | Part::Close(at),
            ) => (tab, at),
            _ => return None,
        };
        let (tab, at) = closed;
        if tab != at {
            return None;
        }
        self.closing = Some(tab);
        Some(Action::Close(tab))
    }

    fn is_hovered(&self, index: usize) -> bool {
        match (self.hovered, self.tabs.get(index)) {
            (Some(Part::Tab(id) | Part::Close(id)), Some(tab)) => id == tab.id,
            _ => false,
        }
    }

    /// Records the strip, `HEIGHT` high and as wide as it is set.
    pub fn paint_into(
        &self,
        text: &mut TextContexts,
        theme: &BrowserTheme,
        list: &mut DisplayItemList,
    ) {
        let list = &mut *list;
        let frame = theme.color(ColorToken::TabStrip);
        let active_color = theme.color(ColorToken::ToolbarBackground);
        let hover = theme.color(ColorToken::TabHover);
        fill(list, RectF::new(0.0, 0.0, self.width, HEIGHT), frame);
        let clip = RectF::new(0.0, 0.0, self.tabs_right(), HEIGHT);
        list.push_op(PaintOp::Save);
        list.push_op(PaintOp::ClipRect {
            rect: clip,
            anti_alias: false,
        });
        let count = self.tabs.len();
        let active = self.active;
        for index in (0..count).filter(|i| *i != active) {
            let tab = self.shown_rect(index);
            if tab.x >= clip.right() || tab.is_empty() {
                continue;
            }
            let background = if self.is_hovered(index) {
                let shape = RectF::new(
                    tab.x + 2.0,
                    tab.y + 2.0,
                    (tab.width - 4.0).max(0.0),
                    tab.height - 4.0,
                );
                list.push_op(PaintOp::DrawRRect {
                    rrect: RRectF::uniform(shape, self.m.radius),
                    flags: PaintFlags::fill(hover),
                });
                hover
            } else {
                frame
            };
            self.paint_contents(text, theme, list, index, background);
            // Between two tabs neither of them active nor hovered.
            let next = index.saturating_add(1);
            if next < count
                && next != self.active
                && !self.is_hovered(index)
                && !self.is_hovered(next)
            {
                fill(
                    list,
                    RectF::new(tab.right() - 0.5, tab.y + 8.0, 1.0, tab.height - 16.0),
                    theme.color(ColorToken::TabSeparator),
                );
            }
        }
        if self.active < count {
            // Rounded on top, square where it meets the toolbar.
            let tab = self.shown_rect(self.active);
            list.push_op(PaintOp::DrawRRect {
                rrect: RRectF::uniform(tab, self.m.radius),
                flags: PaintFlags::fill(active_color),
            });
            fill(
                list,
                RectF::new(
                    tab.x,
                    tab.y + self.m.radius,
                    tab.width,
                    tab.height - self.m.radius,
                ),
                active_color,
            );
            self.paint_contents(text, theme, list, self.active, active_color);
        }
        list.push_op(PaintOp::Restore);
        let button = self.new_tab_rect();
        if self.hovered == Some(Part::NewTab) {
            list.push_op(PaintOp::DrawRRect {
                rrect: RRectF::uniform(button, self.m.new_tab / 2.0),
                flags: PaintFlags::fill(theme.color(ColorToken::TabButtonHover)),
            });
        }
        let c = center(button);
        let icon = theme.color(ColorToken::Icon);
        fill(list, RectF::new(c.x - 6.0, c.y - 1.0, 12.0, 2.0), icon);
        fill(list, RectF::new(c.x - 1.0, c.y - 6.0, 2.0, 12.0), icon);
    }

    /// A tab's title, fading out at its end if too long, and its close
    /// button, on `background`: what shows of them.
    fn paint_contents(
        &self,
        text: &mut TextContexts,
        theme: &BrowserTheme,
        list: &mut DisplayItemList,
        index: usize,
        background: Color,
    ) {
        let area = self.title_rect(index);
        let shown = self.shown_rect(index);
        let hides = shown != self.tab_rect(index);
        if hides {
            list.push_op(PaintOp::Save);
            list.push_op(PaintOp::ClipRect {
                rect: shown,
                anti_alias: false,
            });
        }
        let tab = &self.tabs[index];
        let layout = text.label(&tab.title, self.m.font_size);
        list.push_op(PaintOp::Save);
        list.push_op(PaintOp::ClipRect {
            rect: area,
            anti_alias: false,
        });
        let top = area.y + ((area.height - layout.height()) / 2.0).round();
        ui::text::paint_glyphs(
            list,
            &layout,
            PointF::new(area.x, top),
            theme.color(ColorToken::TabTitle),
        );
        if layout.width() > area.width {
            // No higher than it: a hovered tab's background isn't as high as
            // the tab.
            let line = RectF::new(area.x, top, area.width, layout.height());
            fade_out(list, line, self.m.fade, background);
        }
        list.push_op(PaintOp::Restore);
        if self.has_close(index) {
            let button = self.close_rect(index);
            if self.hovered == Some(Part::Close(tab.id)) {
                list.push_op(PaintOp::DrawRRect {
                    rrect: RRectF::uniform(button, self.m.close / 2.0),
                    flags: PaintFlags::fill(theme.color(ColorToken::TabButtonHover)),
                });
            }
            let c = center(button);
            let d = 4.0;
            for (from, to) in [((-d, -d), (d, d)), ((-d, d), (d, -d))] {
                list.push_op(PaintOp::DrawLine {
                    p0: PointF::new(c.x + from.0, c.y + from.1),
                    p1: PointF::new(c.x + to.0, c.y + to.1),
                    flags: PaintFlags::stroke(theme.color(ColorToken::Icon), 1.5),
                });
            }
        }
        if hides {
            list.push_op(PaintOp::Restore);
        }
    }
}

/// Fades the last `fade` of what is in `area`, on `background`, out into it.
/// The caller clips to `area`: one gradient past its end leaves nothing of
/// what is under it there, wherever between two pixels that is.
pub(crate) fn fade_out(list: &mut DisplayItemList, area: RectF, fade: f32, background: Color) {
    let start = PointF::new(area.right() - fade, area.y);
    let shader = GradientShader {
        kind: GradientShaderKind::Linear {
            start,
            end: PointF::new(area.right(), area.y),
        },
        stops: [(0.0, 0), (1.0, 255)]
            .map(|(offset, alpha)| GradientStop {
                offset,
                color: background.with_alpha(alpha),
            })
            .to_vec(),
        tile_mode: TileMode::Clamp,
        transform: Affine::IDENTITY,
        interpolation: ColorInterpolation::Premultiplied,
    };
    list.push_op(PaintOp::DrawRect {
        rect: RectF::new(start.x, start.y, fade + 1.0, area.height),
        flags: PaintFlags::shader(shader),
    });
}

fn fill(list: &mut DisplayItemList, rect: RectF, color: Color) {
    list.push_op(PaintOp::DrawRect {
        rect,
        flags: PaintFlags::fill(color),
    });
}

fn center(rect: RectF) -> PointF {
    PointF::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
}

/// The tabs the strip shows, in order, their titles, and the active one's
/// index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabStripProps {
    pub tabs: Vec<TabId>,
    pub titles: Vec<String>,
    pub active: usize,
}

impl TabStripProps {
    /// Each tab with its title.
    fn tabs(&self) -> impl DoubleEndedIterator<Item = (TabId, &str)> {
        let titles = self.titles.iter().map(String::as_str);
        std::iter::zip(self.tabs.iter().copied(), titles)
    }
}

impl Component<BrowserUi> for TabStrip {
    type Props = TabStripProps;

    fn create(props: &TabStripProps, ctx: &mut CreateCtx<'_, BrowserUi>) -> Self {
        let mut strip = Self::new(ctx.theme());
        strip.set_tabs(props, Animated::snap_to);
        strip
    }

    fn set_props(&mut self, props: &TabStripProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.set_tabs(props, |value, to| ctx.animate(value, to, motion::TAB)) {
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for TabStrip {
    fn measure(
        &mut self,
        _: &mut MeasureCtx<'_, BrowserUi>,
        _: Size<Option<f32>>,
        _: Size<AvailableSpace>,
    ) -> SizeF {
        // As wide as the window (its style stretches it).
        SizeF::new(0.0, HEIGHT)
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let (text, theme) = ctx.text_and_theme();
        self.paint_into(text, theme, list);
    }

    fn on_layout(&mut self, ctx: &mut EventCtx<'_, BrowserUi>) {
        self.set_width(ctx.size().width);
    }

    fn on_animation_frame(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, step: AnimationStep) {
        if self.advance(|value| ctx.advance(value, step)) {
            ctx.request_paint();
        }
    }

    fn on_hover(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, hovered: bool) {
        if !hovered && self.mouse_leave(|value, to| ctx.animate(value, to, motion::TAB)) {
            ctx.request_paint();
        }
    }

    /// Any button down on the strip is its: the pointer stays with it until
    /// the button comes up.
    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, event: &PointerEvent) -> Handled {
        let action = match *event {
            PointerEvent::Move { position, .. } => {
                if self.mouse_move(position) {
                    ctx.request_paint();
                }
                None
            }
            PointerEvent::Down {
                position, button, ..
            } => self.mouse_down(position, button),
            PointerEvent::Up {
                position, button, ..
            } => self.mouse_up(position, button),
            // The tabs shrink to fit: nothing to scroll.
            PointerEvent::Wheel { .. } => None,
        };
        match action {
            Some(Action::Activate(tab)) => ctx.submit(UiMessage::SelectTabById(tab)),
            Some(Action::Close(tab)) => ctx.submit(UiMessage::CloseTabById(tab)),
            Some(Action::NewTab) => ctx.submit(UiMessage::Command(Command::NewTab)),
            None => {}
        }
        if matches!(event, PointerEvent::Move { .. }) {
            Handled::No
        } else {
            Handled::Yes
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The light theme's sizes.
    fn m() -> Metrics {
        Metrics::new(&BrowserTheme::light())
    }

    /// The tabs `ids`, the one at `active` shown.
    fn tabs(ids: impl IntoIterator<Item = u32>, active: usize) -> TabStripProps {
        let tabs: Vec<TabId> = ids.into_iter().map(TabId).collect();
        TabStripProps {
            titles: tabs.iter().map(|tab| format!("tab {}", tab.0)).collect(),
            tabs,
            active,
        }
    }

    fn strip(width: f32, count: u32, active: usize) -> TabStrip {
        let mut strip = TabStrip::new(&BrowserTheme::light());
        strip.set_width(width);
        strip.set_tabs(&tabs(0..count, active), Animated::snap_to);
        strip
    }

    #[test]
    fn tabs_are_as_wide_as_there_is_room_for() {
        assert_eq!(strip(800.0, 1, 0).tab_width(), m().tab_max);
        let few = strip(800.0, 10, 0);
        let room = 800.0 - m().new_tab - 2.0 * m().gap - m().padding;
        assert_eq!(few.tab_width(), room / 10.0);
        // Too many: the narrowest, and the last ones go past the end.
        let many = strip(800.0, 30, 0);
        assert_eq!(many.tab_width(), m().tab_min);
        assert!(many.tab_rect(29).x > many.tabs_right());
        // The new tab button follows the last tab, until there is no room.
        let one = strip(800.0, 1, 0);
        assert_eq!(one.new_tab_rect().x, m().padding + m().tab_max + m().gap);
        assert_eq!(many.new_tab_rect().x, many.tabs_right() + m().gap);
        assert!(many.new_tab_rect().right() <= 800.0);
    }

    #[test]
    fn narrow_tabs_have_a_close_button_only_when_active() {
        let wide = strip(800.0, 3, 1);
        assert!((0..3).all(|i| wide.has_close(i)));
        let narrow = strip(800.0, 12, 4);
        assert!(narrow.tab_width() < m().close_min);
        assert!(narrow.has_close(4));
        assert!(!narrow.has_close(3));
        // Its title then goes to the tab's end.
        assert!(narrow.title_rect(3).right() > narrow.close_rect(3).x);
    }

    #[test]
    fn parts_and_their_places() {
        let strip = strip(800.0, 3, 0);
        assert_eq!(
            strip.part_at(center(strip.tab_rect(1))),
            Part::Tab(TabId(1))
        );
        assert_eq!(
            strip.part_at(center(strip.close_rect(2))),
            Part::Close(TabId(2))
        );
        assert_eq!(strip.part_at(center(strip.new_tab_rect())), Part::NewTab);
        assert_eq!(strip.part_at(PointF::new(4.0, 20.0)), Part::Nothing);
        assert_eq!(
            strip.part_at(PointF::new(100.0, 2.0)),
            Part::Nothing,
            "above"
        );
        let after = strip.new_tab_rect().right() + 10.0;
        assert_eq!(strip.part_at(PointF::new(after, 20.0)), Part::Nothing);
        // Past the end, the tabs that overflow can't be clicked.
        let many = self::strip(400.0, 30, 0);
        let end = PointF::new(many.tabs_right() + 1.0, 20.0);
        assert!(!matches!(many.part_at(end), Part::Tab(_) | Part::Close(_)));
    }

    #[test]
    fn clicks_activate_close_and_open() {
        let mut strip = strip(800.0, 3, 0);
        let tab = center(strip.tab_rect(1));
        let close = center(strip.close_rect(2));
        let new_tab = center(strip.new_tab_rect());
        // A tab at once, on the down.
        assert_eq!(
            strip.mouse_down(tab, PointerButton::Primary),
            Some(Action::Activate(TabId(1)))
        );
        assert_eq!(strip.mouse_up(tab, PointerButton::Primary), None);
        // Buttons on the up on them.
        assert_eq!(strip.mouse_down(close, PointerButton::Primary), None);
        assert_eq!(
            strip.mouse_up(close, PointerButton::Primary),
            Some(Action::Close(TabId(2)))
        );
        strip.mouse_down(close, PointerButton::Primary);
        assert_eq!(
            strip.mouse_up(new_tab, PointerButton::Primary),
            None,
            "moved off"
        );
        strip.mouse_down(center(strip.close_rect(1)), PointerButton::Primary);
        assert_eq!(
            strip.mouse_up(close, PointerButton::Primary),
            None,
            "another's"
        );
        strip.mouse_down(close, PointerButton::Primary);
        assert_eq!(
            strip.mouse_up(close, PointerButton::Middle),
            None,
            "another button"
        );
        strip.mouse_down(new_tab, PointerButton::Primary);
        assert_eq!(
            strip.mouse_up(new_tab, PointerButton::Primary),
            Some(Action::NewTab)
        );
        // The middle button closes the tab it clicks, its close button too.
        assert_eq!(strip.mouse_down(tab, PointerButton::Middle), None);
        assert_eq!(
            strip.mouse_up(tab, PointerButton::Middle),
            Some(Action::Close(TabId(1)))
        );
        strip.mouse_down(close, PointerButton::Middle);
        assert_eq!(
            strip.mouse_up(center(strip.tab_rect(2)), PointerButton::Middle),
            Some(Action::Close(TabId(2)))
        );
        strip.mouse_down(tab, PointerButton::Middle);
        assert_eq!(strip.mouse_up(new_tab, PointerButton::Middle), None);
        strip.mouse_down(tab, PointerButton::Middle);
        assert_eq!(
            strip.mouse_up(center(strip.tab_rect(2)), PointerButton::Middle),
            None,
            "another tab"
        );
        strip.mouse_down(new_tab, PointerButton::Middle);
        assert_eq!(strip.mouse_up(new_tab, PointerButton::Middle), None);
        assert_eq!(strip.mouse_down(tab, PointerButton::Secondary), None);
    }

    #[test]
    fn hovering_shows() {
        let mut strip = strip(800.0, 3, 0);
        assert!(strip.mouse_move(center(strip.tab_rect(1))));
        assert!(!strip.mouse_move(center(strip.tab_rect(1))), "the same");
        assert!(strip.mouse_move(center(strip.close_rect(1))));
        assert!(strip.mouse_leave(Animated::snap_to));
        assert!(!strip.mouse_leave(Animated::snap_to));
    }

    fn paint(strip: &TabStrip) -> DisplayItemList {
        let mut list = DisplayItemList::record();
        strip.paint_into(
            &mut TextContexts::new(true),
            &BrowserTheme::light(),
            &mut list,
        );
        list.finalize();
        list
    }

    /// Where titles fade out, in a display list.
    fn fades(list: &DisplayItemList) -> Vec<RectF> {
        let ops = list.ops().iter();
        ops.filter_map(|op| match op {
            PaintOp::DrawRect { rect, flags } if flags.shader.is_some() => Some(*rect),
            _ => None,
        })
        .collect()
    }

    #[test]
    fn a_title_too_long_fades_out() {
        let mut strip = strip(800.0, 2, 0);
        assert_eq!(fades(&paint(&strip)), []);
        let titles = vec!["short".into(), "a title far too long ".repeat(10)];
        let long = TabStripProps {
            titles,
            ..tabs(0..2, 0)
        };
        assert!(strip.set_tabs(&long, Animated::snap_to));
        // Up to its end, and past it by a little that is cut off.
        let area = strip.title_rect(1);
        let [fade] = fades(&paint(&strip))[..] else {
            panic!("one of the two")
        };
        assert_eq!(fade.x, area.right() - m().fade);
        assert!(fade.right() > area.right());
    }

    #[test]
    fn the_active_tab_is_the_toolbars_color() {
        let mut strip = strip(800.0, 2, 1);
        let list = paint(&strip);
        let active = strip.tab_rect(1);
        assert!(list.ops().iter().any(|op| matches!(
            op,
            PaintOp::DrawRRect { rrect, flags } if rrect.rect == active && flags.color == BrowserTheme::light().color(ColorToken::ToolbarBackground)
        )));
        assert!(strip.set_tabs(&tabs(0..2, 0), Animated::snap_to));
        assert!(!strip.set_tabs(&tabs(0..2, 0), Animated::snap_to));
    }

    // --- On their way -------------------------------------------------------

    use ui::{AnimationMode, Element, Modifiers, ViewId, ViewTree};

    /// Where the tabs of a strip 476 wide start, and where they have to end.
    const LEFT: f32 = 8.0;
    const RIGHT: f32 = 440.0;

    /// A strip in a tree of its own.
    struct Shown {
        tree: ViewTree<BrowserUi>,
        id: ViewId<TabStrip>,
        ms: f64,
    }

    impl Shown {
        /// `ids`, the one at `active` shown, in a strip 476 wide, with room
        /// for 432 of tabs, that animates everything.
        fn new(ids: &[u32], active: usize) -> Self {
            let text = TextContexts::new(true);
            let mut tree = ViewTree::new(BrowserTheme::light(), text);
            tree.set_size(SizeF::new(476.0, HEIGHT));
            tree.set_animation_mode(AnimationMode::Full);
            tree.describe(Self::described(ids, active));
            let mut shown = Self {
                id: tree.find("strip").unwrap(),
                tree,
                ms: 0.0,
            };
            shown.paint();
            assert_eq!((m().padding, shown.strip().tabs_right()), (LEFT, RIGHT));
            assert!(!shown.tree.wants_animation_frame());
            shown
        }

        fn described(ids: &[u32], active: usize) -> Element<BrowserUi> {
            let strip = Element::new::<TabStrip>(tabs(ids.iter().copied(), active));
            Element::container().child(strip.name("strip").style(ui::taffy::Style {
                flex_grow: 1.0,
                ..ui::taffy::Style::default()
            }))
        }

        fn show(&mut self, ids: &[u32], active: usize) {
            self.tree.describe(Self::described(ids, active));
        }

        fn strip(&self) -> &TabStrip {
            self.tree.get(self.id).unwrap()
        }

        /// Paints, and has every view checked for a change it kept to
        /// itself. What the strip drew, if anything changed.
        fn paint(&mut self) -> Option<DisplayItemList> {
            let frame = self.tree.paint()?;
            Some((*frame.layers[0].display_list).clone())
        }

        /// A frame `ms` after the last one.
        fn frame(&mut self, ms: f64) {
            self.ms += ms;
            self.tree.animation_frame(self.ms, ms);
            self.paint();
        }

        fn until_still(&mut self) {
            let start = self.ms;
            while self.tree.wants_animation_frame() {
                assert!(self.ms < start + 1000.0, "it comes to rest");
                self.frame(10.0);
            }
        }

        /// What shows of each tab: its left edge and its right one.
        fn shown(&self) -> Vec<(f32, f32)> {
            let strip = self.strip();
            let shown = (0..strip.tabs.len()).map(|index| strip.shown_rect(index));
            shown.map(|tab| (tab.x, tab.right())).collect()
        }

        /// Whether each tab's left and right are as `at`, give or take what
        /// can't be seen.
        #[track_caller]
        fn assert_shown(&self, at: &[(f32, f32)]) {
            let shown = self.shown();
            let close = |a: f32, b: f32| (a - b).abs() < 0.01;
            let same = std::iter::zip(&shown, at).all(|(a, b)| close(a.0, b.0) && close(a.1, b.1));
            assert!(same && shown.len() == at.len(), "{shown:?}, not {at:?}");
        }

        /// Where the new tab button is after.
        fn end(&self) -> f32 {
            self.strip().new_tab_rect().x - m().gap
        }

        fn point(&mut self, at: PointF) {
            let modifiers = Modifiers::NONE;
            self.tree.pointer(PointerEvent::Move {
                position: at,
                modifiers,
            });
        }

        /// The pointer to `at`, and a click there, if it asks for something:
        /// what.
        fn click(&mut self, at: PointF, button: PointerButton) -> Vec<UiMessage> {
            let modifiers = Modifiers::NONE;
            self.point(at);
            self.tree.pointer(PointerEvent::Down {
                position: at,
                button,
                click_count: 1,
                modifiers,
            });
            self.tree.pointer(PointerEvent::Up {
                position: at,
                button,
                click_count: 1,
                modifiers,
            });
            self.tree.take_messages()
        }

        /// Clicks the close button of the tab at `index`, `id`, where it is
        /// now.
        fn click_close(&mut self, index: usize, id: u32) -> PointF {
            let at = center(self.strip().close_rect(index));
            let asked = self.click(at, PointerButton::Primary);
            assert_eq!(asked, [UiMessage::CloseTabById(TabId(id))]);
            at
        }
    }

    /// How much of the way is left `ms` after a tab was sent off.
    fn left_after(ms: f32) -> f32 {
        let t = std::f32::consts::TAU * ms / 210.0;
        (1.0 + t) * (-t).exp()
    }

    #[test]
    fn a_new_tab_slides_in_from_the_end_as_the_others_get_narrower() {
        let mut shown = Shown::new(&[1, 2], 1);
        shown.assert_shown(&[(8.0, 224.0), (224.0, 440.0)]);
        // At first it is where the tabs end, and nothing has moved.
        shown.show(&[1, 2, 3], 2);
        assert!(shown.paint().is_some());
        shown.assert_shown(&[(8.0, 224.0), (224.0, 440.0), (440.0, 440.0)]);
        assert_eq!(shown.end(), RIGHT);
        shown.frame(105.0);
        // 72 narrower each, of which this is left. The third as wide as it
        // will be, past where the tabs end.
        let left = left_after(105.0);
        assert!((0.17..0.19).contains(&left), "{left}");
        let (second, third) = (152.0 + 72.0 * left, 296.0 + 144.0 * left);
        shown.assert_shown(&[(8.0, second), (second, third), (third, 440.0)]);
        assert_eq!(shown.strip().tab_rect(2).width, 144.0);
        assert_eq!(shown.end(), RIGHT);
        shown.until_still();
        shown.assert_shown(&[(8.0, 152.0), (152.0, 296.0), (296.0, 440.0)]);
        assert!(shown.paint().is_none());
    }

    #[test]
    fn with_room_left_a_new_tab_shows_as_the_button_after_it_moves() {
        let mut shown = Shown::new(&[1], 0);
        shown.assert_shown(&[(8.0, 248.0)]);
        shown.show(&[1, 2], 0);
        shown.paint();
        shown.assert_shown(&[(8.0, 248.0), (248.0, 248.0)]);
        shown.frame(105.0);
        // Both 216 wide at last.
        let left = left_after(105.0);
        let (second, end) = (224.0 + 24.0 * left, 440.0 - 192.0 * left);
        shown.assert_shown(&[(8.0, second), (second, end)]);
        assert!((shown.end() - end).abs() < 0.01);
        // In the middle, from where the one after it is.
        let mut shown = Shown::new(&[1, 2], 0);
        shown.show(&[1, 3, 2], 0);
        shown.paint();
        shown.assert_shown(&[(8.0, 224.0), (224.0, 224.0), (224.0, 440.0)]);
        shown.frame(105.0);
        let (second, third) = (152.0 + 72.0 * left, 296.0 - 72.0 * left);
        shown.assert_shown(&[(8.0, second), (second, third), (third, 440.0)]);
    }

    /// Whatever is on its way: no tab over another, and no gap.
    #[test]
    fn tabs_opened_one_after_another_stay_side_by_side() {
        let mut shown = Shown::new(&[1], 0);
        for last in 2..=6 {
            let ids: Vec<u32> = (1..=last).collect();
            shown.show(&ids, ids.len() - 1);
            for _ in 0..4 {
                shown.frame(16.0);
                let tabs = shown.shown();
                assert_eq!(tabs[0].0, LEFT);
                for pair in tabs.windows(2) {
                    assert!((pair[0].1 - pair[1].0).abs() <= 0.2, "{tabs:?}");
                }
                let end = tabs.last().unwrap().1;
                assert!((end - shown.end()).abs() <= 0.2, "{tabs:?}");
            }
        }
        shown.until_still();
        shown.assert_shown(&std::array::from_fn::<_, 6, _>(|i| {
            (8.0 + 72.0 * i as f32, 80.0 + 72.0 * i as f32)
        }));
    }

    #[test]
    fn a_closed_tab_is_gone_at_once_and_the_others_take_its_room() {
        let mut shown = Shown::new(&[1, 2, 3], 0);
        shown.show(&[1, 3], 0);
        shown.paint();
        // Its place is empty until they are there.
        shown.assert_shown(&[(8.0, 152.0), (296.0, 440.0)]);
        assert_eq!(
            shown.strip().part_at(PointF::new(200.0, 20.0)),
            Part::Nothing
        );
        shown.frame(105.0);
        let left = left_after(105.0);
        let middle = 72.0 * left;
        shown.assert_shown(&[(8.0, 224.0 - middle), (224.0 + middle, 440.0)]);
        shown.until_still();
        shown.assert_shown(&[(8.0, 224.0), (224.0, 440.0)]);
        // The last: the button stays where it is, and the others get there.
        let mut shown = Shown::new(&[1, 2, 3], 0);
        shown.show(&[1, 2], 0);
        shown.frame(105.0);
        let gap = 144.0 * left;
        shown.assert_shown(&[(8.0, 224.0 - middle), (224.0 - middle, 440.0 - gap)]);
        assert_eq!(shown.end(), RIGHT);
    }

    #[test]
    fn closed_with_the_mouse_the_next_close_button_comes_under_it() {
        let mut shown = Shown::new(&[1, 2, 3, 4], 3);
        assert_eq!(shown.strip().tab_width(), 108.0);
        let at = shown.click_close(1, 2);
        shown.show(&[1, 3, 4], 2);
        shown.until_still();
        // As wide as they were, with room after them.
        shown.assert_shown(&[(8.0, 116.0), (116.0, 224.0), (224.0, 332.0)]);
        assert_eq!(shown.end(), 332.0);
        assert_eq!(shown.strip().hovered, Some(Part::Close(TabId(3))));
        // A title, or another tab shown, changes nothing of it.
        shown.show(&[1, 3, 4], 0);
        assert!(!shown.tree.wants_animation_frame());
        // The next, without the pointer having moved.
        assert_eq!(shown.click_close(1, 3), at);
        shown.show(&[1, 4], 0);
        shown.until_still();
        shown.assert_shown(&[(8.0, 116.0), (116.0, 224.0)]);
        // Anywhere in the strip, it is still there.
        shown.point(PointF::new(400.0, 1.0));
        assert!(!shown.tree.wants_animation_frame());
        shown.tree.pointer_left();
        assert!(shown.paint().is_some());
        shown.frame(105.0);
        let second = 224.0 - 108.0 * left_after(105.0);
        assert!((shown.shown()[1].0 - second).abs() < 0.01);
        shown.until_still();
        shown.assert_shown(&[(8.0, 224.0), (224.0, 440.0)]);
        // Left again, nothing is.
        shown.tree.pointer_left();
        assert!(!shown.tree.wants_animation_frame());
    }

    #[test]
    fn the_tabs_get_wider_at_once_when_no_close_button_would_come() {
        // How wide the tabs are at last after `close` on four of them.
        let after = |close: &dyn Fn(&mut Shown), left: &[u32]| {
            let mut shown = Shown::new(&[1, 2, 3, 4], 3);
            close(&mut shown);
            shown.show(left, 0);
            shown.strip().tab_width()
        };
        let (kept, wider) = (108.0, 144.0);
        let middle = |shown: &mut Shown| {
            let at = center(shown.strip().tab_rect(0));
            let asked = shown.click(at, PointerButton::Middle);
            assert_eq!(asked, [UiMessage::CloseTabById(TabId(1))]);
        };
        assert_eq!(after(&middle, &[2, 3, 4]), kept);
        // The last one.
        let last = |shown: &mut Shown| {
            shown.click_close(3, 4);
        };
        assert_eq!(after(&last, &[1, 2, 3]), wider);
        // With a key, the pointer over the strip or not.
        let hovered = |shown: &mut Shown| shown.point(PointF::new(60.0, 20.0));
        assert_eq!(after(&hovered, &[2, 3, 4]), wider);
        // The pointer left before it closed.
        let left = |shown: &mut Shown| {
            shown.click_close(0, 1);
            shown.tree.pointer_left();
        };
        assert_eq!(after(&left, &[2, 3, 4]), wider);
        // It stayed (its page asked first), and is closed with a key later.
        let stayed = |shown: &mut Shown| {
            shown.click_close(0, 1);
            shown.show(&[1, 2, 3, 4, 5], 4);
            shown.show(&[1, 2, 3, 4], 0);
        };
        assert_eq!(after(&stayed, &[2, 3, 4]), wider);
        // Another closed by itself.
        let other = |shown: &mut Shown| {
            shown.click_close(0, 1);
        };
        assert_eq!(after(&other, &[1, 3, 4]), wider);
    }

    #[test]
    fn the_kept_width_ends_with_another_change() {
        let closed = || {
            let mut shown = Shown::new(&[1, 2, 3, 4], 3);
            shown.click_close(0, 1);
            shown.show(&[2, 3, 4], 0);
            shown.until_still();
            assert_eq!(shown.strip().tab_width(), 108.0);
            shown
        };
        // The last one closed, with the mouse too.
        let mut shown = closed();
        shown.click_close(2, 4);
        shown.show(&[2, 3], 0);
        assert_eq!(shown.strip().tab_width(), 216.0);
        // One opened: it comes from where the tabs end now.
        let mut shown = closed();
        shown.show(&[2, 3, 4, 5], 3);
        shown.assert_shown(&[(8.0, 116.0), (116.0, 224.0), (224.0, 332.0), (332.0, 332.0)]);
        shown.until_still();
        assert_eq!((shown.strip().tab_width(), shown.end()), (108.0, RIGHT));
        shown.show(&[2, 3, 4], 0);
        assert_eq!(shown.strip().tab_width(), 144.0);
        // Another width of the window.
        let mut shown = closed();
        shown.tree.set_size(SizeF::new(960.0, HEIGHT));
        shown.paint();
        assert_eq!(shown.strip().tab_width(), 240.0);
        assert!(!shown.tree.wants_animation_frame());
    }

    #[test]
    fn with_a_new_width_the_tabs_are_where_they_belong_at_once() {
        let mut shown = Shown::new(&[1, 2], 0);
        shown.show(&[1, 2, 3], 0);
        shown.frame(50.0);
        shown.tree.set_size(SizeF::new(356.0, HEIGHT));
        shown.paint();
        shown.assert_shown(&[(8.0, 112.0), (112.0, 216.0), (216.0, 320.0)]);
        assert!(!shown.tree.wants_animation_frame());
        // Another is under the pointer then.
        shown.point(PointF::new(118.0, 20.0));
        assert_eq!(shown.strip().hovered, Some(Part::Tab(TabId(2))));
        shown.tree.set_size(SizeF::new(476.0, HEIGHT));
        shown.paint();
        assert_eq!(shown.strip().hovered, Some(Part::Tab(TabId(1))));
        // Nor do the tabs of a strip that had none come in.
        let mut shown = Shown::new(&[], 0);
        shown.show(&[1, 2], 0);
        assert!(!shown.tree.wants_animation_frame());
    }

    #[test]
    fn what_is_clicked_is_what_is_drawn_there_now() {
        let mut shown = Shown::new(&[1, 2, 3], 0);
        // The pointer waits where the third's close button isn't yet.
        shown.show(&[1, 3], 0);
        shown.frame(20.0);
        let button = shown.strip().close_rect(1);
        shown.point(center(button));
        assert_eq!(shown.strip().hovered, Some(Part::Close(TabId(3))));
        // A press on it, and it goes from under the pointer.
        let mut shown = Shown::new(&[1, 2, 3], 0);
        shown.show(&[1, 2, 3, 4], 0);
        let at = PointF::new(290.0, 20.0);
        shown.point(at);
        assert_eq!(shown.strip().hovered, Some(Part::Tab(TabId(2))));
        shown.until_still();
        assert_eq!(shown.strip().hovered, Some(Part::Tab(TabId(3))));
        // Past where the tabs end there is none, though one is on its way
        // there; what isn't shown yet of one is what is over it.
        let mut shown = Shown::new(&[1, 2, 3], 0);
        shown.show(&[1, 4, 2, 3, 5], 0);
        shown.frame(20.0);
        let strip = shown.strip();
        let hidden = PointF::new(strip.shown_rect(1).right() + 1.0, 20.0);
        assert!(strip.tab_rect(1).contains(hidden));
        assert_eq!(strip.part_at(hidden), Part::Tab(TabId(2)));
        assert!(strip.tab_rect(4).right() > RIGHT);
        assert_eq!(strip.part_at(PointF::new(RIGHT + 1.0, 20.0)), Part::Nothing);
    }

    #[test]
    fn a_tab_coming_in_shows_as_much_of_what_it_is_as_fits() {
        let mut shown = Shown::new(&[1, 2], 0);
        shown.show(&[1, 2, 3], 2);
        shown.paint();
        let seen = |shown: &Shown| {
            let list = paint(shown.strip());
            let toolbar = BrowserTheme::light().color(ColorToken::ToolbarBackground);
            let of_active = list.ops().iter().filter_map(|op| match op {
                PaintOp::DrawRRect { rrect, flags } if flags.color == toolbar => {
                    Some((rrect.rect, rrect.radii[0].width))
                }
                _ => None,
            });
            let clips = list.ops().iter().filter_map(|op| match op {
                PaintOp::ClipRect { rect, .. } => Some(*rect),
                _ => None,
            });
            (of_active.collect::<Vec<_>>(), clips.collect::<Vec<_>>())
        };
        // Its corners are no rounder than there is room for.
        shown.frame(8.0);
        let (active, clips) = seen(&shown);
        let part = shown.strip().shown_rect(2);
        assert!((0.5..12.0).contains(&part.width), "{part:?}");
        assert_eq!(active, [(part, m().radius.min(part.width / 2.0))]);
        assert!(clips.contains(&part));
        // There, it isn't cut anymore.
        shown.until_still();
        let (active, clips) = seen(&shown);
        let whole = shown.strip().tab_rect(2);
        assert_eq!(active, [(whole, m().radius)]);
        assert!(!clips.contains(&whole));
    }

    #[test]
    fn only_what_moves_is_taken_from_a_user_who_asked_for_less() {
        for mode in [AnimationMode::Off, AnimationMode::Reduced] {
            let mut shown = Shown::new(&[1, 2, 3], 0);
            shown.tree.set_animation_mode(mode);
            shown.show(&[1, 2, 3, 4], 0);
            assert!(!shown.tree.wants_animation_frame());
            assert_eq!(shown.shown()[3], (332.0, 440.0));
            // The next close button is under the pointer at once.
            let at = shown.click_close(0, 1);
            shown.show(&[2, 3, 4], 0);
            assert_eq!(shown.strip().hovered, Some(Part::Close(TabId(2))));
            assert_eq!(shown.click_close(0, 2), at);
            shown.tree.pointer_left();
            shown.paint();
            assert_eq!(shown.shown()[2], (296.0, 440.0));
        }
    }
}
