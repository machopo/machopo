//! The user's mouse input on a document (Blink's `core/input`:
//! `EventHandler`, `MouseEventManager`, `BoundaryEventDispatcher`): what
//! the pointer is over (the frame's hit test, laid out and pre-painted
//! first), the document's hover and active elements, the boundary events
//! as the pointer goes from one element to another, and the mouse events
//! at what it is over; a click at what the press and the release have in
//! common, unless it is on or in a disabled form control. Each event is
//! dispatched out of any operation, with a microtask checkpoint after it,
//! as HTML's "clean up after running script" does once the stack is
//! empty. No text selection yet.

use computed_style::{CursorKeyword, UserSelect};
use dom::names::event;
use dom::{
    DomString, Event, EventFlags, KeyboardEventInfo, MouseEventInfo, NameId, NodeRef, NodeRoot,
    PointerEventInfo, PointerEventLists, TargetRef, TargetRoot, WheelEventInfo,
};
use elise::{Gc, Persistent};
use gfx::PointF;

use crate::slider::Slider;
use crate::typed::ScriptHost;
use crate::{ApiCx, dispatch};

/// A mouse button, as DOM's `button` numbers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    /// The primary one (the left one): 0.
    Primary,
    /// The auxiliary one (the middle one, the wheel): 1.
    Auxiliary,
    /// The secondary one (the right one): 2.
    Secondary,
}

impl MouseButton {
    fn index(self) -> usize {
        match self {
            Self::Primary => 0,
            Self::Auxiliary => 1,
            Self::Secondary => 2,
        }
    }

    fn dom(self) -> i16 {
        match self {
            Self::Primary => 0,
            Self::Auxiliary => 1,
            Self::Secondary => 2,
        }
    }
}

/// What the mouse did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    /// The pointer moved.
    Move,
    /// `button` went down, the `click_count`th press in a row (the
    /// platform counts them).
    Down {
        button: MouseButton,
        click_count: i32,
    },
    /// `button` went up, its press's `click_count`.
    Up {
        button: MouseButton,
        click_count: i32,
    },
}

/// One input of the mouse: what it did, where the pointer is (CSS px of
/// the viewport), the buttons down after it (DOM's `buttons` bits) and the
/// modifier keys held (`dom::modifiers`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MouseInput {
    pub action: MouseAction,
    pub point: PointF,
    pub buttons: u16,
    pub modifiers: u16,
}

/// A wheel turned over the frame (Blink's `WebMouseWheelEvent`): where
/// (CSS px of the viewport), how far it scrolls the page (CSS px:
/// `deltaMode` is pixels, as Chrome's), the buttons and modifier keys held
/// (`dom::modifiers`), and whether its `wheel` event can cancel the
/// scrolling (the compositor waits for it: a blocking listener is there).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelInput {
    pub point: PointF,
    pub delta: PointF,
    pub buttons: u16,
    pub modifiers: u16,
    pub cancelable: bool,
}

/// A key going down or up: the DOM's `key` and `code`, the platform's
/// legacy key code (Windows'), what it types (none: empty), its
/// `location`, whether it repeats, the modifier keys held
/// (`dom::modifiers`), and an optional browser-minted single-use clipboard
/// capability token when the browser recognized a clipboard shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInput {
    pub down: bool,
    pub key: String,
    pub code: String,
    pub key_code: u32,
    pub text: String,
    pub location: u32,
    pub repeat: bool,
    pub modifiers: u16,
    pub clipboard_token: Option<protocol::input::ClipboardToken>,
    pub mac: bool,
}

impl KeyInput {
    /// Whether it types something, so that it gets a `keypress`: text with
    /// no control character (Enter's carriage return aside), and not a
    /// shortcut (Ctrl without Alt, which on Windows is AltGr; Cmd).
    fn types_text(&self) -> bool {
        let printable = self.text == "\r" || !self.text.chars().any(char::is_control);
        let ctrl = self.modifiers & dom::modifiers::CTRL != 0;
        let alt = self.modifiers & dom::modifiers::ALT != 0;
        let meta = self.modifiers & dom::modifiers::META != 0;
        !self.text.is_empty() && printable && !(ctrl && !alt) && !meta
    }
}

/// What a key left for the host to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyResult {
    Done,
    /// Tab went past the page's last (or, `reverse`, first) element that
    /// can take the focus: the browser takes it (`TakeFocus`).
    TakeFocus {
        reverse: bool,
    },
    /// Tab reached a visible remote `<iframe>` element (`owner`): the host
    /// resolves its `RemoteFrameToken` and asks the browser to continue
    /// traversal inside that child OOPIF.
    AdvanceIntoRemote {
        owner: dom::NodeId,
        reverse: bool,
    },
    /// A scrolling key was not canceled or consumed by any control or
    /// scrollable container/viewport in this local root: may bubble to a
    /// cross-process parent local root.
    UnconsumedScroll {
        key: crate::KeyScrollKey,
        shift: bool,
    },
    /// A trusted `Paste` shortcut was not canceled by `keydown`: ask the
    /// browser to read the clipboard and reply with `DeliverClipboardPaste`.
    RequestClipboardPaste(protocol::input::ClipboardToken),
    /// A trusted `Copy` or `Cut` shortcut produced plain text to write to the
    /// browser's clipboard using the browser-minted single-use `token`.
    WriteClipboard {
        token: protocol::input::ClipboardToken,
        text: String,
    },
}

/// Whether the secondary button opens the context menu as it goes down,
/// or (Windows) as it goes up, as Blink's `WebFrameWidgetImpl` has it.
const CONTEXT_MENU_ON_PRESS: bool = !cfg!(windows);

/// The page's input state between inputs (Blink's `EventHandler` of each
/// `LocalFrame`): the host's engine keeps one for its frame tree. Each
/// frame's mouse state is its own, by its document; an input over an
/// iframe goes on to its child frame's (Blink's
/// `PassMousePressEventToSubframe`). Nodes are held as roots (few, between
/// inputs).
#[derive(Default)]
pub struct EventHandler {
    /// Each frame's, by its active document; one whose document no frame
    /// shows any more is let go of at the next input.
    frames: Vec<(NodeRoot, FrameMouse)>,
    /// The element Space went down on, which its release clicks (Blink's
    /// `HTMLInputElement` keeps it `:active` meanwhile).
    space: Option<NodeRoot>,
    /// The pointer's last input over the page, as a move: where it is (the
    /// top-level frame's viewport's), the buttons down and the modifier
    /// keys held (a key changes those): what is under it is found again
    /// from there after a layout (`recompute_under_mouse`).
    last_mouse: Option<MouseInput>,
    /// Remembered horizontal target X (inner-editor local CSS px) for
    /// consecutive vertical navigation (`ArrowUp`/`ArrowDown`/`PageUp`/`PageDown`)
    /// inside a `<textarea>`.
    preferred_x: Option<(NodeRoot, f32)>,
}

/// Target element of a pointer hit-test and whether the hit landed on a
/// `::backdrop` pseudo-element box.
struct PointerHit {
    node: Option<NodeRoot>,
    hit_backdrop: bool,
}

/// A frame's pointer and mouse state between inputs (Blink's
/// `PointerEventManager` per-frame tracking and `MouseEventManager`).
#[derive(Default)]
struct FrameMouse {
    /// What the pointer was over and its ancestors for pointer boundary
    /// events, deepest first (Blink's `PointerEventManager::node_under_pointer_`).
    under_pointer: Vec<NodeRoot>,
    /// What the pointer was over and its ancestors, the deepest first, as
    /// when it got there (Blink's `element_under_mouse_`, which tracks
    /// removals): one taken out of the document since is found by the
    /// nearest of them still in it. An iframe whose child frame the pointer
    /// is in.
    under_mouse: Vec<NodeRoot>,
    /// Set when `pointerdown` (the first pressed button) is canceled, and
    /// cleared once the final release (`buttons == 0`) decides `mouseup`
    /// (Blink's `prevent_mouse_event_for_pointer_type_`).
    prevent_mouse_event: bool,
    /// `MouseInput::buttons` observed at the previous press or release, used
    /// to emit chorded `pointermove` instead of extra `pointerdown` /
    /// `pointerup` events.
    last_buttons: u16,
    /// Where each button went down, by `MouseButton::index`.
    pressed: [Option<NodeRoot>; 3],
    /// What a button last went down on, kept after the release: where a
    /// key scrolls from with no focused element (Blink's
    /// `mouse_press_node_`).
    press_node: Option<NodeRoot>,
    /// Where the pointer was last: what `movementX` counts from.
    last_point: Option<PointF>,
    /// A number field and its spin button the primary button is holding
    /// (`controls`: its moves and release go to the press).
    spin: Option<(NodeRoot, NodeRoot)>,
    /// A range whose thumb the primary button is holding.
    slider: Option<Slider>,
    /// Active primary-button text-selection drag inside a text control
    /// (`editing`: its moves extend the selection and auto-scroll).
    text_drag: Option<crate::editing::TextControlDrag>,
    /// Active primary-button text-selection drag on general page content
    /// (`page_selection`: its moves extend the document's `Selection` and
    /// auto-scroll).
    page_drag: Option<crate::page_selection::PageSelectionDrag>,
    /// The child frame's document a button went down in, which the moves
    /// and the releases go to until none is down (Blink's
    /// `capturing_mouse_events_frame_`).
    subframe: Option<NodeRoot>,
    /// `<dialog closedby="any">` candidate recorded on `pointerdown` for
    /// matching on `pointerup` (HTML §4.11.4.2; Blink's
    /// `dialog_pointerdown_target_`).
    dialog_light_dismiss: Option<NodeRoot>,
    /// Open `"auto"` popover ancestor recorded on `pointerdown` for matching
    /// on `pointerup` (`None` = no active press, `Some(None)` = outside all
    /// open `"auto"` popovers, `Some(Some(p))` = inside/invoking `p`; HTML
    /// §6.12.2 / Blink's `popover_pointerdown_target_`).
    popover_light_dismiss: Option<Option<NodeRoot>>,
}

impl EventHandler {
    /// `input` on the frame tree of `document`, the top-level frame's
    /// (Blink's `EventHandler::HandleMouseMoveEvent`,
    /// `HandleMousePressEvent`, `HandleMouseReleaseEvent`): from the
    /// top-level frame down, each frame whose iframe the pointer is over
    /// (or whose child frame a button went down in) has it over the iframe
    /// (`:hover`, `:active`, its boundary events) and passes it on, its
    /// point in the child frame's viewport; the frame it ends in has its
    /// events. A frame the pointer left has it over nothing. The cursor
    /// for what the pointer is over, as it was before the events
    /// (`select_cursor`; Blink's `HandleMouseMoveOrLeaveEvent` sets it
    /// from the hit test before it dispatches).
    pub fn handle_mouse<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        input: &MouseInput,
    ) -> CursorKeyword {
        if matches!(input.action, MouseAction::Down { .. }) {
            self.preferred_x = None;
        }
        self.last_mouse = Some(MouseInput {
            action: MouseAction::Move,
            ..*input
        });
        self.mouse(host, document, input, true)
    }

    /// What the pointer is over, found again where it last was after a
    /// layout, a scroll or a style change that may have moved what is
    /// under it (Blink's `MouseEventManager::RecomputeMouseHoverState`):
    /// the hover states and the boundary events, no `mousemove`; and the
    /// cursor for it (Blink's `EventHandler::ScheduleCursorUpdate`). None
    /// before the pointer was over the page.
    pub fn recompute_under_mouse<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
    ) -> Option<CursorKeyword> {
        let input = self.last_mouse?;
        Some(self.mouse(host, document, &input, false))
    }

    /// The pointer left this local root's viewport (Blink's
    /// `EventHandler::HandleMouseLeaveEvent`): fires `mouseout` and
    /// `mouseleave` on every frame in this local root's tree that currently
    /// holds an `under_mouse` chain (deepest frame first), clears `:hover`,
    /// `last_mouse`, and `last_point`, and does not trigger a cursor update.
    pub fn mouse_leave<H: ScriptHost>(&mut self, host: &mut H, document: &NodeRoot) {
        self.forget_gone_frames(host, document);
        let last = self.last_mouse.take();
        for index in (0..self.frames.len()).rev() {
            let left = self.frames[index].0.clone();
            if let Some(slider) = self.frames[index].1.slider.take() {
                crate::slider::released(host, &slider);
            }
            let has_capture = host.read(|cx| {
                let doc = left.get(cx.gc);
                cx.has_pointer_capture_in(doc) || cx.has_lost_pointer_capture_in(doc)
            });
            if !has_capture
                && self.frames[index].1.under_pointer.is_empty()
                && self.frames[index].1.under_mouse.is_empty()
            {
                self.frames[index].1.clear_transient();
                continue;
            }
            let point = last
                .as_ref()
                .and_then(|input| point_in_frame(host, document, &left, input.point))
                .or(self.frames[index].1.last_point)
                .unwrap_or(PointF::new(0.0, 0.0));
            let synthetic = MouseInput {
                action: MouseAction::Move,
                point,
                buttons: 0,
                modifiers: last.map_or(0, |input| input.modifiers),
            };
            if has_capture {
                host.mutate(|cx| cx.clear_pending_pointer_capture(left.get(cx.gc)));
                self.frames[index]
                    .1
                    .process_pending_pointer_capture(host, &left, &synthetic, None);
            }
            self.frames[index]
                .1
                .update_under_pointer_and_mouse(host, &left, None, &synthetic);
            self.frames[index].1.clear_transient();
        }
        host.mutate(|cx| cx.clear_pointer_mouse_state(document.get(cx.gc)));
    }

    /// Cancels any active text-control or general-page selection drag across
    /// all frames in this local root (e.g. on cross-frame `ClearSelection`).
    pub fn clear_selection_drag(&mut self) {
        for (_, frame) in &mut self.frames {
            frame.text_drag = None;
            frame.page_drag = None;
        }
    }

    /// Whether any frame in this local root currently has an active primary-
    /// button selection drag (either in a text control or on general page text).
    pub fn has_active_selection_drag(&self) -> bool {
        self.frames
            .iter()
            .any(|(_, frame)| frame.text_drag.is_some() || frame.page_drag.is_some())
    }

    /// Whether an active drag currently sits outside a scrollable ancestor or
    /// frame viewport that still has room to scroll in the pointer's direction,
    /// without mutating scroll offsets (used to arm the 50 ms autoscroll timer
    /// only when needed).
    pub fn needs_drag_autoscroll<H: ScriptHost>(&mut self, host: &mut H, top: &NodeRoot) -> bool {
        self.forget_gone_frames(host, top);
        for (doc, frame) in &self.frames {
            if let Some(drag) = &frame.text_drag {
                let control = drag.control().clone();
                let point = drag.last_point();
                let needed = host.mutate(|cx| {
                    let doc_node = doc.get(cx.gc);
                    let ctrl = control.get(cx.gc);
                    if !cx.is_connected(ctrl) {
                        return false;
                    }
                    let anchor = cx.inner_editor(ctrl).unwrap_or(ctrl);
                    cx.with_layout(doc_node, |layout| {
                        layout.drag_autoscroll_step(cx, doc_node, anchor, point, true)
                    })
                    .unwrap_or(false)
                });
                if needed {
                    return true;
                }
            }
            if let Some(drag) = &frame.page_drag {
                let anchor_root = drag.autoscroll_anchor().clone();
                let point = drag.last_point;
                let needed = host.mutate(|cx| {
                    let doc_node = doc.get(cx.gc);
                    let anchor = anchor_root.get(cx.gc);
                    if !cx.is_connected(anchor) {
                        return false;
                    }
                    cx.with_layout(doc_node, |layout| {
                        layout.drag_autoscroll_step(cx, doc_node, anchor, point, true)
                    })
                    .unwrap_or(false)
                });
                if needed {
                    return true;
                }
            }
        }
        false
    }

    /// Executes one 50 ms drag-selection autoscroll tick for any active
    /// text-control or general-page drag: scrolls proportionally (capped at
    /// 32 CSS px) when the pointer is outside bounds and re-extends the drag
    /// selection at the last pointer position. Returns `true` if any scroller
    /// moved.
    pub fn tick_drag_autoscroll<H: ScriptHost>(&mut self, host: &mut H, top: &NodeRoot) -> bool {
        self.forget_gone_frames(host, top);
        let mut any_scrolled = false;
        for (doc, frame) in &mut self.frames {
            if let Some(drag) = &mut frame.text_drag {
                let control = drag.control().clone();
                let point = drag.last_point();
                let scrolled = host.mutate(|cx| {
                    let doc_node = doc.get(cx.gc);
                    let ctrl = control.get(cx.gc);
                    if !cx.is_connected(ctrl) {
                        return false;
                    }
                    let anchor = cx.inner_editor(ctrl).unwrap_or(ctrl);
                    cx.with_layout(doc_node, |layout| {
                        layout.drag_autoscroll_step(cx, doc_node, anchor, point, false)
                    })
                    .unwrap_or(false)
                });
                if scrolled {
                    crate::editing::mouse_drag(host, drag, point);
                    any_scrolled = true;
                }
            }
            if let Some(drag) = &mut frame.page_drag {
                let anchor_root = drag.autoscroll_anchor().clone();
                let point = drag.last_point;
                let scrolled = host.mutate(|cx| {
                    let doc_node = doc.get(cx.gc);
                    let anchor = anchor_root.get(cx.gc);
                    if !cx.is_connected(anchor) {
                        return false;
                    }
                    cx.with_layout(doc_node, |layout| {
                        layout.drag_autoscroll_step(cx, doc_node, anchor, point, false)
                    })
                    .unwrap_or(false)
                });
                if scrolled {
                    let _ = crate::page_selection::mouse_drag(host, drag, point);
                    any_scrolled = true;
                }
            }
        }
        any_scrolled
    }

    /// `handle_mouse`, its `mousemove` only if `moves` (not when what is
    /// under a pointer that stays is found again).
    fn mouse<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        input: &MouseInput,
        moves: bool,
    ) -> CursorKeyword {
        self.forget_gone_frames(host, document);
        // The topmost element at the point in the frame tree, and whether
        // it is a run of its text there.
        let dragging = input.buttons != 0 || matches!(input.action, MouseAction::Up { .. });
        let (deep, over_text, deep_hit_backdrop) =
            mouse_target(host, document, input.point, dragging);
        let mut cursor = select_cursor(host, deep.as_ref(), over_text);
        // The frames it goes through, decided first (Blink picks the
        // subframe before the events): each with its point, what it is over
        // there and the child frame it goes on to.
        let mut steps = Vec::new();
        let mut at = document.clone();
        // Whether `at`'s parent passed it on captured.
        let mut captured_here = false;
        loop {
            let point = point_in_frame(host, document, &at, input.point).unwrap_or(input.point);
            let index = self.frame_index(host, &at);
            let captured = self.frames[index]
                .1
                .subframe
                .clone()
                .filter(|_| !matches!(input.action, MouseAction::Down { .. }));
            let mut target = deep.as_ref().and_then(|deep| node_in(host, &at, deep));
            // Captured, the pointer over none of the frame's elements: its
            // root (Blink's hit test of a point outside the frame).
            if target.is_none() && captured_here {
                target = host.read(|cx| {
                    crate::geometry::document_element(cx, at.get(cx.gc)).map(|root| cx.root(root))
                });
            }
            captured_here = captured.is_some();
            let child = match captured {
                Some(child) => host.read(|cx| {
                    cx.frame_owner(child.get(cx.gc))
                        .map(|iframe| (cx.root(iframe), child.clone()))
                }),
                None => target.as_ref().and_then(|target| {
                    host.read(|cx| {
                        // Active or pending pointer capture keeps routing in
                        // this document instead of descending into a subframe.
                        if cx.has_pointer_capture_in(at.get(cx.gc)) {
                            return None;
                        }
                        let child = cx.content_document(target.get(cx.gc))?;
                        // The pointer is in the child frame, not on the
                        // iframe's border: what it is over isn't the iframe.
                        let deep = deep.as_ref()?.get(cx.gc);
                        (!Gc::ptr_eq(deep, target.get(cx.gc)))
                            .then(|| (target.clone(), cx.root(child)))
                    })
                }),
            };
            let next = child.as_ref().map(|(_, child)| child.clone());
            let hit_backdrop = deep_hit_backdrop
                && deep
                    .as_ref()
                    .zip(target.as_ref())
                    .is_some_and(|(d, t)| host.read(|cx| Gc::ptr_eq(d.get(cx.gc), t.get(cx.gc))));
            steps.push((
                index,
                MouseInput { point, ..*input },
                target,
                hit_backdrop,
                child,
            ));
            match next {
                Some(child) => at = child,
                None => break,
            }
        }
        // The frames it left first, deepest first: over nothing in them now
        // (Blink's `HandleMouseLeaveEvent` of the subframe it was in).
        for index in (0..self.frames.len()).rev() {
            if !steps.iter().any(|(at, ..)| *at == index)
                && (!self.frames[index].1.under_pointer.is_empty()
                    || !self.frames[index].1.under_mouse.is_empty())
            {
                let left = self.frames[index].0.clone();
                let point =
                    point_in_frame(host, document, &left, input.point).unwrap_or(input.point);
                let left_input = MouseInput { point, ..*input };
                self.frames[index]
                    .1
                    .update_under_pointer_and_mouse(host, &left, None, &left_input);
            }
        }
        for (index, input, target, hit_backdrop, child) in steps {
            let (document, frame) = &mut self.frames[index];
            let document = document.clone();
            match child {
                Some((iframe, child)) => {
                    frame.pass_to_subframe(host, &document, &input, &iframe, &child)
                }
                None => frame.handle_mouse(host, &document, &input, target, hit_backdrop, moves),
            }
        }
        // Keep the I-beam cursor while actively dragging a text selection
        // across non-text whitespace or adjacent elements (Blink's
        // `EventHandler::SelectCursor` while `SelectionController` is dragging).
        if input.buttons & 1 != 0 && self.has_active_selection_drag() {
            cursor = CursorKeyword::Text;
        }
        cursor
    }

    /// The index of `document`'s frame's state, made the first time.
    fn frame_index<H: ScriptHost>(&mut self, host: &mut H, document: &NodeRoot) -> usize {
        let found = host.read(|cx| {
            let document = document.get(cx.gc);
            self.frames
                .iter()
                .position(|(at, _)| Gc::ptr_eq(at.get(cx.gc), document))
        });
        found.unwrap_or_else(|| {
            self.frames.push((document.clone(), FrameMouse::default()));
            self.frames.len().saturating_sub(1)
        })
    }

    /// The frames' states whose documents no frame of `top`'s tree shows
    /// any more (navigated, their iframes removed), let go of.
    fn forget_gone_frames<H: ScriptHost>(&mut self, host: &mut H, top: &NodeRoot) {
        if self.frames.len() < 2 {
            return;
        }
        let shown: Vec<bool> = host.read(|cx| {
            let documents = crate::documents_in_tree_order(cx, top.get(cx.gc));
            self.frames
                .iter()
                .map(|(document, _)| {
                    documents
                        .iter()
                        .any(|&at| Gc::ptr_eq(at, document.get(cx.gc)))
                })
                .collect()
        });
        let mut shown = shown.into_iter();
        self.frames.retain(|_| shown.next().unwrap_or(false));
    }

    /// `input`'s `wheel` event at what is under it in the frame tree of
    /// `document`, its point the frame's it is in (Blink's
    /// `MouseWheelEventManager::HandleWheelEvent`: no capture of the
    /// mouse; trusted, bubbling, composed), none when the DOM has no
    /// `wheel` or `mousewheel` listener; then a microtask checkpoint.
    /// Whether nothing canceled it: the host scrolls then.
    pub fn handle_wheel<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        input: &WheelInput,
    ) -> bool {
        if !host.read(|cx| cx.may_have_wheel_listeners()) {
            return true;
        }
        let (Some(target), _, _) = mouse_target(host, document, input.point, false) else {
            return true;
        };
        // Its point in the viewport of the frame it is in.
        let frame = host.read(|cx| cx.root(cx.document_of(target.get(cx.gc))));
        let input = &WheelInput {
            point: point_in_frame(host, document, &frame, input.point).unwrap_or(input.point),
            ..*input
        };
        let event = host.mutate(|cx| {
            let node = target.get(cx.gc);
            let window = cx.target_window(TargetRef::Node(node));
            let event = cx.create_event(
                event::WHEEL,
                EventFlags {
                    bubbles: true,
                    cancelable: input.cancelable,
                    composed: true,
                    trusted: true,
                },
                window.map(|window| cx.window_context(window)),
            );
            let screen_origin = view_screen_origin_of(cx, cx.document_of(node));
            let mouse = MouseEventInfo {
                detail: 0,
                client_x: f64::from(input.point.x),
                client_y: f64::from(input.point.y),
                screen_x: screen_origin.0 + f64::from(input.point.x),
                screen_y: screen_origin.1 + f64::from(input.point.y),
                movement_x: 0.0,
                movement_y: 0.0,
                button: 0,
                buttons: input.buttons,
                modifiers: input.modifiers,
            };
            let wheel = WheelEventInfo {
                delta_x: f64::from(input.delta.x),
                delta_y: f64::from(input.delta.y),
                delta_z: 0.0,
                delta_mode: 0,
            };
            cx.set_wheel_event_data(event, window, &mouse, None, &wheel);
            Persistent::new(cx.gc, event)
        });
        let not_canceled = dispatch(host, &TargetRoot::Node(target), &event);
        host.perform_microtask_checkpoint();
        not_canceled
    }

    /// A key went down or up (Blink's `KeyboardEventManager::KeyEvent`):
    /// `keydown` or `keyup` at the document's focused element, else its
    /// body, else its root; after a `keydown` nobody canceled that types
    /// something, `keypress` there, its `charCode` and `keyCode` the
    /// character. A key down shows focus rings from now on. Tab (Shift+Tab
    /// backwards) nobody canceled moves the focus (Blink's
    /// `DefaultKeyboardEventHandler`); past the ends the browser takes it
    /// back. In a text control (`editing`), a `keydown` of Backspace,
    /// Delete, an arrow, Home or End nobody canceled edits or moves, a
    /// `keypress` nobody canceled types. Enter on the focused link clicks
    /// it; Space and Enter click the button the target is (or is in). A
    /// scrolling key nobody took scrolls from the focused element out
    /// (`keyboard_scroll`).
    pub fn handle_key<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        input: &KeyInput,
    ) -> KeyResult {
        // The keys held: what the boundary events have if a layout moves
        // what is under the pointer before it moves again.
        if let Some(last) = &mut self.last_mouse {
            last.modifiers = input.modifiers;
        }
        // The focused frame's (Blink's `FocusController::FocusedFrame`). If
        // this local root is not currently the focused frame (focus moved to a
        // remote frame), drop any stale key event rather than dispatching to
        // an unfocused document or ancestor remote `<iframe>`.
        let top = document;
        let Some(focused_doc) =
            host.read(
                |cx| match cx.focused_frame_state(cx.top_document(top.get(cx.gc))) {
                    dom::FocusedFrameState::Local(frame) => Some(cx.root(frame)),
                    dom::FocusedFrameState::Remote(_) | dom::FocusedFrameState::Elsewhere => None,
                },
            )
        else {
            return KeyResult::Done;
        };
        let document = &focused_doc;
        if input.down {
            crate::focus::key_shows_rings(host, document);
        }
        let event_type = if input.down {
            event::KEYDOWN
        } else {
            event::KEYUP
        };
        let Some(target) = key_target(host, document) else {
            return KeyResult::Done;
        };
        let is_composing = host.read(|cx| {
            cx.composition_state(target.get(cx.gc)).is_some()
                || cx.has_dom_composition(document.get(cx.gc))
        });
        let info = KeyboardEventInfo {
            detail: 0,
            key: DomString::new(&input.key),
            code: DomString::new(&input.code),
            location: input.location,
            repeat: input.repeat,
            is_composing,
            modifiers: input.modifiers,
            char_code: 0,
            key_code: input.key_code,
        };
        // HTML's activation-triggering input event: a `keydown` but Esc's.
        if input.down && input.key != "Escape" {
            notify_activation(host, &target);
        }
        let not_canceled = fire_key(host, &target, event_type, &info);
        let shortcut = input.modifiers
            & (dom::modifiers::CTRL | dom::modifiers::ALT | dom::modifiers::META)
            != 0;
        if input.down && not_canceled && input.key == "Tab" && !shortcut {
            let reverse = input.modifiers & dom::modifiers::SHIFT != 0;
            return match crate::focus::sequential_navigation(host, top, reverse) {
                crate::focus::AdvanceOutcome::Landed => KeyResult::Done,
                crate::focus::AdvanceOutcome::RemoteFrame(owner) => {
                    KeyResult::AdvanceIntoRemote { owner, reverse }
                }
                crate::focus::AdvanceOutcome::Exited => KeyResult::TakeFocus { reverse },
            };
        }
        // A select's: Alt+↓ and Alt+↑, Ctrl's too.
        if input.down
            && not_canceled
            && (crate::menu_list::keydown(host, &target, &input.key, input.modifiers)
                || crate::list_box::keydown(host, &target, &input.key, input.modifiers))
        {
            return KeyResult::Done;
        }
        // Internal close-watcher stack (`<dialog>` / Popover `Escape` close
        // request, HTML §6.6.7).
        if input.down
            && not_canceled
            && !shortcut
            && input.key == "Escape"
            && crate::dialog::handle_escape_close_request(host, document)
        {
            return KeyResult::Done;
        }
        // Enter on the focused link clicks it: a trusted simulated click
        // with the key's modifiers, so Ctrl+Enter opens a tab behind
        // (Blink's `HTMLAnchorElement::DefaultEventHandler`); the key is
        // the link's then, with no `keypress`.
        if input.down
            && not_canceled
            && input.key == "Enter"
            && host.read(|cx| {
                let target = target.get(cx.gc);
                cx.focused_element(cx.document_of(target))
                    .is_some_and(|focused| Gc::ptr_eq(focused, target))
                    && crate::hyperlink::is_hyperlink(cx, target)
                    && !cx.is_editable(target)
            })
        {
            crate::activation::simulated_click(host, &target, true, input.modifiers);
            return KeyResult::Done;
        }
        if input.down
            && not_canceled
            && let Some(token) = input.clipboard_token
            && let Some(action) = clipboard_action_for(&input.key, input.modifiers, input.mac)
        {
            // Re-resolve the active target in case a `keydown` listener moved
            // focus before the clipboard default action runs.
            let Some(clip_target) = key_target(host, document) else {
                return KeyResult::Done;
            };
            return match action {
                protocol::input::ClipboardAction::Copy => {
                    match crate::editing::handle_copy(host, &clip_target) {
                        Some(text) => KeyResult::WriteClipboard { token, text },
                        None => KeyResult::Done,
                    }
                }
                protocol::input::ClipboardAction::Cut => {
                    match crate::editing::handle_cut(host, &clip_target, &mut self.preferred_x) {
                        Some(text) => KeyResult::WriteClipboard { token, text },
                        None => KeyResult::Done,
                    }
                }
                protocol::input::ClipboardAction::Paste => KeyResult::RequestClipboardPaste(token),
            };
        }
        if input.down
            && not_canceled
            && crate::editing::handle_keydown(
                host,
                &target,
                &input.key,
                input.modifiers,
                input.mac,
                &mut self.preferred_x,
            )
        {
            return KeyResult::Done;
        }
        if input.down && not_canceled && host.read(|cx| cx.has_dom_composition(document.get(cx.gc)))
        {
            return KeyResult::Done;
        }
        if input.down
            && not_canceled
            && crate::selection_modify::handle_contenteditable_keydown(
                host,
                document,
                &input.key,
                input.modifiers,
                input.mac,
                &mut self.preferred_x,
            )
        {
            return KeyResult::Done;
        }
        if input.down
            && not_canceled
            && crate::content_editable::handle_keydown(
                host,
                document,
                &input.key,
                input.modifiers,
                input.mac,
                &mut self.preferred_x,
            )
        {
            return KeyResult::Done;
        }
        if input.down
            && not_canceled
            && crate::editing::is_select_all_shortcut(&input.key, input.modifiers, input.mac)
            && crate::page_selection::select_all(host, document, &target)
        {
            return KeyResult::Done;
        }
        if input.down && not_canceled && !shortcut {
            if crate::controls::keydown(host, &target, &input.key) {
                return KeyResult::Done;
            }
            if input.key == " " {
                self.space = host.read(|cx| {
                    crate::controls::key_clicked(cx, target.get(cx.gc), false)
                        .map(|clicked| cx.root(clicked))
                });
            }
        }
        // Space's release clicks what it went down on (Blink's
        // `HTMLInputElement::HandleKeyupEvent`).
        if !input.down && input.key == " " {
            let space = self.space.take();
            if not_canceled
                && let Some(space) = space
                && host.read(|cx| {
                    crate::controls::key_clicked(cx, target.get(cx.gc), false)
                        .is_some_and(|clicked| elise::Gc::ptr_eq(space.get(cx.gc), clicked))
                })
            {
                crate::controls::key_click(host, &space);
            }
        }
        // A control the Space went down on takes it (Blink's buttons and
        // check boxes mark its `keypress` handled): it doesn't scroll.
        let mut scrolls =
            input.down && not_canceled && !shortcut && !(input.key == " " && self.space.is_some());
        if input.down && not_canceled && input.types_text() {
            // At the target as it is now: a listener may have taken it out.
            let Some(target) = key_target(host, document) else {
                return KeyResult::Done;
            };
            let char_code = input.text.chars().next().map_or(0, u32::from);
            let info = KeyboardEventInfo {
                char_code,
                key_code: char_code,
                ..info
            };
            // Its `keypress` canceled or handled (what it typed, a
            // button's Enter) keeps it from scrolling too, as in Blink,
            // whose Space scrolls on the `keypress`.
            let handled = !fire_key(host, &target, event::KEYPRESS, &info)
                || crate::menu_list::keypress(host, &target, &input.text)
                || crate::list_box::keypress(host, &target, &input.text)
                || {
                    let typed = crate::editing::type_text(host, &target, &input.text)
                        || crate::content_editable::type_text(
                            host,
                            document,
                            &target,
                            &input.text,
                            input.modifiers,
                        );
                    if typed {
                        self.preferred_x = None;
                    }
                    typed
                }
                || (input.text == "\r" && {
                    let button = host.read(|cx| {
                        crate::controls::key_clicked(cx, target.get(cx.gc), true)
                            .map(|clicked| cx.root(clicked))
                    });
                    // A button's Enter clicks it.
                    if let Some(button) = &button {
                        crate::controls::key_click(host, button);
                    }
                    button.is_some()
                });
            scrolls &= !handled;
        }
        if scrolls && let Some((key, shift)) = self.keyboard_scroll(host, top, document, input) {
            return KeyResult::UnconsumedScroll { key, shift };
        }
        KeyResult::Done
    }

    /// Delivers browser-supplied plain text for a validated `Paste` shortcut
    /// (`RendererMsg::DeliverClipboardPaste`) to the focused frame's active
    /// element (or `body` / document element).
    pub fn handle_clipboard_paste<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        text: Option<&str>,
    ) {
        let Some(focused_doc) =
            host.read(
                |cx| match cx.focused_frame_state(cx.top_document(document.get(cx.gc))) {
                    dom::FocusedFrameState::Local(frame) => Some(cx.root(frame)),
                    dom::FocusedFrameState::Remote(_) | dom::FocusedFrameState::Elsewhere => None,
                },
            )
        else {
            return;
        };
        let Some(target) = key_target(host, &focused_doc) else {
            return;
        };
        crate::editing::handle_paste(host, &target, text, &mut self.preferred_x);
    }

    /// Dispatches an OS IME preedit update (`InputEvent::ImePreedit`) to the
    /// focused frame's active element.
    pub fn handle_ime_preedit<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        text: &str,
        cursor: Option<(u32, u32)>,
    ) {
        let Some(focused_doc) =
            host.read(
                |cx| match cx.focused_frame_state(cx.top_document(document.get(cx.gc))) {
                    dom::FocusedFrameState::Local(frame) => Some(cx.root(frame)),
                    dom::FocusedFrameState::Remote(_) | dom::FocusedFrameState::Elsewhere => None,
                },
            )
        else {
            return;
        };
        let Some(target) = key_target(host, &focused_doc) else {
            return;
        };
        crate::editing::handle_ime_preedit(host, &target, text, cursor, &mut self.preferred_x);
    }

    /// Dispatches an OS IME commit (`InputEvent::ImeCommit`) to the focused
    /// frame's active element.
    pub fn handle_ime_commit<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        text: &str,
    ) {
        let Some(focused_doc) =
            host.read(
                |cx| match cx.focused_frame_state(cx.top_document(document.get(cx.gc))) {
                    dom::FocusedFrameState::Local(frame) => Some(cx.root(frame)),
                    dom::FocusedFrameState::Remote(_) | dom::FocusedFrameState::Elsewhere => None,
                },
            )
        else {
            return;
        };
        let Some(target) = key_target(host, &focused_doc) else {
            return;
        };
        crate::editing::handle_ime_commit(host, &target, text, &mut self.preferred_x);
    }

    /// A scrolling key nobody took (Blink's `KeyboardEventManager::
    /// DefaultKeyboardEventHandler`, `ScrollManager::LogicalScroll`): from
    /// the focused element of `document` (the focused frame's), else what
    /// the mouse last went down on there, else the document, out through
    /// the frames around it (`FrameLayout::keyboard_scroll`, the frame
    /// tree's layout of `top`). Returns `Some((key, shift))` if `input` was
    /// a scrolling key and nothing in this local root took it.
    fn keyboard_scroll<H: ScriptHost>(
        &mut self,
        host: &mut H,
        top: &NodeRoot,
        document: &NodeRoot,
        input: &KeyInput,
    ) -> Option<(crate::KeyScrollKey, bool)> {
        let scroll_key = crate::KeyScrollKey::from_dom_key(&input.key)?;
        let index = self.frame_index(host, document);
        let pressed = self.frames[index].1.press_node.clone();
        let shift = input.modifiers & dom::modifiers::SHIFT != 0;
        let taken = host.mutate(|cx| {
            let document = document.get(cx.gc);
            let start = cx.focused_element(document).or_else(|| {
                pressed
                    .as_ref()
                    .map(|pressed| pressed.get(cx.gc))
                    .filter(|&pressed| {
                        cx.is_connected(pressed) && Gc::ptr_eq(cx.document_of(pressed), document)
                    })
            });
            keyboard_scroll_chain(
                cx,
                cx.top_document(top.get(cx.gc)),
                document,
                start,
                scroll_key,
                shift,
            )
        });
        (!taken).then_some((scroll_key, shift))
    }
}

/// Handles an unconsumed keyboard scroll bubbled from a cross-process child
/// `<iframe>` element `remote_owner` inside `top`'s local root: skips DOM
/// `keydown` and scrolls along the ancestor chain starting at `remote_owner`
/// (trying any enclosing scroll containers before the parent document's
/// viewport). Returns whether anything took it.
pub fn handle_bubbled_key_scroll<H: ScriptHost>(
    host: &mut H,
    top: &NodeRoot,
    remote_owner: &NodeRoot,
    key: crate::KeyScrollKey,
    shift: bool,
) -> bool {
    host.mutate(|cx| {
        let owner = remote_owner.get(cx.gc);
        if !cx.is_connected(owner) {
            return false;
        }
        let owner_doc = cx.document_of(owner);
        let top_doc = cx.top_document(top.get(cx.gc));
        if !Gc::ptr_eq(cx.top_document(owner_doc), top_doc) {
            return false;
        }
        keyboard_scroll_chain(cx, top_doc, owner_doc, Some(owner), key, shift)
    })
}

fn keyboard_scroll_chain<'gc>(
    cx: &crate::ApiCx<'_, 'gc>,
    top: NodeRef<'gc>,
    mut document: NodeRef<'gc>,
    mut start: Option<NodeRef<'gc>>,
    key: crate::KeyScrollKey,
    shift: bool,
) -> bool {
    // Each node out to the top-level document, each document too:
    // its viewport's scroll node is its own.
    let mut chain = Vec::new();
    loop {
        let from = start.take().unwrap_or(document);
        chain.extend(
            std::iter::successors(Some(from), |&node| cx.flat_tree_parent(node))
                .map(|node| cx.node_id(node)),
        );
        if chain.last() != Some(&cx.node_id(document)) {
            chain.push(cx.node_id(document));
        }
        let Some(owner) = cx.frame_owner(document) else {
            break;
        };
        document = cx.document_of(owner);
        start = Some(owner);
    }
    cx.with_all_layout(top, |layout| {
        layout.keyboard_scroll(&chain, key.as_dom_key(), shift)
    })
    .unwrap_or(false)
}

impl FrameMouse {
    /// `input` on `document` (its point the frame's viewport's), over
    /// `target`, the frame's events.
    fn handle_mouse<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        input: &MouseInput,
        target: Option<NodeRoot>,
        hit_backdrop: bool,
        moves: bool,
    ) {
        if moves {
            host.mutate(|cx| cx.set_pointer_mouse_state(document.get(cx.gc), input.buttons));
        }
        // A spin button the primary button holds has the mouse: its moves
        // and release go to it, wherever the pointer is (Blink's
        // `SpinButtonElement` captures the mouse events), and the page
        // sees them at its field.
        let (target, hit_backdrop) = match (&self.spin, input.action) {
            (Some((_, part)), MouseAction::Move | MouseAction::Up { .. }) => {
                (Some(part.clone()), false)
            }
            _ => (target, hit_backdrop),
        };
        match input.action {
            MouseAction::Move => self.mouse_move(host, document, input, target, moves),
            MouseAction::Down {
                button,
                click_count,
            } => self.mouse_down(
                host,
                document,
                input,
                button,
                click_count,
                PointerHit {
                    node: target,
                    hit_backdrop,
                },
            ),
            MouseAction::Up {
                button,
                click_count,
            } => self.mouse_up(
                host,
                document,
                input,
                button,
                click_count,
                PointerHit {
                    node: target,
                    hit_backdrop,
                },
            ),
        }
        self.last_point = Some(input.point);
    }

    /// `input` over `iframe` in `document`, going on to its child frame
    /// (`child`, its document): the iframe is what the pointer is over
    /// here (`:hover`, the boundary events) and, while a button is down,
    /// `:active`; a button going down there captures the child frame until
    /// none is down. No mouse event of its own here (Blink's subframe gets
    /// it).
    fn pass_to_subframe<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        input: &MouseInput,
        iframe: &NodeRoot,
        child: &NodeRoot,
    ) {
        match input.action {
            MouseAction::Down { .. } => {
                let was_down = self.last_buttons != 0;
                self.last_buttons = input.buttons;
                if !was_down {
                    self.popover_light_dismiss = host.read(|cx| {
                        let doc = document.get(cx.gc);
                        if !cx.has_open_auto_popovers(doc) {
                            return None;
                        }
                        Some(
                            crate::popover::light_dismiss_popover_ancestor(
                                cx,
                                doc,
                                Some(iframe.get(cx.gc)),
                            )
                            .map(|p| cx.root(p)),
                        )
                    });
                    self.dialog_light_dismiss = host.read(|cx| {
                        crate::dialog::light_dismiss_target(
                            cx,
                            document.get(cx.gc),
                            Some(iframe.get(cx.gc)),
                            false,
                        )
                        .map(|d| cx.root(d))
                    });
                }
                host.mutate(|cx| {
                    cx.set_active_element(document.get(cx.gc), Some(iframe.get(cx.gc)))
                });
                self.subframe = Some(child.clone());
            }
            MouseAction::Up { .. } if input.buttons == 0 => {
                self.last_buttons = 0;
                host.mutate(|cx| cx.set_active_element(document.get(cx.gc), None));
                self.subframe = None;
                if let Some(down_popover) = self.popover_light_dismiss.take() {
                    crate::popover::light_dismiss_popovers(
                        host,
                        document,
                        down_popover.as_ref(),
                        Some(iframe),
                    );
                }
                if let Some(down_dialog) = self.dialog_light_dismiss.take() {
                    let matches = host.read(|cx| {
                        crate::dialog::light_dismiss_target(
                            cx,
                            document.get(cx.gc),
                            Some(iframe.get(cx.gc)),
                            false,
                        )
                        .is_some_and(|up| Gc::ptr_eq(up, down_dialog.get(cx.gc)))
                    });
                    if matches {
                        crate::dialog::light_dismiss_dialog(host, document, &down_dialog);
                    }
                }
            }
            _ => {}
        }
        self.update_under_pointer_and_mouse(host, document, Some(iframe), input);
        self.last_point = Some(input.point);
    }

    fn clear_transient(&mut self) {
        self.last_point = None;
        self.last_buttons = 0;
        self.prevent_mouse_event = false;
        self.dialog_light_dismiss = None;
        self.popover_light_dismiss = None;
        self.text_drag = None;
        self.page_drag = None;
    }

    fn mouse_move<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        input: &MouseInput,
        target: Option<NodeRoot>,
        moves: bool,
    ) {
        let last = self.last_point.unwrap_or(input.point);
        let screen_origin = view_screen_origin(host, document);
        let info = MouseEventInfo {
            movement_x: f64::from(input.point.x - last.x),
            movement_y: f64::from(input.point.y - last.y),
            ..event_info(input, screen_origin, 0, 0)
        };
        let effective = if moves || self.recompute_needs_capture(host, document, target.as_ref()) {
            self.process_pending_pointer_capture(host, document, input, target.as_ref())
        } else {
            host.read(|cx| {
                cx.active_pointer_capture_in(document.get(cx.gc))
                    .map(|node| cx.root(node))
            })
            .or(target)
        };
        let mouse_target =
            self.update_under_pointer_and_mouse(host, document, effective.as_ref(), input);
        if !moves {
            return;
        }
        let pointer_info = MouseEventInfo { button: -1, ..info };
        if let Some(pointer_target) = still_under(&self.under_pointer, host, document, effective) {
            fire_pointer(
                host,
                &pointer_target,
                event::POINTERMOVE,
                &pointer_info,
                &PointerEventInfo::mouse(input.buttons),
                None,
            );
        }
        crate::media_controls::pointer_moved(host, &self.under_mouse);
        if !self.prevent_mouse_event
            && let Some(mouse_target) = still_under(&self.under_mouse, host, document, mouse_target)
            && fire_mouse(host, &mouse_target, event::MOUSEMOVE, &info, None)
            && input.buttons & 1 != 0
        {
            // A list box's drag (the primary button held), or a range's.
            crate::list_box::mouse_moved(host, &mouse_target);
            if let Some(slider) = self
                .slider
                .take_if(|slider| !crate::slider::moved(host, slider, input.point))
            {
                crate::slider::released(host, &slider);
            }
        }
        if let Some((field, part)) = &self.spin {
            crate::controls::spin_moved(host, field, part, input.point);
        }
        if input.buttons & 1 == 0 {
            // The release was missed.
            if let Some(slider) = self.slider.take() {
                crate::slider::released(host, &slider);
            }
            self.text_drag = None;
            self.page_drag = None;
        } else if let Some(drag) = &mut self.text_drag {
            crate::editing::mouse_drag(host, drag, input.point);
        } else if let Some(drag) = &mut self.page_drag {
            let _ = crate::page_selection::mouse_drag(host, drag, input.point);
        }
    }

    /// A button went down: what it went down on, and the elements around
    /// it, are `:active` (Blink's `HitTestRequest::kActive`), `pointerdown`
    /// (or a chorded `pointermove` when another button is already held) goes
    /// there, followed by `mousedown` unless `pointerdown` was canceled; the
    /// secondary button then opens the context menu where the platform does
    /// it on the press.
    fn mouse_down<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        input: &MouseInput,
        button: MouseButton,
        click_count: i32,
        hit: PointerHit,
    ) {
        let PointerHit {
            node: target,
            hit_backdrop,
        } = hit;
        let hit_target = target.clone();
        let target = self.process_pending_pointer_capture(host, document, input, target.as_ref());
        if let Some(target) = &target {
            host.mutate(|cx| cx.set_active_element(document.get(cx.gc), Some(target.get(cx.gc))));
        }
        self.update_under_pointer_and_mouse(host, document, target.as_ref(), input);
        let was_down = self.last_buttons != 0;
        self.last_buttons = input.buttons;
        if !was_down {
            // Record light-dismiss candidates when `target` is `None` (e.g.
            // `dialog::backdrop` with `display: none` or `pointer-events: none`);
            // when a target element is present, popover light-dismiss target is
            // recorded after `pointerdown` so removing the target during
            // `pointerdown` suppresses light dismiss (HTML §6.12.2).
            if target.is_none() {
                self.popover_light_dismiss = host.read(|cx| {
                    let doc = document.get(cx.gc);
                    cx.has_open_auto_popovers(doc).then_some(None)
                });
            }
            self.dialog_light_dismiss = host.read(|cx| {
                let raw = hit_target.as_ref().map(|t| t.get(cx.gc));
                crate::dialog::light_dismiss_target(cx, document.get(cx.gc), raw, hit_backdrop)
                    .map(|d| cx.root(d))
            });
            if target.is_none()
                && (self.dialog_light_dismiss.is_some() || self.popover_light_dismiss.is_some())
            {
                notify_activation(host, document);
            }
        }
        let Some(target) = target else {
            return;
        };
        self.pressed[button.index()] = Some(target.clone());
        self.press_node = Some(target.clone());
        let screen_origin = view_screen_origin(host, document);
        let pointer_info = event_info(input, screen_origin, button.dom(), 0);
        let pointer_data = PointerEventInfo::mouse(input.buttons);
        if !was_down {
            // HTML's activation-triggering input event (`pointerdown`).
            notify_activation(host, &target);
            let not_canceled = fire_pointer(
                host,
                &target,
                event::POINTERDOWN,
                &pointer_info,
                &pointer_data,
                None,
            );
            self.prevent_mouse_event = !not_canceled;
            self.popover_light_dismiss = host.read(|cx| {
                let doc = document.get(cx.gc);
                if !cx.has_open_auto_popovers(doc) {
                    return None;
                }
                let node = hit_target.as_ref().unwrap_or(&target).get(cx.gc);
                if !cx.is_connected(node) || !Gc::ptr_eq(cx.document_of(node), doc) {
                    return None;
                }
                Some(
                    crate::popover::light_dismiss_popover_ancestor(cx, doc, Some(node))
                        .map(|p| cx.root(p)),
                )
            });
        } else {
            fire_pointer(
                host,
                &target,
                event::POINTERMOVE,
                &pointer_info,
                &pointer_data,
                None,
            );
            if !self.prevent_mouse_event {
                notify_activation(host, &target);
            }
        }
        if !self.prevent_mouse_event
            && fire_mouse(
                host,
                &target,
                event::MOUSEDOWN,
                &event_info(input, screen_origin, button.dom(), click_count),
                None,
            )
        {
            // Before it has the focus, as in Chrome.
            if button == MouseButton::Primary {
                self.slider = crate::slider::pressed(host, &target, input.point);
            }
            let before_focus = host.read(|cx| cx.script_text_selection_snapshot());
            crate::focus::mouse_focus(host, document, &target);
            let after_focus = host.read(|cx| cx.script_text_selection_snapshot());
            let script_selected_control = (after_focus.0 != before_focus.0)
                .then_some(after_focus.1)
                .flatten();
            if button == MouseButton::Primary
                && self.slider.is_none()
                && !crate::menu_list::mouse_down(host, &target)
                && !crate::list_box::mouse_down(host, &target, input.modifiers)
            {
                self.spin = crate::controls::mouse_down(host, &target, input.point);
                if self.spin.is_none() {
                    self.page_drag = None;
                    let is_text_control = host.read(|cx| {
                        let node = target.get(cx.gc);
                        cx.is_text_editable(node)
                            || cx
                                .shadow_host(cx.root_node(node, false))
                                .is_some_and(|h| cx.is_text_editable(h))
                    });
                    self.text_drag = crate::editing::mouse_down(
                        host,
                        &target,
                        input.point,
                        click_count,
                        input.modifiers,
                        script_selected_control,
                    );
                    if self.text_drag.is_some() || is_text_control {
                        // Clicking into a text control clears any general-page
                        // selection in this frame and claims cross-frame focus.
                        host.mutate(|cx| {
                            crate::selection::clear_document_selection(cx, document.get(cx.gc));
                        });
                        crate::page_selection::claim_selection_focus(host, document);
                    } else {
                        self.page_drag = crate::page_selection::mouse_down(
                            host,
                            document,
                            &target,
                            input.point,
                            click_count,
                            input.modifiers,
                        );
                    }
                }
            }
        }
        if button == MouseButton::Secondary && CONTEXT_MENU_ON_PRESS {
            context_menu(host, &target, input);
        }
    }

    /// A button went up: with none down, nothing is `:active` and `:hover`
    /// follows the pointer again; `pointerup` (or a chorded `pointermove`
    /// while another button stays held) goes where it is, then `mouseup`
    /// unless `pointerdown` was canceled, then `click` (the primary button)
    /// or `auxclick` as a `PointerEvent` at what that and where the button
    /// went down have in common (UI Events; Blink's
    /// `MouseEventManager::GetClickTarget`), and `dblclick` (`MouseEvent`)
    /// after the second click of a series; the secondary button opens the
    /// context menu where the platform does it on the release.
    fn mouse_up<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        input: &MouseInput,
        button: MouseButton,
        click_count: i32,
        hit: PointerHit,
    ) {
        let PointerHit {
            node: released,
            hit_backdrop,
        } = hit;
        let last_release = input.buttons == 0;
        if last_release {
            host.mutate(|cx| cx.set_active_element(document.get(cx.gc), None));
        }
        let effective =
            self.process_pending_pointer_capture(host, document, input, released.as_ref());
        let capture_at_up = host.read(|cx| {
            cx.active_pointer_capture_in(document.get(cx.gc))
                .map(|node| cx.root(node))
        });
        let mouse_target =
            self.update_under_pointer_and_mouse(host, document, effective.as_ref(), input);
        self.last_buttons = input.buttons;
        let pressed = self.pressed[button.index()].take();
        let screen_origin = view_screen_origin(host, document);
        let info = event_info(input, screen_origin, button.dom(), click_count);
        let pointer_info = event_info(input, screen_origin, button.dom(), 0);
        let pointer_data = PointerEventInfo::mouse(input.buttons);
        // HTML §6.12.2 / §4.11.4.2: light dismiss runs on `pointerup` before
        // `pointerup` event listeners observe the release (`pointerdown` ->
        // `mousedown` -> `beforetoggle` -> `pointerup` -> `mouseup` -> `click`),
        // with popovers dismissed before `<dialog closedby="any">` so closing
        // an inner popover exposes an outer `closedby="any"` dialog.
        if last_release {
            if let Some(down_popover) = self.popover_light_dismiss.take() {
                crate::popover::light_dismiss_popovers(
                    host,
                    document,
                    down_popover.as_ref(),
                    effective.as_ref(),
                );
            }
            if let Some(down_dialog) = self.dialog_light_dismiss.take() {
                let matches = host.read(|cx| {
                    let raw = effective.as_ref().map(|t| t.get(cx.gc));
                    crate::dialog::light_dismiss_target(
                        cx,
                        document.get(cx.gc),
                        raw,
                        hit_backdrop && capture_at_up.is_none(),
                    )
                    .is_some_and(|up| Gc::ptr_eq(up, down_dialog.get(cx.gc)))
                });
                if matches {
                    crate::dialog::light_dismiss_dialog(host, document, &down_dialog);
                }
            }
        }
        if let Some(pointer_target) = &effective {
            let pointer_type = if last_release {
                event::POINTERUP
            } else {
                event::POINTERMOVE
            };
            fire_pointer(
                host,
                pointer_target,
                pointer_type,
                &pointer_info,
                &pointer_data,
                None,
            );
        }
        if last_release {
            host.mutate(|cx| cx.clear_pending_pointer_capture(document.get(cx.gc)));
            self.process_pending_pointer_capture(host, document, input, released.as_ref());
        }
        let allow_mouse = if last_release {
            !std::mem::take(&mut self.prevent_mouse_event)
        } else {
            !self.prevent_mouse_event
        };
        if allow_mouse
            && let Some(mouse_target) = &mouse_target
            && fire_mouse(host, mouse_target, event::MOUSEUP, &info, None)
            && button == MouseButton::Primary
        {
            crate::list_box::mouse_up(host, mouse_target);
        }
        if last_release && capture_at_up.is_some() {
            self.update_under_mouse(host, document, released.as_ref(), input);
        }
        if button == MouseButton::Primary {
            self.text_drag = None;
            self.page_drag = None;
            if let Some((field, _)) = self.spin.take() {
                crate::controls::spin_released(host, &field);
            }
            if let Some(slider) = self.slider.take() {
                crate::slider::released(host, &slider);
            }
        }
        let click = match (&pressed, &capture_at_up, &released) {
            (Some(_), Some(captured), _) => Some(captured.clone()),
            (Some(pressed), None, Some(released)) => host.mutate(|cx| {
                common_ancestor(cx, pressed.get(cx.gc), released.get(cx.gc))
                    .map(|node| cx.root(node))
            }),
            _ => None,
        };
        let click = click.filter(|click| {
            !host.read(|cx| crate::activation::in_disabled_control(cx, click.get(cx.gc)))
        });
        if let Some(click) = &click {
            let primary = button == MouseButton::Primary;
            let (not_canceled, event) = dispatch_pointer(
                host,
                click,
                if primary {
                    event::CLICK
                } else {
                    event::AUXCLICK
                },
                &info,
                &pointer_data,
                None,
            );
            if not_canceled && primary {
                crate::controls::click(host, click);
            }
            // The middle button's `auxclick` nobody canceled follows the
            // link it is in, in a tab behind (Blink's
            // `HTMLAnchorElement::DefaultEventHandler` takes it as a link
            // click).
            if not_canceled
                && button == MouseButton::Auxiliary
                && let Some(link) = host.read(|cx| {
                    std::iter::successors(Some(click.get(cx.gc)), |&node| cx.flat_tree_parent(node))
                        .find(|&node| crate::hyperlink::is_hyperlink(cx, node))
                        .map(|link| cx.root(link))
                })
            {
                crate::hyperlink::follow_hyperlink(host, &link, &event);
            }
            if primary && click_count == 2 {
                fire_mouse(host, click, event::DBLCLICK, &info, None);
            }
        }
        if button == MouseButton::Secondary
            && !CONTEXT_MENU_ON_PRESS
            && let Some(target) = &effective
        {
            context_menu(host, target, input);
        }
    }

    /// Whether a layout-driven hover recompute (`moves == false`) would emit a
    /// pointer boundary event or flush a deferred disconnected capture release.
    fn recompute_needs_capture<H: ScriptHost>(
        &self,
        host: &mut H,
        document: &NodeRoot,
        target: Option<&NodeRoot>,
    ) -> bool {
        host.read(|cx| {
            let doc = document.get(cx.gc);
            if cx.has_lost_pointer_capture_in(doc) {
                return true;
            }
            let effective = cx
                .active_pointer_capture_in(doc)
                .or_else(|| target.map(|node| node.get(cx.gc)));
            match (effective, self.under_pointer.first().map(|n| n.get(cx.gc))) {
                (Some(a), Some(b)) => !Gc::ptr_eq(a, b),
                (None, None) => false,
                _ => true,
            }
        })
    }

    /// Runs Pointer Events Level 3's "process pending pointer capture" steps
    /// for `document` (Blink's `PointerEventManager::ProcessPendingPointerCapture`):
    /// dispatches `lostpointercapture` (or to the former document if the active
    /// target was removed), commits `pending_target`, updates pointer boundary
    /// events, and dispatches `gotpointercapture`. New `set`/`release` calls
    /// made inside `gotpointercapture` wait for the next pointer event to avoid
    /// ping-pong recursion, while detaching the newly captured target inside
    /// `gotpointercapture` is flushed before returning (capped for safety).
    fn process_pending_pointer_capture<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        input: &MouseInput,
        hit_target: Option<&NodeRoot>,
    ) -> Option<NodeRoot> {
        const MAX_DISCONNECT_PASSES: usize = 16;
        let screen_origin = view_screen_origin(host, document);
        let info = event_info(input, screen_origin, -1, 0);
        let pointer = PointerEventInfo::mouse(input.buttons);
        for _ in 0..MAX_DISCONNECT_PASSES {
            let lost_target = match host.mutate(|cx| {
                let doc = document.get(cx.gc);
                match cx.begin_pointer_capture_transition(doc) {
                    dom::PointerCaptureStep::Unchanged(active) => {
                        Err(active.map(|node| cx.root(node)))
                    }
                    dom::PointerCaptureStep::Transition { lost_target } => {
                        Ok(lost_target.map(|node| cx.root(node)))
                    }
                }
            }) {
                Err(active) => return active.or_else(|| hit_target.cloned()),
                Ok(lost_target) => lost_target,
            };
            if let Some(lost) = lost_target {
                fire_pointer(
                    host,
                    &lost,
                    event::LOSTPOINTERCAPTURE,
                    &info,
                    &pointer,
                    None,
                );
            }
            let next_active = host.mutate(|cx| {
                cx.commit_pending_pointer_capture(document.get(cx.gc))
                    .map(|node| cx.root(node))
            });
            let effective = next_active.as_ref().or(hit_target);
            self.update_under_pointer(host, document, effective, input);
            if let Some(captured) = &next_active {
                fire_pointer(
                    host,
                    captured,
                    event::GOTPOINTERCAPTURE,
                    &info,
                    &pointer,
                    None,
                );
            }
            if !host.read(|cx| cx.has_lost_pointer_capture_in(document.get(cx.gc))) {
                return next_active.or_else(|| hit_target.cloned());
            }
        }
        host.read(|cx| {
            cx.active_pointer_capture_in(document.get(cx.gc))
                .map(|node| cx.root(node))
        })
        .or_else(|| hit_target.cloned())
    }

    /// Updates pointer boundary events first, then `:hover` and mouse
    /// boundary events as separate groups (matching Blink's
    /// `PointerEventManager::SendMouseAndPointerBoundaryEvents`). Canceling
    /// `pointerdown` does not suppress mouse boundary events.
    fn update_under_pointer_and_mouse<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        target: Option<&NodeRoot>,
        input: &MouseInput,
    ) -> Option<NodeRoot> {
        self.update_under_pointer(host, document, target, input);
        let mouse_target = still_under(&self.under_pointer, host, document, target.cloned());
        self.update_under_mouse(host, document, mouse_target.as_ref(), input);
        mouse_target
    }

    /// Updates `under_pointer` and fires `pointerout` / `pointerleave` /
    /// `pointerover` / `pointerenter` with `button = -1` and `detail = 0`.
    fn update_under_pointer<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        target: Option<&NodeRoot>,
        input: &MouseInput,
    ) {
        let chain = host.read(|cx| {
            target.map_or_else(Vec::new, |target| flat_tree_chain(cx, target.get(cx.gc)))
        });
        let old = std::mem::replace(&mut self.under_pointer, chain);
        let exited = exited(host, document, &old);
        let screen_origin = view_screen_origin(host, document);
        send_boundary_events(
            host,
            BoundaryKind::Pointer,
            exited,
            target,
            &event_info(input, screen_origin, -1, 0),
        );
    }

    /// The pointer is over `target` (none: nothing of the document): the
    /// hover element, and the boundary events where what it is over
    /// changed (Blink's `MouseEventManager::SetElementUnderMouse` with
    /// `Document::UpdateHoverActiveState`). While a button is down,
    /// `:hover` keeps to the active chain: an element is hovered only if
    /// it, or a descendant, is active.
    fn update_under_mouse<H: ScriptHost>(
        &mut self,
        host: &mut H,
        document: &NodeRoot,
        target: Option<&NodeRoot>,
        input: &MouseInput,
    ) {
        // Recorded before the events, whose listeners may take the nodes
        // out.
        let chain = host.mutate(|cx| {
            let document = document.get(cx.gc);
            let element = target.map(|target| target.get(cx.gc));
            let hover = match (element, cx.active_element(document)) {
                (Some(element), Some(active)) => common_ancestor(cx, element, active),
                (element, _) => element,
            };
            cx.set_hover_element(document, hover);
            element.map_or_else(Vec::new, |element| flat_tree_chain(cx, element))
        });
        let old = std::mem::replace(&mut self.under_mouse, chain);
        let exited = exited(host, document, &old);
        let screen_origin = view_screen_origin(host, document);
        send_boundary_events(
            host,
            BoundaryKind::Mouse,
            exited,
            target,
            &event_info(input, screen_origin, 0, 0),
        );
        crate::media_controls::pointer_went(host, &old, &self.under_mouse);
    }
}

/// Where `target`'s event goes once earlier boundary events finish: a
/// listener may have taken it out of its document, in which case the event
/// falls back to the nearest ancestor from `chain` still in `document`.
fn still_under<H: ScriptHost>(
    chain: &[NodeRoot],
    host: &mut H,
    document: &NodeRoot,
    target: Option<NodeRoot>,
) -> Option<NodeRoot> {
    let target = target?;
    match exited(host, document, chain) {
        Some((still, true)) => Some(still),
        _ => Some(target),
    }
}

/// Inclusive flat-tree ancestors of `node`, deepest first.
fn flat_tree_chain<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> Vec<NodeRoot> {
    std::iter::successors(Some(node), |&node| cx.flat_tree_parent(node))
        .map(|node| cx.root(node))
        .collect()
}

/// Matches a browser-tokenized `keydown` against clipboard shortcuts. Because
/// the browser's `InputRouter` only mints a `ClipboardToken` when the shortcut
/// matches the window's active platform convention (`mac` or non-`mac`), both
/// tables are checked so platform-override tests (`BrowserView::set_mac`) work
/// on any host OS.
fn clipboard_action_for(
    key: &str,
    modifiers: u16,
    mac: bool,
) -> Option<protocol::input::ClipboardAction> {
    let mods = protocol::input::Modifiers {
        shift: modifiers & dom::modifiers::SHIFT != 0,
        ctrl: modifiers & dom::modifiers::CTRL != 0,
        alt: modifiers & dom::modifiers::ALT != 0,
        meta: modifiers & dom::modifiers::META != 0,
    };
    protocol::input::clipboard_shortcut(key, mods, mac)
}

/// Where a key's events go (Blink's `EventTargetNodeForDocument`): the
/// focused element, else the body, else the root element, else none.
fn key_target<H: ScriptHost>(host: &mut H, document: &NodeRoot) -> Option<NodeRoot> {
    host.mutate(|cx| {
        let document = document.get(cx.gc);
        cx.focused_element(document)
            .or_else(|| crate::geometry::body(cx, document))
            .or_else(|| crate::geometry::document_element(cx, document))
            .map(|node| cx.root(node))
    })
}

/// A trusted keyboard event of `event_type` (bubbling, cancelable,
/// composed) dispatched at `target`, its view the target's window, then a
/// microtask checkpoint; whether it wasn't canceled.
fn fire_key<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    event_type: NameId,
    info: &KeyboardEventInfo,
) -> bool {
    let event = host.mutate(|cx| {
        let window = cx.target_window(TargetRef::Node(target.get(cx.gc)));
        let event = cx.create_event(
            event_type,
            EventFlags {
                bubbles: true,
                cancelable: true,
                composed: true,
                trusted: true,
            },
            window.map(|window| cx.window_context(window)),
        );
        cx.set_keyboard_event_data(event, window, info);
        Persistent::new(cx.gc, event)
    });
    let not_canceled = dispatch(host, &TargetRoot::Node(target.clone()), &event);
    host.perform_microtask_checkpoint();
    not_canceled
}

/// The node of `document` the pointer over `deep` is over: `deep` if it is
/// `document`'s, else the iframe in `document` whose frame (or one below)
/// it is in; none if it is in no frame below.
fn node_in<H: ScriptHost>(host: &mut H, document: &NodeRoot, deep: &NodeRoot) -> Option<NodeRoot> {
    host.read(|cx| {
        let document = document.get(cx.gc);
        let mut node = deep.get(cx.gc);
        // A frame tree is fewer than u16::MAX deep.
        for _ in 0..u16::MAX {
            if Gc::ptr_eq(cx.document_of(node), document) {
                return Some(cx.root(node));
            }
            node = cx.frame_owner(cx.document_of(node))?;
        }
        None
    })
}

/// `point` (the top-level frame's viewport's, `top` its document) in the
/// viewport of the frame showing `document` (`FrameLayout::point_in_frame`);
/// none without a frame.
fn point_in_frame<H: ScriptHost>(
    host: &mut H,
    top: &NodeRoot,
    document: &NodeRoot,
    point: PointF,
) -> Option<PointF> {
    host.mutate(|cx| {
        let (top, document) = (top.get(cx.gc), document.get(cx.gc));
        if Gc::ptr_eq(top, document) {
            return Some(point);
        }
        let document = cx.node_id(document);
        cx.with_all_layout(top, |layout| layout.point_in_frame(document, point))
            .flatten()
    })
}

/// What the pointer is over at `point`: the frame's hit test through the
/// child frames (`geometry::deepest_hit_at`), and whether that is a run
/// of its text; none without a frame, or outside the viewport, unless
/// `dragging`: a button that went down in the frame is down (or going up),
/// and the frame has the pointer (the browser sends it the moves and the
/// release outside it), which go to what is laid out there.
fn mouse_target<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    point: PointF,
    dragging: bool,
) -> (Option<NodeRoot>, bool, bool) {
    host.mutate(|cx| {
        let (element, text, hit_backdrop) =
            crate::geometry::deepest_hit_at(cx, document.get(cx.gc), point, !dragging);
        (element.map(|node| cx.root(node)), text, hit_backdrop)
    })
}

/// The cursor for the pointer over `over` (over a run of its text if
/// `text`), Blink's `EventHandler::SelectCursor`: its `cursor`'s keyword,
/// the one after its images (machopo loads none); `auto` the hand over a link
/// or in one (`UseHandCursor`), the I-beam over text that can start a
/// selection (`ShouldShowIBeamForNode`: its `user-select` isn't `none`),
/// else the arrow. The arrow over nothing or without a style.
fn select_cursor<H: ScriptHost>(
    host: &mut H,
    over: Option<&NodeRoot>,
    text: bool,
) -> CursorKeyword {
    let Some(over) = over else {
        return CursorKeyword::Default;
    };
    host.read(|cx| {
        let element = over.get(cx.gc);
        // Styled as the hit test laid it out.
        let Some(style) = cx
            .peek_layout(element, |layout| layout.computed_style(cx, element))
            .flatten()
        else {
            return CursorKeyword::Default;
        };
        match style.rare_inherited.cursor.keyword {
            CursorKeyword::Auto => {
                if std::iter::successors(Some(element), |&node| cx.flat_tree_parent(node))
                    .any(|node| crate::hyperlink::is_hyperlink(cx, node))
                {
                    CursorKeyword::Pointer
                } else if text && style.rare_inherited.user_select != UserSelect::None {
                    CursorKeyword::Text
                } else {
                    CursorKeyword::Default
                }
            }
            keyword => keyword,
        }
    })
}

/// A mouse event's data: `input`'s buttons, modifiers and point, `button`
/// and `detail`. The screen's coordinates are the viewport's (no window
/// position yet).
/// HTML's activation notification steps for user input at `target`, before
/// its event is dispatched: its document's window activated, and those of
/// the frames around it (`frame::notify_activation`).
pub(crate) fn notify_activation<H: ScriptHost>(host: &mut H, target: &NodeRoot) {
    let document = host.mutate(|cx| {
        let document = cx.document_of(target.get(cx.gc));
        crate::frame::notify_activation(cx, document);
        cx.root(document)
    });
    // The frames around it in other processes hear of it from the browser,
    // told before the event is dispatched: what a listener sends them next
    // finds them activated.
    host.with_frames(|frames, dom| frames.notify_user_activation(dom, &document));
}

/// A trusted event of `event_type` at `target` with no position or button
/// (a select's legacy `mouseup` and synthetic `PointerEvent` `click` after
/// its popup's pick).
pub(crate) fn fire_plain_mouse<H: ScriptHost>(host: &mut H, target: &NodeRoot, event_type: NameId) {
    if event_type == event::CLICK {
        fire_pointer(
            host,
            target,
            event_type,
            &MouseEventInfo::default(),
            &PointerEventInfo::synthetic(),
            None,
        );
    } else {
        fire_mouse(host, target, event_type, &MouseEventInfo::default(), None);
    }
}

fn view_screen_origin_of<'gc>(cx: &ApiCx<'_, 'gc>, document: NodeRef<'gc>) -> (f64, f64) {
    cx.peek_layout(document, |layout| layout.view_screen_rect())
        .flatten()
        .map_or((0.0, 0.0), |rect| (f64::from(rect.x), f64::from(rect.y)))
}

fn view_screen_origin<H: ScriptHost>(host: &mut H, document: &NodeRoot) -> (f64, f64) {
    host.read(|cx| view_screen_origin_of(cx, document.get(cx.gc)))
}

fn event_info(
    input: &MouseInput,
    screen_origin: (f64, f64),
    button: i16,
    detail: i32,
) -> MouseEventInfo {
    MouseEventInfo {
        detail,
        client_x: f64::from(input.point.x),
        client_y: f64::from(input.point.y),
        screen_x: screen_origin.0 + f64::from(input.point.x),
        screen_y: screen_origin.1 + f64::from(input.point.y),
        movement_x: 0.0,
        movement_y: 0.0,
        button,
        buttons: input.buttons,
        modifiers: input.modifiers,
    }
}

/// The nearest node around both `a` and `b` (inclusive) in the flat tree,
/// if any (Blink's `FlatTreeTraversal::CommonAncestor`).
fn common_ancestor<'gc>(
    cx: &ApiCx<'_, 'gc>,
    a: NodeRef<'gc>,
    b: NodeRef<'gc>,
) -> Option<NodeRef<'gc>> {
    let around_a: Vec<NodeRef<'gc>> =
        std::iter::successors(Some(a), |&node| cx.flat_tree_parent(node)).collect();
    std::iter::successors(Some(b), |&node| cx.flat_tree_parent(node))
        .find(|&node| around_a.iter().any(|&other| Gc::ptr_eq(other, node)))
}

/// What the pointer leaves of the chain `old` was over: the deepest of
/// its nodes still in `document`, and whether that isn't the one it was
/// over (it was taken out: Blink sends no `mouseout` then).
fn exited<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    old: &[NodeRoot],
) -> Option<(NodeRoot, bool)> {
    host.read(|cx| {
        let document = document.get(cx.gc);
        old.iter().enumerate().find_map(|(index, node)| {
            let at = node.get(cx.gc);
            (cx.is_connected(at) && Gc::ptr_eq(cx.document_of(at), document))
                .then(|| (node.clone(), index > 0))
        })
    })
}

#[derive(Clone, Copy)]
enum BoundaryKind {
    Pointer,
    Mouse,
}

/// The boundary events of the pointer leaving `exited` (and whether that
/// stands in for a node taken out) for `entered` (Blink's
/// `BoundaryEventDispatcher::SendBoundaryEvents`): `out` at what it left,
/// `leave` at it and each of its ancestors up to (not including) the one
/// they share with what it entered, child first, `over` at what it entered,
/// then `enter` at those of its ancestors, parent first. Each related target
/// is the other end.
fn send_boundary_events<H: ScriptHost>(
    host: &mut H,
    kind: BoundaryKind,
    exited: Option<(NodeRoot, bool)>,
    entered: Option<&NodeRoot>,
    info: &MouseEventInfo,
) {
    let (exited, removed) = match exited {
        Some((node, removed)) => (Some(node), removed),
        None => (None, false),
    };
    let same = host.read(|cx| match (&exited, entered) {
        (Some(exited), Some(entered)) => Gc::ptr_eq(exited.get(cx.gc), entered.get(cx.gc)),
        (None, None) => true,
        _ => false,
    });
    if same && !removed {
        return;
    }
    let (exited_ancestors, entered_ancestors) = host.read(|cx| {
        let chain = |node: Option<&NodeRoot>| -> Vec<NodeRoot> {
            // The flat tree's, as Blink's boundary events' ancestors.
            node.map_or_else(Vec::new, |node| flat_tree_chain(cx, node.get(cx.gc)))
        };
        (chain(exited.as_ref()), chain(entered))
    });
    // What both chains end with: the ancestors the pointer stays in.
    let shared = host.read(|cx| {
        exited_ancestors
            .iter()
            .rev()
            .zip(entered_ancestors.iter().rev())
            .take_while(|(a, b)| Gc::ptr_eq(a.get(cx.gc), b.get(cx.gc)))
            .count()
    });
    let left = exited_ancestors.len().saturating_sub(shared);
    let came = entered_ancestors.len().saturating_sub(shared);
    let (out_type, leave_type, over_type, enter_type, pointer) = match kind {
        BoundaryKind::Pointer => (
            event::POINTEROUT,
            event::POINTERLEAVE,
            event::POINTEROVER,
            event::POINTERENTER,
            Some(PointerEventInfo::mouse(info.buttons)),
        ),
        BoundaryKind::Mouse => (
            event::MOUSEOUT,
            event::MOUSELEAVE,
            event::MOUSEOVER,
            event::MOUSEENTER,
            None,
        ),
    };
    let fire = |host: &mut H, node: &NodeRoot, event_type: NameId, related: Option<&NodeRoot>| {
        match &pointer {
            Some(pointer) => {
                fire_pointer(host, node, event_type, info, pointer, related);
            }
            None => {
                fire_mouse(host, node, event_type, info, related);
            }
        }
    };
    if let Some(exited) = exited.as_ref().filter(|_| !removed) {
        fire(host, exited, out_type, entered);
    }
    for node in &exited_ancestors[..left] {
        fire(host, node, leave_type, entered);
    }
    if let Some(entered) = entered {
        fire(host, entered, over_type, exited.as_ref());
    }
    for node in entered_ancestors[..came].iter().rev() {
        fire(host, node, enter_type, exited.as_ref());
    }
}

/// `contextmenu` at `target`, what the pointer is over (Blink's
/// `EventHandler::SendContextMenuEvent`); there is no menu for it to open.
fn context_menu<H: ScriptHost>(host: &mut H, target: &NodeRoot, input: &MouseInput) {
    let screen_origin =
        host.read(|cx| view_screen_origin_of(cx, cx.document_of(target.get(cx.gc))));
    fire_pointer(
        host,
        target,
        event::CONTEXTMENU,
        &event_info(input, screen_origin, MouseButton::Secondary.dom(), 0),
        &PointerEventInfo::mouse(input.buttons),
        None,
    );
}

/// A trusted `PointerEvent` of `event_type` dispatched at `target`, then a
/// microtask checkpoint; whether it wasn't canceled.
fn fire_pointer<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    event_type: NameId,
    info: &MouseEventInfo,
    pointer: &PointerEventInfo,
    related: Option<&NodeRoot>,
) -> bool {
    dispatch_pointer(host, target, event_type, info, pointer, related).0
}

/// `fire_pointer`, returning the dispatched event for default actions.
fn dispatch_pointer<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    event_type: NameId,
    info: &MouseEventInfo,
    pointer: &PointerEventInfo,
    related: Option<&NodeRoot>,
) -> (bool, Persistent<Event>) {
    dispatch_pointer_or_mouse(
        host,
        target,
        event_type,
        info,
        PointerPayload::Pointer(pointer),
        related,
    )
}

/// A trusted mouse event of `event_type` dispatched at `target`, its view
/// the target's window (UI Events' flags: `mouseenter` and `mouseleave`
/// neither bubble, are canceled nor are composed), then a microtask
/// checkpoint; whether it wasn't canceled.
fn fire_mouse<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    event_type: NameId,
    info: &MouseEventInfo,
    related: Option<&NodeRoot>,
) -> bool {
    dispatch_pointer_or_mouse(
        host,
        target,
        event_type,
        info,
        PointerPayload::Mouse,
        related,
    )
    .0
}

enum PointerPayload<'a> {
    Mouse,
    Pointer(&'a PointerEventInfo),
}

fn dispatch_pointer_or_mouse<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    event_type: NameId,
    info: &MouseEventInfo,
    payload: PointerPayload<'_>,
    related: Option<&NodeRoot>,
) -> (bool, Persistent<Event>) {
    let boundary_only = matches!(
        event_type,
        event::MOUSEENTER | event::MOUSELEAVE | event::POINTERENTER | event::POINTERLEAVE
    );
    let non_cancelable = boundary_only
        || matches!(
            event_type,
            event::POINTERCANCEL | event::GOTPOINTERCAPTURE | event::LOSTPOINTERCAPTURE
        );
    let event = host.mutate(|cx| {
        let node = target.get(cx.gc);
        let window = cx.target_window(TargetRef::Node(node));
        let event = cx.create_event(
            event_type,
            EventFlags {
                bubbles: !boundary_only,
                cancelable: !non_cancelable,
                composed: !boundary_only,
                trusted: true,
            },
            window.map(|window| cx.window_context(window)),
        );
        let related = related.map(|related| TargetRef::Node(related.get(cx.gc)));
        match payload {
            PointerPayload::Mouse => cx.set_mouse_event_data(event, window, info, related),
            PointerPayload::Pointer(pointer) => cx.set_pointer_event_data(
                event,
                window,
                info,
                related,
                pointer,
                PointerEventLists::default(),
            ),
        }
        Persistent::new(cx.gc, event)
    });
    let not_canceled = dispatch(host, &TargetRoot::Node(target.clone()), &event);
    host.perform_microtask_checkpoint();
    (not_canceled, event)
}
