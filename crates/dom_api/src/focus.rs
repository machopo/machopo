//! HTML's focus (https://html.spec.whatwg.org/#focus) on the DOM: which
//! element of a document has the focus (`dom`'s, Blink's
//! `Document::focused_element_`), `focus()`, `blur()`, `tabIndex`,
//! `document.activeElement`, `hasFocus()`, the focus events, the page
//! taking or losing the system's focus, the focus fixup and `autofocus`.
//!
//! An element can take the focus if it is focusable and being rendered:
//! one with a valid `tabindex`, an `<a>` or `<area>` with an `href` (or
//! SVG's `<a>` with one), a form control, an editing host, with a box
//! once its frame is laid out that isn't `visibility: hidden` (Blink's
//! `Element::IsFocusable`). The
//! focus events go only while the page has the system's focus, and
//! `:focus` and the like match only then (Blink's
//! `Document::SetFocusedElement`).

use dom::names::{self, NameId, event, local};
use dom::{
    EventFlags, FocusedFrameState, NodeKind, NodeRef, NodeRoot, TargetRef, TargetRoot, Window,
};
use elise::{Gc, Persistent};

use crate::interfaces::{FocusEventInit, FocusOptions};
use crate::typed::{OpFront, ScriptHost};
use crate::{ApiCx, ApiError, dispatch};

/// HTML's "rules for parsing integers": white space, a sign, then the
/// digits up to the first that isn't one (`10xyz` is 10), held to what an
/// `i32` holds. (`style_resolver`'s `hints.rs` has the same.)
#[expect(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    reason = "n is at most 2^31 before each digit, so n * 10 + 9 and -n fit an i64; \
              clamped to an i32's range before the cast"
)]
pub(crate) fn parse_integer(value: &str) -> Option<i32> {
    let value = value.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let (negative, rest) = match value.as_bytes().first() {
        Some(b'-') => (true, &value[1..]),
        Some(b'+') => (false, &value[1..]),
        _ => (false, value),
    };
    let mut any = false;
    let mut n: i64 = 0;
    for digit in rest.bytes().take_while(u8::is_ascii_digit) {
        any = true;
        n = (n * 10 + i64::from(digit - b'0')).min(i64::from(i32::MAX) + 1);
    }
    if !any {
        return None;
    }
    let n = if negative { -n } else { n };
    Some(n.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
}

fn is_html<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>, locals: &[NameId]) -> bool {
    cx.element_name(element)
        .is_some_and(|name| name.namespace == names::HTML_NAMESPACE && locals.contains(&name.local))
}

/// `element`'s `tabindex`, if it is a valid integer.
fn tabindex<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>) -> Option<i32> {
    parse_integer(
        &cx.attribute_value_by_id(element, local::TABINDEX)?
            .borrow()
            .to_str(),
    )
}

/// Whether `element` is focusable, rendering aside: a valid `tabindex`, an
/// `<a>` or `<area>` with an `href`, a form control (an input whose type
/// isn't hidden), an `<audio>` with controls, a `<details>`' summary, an iframe showing a document (HTML's navigable
/// container, Blink's `HTMLFrameOwnerElement::SupportsFocus`), an SVG
/// graphics element listening for focus events; none that
/// is a disabled form control (Blink's `SupportsFocus`,
/// `HTMLFormControlElement`'s too).
fn supports_focus<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    cx.kind(element) == NodeKind::Element
        && !cx.is_inert(element)
        && !cx.is_disabled_form_control(element)
        && (tabindex(cx, element).is_some()
            || focusable_by_default(cx, element)
            || (is_html(cx, element, &[local::DIALOG])
                && (cx.attribute_value_by_id(element, local::OPEN).is_some()
                    || cx.is_popover_open(element)))
            || cx.content_document(element).is_some()
            || cx.is_remote_frame(element)
            || has_focus_listeners(cx, element))
}

/// The elements that are `SVGGraphicsElement`s in Chrome.
const SVG_GRAPHICS: [NameId; 18] = [
    local::A,
    local::CIRCLE,
    local::DEFS,
    local::ELLIPSE,
    local::FOREIGN_OBJECT,
    local::G,
    local::IMAGE,
    local::LINE,
    local::PATH,
    local::POLYGON,
    local::POLYLINE,
    local::RECT,
    local::SVG,
    local::SWITCH,
    local::TEXT,
    local::TEXT_PATH,
    local::TSPAN,
    local::USE,
];

/// Whether `element` is an SVG graphics element with a `focus`, `blur`,
/// `focusin` or `focusout` listener: Blink lets one take the focus
/// (`SVGGraphicsElement::SupportsFocus`), though its `tabIndex` stays -1,
/// which keeps it out of sequential navigation.
fn has_focus_listeners<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    let graphics = cx.element_name(element).is_some_and(|name| {
        name.namespace == names::SVG_NAMESPACE && SVG_GRAPHICS.contains(&name.local)
    });
    graphics
        && cx
            .listeners(TargetRef::Node(element))
            .is_some_and(|listeners| {
                (0..listeners.len())
                    .filter_map(|index| listeners.get(cx.gc, index))
                    .any(|listener| {
                        [event::FOCUS, event::BLUR, event::FOCUSIN, event::FOCUSOUT]
                            .contains(&cx.listener_type(listener))
                    })
            })
}

/// Whether `element` is being rendered for focus: has a layout box (or SVG
/// client rect), isn't `visibility: hidden` (Blink's `IsFocusableStyle`) and
/// isn't in contents that are skipped.
pub(crate) fn is_rendered_for_focus<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    let svg = cx
        .qualified_name(element)
        .is_some_and(|name| name.namespace() == names::SVG_NAMESPACE);
    cx.with_layout(element, |layout| {
        (layout.element_box(cx.node_id(element)).is_some()
            || (svg && layout.svg_geometry(cx, element).client_rect.is_some()))
            && layout
                .computed_style(cx, element)
                .is_none_or(|style| style.is_visible())
            && !crate::geometry::is_in_skipped_contents(cx, layout, element)
    })
    .unwrap_or(false)
}

/// HTML's "focusable area": focusable, in the document a frame shows, and
/// being rendered: it has a box (its frame laid out first) that isn't
/// `visibility: hidden` (Blink's `IsFocusableStyle`). An SVG element has
/// no CSS box; one that is rendered and not in a hidden container
/// (`<defs>`) has a client rect.
pub(crate) fn is_focusable_area<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    supports_focus(cx, element) && is_rendered_for_focus(cx, element)
}

/// Whether `element` is a sequentially focusable area (reachable by `Tab` /
/// dialog default focus delegation): a focusable area whose `tabindex` is
/// non-negative (or absent on a default-focusable element or iframe).
pub(crate) fn is_sequentially_focusable_area<'gc>(
    cx: &ApiCx<'_, 'gc>,
    element: NodeRef<'gc>,
) -> bool {
    if !is_focusable_area(cx, element) {
        return false;
    }
    match tabindex(cx, element) {
        Some(index) => index >= 0,
        None => {
            focusable_by_default(cx, element)
                || cx.content_document(element).is_some()
                || cx.is_remote_frame(element)
        }
    }
}

/// A trusted focus event of `event_type` at `target` (HTML's "fire a focus
/// event"): `focus` and `blur` don't bubble, `focusin` and `focusout` (and
/// the legacy `DOMFocusIn` and `DOMFocusOut`, which Chrome still fires) do;
/// composed, its `view` the window, its `relatedTarget` the element taking
/// or losing the focus. Then a microtask checkpoint.
fn fire_focus_event<H: ScriptHost>(
    host: &mut H,
    event_type: NameId,
    target: &TargetRoot,
    related: Option<&NodeRoot>,
) {
    let bubbles = matches!(
        event_type,
        event::FOCUSIN | event::FOCUSOUT | event::DOM_FOCUS_IN | event::DOM_FOCUS_OUT
    );
    let event = host.mutate(|cx| {
        let window = cx.target_window(target.get(cx.gc));
        let event = cx.create_event(
            event_type,
            EventFlags {
                bubbles,
                cancelable: false,
                composed: true,
                trusted: true,
            },
            window.map(|window| cx.window_context(window)),
        );
        let related = related.map(|related| TargetRef::Node(related.get(cx.gc)));
        cx.set_focus_event_data(event, window, 0, related);
        Persistent::new(cx.gc, event)
    });
    dispatch(host, target, &event);
    host.perform_microtask_checkpoint();
}

fn focused_element<H: ScriptHost>(host: &mut H, document: &NodeRoot) -> Option<NodeRoot> {
    host.mutate(|cx| {
        cx.focused_element(document.get(cx.gc))
            .map(|element| cx.root(element))
    })
}

/// Whether `element` is `document`'s focused element.
fn has_focus_now<H: ScriptHost>(host: &mut H, document: &NodeRoot, element: &NodeRoot) -> bool {
    host.read(|cx| {
        cx.focused_element(document.get(cx.gc))
            .is_some_and(|focused| Gc::ptr_eq(focused, element.get(cx.gc)))
    })
}

fn same<H: ScriptHost>(host: &mut H, a: Option<&NodeRoot>, b: Option<&NodeRoot>) -> bool {
    host.read(|cx| match (a, b) {
        (Some(a), Some(b)) => Gc::ptr_eq(a.get(cx.gc), b.get(cx.gc)),
        (None, None) => true,
        _ => false,
    })
}

/// What an element taking the focus does to the selection (Blink's
/// `SelectionBehaviorOnFocus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelectionOnFocus {
    /// An editing host takes it to its start unless it is already in it
    /// (`kRestore`).
    Restore,
    /// It stays (`kNone`): the selection gave it the focus.
    Keep,
}

/// HTML's focusing steps for `element` in `document` (none: its viewport;
/// an iframe with a child frame: the child frame's viewport), as Blink's
/// `FocusController::SetFocusedElement`: if the focused frame is another
/// document's, it changes first (`change_focused_frame`); then
/// `document`'s focused element changes (`set_focused_element`). Whether
/// `element` (or its child frame's viewport) has the focus at the end.
/// `visible`: whether it shows a ring (none: as the window says).
pub(crate) fn focusing_steps<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    element: Option<&NodeRoot>,
    visible: Option<bool>,
) -> bool {
    focusing_steps_with(host, document, element, visible, SelectionOnFocus::Restore)
}

/// `focusing_steps`, the selection as `selection` says.
pub(crate) fn focusing_steps_with<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    element: Option<&NodeRoot>,
    visible: Option<bool>,
    selection: SelectionOnFocus,
) -> bool {
    // HTML's: a navigable container's focus target is its content
    // navigable's document.
    let child = element.and_then(|element| {
        host.read(|cx| {
            cx.content_document(element.get(cx.gc))
                .map(|child| cx.root(child))
        })
    });
    if let Some(child) = child {
        return focusing_steps_with(host, &child, None, visible, selection);
    }
    if let Some(element) = element
        && host.read(|cx| cx.is_remote_frame(element.get(cx.gc)))
    {
        let top = host.read(|cx| cx.root(cx.top_document(document.get(cx.gc))));
        set_focused_frame_remote(host, &top, element);
        host.with_frames(|frames, dom| frames.focus_remote_frame(dom, element));
        return true;
    }
    let top = host.read(|cx| cx.root(cx.top_document(document.get(cx.gc))));
    apply_focused_frame_local(host, &top, document, true);
    set_focused_element(host, document, element, visible, selection)
}

/// Who calls `window.focus()` or `window.close()`: no argument of script's
/// (the member takes none), but the incumbent realm's window as the call
/// starts, which taking an argument is when a front end can still find it.
/// What script passes is ignored, as any argument past a member's last is.
pub struct FocusCaller;

/// `FocusCaller` in the call: the incumbent realm's window, if it is one.
pub struct Caller<'gc>(pub(crate) Option<Gc<'gc, Window>>);

impl crate::typed::ArgType for FocusCaller {
    const DESC: crate::declare::TypeDesc = crate::declare::TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: crate::typed::FrontTypes> = ();
    type Param<'a, 'gc, T: crate::typed::FrontTypes + 'a> = Caller<'gc>;

    fn take<F: crate::typed::Front>(front: &mut F, _: usize) -> Option<()> {
        front.prepare_incumbent_window();
        Some(())
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        (): &'a (),
        _: usize,
    ) -> Result<Caller<'gc>, ApiError> {
        Ok(Caller(
            op.incumbent_context(cx)
                .and_then(|context| cx.context_document_id(context))
                .and_then(|document| cx.node_by_id(document))
                .and_then(|document| cx.window_of(document)),
        ))
    }
}

impl<'gc> crate::typed::Root<'gc> for Caller<'gc> {
    type Rooted = Option<Persistent<Window>>;

    fn root(self, cx: &ApiCx<'_, 'gc>) -> Option<Persistent<Window>> {
        self.0.map(|window| Persistent::new(cx.gc, window))
    }
}

/// `window.focus()` (HTML's focusing steps for its navigable): its
/// document's frame the focused one of its tree, its focused element kept
/// (Chrome's `FocusController::FocusDocumentView`); nothing without a
/// browsing context. A top-level one's tab comes to the front if `caller`
/// (the incumbent realm's window) is the window that opened it (Blink's
/// `DOMWindow::focus`: "allow focus if the request is coming from our
/// opener window"), as a window of another process's does.
pub(crate) fn window_focus<H: ScriptHost>(
    host: &mut H,
    this: Persistent<Window>,
    caller: Option<Persistent<Window>>,
) -> Result<(), ApiError> {
    host.mutate(|cx| {
        let this = this.get(cx.gc);
        let document = cx.window_document(this);
        let by_opener = caller.as_ref().is_some_and(|caller| {
            let caller = caller.get(cx.gc);
            !Gc::ptr_eq(caller, this)
                && cx
                    .window_opener(this)
                    .is_some_and(|opener| opener.ptr_eq(caller.into()))
        });
        if by_opener
            && !cx.is_discarded(document)
            && cx.frame_owner(document).is_none()
            && cx.window_remote_parent(this).is_none()
        {
            cx.request_navigation(document, dom::FrameNavigation::Focus);
        }
    });
    let frames = host.read(|cx| {
        let document = cx.window_document(this.get(cx.gc));
        if cx.is_discarded(document) {
            return None;
        }
        let top = cx.top_document(document);
        Some((cx.root(top), cx.root(document)))
    });
    let Some((top, new)) = frames else {
        return Ok(());
    };
    apply_focused_frame_local(host, &top, &new, true);
    Ok(())
}

/// Silently initializes `top`'s focused frame state to `Local(document)`
/// without firing transition events (used when committing a freshly created
/// document whose local root already knows its initial focus state).
pub fn init_focused_frame_local<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    top: NodeRef<'gc>,
    document: NodeRef<'gc>,
) {
    let mut current = cx.frame_owner(document);
    while let Some(owner) = current {
        let parent_doc = cx.document_of(owner);
        cx.set_focused_element(parent_doc, Some(owner), false);
        current = cx.frame_owner(parent_doc);
    }
    cx.set_focused_frame(top, document);
}

/// Silently initializes `top`'s focused frame state to `Remote(owner)` without
/// firing transition events.
pub fn init_focused_frame_remote<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    top: NodeRef<'gc>,
    owner: NodeRef<'gc>,
) {
    let owner_doc = cx.document_of(owner);
    cx.set_focused_element(owner_doc, Some(owner), false);
    let mut current = cx.frame_owner(owner_doc);
    while let Some(ancestor) = current {
        let parent_doc = cx.document_of(ancestor);
        cx.set_focused_element(parent_doc, Some(ancestor), false);
        current = cx.frame_owner(parent_doc);
    }
    cx.set_focused_frame_remote(top, owner);
}

/// Silently initializes `top`'s focused frame state to `Elsewhere` without
/// firing transition events.
pub fn init_focused_frame_elsewhere<'gc>(cx: &dom::Cx<'_, 'gc>, top: NodeRef<'gc>) {
    cx.set_focused_frame_elsewhere(top);
}

/// Updates `top`'s focused frame state to `Local(document)` as directed by the
/// browser (`RendererMsg::SetFocusedFrame`), without echoing `DidFocusFrame`.
pub fn set_focused_frame_local<H: ScriptHost>(host: &mut H, top: &NodeRoot, document: &NodeRoot) {
    apply_focused_frame_local(host, top, document, false);
}

/// Updates `top`'s focused frame state to `Remote(owner)` (the tab's focused
/// frame lives inside the remote `<iframe>` element `owner`): blurs any local
/// focused element and window in `top`, silently updates ancestor `<iframe>`
/// `focused_element` pointers so `activeElement` and `:focus-within` follow
/// `owner`, and does not fire focus events on `owner`.
pub fn set_focused_frame_remote<H: ScriptHost>(host: &mut H, top: &NodeRoot, owner: &NodeRoot) {
    let old_local = host.read(|cx| match cx.focused_frame_state(top.get(cx.gc)) {
        FocusedFrameState::Remote(existing) if Gc::ptr_eq(existing, owner.get(cx.gc)) => Err(()),
        FocusedFrameState::Local(old) => Ok(Some(cx.root(old))),
        FocusedFrameState::Remote(_) | FocusedFrameState::Elsewhere => Ok(None),
    });
    let Ok(old_local) = old_local else {
        return;
    };
    if let Some(old) = &old_local
        && focused_element(host, old).is_some()
    {
        set_focused_element(host, old, None, None, SelectionOnFocus::Restore);
    }
    let old_window = host.mutate(|cx| {
        let top = top.get(cx.gc);
        clear_owner_chain(cx, top);
        let owner = owner.get(cx.gc);
        set_remote_owner_chain(cx, owner);
        cx.set_focused_frame_remote(top, owner);
        old_local.as_ref().and_then(|old| {
            cx.window_of(old.get(cx.gc))
                .filter(|&window| cx.page_focused(window))
                .map(|window| Persistent::new(cx.gc, window))
        })
    });
    if let Some(window) = old_window {
        fire_focus_event(host, event::BLUR, &TargetRoot::Window(window), None);
    }
}

/// Updates `top`'s focused frame state to `Elsewhere` (the tab's focused frame
/// is outside `top`'s local subtree): blurs any local focused element and
/// window in `top` and clears any ancestor `<iframe>` owner chain.
pub fn set_focused_frame_elsewhere<H: ScriptHost>(host: &mut H, top: &NodeRoot) {
    let old_local = host.read(|cx| match cx.focused_frame_state(top.get(cx.gc)) {
        FocusedFrameState::Elsewhere => Err(()),
        FocusedFrameState::Local(old) => Ok(Some(cx.root(old))),
        FocusedFrameState::Remote(_) => Ok(None),
    });
    let Ok(old_local) = old_local else {
        return;
    };
    if let Some(old) = &old_local
        && focused_element(host, old).is_some()
    {
        set_focused_element(host, old, None, None, SelectionOnFocus::Restore);
    }
    let old_window = host.mutate(|cx| {
        let top = top.get(cx.gc);
        clear_owner_chain(cx, top);
        cx.set_focused_frame_elsewhere(top);
        old_local.as_ref().and_then(|old| {
            cx.window_of(old.get(cx.gc))
                .filter(|&window| cx.page_focused(window))
                .map(|window| Persistent::new(cx.gc, window))
        })
    });
    if let Some(window) = old_window {
        fire_focus_event(host, event::BLUR, &TargetRoot::Window(window), None);
    }
}

/// Moves `top`'s focused frame state to `Local(new)` (Blink's
/// `FocusController::SetFocusedFrame`): blurs any previous local focused
/// element and window, updates ancestor `<iframe>` `focused_element` pointers
/// (no focus events of theirs: the page's `activeElement` is the iframe,
/// `:focus-within` goes through it), fires `window` `focus` on `new` while the
/// page has system focus, and reports `DidFocusFrame` when `notify_browser` is
/// true.
fn apply_focused_frame_local<H: ScriptHost>(
    host: &mut H,
    top: &NodeRoot,
    new: &NodeRoot,
    notify_browser: bool,
) {
    let old_local = host.read(|cx| match cx.focused_frame_state(top.get(cx.gc)) {
        FocusedFrameState::Local(old) if Gc::ptr_eq(old, new.get(cx.gc)) => Err(()),
        FocusedFrameState::Local(old) => Ok(Some(cx.root(old))),
        FocusedFrameState::Remote(_) | FocusedFrameState::Elsewhere => Ok(None),
    });
    let Ok(old_local) = old_local else {
        return;
    };
    if let Some(old) = &old_local
        && focused_element(host, old).is_some()
    {
        set_focused_element(host, old, None, None, SelectionOnFocus::Restore);
    }
    let (old_window, new_window, preserved_element) = host.mutate(|cx| {
        let (top, new) = (top.get(cx.gc), new.get(cx.gc));
        clear_owner_chain(cx, top);
        for owner in frame_owners(cx, new) {
            cx.set_focused_element(cx.document_of(owner), Some(owner), false);
        }
        cx.set_focused_frame(top, new);
        let old_window = old_local.as_ref().and_then(|old| {
            cx.window_of(old.get(cx.gc))
                .filter(|&window| cx.page_focused(window))
                .map(|window| Persistent::new(cx.gc, window))
        });
        let new_window = cx
            .window_of(new)
            .filter(|&window| cx.page_focused(window))
            .map(|window| Persistent::new(cx.gc, window));
        let preserved = (!notify_browser && new_window.is_some())
            .then(|| cx.focused_element(new).map(|el| cx.root(el)))
            .flatten();
        (old_window, new_window, preserved)
    });
    if let Some(window) = old_window {
        fire_focus_event(host, event::BLUR, &TargetRoot::Window(window), None);
    }
    if let Some(window) = new_window {
        fire_focus_event(host, event::FOCUS, &TargetRoot::Window(window), None);
        if let Some(element) = preserved_element {
            let target = TargetRoot::Node(element);
            for event_type in [event::FOCUS, event::FOCUSIN, event::DOM_FOCUS_IN] {
                fire_focus_event(host, event_type, &target, None);
            }
        }
    }
    if notify_browser {
        host.with_frames(|frames, dom| frames.did_focus_frame(dom, new));
    }
}

/// Clears the silent `focused_element` pointers on ancestor `<iframe>` elements
/// leading to `top`'s previous focused frame (local or remote).
fn clear_owner_chain<'gc>(cx: &ApiCx<'_, 'gc>, top: NodeRef<'gc>) {
    let owners = match cx.focused_frame_state(top) {
        FocusedFrameState::Local(old) => frame_owners(cx, old),
        FocusedFrameState::Remote(owner) => {
            let mut owners = vec![owner];
            owners.extend(frame_owners(cx, cx.document_of(owner)));
            owners
        }
        FocusedFrameState::Elsewhere => return,
    };
    for owner in owners {
        let document = cx.document_of(owner);
        if cx
            .focused_element(document)
            .is_some_and(|focused| Gc::ptr_eq(focused, owner))
        {
            cx.set_focused_element(document, None, false);
        }
    }
}

/// Silently marks `owner` (a remote `<iframe>`) and its ancestor `<iframe>`
/// elements as their documents' `focused_element` (`visible = false`, no focus
/// events).
fn set_remote_owner_chain<'gc>(cx: &ApiCx<'_, 'gc>, owner: NodeRef<'gc>) {
    cx.set_focused_element(cx.document_of(owner), Some(owner), false);
    for ancestor in frame_owners(cx, cx.document_of(owner)) {
        cx.set_focused_element(cx.document_of(ancestor), Some(ancestor), false);
    }
}

/// The iframes leading to `document`, its own first, up to the top-level
/// document's.
fn frame_owners<'gc>(cx: &ApiCx<'_, 'gc>, document: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
    std::iter::successors(cx.frame_owner(document), |&owner| {
        cx.frame_owner(cx.document_of(owner))
    })
    .collect()
}

/// `document`'s focused element becomes `element` (none: its viewport),
/// as Blink's `Document::SetFocusedElement`: if the page has the system's
/// focus, the old one gets `blur`, `focusout` and `DOMFocusOut`, the new
/// one `focus`, `focusin` and `DOMFocusIn`, each with the other as
/// `relatedTarget`. A listener that moves the focus meanwhile wins: the
/// old one's events go on without a `relatedTarget`, the new one's stop,
/// and it doesn't take the focus. Whether `element` has the focus at the
/// end. `visible`: whether it shows a ring (none: as the window says). An
/// editing host taking it moves the selection as `selection` says, before
/// its `focus`, which sees the selection in it.
fn set_focused_element<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    element: Option<&NodeRoot>,
    visible: Option<bool>,
    selection: SelectionOnFocus,
) -> bool {
    let old = focused_element(host, document);
    if same(host, old.as_ref(), element) {
        return true;
    }
    let (focused, visible) = host.read(|cx| {
        let window = cx.window_of(document.get(cx.gc));
        (
            window.is_some_and(|window| cx.page_focused(window)),
            visible.unwrap_or_else(|| window.is_none_or(|window| cx.focus_visible(window))),
        )
    });
    let mut element = element;
    if let Some(old) = &old {
        // HTML's focus update steps: a text control commits the user's
        // Finalize any active IME composition before committing the control's
        // change (`change`) and resetting single-line `<input>` horizontal
        // inner-editor scroll back to the start so its beginning (and any
        // `text-overflow: ellipsis`) shows while unfocused.
        crate::editing::finalize_composition(host, old);
        crate::editing::commit(host, old);
        crate::editing::did_blur(host, old);
        crate::controls::did_blur(host, old);
        crate::menu_list::hide_popup(host, old);
        crate::list_box::did_blur(host, old);
        host.mutate(|cx| cx.set_focused_element(document.get(cx.gc), None, false));
        if focused {
            let target = TargetRoot::Node(old.clone());
            for event_type in [event::BLUR, event::FOCUSOUT, event::DOM_FOCUS_OUT] {
                fire_focus_event(host, event_type, &target, element);
                if focused_element(host, document).is_some() {
                    element = None;
                }
            }
            if element.is_none() {
                return false;
            }
        }
    }
    let Some(element) = element else {
        return true;
    };
    // A listener may have taken it out of the document.
    let still = host.read(|cx| {
        let node = element.get(cx.gc);
        cx.is_connected(node) && Gc::ptr_eq(cx.document_of(node), document.get(cx.gc))
    });
    if !still {
        return false;
    }
    host.mutate(|cx| {
        cx.set_focused_element(document.get(cx.gc), Some(element.get(cx.gc)), visible);
        cx.set_sequential_focus_starting_point(document.get(cx.gc), None);
        if selection == SelectionOnFocus::Restore {
            crate::selection::focused(cx, element.get(cx.gc));
        }
    });
    if focused {
        let target = TargetRoot::Node(element.clone());
        for event_type in [event::FOCUS, event::FOCUSIN, event::DOM_FOCUS_IN] {
            fire_focus_event(host, event_type, &target, old.as_ref());
            if !has_focus_now(host, document, element) {
                return false;
            }
        }
    }
    true
}

/// `host`, an editing host the Selection API just put `document`'s
/// selection in (`selection::FocusHost`), takes the focus as Blink's
/// `FrameSelection::SetFocusedNodeIfNeeded` gives it: if it can (one not
/// rendered leaves the focus where it is: Blink's selection there is
/// none); the selection stays as it is, and nothing scrolls.
pub(crate) fn focus_selected_editing_host<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    element: &NodeRoot,
) {
    if !host.mutate(|cx| is_focusable_area(cx, element.get(cx.gc))) {
        return;
    }
    focusing_steps_with(host, document, Some(element), None, SelectionOnFocus::Keep);
}

/// `focus(options)`: an element that can have the focus takes it; one
/// that has it already does nothing, with no layout (Blink returns first:
/// a page calling `focus()` after each change would lay out each time).
/// `focusVisible` decides its ring when given. Unless `preventScroll`, it
/// is scrolled into view as Blink's `Element::UpdateSelectionOnFocus`
/// does, centered if none of it is in view, to its nearer edge if part of
/// it is (`CenterIfNeeded`): a text control or an editing host where its
/// caret now is (Blink's `FrameSelection::RevealSelection`: a tall editor
/// isn't scrolled to its edge), anything else its box.
pub(crate) fn focus<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    options: FocusOptions,
) -> Result<(), ApiError> {
    let is_already = |host: &mut H, node: &NodeRoot| {
        host.read(|cx| {
            let el = node.get(cx.gc);
            let doc = cx.document_of(el);
            cx.is_focused_frame_document(doc)
                && cx
                    .focused_element(doc)
                    .is_some_and(|focused| Gc::ptr_eq(focused, el))
        })
    };
    if is_already(host, &this) {
        return Ok(());
    }
    // HTML's `<label>` focus delegation (Blink's `HTMLLabelElement::Focus`):
    // when a label itself isn't focusable (including when it is inert),
    // `label.focus()` forwards to its associated control if focusable.
    let target = host.mutate(|cx| {
        let el = this.get(cx.gc);
        if is_focusable_area(cx, el) {
            return Some(this.clone());
        }
        if is_html(cx, el, &[local::LABEL])
            && let Some(control) = cx.label_control(el)
            && is_focusable_area(cx, control)
        {
            return Some(cx.root(control));
        }
        None
    });
    let Some(target) = target else {
        return Ok(());
    };
    if is_already(host, &target) {
        return Ok(());
    }
    let document = host.mutate(|cx| cx.root(cx.document_of(target.get(cx.gc))));
    if !focusing_steps(host, &document, Some(&target), options.focusVisible)
        || options.preventScroll
    {
        return Ok(());
    }
    scroll_focused_into_view(host, &document, &target);
    Ok(())
}

/// Focuses `element` (unless it is already the active element in the focused
/// frame) and scrolls it or its caret into view with `CenterIfNeeded` for
/// interactive constraint validation (Blink's `ShowValidationMessage`).
pub(crate) fn focus_and_scroll_into_view<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    element: &NodeRoot,
) {
    let already_focused = host.read(|cx| {
        let doc = document.get(cx.gc);
        cx.is_focused_frame_document(doc)
            && cx
                .focused_element(doc)
                .is_some_and(|focused| Gc::ptr_eq(focused, element.get(cx.gc)))
    });
    if !already_focused && !focusing_steps(host, document, Some(element), None) {
        return;
    }
    scroll_focused_into_view(host, document, element);
}

fn scroll_focused_into_view<H: ScriptHost>(host: &mut H, document: &NodeRoot, element: &NodeRoot) {
    let params = gfx::ScrollIntoViewParams {
        block: gfx::ScrollAlignment::CenterIfNeeded,
        inline: gfx::ScrollAlignment::CenterIfNeeded,
        nearest_only: false,
        behavior: gfx::ScrollBehaviorOption::Instant,
    };
    host.mutate(|cx| {
        let (element, document) = (element.get(cx.gc), document.get(cx.gc));
        let reveals_caret =
            crate::editing::is_text_field(cx, element) || cx.is_editing_host(element);
        cx.with_layout(element, |layout| {
            // Without a caret there (a selection not collapsed), its box.
            if !(reveals_caret && layout.scroll_caret_into_view(cx, document, params)) {
                layout.scroll_into_view(cx, element, params);
            }
        });
    });
}

/// `blur()`: HTML's unfocusing steps: if it is its document's focused
/// element, or that is in its shadow tree, the viewport takes the focus
/// (Blink's `Element::blur`).
pub(crate) fn blur<H: ScriptHost>(host: &mut H, this: NodeRoot) -> Result<(), ApiError> {
    let document = host.mutate(|cx| {
        let this = this.get(cx.gc);
        let document = cx.document_of(this);
        cx.focused_element(document)
            .is_some_and(|focused| Gc::ptr_eq(cx.retarget(focused, Some(this)), this))
            .then(|| cx.root(document))
    });
    if let Some(document) = document {
        focusing_steps(host, &document, None, None);
    }
    Ok(())
}

/// `tabIndex`: the `tabindex` attribute's value if it is a valid integer,
/// or else 0 for the elements HTML makes focusable by default (`<a>`,
/// `<area>`, the form controls, `<iframe>`...), -1 for the others.
pub(crate) fn tab_index<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<i32, ApiError> {
    if let Some(value) = tabindex(cx, this) {
        return Ok(value);
    }
    let default = is_html(
        cx,
        this,
        &[
            local::A,
            local::AREA,
            local::BUTTON,
            local::FRAME,
            local::IFRAME,
            local::INPUT,
            local::OBJECT,
            local::SELECT,
            local::TEXTAREA,
        ],
    ) || cx.qualified_name(this) == Some(dom::QualifiedName::svg(local::A))
        || cx.has_media_controls(this)
        || cx.details_of_summary(this).is_some();
    Ok(if default { 0 } else { -1 })
}

pub(crate) fn set_tab_index<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: i32,
) -> Result<(), ApiError> {
    cx.set_attribute(this, "tabindex", &value.to_string());
    Ok(())
}

/// `document.activeElement`: its focused element; without one its body,
/// or its root element, or null.
pub(crate) fn active_element<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    // Retargeted against the document (DocumentOrShadowRoot's): one in a
    // shadow tree is its host here.
    Ok(cx
        .focused_element(this)
        .map(|focused| cx.retarget(focused, Some(this)))
        .or_else(|| crate::geometry::body(cx, this))
        .or_else(|| crate::geometry::document_element(cx, this)))
}

/// `document.hasFocus()`: the page has the system's focus and the document
/// is the focused frame's or one around it (including remote descendants).
pub(crate) fn has_focus<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<bool, ApiError> {
    Ok(cx
        .window_of(this)
        .is_some_and(|window| cx.page_focused(window))
        && cx.document_in_focus_chain(this))
}

/// `new FocusEvent(type, eventInitDict)`, its init's `view` a window or
/// null and its `relatedTarget` an event target or null.
pub(crate) fn construct_focus_event<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    event_type: &str,
    init: &FocusEventInit<O::Node>,
) -> Result<Gc<'gc, dom::Event>, ApiError> {
    let event = cx.create_event(
        names::intern(event_type),
        EventFlags {
            bubbles: init.bubbles,
            cancelable: init.cancelable,
            composed: init.composed,
            trusted: false,
        },
        op.current_context(cx),
    );
    let view = crate::ui_event::init_view(op, cx, &init.view);
    let related = crate::ui_event::related_target_of(op, cx, &init.relatedTarget);
    cx.set_focus_event_data(event, view, init.detail, related);
    Ok(event)
}

pub(crate) fn focus_related_target<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::Event>,
) -> Result<Option<TargetRef<'gc>>, ApiError> {
    Ok(cx
        .focus_event_data(this)
        .and_then(|data| cx.focus_related_target(data))
        .map(|related| crate::ui_event::retargeted_related(cx, this, related)))
}

/// The page took or lost the system's focus (the browser's `SetFocus`,
/// Blink's `FocusController::SetFocused`), `window` its top-level frame's:
/// the page knows, and `window`'s frame tree follows
/// (`page_focus_changed`). Nothing if it was already so, or for a window
/// of no page. A page with more than one frame tree here (local roots)
/// changes the page itself and tells each tree.
pub fn set_page_focused<H: ScriptHost>(host: &mut H, window: &Persistent<Window>, focused: bool) {
    let changed = host.mutate(|cx| {
        cx.document_page(cx.window_document(window.get(cx.gc)))
            .is_some_and(|page| cx.set_page_is_focused(page, focused))
    });
    if changed {
        page_focus_changed(host, window, focused);
    }
}

/// `window`'s (a top-level frame's) page took or lost the system's focus
/// (the page knows already): the focus states of its frame tree's
/// documents follow, and the focused frame's focused element and window
/// get `blur` and `focusout`, or `focus` and `focusin` (the window's first
/// when taking it, last when losing it).
pub fn page_focus_changed<H: ScriptHost>(host: &mut H, window: &Persistent<Window>, focused: bool) {
    let frame = host.mutate(|cx| {
        let top = cx.window_document(window.get(cx.gc));
        // Every document of the frame tree's: what their focus states go
        // by.
        for document in crate::documents_in_tree_order(cx, top) {
            if let Some(window) = cx.window_of(document) {
                cx.page_focus_changed(window, focused);
            }
        }
        let FocusedFrameState::Local(frame) = cx.focused_frame_state(top) else {
            return None;
        };
        let window = cx.window_of(frame)?;
        Some((
            Persistent::new(cx.gc, window),
            cx.focused_element(frame).map(|element| cx.root(element)),
        ))
    });
    let Some((window, element)) = frame else {
        return;
    };
    let window_target = TargetRoot::Window(window);
    let target = element.map(TargetRoot::Node);
    if focused {
        fire_focus_event(host, event::FOCUS, &window_target, None);
        if let Some(target) = &target {
            for event_type in [event::FOCUS, event::FOCUSIN, event::DOM_FOCUS_IN] {
                fire_focus_event(host, event_type, target, None);
            }
        }
    } else {
        if let Some(target) = &target {
            for event_type in [event::BLUR, event::FOCUSOUT, event::DOM_FOCUS_OUT] {
                fire_focus_event(host, event_type, target, None);
            }
        }
        fire_focus_event(host, event::BLUR, &window_target, None);
    }
}

/// HTML's focus fixup at the rendering update: if `document`'s focused
/// element can't have the focus any more (no `tabindex`, no box), its
/// viewport takes it, with `blur` and `focusout` (as Chrome). (One taken
/// out of the document lost it at once, with no events: `dom`'s
/// removing steps.)
pub fn focus_fixup<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    let Some(element) = focused_element(host, document) else {
        return;
    };
    let keep = host.mutate(|cx| {
        let el = element.get(cx.gc);
        if is_focusable_area(cx, el) {
            return true;
        }
        // An open non-inert `<dialog>` focused by the dialog focusing steps
        // stays focused as long as it remains rendered (HTML §4.11.4.1).
        if is_html(cx, el, &[local::DIALOG])
            && !cx.is_inert(el)
            && (cx.attribute_value_by_id(el, local::OPEN).is_some() || cx.is_popover_open(el))
            && is_rendered_for_focus(cx, el)
        {
            return true;
        }
        // HTML's focus fixup does not blur an `<iframe>` whose child frame
        // currently holds focus merely because the `<iframe>` became `inert`
        // (inertness does not cross into child documents); losing its box or
        // visibility still triggers fixup.
        let is_frame_owner = cx.content_document(el).is_some() || cx.is_remote_frame(el);
        is_frame_owner && is_rendered_for_focus(cx, el)
    });
    if keep {
        return;
    }
    focusing_steps(host, document, None, None);
}

/// HTML's "autofocus" steps for `element`, which has the attribute and
/// became connected (`dom` records it): one in a fully active
/// top-level document, or a child frame's of the same origin, becomes a
/// candidate of the top-level document's, until its autofocus has run;
/// not one in a document sandboxed without `allow-scripts` (the sandboxed
/// automatic features flag).
pub(crate) fn autofocus_inserted<H: ScriptHost>(host: &mut H, element: dom::NodeId) {
    host.mutate(|cx| {
        let Some(element) = cx.node_by_id(element) else {
            return;
        };
        let document = cx.document_of(element);
        // HTML §6.6.6: autofocus candidates inside a `<dialog>` or `[popover]`
        // are handled by the dialog / popover focusing steps, not document
        // autofocus flushing.
        if has_ancestor_dialog_or_popover(cx, element) {
            return;
        }
        if !cx.is_connected(element)
            || !crate::history::is_fully_active(cx, document)
            || crate::frame::document_sandbox(cx, document)
                .contains(protocol::sandbox::SandboxFlags::AUTOMATIC_FEATURES)
        {
            return;
        }
        let top = cx.top_document(document);
        if cx.autofocus_processed(top)
            || (!Gc::ptr_eq(top, document) && !crate::frame::same_origin(cx, document, top))
        {
            return;
        }
        cx.add_autofocus_candidate(top, element);
    });
}

/// HTML's "flush autofocus candidates" of `top`, a top-level document, at
/// its rendering update: unless something has the focus already, the
/// first candidate still in a fully active document that can have the
/// focus takes it; then its autofocus has run.
pub fn flush_autofocus_candidates<H: ScriptHost>(host: &mut H, top: &NodeRoot) {
    let candidates = host.mutate(|cx| {
        let top = top.get(cx.gc);
        if !cx.has_autofocus_candidates(top) {
            return Vec::new();
        }
        // Something else has the focus (or this local root is not the focused
        // frame): autofocus is over.
        match cx.focused_frame_state(top) {
            FocusedFrameState::Local(frame) if cx.focused_element(frame).is_none() => {}
            _ => {
                cx.set_autofocus_processed(top);
                return Vec::new();
            }
        }
        cx.take_autofocus_candidates(top)
    });
    for candidate in candidates {
        let target = host.mutate(|cx| {
            let candidate = cx.node_by_id(candidate)?;
            if has_ancestor_dialog_or_popover(cx, candidate) {
                return None;
            }
            let document = cx.document_of(candidate);
            (cx.is_connected(candidate)
                && crate::history::is_fully_active(cx, document)
                && is_focusable_area(cx, candidate))
            .then(|| (cx.root(document), cx.root(candidate)))
        });
        let Some((document, candidate)) = target else {
            continue;
        };
        host.mutate(|cx| cx.set_autofocus_processed(top.get(cx.gc)));
        focusing_steps(host, &document, Some(&candidate), None);
        return;
    }
}

fn has_ancestor_dialog_or_popover<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    std::iter::successors(Some(element), |&node| cx.parent(node)).any(|node| {
        is_html(cx, node, &[local::DIALOG]) || cx.popover_state(node) != dom::PopoverState::None
    })
}

/// Whether `element` is focusable and in sequential navigation without a
/// `tabindex`: an `<a>` or `<area>` with a link, or SVG's `<a>` with one
/// (Blink's `SVGAElement::SupportsFocus`), a form control (an input whose
/// type isn't hidden), an editing host (whose `tabIndex` is -1 all the
/// same, as HTML and Chrome have it).
fn focusable_by_default<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    crate::hyperlink::is_hyperlink(cx, element)
        || is_html(
            cx,
            element,
            &[local::BUTTON, local::SELECT, local::TEXTAREA],
        )
        || cx
            .input_kind(element)
            .is_some_and(|kind| kind != dom::InputKind::Hidden)
        || cx.is_editing_host(element)
        || cx.has_media_controls(element)
        || cx.details_of_summary(element).is_some()
}

/// `document`'s sequential focus navigation order (HTML's, Blink's
/// `FocusNavigation`): its elements with a positive `tabindex` by it
/// (tree order within each), then those with 0 or focusable by default,
/// in tree order; none with a negative one. An iframe showing a document
/// (0 without a `tabindex`) stands for that document's order (Blink's
/// `FocusNavigation` scopes).
/// Outcome of advancing sequential focus navigation (`Tab` / `Shift+Tab`)
/// within a local root's document tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvanceOutcome {
    /// Focus landed on a local element in this local root.
    Landed,
    /// Traversal reached a visible remote `<iframe>` element (`owner`): the
    /// browser should continue traversal into that child OOPIF. The focused
    /// element has been blurred first (Blink's `ClearFocusedElement()`), so
    /// that what is typed before the focus lands there goes to no element;
    /// an empty or crashed OOPIF it comes back from focuses the next one.
    RemoteFrame(dom::NodeId),
    /// Traversal ran past the end (or start, if `reverse`) of this local root
    /// without finding a focusable element or remote `<iframe>`; in a child
    /// frame's local root the focused element has been blurred, as for
    /// `RemoteFrame`.
    Exited,
}

fn is_externally_invoked_popover<'gc>(cx: &ApiCx<'_, 'gc>, popover: NodeRef<'gc>) -> bool {
    let Some(invoker) = cx.popover_invoker(popover) else {
        return false;
    };
    cx.is_connected(invoker)
        && !cx.is_inert(invoker)
        && Gc::ptr_eq(cx.document_of(invoker), cx.document_of(popover))
        && !crate::dialog::is_flat_tree_inclusive_descendant(cx, invoker, popover)
}

fn contains_in_flat_or_shadow_tree<'gc>(
    cx: &ApiCx<'_, 'gc>,
    ancestor: NodeRef<'gc>,
    target: NodeRef<'gc>,
) -> bool {
    crate::dialog::is_flat_tree_inclusive_descendant(cx, target, ancestor)
        || crate::dialog::is_shadow_including_inclusive_descendant(cx, target, ancestor)
}

fn navigation_order<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    active_iframes: &[NodeRef<'gc>],
    from: Option<NodeRef<'gc>>,
    from_is_starting_point: bool,
) -> Vec<NodeRef<'gc>> {
    let mut visited_popovers: Vec<dom::NodeId> = Vec::new();
    let roots: Vec<NodeRef<'gc>> =
        std::iter::successors(cx.first_child(document), |&node| cx.next_sibling(node)).collect();
    collect_focus_scope(
        cx,
        document,
        &roots,
        None,
        active_iframes,
        from,
        from_is_starting_point,
        &mut visited_popovers,
    )
}

/// Collects sequential focus navigation order for one focus navigation scope
/// (Document, ShadowRoot, `<slot>`, or invoker-owned open popover; HTML §6.6.3
/// / Blink's `ScopedFocusNavigation`).
#[expect(
    clippy::too_many_arguments,
    reason = "recursive focus scope traversal passes read-only traversal state alongside visited guard"
)]
fn collect_focus_scope<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    initial_nodes: &[NodeRef<'gc>],
    scope_popover: Option<NodeRef<'gc>>,
    active_iframes: &[NodeRef<'gc>],
    from: Option<NodeRef<'gc>>,
    from_is_starting_point: bool,
    visited_popovers: &mut Vec<dom::NodeId>,
) -> Vec<NodeRef<'gc>> {
    struct Entry<'gc> {
        sort_index: i32,
        element: NodeRef<'gc>,
        include_self: bool,
        shadow: Option<NodeRef<'gc>>,
        is_slot: bool,
        invoked_popovers: Vec<NodeRef<'gc>>,
    }

    let modal = cx.topmost_modal_dialog(document);
    let check_popovers = cx.has_seen_top_layer();
    let mut entries: Vec<Entry<'gc>> = Vec::new();
    let mut stack: Vec<NodeRef<'gc>> = initial_nodes.iter().copied().rev().collect();

    while let Some(node) = stack.pop() {
        let mut descend_children = true;
        if cx.kind(node) == NodeKind::Element {
            let is_scope_popover = scope_popover.is_some_and(|p| Gc::ptr_eq(p, node));
            // Skip open popovers owned by an external invoker at their DOM
            // location: they are expanded at their invoker's scope position.
            if check_popovers
                && !is_scope_popover
                && cx.is_popover_open(node)
                && is_externally_invoked_popover(cx, node)
            {
                continue;
            }

            let active_iframe = active_iframes.iter().any(|&owner| Gc::ptr_eq(owner, node));
            let inert = cx.is_inert(node);
            if inert && !active_iframe {
                if modal.is_none() && active_iframes.is_empty() {
                    continue;
                }
            } else {
                let is_from = from.is_some_and(|f| Gc::ptr_eq(f, node));
                let frame = cx.content_document(node).is_some() || cx.is_remote_frame(node);
                let shadow = cx.shadow_root(node);
                let delegates_focus = shadow
                    .and_then(|sr| cx.shadow_root_init(sr))
                    .is_some_and(|init| init.delegates_focus);
                let is_slot = cx.is_slot(node) && cx.containing_shadow_root(node).is_some();

                let raw_tabindex = tabindex(cx, node);
                let negative_tabindex = raw_tabindex.is_some_and(|i| i < 0);

                let mut invoked_popovers = if check_popovers {
                    cx.popovers_invoked_by(document, node)
                        .into_iter()
                        .filter(|&pop| {
                            !visited_popovers.contains(&cx.node_id(pop))
                                && !cx.is_inert(pop)
                                && !crate::dialog::is_flat_tree_inclusive_descendant(cx, node, pop)
                        })
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                };

                // If an invoker has negative tabindex, only expand its owned
                // popover when `from` currently sits inside that popover so
                // Tab / Shift+Tab can exit cleanly.
                if negative_tabindex {
                    invoked_popovers.retain(|&pop| {
                        from.is_some_and(|f| contains_in_flat_or_shadow_tree(cx, pop, f))
                    });
                }

                // Shadow host with negative tabindex skips its shadow tree
                // unless `from` is currently inside that shadow tree.
                let expand_shadow = shadow.filter(|&sr| {
                    !negative_tabindex
                        || from.is_some_and(|f| contains_in_flat_or_shadow_tree(cx, sr, f))
                });

                let sort_index = raw_tabindex.filter(|&i| i >= 0).unwrap_or(0);
                let seq_focusable = !inert
                    && !negative_tabindex
                    && !delegates_focus
                    && (raw_tabindex.is_some() || frame || focusable_by_default(cx, node));
                let include_from = is_from
                    && (from_is_starting_point
                        || scope_popover.is_some()
                        || !invoked_popovers.is_empty()
                        || expand_shadow.is_some());
                let include_self = seq_focusable || include_from || (frame && active_iframe);

                if include_self
                    || expand_shadow.is_some()
                    || is_slot
                    || !invoked_popovers.is_empty()
                {
                    entries.push(Entry {
                        sort_index,
                        element: node,
                        include_self,
                        shadow: expand_shadow,
                        is_slot,
                        invoked_popovers,
                    });
                }

                // Shadow hosts' light children are visited through `<slot>`s
                // inside their shadow root; `<slot>` children are visited in
                // the slot's own scope; iframes do not walk fallback markup.
                if shadow.is_some() || is_slot || frame {
                    descend_children = false;
                }
            }
        }
        if !descend_children {
            continue;
        }
        let first = stack.len();
        stack.extend(std::iter::successors(cx.first_child(node), |&child| {
            cx.next_sibling(child)
        }));
        stack[first..].reverse();
    }

    // Stable: tree order within each `tabindex`; 0 goes last.
    entries.sort_by_key(|entry| {
        if entry.sort_index == 0 {
            i32::MAX
        } else {
            entry.sort_index
        }
    });

    let mut order = Vec::new();
    for entry in entries {
        if let Some(child_doc) = cx.content_document(entry.element) {
            order.extend(navigation_order(
                cx,
                child_doc,
                active_iframes,
                from,
                from_is_starting_point,
            ));
        } else if entry.include_self {
            order.push(entry.element);
        }

        // Invoked popovers come immediately after their invoker before any
        // shadow-tree descendants of that invoker (HTML §6.6.3).
        for pop in entry.invoked_popovers {
            let pop_id = cx.node_id(pop);
            if visited_popovers.contains(&pop_id) {
                continue;
            }
            visited_popovers.push(pop_id);
            order.extend(collect_focus_scope(
                cx,
                document,
                &[pop],
                Some(pop),
                active_iframes,
                from,
                from_is_starting_point,
                visited_popovers,
            ));
        }

        if let Some(sr) = entry.shadow {
            let sr_children: Vec<NodeRef<'gc>> =
                std::iter::successors(cx.first_child(sr), |&c| cx.next_sibling(c)).collect();
            order.extend(collect_focus_scope(
                cx,
                document,
                &sr_children,
                None,
                active_iframes,
                from,
                from_is_starting_point,
                visited_popovers,
            ));
        }

        if entry.is_slot {
            let assigned = cx.assigned_nodes(entry.element);
            let slot_nodes = if assigned.is_empty() {
                std::iter::successors(cx.first_child(entry.element), |&c| cx.next_sibling(c))
                    .collect()
            } else {
                assigned
            };
            order.extend(collect_focus_scope(
                cx,
                document,
                &slot_nodes,
                None,
                active_iframes,
                from,
                from_is_starting_point,
                visited_popovers,
            ));
        }
    }
    order
}

/// HTML's sequential focus navigation through the frames of `document`'s
/// tree (Tab, Shift+Tab if `reverse`; Blink's `FocusController::
/// AdvanceFocus`): from the focused frame's focused element (with none, or
/// one not in the order, the start, the end if `reverse`), the next
/// element in the top-level document's order that can take the focus
/// takes it, in its document, shown with a ring; or reports a visible remote
/// `<iframe>` to hand off to, or exits the local root.
pub(crate) fn sequential_navigation<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    reverse: bool,
) -> AdvanceOutcome {
    let (top, from, from_is_starting_point) = host.read(|cx| {
        let top = cx.top_document(document.get(cx.gc));
        let (from, is_starting_point) = match cx.focused_frame_state(top) {
            FocusedFrameState::Local(frame) => {
                if let Some(focused) = cx.focused_element(frame) {
                    (Some(cx.root(focused)), false)
                } else {
                    let start = cx
                        .sequential_focus_starting_point(frame)
                        .filter(|&node| {
                            cx.is_connected(node) && Gc::ptr_eq(cx.document_of(node), frame)
                        })
                        .map(|node| cx.root(node));
                    let has_start = start.is_some();
                    (start, has_start)
                }
            }
            FocusedFrameState::Remote(_) | FocusedFrameState::Elsewhere => (None, false),
        };
        (cx.root(top), from, is_starting_point)
    });
    advance(host, &top, from.as_ref(), from_is_starting_point, reverse)
}

/// `SetInitialFocus` / `AdvanceFocus(Parent)` (Blink's
/// `WebViewImpl::SetInitialFocus`): Tab from the browser's toolbar or a parent
/// frame enters `document`'s local root from its start (or end if `reverse`).
pub fn advance_focus_from_parent<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    reverse: bool,
) -> AdvanceOutcome {
    let top = host.read(|cx| cx.root(cx.top_document(document.get(cx.gc))));
    advance(host, &top, None, false, reverse)
}

/// `AdvanceFocus(Child(remote))`: resumes sequential focus traversal in
/// `document`'s local root immediately after (or before if `reverse`) the
/// remote `<iframe>` element `remote_owner`.
pub fn advance_focus_from_child<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    remote_owner: &NodeRoot,
    reverse: bool,
) -> AdvanceOutcome {
    let top = host.read(|cx| cx.root(cx.top_document(document.get(cx.gc))));
    advance(host, &top, Some(remote_owner), false, reverse)
}

/// `SetInitialFocus` (Blink's `WebViewImpl::SetInitialFocus`): Tab from
/// the browser's toolbar: the first element that can take the focus takes
/// it (its last, `reverse`), as if nothing had it.
pub fn set_initial_focus<H: ScriptHost>(host: &mut H, document: &NodeRoot, reverse: bool) -> bool {
    advance_focus_from_parent(host, document, reverse) == AdvanceOutcome::Landed
}

fn advance<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    from: Option<&NodeRoot>,
    from_is_starting_point: bool,
    reverse: bool,
) -> AdvanceOutcome {
    enum Pick {
        Local(NodeRoot),
        Remote(NodeRoot),
        None,
    }
    let pick = host.mutate(|cx| {
        let from = from.map(|from| from.get(cx.gc));
        let active_iframes = from
            .map(|from| frame_owners(cx, cx.document_of(from)))
            .unwrap_or_default();
        let mut order = navigation_order(
            cx,
            document.get(cx.gc),
            &active_iframes,
            from,
            from_is_starting_point,
        );
        if reverse {
            order.reverse();
        }
        let start = from
            .and_then(|from| order.iter().position(|&element| Gc::ptr_eq(element, from)))
            // Past it: `index` < `order.len()`, so this is at most the length.
            .map_or(0, |index| index.saturating_add(1));
        match order[start.min(order.len())..]
            .iter()
            .copied()
            .find(|&element| is_focusable_area(cx, element))
        {
            Some(element) if cx.is_remote_frame(element) => Pick::Remote(cx.root(element)),
            Some(element) => Pick::Local(cx.root(element)),
            None => Pick::None,
        }
    });
    let candidate = match pick {
        Pick::Local(candidate) => candidate,
        Pick::Remote(owner) => {
            // Its listeners may take the iframe away (Blink checks its
            // content frame again): then the next one is looked for, and
            // with nothing focused now, no listener runs again.
            if clear_focused_element(host, document) {
                let still_remote = host.read(|cx| {
                    let owner = owner.get(cx.gc);
                    cx.is_connected(owner) && cx.is_remote_frame(owner)
                });
                if !still_remote {
                    return advance(host, document, from, from_is_starting_point, reverse);
                }
            }
            return AdvanceOutcome::RemoteFrame(host.read(|cx| cx.node_id(owner.get(cx.gc))));
        }
        Pick::None => {
            // A child frame's local root (its top's frame is below a remote
            // one) hands the traversal to its parent (Blink's, before
            // `RemoteFrame::AdvanceFocus`); the main frame's keeps the
            // focus for the browser, which takes it or wraps around (Blink
            // clears it only for a browser that takes it).
            let has_parent = host.read(|cx| {
                cx.frame_of_document(document.get(cx.gc))
                    .is_some_and(|frame| cx.frame_parent(frame).is_some())
            });
            if has_parent {
                clear_focused_element(host, document);
            }
            return AdvanceOutcome::Exited;
        }
    };
    // In its own document, a child frame's maybe.
    let document = host.mutate(|cx| {
        let document = cx.document_of(candidate.get(cx.gc));
        if let Some(window) = cx.window_of(document) {
            cx.set_focus_visible(window, true);
        }
        cx.root(document)
    });
    focusing_steps(host, &document, Some(&candidate), Some(true));
    AdvanceOutcome::Landed
}

/// Blink's `Document::ClearFocusedElement()` in `top`'s focused frame, as
/// sequential navigation leaves its local root (into a remote `<iframe>`,
/// or past its end): the focused element is blurred, and the frame stays
/// the focused one until the browser says otherwise. Whether there was
/// one (and so listeners ran).
fn clear_focused_element<H: ScriptHost>(host: &mut H, top: &NodeRoot) -> bool {
    let frame = host.read(|cx| match cx.focused_frame_state(top.get(cx.gc)) {
        FocusedFrameState::Local(frame) => Some(cx.root(frame)),
        FocusedFrameState::Remote(_) | FocusedFrameState::Elsewhere => None,
    });
    let Some(frame) = frame else {
        return false;
    };
    if focused_element(host, &frame).is_none() {
        return false;
    }
    set_focused_element(host, &frame, None, None, SelectionOnFocus::Restore);
    true
}

/// What a press of the mouse does to the focus (Blink's `MouseEventManager::
/// HandleMouseFocus`), once its `mousedown` wasn't canceled: the nearest
/// element around `target` (in the flat tree) that can take the focus takes it, without a
/// ring (one that has it keeps it); with none, the document's viewport.
/// Script's next focus has no ring either (Chrome's `:focus-visible`
/// heuristic).
pub(crate) fn mouse_focus<H: ScriptHost>(host: &mut H, document: &NodeRoot, target: &NodeRoot) {
    let element = host.mutate(|cx| {
        let doc = document.get(cx.gc);
        if let Some(window) = cx.window_of(doc) {
            cx.set_focus_visible(window, false);
        }
        let target_node = target.get(cx.gc);
        let starting = if cx.kind(target_node) == NodeKind::Element {
            Some(target_node)
        } else {
            cx.flat_tree_parent(target_node)
                .filter(|&n| cx.kind(n) == NodeKind::Element)
        };
        cx.set_sequential_focus_starting_point(doc, starting);
        // Out of a shadow tree to its host (a text control's, whose UA
        // shadow tree's inner editor is what the mouse hits).
        std::iter::successors(Some(target_node), |&node| cx.flat_tree_parent(node))
            .find(|&node| cx.kind(node) == NodeKind::Element && is_focusable_area(cx, node))
            .map(|element| cx.root(element))
    });
    focusing_steps(host, document, element.as_ref(), Some(false));
}

/// A key shows the focus ring from now on (Chrome's `:focus-visible`
/// heuristic: the keyboard was used).
pub(crate) fn key_shows_rings<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    host.mutate(|cx| {
        if let Some(window) = cx.window_of(document.get(cx.gc)) {
            cx.set_focus_visible(window, true);
        }
    });
}

/// A shadow root's `activeElement`: its document's focused element
/// retargeted against it, if that is in it (DocumentOrShadowRoot's).
pub(crate) fn shadow_active_element<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    let Some(focused) = cx.focused_element(cx.document_of(this)) else {
        return Ok(None);
    };
    let candidate = cx.retarget(focused, Some(this));
    Ok(Gc::ptr_eq(cx.root_node(candidate, false), this).then_some(candidate))
}
