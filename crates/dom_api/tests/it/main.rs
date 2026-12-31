//! `dom_api`'s integration tests, one binary. Members are called as an
//! engine calls them: through their typed paths (`visit_typed`), with a
//! front end of the tests' (`TestFront`) whose arguments are a list of
//! values and whose result is kept.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod animation_frame;
mod canvas;
mod character_data;
mod collection;
mod computed_style;
mod controls;
mod css_style;
mod dataset;
mod dispatch;
mod document;
mod editing;
mod element;
mod event;
mod focus;
mod frame_ops;
mod geometry;
mod images;
mod input;
mod intersection;
mod kinds;
mod link_style;
mod markup;
mod media;
mod media_controls;
mod media_source;
mod members;
mod mutation_observer;
mod node;
mod query;
mod ranges;
mod resize;
mod scripts;
mod scroll;
mod shadow;
mod table;
mod text_track;
mod timer;
mod token_list;
mod validity;
mod webdriver;
mod wheel;
mod window;
mod worker;

use dom_api::typed::ScriptFront;
use dom_api::{
    ApiCx, ApiError, DictFront, Front, FrontTypes, MemberKind, OpFront, TypedMember, TypedVisitor,
};
use std::cell::RefCell;
use std::rc::Rc;

use dom::{Dom, DomString, NodeRef, NodeRoot, ObjectRef, ObjectRoot};
use elise::HeapStats;

/// A DOM as the tests' front end holds it: borrowed for each operation of
/// a call (`Front::read` shared, `Front::mutate` whole: a `RefCell`, so
/// that one overlapping the other panics), and for the tests' own; and the
/// tests' listeners: what each callback (a number, in its listener's
/// engine word) does when called, and the calls made.
/// A DOM, the tests' listeners, and its tasks' tokens (as a host's
/// scheduler holds them: `run_due`).
pub struct TestDom(RefCell<Dom>, pub Listeners, pub dom::TaskTokens);

impl Drop for TestDom {
    /// The roots the listeners hold go before the heap (the tests' own
    /// may share them, and keep theirs past it no more than the DOM).
    fn drop(&mut self) {
        self.1.current_window.borrow_mut().take();
        self.1.current_worker.borrow_mut().take();
        self.1.action_node.borrow_mut().take();
        // The frames' records hold their documents.
        *self.1.frames.borrow_mut() = dom_api::Frames::new();
    }
}

/// The mutation observers' calls: the callback's number, the records'
/// types.
pub type MutationLog = Rc<RefCell<Vec<(u64, Vec<String>)>>>;

/// The intersection observers' calls: the callback's number, each entry
/// as `id time isIntersecting ratio isVisible rootBounds
/// boundingClientRect intersectionRect` (rects `x,y,width,height`).
pub type IntersectionLog = Rc<RefCell<Vec<(u64, Vec<String>)>>>;

/// The mock hook callback for `ScriptHost::match_validity_pattern`.
pub type PatternMatcher = Rc<dyn Fn(&dom::PendingPattern) -> dom::PatternOutcome>;

/// The tests' callbacks: each a number, which a call logs with the event's
/// phase and current target, then does its action.
#[derive(Clone, Default)]
pub struct Listeners {
    pub actions: Rc<RefCell<std::collections::HashMap<u64, Action>>>,
    pub log: Rc<RefCell<Vec<Call>>>,
    /// The realm's window, if any: what `Front::op_window` gives, and
    /// whose execution context `OpFront::current_context` gives.
    pub current_window: Rc<RefCell<Option<elise::Persistent<dom::Window>>>>,
    /// The timers' calls (`ScriptHost::call_timer`).
    pub timer_log: Rc<RefCell<Vec<TimerCall>>>,
    /// What each `ReportAgain` action's report became.
    pub reported: Rc<RefCell<Vec<dom_api::Reported>>>,
    /// The mutation observers' calls: the callback's number, the records'
    /// types.
    pub mutation_log: MutationLog,
    /// How many microtask checkpoints the host was asked for
    /// (`ScriptHost::perform_microtask_checkpoint`).
    pub checkpoints: Rc<std::cell::Cell<usize>>,
    /// The node `Action::MoveFocus` and `Action::DetachNode` act on.
    pub action_node: Rc<RefCell<Option<Rc<NodeRoot>>>>,
    /// Optional evaluator invoked by `match_validity_pattern`.
    pub pattern_matcher: Rc<RefCell<Option<PatternMatcher>>>,
    /// Pending pattern checks dispatched to `match_validity_pattern`, in order.
    pub pattern_log: Rc<RefCell<Vec<dom::PendingPattern>>>,
    /// The animation frame callbacks called: their callback numbers and
    /// the time each was given.
    pub frame_log: Rc<RefCell<Vec<(u64, f64)>>>,
    /// The intersection observers called back: the callback's number,
    /// each entry's values.
    pub intersection_log: IntersectionLog,
    /// The resize observers called back: the callback's number, each
    /// entry as `id contentRect border content device` (sizes
    /// `inline x block`).
    pub resize_log: IntersectionLog,
    /// The keyboard events' data, as each was dispatched.
    pub keys: Rc<RefCell<Vec<dom::KeyboardEventInfo>>>,
    /// The frame's layout the operations reach, if a test gave one.
    pub layout: Rc<dom_api::LayoutCell>,
    /// The operations the front opened (`Front::read`, `Front::mutate`).
    pub operations: Rc<std::cell::Cell<usize>>,
    /// The realm's worker's global, if it is a worker's: whose execution
    /// context `OpFront::current_context` gives.
    pub current_worker: Rc<RefCell<Option<elise::Persistent<dom::WorkerGlobalScope>>>>,
    /// The dedicated workers' hosts and what they were asked.
    pub workers: Rc<RefCell<WorkerLog>>,
    /// The tests' engine's records of its frames: none unless a test
    /// makes them.
    pub frames: Rc<RefCell<dom_api::Frames<TestFrames>>>,
    /// What the frames' operations asked of the tests' engine, in order
    /// (`ScriptHost::realms_gone` and its kin).
    pub frame_hooks: Rc<RefCell<Vec<String>>>,
    /// The stack of the script running, as the tests' engine gives it.
    pub script_stack: Rc<RefCell<Option<Rc<str>>>>,
    /// Log of internal stream transfer port delivery/drop and MessageEvent port counts.
    pub stream_log: Rc<RefCell<Vec<String>>>,
}

/// The tests' engine's own in its frames' records: nothing.
pub struct TestFrames;

impl dom_api::FrameEngine for TestFrames {
    const OPENS_WINDOWS: bool = true;
    type Frame = ();
    type Root = ();
}

/// What the tests' dedicated workers' hosts (`WorkerHost`,
/// `WorkerGlobalHost`) were asked: none unless `hosted`.
#[derive(Debug, Default)]
pub struct WorkerLog {
    pub hosted: bool,
    pub calls: Vec<WorkerCall>,
}

/// One call of a dedicated workers' host; a message as its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerCall {
    Start(dom_api::WorkerStart),
    /// A worker its creator's policies refused, never started.
    Refused,
    /// The worker, the message's bytes and how many ports it ships.
    Post(u64, Vec<u8>, usize),
    Terminate(u64),
    PostToOwner(Vec<u8>, usize),
    Close,
    Error(dom_api::WorkerError),
}

/// One call of a timer's callback: its number, its arguments' (their
/// count, in the tests' engine word), and the window's nesting level as it
/// ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimerCall {
    pub callback: u64,
    pub arguments: u64,
    pub nesting: u8,
}

/// What a callback does to the event when called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Nothing,
    StopPropagation,
    StopImmediatePropagation,
    /// Removes the listener of this callback number (of the same type and
    /// capture) from the current target.
    Remove(u64),
    /// Cancels the event (`preventDefault`).
    Cancel,
    /// Reports an exception at the current target, a window, again (as a
    /// listener of an `error` event that throws).
    ReportAgain,
    /// Takes the current target, a node, out of its parent.
    Detach,
    /// Gives the focus to `Listeners::action_node` (as its `focus()` does,
    /// with no events).
    MoveFocus,
    /// Takes `Listeners::action_node` out of its parent.
    DetachNode,
    /// Adds a bubbling listener of this callback number, for the event's
    /// type, to `Listeners::action_node`.
    ListenAtNode(u64),
}

/// One call of a callback: its number, the event's phase, and its current
/// target's node name (`#target` for a plain target); whether it ran in a
/// passive listener.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub callback: u64,
    pub phase: u16,
    pub target: String,
    /// The event's target's name (`target`, which a legacy target override
    /// makes another than the current target's).
    pub event_target: String,
    /// The event's type.
    pub event_type: String,
    pub passive: bool,
    pub bubbles: bool,
    pub composed: bool,
    pub trusted: bool,
    pub cancelable: bool,
    /// An error event's error (`report_exception`'s): the engine word of
    /// its edge (0 for none, or another event).
    pub error: u64,
    /// The event's time (milliseconds since its relevant global's time
    /// origin), at full precision.
    pub time: f64,
    /// A mouse event's data and its related target's name (empty for
    /// none).
    pub mouse: Option<dom::MouseEventInfo>,
    pub related: String,
    /// A wheel event's deltas, and the interface its wrapper is of
    /// (`interface_of`).
    pub wheel: Option<dom::WheelEventInfo>,
    pub pointer: Option<dom::PointerEventInfo>,
    pub interface: &'static str,
    /// An input event's data, and a text event's text.
    pub input: Option<dom::InputEventInfo>,
    pub text: Option<String>,
}

impl Default for TestDom {
    fn default() -> Self {
        Self::new()
    }
}

impl TestDom {
    pub fn new() -> Self {
        let tokens = dom::TaskTokens::new();
        let mut dom = Dom::new();
        dom.set_task_waker(tokens.waker());
        Self(RefCell::new(dom), Listeners::default(), tokens)
    }

    pub fn mutate<R>(&mut self, f: impl for<'gc> FnOnce(&dom::Cx<'_, 'gc>) -> R) -> R {
        self.0.get_mut().mutate(f)
    }

    pub fn read<R>(&self, f: impl for<'gc> FnOnce(&dom::Cx<'_, 'gc>) -> R) -> R {
        self.0.borrow().read(f)
    }

    /// The DOM, for what takes it whole.
    pub fn dom(&self) -> std::cell::Ref<'_, Dom> {
        self.0.borrow()
    }

    pub fn stats(&self) -> HeapStats {
        self.0.borrow().stats()
    }
}

/// An argument, as a script would pass it.
#[derive(Clone)]
pub enum Arg {
    Str(&'static str),
    Null,
    Undefined,
    Node(std::rc::Rc<NodeRoot>),
    /// A dictionary's members; `None` a member whose getter throws.
    Dict(Vec<(&'static str, Option<bool>)>),
    /// A dictionary of string members.
    StrDict(Vec<(&'static str, &'static str)>),
    Bool(bool),
    /// A callback, by its number.
    Callback(u64),
    /// An object besides a node.
    Object(Rc<ObjectRoot>),
    /// A number.
    Number(f64),
}

/// What a call returned.
#[derive(Debug)]
pub enum Ret {
    Undefined,
    Null,
    Bool(bool),
    U32(u32),
    F64(f64),
    Str(DomString),
    Node(NodeRoot),
    /// A constructor's new object, or an object result.
    Object(ObjectRoot),
    Objects(Vec<ObjectRoot>),
    /// Any value: the tests' engine word of its edge (0 for none).
    Any(u64),
    /// Named properties' names.
    Strings(Vec<DomString>),
}

impl Ret {
    pub fn string(&self) -> &DomString {
        match self {
            Self::Str(string) => string,
            other => panic!("not a string: {other:?}"),
        }
    }

    pub fn node(&self) -> &NodeRoot {
        match self {
            Self::Node(node) => node,
            other => panic!("not a node: {other:?}"),
        }
    }
}

/// The tests' front end: the DOM, `this`, the arguments, and what the
/// call gave. Its own side in an operation (`OpFront`).
struct TestFront<'d> {
    dom: &'d RefCell<Dom>,
    this: This,
    args: Vec<Arg>,
    ret: Option<Ret>,
    thrown: Option<ApiError>,
    hooks: Hooks,
    listeners: Listeners,
    /// The callbacks taken, by `CallbackArg`.
    callbacks: Vec<u64>,
}

/// A node or object argument.
#[derive(Clone)]
pub enum Taken {
    Node(Rc<NodeRoot>),
    Object(Rc<ObjectRoot>),
}

/// What a call asked of its front end beyond its arguments and result.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Hooks {
    /// The interfaces of the wrappers made ahead (`prepare_new_node`).
    pub prepared: Vec<usize>,
    /// Results given as a new node's (`ret_new_node`).
    pub new_nodes: usize,
    /// Whether the call finished (`finish`, after its operation).
    pub finished: bool,
    /// The references to an ASCII string result's buffer as it was given
    /// (a string the DOM holds, borrowed or cloned).
    pub string_refs: Option<usize>,
    /// The dictionary members read, in order.
    pub dict_reads: Vec<&'static str>,
}

/// A call's `this`: a node, another object, or none (a constructor's).
#[derive(Clone)]
pub enum This {
    Node(std::rc::Rc<NodeRoot>),
    Object(std::rc::Rc<ObjectRoot>),
    None,
}

impl<'d> TestFront<'d> {
    /// The window the test set as the current realm's.
    fn realm_window<'gc>(&mut self, cx: &ApiCx<'_, 'gc>) -> Option<elise::Gc<'gc, dom::Window>> {
        self.listeners
            .current_window
            .borrow()
            .as_ref()
            .map(|window| window.get(cx.gc))
    }

    fn new(dom: &'d TestDom, this: This, args: &[Arg]) -> Self {
        Self {
            dom: &dom.0,
            this,
            args: args.to_vec(),
            ret: None,
            thrown: None,
            hooks: Hooks::default(),
            listeners: dom.1.clone(),
            callbacks: Vec::new(),
        }
    }

    fn throw_type_error(&mut self, message: &str) {
        self.throw(ApiError::type_error(message));
    }
}

impl FrontTypes for TestFront<'_> {
    // It binds some members only.
    const STUBS: bool = true;
    type Str = String;
    type Node = Taken;
    type Dict = TestDict;
    type PendingString = std::convert::Infallible;
    type PendingNode = std::convert::Infallible;
    type PendingNumber = std::convert::Infallible;
    type PendingObject = std::convert::Infallible;
    type PreparedNode = ();
    type Callback = usize;
    type Any = std::convert::Infallible;
    /// The rest arguments: their count.
    type Rest = u64;
}

/// A dictionary argument: its boolean members (`Arg::Dict`) or its string
/// members (`Arg::StrDict`).
#[derive(Clone, Default)]
pub struct TestDict {
    bools: Vec<(&'static str, Option<bool>)>,
    strings: Vec<(&'static str, &'static str)>,
}

impl<'d> DictFront for TestFront<'d> {
    fn dict_string(
        &mut self,
        dict: &Self::Dict,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<String>> {
        let entry = dict.strings.iter().find(|(name, _)| *name == member.name());
        if let Some((name, _)) = entry {
            self.hooks.dict_reads.push(name);
        }
        Some(entry.map(|(_, value)| (*value).to_owned()))
    }

    fn dict_bool(
        &mut self,
        dict: &Self::Dict,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<bool>> {
        let entry = dict.bools.iter().find(|(name, _)| *name == member.name());
        if let Some((name, _)) = entry {
            self.hooks.dict_reads.push(name);
        }
        match entry {
            None => Some(None),
            Some((_, Some(value))) => Some(Some(*value)),
            Some((_, None)) => {
                self.throw_type_error(&format!("{member}'s getter threw"));
                None
            }
        }
    }

    /// The tests' dictionaries have booleans alone: a string sequence is
    /// always missing.
    fn dict_strings(
        &mut self,
        _: &Self::Dict,
        _: dom_api::typed::MemberName,
    ) -> Option<Option<Vec<String>>> {
        Some(None)
    }

    /// Nor an object (`AddEventListenerOptions`' `signal`).
    fn dict_object<T: elise::HeapType>(
        &mut self,
        _: &Self::Dict,
        _: dom_api::typed::MemberName,
        _: &str,
    ) -> Option<Option<Taken>> {
        Some(None)
    }

    fn throw(&mut self, error: ApiError) {
        assert!(self.thrown.is_none(), "thrown twice");
        self.thrown = Some(error);
    }
}

impl<'d> dom_api::typed::ScriptFront for TestFront<'d> {
    /// None: no test defines a custom element through it.
    type Lifecycle = std::convert::Infallible;
    type Engine = TestFrames;

    fn with_frames<R>(
        &mut self,
        f: impl FnOnce(&mut dom_api::Frames<TestFrames>, &mut Dom) -> R,
    ) -> R {
        f(
            &mut self.listeners.frames.borrow_mut(),
            &mut self.dom.borrow_mut(),
        )
    }

    fn script_stack(&mut self) -> Option<Rc<str>> {
        self.listeners.script_stack.borrow().clone()
    }

    fn match_validity_pattern(
        &mut self,
        control: &NodeRoot,
        pending: &dom::PendingPattern,
    ) -> dom::PatternOutcome {
        self.listeners
            .pattern_log
            .borrow_mut()
            .push(pending.clone());
        let matcher = self.listeners.pattern_matcher.borrow().clone();
        let outcome = matcher.map_or(dom::PatternOutcome::Matched, |matcher| matcher(pending));
        if pending.compile && !matches!(outcome, dom::PatternOutcome::InvalidPattern(_)) {
            self.dom.borrow_mut().mutate(|cx| {
                let _ = cx.store_compiled_pattern(control.get(cx.gc), &pending.pattern);
            });
        }
        outcome
    }

    /// No window is opened through a member here: the tests open theirs through the host.
    fn new_root_realms(&mut self) -> Option<()> {
        None
    }

    /// As `new_root_realms`: `open_window` asks a front that opens windows alone.
    fn create_window_realm(
        &mut self,
        _: bool,
        _: bool,
        _: Option<&dom_api::WindowRoot>,
        _: dom_api::RealmOrigin,
    ) -> ((), NodeRoot) {
        unreachable!("no member opens a window through this front")
    }

    /// As `new_root_realms`.
    fn realm_made(
        &mut self,
        _: &(),
        _: dom_api::FrameId,
        _: bool,
        _: dom_api::DevToolsFrameToken,
        _: &NodeRoot,
    ) {
    }

    /// Logs the call, then does the callback's action.
    fn call_listener(&mut self, event: &elise::Persistent<dom::Event>, index: usize) {
        let listeners = self.listeners.clone();
        let dom = self.dom;
        let action = dom.borrow().read(|cx| {
            let event = event.get(cx.gc);
            let listener = cx
                .snapshot_at(event, index)
                .expect("a listener of the snapshot");
            let callback = cx.callback_edge(listener).embedder_word(cx.gc);
            let target = cx.event_current_target(event).expect("a current target");
            listeners.log.borrow_mut().push(Call {
                callback,
                phase: cx.event_phase(event),
                target: target_name(cx, target),
                event_target: cx
                    .event_target(event)
                    .map_or_else(String::new, |target| target_name(cx, target)),
                event_type: dom::names::get(cx.event_type(event)).to_string(),
                passive: cx.event_state(event).in_passive_listener,
                bubbles: cx.event_flags(event).bubbles,
                composed: cx.event_flags(event).composed,
                trusted: cx.event_flags(event).trusted,
                cancelable: cx.event_flags(event).cancelable,
                error: cx
                    .error_event_data(event)
                    .map_or(0, |data| cx.error_edge(data).embedder_word(cx.gc)),
                time: cx.event_time_stamp(event),
                mouse: cx
                    .mouse_event_data(event)
                    .map(|data| cx.mouse_event_info(data)),
                related: cx
                    .mouse_event_data(event)
                    .and_then(|data| cx.mouse_related_target(data))
                    .or_else(|| {
                        cx.focus_event_data(event)
                            .and_then(|data| cx.focus_related_target(data))
                    })
                    .map_or_else(String::new, |target| target_name(cx, target)),
                wheel: cx
                    .wheel_event_data(event)
                    .map(|data| cx.wheel_event_info(data)),
                pointer: cx
                    .pointer_event_data(event)
                    .map(|data| cx.pointer_event_info(data)),
                input: cx
                    .input_event_data(event)
                    .map(|data| cx.input_event_info(data)),
                text: cx
                    .text_event_data(event)
                    .map(|data| cx.text_event_text(data).to_str().into_owned()),
                interface: dom_api::INTERFACES
                    [dom_api::interface_of(&ApiCx::new(cx), ObjectRef::Event(event))]
                .name,
            });
            if let Some(data) = cx.keyboard_event_data(event) {
                listeners
                    .keys
                    .borrow_mut()
                    .push(cx.keyboard_event_info(data));
            }
            let action = listeners
                .actions
                .borrow()
                .get(&callback)
                .copied()
                .unwrap_or(Action::Nothing);
            let mut state = cx.event_state(event);
            match action {
                Action::Nothing
                | Action::ReportAgain
                | Action::Detach
                | Action::MoveFocus
                | Action::DetachNode => {}
                Action::ListenAtNode(other) => {
                    let node = listeners
                        .action_node
                        .borrow()
                        .clone()
                        .expect("a node to act on");
                    let added = cx.add_listener(
                        dom::TargetRef::Node(node.get(cx.gc)),
                        cx.event_type(event),
                        dom::ListenerFlags::default(),
                    );
                    cx.callback_edge(added).set_embedder_word(cx.gc, other);
                }
                Action::Cancel => state.canceled = true,
                Action::StopPropagation => state.stop_propagation = true,
                Action::StopImmediatePropagation => {
                    state.stop_propagation = true;
                    state.stop_immediate_propagation = true;
                }
                Action::Remove(other) => {
                    let flags = cx.listener_flags(listener);
                    let found =
                        cx.find_listener(target, cx.event_type(event), flags.capture, |edge| {
                            edge.embedder_word(cx.gc) == other
                        });
                    if let Some(found) = found {
                        cx.remove_listener(target, found);
                    }
                }
            }
            cx.set_event_state(event, state);
            action
        });
        if matches!(action, Action::MoveFocus | Action::DetachNode) {
            let node = listeners
                .action_node
                .borrow()
                .clone()
                .expect("a node to act on");
            dom.borrow_mut().mutate(|cx| {
                let node = node.get(cx.gc);
                if action == Action::MoveFocus {
                    cx.set_focused_element(cx.document_of(node), Some(node), true);
                } else {
                    cx.remove(node);
                }
            });
        }
        if action == Action::Detach {
            dom.borrow_mut().mutate(|cx| {
                if let Some(dom::TargetRef::Node(node)) = cx.event_current_target(event.get(cx.gc))
                {
                    cx.remove(node);
                }
            });
        }
        if action == Action::ReportAgain {
            let window = dom.borrow().read(|cx| {
                let target = cx
                    .event_current_target(event.get(cx.gc))
                    .expect("a current target");
                let dom::TargetRef::Window(window) = target else {
                    panic!("reported again at a window");
                };
                elise::Persistent::new(cx.gc, window)
            });
            let reported = dom_api::report_exception(
                &mut TestHost(self),
                &dom::GlobalRoot::Window(window.clone()),
                &error_info(),
                Some(99),
            );
            listeners.reported.borrow_mut().push(reported);
        }
    }
}

impl<'d> Front for TestFront<'d> {
    /// Script runs on this front end itself.
    fn whole<C: dom_api::typed::WholeCall>(&mut self, call: C) -> C::Out {
        call.run(self)
    }

    fn invoke_ce_reactions(&mut self) {
        dom_api::typed::ScriptFront::invoke_left_reactions(self);
    }

    #[inline(always)]
    fn reading<V: dom_api::typed::ReadDict<Self>>(&mut self, reads: V) -> V::Out {
        reads.read(self)
    }

    fn op_window<'o, 'gc>(
        op: &mut Self::Op<'o>,
        cx: &ApiCx<'_, 'gc>,
    ) -> Option<elise::Gc<'gc, dom::Window>>
    where
        Self: 'o,
    {
        op.realm_window(cx)
    }

    type Op<'o>
        = TestFront<'d>
    where
        Self: 'o;

    fn read<'o, R>(
        &'o mut self,
        f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>, &mut Self::Op<'o>) -> R,
    ) -> R {
        self.listeners
            .operations
            .set(self.listeners.operations.get() + 1);
        let (dom, layout) = (self.dom, self.listeners.layout.clone());
        dom.borrow()
            .read(|cx| f(&ApiCx::with_layout_cell(cx, &layout), self))
    }

    fn mutate<'o, R>(
        &'o mut self,
        f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>, &mut Self::Op<'o>) -> R,
    ) -> R {
        self.listeners
            .operations
            .set(self.listeners.operations.get() + 1);
        let (dom, layout) = (self.dom, self.listeners.layout.clone());
        dom.borrow_mut()
            .mutate(|cx| f(&ApiCx::with_layout_cell(cx, &layout), self))
    }

    fn has_args(&mut self, name: &str, required: usize) -> bool {
        if self.args.len() < required {
            self.throw_type_error(&format!("{name}: {required} arguments required"));
            return false;
        }
        true
    }

    fn string_arg(&mut self, index: usize) -> Option<String> {
        // WebIDL's `ToString`: null and undefined spell themselves.
        Some(
            match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
                Arg::Str(text) => text.to_owned(),
                Arg::Null => "null".to_owned(),
                Arg::Undefined => "undefined".to_owned(),
                Arg::Node(_) => "[object Node]".to_owned(),
                Arg::Dict(_) | Arg::StrDict(_) | Arg::Object(_) | Arg::Callback(_) => {
                    "[object Object]".to_owned()
                }
                Arg::Bool(value) => value.to_string(),
                Arg::Number(value) => value.to_string(),
            },
        )
    }

    fn arg_count(&mut self) -> usize {
        self.args.len()
    }

    fn nullable_string_arg(&mut self, index: usize) -> Option<Option<String>> {
        match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
            Arg::Null | Arg::Undefined => Some(None),
            _ => self.string_arg(index).map(Some),
        }
    }

    fn legacy_null_string_arg(&mut self, index: usize) -> Option<Option<String>> {
        match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
            Arg::Null => Some(None),
            _ => self.string_arg(index).map(Some),
        }
    }

    fn node_arg(&mut self, index: usize) -> Option<Option<Self::Node>> {
        match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
            Arg::Node(node) => Some(Some(Taken::Node(node))),
            Arg::Null | Arg::Undefined => Some(None),
            _ => {
                self.throw_type_error("not a node");
                None
            }
        }
    }

    fn dict_arg(&mut self, index: usize, name: &str) -> Option<Option<Self::Dict>> {
        match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
            Arg::Dict(bools) => Some(Some(TestDict {
                bools,
                ..TestDict::default()
            })),
            Arg::StrDict(strings) => Some(Some(TestDict {
                strings,
                ..TestDict::default()
            })),
            Arg::Null | Arg::Undefined => Some(None),
            _ => {
                self.throw_type_error(&format!("not a {name}"));
                None
            }
        }
    }

    fn bool_arg(&mut self, index: usize) -> bool {
        match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
            Arg::Bool(value) => value,
            Arg::Null | Arg::Undefined => false,
            Arg::Str(text) => !text.is_empty(),
            _ => true,
        }
    }

    fn is_undefined(&mut self, index: usize) -> bool {
        matches!(
            self.args.get(index).cloned().unwrap_or(Arg::Undefined),
            Arg::Undefined
        )
    }

    fn is_null_or_undefined(&mut self, index: usize) -> bool {
        matches!(
            self.args.get(index).cloned().unwrap_or(Arg::Undefined),
            Arg::Null | Arg::Undefined
        )
    }

    /// A message: a string's bytes, serialized; the object after it, if
    /// any, the one port transferred.
    fn message_arg(
        &mut self,
        index: usize,
        _: dom_api::typed::TransferArg,
        _: bool,
    ) -> Option<(dom::SerializedMessage, Vec<Self::Node>)> {
        let bytes = match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
            Arg::Str(text) => text.as_bytes().to_vec(),
            _ => Vec::new(),
        };
        let ports = match self.args.get(index.saturating_add(1)).cloned() {
            Some(Arg::Object(port)) => vec![Taken::Object(port)],
            _ => Vec::new(),
        };
        let message = dom::SerializedMessage {
            bytes,
            transferred: None,
            ports: Vec::new(),
            internal_port_count: 0,
            agent_cluster: None,
        };
        Some((message, ports))
    }

    fn object_if<T: elise::HeapType>(&mut self, index: usize) -> Option<Self::Node> {
        match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
            Arg::Node(node)
                if std::any::TypeId::of::<T>() == std::any::TypeId::of::<dom::Node>() =>
            {
                Some(Taken::Node(node))
            }
            Arg::Object(object) => {
                let matches = self
                    .dom
                    .borrow()
                    .read(|cx| erase(object.get(cx.gc)).downcast::<T>().is_some());
                matches.then_some(Taken::Object(object))
            }
            _ => None,
        }
    }

    fn is_dictionary_like(&mut self, index: usize) -> bool {
        !matches!(
            self.args.get(index).cloned().unwrap_or(Arg::Undefined),
            Arg::Bool(_) | Arg::Str(_) | Arg::Number(_)
        )
    }

    fn callback_arg(
        &mut self,
        index: usize,
        name: &str,
    ) -> Option<Option<dom_api::Callback<usize>>> {
        match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
            Arg::Callback(number) => {
                self.callbacks.push(number);
                Some(Some(dom_api::Callback(self.callbacks.len() - 1)))
            }
            Arg::Null | Arg::Undefined => Some(None),
            _ => {
                self.throw_type_error(&format!("not a {name}"));
                None
            }
        }
    }

    /// A callback by its number; anything else a `TypeError`.
    fn function_arg(&mut self, index: usize, name: &str) -> Option<dom_api::Callback<usize>> {
        match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
            Arg::Callback(number) => {
                self.callbacks.push(number);
                Some(dom_api::Callback(self.callbacks.len() - 1))
            }
            _ => {
                self.throw_type_error(&format!("not a {name}"));
                None
            }
        }
    }

    /// A callback by its number; anything else a string handler, number
    /// `STRING_HANDLER`.
    fn timer_handler_arg(&mut self, index: usize) -> Option<dom_api::Callback<usize>> {
        let number = match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
            Arg::Callback(number) => number,
            _ => STRING_HANDLER,
        };
        self.callbacks.push(number);
        Some(dom_api::Callback(self.callbacks.len() - 1))
    }

    /// `ToUint32` of a number (wrapping, NaN 0), undefined 0.
    fn u32_arg(&mut self, index: usize) -> Option<u32> {
        Some(
            match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
                Arg::Number(value) if value.is_finite() => {
                    value.trunc().rem_euclid(4_294_967_296.0) as u32
                }
                Arg::Bool(value) => value.into(),
                _ => 0,
            },
        )
    }

    /// `ToNumber` of a number, a boolean or undefined (NaN); with
    /// `finite`, a NaN or an infinity a `TypeError`.
    fn f64_arg(&mut self, index: usize, finite: bool) -> Option<f64> {
        let value = match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
            Arg::Number(value) => value,
            Arg::Bool(value) => f64::from(u8::from(value)),
            _ => f64::NAN,
        };
        if finite && !value.is_finite() {
            self.throw_type_error("The provided double value is non-finite.");
            return None;
        }
        Some(value)
    }

    /// `ToInt32` of a number (wrapping, NaN 0), undefined 0.
    fn i32_arg(&mut self, index: usize) -> Option<i32> {
        Some(
            match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
                Arg::Number(value) if value.is_finite() => {
                    value.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
                }
                Arg::Bool(value) => value.into(),
                _ => 0,
            },
        )
    }

    /// Kept as their count.
    fn rest_arg(&mut self, index: usize) -> Option<u64> {
        let count = self.args.len().saturating_sub(index);
        (count > 0).then_some(count as u64)
    }

    fn object_arg<T: elise::HeapType>(
        &mut self,
        index: usize,
        interface: &str,
    ) -> Option<Option<Taken>> {
        match self.args.get(index).cloned().unwrap_or(Arg::Undefined) {
            Arg::Object(object) => Some(Some(Taken::Object(object))),
            Arg::Null | Arg::Undefined => Some(None),
            _ => {
                self.throw_type_error(&format!("not a {interface}"));
                None
            }
        }
    }

    fn construct(&mut self, interface: usize, required: usize) -> bool {
        self.has_args(dom_api::INTERFACES[interface].name, required)
    }

    fn prepare_new_node(&mut self, interface: usize) {
        assert!(
            self.thrown.is_none(),
            "made ahead once the arguments are taken"
        );
        self.hooks.prepared.push(interface);
    }

    fn finish(&mut self) {
        assert!(
            self.dom.try_borrow_mut().is_ok(),
            "finished after the operation"
        );
        self.hooks.finished = true;
    }

    fn finish_objects(&mut self, objects: Vec<(dom::ObjectRoot, usize)>) {
        self.ret = Some(Ret::Objects(
            objects.into_iter().map(|(object, _)| object).collect(),
        ));
    }

    /// A promise resolved with undefined: as undefined here (the tests'
    /// engine has no promises).
    fn finish_resolved_undefined(&mut self) {
        self.ret = Some(Ret::Undefined);
    }

    fn finish_resolved_bool(&mut self, value: bool) {
        self.ret = Some(Ret::Bool(value));
    }

    fn finish_strings(&mut self, strings: Vec<DomString>) {
        self.ret = Some(Ret::Strings(strings));
    }
}

impl dom_api::WorkerHost for TestFront<'_> {
    /// Its number: one more than the starts before.
    fn start_worker(&self, start: dom_api::WorkerStart) -> u64 {
        let mut log = self.listeners.workers.borrow_mut();
        log.calls.push(WorkerCall::Start(start));
        let started = log
            .calls
            .iter()
            .filter(|call| matches!(call, WorkerCall::Start(_)))
            .count();
        u64::try_from(started).unwrap()
    }

    /// Its number: one more than the starts and the refusals before.
    fn refuse_worker(&self) -> u64 {
        let mut log = self.listeners.workers.borrow_mut();
        log.calls.push(WorkerCall::Refused);
        let made = log
            .calls
            .iter()
            .filter(|call| matches!(call, WorkerCall::Start(_) | WorkerCall::Refused))
            .count();
        u64::try_from(made).unwrap()
    }

    fn post_to_worker(&self, id: u64, message: dom::SerializedMessage) {
        self.listeners
            .workers
            .borrow_mut()
            .calls
            .push(WorkerCall::Post(id, message.bytes, message.ports.len()));
    }

    fn terminate_worker(&self, id: u64) {
        self.listeners
            .workers
            .borrow_mut()
            .calls
            .push(WorkerCall::Terminate(id));
    }
}

impl dom_api::WorkerGlobalHost for TestFront<'_> {
    fn post_to_owner(&self, message: dom::SerializedMessage) {
        self.listeners
            .workers
            .borrow_mut()
            .calls
            .push(WorkerCall::PostToOwner(message.bytes, message.ports.len()));
    }

    fn close(&self) {
        self.listeners
            .workers
            .borrow_mut()
            .calls
            .push(WorkerCall::Close);
    }

    fn report_error(&self, error: dom_api::WorkerError) {
        self.listeners
            .workers
            .borrow_mut()
            .calls
            .push(WorkerCall::Error(error));
    }

    fn fetch_script(&self, _: &url::Url) -> dom_api::FetchedScript {
        dom_api::FetchedScript::default()
    }

    fn start_fetch(&self, _: &dom::FetchRequest) {}

    fn cancel_fetch(&self, _: u64) {}

    fn register_blob_url(&self, _: &str, _: &dom::BlobData) {}

    fn revoke_blob_url(&self, _: &str) {}

    fn start_module_fetch(
        &self,
        _: &url::Url,
        _: dom::ModuleType,
        _: dom::ScriptCors,
        _: bool,
        _: Option<&url::Url>,
        _: dom::ReferrerPolicy,
    ) -> u64 {
        0
    }
}

impl OpFront for TestFront<'_> {
    dom_api::unbound_op_methods!();

    fn str_param<'a>(&mut self, string: &'a String) -> &'a str {
        string
    }

    fn store_rest(&mut self, cx: &ApiCx<'_, '_>, edge: &elise::JsEdge, rest: u64) {
        edge.set_embedder_word(cx.gc, rest);
    }

    fn ret_any<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, edge: &'gc elise::JsEdge) {
        self.ret = Some(Ret::Any(edge.embedder_word(cx.gc)));
    }

    /// As `ret_any`: the tests' engine word (0 for none, which the engine
    /// gives as null).
    fn ret_any_or_null<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, edge: &'gc elise::JsEdge) {
        self.ret_any(cx, edge);
    }

    fn same_callback(
        &mut self,
        cx: &ApiCx<'_, '_>,
        edge: &elise::JsEdge,
        callback: dom_api::Callback<usize>,
    ) -> bool {
        edge.embedder_word(cx.gc) == self.callbacks[callback.0]
    }

    fn store_callback(
        &mut self,
        cx: &ApiCx<'_, '_>,
        edge: &elise::JsEdge,
        callback: dom_api::Callback<usize>,
    ) {
        edge.set_embedder_word(cx.gc, self.callbacks[callback.0]);
    }

    fn object<'gc, T: elise::HeapType>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        object: &Taken,
    ) -> elise::Gc<'gc, T> {
        let Taken::Object(object) = object else {
            panic!("a node for an object");
        };
        erase(object.get(cx.gc))
            .downcast()
            .expect("an object of the type asked for")
    }

    fn ret_object<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        object: ObjectRef<'gc>,
    ) -> Option<std::convert::Infallible> {
        self.ret = Some(Ret::Object(cx.root_object(object)));
        None
    }

    fn this_as<'gc, T: elise::HeapType>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
    ) -> Option<elise::Gc<'gc, T>> {
        let erased = match &self.this {
            This::Node(node) => node.get(cx.gc).erase(),
            This::Object(object) => erase(object.get(cx.gc)),
            This::None => panic!("a call with no `this` asked for it"),
        };
        erased.downcast()
    }

    fn current_context<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
    ) -> Option<elise::Gc<'gc, dom::ExecutionContext>> {
        let worker = self
            .listeners
            .current_worker
            .borrow()
            .as_ref()
            .map(|global| cx.worker_global_context(global.get(cx.gc)));
        worker.or_else(|| {
            self.realm_window(cx)
                .map(|window| cx.window_context(window))
        })
    }

    fn worker_host(&mut self) -> Option<&dyn dom_api::WorkerHost> {
        let hosted = self.listeners.workers.borrow().hosted;
        hosted.then_some(self as &dyn dom_api::WorkerHost)
    }

    fn worker_global_host(&mut self) -> Option<&dyn dom_api::WorkerGlobalHost> {
        let hosted = self.listeners.workers.borrow().hosted;
        hosted.then_some(self as &dyn dom_api::WorkerGlobalHost)
    }

    fn construct_object<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, object: ObjectRef<'gc>) {
        self.ret = Some(Ret::Object(cx.root_object(object)));
    }

    fn node<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, node: &Self::Node) -> NodeRef<'gc> {
        match node {
            Taken::Node(node) => node.get(cx.gc),
            Taken::Object(_) => panic!("an object for a node"),
        }
    }

    fn ret_undefined(&mut self) {
        self.ret = Some(Ret::Undefined);
    }

    fn ret_null(&mut self) {
        self.ret = Some(Ret::Null);
    }

    fn ret_bool(&mut self, value: bool) {
        self.ret = Some(Ret::Bool(value));
    }

    fn ret_u32(&mut self, value: u32) -> Option<std::convert::Infallible> {
        self.ret = Some(Ret::U32(value));
        None
    }

    fn ret_f64(&mut self, value: f64) -> Option<std::convert::Infallible> {
        self.ret = Some(Ret::F64(value));
        None
    }

    fn ret_string(&mut self, value: &DomString) -> Option<std::convert::Infallible> {
        self.hooks.string_refs = Some(value.reference_count());
        self.ret = Some(Ret::Str(value.clone()));
        None
    }

    fn ret_node<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        node: NodeRef<'gc>,
    ) -> Option<std::convert::Infallible> {
        self.ret = Some(Ret::Node(cx.root(node)));
        None
    }

    fn ret_new_node<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        node: NodeRef<'gc>,
        (): (),
    ) -> Option<std::convert::Infallible> {
        self.hooks.new_nodes += 1;
        self.ret_node(cx, node)
    }
}

/// `fire_event` of `event_type` at `target`, the tests' front end its
/// script host: whether no listener canceled it.
pub fn fire(dom: &mut TestDom, target: &dom::TargetRoot, event_type: &str) -> bool {
    let mut front = TestFront::new(dom, This::None, &[]);
    dom_api::fire_event(
        &mut dom_api::FrontHost(&mut front),
        target,
        dom::names::intern(event_type),
        false,
        true,
    )
}

/// The tests' front end as the script host out of any member's call: its
/// listeners, and timers, whose calls it logs; the values it stores are
/// engine words.
pub struct TestHost<'a, 'd>(&'a mut TestFront<'d>);

impl TestHost<'_, '_> {
    fn hook(&mut self, what: String) {
        self.0.listeners.frame_hooks.borrow_mut().push(what);
    }
}

/// What the frames' operations ask of the engine, logged in order.
impl dom_api::FrameHost for TestHost<'_, '_> {
    fn terminate_workers(&mut self, documents: &[NodeRoot]) {
        self.hook(format!("workers {}", documents.len()));
    }

    fn realms_gone(&mut self, removed: &[dom_api::LocalFrame<TestFrames>]) {
        let ids: Vec<String> = removed.iter().map(|frame| frame.id.0.to_string()).collect();
        self.hook(format!("realms {}", ids.join(",")));
    }

    fn local_root_gone(
        &mut self,
        root: dom_api::FrameId,
        data: &dom_api::LocalRootData<TestFrames>,
    ) {
        // Whether its frame is out of the tree by now.
        let detached = dom_api::ScriptHost::read(self, |cx| cx.frame(root.0).is_none());
        self.hook(format!("gone {} {} {detached}", root.0, data.id.0));
    }

    fn unload_frame_document(&mut self, frame: dom_api::FrameId, document: &NodeRoot) {
        let unloading = dom_api::ScriptHost::read(self, |cx| cx.unloading(document.get(cx.gc)));
        self.hook(format!("unload {} {unloading}", frame.0));
    }

    fn window_leaving(&mut self, frame: dom_api::FrameId) {
        self.hook(format!("leaving {}", frame.0));
    }

    fn realm_left(&mut self, frame: dom_api::FrameId, is_local_root: bool) {
        self.hook(format!("left {} {is_local_root}", frame.0));
    }

    fn forget_promises(&mut self, promises: &[u64]) {
        self.hook(format!("forget {promises:?}"));
    }

    fn make_remote_window_proxy(
        &mut self,
        _: &elise::Persistent<dom::RemoteWindow>,
        replaced: Option<&()>,
    ) {
        self.hook(format!("proxy {}", replaced.is_some()));
    }

    /// Script runs while the tests' engine has a stack to give.
    fn script_on_stack(&mut self) -> bool {
        self.0.listeners.script_stack.borrow().is_some()
    }
}

impl dom_api::ScriptHost for TestHost<'_, '_> {
    type Value = u64;
    /// None: no member that defines custom elements is called through it.
    type Callback = std::convert::Infallible;
    type Lifecycle = std::convert::Infallible;
    type Engine = TestFrames;

    fn with_frames<R>(
        &mut self,
        f: impl FnOnce(&mut dom_api::Frames<TestFrames>, &mut Dom) -> R,
    ) -> R {
        dom_api::typed::ScriptFront::with_frames(self.0, f)
    }

    fn script_stack(&mut self) -> Option<Rc<str>> {
        dom_api::typed::ScriptFront::script_stack(self.0)
    }

    fn match_validity_pattern(
        &mut self,
        control: &NodeRoot,
        pending: &dom::PendingPattern,
    ) -> dom::PatternOutcome {
        dom_api::typed::ScriptFront::match_validity_pattern(self.0, control, pending)
    }

    fn send_media_loads(&mut self) {
        self.with_frames(|frames, dom| frames.send_media_loads(dom));
    }

    fn settle_promises(&mut self, promises: &[u64], error: Option<ApiError>) {
        let error = error.map_or_else(String::new, |error| format!(" {error}"));
        self.hook(format!("settle {promises:?}{error}"));
    }

    fn new_root_realms(&mut self) -> Option<()> {
        self.hook("root".to_owned());
        Some(())
    }

    /// A window of a new document, and no realm: what it was asked with,
    /// the origin on a line of its own.
    fn create_window_realm(
        &mut self,
        cross_origin_isolated: bool,
        is_secure_context: bool,
        proxy_of: Option<&dom_api::WindowRoot>,
        origin: dom_api::RealmOrigin,
    ) -> ((), NodeRoot) {
        // Whose window proxy it takes: a proxy's (`true`), or the window's
        // of the document its frame showed before.
        let proxy = match proxy_of {
            None => "false".to_owned(),
            Some(dom_api::WindowRoot::Remote(_)) => "true".to_owned(),
            Some(dom_api::WindowRoot::Local(document)) => {
                format!("of {:?}", self.read(|cx| cx.node_id(document.get(cx.gc))))
            }
        };
        self.hook(format!("realm {cross_origin_isolated} {proxy}"));
        self.hook(format!("origin {origin:?}"));
        let document = self.mutate(|cx| {
            let document = cx.create_document(true);
            cx.set_document_url(document, "about:blank");
            let window = cx.create_window(document);
            cx.set_context_is_secure_context(cx.window_context(window), is_secure_context);
            cx.root(document)
        });
        ((), document)
    }

    fn realm_made(
        &mut self,
        (): &(),
        local_root: dom_api::FrameId,
        is_local_root: bool,
        devtools: dom_api::DevToolsFrameToken,
        origin_of: &NodeRoot,
    ) {
        let url = self.read(|cx| {
            cx.document_url(origin_of.get(cx.gc))
                .map(|url| url.to_string())
                .unwrap_or_default()
        });
        self.hook(format!(
            "made {} {is_local_root} {} {url}",
            local_root.0, devtools.0[0]
        ));
    }

    fn read<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
        self.0.read(|cx, _| f(cx))
    }

    fn mutate<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
        self.0.mutate(|cx, _| f(cx))
    }

    fn mutate_storing<R>(
        &mut self,
        f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>, &mut dyn FnMut(&elise::JsEdge, u64)) -> R,
    ) -> R {
        self.0
            .mutate(|cx, _| f(cx, &mut |edge, word| edge.set_embedder_word(cx.gc, word)))
    }

    fn call_listener(&mut self, event: &elise::Persistent<dom::Event>, index: usize) {
        let msg_entry = self.read(|cx| {
            let ev = event.get(cx.gc);
            let data = cx.message_event_data(ev)?;
            let name = if cx.event_type(ev) == dom::names::event::MESSAGE {
                "message"
            } else {
                "messageerror"
            };
            let count = cx.message_ports(data).len();
            Some(format!("event:{name}:ports={count}"))
        });
        if let Some(entry) = msg_entry {
            self.0.listeners.stream_log.borrow_mut().push(entry);
        }
        self.0.call_listener(event, index);
    }

    fn deserialize_message(
        &mut self,
        _global: &dom::GlobalRoot,
        payload: dom::SerializedMessage,
        ports: &[elise::Persistent<dom::EventTargetImpl>],
    ) -> Option<u64> {
        if payload.bytes != b"claim-hidden-1" {
            return None;
        }
        self.0.listeners.stream_log.borrow_mut().push(format!(
            "deserialize:ports={}:internal={}",
            ports.len(),
            payload.internal_port_count
        ));
        let attached = self.mutate(|cx| cx.attach_stream_port(ports[1].get(cx.gc), 303));
        assert!(attached);
        Some(1)
    }

    fn deliver_stream_port_message(
        &mut self,
        _global: &dom::GlobalRoot,
        callback_id: u64,
        payload: Option<dom::SerializedMessage>,
    ) {
        let desc = match payload {
            Some(msg) => format!("Some({:?})", msg.bytes),
            None => "None".to_owned(),
        };
        self.0
            .listeners
            .stream_log
            .borrow_mut()
            .push(format!("deliver:{callback_id}:{desc}"));
    }

    fn drop_stream_port(&mut self, callback_id: u64) {
        self.0
            .listeners
            .stream_log
            .borrow_mut()
            .push(format!("drop:{callback_id}"));
    }

    fn perform_microtask_checkpoint(&mut self) {
        let checkpoints = &self.0.listeners.checkpoints;
        checkpoints.set(checkpoints.get() + 1);
    }

    fn call_mutation_callback(
        &mut self,
        observer: &elise::Persistent<dom::MutationObserver>,
        records: &[elise::Persistent<dom::MutationRecord>],
    ) {
        let call = self.read(|cx| {
            let callback = cx
                .observer_callback_edge(observer.get(cx.gc))
                .embedder_word(cx.gc);
            let types = records
                .iter()
                .map(|record| cx.record_kind(record.get(cx.gc)).name().to_owned())
                .collect();
            (callback, types)
        });
        self.0.listeners.mutation_log.borrow_mut().push(call);
    }

    fn call_timer(&mut self, global: &dom::GlobalRoot, timer: &elise::Persistent<dom::Timer>) {
        let call = self.read(|cx| {
            let timer = timer.get(cx.gc);
            TimerCall {
                callback: cx.timer_callback_edge(timer).embedder_word(cx.gc),
                arguments: cx.timer_arguments_edge(timer).embedder_word(cx.gc),
                nesting: cx.timer_nesting(cx.global_context(global.get(cx.gc))),
            }
        });
        let callback = call.callback;
        self.0.listeners.timer_log.borrow_mut().push(call);
        // A timer's callback of number 100 or more makes a timer of that
        // number less 100 (`setTimeout(f, 0)` in a timer), with the
        // window's nesting level.
        if callback >= 100 {
            self.mutate(|cx| {
                let timer = cx.add_timer(cx.global_context(global.get(cx.gc)), 0.0, false);
                cx.timer_callback_edge(timer)
                    .set_embedder_word(cx.gc, callback - 100);
            });
        }
    }

    fn call_intersection_callback(
        &mut self,
        observer: &elise::Persistent<dom::IntersectionObserver>,
        entries: &[elise::Persistent<dom::IntersectionObserverEntry>],
    ) {
        let call = self.read(|cx| {
            let callback = cx
                .intersection_callback_edge(observer.get(cx.gc))
                .embedder_word(cx.gc);
            let entries = entries
                .iter()
                .map(|entry| {
                    let entry = entry.get(cx.gc);
                    let target = cx.intersection_entry_target(entry);
                    let id = cx
                        .get_attribute(target, "id")
                        .map(|id| id.to_string())
                        .unwrap_or_default();
                    let (time, intersecting, ratio, visible) = cx.intersection_entry_values(entry);
                    let time = whole_if_near(time);
                    let rect = |rect| {
                        let [x, y, width, height] = cx.rect(rect);
                        format!("{x},{y},{width},{height}")
                    };
                    let root = cx
                        .intersection_entry_root_bounds(entry)
                        .map_or_else(|| "null".to_owned(), rect);
                    format!(
                        "{id} {time} {intersecting} {ratio} {visible} {root} {} {}",
                        rect(cx.intersection_entry_bounding_client_rect(entry)),
                        rect(cx.intersection_entry_intersection_rect(entry)),
                    )
                })
                .collect();
            (callback, entries)
        });
        self.0.listeners.intersection_log.borrow_mut().push(call);
    }

    /// A resize observer's callback of number 100 or more sets the
    /// `style` of its first entry's target to `width: 77px` (a change a
    /// callback makes).
    fn call_resize_callback(
        &mut self,
        observer: &elise::Persistent<dom::ResizeObserver>,
        entries: &[elise::Persistent<dom::ResizeObserverEntry>],
    ) {
        let call = self.read(|cx| {
            let callback = cx
                .resize_callback_edge(observer.get(cx.gc))
                .embedder_word(cx.gc);
            let entries = entries
                .iter()
                .map(|entry| {
                    let entry = entry.get(cx.gc);
                    let target = cx.resize_entry_target(entry);
                    let id = cx
                        .get_attribute(target, "id")
                        .map(|id| id.to_string())
                        .unwrap_or_default();
                    let [x, y, width, height] = cx.rect(cx.resize_entry_content_rect(entry));
                    let size = |b| {
                        let size = cx.resize_size(cx.resize_entry_size(entry, b));
                        format!("{}x{}", size.inline, size.block)
                    };
                    format!(
                        "{id} {x},{y},{width},{height} {} {} {}",
                        size(dom::ResizeObserverBox::BorderBox),
                        size(dom::ResizeObserverBox::ContentBox),
                        size(dom::ResizeObserverBox::DevicePixelContentBox),
                    )
                })
                .collect();
            (callback, entries)
        });
        let first = entries
            .first()
            .map(|entry| self.read(|cx| cx.node_id(cx.resize_entry_target(entry.get(cx.gc)))));
        let call_number = call.0;
        self.0.listeners.resize_log.borrow_mut().push(call);
        if call_number >= 100
            && let Some(target) = first
        {
            crate::geometry::fake_in(&self.0.listeners.layout, |layout| {
                if let Some(element_box) = layout.boxes.get_mut(&target) {
                    element_box.border_box.width = 77.0;
                }
            });
        }
    }

    fn call_video_frame(
        &mut self,
        request: &elise::Persistent<dom::AnimationFrame>,
        _: f64,
        metadata: Vec<(&'static str, dom_api::typed::DictValue)>,
    ) {
        let callback = self.read(|cx| {
            let edge = cx.animation_frame_callback_edge(request.get(cx.gc));
            edge.embedder_word(cx.gc)
        });
        let media_time = metadata.iter().find(|(name, _)| *name == "mediaTime");
        let hooks = &self.0.listeners.frame_hooks;
        hooks
            .borrow_mut()
            .push(format!("{callback} at {:?}", media_time.unwrap().1));
    }

    /// An animation frame callback of number 100 or more requests one of
    /// that number less 100; 200 or more cancels the handle of that number
    /// less 200.
    fn call_animation_frame(
        &mut self,
        global: &dom::GlobalRoot,
        frame: &elise::Persistent<dom::AnimationFrame>,
        time: f64,
    ) {
        let callback = self.read(|cx| {
            cx.animation_frame_callback_edge(frame.get(cx.gc))
                .embedder_word(cx.gc)
        });
        self.0
            .listeners
            .frame_log
            .borrow_mut()
            .push((callback, time));
        self.mutate(|cx| {
            let context = cx.global_context(global.get(cx.gc));
            if callback >= 200 {
                let handle = u32::try_from(callback - 200).unwrap();
                cx.take_animation_frame(context, handle);
            } else if callback >= 100 {
                let frame = cx.add_animation_frame(context);
                cx.animation_frame_callback_edge(frame)
                    .set_embedder_word(cx.gc, callback - 100);
            }
        });
    }
}

/// A host of the tests' front end, with no call.
pub fn with_host<R>(dom: &TestDom, f: impl FnOnce(&mut TestHost<'_, '_>) -> R) -> R {
    let mut front = TestFront::new(dom, This::None, &[]);
    f(&mut TestHost(&mut front))
}

/// Runs `global`'s tasks due by `now` (milliseconds since its time origin,
/// the tests' clock) by their tokens, as a scheduler would at that time
/// (`dom_api::run_task`), and those they queue that are due by then too:
/// how many ran.
pub fn run_due(dom: &TestDom, global: &dom::GlobalRoot, now: f64) -> usize {
    let at = dom
        .read(|cx| cx.instant_in(cx.global_context(global.get(cx.gc)), now))
        .expect("a time an instant can be");
    let mut ran = 0usize;
    loop {
        let due = dom.2.take_due_by(at);
        if due.is_empty() {
            return ran;
        }
        for number in due {
            let queue =
                dom.read(|cx| cx.task_numbered(cx.global_context(global.get(cx.gc)), number));
            if let Some(queue) = queue
                && with_host(dom, |host| {
                    dom_api::run_task(host, global, queue, now, number)
                })
            {
                ran += 1;
            }
        }
    }
}

/// A target's name in the tests' log: a node's name, `#window`, `#target`,
/// `#worker`.
fn target_name<'gc>(cx: &dom::Cx<'_, 'gc>, target: dom::TargetRef<'gc>) -> String {
    match target {
        dom::TargetRef::Node(node) => cx.node_name(node).to_string(),
        dom::TargetRef::Window(_) => "#window".to_owned(),
        dom::TargetRef::EventTarget(_) => "#target".to_owned(),
        dom::TargetRef::WorkerGlobal(_) => "#worker".to_owned(),
    }
}

/// The callback number a timer's string handler is kept as.
pub const STRING_HANDLER: u64 = 77;

/// The error the tests report.
pub fn error_info() -> dom::ErrorInfo {
    dom::ErrorInfo {
        message: "Error: boom".into(),
        filename: "https://example.test/a.js".into(),
        lineno: 3,
        colno: 7,
    }
}

/// An object as an edge to any type.
pub fn erase(object: ObjectRef<'_>) -> elise::Gc<'_, elise::Erased> {
    match object {
        ObjectRef::Node(node) => node.erase(),
        ObjectRef::Event(event) => event.erase(),
        ObjectRef::EventTarget(target) => target.erase(),
        ObjectRef::Window(window) => window.erase(),
        ObjectRef::RemoteWindow(window) => window.erase(),
        ObjectRef::WorkerGlobal(global) => global.erase(),
        ObjectRef::Location(location) => location.erase(),
        ObjectRef::History(history) => history.erase(),
        ObjectRef::Navigator(navigator) => navigator.erase(),
        ObjectRef::NavigatorUAData(ua) => ua.erase(),
        ObjectRef::PluginArray(plugins) => plugins.erase(),
        ObjectRef::MimeTypeArray(mime_types) => mime_types.erase(),
        ObjectRef::Plugin(plugin) => plugin.erase(),
        ObjectRef::MimeType(mime_type) => mime_type.erase(),
        ObjectRef::UserActivation(activation) => activation.erase(),
        ObjectRef::Url(url) => url.erase(),
        ObjectRef::UrlSearchParams(params) => params.erase(),
        ObjectRef::Crypto(crypto) => crypto.erase(),
        ObjectRef::SubtleCrypto(subtle) => subtle.erase(),
        ObjectRef::CryptoKey(key) => key.erase(),
        ObjectRef::IdleDeadline(deadline) => deadline.erase(),
        ObjectRef::AbortController(controller) => controller.erase(),
        ObjectRef::Headers(headers) => headers.erase(),
        ObjectRef::Request(request) => request.erase(),
        ObjectRef::Response(response) => response.erase(),
        ObjectRef::Geolocation(geolocation) => geolocation.erase(),
        ObjectRef::GeolocationPositionError(error) => error.erase(),
        ObjectRef::WakeLock(wake_lock) => wake_lock.erase(),
        ObjectRef::Permissions(permissions) => permissions.erase(),
        ObjectRef::StorageManager(storage) => storage.erase(),
        ObjectRef::Scheduling(scheduling) => scheduling.erase(),
        ObjectRef::Storage(storage) => storage.erase(),
        ObjectRef::PerformanceEntry(entry) => entry.erase(),
        ObjectRef::PerformanceObserver(observer) => observer.erase(),
        ObjectRef::PerformanceObserverEntryList(list) => list.erase(),
        ObjectRef::ReportingObserver(observer) => observer.erase(),
        ObjectRef::Report(report) => report.erase(),
        ObjectRef::ReportBody(body) => body.erase(),
        ObjectRef::PerformanceTiming(timing) => timing.erase(),
        ObjectRef::PerformanceServerTiming(timing) => timing.erase(),
        ObjectRef::HtmlCollection(collection) => collection.erase(),
        ObjectRef::NodeList(list) => list.erase(),
        ObjectRef::DomTokenList(list) => list.erase(),
        ObjectRef::DomStringMap(map) => map.erase(),
        ObjectRef::ValidityState(state) => state.erase(),
        ObjectRef::PermissionsPolicy(policy) => policy.erase(),
        ObjectRef::MediaError(error) => error.erase(),
        ObjectRef::TimeRanges(ranges) => ranges.erase(),
        ObjectRef::VideoPlaybackQuality(quality) => quality.erase(),
        ObjectRef::CssStyleDeclaration(declaration) => declaration.erase(),
        ObjectRef::MutationObserver(observer) => observer.erase(),
        ObjectRef::MutationRecord(record) => record.erase(),
        ObjectRef::DomRect(rect) => rect.erase(),
        ObjectRef::DomRectList(list) => list.erase(),
        ObjectRef::CaretPosition(position) => position.erase(),
        ObjectRef::DomImplementation(implementation) => implementation.erase(),
        ObjectRef::CssRule(rule) => rule.erase(),
        ObjectRef::CssRuleList(list) => list.erase(),
        ObjectRef::MediaList(list) => list.erase(),
        ObjectRef::KeyframeEffect(effect) => effect.erase(),
        ObjectRef::DocumentTimeline(timeline) => timeline.erase(),
        ObjectRef::StyleSheetList(list) => list.erase(),
        ObjectRef::CssStyleSheet(sheet) => sheet.erase(),
        ObjectRef::CustomElementRegistry(registry) => registry.erase(),
        ObjectRef::IntersectionObserver(observer) => observer.erase(),
        ObjectRef::IntersectionObserverEntry(entry) => entry.erase(),
        ObjectRef::ResizeObserver(observer) => observer.erase(),
        ObjectRef::ResizeObserverEntry(entry) => entry.erase(),
        ObjectRef::ResizeObserverSize(size) => size.erase(),
        ObjectRef::CanvasRenderingContext2d(context) => context.erase(),
        ObjectRef::OffscreenCanvasRenderingContext2d(context) => context.erase(),
        ObjectRef::ImageBitmap(bitmap) => bitmap.erase(),
        ObjectRef::ImageBitmapRenderingContext(context) => context.erase(),
        ObjectRef::WebGlRenderingContext(context) => context.erase(),
        ObjectRef::WebGlObject(object) => object.erase(),
        ObjectRef::WebGlExtension(object) => object.erase(),
        ObjectRef::WebGlUniformLocation(object) => object.erase(),
        ObjectRef::WebGlActiveInfo(object) => object.erase(),
        ObjectRef::WebGlShaderPrecisionFormat(object) => object.erase(),
        ObjectRef::CanvasGradient(gradient) => gradient.erase(),
        ObjectRef::CanvasPattern(pattern) => pattern.erase(),
        ObjectRef::ImageData(image_data) => image_data.erase(),
        ObjectRef::Blob(blob) => blob.erase(),
        ObjectRef::FormData(form_data) => form_data.erase(),
        ObjectRef::Path2d(path) => path.erase(),
        ObjectRef::TextMetrics(metrics) => metrics.erase(),
        ObjectRef::MessageChannel(channel) => channel.erase(),
        ObjectRef::SvgAnimatedString(animated) => animated.erase(),
        ObjectRef::SvgMatrix(matrix) => matrix.erase(),
        ObjectRef::SvgPoint(point) => point.erase(),
        ObjectRef::SvgRect(rect) => rect.erase(),
        ObjectRef::DomPoint(point) => point.erase(),
        ObjectRef::DomQuad(quad) => quad.erase(),
        ObjectRef::DomMatrix(matrix) => matrix.erase(),
        ObjectRef::NamedNodeMap(map) => map.erase(),
        ObjectRef::DomParser(parser) => parser.erase(),
        ObjectRef::XmlSerializer(serializer) => serializer.erase(),
        ObjectRef::TextDecoder(decoder) => decoder.erase(),
        ObjectRef::TextEncoder(encoder) => encoder.erase(),
        ObjectRef::Range(range) => range.erase(),
        ObjectRef::NodeIterator(iterator) => iterator.erase(),
        ObjectRef::TreeWalker(walker) => walker.erase(),
        ObjectRef::XPathEvaluator(evaluator) => evaluator.erase(),
        ObjectRef::XPathExpression(expression) => expression.erase(),
        ObjectRef::XPathResult(result) => result.erase(),
        ObjectRef::Selection(selection) => selection.erase(),
        ObjectRef::DomStringList(list) => list.erase(),
        ObjectRef::IdbKeyRange(range) => range.erase(),
        ObjectRef::IdbFactory(factory) => factory.erase(),
        ObjectRef::IdbObjectStore(store) => store.erase(),
        ObjectRef::IdbIndex(index) => index.erase(),
        ObjectRef::IdbCursor(cursor) => cursor.erase(),
        ObjectRef::FontFace(face) => face.erase(),
        ObjectRef::Screen(screen) => screen.erase(),
        ObjectRef::BarProp(bar_prop) => bar_prop.erase(),
        ObjectRef::DataTransfer(dt) => dt.erase(),
        ObjectRef::TextTrackCueList(cues) => cues.erase(),
    }
}

/// Finds a member's typed path and calls it.
struct Caller<'a, 'd> {
    interface: &'a str,
    name: &'a str,
    kind: MemberKind,
    front: &'a mut TestFront<'d>,
    found: bool,
}

impl TypedVisitor for Caller<'_, '_> {
    fn any<M: TypedMember>(&mut self) {
        // An overload's form: the one taking as many arguments as given
        // (WebIDL's overload resolution, by the count first).
        let desc = &dom_api::INTERFACES[M::INTERFACE].members[M::MEMBER];
        let given = self.front.args.len();
        let forms = dom_api::INTERFACES[M::INTERFACE]
            .members
            .iter()
            .filter(|member| member.name == M::NAME && member.kind == M::KIND)
            .count();
        let this_form = forms < 2 || (desc.required() <= given && given <= desc.params.len());
        if dom_api::INTERFACES[M::INTERFACE].name == self.interface
            && M::NAME == self.name
            && M::KIND == self.kind
            && this_form
        {
            assert!(!self.found, "one typed path a member");
            self.found = true;
            M::call(self.front);
        }
    }
}

/// `INTERFACES[interface]`'s member `name` of `kind`, called on `this` with
/// `args`: what it returned, or threw.
pub fn call(
    dom: &mut TestDom,
    this: &std::rc::Rc<NodeRoot>,
    interface: &str,
    name: &str,
    kind: MemberKind,
    args: &[Arg],
) -> Result<Ret, ApiError> {
    call_with_hooks(dom, this, interface, name, kind, args).0
}

/// `call`, and what it asked of its front end beyond that.
pub fn call_with_hooks(
    dom: &mut TestDom,
    this: &std::rc::Rc<NodeRoot>,
    interface: &str,
    name: &str,
    kind: MemberKind,
    args: &[Arg],
) -> (Result<Ret, ApiError>, Hooks) {
    call_on(dom, This::Node(this.clone()), interface, name, kind, args)
}

/// `call_with_hooks` with `this` of any kind (none for a constructor).
pub fn call_on(
    dom: &mut TestDom,
    this: This,
    interface: &str,
    name: &str,
    kind: MemberKind,
    args: &[Arg],
) -> (Result<Ret, ApiError>, Hooks) {
    let mut front = TestFront::new(dom, this, args);
    let mut caller = Caller {
        interface,
        name,
        kind,
        front: &mut front,
        found: false,
    };
    dom_api::visit_typed(&mut caller);
    assert!(
        caller.found,
        "{interface}.{name} ({kind:?}) has a typed path"
    );
    let result = match (front.ret, front.thrown) {
        (Some(ret), None) => Ok(ret),
        // A setter gives nothing back (V8's setters return nothing).
        (None, None) if kind == MemberKind::Setter => Ok(Ret::Undefined),
        (None, Some(error)) => Err(error),
        (ret, thrown) => panic!("returned {ret:?} and threw {thrown:?}"),
    };
    assert_eq!(
        front.hooks.finished,
        result.is_ok(),
        "finished unless it threw"
    );
    (result, front.hooks)
}

/// A getter's value.
pub fn get(dom: &mut TestDom, this: &std::rc::Rc<NodeRoot>, interface: &str, name: &str) -> Ret {
    call(dom, this, interface, name, MemberKind::Getter, &[]).unwrap()
}

/// A setter's call.
pub fn set(
    dom: &mut TestDom,
    this: &std::rc::Rc<NodeRoot>,
    interface: &str,
    name: &str,
    value: Arg,
) -> Result<(), ApiError> {
    call(dom, this, interface, name, MemberKind::Setter, &[value]).map(|ret| {
        assert!(matches!(ret, Ret::Undefined), "a setter returns nothing");
    })
}

/// A method's call.
pub fn method(
    dom: &mut TestDom,
    this: &std::rc::Rc<NodeRoot>,
    interface: &str,
    name: &str,
    args: &[Arg],
) -> Result<Ret, ApiError> {
    call(dom, this, interface, name, MemberKind::Method, args)
}

/// A new document's root (`html`: an HTML document, else an XML one).
pub fn document(dom: &mut TestDom, html: bool) -> std::rc::Rc<NodeRoot> {
    std::rc::Rc::new(dom.mutate(|cx| cx.root(cx.create_document(html))))
}

/// A root as an argument.
pub fn node(root: &NodeRoot, dom: &mut TestDom) -> Arg {
    Arg::Node(std::rc::Rc::new(dom.mutate(|cx| cx.root(root.get(cx.gc)))))
}

/// A result's node, rooted, to call members on.
pub fn rc(ret: Ret) -> std::rc::Rc<NodeRoot> {
    match ret {
        Ret::Node(node) => std::rc::Rc::new(node),
        other => panic!("not a node: {other:?}"),
    }
}

/// The `DOMException` name of `error`.
pub fn exception(error: ApiError) -> &'static str {
    match error {
        ApiError::Dom(exception) => exception.name.name(),
        ApiError::Type(message) => panic!("a TypeError: {message}"),
        ApiError::Range(message) => panic!("a RangeError: {message}"),
        ApiError::Aborted(_) => panic!("an aborted signal's reason"),
        ApiError::Thrown => panic!("what script threw"),
    }
}

/// `time` as the whole milliseconds it is a tick (100 µs) from, if it is:
/// the times the tests give are whole, and coarsening moves one by a tick
/// at most (`clamp_time`'s jitter rounds some up, and the time origin is
/// clamped too).
pub fn whole_if_near(time: f64) -> f64 {
    let whole = time.round();
    if (time - whole).abs() <= 0.100_001 {
        whole
    } else {
        time
    }
}
