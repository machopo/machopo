//! The tree's behavior, with small views that record what they hear.

use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{Color, PointF, RectF, SizeF};
use taffy::prelude::{auto, length};
use taffy::{AlignItems, AvailableSpace, FlexDirection, Size, Style};

use crate::{
    Animated, AnimationMode, AnimationStep, AnyViewId, App, Cursor, EventCtx, Handled, Key,
    KeyEvent, LayerAway, LayerEffect, LayerTransition, MeasureCtx, Modifiers, Motion, NamedKey,
    PaintCtx, PointerButton, PointerEvent, ScrollView, TextContexts, View, ViewId, ViewTree,
};

struct TestApp;

impl App for TestApp {
    type Message = String;
    /// The color views paint with when they have none of their own.
    type Theme = Color;
}

/// A leaf of a fixed size that fills itself with a color, and records the
/// events it hears.
struct Swatch {
    name: &'static str,
    size: SizeF,
    color: Option<Color>,
    /// Whether it handles the pointer and keys.
    handles: bool,
    paints: u32,
    heard: Vec<String>,
}

impl Swatch {
    fn new(name: &'static str, width: f32, height: f32) -> Self {
        Self {
            name,
            size: SizeF::new(width, height),
            color: None,
            handles: true,
            paints: 0,
            heard: Vec::new(),
        }
    }

    fn passive(mut self) -> Self {
        self.handles = false;
        self
    }

    /// A new color, asking to be painted again as a view should.
    fn set_color(&mut self, color: Color, ctx: &mut EventCtx<'_, TestApp>) {
        if self.color != Some(color) {
            self.color = Some(color);
            ctx.request_paint();
        }
    }

    fn handled(&self) -> Handled {
        if self.handles {
            Handled::Yes
        } else {
            Handled::No
        }
    }
}

impl View<TestApp> for Swatch {
    fn measure(
        &mut self,
        _: &mut MeasureCtx<'_, TestApp>,
        _: Size<Option<f32>>,
        _: Size<AvailableSpace>,
    ) -> SizeF {
        self.size
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, TestApp>, list: &mut DisplayItemList) {
        self.paints += 1;
        let color = self.color.unwrap_or(*ctx.theme());
        list.push_op(PaintOp::DrawRect {
            rect: RectF::from_size(ctx.size()),
            flags: PaintFlags::fill(color),
        });
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, TestApp>, event: &PointerEvent) -> Handled {
        let p = event.position();
        let what = match event {
            PointerEvent::Move { .. } => "move",
            PointerEvent::Down { .. } => "down",
            PointerEvent::Up { .. } => "up",
            PointerEvent::Wheel { .. } => "wheel",
        };
        self.heard.push(format!("{what} {} {}", p.x, p.y));
        if self.handles && matches!(event, PointerEvent::Down { .. }) {
            ctx.submit(format!("{} pressed", self.name));
            ctx.request_focus();
        }
        self.handled()
    }

    fn on_hover(&mut self, ctx: &mut EventCtx<'_, TestApp>, hovered: bool) {
        self.heard.push(format!("hover {hovered}"));
        // In the order every view hears it.
        ctx.submit(format!("{} hover {hovered}", self.name));
    }

    fn on_key(&mut self, _: &mut EventCtx<'_, TestApp>, event: &KeyEvent) -> Handled {
        self.heard.push(format!("key {:?}", event.key));
        self.handled()
    }

    fn on_focus(&mut self, _: &mut EventCtx<'_, TestApp>, focused: bool) {
        self.heard.push(format!("focus {focused}"));
    }

    fn cursor(&self, _: PointF) -> Cursor {
        Cursor::Text
    }
}

/// A tree 200 × 100, not checking its recordings on every paint: the
/// tests count paints, and check with `assert_fresh`.
fn tree() -> ViewTree<TestApp> {
    let mut tree = ViewTree::new(Color::WHITE, TextContexts::new(true));
    tree.set_size(SizeF::new(200.0, 100.0));
    tree.set_check_recordings(false);
    tree
}

/// A row of children at their own heights.
fn row() -> Style {
    Style {
        flex_direction: FlexDirection::Row,
        align_items: AlignItems::FLEX_START,
        size: Size {
            width: auto(),
            height: auto(),
        },
        ..Style::default()
    }
}

/// A row `width` × `height`: a view with children is sized by its style
/// and its children, not by its `measure`.
fn sized_row(width: f32, height: f32) -> Style {
    Style {
        size: Size {
            width: length(width),
            height: length(height),
        },
        ..row()
    }
}

/// The root as a row of `swatches`, each `width` × 20.
fn row_of(tree: &mut ViewTree<TestApp>, names: &[&'static str], width: f32) -> Vec<ViewId<Swatch>> {
    tree.set_style(tree.root(), row());
    names
        .iter()
        .map(|name| {
            let id = tree.insert(Swatch::new(name, width, 20.0));
            tree.append_child(tree.root(), id);
            id
        })
        .collect()
}

fn down(x: f32, y: f32) -> PointerEvent {
    PointerEvent::Down {
        position: PointF::new(x, y),
        button: PointerButton::Primary,
        click_count: 1,
        modifiers: Modifiers::NONE,
    }
}

fn up(x: f32, y: f32) -> PointerEvent {
    PointerEvent::Up {
        position: PointF::new(x, y),
        button: PointerButton::Primary,
        click_count: 1,
        modifiers: Modifiers::NONE,
    }
}

fn move_to(x: f32, y: f32) -> PointerEvent {
    PointerEvent::Move {
        position: PointF::new(x, y),
        modifiers: Modifiers::NONE,
    }
}

fn heard(tree: &ViewTree<TestApp>, id: ViewId<Swatch>) -> Vec<String> {
    tree.get(id).unwrap().heard.clone()
}

fn take_heard(tree: &mut ViewTree<TestApp>, id: ViewId<Swatch>) -> Vec<String> {
    tree.update(id, |swatch, _| std::mem::take(&mut swatch.heard))
        .unwrap()
}

// --- Ids ----------------------------------------------------------------------

#[test]
fn a_removed_view_s_id_finds_nothing_even_once_its_slot_is_used_again() {
    let mut tree = tree();
    let a = tree.insert(Swatch::new("a", 10.0, 10.0));
    tree.append_child(tree.root(), a);
    assert_eq!(tree.get(a).unwrap().name, "a");
    tree.remove(a);
    assert!(tree.get(a).is_none());
    assert!(tree.update(a, |_, _| ()).is_none());
    assert!(tree.children(tree.root()).is_empty());
    // The same slot, another generation.
    let b = tree.insert(Swatch::new("b", 10.0, 10.0));
    assert_eq!(b.any().index, a.any().index);
    assert_ne!(b.any(), a.any());
    assert!(tree.get(a).is_none());
    assert_eq!(tree.get(b).unwrap().name, "b");
}

#[test]
fn removing_a_view_removes_the_views_under_it() {
    let mut tree = tree();
    let group = tree.insert(crate::Container);
    let child = tree.insert(Swatch::new("child", 10.0, 10.0));
    tree.append_child(tree.root(), group);
    tree.append_child(group, child);
    tree.remove(group);
    assert!(!tree.contains(group));
    assert!(tree.get(child).is_none());
}

// --- Layout -------------------------------------------------------------------

#[test]
fn a_flex_row_lays_its_children_out_in_their_parent_s_coordinates() {
    let mut tree = tree();
    let [a, b] = row_of(&mut tree, &["a", "b"], 30.0)[..] else {
        unreachable!()
    };
    // A group to the right, padded, with a child of its own.
    let group = tree.insert(crate::Container);
    tree.set_style(
        group,
        Style {
            padding: taffy::Rect {
                left: length(5.0),
                right: length(0.0),
                top: length(3.0),
                bottom: length(0.0),
            },
            ..row()
        },
    );
    let inner = tree.insert(Swatch::new("inner", 10.0, 10.0));
    tree.append_child(tree.root(), group);
    tree.append_child(group, inner);
    tree.layout();
    assert_eq!(tree.bounds(a), Some(RectF::new(0.0, 0.0, 30.0, 20.0)));
    assert_eq!(tree.bounds(b), Some(RectF::new(30.0, 0.0, 30.0, 20.0)));
    assert_eq!(tree.bounds(group).unwrap().x, 60.0);
    // The child's bounds are its parent's coordinates; its absolute ones
    // add the parent's.
    assert_eq!(tree.bounds(inner), Some(RectF::new(5.0, 3.0, 10.0, 10.0)));
    assert_eq!(
        tree.absolute_bounds(inner),
        Some(RectF::new(65.0, 3.0, 10.0, 10.0))
    );
}

#[test]
fn a_new_size_or_style_lays_out_again() {
    let mut tree = tree();
    let [a] = row_of(&mut tree, &["a"], 30.0)[..] else {
        unreachable!()
    };
    tree.set_style(
        a,
        Style {
            flex_grow: 1.0,
            ..Style::default()
        },
    );
    tree.layout();
    assert_eq!(tree.bounds(a).unwrap().width, 200.0);
    tree.set_size(SizeF::new(150.0, 100.0));
    tree.layout();
    assert_eq!(tree.bounds(a).unwrap().width, 150.0);
    tree.set_style(a, Style::default());
    tree.layout();
    assert_eq!(tree.bounds(a).unwrap().width, 30.0);
}

/// A leaf whose size its content decides, and that says so when it
/// changes.
struct Growing {
    width: f32,
}

impl View<TestApp> for Growing {
    fn measure(
        &mut self,
        _: &mut MeasureCtx<'_, TestApp>,
        _: Size<Option<f32>>,
        _: Size<AvailableSpace>,
    ) -> SizeF {
        SizeF::new(self.width, 10.0)
    }
}

#[test]
fn a_view_that_asks_is_measured_again_and_its_siblings_move() {
    let mut tree = tree();
    tree.set_style(tree.root(), row());
    let growing = tree.insert(Growing { width: 20.0 });
    let after = tree.insert(Swatch::new("after", 10.0, 10.0));
    tree.append_child(tree.root(), growing);
    tree.append_child(tree.root(), after);
    tree.layout();
    assert_eq!(tree.bounds(after).unwrap().x, 20.0);
    // Without asking, taffy's cache keeps the old size.
    tree.update(growing, |view, _| view.width = 50.0);
    tree.layout();
    assert_eq!(tree.bounds(after).unwrap().x, 20.0);
    tree.update(growing, |_, ctx| ctx.request_layout());
    tree.layout();
    assert_eq!(tree.bounds(after).unwrap().x, 50.0);
}

// --- Hit testing --------------------------------------------------------------

#[test]
fn the_deepest_view_hit_is_found_with_the_point_in_its_coordinates() {
    let mut tree = tree();
    let [a, b] = row_of(&mut tree, &["a", "b"], 30.5)[..] else {
        unreachable!()
    };
    tree.layout();
    assert_eq!(
        tree.hit_test(PointF::new(10.0, 5.0)),
        Some((a.any(), PointF::new(10.0, 5.0)))
    );
    assert_eq!(
        tree.hit_test(PointF::new(31.0, 7.0)),
        Some((b.any(), PointF::new(0.5, 7.0)))
    );
    // Past the swatches: the root, a container, isn't hit itself.
    assert_eq!(tree.hit_test(PointF::new(100.0, 5.0)), None);
    // Out of the tree.
    assert_eq!(tree.hit_test(PointF::new(10.0, 150.0)), None);
}

#[test]
fn a_later_child_is_hit_before_an_earlier_one_over_it() {
    let mut tree = tree();
    let under = tree.insert(Swatch::new("under", 50.0, 50.0));
    let over = tree.insert(Swatch::new("over", 50.0, 50.0));
    tree.set_style(tree.root(), row());
    tree.append_child(tree.root(), under);
    tree.append_child(tree.root(), over);
    // Pulled back over the first.
    tree.set_style(
        over,
        Style {
            margin: taffy::Rect {
                left: length(-50.0),
                right: length(0.0),
                top: length(0.0),
                bottom: length(0.0),
            },
            ..Style::default()
        },
    );
    tree.layout();
    assert_eq!(tree.hit_test(PointF::new(5.0, 5.0)).unwrap().0, over.any());
    // Hidden, it isn't hit.
    tree.set_style(
        over,
        Style {
            display: taffy::Display::None,
            ..Style::default()
        },
    );
    // Hidden, at once: before it is laid out again.
    assert_eq!(tree.hit_test(PointF::new(5.0, 5.0)).unwrap().0, under.any());
    tree.layout();
    assert_eq!(tree.hit_test(PointF::new(5.0, 5.0)).unwrap().0, under.any());
}

// --- Events -------------------------------------------------------------------

#[test]
fn a_press_not_handled_goes_up_to_the_parent() {
    let mut tree = tree();
    tree.set_style(tree.root(), row());
    let group = tree.insert(Swatch::new("group", 100.0, 50.0));
    tree.append_child(tree.root(), group);
    tree.set_style(group, sized_row(100.0, 50.0));
    let child = tree.insert(Swatch::new("child", 10.0, 10.0).passive());
    tree.append_child(group, child);
    tree.set_style(
        child,
        Style {
            margin: taffy::Rect {
                left: length(4.0),
                right: length(0.0),
                top: length(2.0),
                bottom: length(0.0),
            },
            ..Style::default()
        },
    );
    tree.layout();
    assert_eq!(tree.pointer(down(6.0, 3.0)), Handled::Yes);
    // Each at its own coordinates.
    assert!(heard(&tree, child).contains(&"down 2 1".to_owned()));
    assert!(heard(&tree, group).contains(&"down 6 3".to_owned()));
    let messages = tree.take_messages();
    let pressed: Vec<&String> = messages.iter().filter(|m| m.ends_with("pressed")).collect();
    assert_eq!(pressed, ["group pressed"]);
    // The handler captured the pointer.
    assert_eq!(tree.captured(), Some(group.any()));
}

#[test]
fn the_view_that_handled_a_press_gets_the_pointer_until_its_button_comes_up() {
    let mut tree = tree();
    let [a, b] = row_of(&mut tree, &["a", "b"], 30.0)[..] else {
        unreachable!()
    };
    tree.layout();
    tree.pointer(down(10.0, 10.0));
    take_heard(&mut tree, a);
    take_heard(&mut tree, b);
    // Over b, the moves and the up still go to a, at a's coordinates; b is
    // hovered.
    tree.pointer(move_to(40.0, 10.0));
    tree.pointer(up(40.0, 10.0));
    assert_eq!(
        take_heard(&mut tree, a),
        ["hover false", "move 40 10", "up 40 10"]
    );
    assert_eq!(take_heard(&mut tree, b), ["hover true"]);
    assert_eq!(tree.captured(), None);
    // Not captured any more: a move over b goes to b.
    tree.pointer(move_to(41.0, 10.0));
    assert_eq!(take_heard(&mut tree, b), ["move 11 10"]);
    assert!(take_heard(&mut tree, a).is_empty());
}

#[test]
fn a_captured_view_removed_lets_go_of_the_pointer() {
    let mut tree = tree();
    let [a, b] = row_of(&mut tree, &["a", "b"], 30.0)[..] else {
        unreachable!()
    };
    tree.layout();
    tree.pointer(down(10.0, 10.0));
    tree.remove(a);
    assert_eq!(tree.captured(), None);
    tree.layout();
    // b is where a was: the up goes to it, as the view under the pointer.
    tree.pointer(up(10.0, 10.0));
    assert!(heard(&tree, b).contains(&"up 10 10".to_owned()));
}

#[test]
fn hovering_tells_the_views_left_deepest_first_then_those_come_outermost_first() {
    let mut tree = tree();
    tree.set_style(tree.root(), row());
    let outer = tree.insert(Swatch::new("outer", 100.0, 50.0));
    tree.set_style(outer, sized_row(100.0, 50.0));
    let inner = tree.insert(Swatch::new("inner", 10.0, 10.0));
    tree.append_child(tree.root(), outer);
    tree.append_child(outer, inner);
    tree.layout();
    tree.pointer(move_to(5.0, 5.0));
    assert_eq!(take_heard(&mut tree, outer), ["hover true"]);
    assert_eq!(take_heard(&mut tree, inner), ["hover true", "move 5 5"]);
    // Off the inner one, still over the outer one.
    tree.pointer(move_to(50.0, 5.0));
    assert_eq!(take_heard(&mut tree, inner), ["hover false"]);
    assert_eq!(take_heard(&mut tree, outer), ["move 50 5"]);
    tree.pointer_left();
    assert_eq!(take_heard(&mut tree, outer), ["hover false"]);
    // From the inner one to nothing: the inner one hears first; back, the
    // outer one first.
    tree.take_messages();
    tree.pointer(move_to(5.0, 5.0));
    tree.pointer_left();
    assert_eq!(
        tree.take_messages(),
        [
            "outer hover true",
            "inner hover true",
            "inner hover false",
            "outer hover false"
        ]
    );
}

#[test]
fn keys_go_to_the_focused_view_then_up_and_nowhere_without_one() {
    let mut tree = tree();
    tree.set_style(tree.root(), row());
    let group = tree.insert(Swatch::new("group", 100.0, 50.0));
    tree.set_style(group, sized_row(100.0, 50.0));
    let field = tree.insert(Swatch::new("field", 10.0, 10.0).passive());
    tree.append_child(tree.root(), group);
    tree.append_child(group, field);
    let key = KeyEvent {
        key: Key::Character("a".into()),
        text: Some("a".into()),
        modifiers: Modifiers::NONE,
        pressed: true,
        repeat: false,
    };
    assert_eq!(tree.key(&key), Handled::No);
    tree.set_focus(Some(field.any()));
    assert_eq!(tree.key(&key), Handled::Yes);
    assert_eq!(
        take_heard(&mut tree, field),
        ["focus true", "key Character(\"a\")"]
    );
    assert_eq!(take_heard(&mut tree, group), ["key Character(\"a\")"]);
    // A press that asks for the focus takes it; the other view hears.
    tree.layout();
    tree.pointer(down(50.0, 5.0));
    assert_eq!(tree.focused(), Some(group.any()));
    assert_eq!(take_heard(&mut tree, field), ["focus false"]);
    // The focused view removed, no view has the keys.
    tree.remove(group);
    assert_eq!(tree.focused(), None);
    assert_eq!(tree.key(&key), Handled::No);
}

/// What Tab does with it.
#[derive(Default)]
struct Stop {
    focusable: bool,
    cycles: bool,
    /// Tab is a key it wants, as text does in an editor of code.
    wants_tab: bool,
}

impl View<TestApp> for Stop {
    fn is_focusable(&self) -> bool {
        self.focusable
    }

    fn cycles_focus(&self) -> bool {
        self.cycles
    }

    fn on_key(&mut self, _: &mut EventCtx<'_, TestApp>, _: &KeyEvent) -> Handled {
        if self.wants_tab {
            Handled::Yes
        } else {
            Handled::No
        }
    }
}

fn stop(tree: &mut ViewTree<TestApp>, parent: AnyViewId, stop: Stop) -> AnyViewId {
    let id = tree.insert(stop);
    tree.append_child(parent, id);
    id.any()
}

fn focusable() -> Stop {
    Stop {
        focusable: true,
        ..Stop::default()
    }
}

fn tab(modifiers: Modifiers) -> KeyEvent {
    KeyEvent {
        key: Key::Named(NamedKey::Tab),
        text: Some("\t".into()),
        modifiers,
        pressed: true,
        repeat: false,
    }
}

const SHIFT: Modifiers = Modifiers {
    shift: true,
    ..Modifiers::NONE
};

/// A field beside a dialog of two groups, `a` in the first, `b` and `c` in
/// the second, with a view Tab doesn't stop at between them.
struct Dialog {
    tree: ViewTree<TestApp>,
    field: AnyViewId,
    dialog: AnyViewId,
    groups: [AnyViewId; 2],
    stops: [AnyViewId; 3],
}

impl Dialog {
    fn new() -> Self {
        let mut tree = tree();
        let root = tree.root();
        let field = stop(&mut tree, root, focusable());
        let dialog = Stop {
            cycles: true,
            ..Stop::default()
        };
        let dialog = stop(&mut tree, root, dialog);
        let groups = [(); 2].map(|()| stop(&mut tree, dialog, Stop::default()));
        let a = stop(&mut tree, groups[0], focusable());
        let b = stop(&mut tree, groups[1], focusable());
        stop(&mut tree, groups[1], Stop::default());
        let c = stop(&mut tree, groups[1], focusable());
        Self {
            tree,
            field,
            dialog,
            groups,
            stops: [a, b, c],
        }
    }

    /// Where the focus is after Tab with `modifiers`.
    fn tab(&mut self, modifiers: Modifiers) -> (Handled, Option<AnyViewId>) {
        let handled = self.tree.key(&tab(modifiers));
        (handled, self.tree.focused())
    }
}

#[test]
fn tab_goes_around_a_dialog_in_the_order_it_is_drawn_and_shift_tab_back() {
    let mut d = Dialog::new();
    let [a, b, c] = d.stops;
    d.tree.set_focus(Some(a));
    for at in [b, c, a, b] {
        assert_eq!(d.tab(Modifiers::NONE), (Handled::Yes, Some(at)));
    }
    for at in [a, c, b, a] {
        assert_eq!(d.tab(SHIFT), (Handled::Yes, Some(at)));
    }
}

#[test]
fn tab_skips_what_is_hidden() {
    let mut d = Dialog::new();
    let [a, b, c] = d.stops;
    let hidden = Style {
        display: taffy::Display::None,
        ..Style::default()
    };
    d.tree.set_style(b, hidden.clone());
    d.tree.set_focus(Some(a));
    assert_eq!(d.tab(Modifiers::NONE), (Handled::Yes, Some(c)));
    // And what is in something hidden: `a` alone is left.
    d.tree.set_style(b, Style::default());
    d.tree.set_style(d.groups[1], hidden);
    d.tree.set_focus(Some(a));
    assert_eq!(d.tab(Modifiers::NONE), (Handled::Yes, Some(a)));
}

#[test]
fn a_dialog_with_nothing_to_stop_at_keeps_the_focus_and_the_key() {
    let mut tree = tree();
    let root = tree.root();
    let field = stop(&mut tree, root, focusable());
    let dialog = Stop {
        cycles: true,
        ..Stop::default()
    };
    let dialog = stop(&mut tree, root, dialog);
    tree.set_focus(Some(dialog));
    assert_eq!(tree.key(&tab(Modifiers::NONE)), Handled::Yes);
    assert_eq!(tree.focused(), Some(dialog));
    assert_eq!(tree.advance_focus(dialog, false), None);
    assert_eq!(tree.focused(), Some(dialog));
    assert_ne!(tree.focused(), Some(field));
}

#[test]
fn the_innermost_view_that_cycles_the_focus_keeps_it() {
    let mut d = Dialog::new();
    let [_, b, c] = d.stops;
    let menu = Stop {
        cycles: true,
        ..Stop::default()
    };
    let menu = stop(&mut d.tree, d.dialog, menu);
    let items = [(); 2].map(|()| stop(&mut d.tree, menu, focusable()));
    d.tree.set_focus(Some(items[0]));
    assert_eq!(d.tab(Modifiers::NONE), (Handled::Yes, Some(items[1])));
    assert_eq!(d.tab(Modifiers::NONE), (Handled::Yes, Some(items[0])));
    // Around it, the outer one goes through it.
    d.tree.set_focus(Some(b));
    assert_eq!(d.tab(Modifiers::NONE), (Handled::Yes, Some(c)));
    assert_eq!(d.tab(Modifiers::NONE), (Handled::Yes, Some(items[0])));
}

#[test]
fn tab_is_left_to_whoever_drives_the_tree_where_nothing_cycles_the_focus() {
    let mut d = Dialog::new();
    assert_eq!(d.tab(Modifiers::NONE), (Handled::No, None));
    d.tree.set_focus(Some(d.field));
    assert_eq!(d.tab(Modifiers::NONE), (Handled::No, Some(d.field)));
}

#[test]
fn only_a_tab_pressed_that_no_view_wants_moves_the_focus() {
    let mut d = Dialog::new();
    let a = d.stops[0];
    d.tree.set_focus(Some(a));
    let stays = (Handled::No, Some(a));
    let (ctrl, alt, meta) = (true, true, true);
    let none = Modifiers::NONE;
    assert_eq!(d.tab(Modifiers { ctrl, ..none }), stays);
    assert_eq!(d.tab(Modifiers { alt, ..none }), stays);
    assert_eq!(d.tab(Modifiers { meta, ..none }), stays);
    let up = KeyEvent {
        pressed: false,
        ..tab(none)
    };
    assert_eq!(d.tree.key(&up), Handled::No);
    let space = KeyEvent {
        key: Key::Named(NamedKey::Space),
        ..tab(none)
    };
    assert_eq!(d.tree.key(&space), Handled::No);
    assert_eq!(d.tree.focused(), Some(a));
    let editor = Stop {
        wants_tab: true,
        ..focusable()
    };
    let editor = stop(&mut d.tree, d.dialog, editor);
    d.tree.set_focus(Some(editor));
    assert_eq!(d.tab(none), (Handled::Yes, Some(editor)));
}

#[test]
fn the_focus_comes_in_from_elsewhere_at_the_first_or_the_last() {
    let mut d = Dialog::new();
    let [a, _, c] = d.stops;
    for from in [None, Some(d.field)] {
        d.tree.set_focus(from);
        assert_eq!(d.tree.advance_focus(d.dialog, false), Some(a));
        assert_eq!(d.tree.focused(), Some(a));
        d.tree.set_focus(from);
        assert_eq!(d.tree.advance_focus(d.dialog, true), Some(c));
        assert_eq!(d.tree.focused(), Some(c));
    }
    d.tree.remove(d.dialog);
    assert_eq!(d.tree.advance_focus(d.dialog, false), None);
}

#[test]
fn the_cursor_is_the_view_s_under_the_pointer() {
    let mut tree = tree();
    row_of(&mut tree, &["a"], 30.0);
    tree.layout();
    assert_eq!(tree.cursor(PointF::new(10.0, 10.0)), Cursor::Text);
    assert_eq!(tree.cursor(PointF::new(100.0, 10.0)), Cursor::Default);
}

// --- Painting -----------------------------------------------------------------

fn paints(tree: &ViewTree<TestApp>, id: ViewId<Swatch>) -> u32 {
    tree.get(id).unwrap().paints
}

/// The frame's one layer's invalidation.
fn paint(tree: &mut ViewTree<TestApp>) -> Option<Option<Vec<RectF>>> {
    let frame = tree.paint()?;
    let [layer] = &frame.layers[..] else {
        panic!("one layer")
    };
    Some(layer.invalidation.as_ref().map(|rects| rects.to_vec()))
}

/// No view's kept recording is stale. It paints every view again (so after
/// counting paints).
fn assert_fresh(tree: &mut ViewTree<TestApp>) {
    assert_eq!(tree.stale_views(), Vec::<AnyViewId>::new());
}

#[test]
fn the_first_frame_is_whole_and_an_unchanged_tree_paints_nothing() {
    let mut tree = tree();
    let [a, b] = row_of(&mut tree, &["a", "b"], 30.0)[..] else {
        unreachable!()
    };
    assert_eq!(paint(&mut tree), Some(None));
    assert_eq!(tree.paint().map(|_| ()), None);
    assert_eq!((paints(&tree, a), paints(&tree, b)), (1, 1));
    assert_fresh(&mut tree);
}

#[test]
fn a_view_that_asks_is_painted_again_alone_and_only_where_it_is() {
    let mut tree = tree();
    let [a, b] = row_of(&mut tree, &["a", "b"], 30.0)[..] else {
        unreachable!()
    };
    paint(&mut tree);
    tree.update(b, |swatch, ctx| {
        swatch.set_color(Color::rgb(0, 0, 255), ctx)
    });
    let damage = paint(&mut tree).unwrap().unwrap();
    assert!(!damage.is_empty());
    let b_at = RectF::new(30.0, 0.0, 30.0, 20.0);
    assert!(damage.iter().all(|rect| *rect == b_at));
    assert_eq!((paints(&tree, a), paints(&tree, b)), (1, 2));
    // The same color again: it doesn't ask, nothing is painted.
    tree.update(b, |swatch, ctx| {
        swatch.set_color(Color::rgb(0, 0, 255), ctx)
    });
    assert_eq!(tree.paint().map(|_| ()), None);
    assert_fresh(&mut tree);
}

#[test]
fn a_view_moved_is_drawn_where_it_was_and_is_without_painting_again() {
    let mut tree = tree();
    let [a, b] = row_of(&mut tree, &["a", "b"], 30.0)[..] else {
        unreachable!()
    };
    paint(&mut tree);
    // a hidden: b moves left.
    tree.set_style(
        a,
        Style {
            display: taffy::Display::None,
            ..Style::default()
        },
    );
    let damage = paint(&mut tree).unwrap().unwrap();
    let was = RectF::new(30.0, 0.0, 30.0, 20.0);
    let is = RectF::new(0.0, 0.0, 30.0, 20.0);
    assert!(damage.contains(&was) && damage.contains(&is));
    assert_eq!(paints(&tree, b), 1);
    assert_fresh(&mut tree);
}

#[test]
fn a_view_removed_leaves_damage_where_it_was() {
    let mut tree = tree();
    let [_, b] = row_of(&mut tree, &["a", "b"], 30.0)[..] else {
        unreachable!()
    };
    paint(&mut tree);
    tree.remove(b);
    let damage = paint(&mut tree).unwrap().unwrap();
    assert_eq!(damage, [RectF::new(30.0, 0.0, 30.0, 20.0)]);
    assert_fresh(&mut tree);
}

#[test]
fn a_new_size_paints_the_whole_layer() {
    let mut tree = tree();
    row_of(&mut tree, &["a"], 30.0);
    paint(&mut tree);
    tree.set_size(SizeF::new(300.0, 100.0));
    assert_eq!(paint(&mut tree), Some(None));
    assert_fresh(&mut tree);
}

#[test]
fn a_view_changed_without_asking_is_found_stale() {
    let mut tree = tree();
    let [a] = row_of(&mut tree, &["a"], 30.0)[..] else {
        unreachable!()
    };
    paint(&mut tree);
    tree.update(a, |swatch, _| swatch.color = Some(Color::rgb(255, 0, 0)));
    assert_eq!(tree.paint().map(|_| ()), None);
    assert_eq!(tree.stale_views(), [a.any()]);
}

#[test]
fn the_layer_has_each_view_s_recording_where_it_is_parents_under_children() {
    let mut tree = tree();
    tree.set_style(tree.root(), row());
    let group = tree.insert(Swatch::new("group", 100.0, 50.0));
    tree.set_style(
        group,
        Style {
            padding: taffy::Rect {
                left: length(10.0),
                right: length(0.0),
                top: length(0.0),
                bottom: length(0.0),
            },
            ..sized_row(100.0, 50.0)
        },
    );
    let inner = tree.insert(Swatch::new("inner", 20.0, 20.0));
    tree.append_child(tree.root(), group);
    tree.append_child(group, inner);
    tree.update(inner, |swatch, ctx| {
        swatch.set_color(Color::rgb(0, 128, 0), ctx)
    });
    let frame = tree.paint().unwrap();
    let rects: Vec<(RectF, Color)> = frame.layers[0]
        .display_list
        .ops()
        .iter()
        .filter_map(|op| match op {
            PaintOp::DrawRect { rect, flags } => Some((*rect, flags.color)),
            _ => None,
        })
        .collect();
    // Each drawn in its own coordinates, translated: the group first.
    assert_eq!(
        rects,
        [
            (RectF::new(0.0, 0.0, 100.0, 50.0), Color::WHITE),
            (RectF::new(0.0, 0.0, 20.0, 20.0), Color::rgb(0, 128, 0)),
        ]
    );
    assert_eq!(
        frame.layers[0].display_list.bounds(),
        RectF::new(0.0, 0.0, 100.0, 50.0)
    );
    assert_fresh(&mut tree);
}

#[test]
fn a_view_whose_size_changed_paints_again() {
    let mut tree = tree();
    let [a] = row_of(&mut tree, &["a"], 30.0)[..] else {
        unreachable!()
    };
    tree.set_style(
        a,
        Style {
            flex_grow: 1.0,
            ..Style::default()
        },
    );
    paint(&mut tree);
    assert_eq!(paints(&tree, a), 1);
    tree.set_size(SizeF::new(150.0, 100.0));
    paint(&mut tree);
    assert_eq!(paints(&tree, a), 2);
    assert_fresh(&mut tree);
}

#[test]
fn a_view_that_shrinks_leaves_damage_where_it_was() {
    let mut tree = tree();
    let [a] = row_of(&mut tree, &["a"], 30.0)[..] else {
        unreachable!()
    };
    paint(&mut tree);
    tree.set_style(
        a,
        Style {
            size: Size {
                width: length(10.0),
                height: length(20.0),
            },
            ..Style::default()
        },
    );
    // Painted again at its new size: where it drew before is damage too,
    // though nothing else covers it now.
    let damage = paint(&mut tree).unwrap().unwrap();
    assert!(damage.contains(&RectF::new(0.0, 0.0, 30.0, 20.0)));
    assert_fresh(&mut tree);
}

#[test]
fn a_view_hidden_leaves_damage_where_it_was() {
    let mut tree = tree();
    let [_, b] = row_of(&mut tree, &["a", "b"], 30.0)[..] else {
        unreachable!()
    };
    paint(&mut tree);
    tree.set_style(
        b,
        Style {
            display: taffy::Display::None,
            ..Style::default()
        },
    );
    let damage = paint(&mut tree).unwrap().unwrap();
    assert_eq!(damage, [RectF::new(30.0, 0.0, 30.0, 20.0)]);
    // Shown again, it paints again.
    tree.set_style(b, Style::default());
    let damage = paint(&mut tree).unwrap().unwrap();
    assert!(damage.contains(&RectF::new(30.0, 0.0, 30.0, 20.0)));
    assert_fresh(&mut tree);
}

#[test]
fn a_new_theme_paints_every_view_again() {
    let mut tree = tree();
    let [a, b] = row_of(&mut tree, &["a", "b"], 30.0)[..] else {
        unreachable!()
    };
    paint(&mut tree);
    tree.set_theme(Color::rgb(10, 20, 30));
    assert!(paint(&mut tree).is_some());
    assert_eq!((paints(&tree, a), paints(&tree, b)), (2, 2));
    assert_fresh(&mut tree);
}

/// A leaf that draws a rect without saying where (a visual rect of
/// everywhere), off to the right of itself.
struct Unbounded {
    x: f32,
}

impl View<TestApp> for Unbounded {
    fn measure(
        &mut self,
        _: &mut MeasureCtx<'_, TestApp>,
        _: Size<Option<f32>>,
        _: Size<AvailableSpace>,
    ) -> SizeF {
        SizeF::new(10.0, 10.0)
    }

    fn paint(&mut self, _: &mut PaintCtx<'_, TestApp>, list: &mut DisplayItemList) {
        list.push(
            PaintOp::DrawRect {
                rect: RectF::new(self.x, 0.0, 10.0, 10.0),
                flags: PaintFlags::fill(Color::WHITE),
            },
            None,
        );
    }
}

#[test]
fn an_op_recorded_without_a_rect_damages_the_whole_layer() {
    let mut tree = tree();
    let id = tree.insert(Unbounded { x: 100.0 });
    tree.append_child(tree.root(), id);
    paint(&mut tree);
    tree.update(id, |view, ctx| {
        view.x = 150.0;
        ctx.request_paint();
    });
    let damage = paint(&mut tree).unwrap().unwrap();
    assert_eq!(damage, [RectF::new(0.0, 0.0, 200.0, 100.0)]);
}

#[test]
#[should_panic(expected = "views changed without asking to be painted again")]
fn checking_recordings_a_paint_panics_at_a_view_changed_without_asking() {
    let mut tree = tree();
    tree.set_check_recordings(true);
    let [a] = row_of(&mut tree, &["a"], 30.0)[..] else {
        unreachable!()
    };
    tree.paint();
    tree.update(a, |swatch, _| swatch.color = Some(Color::rgb(255, 0, 0)));
    tree.paint();
}

#[test]
fn checking_recordings_a_paint_of_fresh_views_passes() {
    let mut tree = tree();
    tree.set_check_recordings(true);
    let [a] = row_of(&mut tree, &["a"], 30.0)[..] else {
        unreachable!()
    };
    tree.paint();
    tree.update(a, |swatch, ctx| {
        swatch.set_color(Color::rgb(255, 0, 0), ctx)
    });
    assert!(tree.paint().is_some());
}

// --- Description ----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct TileProps {
    width: f32,
    color: Color,
}

/// A leaf made from its props, counting the props it was given after, how
/// often it painted, and heard it was added.
struct Tile {
    props: TileProps,
    sets: u32,
    paints: u32,
    added: u32,
    /// Where it was pressed last.
    pressed: Option<PointF>,
}

impl View<TestApp> for Tile {
    fn measure(
        &mut self,
        _: &mut MeasureCtx<'_, TestApp>,
        _: Size<Option<f32>>,
        _: Size<AvailableSpace>,
    ) -> SizeF {
        SizeF::new(self.props.width, 10.0)
    }

    fn on_added(&mut self, _: &mut EventCtx<'_, TestApp>) {
        self.added += 1;
    }

    fn on_pointer(&mut self, _: &mut EventCtx<'_, TestApp>, event: &PointerEvent) -> Handled {
        self.pressed = Some(event.position());
        Handled::Yes
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, TestApp>, list: &mut DisplayItemList) {
        self.paints += 1;
        list.push_op(PaintOp::DrawRect {
            rect: RectF::from_size(ctx.size()),
            flags: PaintFlags::fill(self.props.color),
        });
    }
}

impl crate::Component<TestApp> for Tile {
    type Props = TileProps;

    fn create(props: &TileProps, _: &mut crate::CreateCtx<'_, TestApp>) -> Self {
        Self {
            props: props.clone(),
            sets: 0,
            paints: 0,
            added: 0,
            pressed: None,
        }
    }

    fn set_props(&mut self, props: &TileProps, ctx: &mut EventCtx<'_, TestApp>) {
        self.sets += 1;
        if props.width != self.props.width {
            ctx.request_layout();
        }
        if props.color != self.props.color {
            ctx.request_paint();
        }
        self.props = props.clone();
    }
}

type El = crate::Element<TestApp>;

fn tile(width: f32) -> El {
    El::new::<Tile>(TileProps {
        width,
        color: Color::rgb(0, 0, 255),
    })
}

/// A row of `children` as the root.
fn described(tree: &mut ViewTree<TestApp>, children: Vec<El>) {
    tree.describe(El::container().style(row()).children(children));
}

/// The root's children's ids.
fn ids(tree: &ViewTree<TestApp>) -> Vec<AnyViewId> {
    tree.children(tree.root()).to_vec()
}

fn tile_at(tree: &ViewTree<TestApp>, index: usize) -> &Tile {
    let id = ids(tree)[index];
    tree.get(ViewId::<Tile>::new(id)).unwrap()
}

#[test]
fn a_description_makes_its_views_with_their_props_and_styles() {
    let mut tree = tree();
    described(
        &mut tree,
        vec![
            tile(30.0),
            El::container()
                .style(sized_row(50.0, 20.0))
                .child(tile(10.0).name("inner")),
        ],
    );
    tree.layout();
    let [first, group] = ids(&tree)[..] else {
        panic!("two children")
    };
    assert_eq!(tree.bounds(first), Some(RectF::new(0.0, 0.0, 30.0, 10.0)));
    assert_eq!(tree.bounds(group), Some(RectF::new(30.0, 0.0, 50.0, 20.0)));
    let inner = tree.find::<Tile>("inner").unwrap();
    assert_eq!(tree.parent(inner), Some(group));
    assert_eq!(tree.get(inner).unwrap().props.width, 10.0);
    // Found only as what it is.
    assert!(tree.find::<crate::Container>("inner").is_none());
    assert!(tree.find::<Tile>("nobody").is_none());
}

#[test]
fn equal_props_leave_a_view_alone_and_new_ones_are_given_to_it() {
    let mut tree = tree();
    described(&mut tree, vec![tile(30.0), tile(40.0)]);
    let before = ids(&tree);
    paint(&mut tree);
    described(&mut tree, vec![tile(30.0), tile(40.0)]);
    assert_eq!(ids(&tree), before, "the same views");
    assert_eq!((tile_at(&tree, 0).sets, tile_at(&tree, 1).sets), (0, 0));
    assert_eq!(tree.paint().map(|_| ()), None);
    // Another color for the second: given to it, painted again.
    described(
        &mut tree,
        vec![
            tile(30.0),
            El::new::<Tile>(TileProps {
                width: 40.0,
                color: Color::rgb(255, 0, 0),
            }),
        ],
    );
    assert_eq!(ids(&tree), before);
    assert_eq!((tile_at(&tree, 0).sets, tile_at(&tree, 1).sets), (0, 1));
    let damage = paint(&mut tree).unwrap().unwrap();
    assert_eq!(damage, [RectF::new(30.0, 0.0, 40.0, 10.0)]);
    // Wider: laid out again, the first stays.
    described(&mut tree, vec![tile(30.0), tile(60.0)]);
    tree.layout();
    assert_eq!(tree.bounds(ids(&tree)[1]).unwrap().width, 60.0);
    paint(&mut tree);
    assert_fresh(&mut tree);
}

#[test]
fn keyed_views_moved_are_kept_and_moved() {
    let mut tree = tree();
    described(
        &mut tree,
        vec![tile(10.0).key(1), tile(20.0).key(2), tile(30.0).key(3)],
    );
    let [a, b, c] = ids(&tree)[..] else {
        panic!("three")
    };
    described(
        &mut tree,
        vec![tile(30.0).key(3), tile(10.0).key(1), tile(20.0).key(2)],
    );
    assert_eq!(ids(&tree), [c, a, b]);
    // One taken out of the middle, one new at the end.
    described(
        &mut tree,
        vec![tile(30.0).key(3), tile(20.0).key(2), tile(5.0).key(4)],
    );
    let after = ids(&tree);
    assert_eq!(after[..2], [c, b]);
    assert!(!tree.contains(a));
    assert!(![a, b, c].contains(&after[2]));
    tree.layout();
    assert_eq!(tree.bounds(after[2]).unwrap().width, 5.0);
}

#[test]
fn views_without_keys_are_matched_by_place_and_another_type_is_made_anew() {
    let mut tree = tree();
    described(&mut tree, vec![tile(10.0), tile(20.0)]);
    let [a, b] = ids(&tree)[..] else {
        panic!("two")
    };
    // The first stays (another width given to it); a container where the
    // second was is new; the second's gone.
    described(&mut tree, vec![tile(15.0), El::container()]);
    let [first, second] = ids(&tree)[..] else {
        panic!("two")
    };
    assert_eq!(first, a);
    assert_eq!(tile_at(&tree, 0).sets, 1);
    assert_ne!(second, b);
    assert!(!tree.contains(b));
    // Fewer: the rest removed.
    described(&mut tree, vec![tile(15.0)]);
    assert_eq!(ids(&tree), [a]);
    assert!(!tree.contains(second));
}

#[test]
fn children_are_described_within_their_parent() {
    let mut tree = tree();
    let group = |children: Vec<El>| {
        El::container()
            .key("group")
            .style(sized_row(100.0, 20.0))
            .children(children)
    };
    described(
        &mut tree,
        vec![group(vec![tile(10.0).key(1), tile(20.0).key(2)])],
    );
    let parent = ids(&tree)[0];
    let inner = tree.children(parent).to_vec();
    described(
        &mut tree,
        vec![group(vec![tile(20.0).key(2), tile(10.0).key(1)])],
    );
    assert_eq!(ids(&tree), [parent]);
    assert_eq!(tree.children(parent), [inner[1], inner[0]]);
    // A new style for the group: laid out with it.
    tree.describe(
        El::container().style(row()).child(
            El::container()
                .key("group")
                .style(sized_row(80.0, 20.0))
                .children(vec![tile(20.0).key(2), tile(10.0).key(1)]),
        ),
    );
    tree.layout();
    assert_eq!(tree.bounds(parent).unwrap().width, 80.0);
}

#[test]
fn a_name_described_no_more_finds_nothing() {
    let mut tree = tree();
    described(&mut tree, vec![tile(10.0).name("first").key(1)]);
    let first = tree.find::<Tile>("first").unwrap();
    // The view gone, then a new one of the same type in its slot, unnamed.
    described(&mut tree, vec![]);
    described(&mut tree, vec![tile(20.0).key(2)]);
    assert!(!tree.contains(first));
    assert_eq!(ids(&tree)[0].index, first.any().index);
    assert!(tree.find::<Tile>("first").is_none());
}

#[test]
fn every_view_of_a_type_is_found_in_paint_order() {
    let mut tree = tree();
    described(
        &mut tree,
        vec![
            tile(10.0).key(1),
            El::container()
                .key(2)
                .style(sized_row(50.0, 20.0))
                .child(tile(20.0).key(3)),
            tile(30.0).key(4),
        ],
    );
    let widths: Vec<f32> = tree
        .find_all::<Tile>()
        .into_iter()
        .map(|id| tree.get(id).unwrap().props.width)
        .collect();
    assert_eq!(widths, [10.0, 20.0, 30.0]);
    assert!(tree.find_all::<Swatch>().is_empty());
}

// --- Scrolling ----------------------------------------------------------------

/// The root a row: a swatch 40 wide, then a scroll view 100 × 50 whose
/// column of five swatches, 100 × 20 each, reaches 100 down. The rows
/// don't handle the pointer: a wheel over them goes up to the scroll view.
fn scrolling(tree: &mut ViewTree<TestApp>) -> (ViewId<ScrollView>, Vec<ViewId<Swatch>>) {
    tree.set_style(tree.root(), row());
    let left = tree.insert(Swatch::new("left", 40.0, 20.0));
    tree.append_child(tree.root(), left);
    let scroll = tree.insert(ScrollView::default());
    tree.set_style(
        scroll,
        Style {
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::FLEX_START,
            size: Size {
                width: length(100.0),
                height: length(50.0),
            },
            ..Style::default()
        },
    );
    tree.append_child(tree.root(), scroll);
    let rows = ["r0", "r1", "r2", "r3", "r4"]
        .into_iter()
        .map(|name| {
            let id = tree.insert(Swatch::new(name, 100.0, 20.0).passive());
            tree.append_child(scroll, id);
            id
        })
        .collect();
    (scroll, rows)
}

fn wheel(x: f32, y: f32, dy: f32) -> PointerEvent {
    PointerEvent::Wheel {
        position: PointF::new(x, y),
        delta: PointF::new(0.0, dy),
        modifiers: Modifiers::NONE,
    }
}

fn offset(tree: &ViewTree<TestApp>, scroll: ViewId<ScrollView>) -> f32 {
    tree.get(scroll).unwrap().offset().y
}

/// Each layer's owner, origin, clip and invalidation.
type LayerSeen = (Option<AnyViewId>, PointF, Option<RectF>, Option<Vec<RectF>>);

fn layers(tree: &mut ViewTree<TestApp>) -> Option<Vec<LayerSeen>> {
    let frame = tree.paint()?;
    Some(
        frame
            .layers
            .iter()
            .map(|layer| {
                (
                    layer.owner,
                    layer.origin,
                    layer.clip,
                    layer.invalidation.as_ref().map(|rects| rects.to_vec()),
                )
            })
            .collect(),
    )
}

#[test]
fn a_wheel_scrolls_within_the_content_and_past_its_ends_goes_up() {
    let mut tree = tree();
    let (scroll, _) = scrolling(&mut tree);
    tree.layout();
    assert_eq!(tree.pointer(wheel(60.0, 10.0, 30.0)), Handled::Yes);
    assert_eq!(offset(&tree, scroll), 30.0);
    // 100 of content in 50: no further than 50.
    assert_eq!(tree.pointer(wheel(60.0, 10.0, 100.0)), Handled::Yes);
    assert_eq!(offset(&tree, scroll), 50.0);
    // At its end it doesn't take the wheel: an ancestor may.
    assert_eq!(tree.pointer(wheel(60.0, 10.0, 10.0)), Handled::No);
    assert_eq!(tree.pointer(wheel(60.0, 10.0, -500.0)), Handled::Yes);
    assert_eq!(offset(&tree, scroll), 0.0);
    // Not over it: not its.
    tree.pointer(wheel(20.0, 10.0, 30.0));
    assert_eq!(offset(&tree, scroll), 0.0);
}

#[test]
fn a_scroll_view_s_children_are_a_layer_of_their_own_cut_to_it() {
    let mut tree = tree();
    let (scroll, rows) = scrolling(&mut tree);
    let frame = tree.paint().unwrap();
    let [root, scrolled] = &frame.layers[..] else {
        panic!("two layers")
    };
    assert_eq!(root.owner, None);
    assert_eq!(root.size, SizeF::new(200.0, 100.0));
    assert_eq!(scrolled.owner, Some(scroll.any()));
    // As large as the content; where the view is, cut to it.
    assert_eq!(scrolled.size, SizeF::new(100.0, 100.0));
    assert_eq!(scrolled.origin, PointF::new(40.0, 0.0));
    assert_eq!(scrolled.clip, Some(RectF::new(40.0, 0.0, 100.0, 50.0)));
    assert_eq!(scrolled.invalidation, None);
    // The rows in it, at their places in it; none in the tree's layer.
    let in_scrolled = scrolled.display_list.visual_rects();
    assert!(
        (0..rows.len())
            .map(|i| RectF::new(0.0, 20.0 * i as f32, 100.0, 20.0))
            .all(|row| in_scrolled.contains(&row))
    );
    assert_eq!(
        scrolled.display_list.bounds(),
        RectF::new(0.0, 0.0, 100.0, 100.0)
    );
    assert_eq!(root.display_list.bounds(), RectF::new(0.0, 0.0, 40.0, 20.0));
    assert_fresh(&mut tree);
}

#[test]
fn scrolling_moves_the_layer_and_paints_nothing_again() {
    let mut tree = tree();
    let (scroll, rows) = scrolling(&mut tree);
    tree.paint();
    tree.pointer(wheel(60.0, 10.0, 30.0));
    let seen = layers(&mut tree).unwrap();
    assert_eq!(
        seen,
        [
            (None, PointF::new(0.0, 0.0), None, Some(vec![])),
            (
                Some(scroll.any()),
                PointF::new(40.0, -30.0),
                Some(RectF::new(40.0, 0.0, 100.0, 50.0)),
                Some(vec![]),
            ),
        ]
    );
    assert!(rows.iter().all(|&row| paints(&tree, row) == 1));
    // Scrolled no further: no frame.
    assert!(tree.paint().is_none());
    assert_fresh(&mut tree);
}

#[test]
fn a_view_in_a_scroll_view_damages_its_layer_where_it_is_in_it() {
    let mut tree = tree();
    let (scroll, rows) = scrolling(&mut tree);
    tree.paint();
    tree.pointer(wheel(60.0, 10.0, 30.0));
    tree.paint();
    tree.update(rows[2], |swatch, ctx| {
        swatch.set_color(Color::rgb(0, 0, 255), ctx)
    });
    let seen = layers(&mut tree).unwrap();
    assert_eq!(seen[0].3, Some(vec![]));
    assert_eq!(seen[1].0, Some(scroll.any()));
    // In the layer's coordinates: unmoved by the offset.
    assert_eq!(seen[1].3, Some(vec![RectF::new(0.0, 40.0, 100.0, 20.0)]));
    assert_fresh(&mut tree);
}

#[test]
fn hits_and_bounds_follow_the_scroll() {
    let mut tree = tree();
    let (scroll, rows) = scrolling(&mut tree);
    tree.layout();
    assert_eq!(
        tree.hit_test(PointF::new(60.0, 25.0)),
        Some((rows[1].any(), PointF::new(20.0, 5.0)))
    );
    tree.pointer(wheel(60.0, 10.0, 30.0));
    // 25 down the view is 55 down its content: the third row's 15.
    assert_eq!(
        tree.hit_test(PointF::new(60.0, 25.0)),
        Some((rows[2].any(), PointF::new(20.0, 15.0)))
    );
    assert_eq!(
        tree.absolute_bounds(rows[2]),
        Some(RectF::new(40.0, 10.0, 100.0, 20.0))
    );
    // Its own bounds don't move.
    assert_eq!(
        tree.absolute_bounds(scroll),
        Some(RectF::new(40.0, 0.0, 100.0, 50.0))
    );
    // Below the view, its rows can't be hit, even where they are drawn
    // unscrolled.
    assert_eq!(
        tree.hit_test(PointF::new(60.0, 70.0)).map(|(id, _)| id),
        None
    );
    tree.pointer(down(60.0, 25.0));
    assert_eq!(take_heard(&mut tree, rows[2]), ["hover true", "down 20 15"]);
}

#[test]
fn what_scrolls_under_the_pointer_is_hovered_then() {
    let mut tree = tree();
    let (_, rows) = scrolling(&mut tree);
    tree.layout();
    tree.pointer(move_to(60.0, 25.0));
    take_heard(&mut tree, rows[1]);
    tree.pointer(wheel(60.0, 25.0, 20.0));
    assert_eq!(
        take_heard(&mut tree, rows[1]),
        ["wheel 20 5", "hover false"]
    );
    assert_eq!(take_heard(&mut tree, rows[2]), ["hover true"]);
}

#[test]
fn a_wheel_goes_to_what_is_under_the_pointer_even_while_another_view_has_it() {
    let mut tree = tree();
    let (scroll, rows) = scrolling(&mut tree);
    let left = tree.children(tree.root())[0];
    tree.layout();
    // The left swatch has the pointer while its button is down.
    tree.pointer(down(10.0, 10.0));
    assert_eq!(tree.captured(), Some(left));
    assert_eq!(tree.pointer(wheel(60.0, 10.0, 30.0)), Handled::Yes);
    assert_eq!(offset(&tree, scroll), 30.0);
    assert_eq!(tree.captured(), Some(left));
    assert!(!heard(&tree, rows[0]).iter().any(|e| e.starts_with("down")));
}

#[test]
fn a_scroll_view_keeps_within_its_content_as_it_shrinks() {
    let mut tree = tree();
    let (scroll, rows) = scrolling(&mut tree);
    tree.layout();
    tree.pointer(wheel(60.0, 10.0, 50.0));
    assert_eq!(offset(&tree, scroll), 50.0);
    // Three rows left: 60 of content in 50.
    tree.remove(rows[4]);
    tree.remove(rows[3]);
    tree.paint();
    assert_eq!(offset(&tree, scroll), 10.0);
    // Shorter than the view: none.
    tree.remove(rows[2]);
    let seen = layers(&mut tree).unwrap();
    assert_eq!(offset(&tree, scroll), 0.0);
    // The layer as large as the view: a new size, drawn whole.
    assert_eq!(seen[1].1, PointF::new(40.0, 0.0));
    assert_eq!(seen[1].3, None);
    let frame = tree.paint();
    assert!(frame.is_none());
    tree.remove(rows[1]);
    let frame = tree.paint().unwrap();
    assert_eq!(frame.layers[1].size, SizeF::new(100.0, 50.0));
}

#[test]
fn a_scroll_view_in_another_is_cut_to_both_and_moved_by_both() {
    let mut tree = tree();
    let (outer, rows) = scrolling(&mut tree);
    // In place of the second row, a scroll view 100 × 30 of two rows.
    let inner = tree.insert(ScrollView::default());
    tree.set_style(
        inner,
        Style {
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            size: Size {
                width: length(100.0),
                height: length(30.0),
            },
            ..Style::default()
        },
    );
    tree.insert_child(outer, 1, inner);
    tree.remove(rows[1]);
    for name in ["i0", "i1"] {
        let id = tree.insert(Swatch::new(name, 100.0, 20.0).passive());
        tree.append_child(inner, id);
    }
    tree.layout();
    // The outer scrolled 30: the inner, 20 down its content, is 10 above
    // the outer's top, cut by it.
    tree.update(outer, |view, ctx| {
        view.scroll_to(PointF::new(0.0, 30.0), ctx)
    });
    tree.update(inner, |view, ctx| {
        view.scroll_to(PointF::new(0.0, 5.0), ctx)
    });
    let frame = tree.paint().unwrap();
    let [_, _, nested] = &frame.layers[..] else {
        panic!("the tree's, the outer's and the inner's")
    };
    assert_eq!(nested.owner, Some(inner.any()));
    assert_eq!(nested.origin, PointF::new(40.0, -15.0));
    assert_eq!(nested.clip, Some(RectF::new(40.0, 0.0, 100.0, 20.0)));
}

#[test]
fn a_rect_is_scrolled_to_as_little_as_shows_it() {
    let mut tree = tree();
    let (scroll, _) = scrolling(&mut tree);
    tree.layout();
    let to = |tree: &mut ViewTree<TestApp>, rect: RectF| {
        tree.update(scroll, |view, ctx| view.scroll_rect_to_visible(rect, ctx));
        offset(tree, scroll)
    };
    // Below: its bottom at the bottom.
    assert_eq!(to(&mut tree, RectF::new(0.0, 60.0, 100.0, 20.0)), 30.0);
    // Showing already: no change.
    assert_eq!(to(&mut tree, RectF::new(0.0, 40.0, 100.0, 20.0)), 30.0);
    // Above: its top at the top.
    assert_eq!(to(&mut tree, RectF::new(0.0, 20.0, 100.0, 20.0)), 20.0);
    // Past the end: as far as it goes.
    assert_eq!(to(&mut tree, RectF::new(0.0, 90.0, 100.0, 20.0)), 50.0);
    // Taller than the view, from below the top: its top, not its bottom.
    assert_eq!(to(&mut tree, RectF::new(0.0, 0.0, 100.0, 20.0)), 0.0);
    assert_eq!(to(&mut tree, RectF::new(0.0, 10.0, 100.0, 80.0)), 10.0);
}

/// A container that paints a background, in a layer of its own while
/// `on`.
struct Layered {
    on: bool,
}

impl View<TestApp> for Layered {
    fn paint(&mut self, ctx: &mut PaintCtx<'_, TestApp>, list: &mut DisplayItemList) {
        let rect = RectF::from_size(ctx.size());
        list.push(
            PaintOp::DrawRect {
                rect,
                flags: PaintFlags::fill(Color::rgb(0, 0, 255)),
            },
            Some(rect),
        );
    }

    fn paints_to_layer(&self) -> bool {
        self.on
    }
}

#[test]
fn a_view_that_paints_to_a_layer_has_itself_and_its_children_in_it() {
    let mut tree = tree();
    tree.set_style(tree.root(), row());
    let left = tree.insert(Swatch::new("left", 40.0, 20.0));
    tree.append_child(tree.root(), left);
    let panel = tree.insert(Layered { on: true });
    tree.set_style(panel, sized_row(60.0, 50.0));
    tree.append_child(tree.root(), panel);
    let inner = tree.insert(Swatch::new("inner", 20.0, 20.0));
    tree.append_child(panel, inner);
    let frame = tree.paint().unwrap();
    let [root, layer] = &frame.layers[..] else {
        panic!("two layers")
    };
    assert_eq!(root.display_list.bounds(), RectF::new(0.0, 0.0, 40.0, 20.0));
    assert_eq!(layer.owner, Some(panel.any()));
    assert_eq!(layer.origin, PointF::new(40.0, 0.0));
    assert_eq!(layer.size, SizeF::new(60.0, 50.0));
    assert_eq!(layer.clip, None);
    assert_eq!(
        layer.display_list.bounds(),
        RectF::new(0.0, 0.0, 60.0, 50.0)
    );
    assert!(tree.is_within(inner, panel) && !tree.is_within(left, panel));
    // A child painted again damages the layer, in its coordinates.
    tree.update(inner, |swatch, ctx| {
        swatch.set_color(Color::rgb(0, 128, 0), ctx)
    });
    let seen = layers(&mut tree).unwrap();
    assert_eq!(seen[0].3, Some(vec![]));
    assert_eq!(seen[1].3, Some(vec![RectF::new(0.0, 0.0, 20.0, 20.0)]));
    // No layer of its own any more: it and its child are in the tree's,
    // where they are.
    tree.update(panel, |view, ctx| {
        view.on = false;
        ctx.request_paint();
    });
    let seen = layers(&mut tree).unwrap();
    assert_eq!(seen.len(), 1);
    let damage = seen[0].3.clone().unwrap();
    assert!(damage.contains(&RectF::new(40.0, 0.0, 60.0, 50.0)));
    assert!(damage.contains(&RectF::new(40.0, 0.0, 20.0, 20.0)));
    assert_fresh(&mut tree);
}

#[test]
fn a_hidden_view_s_children_are_hidden_and_shown_again_with_it() {
    let mut tree = tree();
    tree.set_style(tree.root(), row());
    let group = tree.insert(crate::Container);
    tree.set_style(
        group,
        Style {
            display: taffy::Display::None,
            ..sized_row(100.0, 50.0)
        },
    );
    tree.append_child(tree.root(), group);
    let inner = tree.insert(Swatch::new("inner", 20.0, 20.0));
    tree.append_child(group, inner);
    tree.paint();
    assert_eq!(tree.hit_test(PointF::new(5.0, 5.0)), None);
    tree.set_style(group, sized_row(100.0, 50.0));
    tree.paint();
    assert_eq!(
        tree.hit_test(PointF::new(5.0, 5.0)).map(|(id, _)| id),
        Some(inner.any())
    );
}

#[test]
fn a_view_painted_to_a_layer_in_a_scroll_view_moves_with_it() {
    let mut tree = tree();
    let (scroll, rows) = scrolling(&mut tree);
    // In place of the second row.
    let panel = tree.insert(Layered { on: true });
    tree.set_style(
        panel,
        Style {
            flex_shrink: 0.0,
            ..sized_row(100.0, 20.0)
        },
    );
    tree.insert_child(scroll, 1, panel);
    tree.remove(rows[1]);
    tree.layout();
    tree.update(scroll, |view, ctx| {
        view.scroll_to(PointF::new(0.0, 30.0), ctx)
    });
    let frame = tree.paint().unwrap();
    let [_, scrolled, layer] = &frame.layers[..] else {
        panic!("the tree's, the scrolled one and the panel's")
    };
    assert_eq!(scrolled.origin, PointF::new(40.0, -30.0));
    // 20 down the scrolled content: 10 above the window's top.
    assert_eq!(layer.owner, Some(panel.any()));
    assert_eq!(layer.origin, PointF::new(40.0, -10.0));
    assert_eq!(layer.clip, Some(RectF::new(40.0, 0.0, 100.0, 50.0)));
}

#[test]
fn position_absolute_does_not_affect_in_flow_siblings_and_paints_and_hits_over_them() {
    let mut tree = tree();
    tree.set_size(SizeF::new(400.0, 300.0));
    tree.set_style(tree.root(), row());

    let first = tree.insert(Swatch::new("first", 100.0, 50.0));
    let abs = tree.insert(Swatch::new("abs", 80.0, 40.0));
    let second = tree.insert(Swatch::new("second", 100.0, 50.0));
    tree.set_style(
        abs,
        Style {
            position: taffy::Position::Absolute,
            inset: taffy::Rect {
                left: length(20.0),
                top: length(10.0),
                right: auto(),
                bottom: auto(),
            },
            ..Style::default()
        },
    );
    // Placed BEFORE `second` in the tree: because it is out-of-flow, it
    // neither pushes `second` right nor paints under `second`.
    tree.append_child(tree.root(), first);
    tree.append_child(tree.root(), abs);
    tree.append_child(tree.root(), second);

    let frame = tree.paint().unwrap();
    assert_eq!(tree.bounds(first), Some(RectF::new(0.0, 0.0, 100.0, 50.0)));
    assert_eq!(
        tree.bounds(second),
        Some(RectF::new(100.0, 0.0, 100.0, 50.0))
    );
    assert_eq!(tree.bounds(abs), Some(RectF::new(20.0, 10.0, 80.0, 40.0)));
    assert_eq!(
        tree.absolute_bounds(abs),
        Some(RectF::new(20.0, 10.0, 80.0, 40.0))
    );
    // Hit test prefers the out-of-flow view over `first` where they overlap.
    assert_eq!(
        tree.hit_test(PointF::new(30.0, 20.0)),
        Some((abs.any(), PointF::new(10.0, 10.0)))
    );
    assert_eq!(
        tree.hit_test(PointF::new(5.0, 5.0)),
        Some((first.any(), PointF::new(5.0, 5.0)))
    );
    // Paint order: `first`, `second`, then `abs` last (on top).
    let draws: Vec<RectF> = frame.layers[0]
        .display_list
        .ops()
        .iter()
        .filter_map(|op| match op {
            PaintOp::DrawRect { rect, .. } => Some(*rect),
            _ => None,
        })
        .collect();
    assert_eq!(draws.len(), 3);
    assert_eq!(draws[2], RectF::new(0.0, 0.0, 80.0, 40.0));
    assert_fresh(&mut tree);
}

#[test]
fn position_absolute_uses_nearest_positioned_ancestor_or_hoists_to_root() {
    let mut tree = tree();
    tree.set_size(SizeF::new(400.0, 300.0));
    tree.set_style(tree.root(), row());

    // A static wrapper shifted right by a leading spacer: an absolute child
    // inside it must hoist to the root without double-counting the wrapper's x.
    let spacer = tree.insert(Swatch::new("spacer", 50.0, 40.0));
    let static_wrap = tree.insert(crate::Container);
    tree.set_style(static_wrap, sized_row(60.0, 40.0));
    let hoisted = tree.insert(Swatch::new("hoisted", 30.0, 20.0));
    tree.set_style(
        hoisted,
        Style {
            position: taffy::Position::Absolute,
            inset: taffy::Rect {
                left: auto(),
                right: length(10.0),
                top: length(15.0),
                bottom: auto(),
            },
            ..Style::default()
        },
    );
    tree.append_child(static_wrap, hoisted);

    // A `Position::Relative` ancestor claims its own absolute child, which may
    // extend outside the ancestor's bounds and remain hit-testable there.
    let rel = tree.insert(crate::Container);
    tree.set_style(
        rel,
        Style {
            position: taffy::Position::Relative,
            ..sized_row(80.0, 30.0)
        },
    );
    let popover = tree.insert(Swatch::new("popover", 100.0, 50.0));
    tree.set_style(
        popover,
        Style {
            position: taffy::Position::Absolute,
            inset: taffy::Rect {
                left: length(5.0),
                top: length(35.0),
                right: auto(),
                bottom: auto(),
            },
            ..Style::default()
        },
    );
    tree.append_child(rel, popover);

    tree.append_child(tree.root(), spacer);
    tree.append_child(tree.root(), static_wrap);
    tree.append_child(tree.root(), rel);
    tree.paint();

    // `hoisted` resolved against the 400x300 root (`right: 10` => x = 360).
    assert_eq!(
        tree.absolute_bounds(hoisted),
        Some(RectF::new(360.0, 15.0, 30.0, 20.0))
    );
    assert_eq!(
        tree.hit_test(PointF::new(370.0, 25.0)),
        Some((hoisted.any(), PointF::new(10.0, 10.0)))
    );

    // `rel` starts at x = 50 + 60 = 110; `popover` sits at (115, 35) below `rel`'s 30px height.
    assert_eq!(
        tree.absolute_bounds(popover),
        Some(RectF::new(115.0, 35.0, 100.0, 50.0))
    );
    assert_eq!(
        tree.hit_test(PointF::new(150.0, 60.0)),
        Some((popover.any(), PointF::new(35.0, 25.0)))
    );

    // Moving `hoisted` into a hidden container detaches it from root's hoisted
    // list immediately (even before the next layout pass).
    let hidden = tree.insert(crate::Container);
    tree.set_style(
        hidden,
        Style {
            display: taffy::Display::None,
            ..Style::default()
        },
    );
    tree.append_child(tree.root(), hidden);
    tree.append_child(hidden, hoisted);
    assert_eq!(tree.hit_test(PointF::new(370.0, 25.0)), None);

    // Removing `static_wrap` cleans everything cleanly on the next paint.
    tree.remove(static_wrap);
    tree.paint();
    assert_eq!(tree.hit_test(PointF::new(370.0, 25.0)), None);
    assert_fresh(&mut tree);
}

#[test]
fn position_absolute_layered_bubble_with_scroll_view_moves_and_hides_cleanly() {
    let mut tree = tree();
    tree.set_size(SizeF::new(500.0, 400.0));
    tree.set_style(
        tree.root(),
        Style {
            display: taffy::Display::Grid,
            grid_template_columns: vec![taffy::prelude::minmax(
                length(0.0),
                taffy::prelude::fr(1.0),
            )],
            grid_template_rows: vec![taffy::prelude::minmax(length(0.0), taffy::prelude::fr(1.0))],
            ..Style::default()
        },
    );

    let bg = tree.insert(Swatch::new("bg", 500.0, 400.0));
    tree.append_child(tree.root(), bg);

    let bubble = tree.insert(Layered { on: true });
    let bubble_style = |x: f32, y: f32, display: taffy::Display| Style {
        display,
        position: taffy::Position::Absolute,
        flex_direction: FlexDirection::Column,
        inset: taffy::Rect {
            left: length(x),
            top: length(y),
            right: auto(),
            bottom: auto(),
        },
        size: Size {
            width: length(200.0),
            height: auto(),
        },
        max_size: Size {
            width: auto(),
            height: length(80.0),
        },
        ..Style::default()
    };
    tree.set_style(bubble, bubble_style(120.0, 40.0, taffy::Display::Flex));
    tree.append_child(tree.root(), bubble);

    let scroll = tree.insert(ScrollView::default());
    tree.set_style(
        scroll,
        Style {
            flex_direction: FlexDirection::Column,
            flex_shrink: 1.0,
            min_size: Size {
                width: length(0.0),
                height: length(0.0),
            },
            overflow: taffy::Point {
                x: taffy::Overflow::Visible,
                y: taffy::Overflow::Scroll,
            },
            ..Style::default()
        },
    );
    tree.append_child(bubble, scroll);

    let mut rows = Vec::new();
    for i in 0..5 {
        let row = tree.insert(Swatch::new("row", 200.0, 30.0).passive());
        tree.set_style(
            row,
            Style {
                flex_shrink: 0.0,
                size: Size {
                    width: length(200.0),
                    height: length(30.0),
                },
                ..Style::default()
            },
        );
        tree.append_child(scroll, row);
        rows.push((i, row));
    }

    let frame = tree.paint().unwrap();
    assert_eq!(frame.layers.len(), 3);
    assert_eq!(frame.layers[1].owner, Some(bubble.any()));
    assert_eq!(frame.layers[1].origin, PointF::new(120.0, 40.0));
    assert_eq!(frame.layers[1].size, SizeF::new(200.0, 80.0));
    assert_eq!(frame.layers[2].owner, Some(scroll.any()));
    assert_eq!(
        frame.layers[2].clip,
        Some(RectF::new(120.0, 40.0, 200.0, 80.0))
    );
    assert!(tree.is_within(scroll, bubble));

    // Wheel over the bubble scrolls its `ScrollView` without hitting `bg`.
    tree.pointer(PointerEvent::Wheel {
        position: PointF::new(150.0, 60.0),
        delta: PointF::new(0.0, 30.0),
        modifiers: Modifiers::NONE,
    });
    assert_eq!(
        tree.hit_test(PointF::new(150.0, 50.0)).map(|(id, _)| id),
        Some(rows[1].1.any())
    );
    // Moving the bubble updates both layer origins cleanly.
    tree.set_style(bubble, bubble_style(200.0, 70.0, taffy::Display::Flex));
    let moved = tree.paint().unwrap();
    assert_eq!(moved.layers[1].origin, PointF::new(200.0, 70.0));
    assert_eq!(moved.layers[2].origin, PointF::new(200.0, 40.0));

    // Hiding the bubble removes its layers and stops hit-testing it.
    tree.set_style(bubble, bubble_style(200.0, 70.0, taffy::Display::None));
    let hidden = tree.paint().unwrap();
    assert_eq!(hidden.layers.len(), 1);
    assert_eq!(
        tree.hit_test(PointF::new(210.0, 80.0)).map(|(id, _)| id),
        Some(bg.any())
    );
    assert_fresh(&mut tree);
}

// --- Animation --------------------------------------------------------------

const MOVE: Motion = Motion::moves(200.0);
const FADE: Motion = Motion::fades(200.0);

/// A view with a value that moves and one that fades, and how many frames it
/// heard of.
#[derive(Default)]
struct Mover {
    at: Option<Animated>,
    shown: Option<Animated>,
    frames: u32,
    paints: u32,
}

impl View<TestApp> for Mover {
    fn measure(
        &mut self,
        _: &mut MeasureCtx<'_, TestApp>,
        _: Size<Option<f32>>,
        _: Size<AvailableSpace>,
    ) -> SizeF {
        SizeF::new(20.0, 20.0)
    }

    fn paint(&mut self, _: &mut PaintCtx<'_, TestApp>, _: &mut DisplayItemList) {
        self.paints += 1;
    }

    fn on_animation_frame(&mut self, ctx: &mut EventCtx<'_, TestApp>, step: AnimationStep) {
        self.frames += 1;
        for value in [&mut self.at, &mut self.shown].into_iter().flatten() {
            if ctx.advance(value, step) {
                ctx.request_paint();
            }
        }
    }
}

/// A tree that animates everything, with `count` movers in it.
fn movers(count: usize) -> (ViewTree<TestApp>, Vec<ViewId<Mover>>) {
    let mut tree = tree();
    tree.set_animation_mode(AnimationMode::Full);
    tree.set_style(tree.root(), row());
    let ids = (0..count)
        .map(|_| {
            let id = tree.insert(Mover::default());
            tree.append_child(tree.root(), id);
            id
        })
        .collect();
    tree.paint();
    (tree, ids)
}

/// Sends the view's value that moves from 0 to 100.
fn start_moving(tree: &mut ViewTree<TestApp>, id: ViewId<Mover>) {
    tree.update(id, |mover, ctx| {
        let at = mover.at.insert(Animated::new(0.0));
        ctx.animate(at, 100.0, MOVE);
        ctx.request_paint();
    });
}

fn at(tree: &ViewTree<TestApp>, id: ViewId<Mover>) -> f32 {
    tree.get(id).unwrap().at.unwrap().value()
}

/// Where `start_moving`'s value is after `steps`, ms each.
fn moved_by(steps: &[f64]) -> f32 {
    let mut value = Animated::new(0.0);
    value.set_target(100.0, MOVE);
    for &ms in steps {
        value.advance(AnimationStep::new(ms, AnimationMode::Full));
    }
    value.value()
}

#[test]
fn a_value_goes_on_by_the_time_between_frames_until_it_is_there() {
    let (mut tree, ids) = movers(2);
    assert!(!tree.wants_animation_frame());
    start_moving(&mut tree, ids[0]);
    assert!(tree.wants_animation_frame());
    assert_eq!(at(&tree, ids[0]), 0.0);
    // The first by the display's interval: when it started isn't known.
    tree.animation_frame(5000.0, 10.0);
    assert_eq!(at(&tree, ids[0]), moved_by(&[10.0]));
    tree.animation_frame(5030.0, 10.0);
    assert_eq!(at(&tree, ids[0]), moved_by(&[10.0, 30.0]));
    // Each paints the view that changed again, and no other.
    let paints = |tree: &ViewTree<TestApp>, id| tree.get::<Mover>(id).unwrap().paints;
    let before = (paints(&tree, ids[0]), paints(&tree, ids[1]));
    assert!(tree.paint().is_some());
    assert_eq!(
        (paints(&tree, ids[0]), paints(&tree, ids[1])),
        (before.0 + 1, before.1)
    );
    tree.animation_frame(6000.0, 10.0);
    assert_eq!(at(&tree, ids[0]), 100.0);
    assert!(!tree.wants_animation_frame());
    assert!(tree.paint().is_some());
    // None is heard of after that, nor by a view that asked for none.
    tree.animation_frame(6010.0, 10.0);
    assert_eq!(tree.get(ids[0]).unwrap().frames, 3);
    assert_eq!(tree.get(ids[1]).unwrap().frames, 0);
    assert!(tree.paint().is_none());
}

#[test]
fn one_that_starts_long_after_the_last_ended_starts_at_its_start() {
    let (mut tree, ids) = movers(2);
    start_moving(&mut tree, ids[0]);
    tree.animation_frame(0.0, 10.0);
    tree.animation_frame(1000.0, 10.0);
    assert!(!tree.wants_animation_frame());
    start_moving(&mut tree, ids[1]);
    tree.animation_frame(9000.0, 10.0);
    assert_eq!(at(&tree, ids[1]), moved_by(&[10.0]));
    // Nor is one whose view is removed on the way the last to have ended.
    tree.remove(ids[1]);
    assert!(!tree.wants_animation_frame());
    start_moving(&mut tree, ids[0]);
    tree.animation_frame(20_000.0, 10.0);
    assert_eq!(at(&tree, ids[0]), moved_by(&[10.0]));
}

#[test]
fn values_on_their_way_together_each_go_on_once_a_frame() {
    let (mut tree, ids) = movers(2);
    start_moving(&mut tree, ids[0]);
    tree.update(ids[0], |mover, ctx| {
        ctx.animate(mover.shown.insert(Animated::new(1.0)), 0.0, FADE);
    });
    tree.animation_frame(0.0, 10.0);
    start_moving(&mut tree, ids[1]);
    tree.animation_frame(20.0, 10.0);
    assert_eq!(tree.get(ids[0]).unwrap().frames, 2);
    assert_eq!(at(&tree, ids[0]), moved_by(&[10.0, 20.0]));
    assert_eq!(at(&tree, ids[1]), moved_by(&[20.0]));
    // One removed on its way, the other goes on.
    tree.remove(ids[0]);
    assert!(tree.wants_animation_frame());
    tree.animation_frame(30.0, 10.0);
    assert_eq!(at(&tree, ids[1]), moved_by(&[20.0, 10.0]));
}

#[test]
fn what_the_mode_doesn_t_animate_is_there_at_once() {
    for (mode, moves, fades) in [
        (AnimationMode::Off, false, false),
        (AnimationMode::Reduced, false, true),
        (AnimationMode::Full, true, true),
    ] {
        let (mut tree, ids) = movers(1);
        tree.set_animation_mode(mode);
        assert_eq!(tree.animation_mode(), mode);
        start_moving(&mut tree, ids[0]);
        assert_eq!(at(&tree, ids[0]) == 100.0, !moves, "{mode:?}");
        assert_eq!(tree.wants_animation_frame(), moves, "{mode:?}");
        tree.animation_frame(0.0, 1000.0);
        tree.update(ids[0], |mover, ctx| {
            let shown = mover.shown.insert(Animated::new(1.0));
            ctx.animate(shown, 0.0, FADE);
            assert_eq!(shown.value() == 0.0, !fades, "{mode:?}");
        });
        assert_eq!(tree.wants_animation_frame(), fades, "{mode:?}");
    }
    // As a tree is made, nothing is animated.
    assert_eq!(tree().animation_mode(), AnimationMode::Off);
}

#[test]
fn a_new_size_or_the_app_ends_what_is_on_its_way() {
    let ends: [fn(&mut ViewTree<TestApp>); 2] = [
        |tree| tree.set_size(SizeF::new(300.0, 100.0)),
        |tree| tree.finish_animations(),
    ];
    for end in ends {
        let (mut tree, ids) = movers(1);
        start_moving(&mut tree, ids[0]);
        tree.animation_frame(0.0, 10.0);
        // The same size is no new one.
        tree.set_size(SizeF::new(200.0, 100.0));
        assert!(tree.wants_animation_frame());
        end(&mut tree);
        assert_eq!(at(&tree, ids[0]), 100.0);
        assert!(!tree.wants_animation_frame());
        assert!(tree.paint().is_some());
    }
}

// --- Layers that come in and go out ------------------------------------------

const GROW: Motion = Motion::scales(320.0).with_bounce(0.2);

/// From 60 to the left, and back there.
const SLIDES: LayerTransition = {
    let away = LayerAway {
        x: Some((-60.0, MOVE)),
        scale: None,
        opacity: None,
    };
    LayerTransition {
        enter: away,
        exit: away,
        scale_origin: PointF::new(0.0, 0.0),
    }
};

/// Out of the middle of its top edge as it shows, and only fades out.
const GROWS: LayerTransition = LayerTransition {
    enter: LayerAway {
        x: None,
        scale: Some((0.0, GROW)),
        opacity: Some((0.0, FADE)),
    },
    exit: LayerAway {
        x: None,
        scale: None,
        opacity: Some((0.0, FADE)),
    },
    scale_origin: PointF::new(30.0, 0.0),
};

/// A view that paints to a layer, which comes in and goes out as it says.
struct Popover {
    how: LayerTransition,
    layered: bool,
    paints: u32,
    heard: Vec<PointF>,
}

impl View<TestApp> for Popover {
    fn paint(&mut self, ctx: &mut PaintCtx<'_, TestApp>, list: &mut DisplayItemList) {
        self.paints += 1;
        list.push_op(PaintOp::DrawRect {
            rect: RectF::from_size(ctx.size()),
            flags: PaintFlags::fill(Color::rgb(0, 0, 255)),
        });
    }

    fn paints_to_layer(&self) -> bool {
        self.layered
    }

    fn layer_transition(&self, _: SizeF) -> Option<LayerTransition> {
        Some(self.how)
    }

    fn on_pointer(&mut self, _: &mut EventCtx<'_, TestApp>, event: &PointerEvent) -> Handled {
        self.heard.push(event.position());
        Handled::Yes
    }
}

fn popover(tree: &mut ViewTree<TestApp>, how: LayerTransition) -> ViewId<Popover> {
    let id = tree.insert(Popover {
        how,
        layered: true,
        paints: 0,
        heard: Vec::new(),
    });
    tree.set_style(id, sized_row(60.0, 50.0));
    id
}

/// A tree that animates everything and has drawn a frame, and in it now a
/// popover at (40, 0), 60 x 50, that hasn't been drawn.
fn with_a_popover(how: LayerTransition) -> (ViewTree<TestApp>, ViewId<Popover>) {
    let mut tree = tree();
    tree.set_animation_mode(AnimationMode::Full);
    tree.set_style(tree.root(), row());
    let left = tree.insert(Swatch::new("left", 40.0, 20.0));
    tree.append_child(tree.root(), left);
    tree.paint();
    let id = popover(&mut tree, how);
    tree.append_child(tree.root(), id);
    (tree, id)
}

/// The only layer but the tree's own, as the next frame has it.
fn next_layer(tree: &mut ViewTree<TestApp>) -> crate::FrameLayer {
    let mut frame = tree.paint().expect("a frame");
    assert_eq!(frame.layers.len(), 2);
    frame.layers.pop().unwrap()
}

/// Where a value sent from `from` to `to` by `motion` is after `steps`, ms
/// each.
fn on_the_way(from: f32, to: f32, motion: Motion, steps: &[f64]) -> f32 {
    let mut value = Animated::new(from);
    value.set_target(to, motion);
    for &ms in steps {
        value.advance(AnimationStep::new(ms, AnimationMode::Full));
    }
    value.value()
}

/// Frames until nothing is on its way.
fn until_still(tree: &mut ViewTree<TestApp>) {
    let mut ms = 100_000.0;
    while tree.wants_animation_frame() {
        assert!(ms < 101_000.0, "it comes to rest");
        tree.animation_frame(ms, 10.0);
        ms += 10.0;
    }
}

#[test]
fn a_layer_comes_in_from_where_its_view_says_and_is_painted_once() {
    let (mut tree, id) = with_a_popover(GROWS);
    let first = next_layer(&mut tree);
    let effect = LayerEffect {
        view: id.any(),
        x: 0.0,
        scale: 0.0,
        // Its place, and the point in it.
        scale_origin: PointF::new(70.0, 0.0),
        opacity: 0.0,
    };
    assert_eq!(first.effect, Some(effect));
    assert_eq!(
        (first.origin, first.leaving),
        (PointF::new(40.0, 0.0), false)
    );
    assert_eq!(first.invalidation, None);
    assert!(tree.wants_animation_frame() && tree.is_moving());

    tree.animation_frame(500.0, 10.0);
    tree.animation_frame(530.0, 10.0);
    let next = next_layer(&mut tree);
    assert_eq!(
        next.effect,
        Some(LayerEffect {
            scale: on_the_way(0.0, 1.0, GROW, &[10.0, 30.0]),
            opacity: on_the_way(0.0, 1.0, FADE, &[10.0, 30.0]),
            ..effect
        })
    );
    // Only drawn otherwise: nothing in it is painted again.
    assert_eq!(next.origin, first.origin);
    assert_eq!(next.invalidation.as_deref(), Some(&[][..]));
    assert_eq!(next.display_list, first.display_list);

    until_still(&mut tree);
    let last = next_layer(&mut tree);
    assert_eq!((last.effect, last.leaving), (None, false));
    assert_eq!(last.invalidation.as_deref(), Some(&[][..]));
    assert!(!tree.wants_animation_frame() && !tree.is_moving());
    assert!(tree.paint().is_none());
    assert_eq!(tree.get(id).unwrap().paints, 1);
    assert_fresh(&mut tree);
}

#[test]
fn a_view_laid_out_elsewhere_on_its_way_in_grows_out_of_there() {
    let (mut tree, id) = with_a_popover(GROWS);
    tree.paint();
    tree.animation_frame(0.0, 40.0);
    let before = next_layer(&mut tree).effect.unwrap();
    // It takes the place of what was left of it.
    let [left, _] = tree.children(tree.root())[..] else {
        panic!("two views")
    };
    tree.remove(left);
    let moved = next_layer(&mut tree);
    assert_eq!((moved.owner, moved.origin.x), (Some(id.any()), 0.0));
    assert_eq!(
        moved.effect,
        Some(LayerEffect {
            scale_origin: PointF::new(30.0, 0.0),
            ..before
        })
    );
}

#[test]
fn what_a_view_drew_last_goes_out_once_it_is_gone_and_what_scrolls_in_it_too() {
    let (mut tree, id) = with_a_popover(GROWS);
    let list = tree.insert(ScrollView::default());
    tree.set_style(list, sized_row(30.0, 20.0));
    tree.append_child(id, list);
    let row = tree.insert(Swatch::new("row", 30.0, 80.0).passive());
    tree.append_child(list, row);
    let coming = tree.paint().unwrap();
    // Both by the one effect.
    assert_eq!(coming.layers.len(), 3);
    assert!(coming.layers[1].effect.is_some());
    assert_eq!(coming.layers[1].effect, coming.layers[2].effect);
    until_still(&mut tree);
    let shown = tree.paint().unwrap();

    // Another comes in as it goes: over it.
    tree.remove(id);
    let other = popover(&mut tree, SLIDES);
    tree.append_child(tree.root(), other);
    let frame = tree.paint().unwrap();
    assert_eq!(
        frame.layers.iter().map(|l| l.owner).collect::<Vec<_>>(),
        [None, Some(id.any()), Some(list.any()), Some(other.any())]
    );
    assert_eq!(
        frame.layers.iter().map(|l| l.leaving).collect::<Vec<_>>(),
        [false, true, true, false]
    );
    tree.animation_frame(0.0, 40.0);
    let frame = tree.paint().unwrap();
    let opacity = on_the_way(1.0, 0.0, FADE, &[40.0]);
    for (leaving, shown) in frame.layers[1..3].iter().zip(&shown.layers[1..3]) {
        let effect = leaving.effect.unwrap();
        // As large as it was: it only fades.
        assert_eq!(
            (effect.view, effect.scale, effect.opacity),
            (id.any(), 1.0, opacity)
        );
        assert_eq!((leaving.origin, leaving.size), (shown.origin, shown.size));
        assert_eq!(leaving.clip, shown.clip);
        assert_eq!(leaving.display_list, shown.display_list);
        assert_eq!(leaving.invalidation.as_deref(), Some(&[][..]));
    }
    until_still(&mut tree);
    let frame = tree.paint().unwrap();
    assert_eq!(
        frame.layers.iter().map(|l| l.owner).collect::<Vec<_>>(),
        [None, Some(other.any())]
    );
}

#[test]
fn what_goes_out_isn_t_hit_and_what_comes_in_is_where_it_is_drawn() {
    let (mut tree, id) = with_a_popover(SLIDES);
    let behind = tree.insert(Swatch::new("behind", 100.0, 100.0));
    tree.set_style(
        behind,
        Style {
            position: taffy::Position::Absolute,
            inset: taffy::Rect {
                left: length(0.0),
                top: length(50.0),
                right: auto(),
                bottom: auto(),
            },
            ..Style::default()
        },
    );
    tree.append_child(tree.root(), behind);
    tree.paint();
    let hit = |tree: &ViewTree<TestApp>, x: f32| tree.hit_test(PointF::new(x, 30.0));
    // Out at the left, but for nothing: (-20, 0) to (40, 50).
    assert_eq!(hit(&tree, 45.0), None);
    assert_eq!(hit(&tree, 39.0), Some((id.any(), PointF::new(59.0, 30.0))));
    tree.animation_frame(0.0, 50.0);
    let x = on_the_way(-60.0, 0.0, MOVE, &[50.0]);
    assert!((-40.0..-10.0).contains(&x), "{x}");
    let (view, at) = hit(&tree, 45.0).unwrap();
    assert_eq!(view, id.any());
    assert!((at.x - (5.0 - x)).abs() < 1e-3, "{at:?}");
    assert_eq!(hit(&tree, 99.0), None);
    // The view hears of the point where it is on it, too.
    tree.pointer(down(45.0, 30.0));
    let heard = tree.get(id).unwrap().heard.clone();
    assert!((heard[0].x - (5.0 - x)).abs() < 1e-3, "{heard:?}");
    tree.pointer(up(45.0, 30.0));

    tree.set_style(
        id,
        Style {
            display: taffy::Display::None,
            ..sized_row(60.0, 50.0)
        },
    );
    assert!(next_layer(&mut tree).leaving);
    assert_eq!(hit(&tree, 45.0), None);
}

/// About the point it is scaled about, and not at all with no size.
#[test]
fn a_layer_that_grows_is_hit_as_large_as_it_is_drawn() {
    let (mut tree, id) = with_a_popover(GROWS);
    tree.paint();
    // At the very point it grows out of.
    assert_eq!(tree.hit_test(PointF::new(70.0, 0.0)), None);
    tree.animation_frame(0.0, 80.0);
    let scale = on_the_way(0.0, 1.0, GROW, &[80.0]);
    assert!((0.3..0.7).contains(&scale), "{scale}");
    let (view, at) = tree.hit_test(PointF::new(76.0, 12.0)).unwrap();
    assert_eq!(view, id.any());
    assert!((at.x - (30.0 + 6.0 / scale)).abs() < 1e-3, "{at:?}");
    assert!((at.y - 12.0 / scale).abs() < 1e-3, "{at:?}");
    // In it when it is as large as it gets.
    assert_eq!(tree.hit_test(PointF::new(98.0, 12.0)), None);
    assert_eq!(tree.hit_test(PointF::new(70.0, 45.0)), None);
}

#[test]
fn a_view_shown_again_before_it_had_gone_turns_back_from_there() {
    let (mut tree, id) = with_a_popover(SLIDES);
    let hidden = Style {
        display: taffy::Display::None,
        ..sized_row(60.0, 50.0)
    };
    tree.paint();
    until_still(&mut tree);
    tree.paint();
    tree.set_style(id, hidden);
    tree.paint();
    tree.animation_frame(0.0, 60.0);
    let mut value = Animated::new(0.0);
    value.set_target(-60.0, MOVE);
    value.advance(AnimationStep::new(60.0, AnimationMode::Full));
    assert_eq!(next_layer(&mut tree).effect.unwrap().x, value.value());

    tree.set_style(id, sized_row(60.0, 50.0));
    let back = next_layer(&mut tree);
    assert_eq!(back.effect.unwrap().x, value.value());
    // Painted again since: all of it is new.
    assert_eq!((back.leaving, back.invalidation), (false, None));
    tree.animation_frame(20.0, 60.0);
    // As fast as it went, it goes on a little before it turns.
    value.set_target(0.0, MOVE);
    value.advance(AnimationStep::new(20.0, AnimationMode::Full));
    assert_eq!(next_layer(&mut tree).effect.unwrap().x, value.value());
    until_still(&mut tree);
    assert_eq!(next_layer(&mut tree).effect, None);
}

/// Closed as it still grows, it goes on growing as it fades; faded, it is
/// gone, whatever else of it would go on.
#[test]
fn a_layer_goes_out_from_how_far_it_had_come() {
    let (mut tree, id) = with_a_popover(GROWS);
    tree.paint();
    tree.animation_frame(0.0, 40.0);
    tree.remove(id);
    let leaving = next_layer(&mut tree).effect.unwrap();
    let scale = on_the_way(0.0, 1.0, GROW, &[40.0]);
    assert_eq!(leaving.scale, scale);
    assert_eq!(leaving.opacity, on_the_way(0.0, 1.0, FADE, &[40.0]));
    tree.animation_frame(20.0, 40.0);
    assert!(next_layer(&mut tree).effect.unwrap().scale > scale);
    let mut ms = 20.0;
    let left = loop {
        ms += 10.0;
        tree.animation_frame(ms, 10.0);
        match tree.paint() {
            Some(frame) if frame.layers.len() == 1 => break ms,
            Some(_) => {}
            None => panic!("on its way, or gone"),
        }
    };
    // The scale alone would take about 500.
    assert!((100.0..350.0).contains(&left), "{left}");
    assert!(!tree.wants_animation_frame());
}

#[test]
fn a_layer_s_way_is_only_what_the_mode_has() {
    for (mode, scale, opacity) in [
        (AnimationMode::Off, 1.0, 1.0),
        (AnimationMode::Reduced, 1.0, 0.0),
        (AnimationMode::Full, 0.0, 0.0),
    ] {
        let (mut tree, id) = with_a_popover(GROWS);
        tree.set_animation_mode(mode);
        let effect = next_layer(&mut tree).effect;
        let drawn = effect.map_or((1.0, 1.0), |effect| (effect.scale, effect.opacity));
        assert_eq!(drawn, (scale, opacity), "{mode:?}");
        until_still(&mut tree);
        tree.remove(id);
        // Without, it is gone at once.
        let layers = tree.paint().unwrap().layers.len();
        assert_eq!(layers, if mode == AnimationMode::Off { 1 } else { 2 });
    }
    // One that only moves is there, and gone, at once.
    let (mut tree, id) = with_a_popover(SLIDES);
    tree.set_animation_mode(AnimationMode::Reduced);
    assert_eq!(next_layer(&mut tree).effect, None);
    tree.remove(id);
    assert_eq!(tree.paint().unwrap().layers.len(), 1);
    assert!(!tree.wants_animation_frame());
}

#[test]
fn with_a_new_size_layers_are_there_or_gone_at_once() {
    let resize = |tree: &mut ViewTree<TestApp>| tree.set_size(SizeF::new(300.0, 100.0));
    // On its way in.
    let (mut tree, id) = with_a_popover(GROWS);
    tree.paint();
    tree.animation_frame(0.0, 40.0);
    resize(&mut tree);
    assert_eq!(next_layer(&mut tree).effect, None);
    // On its way out.
    tree.remove(id);
    assert_eq!(tree.paint().unwrap().layers.len(), 2);
    tree.finish_animations();
    assert_eq!(tree.paint().unwrap().layers.len(), 1);
    // In, and out, in the very frame.
    let id = popover(&mut tree, GROWS);
    tree.append_child(tree.root(), id);
    tree.set_size(SizeF::new(200.0, 100.0));
    assert_eq!(next_layer(&mut tree).effect, None);
    tree.remove(id);
    resize(&mut tree);
    assert_eq!(tree.paint().unwrap().layers.len(), 1);
    assert!(!tree.wants_animation_frame());
}

#[test]
fn a_layer_whose_way_is_skipped_is_there_or_gone_at_once() {
    let (mut tree, id) = with_a_popover(GROWS);
    tree.skip_transition(id);
    assert_eq!(next_layer(&mut tree).effect, None);
    assert!(!tree.wants_animation_frame());
    // Only this once.
    tree.remove(id);
    assert_eq!(tree.paint().unwrap().layers.len(), 2);
    // On its way out, gone.
    tree.animation_frame(0.0, 40.0);
    tree.skip_transition(id);
    assert_eq!(tree.paint().unwrap().layers.len(), 1);
    // On its way in, there; and gone once it isn't shown.
    let id = popover(&mut tree, GROWS);
    tree.append_child(tree.root(), id);
    assert!(next_layer(&mut tree).effect.is_some());
    tree.skip_transition(id);
    assert_eq!(next_layer(&mut tree).effect, None);
    tree.remove(id);
    tree.skip_transition(id);
    assert_eq!(tree.paint().unwrap().layers.len(), 1);
    assert!(!tree.wants_animation_frame());
    // The others are on theirs.
    let [one, other] = [(); 2].map(|()| {
        let id = popover(&mut tree, GROWS);
        tree.append_child(tree.root(), id);
        id
    });
    tree.skip_transition(one);
    let layers = tree.paint().unwrap().layers;
    let moving: Vec<_> = layers.iter().filter_map(|layer| layer.effect).collect();
    assert_eq!(moving.len(), 1);
    assert_eq!(moving[0].view, other.any());
}

/// A view drawn in the layer around it that gets one of its own, or the
/// other way, is shown already.
#[test]
fn a_view_that_only_changes_layers_doesn_t_come_in_or_go_out() {
    let (mut tree, id) = with_a_popover(SLIDES);
    let layered = |tree: &mut ViewTree<TestApp>, on: bool| {
        tree.update(id, |view, ctx| {
            view.layered = on;
            ctx.request_paint();
        });
        tree.paint().unwrap().layers
    };
    assert_eq!(layered(&mut tree, false).len(), 1);
    let own = layered(&mut tree, true);
    assert_eq!((own.len(), own[1].effect), (2, None));
    assert_eq!(layered(&mut tree, false).len(), 1);
    assert!(!tree.wants_animation_frame());
    // Even on its way in.
    tree.remove(id);
    tree.paint();
    let id = popover(&mut tree, SLIDES);
    tree.append_child(tree.root(), id);
    assert!(next_layer(&mut tree).effect.is_some());
    tree.update(id, |view, ctx| {
        view.layered = false;
        ctx.request_paint();
    });
    assert_eq!(tree.paint().unwrap().layers.len(), 1);
    assert!(!tree.wants_animation_frame());
}

// --- Views that move ----------------------------------------------------------

/// A column of tiles, 50 × 10 each, by their keys, that go to a new place.
fn moving_tiles(keys: &[u64]) -> El {
    let tiles = keys.iter().map(|&key| tile(50.0).key(key));
    El::container()
        .style(Style {
            flex_direction: FlexDirection::Column,
            ..row()
        })
        .children(tiles.map(|tile| tile.animate_moves(MOVE)))
}

/// A tree that animates everything, with such a column for its root, painted.
fn with_tiles(keys: &[u64]) -> (ViewTree<TestApp>, Vec<AnyViewId>) {
    let mut tree = tree();
    tree.set_animation_mode(AnimationMode::Full);
    tree.describe(moving_tiles(keys));
    tree.paint();
    assert!(!tree.wants_animation_frame());
    let tiles = ids(&tree);
    (tree, tiles)
}

/// The tops a layer draws its tiles at, in paint order.
fn tops(layer: &crate::FrameLayer) -> Vec<f32> {
    let ops = layer.display_list.ops();
    let mut at = 0.0;
    ops.iter()
        .filter_map(|op| match op {
            PaintOp::Translate { dy, .. } => {
                at = *dy;
                None
            }
            PaintOp::DrawRect { .. } => Some(at),
            _ => None,
        })
        .collect()
}

/// The next frame's.
fn next_tops(tree: &mut ViewTree<TestApp>) -> Vec<f32> {
    tops(tree.paint().expect("a frame").layers.last().unwrap())
}

fn get_tile(tree: &ViewTree<TestApp>, id: AnyViewId) -> &Tile {
    tree.get(ViewId::<Tile>::new(id)).unwrap()
}

#[test]
fn a_view_laid_out_elsewhere_goes_there_from_where_it_was() {
    let (mut tree, tiles) = with_tiles(&[1, 2, 3, 4]);
    tree.describe(moving_tiles(&[1, 3, 4]));
    // Laid out where it goes, and drawn where it was.
    assert_eq!(next_tops(&mut tree), [0.0, 20.0, 30.0]);
    let there = Some(RectF::new(0.0, 10.0, 50.0, 10.0));
    assert_eq!(
        (tree.bounds(tiles[2]), tree.absolute_bounds(tiles[2])),
        (there, there)
    );
    assert!(tree.wants_animation_frame() && tree.is_moving());
    tree.animation_frame(0.0, 40.0);
    let by_40 = on_the_way(20.0, 10.0, MOVE, &[40.0]);
    let frame = tree.paint().unwrap();
    assert_eq!(tops(&frame.layers[0])[..2], [0.0, by_40]);
    // Where it was and where it is, and the one after it.
    let damage = frame.layers[0].invalidation.as_deref().unwrap();
    assert_eq!(damage[0], RectF::new(0.0, 20.0, 50.0, 10.0));
    assert_eq!(damage[1], RectF::new(0.0, by_40, 50.0, 10.0));
    assert_eq!(damage.len(), 4);
    until_still(&mut tree);
    assert_eq!(next_tops(&mut tree), [0.0, 10.0, 20.0]);
    assert!(!tree.wants_animation_frame() && !tree.is_moving());
    // Only moved, all the while.
    assert_eq!(get_tile(&tree, tiles[2]).paints, 1);
    assert_fresh(&mut tree);
}

#[test]
fn a_view_on_its_way_that_is_sent_elsewhere_goes_on_from_there() {
    let (mut tree, _) = with_tiles(&[1, 2, 3]);
    tree.describe(moving_tiles(&[2, 3]));
    tree.paint();
    tree.animation_frame(0.0, 40.0);
    // Laid out again where it goes already, it goes on.
    tree.describe(moving_tiles(&[2, 3]).child(tile(5.0)));
    tree.paint();
    tree.describe(moving_tiles(&[3]));
    let mut value = Animated::new(20.0);
    value.set_target(10.0, MOVE);
    value.advance(AnimationStep::new(40.0, AnimationMode::Full));
    assert_eq!(next_tops(&mut tree), [value.value()]);
    // As fast as it went.
    value.set_target(0.0, MOVE);
    tree.animation_frame(30.0, 40.0);
    value.advance(AnimationStep::new(30.0, AnimationMode::Full));
    assert_eq!(next_tops(&mut tree), [value.value()]);
    until_still(&mut tree);
    assert_eq!(next_tops(&mut tree), [0.0]);
}

#[test]
fn views_that_change_places_both_go_there() {
    let (mut tree, tiles) = with_tiles(&[1, 2]);
    tree.describe(moving_tiles(&[2, 1]));
    assert_eq!(ids(&tree), [tiles[1], tiles[0]]);
    assert_eq!(next_tops(&mut tree), [10.0, 0.0]);
    until_still(&mut tree);
    assert_eq!(next_tops(&mut tree), [0.0, 10.0]);
}

#[test]
fn what_is_hit_is_where_a_view_on_its_way_is_drawn() {
    let (mut tree, tiles) = with_tiles(&[1, 2, 3]);
    tree.describe(moving_tiles(&[1, 3]));
    tree.paint();
    let hit = |tree: &ViewTree<TestApp>, y| tree.hit_test(PointF::new(5.0, y));
    assert_eq!(hit(&tree, 15.0), None, "where the closed one was");
    assert_eq!(
        hit(&tree, 23.0),
        Some((tiles[2], PointF::new(5.0, 3.0))),
        "where it still is"
    );
    tree.pointer(down(5.0, 23.0));
    let pressed = |tree: &ViewTree<TestApp>| get_tile(tree, tiles[2]).pressed;
    assert_eq!(pressed(&tree), Some(PointF::new(5.0, 3.0)));
    until_still(&mut tree);
    assert_eq!(hit(&tree, 23.0), None);
    // Captured, it hears of a point off it from where it is now.
    tree.pointer(up(5.0, 23.0));
    assert_eq!(pressed(&tree), Some(PointF::new(5.0, 13.0)));
}

#[test]
fn a_view_that_wasn_t_shown_is_there_at_once() {
    let (mut tree, tiles) = with_tiles(&[1, 2]);
    // A new one, over the others, which make room.
    tree.describe(moving_tiles(&[3, 1, 2]));
    assert_eq!(next_tops(&mut tree), [0.0, 0.0, 10.0]);
    until_still(&mut tree);
    // Hidden on its way, then shown elsewhere; so is what is in what hides.
    let hide = |tree: &mut ViewTree<TestApp>, id: AnyViewId, hidden: bool| {
        let display = if hidden {
            taffy::Display::None
        } else {
            taffy::Display::Flex
        };
        let style = tree.style(id).unwrap().clone();
        tree.set_style(id, Style { display, ..style });
    };
    tree.describe(moving_tiles(&[1, 2]));
    tree.paint();
    tree.animation_frame(0.0, 40.0);
    hide(&mut tree, tiles[1], true);
    assert_eq!(next_tops(&mut tree).len(), 1);
    hide(&mut tree, tiles[1], false);
    assert_eq!(next_tops(&mut tree)[1], 10.0);
    until_still(&mut tree);
    let root = tree.root();
    hide(&mut tree, root, true);
    tree.paint();
    assert!(!tree.wants_animation_frame());
    hide(&mut tree, root, false);
    assert_eq!(next_tops(&mut tree), [0.0, 10.0]);
    assert!(!tree.wants_animation_frame());
    // In another parent, where it was says nothing.
    let group = tree.insert(crate::Container);
    tree.set_style(
        group,
        Style {
            padding: taffy::Rect {
                top: length(7.0),
                ..taffy::Rect::zero()
            },
            ..row()
        },
    );
    tree.append_child(root, group);
    tree.append_child(group, tiles[1]);
    assert_eq!(next_tops(&mut tree), [0.0, 17.0]);
    assert!(!tree.wants_animation_frame());
}

#[test]
fn a_view_s_way_to_its_place_is_only_what_the_mode_has() {
    for (mode, top) in [
        (AnimationMode::Off, 0.0),
        (AnimationMode::Reduced, 0.0),
        (AnimationMode::Full, 10.0),
    ] {
        let (mut tree, _) = with_tiles(&[1, 2]);
        tree.set_animation_mode(mode);
        tree.describe(moving_tiles(&[2]));
        assert_eq!(next_tops(&mut tree), [top], "{mode:?}");
        assert_eq!(tree.wants_animation_frame(), top != 0.0);
    }
    // Nor does one that wasn't told to.
    let (mut tree, _) = with_tiles(&[1, 2]);
    let still = El::container().style(row()).child(tile(50.0).key(2));
    tree.describe(still);
    assert_eq!(next_tops(&mut tree), [0.0]);
    // Told to later, it does.
    tree.describe(moving_tiles(&[2]));
    tree.paint();
    tree.describe(moving_tiles(&[3, 2]));
    assert_eq!(next_tops(&mut tree), [0.0, 0.0]);
    assert!(tree.wants_animation_frame());
}

#[test]
fn with_a_new_size_views_are_where_they_belong_at_once() {
    let (mut tree, _) = with_tiles(&[1, 2, 3]);
    tree.describe(moving_tiles(&[2, 3]));
    tree.paint();
    tree.animation_frame(0.0, 40.0);
    tree.set_size(SizeF::new(300.0, 100.0));
    assert_eq!(next_tops(&mut tree), [0.0, 10.0]);
    // One that has another place in that very frame, too.
    tree.set_size(SizeF::new(200.0, 100.0));
    tree.describe(moving_tiles(&[3]));
    assert_eq!(next_tops(&mut tree), [0.0]);
    assert!(!tree.wants_animation_frame());
    // An edge dragged.
    tree.describe(moving_tiles(&[1, 3]));
    tree.paint();
    tree.finish_animations();
    assert_eq!(next_tops(&mut tree), [0.0, 10.0]);
}

#[test]
fn a_view_removed_on_its_way_is_waited_for_no_more() {
    let (mut tree, tiles) = with_tiles(&[1, 2, 3]);
    tree.describe(moving_tiles(&[2, 3]));
    tree.paint();
    tree.remove(tiles[2]);
    assert!(tree.wants_animation_frame(), "the other");
    tree.remove(tiles[1]);
    assert!(!tree.wants_animation_frame() && !tree.is_moving());
}

/// Scrolled to its end, a list that gets shorter scrolls back: what is after
/// what was removed stays where it is seen, and what is before it comes down.
#[test]
fn a_list_too_short_to_be_scrolled_that_far_moves_what_is_before() {
    let mut tree = tree();
    tree.set_animation_mode(AnimationMode::Full);
    // Three of the tiles fit.
    let list = |keys: &[u64]| {
        let tiles = keys.iter().map(|&key| tile(50.0).key(key));
        El::container().style(row()).child(
            El::new::<ScrollView>(())
                .name("list")
                .style(Style {
                    flex_direction: FlexDirection::Column,
                    ..sized_row(50.0, 30.0)
                })
                .children(tiles.map(|tile| tile.animate_moves(MOVE))),
        )
    };
    tree.describe(list(&[1, 2, 3, 4, 5, 6]));
    tree.paint();
    let id = tree.find::<ScrollView>("list").unwrap();
    let scroll = |tree: &mut ViewTree<TestApp>, y| {
        tree.update(id, |list, ctx| list.scroll_to(PointF::new(0.0, y), ctx));
    };
    scroll(&mut tree, 30.0);
    // Where each is seen.
    let seen = |tree: &mut ViewTree<TestApp>| -> Vec<f32> {
        let frame = tree.paint().unwrap();
        let list = frame.layers.last().unwrap();
        let tops = tops(list).into_iter();
        tops.map(|top| top + list.origin.y).collect()
    };
    assert_eq!(seen(&mut tree), [-30.0, -20.0, -10.0, 0.0, 10.0, 20.0]);
    tree.describe(list(&[1, 2, 3, 4, 6]));
    assert_eq!(seen(&mut tree), [-30.0, -20.0, -10.0, 0.0, 20.0]);
    assert_eq!(offset(&tree, id), 20.0);
    tree.animation_frame(0.0, 40.0);
    let down = on_the_way(-10.0, 0.0, MOVE, &[40.0]);
    let now = seen(&mut tree);
    assert!((now[2] - down).abs() < 0.001, "{now:?}, {down}");
    assert_eq!(now[4], 20.0);
    // Scrolled meanwhile, they all go with it.
    scroll(&mut tree, 15.0);
    let scrolled = seen(&mut tree);
    let by_5 = std::iter::zip(now, scrolled).all(|(a, b)| (b - a - 5.0).abs() < 0.001);
    assert!(by_5);
    until_still(&mut tree);
    assert_eq!(seen(&mut tree), [-15.0, -5.0, 5.0, 15.0, 25.0]);
}

#[test]
fn a_view_hears_it_was_added_to_what_was_there_before_it() {
    let mut tree = tree();
    let group = |keys: &[u64]| {
        let tiles = keys.iter().map(|&key| tile(10.0).key(key));
        El::container().key("group").style(row()).children(tiles)
    };
    let added = |tree: &ViewTree<TestApp>| -> Vec<u32> {
        let group = tree.children(ids(tree)[0]);
        group.iter().map(|&id| get_tile(tree, id).added).collect()
    };
    described(&mut tree, vec![group(&[1, 2])]);
    assert_eq!(added(&tree), [0, 0], "they came with it");
    described(&mut tree, vec![group(&[1, 3, 2])]);
    assert_eq!(added(&tree), [0, 1, 0]);
    described(&mut tree, vec![group(&[2, 1, 3])]);
    assert_eq!(added(&tree), [0, 0, 1], "only once");
}
