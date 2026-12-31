//! A member's call through V8's callback info alone (Blink's generated
//! callbacks take `v8::FunctionCallbackInfo` and keep the rest in locals):
//! the one front end of V8's, which every member's call runs on.
//!
//! It holds the info alone: no scope of rusty_v8's, nothing kept across
//! the call's script. A
//! result the operation can't give (V8 would allocate) is the member's
//! own, carried out of the operation by its return type
//! (`dom_api::RetType::Pending`: a `PendingString`, a node's root, a
//! number) and handed back to `finish_string`, `finish_node` or
//! `finish_number`; a member that gives none carries nothing. The isolate, the receiver, the arguments and the result
//! are read from the info where they are used. What allocates in V8,
//! throws or runs script (an argument to convert or copy, a string V8 has
//! no copy of, a node with no wrapper, an error, an element's reactions)
//! makes a scope then, out of line, and is done in it (`front::Scoped`);
//! a member that runs script makes one for each call into script
//! (`ScriptFront`).

use std::ops::Range;

use bindings::InfoState;
use dom::{
    DomString, EventTargetImpl, NameId, Node, NodeRef, NodeRoot, ObjectRef, ObjectRoot, TargetRef,
    Window, names,
};
use dom_api::typed::{ListNumber, NumberListTaken, NumberVec, Slice};
use dom_api::{AnyArg, ApiCx, ApiError, Callback, DictFront, Front, FrontTypes, OpFront};
use elise::JsEdge;
use elise::Persistent;

use crate::front::{self, Checked};
use crate::state::{self, Caches, State};
use crate::strings::ArgString;
use crate::templates;

thread_local! {
    /// The scopes the info front end made on this thread only to tell V8
    /// the DOM's heap's size (`InfoFront::report`), for the tests. Counted
    /// in debug builds only.
    static SIZE_REPORT_SCOPES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many scopes this thread's member calls made only to tell V8 how
/// much the DOM's heap grew or shrank: what a test counting a call's
/// scopes takes off, as these come whenever a GC ran before the call
/// (V8's, at its own times under the stress flags). `None` in release
/// builds. For tests.
pub fn size_report_scopes_for_testing() -> Option<u64> {
    cfg!(debug_assertions).then(|| SIZE_REPORT_SCOPES.get())
}

/// A string the operation couldn't give V8 (it would allocate one): what
/// `InfoFront::finish_string` makes after.
pub(crate) enum PendingString {
    /// A string V8 has no copy of.
    String(DomString),
    /// A name's string, not made yet.
    Name(NameId, DomString),
    /// Text computed for the call, or a constant: no string of the DOM's.
    Fresh(std::borrow::Cow<'static, str>),
}

/// A node the operation couldn't give V8: what `InfoFront::finish_node`
/// makes after.
pub(crate) enum PendingNode {
    /// A node of the callback's realm with no wrapper (most such are),
    /// rooted, and its interface: its wrapper is a copy of the realm's
    /// boilerplate, made with no scope, in an operation of its own.
    Node(NodeRoot, usize),
    /// As `Node`, of another realm: the whole front end's to make there.
    /// (A variant, not a flag: what a getter hands back stays two words.)
    Elsewhere(NodeRoot, usize),
    /// A custom element `createElement` is to construct with its
    /// definition's constructor, in the document.
    Construct(Persistent<dom::CustomElementDefinition>, NodeRoot),
}

/// What an info callback is, known as a member's callback is made (the
/// front end is of one): a method, whose receiver V8 checked against its
/// signature; a static operation, which has none; a constructor, whose
/// `this` is the new object V8 made for the call; an indexed getter's
/// interceptor, whose one argument is the index.
pub(crate) trait InfoKind<'s>: Sized + 'static {
    /// V8's callback info (`bindings::StateInfo`, `StateIndexInfo`).
    type Info: InfoState<'s, State>;
    /// The receiver, the new object, or nothing.
    type This: Copy;
    /// What the whole front end reads the call from, and what of the
    /// info it is made of (itself, or with a scope: an index's number).
    type Args: front::CallArgs<'s>;
    type Seed;
    /// What the kind's call notes as its result is given (an indexed
    /// getter: whether there was no item).
    type Noted: Default;

    fn this(info: &Self::Info) -> Self::This;
    fn seed(info: &Self::Info) -> Self::Seed;
    fn args(seed: Self::Seed, scope: &mut v8::PinScope<'s, '_>) -> Self::Args;
    /// How many arguments the call has, and one of them.
    fn length(info: &Self::Info) -> usize;
    fn arg(info: &Self::Info, index: usize) -> v8::Local<'s, v8::Value>;
    /// Argument `index` as a number the info holds as one (an indexed
    /// getter's index), which no handle is made of.
    #[inline(always)]
    fn number_arg(_: &Self::Info, _: usize) -> Option<u32> {
        None
    }
    /// The receiver made the DOM's, if it is a `T`.
    fn this_as<'gc, T: elise::HeapType>(
        no_gc: &mut bindings::InfoNoGc<'_, 's>,
        cx: &ApiCx<'_, 'gc>,
        this: Self::This,
    ) -> Option<elise::Gc<'gc, T>>;
    /// The call's `this` object, whatever V8 checked of it.
    fn this_object(info: &Self::Info) -> v8::Local<'s, v8::Object>;
    /// A constructor's new object, which the object it makes is wrapped
    /// by.
    fn new_object(this: Self::This) -> v8::Local<'s, v8::Object>;
    /// A constructor's `new.target`.
    fn new_target(this: Self::This) -> v8::Local<'s, v8::Value>;
    /// The result is null: an indexed getter's no item, a named getter's
    /// no property.
    #[inline(always)]
    fn note_null(_: &mut Self::Noted) {}
    /// The result is an empty string: an indexed getter's no item (a
    /// named getter's is a value).
    #[inline(always)]
    fn note_empty(_: &mut Self::Noted) {}
    /// The result is a value there is (a string, a node, an object):
    /// whether the kind only asks that, and takes it noted in the
    /// result's place (a named property's query: no value of V8's is
    /// made for it).
    #[inline(always)]
    fn note_some(_: &mut Self::Noted) -> bool {
        false
    }
    /// The call threw.
    #[inline(always)]
    fn note_thrown(_: &mut Self::Noted) {}
    /// The result is a boolean; whether it is the callback's to return
    /// (a named setter's says whether it took the name: noted, not
    /// returned).
    #[inline(always)]
    fn note_bool(_: &mut Self::Noted, _: bool) -> bool {
        true
    }
}

/// A method's (an attribute's accessor's).
pub(crate) struct Method;
/// A static operation's.
pub(crate) struct Static;
/// A constructor's.
pub(crate) struct Construct;
/// A legacy caller's (`document.all(..)`): its `this` the object called,
/// whatever called it.
pub(crate) struct Called;
/// A pair iterator's step (`next()`, a turn of `forEach`): the
/// interface's pairs member called on the iterator's target with an
/// index, in a function's callback.
pub(crate) struct Pair;

/// What a pair iterator's step calls its member with: the function's
/// callback info, the target and the index.
pub(crate) struct PairInfo<'s> {
    pub(crate) info: bindings::StateInfo<'s, State, bindings::Unsigned>,
    pub(crate) target: v8::Local<'s, v8::Object>,
    pub(crate) index: u32,
}

/// The function's info's.
impl<'s> InfoState<'s, State> for PairInfo<'s> {
    #[inline(always)]
    fn isolate(&mut self) -> &mut v8::Isolate {
        self.info.isolate()
    }

    #[inline(always)]
    fn state(&mut self) -> (&State, bindings::InfoNoGc<'_, 's>) {
        self.info.state()
    }

    #[inline(always)]
    fn state_mut(&mut self) -> (&mut State, bindings::InfoNoGc<'_, 's>) {
        self.info.state_mut()
    }

    fn with_scope<R>(
        &mut self,
        f: impl FnOnce(bindings::StateScope<'_, 's, 's, State>, v8::ReturnValue<'s, v8::Value>) -> R,
    ) -> R {
        self.info.with_scope(f)
    }

    fn handles(&mut self) -> bindings::InfoHandles<'_, 's> {
        InfoState::handles(&mut self.info)
    }

    fn return_number(&mut self, value: f64) {
        InfoState::return_number(&mut self.info, value);
    }
}
/// An indexed getter's interceptor's.
pub(crate) struct IndexedGet;

/// A function's argument `index`, undefined past the last.
#[inline(always)]
fn function_arg<'s, K>(
    info: &bindings::StateInfo<'s, State, K>,
    index: usize,
) -> v8::Local<'s, v8::Value> {
    front::arg(&info.args(), index)
}

#[inline(always)]
fn function_length<K>(info: &bindings::StateInfo<'_, State, K>) -> usize {
    usize::try_from(info.args().length()).unwrap_or(0)
}

impl<'s> InfoKind<'s> for Method {
    type Info = bindings::StateInfo<'s, State>;
    type This = bindings::Receiver<'s>;
    type Args = Checked<'s>;
    type Seed = Checked<'s>;
    type Noted = ();

    #[inline(always)]
    fn this(info: &Self::Info) -> Self::This {
        info.receiver()
    }

    #[inline(always)]
    fn seed(info: &Self::Info) -> Checked<'s> {
        Checked {
            args: info.args(),
            this: info.receiver(),
        }
    }

    #[inline(always)]
    fn args(seed: Checked<'s>, _: &mut v8::PinScope<'s, '_>) -> Checked<'s> {
        seed
    }

    #[inline(always)]
    fn length(info: &Self::Info) -> usize {
        function_length(info)
    }

    #[inline(always)]
    fn arg(info: &Self::Info, index: usize) -> v8::Local<'s, v8::Value> {
        function_arg(info, index)
    }

    /// The receiver V8 checked against the function's signature: its map
    /// isn't read again, only its tag (`bindings::unwrap_receiver`).
    #[inline(always)]
    fn this_as<'gc, T: elise::HeapType>(
        no_gc: &mut bindings::InfoNoGc<'_, 's>,
        cx: &ApiCx<'_, 'gc>,
        this: Self::This,
    ) -> Option<elise::Gc<'gc, T>> {
        no_gc.unwrap_receiver::<T>(cx.gc, this)
    }

    #[inline(always)]
    fn this_object(info: &Self::Info) -> v8::Local<'s, v8::Object> {
        info.args().this()
    }

    fn new_object(_: Self::This) -> v8::Local<'s, v8::Object> {
        unreachable!("a method constructs nothing")
    }

    fn new_target(_: Self::This) -> v8::Local<'s, v8::Value> {
        unreachable!("a method has no `new.target`")
    }
}

impl<'s> InfoKind<'s> for Called {
    type Info = bindings::StateInfo<'s, State, bindings::Unsigned>;
    type This = v8::Local<'s, v8::Object>;
    type Args = v8::FunctionCallbackArguments<'s>;
    type Seed = v8::FunctionCallbackArguments<'s>;
    type Noted = ();

    #[inline(always)]
    fn this(info: &Self::Info) -> Self::This {
        info.args().this()
    }

    #[inline(always)]
    fn seed(info: &Self::Info) -> Self::Seed {
        info.args()
    }

    #[inline(always)]
    fn args(seed: Self::Seed, _: &mut v8::PinScope<'s, '_>) -> Self::Args {
        seed
    }

    #[inline(always)]
    fn length(info: &Self::Info) -> usize {
        function_length(info)
    }

    #[inline(always)]
    fn arg(info: &Self::Info, index: usize) -> v8::Local<'s, v8::Value> {
        function_arg(info, index)
    }

    /// The object called, which nothing checked: unwrapped whole (its
    /// map read, then its tag).
    #[inline(always)]
    fn this_as<'gc, T: elise::HeapType>(
        no_gc: &mut bindings::InfoNoGc<'_, 's>,
        cx: &ApiCx<'_, 'gc>,
        this: Self::This,
    ) -> Option<elise::Gc<'gc, T>> {
        no_gc.unwrap::<T>(cx.gc, this)
    }

    #[inline(always)]
    fn this_object(info: &Self::Info) -> v8::Local<'s, v8::Object> {
        info.args().this()
    }

    fn new_object(_: Self::This) -> v8::Local<'s, v8::Object> {
        unreachable!("a legacy caller constructs nothing")
    }

    fn new_target(_: Self::This) -> v8::Local<'s, v8::Value> {
        unreachable!("a legacy caller has no `new.target`")
    }
}

impl<'s> InfoKind<'s> for Pair {
    type Info = PairInfo<'s>;
    /// The iterator's target: what `entries` kept of its receiver, which
    /// is no `Receiver` (unwrapped whole).
    type This = v8::Local<'s, v8::Object>;
    type Args = front::IndexArgs<'s>;
    /// The target and the index.
    type Seed = (v8::Local<'s, v8::Object>, u32);
    type Noted = ();

    #[inline(always)]
    fn this(info: &Self::Info) -> Self::This {
        info.target
    }

    #[inline(always)]
    fn seed(info: &Self::Info) -> Self::Seed {
        (info.target, info.index)
    }

    /// The index a number of V8's, made now.
    fn args((this, index): Self::Seed, scope: &mut v8::PinScope<'s, '_>) -> Self::Args {
        front::IndexArgs {
            index: v8::Integer::new_from_unsigned(scope, index).into(),
            this,
            undefined: v8::undefined(scope).into(),
        }
    }

    #[inline(always)]
    fn length(_: &Self::Info) -> usize {
        1
    }

    fn arg(_: &Self::Info, _: usize) -> v8::Local<'s, v8::Value> {
        unreachable!("a pairs member's argument is its index, read as a number")
    }

    #[inline(always)]
    fn number_arg(info: &Self::Info, index: usize) -> Option<u32> {
        (index == 0).then_some(info.index)
    }

    #[inline(always)]
    fn this_as<'gc, T: elise::HeapType>(
        no_gc: &mut bindings::InfoNoGc<'_, 's>,
        cx: &ApiCx<'_, 'gc>,
        this: Self::This,
    ) -> Option<elise::Gc<'gc, T>> {
        no_gc.unwrap::<T>(cx.gc, this)
    }

    #[inline(always)]
    fn this_object(info: &Self::Info) -> v8::Local<'s, v8::Object> {
        info.target
    }

    fn new_object(_: Self::This) -> v8::Local<'s, v8::Object> {
        unreachable!("a pairs member constructs nothing")
    }

    fn new_target(_: Self::This) -> v8::Local<'s, v8::Value> {
        unreachable!("a pairs member has no `new.target`")
    }
}

impl<'s> InfoKind<'s> for Static {
    type Info = bindings::StateInfo<'s, State, bindings::Unsigned>;
    type This = ();
    type Args = v8::FunctionCallbackArguments<'s>;
    type Seed = v8::FunctionCallbackArguments<'s>;
    type Noted = ();

    #[inline(always)]
    fn this(_: &Self::Info) {}

    #[inline(always)]
    fn seed(info: &Self::Info) -> Self::Seed {
        info.args()
    }

    #[inline(always)]
    fn args(seed: Self::Seed, _: &mut v8::PinScope<'s, '_>) -> Self::Args {
        seed
    }

    #[inline(always)]
    fn length(info: &Self::Info) -> usize {
        function_length(info)
    }

    #[inline(always)]
    fn arg(info: &Self::Info, index: usize) -> v8::Local<'s, v8::Value> {
        function_arg(info, index)
    }

    fn this_as<'gc, T: elise::HeapType>(
        _: &mut bindings::InfoNoGc<'_, 's>,
        _: &ApiCx<'_, 'gc>,
        (): (),
    ) -> Option<elise::Gc<'gc, T>> {
        unreachable!("a static operation has no receiver")
    }

    #[inline(always)]
    fn this_object(info: &Self::Info) -> v8::Local<'s, v8::Object> {
        info.args().this()
    }

    fn new_object((): ()) -> v8::Local<'s, v8::Object> {
        unreachable!("a static operation constructs nothing")
    }

    fn new_target((): ()) -> v8::Local<'s, v8::Value> {
        unreachable!("a static operation has no `new.target`")
    }
}

impl<'s> InfoKind<'s> for Construct {
    type Info = bindings::StateInfo<'s, State, bindings::Unsigned>;
    /// The call's `this`: called with `new` (`InfoFront::construct`
    /// checked), the object V8 made of the interface's instance template
    /// (with `new.target`'s prototype, a subclass's), wrapping nothing;
    /// and `new.target`.
    type This = (v8::Local<'s, v8::Object>, v8::Local<'s, v8::Value>);
    type Args = v8::FunctionCallbackArguments<'s>;
    type Seed = v8::FunctionCallbackArguments<'s>;
    type Noted = ();

    #[inline(always)]
    fn this(info: &Self::Info) -> Self::This {
        let args = info.args();
        (args.this(), args.new_target())
    }

    #[inline(always)]
    fn seed(info: &Self::Info) -> Self::Seed {
        info.args()
    }

    #[inline(always)]
    fn args(seed: Self::Seed, _: &mut v8::PinScope<'s, '_>) -> Self::Args {
        seed
    }

    #[inline(always)]
    fn length(info: &Self::Info) -> usize {
        function_length(info)
    }

    #[inline(always)]
    fn arg(info: &Self::Info, index: usize) -> v8::Local<'s, v8::Value> {
        function_arg(info, index)
    }

    fn this_as<'gc, T: elise::HeapType>(
        _: &mut bindings::InfoNoGc<'_, 's>,
        _: &ApiCx<'_, 'gc>,
        _: Self::This,
    ) -> Option<elise::Gc<'gc, T>> {
        unreachable!("a constructor has no receiver")
    }

    #[inline(always)]
    fn this_object(info: &Self::Info) -> v8::Local<'s, v8::Object> {
        info.args().this()
    }

    #[inline(always)]
    fn new_object((this, _): Self::This) -> v8::Local<'s, v8::Object> {
        this
    }

    #[inline(always)]
    fn new_target((_, new_target): Self::This) -> v8::Local<'s, v8::Value> {
        new_target
    }
}

/// Whether an indexed getter's result was no item (null, or an empty
/// string: `InfoKind::note_no_item`).
#[derive(Default)]
pub(crate) struct NoItem(pub(crate) bool);

impl<'s> InfoKind<'s> for IndexedGet {
    type Info = bindings::StateIndexInfo<'s, State>;
    /// The interceptor's holder: an object of the template's.
    type This = bindings::Receiver<'s>;
    type Args = front::IndexArgs<'s>;
    /// The holder and the index.
    type Seed = (bindings::Receiver<'s>, u32);
    type Noted = NoItem;

    #[inline(always)]
    fn this(info: &Self::Info) -> Self::This {
        info.holder()
    }

    #[inline(always)]
    fn seed(info: &Self::Info) -> Self::Seed {
        (info.holder(), info.index())
    }

    /// The index a number of V8's, made now.
    fn args((this, index): Self::Seed, scope: &mut v8::PinScope<'s, '_>) -> Self::Args {
        front::IndexArgs {
            index: v8::Integer::new_from_unsigned(scope, index).into(),
            this: this.object(),
            undefined: v8::undefined(scope).into(),
        }
    }

    #[inline(always)]
    fn length(_: &Self::Info) -> usize {
        1
    }

    fn arg(_: &Self::Info, _: usize) -> v8::Local<'s, v8::Value> {
        unreachable!("an indexed getter's argument is its index, read as a number")
    }

    #[inline(always)]
    fn number_arg(info: &Self::Info, index: usize) -> Option<u32> {
        (index == 0).then(|| info.index())
    }

    #[inline(always)]
    fn this_as<'gc, T: elise::HeapType>(
        no_gc: &mut bindings::InfoNoGc<'_, 's>,
        cx: &ApiCx<'_, 'gc>,
        this: Self::This,
    ) -> Option<elise::Gc<'gc, T>> {
        no_gc.unwrap_receiver::<T>(cx.gc, this)
    }

    #[inline(always)]
    fn this_object(info: &Self::Info) -> v8::Local<'s, v8::Object> {
        info.holder().object()
    }

    fn new_object(_: Self::This) -> v8::Local<'s, v8::Object> {
        unreachable!("an indexed getter constructs nothing")
    }

    fn new_target(_: Self::This) -> v8::Local<'s, v8::Value> {
        unreachable!("an indexed getter has no `new.target`")
    }

    #[inline(always)]
    fn note_null(noted: &mut NoItem) {
        noted.0 = true;
    }

    #[inline(always)]
    fn note_empty(noted: &mut NoItem) {
        noted.0 = true;
    }
}

/// A named property's getter's interceptor's (`object.name`).
pub(crate) struct NamedGet;
/// A named property's setter's (`object.name = value`).
pub(crate) struct NamedSet;

/// What a named setter did: whether it gave `false` (it didn't take the
/// name, an ordinary property's), and whether it threw.
#[derive(Default)]
pub(crate) struct Assigned {
    pub(crate) declined: bool,
    pub(crate) threw: bool,
}

/// What the named kinds share: the info, the holder, the arguments.
macro_rules! named_kind {
    () => {
        type Info = bindings::StateNameInfo<'s, State>;
        /// The interceptor's holder: an object of the template's.
        type This = bindings::Receiver<'s>;
        type Args = front::NameArgs<'s>;
        /// The holder, the name and a setter's value.
        type Seed = (
            bindings::Receiver<'s>,
            v8::Local<'s, v8::Value>,
            Option<v8::Local<'s, v8::Value>>,
        );

        #[inline(always)]
        fn this(info: &Self::Info) -> Self::This {
            info.holder()
        }

        #[inline(always)]
        fn seed(info: &Self::Info) -> Self::Seed {
            (info.holder(), info.name().into(), info.value())
        }

        fn args((this, name, value): Self::Seed, scope: &mut v8::PinScope<'s, '_>) -> Self::Args {
            front::NameArgs {
                name,
                value,
                this,
                undefined: v8::undefined(scope).into(),
            }
        }

        #[inline(always)]
        fn length(info: &Self::Info) -> usize {
            if info.value().is_some() { 2 } else { 1 }
        }

        /// The name, then a setter's value (each call reads no other).
        #[inline(always)]
        fn arg(info: &Self::Info, index: usize) -> v8::Local<'s, v8::Value> {
            match (index, info.value()) {
                (0, _) => info.name().into(),
                (_, Some(value)) => value,
                (_, None) => unreachable!("a named getter's argument is the name"),
            }
        }

        #[inline(always)]
        fn this_as<'gc, T: elise::HeapType>(
            no_gc: &mut bindings::InfoNoGc<'_, 's>,
            cx: &ApiCx<'_, 'gc>,
            this: Self::This,
        ) -> Option<elise::Gc<'gc, T>> {
            no_gc.unwrap_receiver::<T>(cx.gc, this)
        }

        #[inline(always)]
        fn this_object(info: &Self::Info) -> v8::Local<'s, v8::Object> {
            info.holder().object()
        }

        fn new_object(_: Self::This) -> v8::Local<'s, v8::Object> {
            unreachable!("a named property's operation constructs nothing")
        }

        fn new_target(_: Self::This) -> v8::Local<'s, v8::Value> {
            unreachable!("a named property's operation has no `new.target`")
        }
    };
}

impl<'s> InfoKind<'s> for NamedGet {
    named_kind!();
    type Noted = NoItem;

    /// No property of the name: V8 looks on.
    #[inline(always)]
    fn note_null(noted: &mut NoItem) {
        noted.0 = true;
    }
}

impl<'s> InfoKind<'s> for NamedSet {
    named_kind!();
    type Noted = Assigned;

    #[inline(always)]
    fn note_bool(noted: &mut Assigned, took: bool) -> bool {
        noted.declined = !took;
        false
    }

    #[inline(always)]
    fn note_thrown(noted: &mut Assigned) {
        noted.threw = true;
    }
}

/// Whether a named getter gives a value for the name, asked alone (a
/// named property's query, and its deleter's first step).
pub(crate) struct NamedHas;

/// What `NamedHas` found.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Has {
    /// No property of the name (the getter's null, or undefined).
    #[default]
    No,
    Yes,
    /// The getter threw.
    Threw,
}

impl<'s> InfoKind<'s> for NamedHas {
    named_kind!();
    type Noted = Has;

    /// A named getter's empty string is a value.
    #[inline(always)]
    fn note_empty(noted: &mut Has) {
        *noted = Has::Yes;
    }

    #[inline(always)]
    fn note_some(noted: &mut Has) -> bool {
        *noted = Has::Yes;
        true
    }

    #[inline(always)]
    fn note_thrown(noted: &mut Has) {
        *noted = Has::Threw;
    }
}

/// Whether the call threw.
#[derive(Default)]
pub(crate) struct Thrown(pub(crate) bool);

/// A named deleter's.
pub(crate) struct NamedDelete;

impl<'s> InfoKind<'s> for NamedDelete {
    named_kind!();
    type Noted = Thrown;

    #[inline(always)]
    fn note_thrown(noted: &mut Thrown) {
        noted.0 = true;
    }
}

/// The interceptors' callbacks that take no name: the supported names'
/// member (`Names`, no argument), and an indexed setter's (`IndexedSet`:
/// the index and the value assigned).
pub(crate) struct Names;
pub(crate) struct IndexedSet;

/// What the two share: the info, the holder, the arguments made for the
/// slow paths (the index a number of V8's, made then).
macro_rules! index_info_kind {
    () => {
        type Info = bindings::StateIndexInfo<'s, State>;
        /// The interceptor's holder: an object of the template's.
        type This = bindings::Receiver<'s>;
        type Args = front::NameArgs<'s>;
        /// The holder, the index and a setter's value.
        type Seed = (
            bindings::Receiver<'s>,
            u32,
            Option<v8::Local<'s, v8::Value>>,
        );
        type Noted = ();

        #[inline(always)]
        fn this(info: &Self::Info) -> Self::This {
            info.holder()
        }

        #[inline(always)]
        fn seed(info: &Self::Info) -> Self::Seed {
            (info.holder(), info.index(), info.value())
        }

        fn args((this, index, value): Self::Seed, scope: &mut v8::PinScope<'s, '_>) -> Self::Args {
            front::NameArgs {
                name: v8::Integer::new_from_unsigned(scope, index).into(),
                value,
                this,
                undefined: v8::undefined(scope).into(),
            }
        }

        #[inline(always)]
        fn this_as<'gc, T: elise::HeapType>(
            no_gc: &mut bindings::InfoNoGc<'_, 's>,
            cx: &ApiCx<'_, 'gc>,
            this: Self::This,
        ) -> Option<elise::Gc<'gc, T>> {
            no_gc.unwrap_receiver::<T>(cx.gc, this)
        }

        #[inline(always)]
        fn this_object(info: &Self::Info) -> v8::Local<'s, v8::Object> {
            info.holder().object()
        }

        fn new_object(_: Self::This) -> v8::Local<'s, v8::Object> {
            unreachable!("an interceptor's operation constructs nothing")
        }

        fn new_target(_: Self::This) -> v8::Local<'s, v8::Value> {
            unreachable!("an interceptor's operation has no `new.target`")
        }
    };
}

impl<'s> InfoKind<'s> for Names {
    index_info_kind!();

    #[inline(always)]
    fn length(_: &Self::Info) -> usize {
        0
    }

    fn arg(_: &Self::Info, _: usize) -> v8::Local<'s, v8::Value> {
        unreachable!("the supported names' member takes no argument")
    }
}

impl<'s> InfoKind<'s> for IndexedSet {
    index_info_kind!();

    #[inline(always)]
    fn length(_: &Self::Info) -> usize {
        2
    }

    /// The value assigned; the index is read as the number it is.
    #[inline(always)]
    fn arg(info: &Self::Info, index: usize) -> v8::Local<'s, v8::Value> {
        match (index, info.value()) {
            (1, Some(value)) => value,
            _ => unreachable!("an indexed setter's arguments are the index and the value"),
        }
    }

    #[inline(always)]
    fn number_arg(info: &Self::Info, index: usize) -> Option<u32> {
        (index == 0).then(|| info.index())
    }
}

/// A plain member's call out of its operation.
pub(crate) struct InfoFront<'s, K: InfoKind<'s> = Method> {
    info: K::Info,
    /// Whether the member asks for the current realm's window or execution
    /// context (`Front::prepare_window`, a static operation's): told before
    /// the operation, found in it (`InfoOp::realm_window`). Known as the
    /// member's call is expanded.
    window: bool,
    /// The window of another realm than the current one that the member
    /// asks for instead (`Front::prepare_relevant_window`, the incumbent's,
    /// the entry's): its global, found before the operation.
    other_window: Option<v8::Local<'s, v8::Object>>,
    /// The incumbent realm's window, as well as the entry's
    /// (`Front::prepare_entry_and_incumbent_windows`).
    incumbent_window: Option<v8::Local<'s, v8::Object>>,
    /// A timer's handler that is a string (`Front::timer_handler_arg`):
    /// what its check needs, and the fetch options of the script that
    /// made it.
    string_timer: Option<StringTimerArg<'s>>,
    /// What the call notes as its result is given.
    noted: K::Noted,
}

/// A string timer's, read before the operation (`InfoFront::
/// timer_handler_arg`).
pub(crate) struct StringTimerArg<'s> {
    check: Option<dom_api::StringTimer>,
    /// The calling script's base URL, credentials mode, referrer policy
    /// and nonce, as strings (empty for none); none for no script's.
    options: Option<v8::Local<'s, v8::Array>>,
}

/// A plain member's call in its operation: what of V8 it may use and the
/// result (`InfoNoGc`), the receiver, and the state's caches it reads.
pub(crate) struct InfoOp<'o, 's, K: InfoKind<'s> = Method> {
    no_gc: bindings::InfoNoGc<'o, 's>,
    this: K::This,
    window: bool,
    other_window: Option<v8::Local<'s, v8::Object>>,
    incumbent_window: Option<v8::Local<'s, v8::Object>>,
    string_timer: Option<StringTimerArg<'s>>,
    noted: &'o mut K::Noted,
    caches: &'o mut Caches,
}

impl<'s, K: InfoKind<'s>> FrontTypes for InfoFront<'s, K> {
    // Every member is called through it: no method is left a stub.
    const STUBS: bool = false;
    type Str = ArgString<'s>;
    type Node = v8::Local<'s, v8::Object>;
    type Dict = v8::Local<'s, v8::Object>;
    type PendingString = PendingString;
    type PendingNode = PendingNode;
    /// A number that is no Smi.
    type PendingNumber = f64;
    /// An object with no wrapper, rooted, and its interface.
    type PendingObject = (ObjectRoot, usize);
    /// A new node's wrapper made ahead of the operation, and its
    /// interface; none for a call on another realm's object.
    type PreparedNode = Option<(bindings::NewWrapper<'s>, usize)>;
    /// The argument itself: an object, or a timer's string.
    type Callback = v8::Local<'s, v8::Value>;
    /// The argument itself (or a dictionary's member's value).
    type Any = v8::Local<'s, v8::Value>;
    /// The arguments in a new array, made by the whole front end.
    type Rest = v8::Local<'s, v8::Array>;
}

impl<'s, K: InfoKind<'s>> FrontTypes for InfoOp<'_, 's, K> {
    // Every member is called through it: no method is left a stub.
    const STUBS: bool = false;
    type Str = ArgString<'s>;
    type Node = v8::Local<'s, v8::Object>;
    type Dict = v8::Local<'s, v8::Object>;
    type PendingString = PendingString;
    type PendingNode = PendingNode;
    /// A number that is no Smi.
    type PendingNumber = f64;
    /// An object with no wrapper, rooted, and its interface.
    type PendingObject = (ObjectRoot, usize);
    /// A new node's wrapper made ahead of the operation, and its
    /// interface; none for a call on another realm's object.
    type PreparedNode = Option<(bindings::NewWrapper<'s>, usize)>;
    /// The argument itself: an object, or a timer's string.
    type Callback = v8::Local<'s, v8::Value>;
    /// The argument itself (or a dictionary's member's value).
    type Any = v8::Local<'s, v8::Value>;
    /// The arguments in a new array, made by the whole front end.
    type Rest = v8::Local<'s, v8::Array>;
}

impl<'s, K: InfoKind<'s>> InfoFront<'s, K> {
    #[inline(always)]
    pub(crate) fn new(info: K::Info) -> Self {
        // Every way into script counts itself (`listeners::run_callback`
        // and the engine's entries): a member called with none counted
        // would run a microtask checkpoint where HTML has none.
        debug_assert!(
            bindings::trace::in_script(),
            "a DOM member is called from script that the engine didn't count as entered"
        );
        Self {
            info,
            window: false,
            other_window: None,
            incumbent_window: None,
            string_timer: None,
            noted: K::Noted::default(),
        }
    }

    /// What the call noted as its result was given.
    #[inline(always)]
    pub(crate) fn noted(&self) -> &K::Noted {
        &self.noted
    }

    /// The info back, the member's call over: for a callback that goes on
    /// after it (a pair iterator's step).
    pub(crate) fn into_info(self) -> K::Info {
        self.info
    }

    /// `f` of a scope made now, with the call's arguments and where its
    /// result goes: what allocates in V8, throws or converts, and keeps
    /// nothing of the call.
    #[cold]
    #[inline(never)]
    fn with_scoped<R>(
        &mut self,
        f: impl FnOnce(&mut front::Scoped<'_, 's, 's, 's, K::Args>) -> R,
    ) -> R {
        let seed = K::seed(&self.info);
        self.info.with_scope(|mut scope, rv| {
            let args = K::args(seed, scope.scope());
            f(&mut front::Scoped::new(scope, &args, rv))
        })
    }

    /// `text` as a new V8 string, the call's result.
    #[inline]
    fn finish_new_string(&mut self, text: &str) {
        let mut handles = self.info.handles();
        match handles.new_string(text) {
            Some(string) => handles.return_value(string.into()),
            None => self.throw_too_long(),
        }
    }

    /// A string longer than V8's may be: a `RangeError`, the whole front
    /// end's to throw.
    #[cold]
    #[inline(never)]
    fn throw_too_long(&mut self) {
        self.info.with_scope(|mut scope, _| {
            crate::exception::throw_range_error(scope.scope(), "Invalid string length");
        });
    }

    /// `prepare_new_node` in a scope: the current realm's boilerplate made
    /// if it has none (V8 instantiates the template). None for a method
    /// of another realm called on this one's object (the wrapper is made
    /// after, in the node's relevant realm).
    #[cold]
    #[inline(never)]
    fn prepare_new_node_slowly(
        &mut self,
        interface: usize,
        this: v8::Local<'s, v8::Object>,
    ) -> Option<(bindings::NewWrapper<'s>, usize)> {
        self.info.with_scope(|mut scope, _| {
            let current = scope.scope().get_current_context();
            if this
                .get_creation_context(scope.scope())
                .is_some_and(|context| context != current)
            {
                return None;
            }
            Some((
                templates::new_wrapper_unwrapped(&mut scope, interface),
                interface,
            ))
        })
    }

    #[cold]
    #[inline(never)]
    fn remember_name(
        &mut self,
        string: v8::Local<'s, v8::String>,
        id: NameId,
        named: front::NameUse,
    ) {
        let (state, mut no_gc) = self.info.state_mut();
        front::remember_name(state, &mut no_gc, string, id, named);
    }

    /// A wrapper for `node` (of this callback's realm, with none yet) made
    /// with no scope: a copy of the realm's boilerplate of its interface
    /// (Blink's `V8PerContextData::CreateWrapperFromCache`), made the
    /// node's in one operation. False if the realm has no boilerplate of
    /// the interface yet (the first of it: the whole front end's to make).
    fn wrap_node_here(&mut self, node: &NodeRoot, interface: usize) -> bool {
        let context = self.info.handles().current_context();
        let boilerplate = {
            let (state, mut no_gc) = self.info.state();
            match &state.boilerplates[interface] {
                Some((of, boilerplate)) if *of == context => no_gc.boilerplate(boilerplate),
                _ => return false,
            }
        };
        let made = self.info.handles().new_wrapper(boilerplate);
        let (state, mut no_gc) = self.info.state();
        // Allocates nothing: a read.
        let new = state.dom.read(|cx| {
            let node = node.get(cx.gc);
            let edge = cx.wrapper_edge(node);
            // Nothing made it one since (no script ran).
            if no_gc.return_wrapper(edge) {
                return None;
            }
            let made = no_gc.wrap_new(cx.gc, made, node);
            no_gc.set_wrapper(edge, made);
            front::count(&state.caches.wrappers_made);
            Some(made)
        });
        if let Some(made) = new {
            self.info.handles().return_value(made.into());
        }
        true
    }

    /// A string argument that doesn't lend its text in place (not a
    /// string yet, not ASCII, not flat): converted or copied, as the whole
    /// front end does.
    ///
    /// A string is copied with the isolate alone (V8's own reading of its
    /// characters: no scope, nothing of the whole front end's); what
    /// isn't a string yet is the whole front end's to convert (`ToString`
    /// may run script).
    #[inline(never)]
    fn converted_string_arg(&mut self, index: usize) -> Option<ArgString<'s>> {
        if let Some(string) = v8::machopo::as_string(K::arg(&self.info, index)) {
            return Some(ArgString::copied(self.info.isolate(), string));
        }
        self.with_scoped(|scoped| scoped.string_arg(index))
    }

    /// Tells V8 of the DOM's growth after a call that may allocate, and
    /// queues the microtasks its operation asked for (`state::report`): a
    /// scope only if there is either.
    #[inline(always)]
    pub(crate) fn report(&mut self) {
        let (microtasks, used) = {
            let (state, _) = self.info.state_mut();
            (state.dom.take_microtasks(), state::moved(state))
        };
        if !microtasks.is_empty() || used.is_some() {
            self.report_these(microtasks, used);
        }
    }

    #[cold]
    #[inline(never)]
    fn report_these(&mut self, microtasks: dom::Microtasks, used: Option<usize>) {
        // A scope only to tell V8 how much the DOM's heap moved: it comes
        // when a GC does, not by what the member is.
        if cfg!(debug_assertions) && microtasks.is_empty() {
            SIZE_REPORT_SCOPES.set(SIZE_REPORT_SCOPES.get().wrapping_add(1));
        }
        if microtasks.is_empty() {
            base::census::count(base::census::Kind::ReportScope);
        }
        self.info
            .with_scope(|mut scope, _| state::report_these(&mut scope, microtasks, used));
    }
}

impl<'s, K: InfoKind<'s>> DictFront for InfoFront<'s, K> {
    // A dictionary's members are read by the whole front end (a getter
    // may run script): what it gives is a value, or the member's value
    // itself (a handle of the callback's own handle scope, which the
    // front end's scope leaves it in).
    fn dict_any(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<AnyArg<v8::Local<'s, v8::Value>>>> {
        self.with_scoped(|scoped| scoped.dict_any(dict, member))
    }

    fn dict_dictionary(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        self.with_scoped(|scoped| scoped.dict_dictionary(dict, member))
    }

    fn dict_objects<T: elise::HeapType>(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
        interface: &str,
    ) -> Option<Option<Vec<v8::Local<'s, v8::Object>>>> {
        self.with_scoped(|scoped| scoped.dict_objects::<T>(dict, member, interface))
    }

    fn dict_object<T: elise::HeapType>(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
        interface: &str,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        self.with_scoped(|scoped| scoped.dict_object::<T>(dict, member, interface))
    }

    fn dict_headers(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom_api::typed::StringPairsArg>> {
        self.with_scoped(|scoped| scoped.dict_headers(dict, member))
    }

    fn dict_is_null(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<bool>> {
        self.with_scoped(|scoped| scoped.dict_is_null(dict, member))
    }

    fn dict_serialized(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom::StoredSerializedValue>> {
        self.with_scoped(|scoped| scoped.dict_serialized(dict, member))
    }

    fn dict_nullable_object<T: elise::HeapType>(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
        interface: &str,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        self.with_scoped(|scoped| scoped.dict_nullable_object::<T>(dict, member, interface))
    }

    fn dict_nullable_target(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        self.with_scoped(|scoped| scoped.dict_nullable_target(dict, member))
    }

    fn dict_body(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom_api::typed::BodyMember<v8::Local<'s, v8::Object>>>> {
        self.with_scoped(|scoped| scoped.dict_body(dict, member))
    }

    fn dict_signal(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom_api::typed::SignalMember<v8::Local<'s, v8::Object>>>> {
        self.with_scoped(|scoped| scoped.dict_signal(dict, member))
    }

    fn dict_bool(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<bool>> {
        self.with_scoped(|scoped| scoped.dict_bool(dict, member))
    }

    fn dict_number(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<f64>> {
        self.with_scoped(|scoped| scoped.dict_number(dict, member))
    }

    fn dict_nullable_bool(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Option<bool>>> {
        self.with_scoped(|scoped| scoped.dict_nullable_bool(dict, member))
    }

    fn dict_numbers(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Vec<f64>>> {
        self.with_scoped(|scoped| scoped.dict_numbers(dict, member))
    }

    fn dict_nullable_number(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Option<f64>>> {
        self.with_scoped(|scoped| scoped.dict_nullable_number(dict, member))
    }

    fn dict_idb_key_path(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Option<protocol::indexed_db::IdbKeyPath>>> {
        self.with_scoped(|scoped| scoped.dict_idb_key_path(dict, member))
    }

    fn dict_string(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<String>> {
        self.with_scoped(|scoped| scoped.dict_string(dict, member))
    }

    fn dict_nullable_string(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<String>> {
        self.with_scoped(|scoped| scoped.dict_nullable_string(dict, member))
    }

    fn dict_strings(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Vec<String>>> {
        self.with_scoped(|scoped| scoped.dict_strings(dict, member))
    }

    fn dict_string_or_number(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom_api::typed::StringOrNumber>> {
        self.with_scoped(|scoped| scoped.dict_string_or_number(dict, member))
    }

    #[cold]
    #[inline(never)]
    fn throw(&mut self, error: ApiError) {
        K::note_thrown(&mut self.noted);
        // What the operation left (one that changed the tree before it
        // failed queued records) is reported before the exception is
        // thrown, not after: V8 forgets a pending exception at its next
        // call that may run script (`FunctionTemplate::GetFunction`, by
        // which the mutation observers' microtask is queued, is one), and
        // the call would return `undefined`. Script's own exception
        // (`ApiError::Thrown`) is pending already; nothing is left over
        // it, as what runs script for an operation reports first
        // (`state::report_before_script`).
        self.report();
        // What the operation left before it failed isn't the result.
        self.with_scoped(|scoped| scoped.throw_error(error));
    }
}

impl<'s, K: InfoKind<'s>> Front for InfoFront<'s, K> {
    /// Script runs on this front end itself, between its operations
    /// (`ScriptFront`): each call into script makes its own scope.
    #[inline(never)]
    fn whole<C: dom_api::typed::WholeCall>(&mut self, call: C) -> C::Out {
        call.run(self)
    }

    /// A dictionary's members are read in one scope made for them (a
    /// getter may run script), on what has their reads alone.
    fn reading<V: dom_api::typed::ReadDict<Self>>(&mut self, reads: V) -> V::Out {
        self.with_scoped(|scoped| reads.read(scoped))
    }

    #[inline(always)]
    fn op_window<'o, 'gc>(
        op: &mut Self::Op<'o>,
        cx: &ApiCx<'_, 'gc>,
    ) -> Option<elise::Gc<'gc, Window>>
    where
        Self: 'o,
    {
        op.realm_window(cx)
    }

    type Op<'o>
        = InfoOp<'o, 's, K>
    where
        Self: 'o;

    #[inline(always)]
    fn read<'o, R>(
        &'o mut self,
        f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>, &mut Self::Op<'o>) -> R,
    ) -> R {
        let this = K::this(&self.info);
        let (window, other_window, incumbent_window) =
            (self.window, self.other_window, self.incumbent_window);
        let (state, no_gc) = self.info.state_mut();
        let mut op = InfoOp {
            no_gc,
            this,
            window,
            other_window,
            incumbent_window,
            string_timer: self.string_timer.take(),
            noted: &mut self.noted,
            caches: &mut state.caches,
        };
        state
            .dom
            .read(|cx| f(&ApiCx::with_layouts(cx, &state.layouts), &mut op))
    }

    #[inline(always)]
    fn mutate<'o, R>(
        &'o mut self,
        f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>, &mut Self::Op<'o>) -> R,
    ) -> R {
        let this = K::this(&self.info);
        let (window, other_window, incumbent_window) =
            (self.window, self.other_window, self.incumbent_window);
        let (state, no_gc) = self.info.state_mut();
        let State {
            dom,
            caches,
            layouts,
            ..
        } = state;
        let mut op = InfoOp {
            no_gc,
            this,
            window,
            other_window,
            incumbent_window,
            string_timer: self.string_timer.take(),
            noted: &mut self.noted,
            caches,
        };
        dom.mutate(|cx| f(&ApiCx::with_layouts(cx, layouts), &mut op))
    }

    #[inline(always)]
    fn has_args(&mut self, name: &str, required: usize) -> bool {
        K::length(&self.info) >= required
            || self.with_scoped(|scoped| scoped.has_args(name, required))
    }

    /// A flat one-byte string (most: a literal) is taken with the isolate
    /// alone.
    #[inline(always)]
    fn string_arg(&mut self, index: usize) -> Option<ArgString<'s>> {
        let value = K::arg(&self.info, index);
        if let Some(string) = v8::machopo::as_string(value)
            && let Some(string) = ArgString::flat(self.info.isolate(), string)
        {
            return Some(string);
        }
        self.converted_string_arg(index)
    }

    #[inline(always)]
    fn nullable_string_arg(&mut self, index: usize) -> Option<Option<ArgString<'s>>> {
        if K::arg(&self.info, index).is_null_or_undefined() {
            return Some(None);
        }
        self.string_arg(index).map(Some)
    }

    #[inline(always)]
    fn legacy_null_string_arg(&mut self, index: usize) -> Option<Option<ArgString<'s>>> {
        if K::arg(&self.info, index).is_null() {
            return Some(None);
        }
        self.string_arg(index).map(Some)
    }

    #[inline(always)]
    fn node_arg(&mut self, index: usize) -> Option<Option<v8::Local<'s, v8::Object>>> {
        let value = K::arg(&self.info, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        if bindings::is_wrapper::<Node>(self.info.isolate(), value) {
            return v8::Local::<v8::Object>::try_from(value).ok().map(Some);
        }
        // Not a node: the whole front end's `TypeError`.
        self.with_scoped(|scoped| scoped.node_arg(index))
    }

    /// A node as it is; anything else a string, as `string_arg` takes
    /// one.
    #[inline(always)]
    fn node_or_string_arg(
        &mut self,
        index: usize,
    ) -> Option<dom_api::typed::NodeOrStr<v8::Local<'s, v8::Object>, ArgString<'s>>> {
        let value = K::arg(&self.info, index);
        if bindings::is_wrapper::<Node>(self.info.isolate(), value) {
            return v8::Local::<v8::Object>::try_from(value)
                .ok()
                .map(dom_api::typed::NodeOrStr::Node);
        }
        self.string_arg(index).map(dom_api::typed::NodeOrStr::Str)
    }

    /// A node as it is, a small integer as it is; anything else
    /// converted by the whole front end.
    #[inline(always)]
    fn node_or_long_arg(
        &mut self,
        index: usize,
    ) -> Option<Option<dom_api::typed::NodeOrLong<v8::Local<'s, v8::Object>>>> {
        let value = K::arg(&self.info, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        if bindings::is_wrapper::<Node>(self.info.isolate(), value) {
            return v8::Local::<v8::Object>::try_from(value)
                .ok()
                .map(|node| Some(dom_api::typed::NodeOrLong::Node(node)));
        }
        match v8::machopo::as_smi(value) {
            Some(long) => Some(Some(dom_api::typed::NodeOrLong::Long(long))),
            None => self.with_scoped(|scoped| scoped.node_or_long_arg(index)),
        }
    }

    /// A string V8 had no copy of: made now, by V8's string constructor
    /// alone, with no scope (Blink's `V8String`). Text computed for the
    /// call, and a string of the DOM's only the call holds, are given and
    /// not cached (their address goes with the call); a string the DOM
    /// holds is cached by its address, a name by its number.
    #[inline(never)]
    fn finish_string(&mut self, pending: PendingString) {
        match pending {
            PendingString::Fresh(text) => self.finish_new_string(&text),
            PendingString::String(string) if string.is_unique() => {
                self.finish_new_string(&string.to_str());
            }
            PendingString::String(string) => {
                let dead = self.info.state().0.caches.strings.dead();
                let mut handles = self.info.handles();
                let Some(local) = handles.new_string(&string.to_str()) else {
                    return self.throw_too_long();
                };
                let weak =
                    crate::strings::StringCache::weak_of(handles.isolate(), local, dead, &string);
                handles.return_value(local.into());
                self.info.state_mut().0.caches.strings.insert(&string, weak);
            }
            PendingString::Name(id, name) => {
                let mut handles = self.info.handles();
                // Internalized: a name is a property's key too.
                let Some(local) = handles.new_internalized_string(&name.to_str()) else {
                    return self.throw_too_long();
                };
                let global = v8::Global::new(handles.isolate(), local);
                handles.return_value(local.into());
                front::keep_name(self.info.state_mut().0, id, global);
            }
        }
    }

    /// A node with no wrapper: one made now, in an operation of its own;
    /// a custom element constructed.
    #[inline(never)]
    fn finish_node(&mut self, pending: PendingNode) {
        if let PendingNode::Node(node, interface) = &pending
            && self.wrap_node_here(node, *interface)
        {
            return;
        }
        self.with_scoped(|scoped| match pending {
            PendingNode::Node(node, interface) | PendingNode::Elsewhere(node, interface) => {
                scoped.finish_node_root(&node, interface);
            }
            PendingNode::Construct(definition, document) => {
                scoped.finish_construct(&definition, &document);
            }
        });
    }

    /// A wrapper of `INTERFACES[interface]`, made now for the node the
    /// operation will make: a copy of the boilerplate of `this`'s realm
    /// (the realm the node's wrapper is of), with no scope made. The
    /// boilerplate cached is another realm's, or none is yet (a realm's
    /// first of the interface): `prepare_new_node_slowly`.
    #[inline(always)]
    fn prepare_new_node(&mut self, interface: usize) -> Option<(bindings::NewWrapper<'s>, usize)> {
        let this = K::this_object(&self.info);
        let boilerplate = {
            let (state, mut no_gc) = self.info.state();
            match &state.boilerplates[interface] {
                Some((of, boilerplate))
                    if no_gc
                        .creation_context(this)
                        .is_some_and(|realm| no_gc.same_object(realm, of)) =>
                {
                    no_gc.boilerplate(boilerplate)
                }
                _ => return self.prepare_new_node_slowly(interface, this),
            }
        };
        Some((self.info.handles().new_wrapper(boilerplate), interface))
    }

    /// The interface `this` is of, read in an operation of its own (no
    /// safepoint), then its wrapper made.
    fn prepare_node_like_this(&mut self) -> Option<(bindings::NewWrapper<'s>, usize)> {
        let interface = self.read(|cx, op| {
            op.this_as::<Node>(cx)
                .map(|node| front::interface_of(cx, node))
        })?;
        self.prepare_new_node(interface)
    }

    /// A literal's name, told by the string's identity: no text read.
    #[inline(always)]
    fn known_element_name(&mut self, index: usize) -> Option<(NameId, usize)> {
        let string = v8::machopo::as_string(K::arg(&self.info, index))?;
        let (state, mut no_gc) = self.info.state();
        let id =
            front::name_by_identity(&state.caches, &mut no_gc, string, front::NameUse::Element)?;
        Some((id, dom_api::html_element_interface(id)))
    }

    /// A literal's name, told by the string's identity: no text read.
    #[inline(always)]
    fn known_attribute_name(&mut self, index: usize) -> Option<NameId> {
        let string = v8::machopo::as_string(K::arg(&self.info, index))?;
        let (state, mut no_gc) = self.info.state();
        front::name_by_identity(&state.caches, &mut no_gc, string, front::NameUse::Attribute)
    }

    /// The name looked up by its text, peeked at with the isolate alone.
    /// A plain name found is remembered by its string's identity, for the
    /// next call (`known_attribute_name`).
    #[inline]
    fn look_up_attribute_name(&mut self, name: &ArgString<'s>) -> dom_api::typed::AttributeLookup {
        let looked = front::look_up_attribute_name(self.info.isolate(), name);
        if let dom_api::typed::AttributeLookup::Lowercase(Some(id)) = looked
            && dom_api::typed::is_plain_attribute_name(id)
        {
            self.remember_name(name.v8_string(), id, front::NameUse::Attribute);
        }
        looked
    }

    /// The name only peeked at, with the isolate alone. A plain name
    /// found is remembered by its string's identity, for the next call
    /// (`known_element_name`).
    #[inline(always)]
    fn foresee_element(&mut self, name: &ArgString<'s>) -> (Option<NameId>, usize) {
        let (id, interface) = front::foresee_element_words(self.info.isolate(), name);
        let id = NameId::try_from(id).ok();
        if let Some(id) = id
            && dom_api::typed::is_plain_element_name(id)
        {
            self.remember_name(name.v8_string(), id, front::NameUse::Element);
        }
        (id, interface)
    }

    /// A number that is no Smi: a heap number, which V8's return value
    /// makes (Blink's `bindings::V8SetReturnValue` of a double): nothing
    /// else of V8's is called.
    #[inline]
    fn finish_number(&mut self, number: f64) {
        self.info.return_number(number);
    }

    /// An object with no wrapper: one made now.
    #[cold]
    #[inline(never)]
    fn finish_object(&mut self, (object, interface): (ObjectRoot, usize)) {
        self.with_scoped(|scoped| scoped.finish_object_root(&object, interface));
    }

    /// A callback is its argument's handle, as the call holds it: nothing
    /// is kept for it. Any object (a function, or one with `handleEvent`,
    /// read when it is called); none for null or undefined; anything else
    /// the whole front end's `TypeError`.
    #[inline(always)]
    fn callback_arg(
        &mut self,
        index: usize,
        name: &str,
    ) -> Option<Option<Callback<v8::Local<'s, v8::Value>>>> {
        let value = K::arg(&self.info, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        if value.is_object() {
            return Some(Some(Callback(value)));
        }
        self.with_scoped(|scoped| scoped.throw_not_of_type(index, name));
        None
    }

    /// A function; anything else the whole front end's `TypeError`.
    #[inline(always)]
    fn function_arg(
        &mut self,
        index: usize,
        name: &str,
    ) -> Option<Callback<v8::Local<'s, v8::Value>>> {
        let value = K::arg(&self.info, index);
        if value.is_function() {
            return Some(Callback(value));
        }
        self.with_scoped(|scoped| scoped.throw_not_of_type(index, name));
        None
    }

    /// A function, none for null or undefined.
    #[inline(always)]
    fn nullable_function_arg(
        &mut self,
        index: usize,
        name: &str,
    ) -> Option<Option<Callback<v8::Local<'s, v8::Value>>>> {
        let value = K::arg(&self.info, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        if value.is_function() {
            return Some(Some(Callback(value)));
        }
        self.with_scoped(|scoped| scoped.throw_not_of_type(index, name));
        None
    }

    /// Any object (callable or not: `[LegacyTreatNonObjectAsNull]`),
    /// anything else null.
    #[inline(always)]
    fn event_handler_arg(&mut self, index: usize) -> Option<Callback<v8::Local<'s, v8::Value>>> {
        let value = K::arg(&self.info, index);
        value.is_object().then_some(Callback(value))
    }

    /// A function as it is, anything else its `ToString` (which may run
    /// script, before the operation: a scope), with what the string's
    /// check and script need: the calling script's fetch options (HTML's
    /// timer initialization steps), and where a policy of the realm may
    /// refuse strings, the string and where that script is.
    #[inline(always)]
    fn timer_handler_arg(&mut self, index: usize) -> Option<Callback<v8::Local<'s, v8::Value>>> {
        let value = K::arg(&self.info, index);
        if value.is_function() {
            return Some(Callback(value));
        }
        let (string, timer) = self.info.with_scope(|mut scope, _| {
            let string = value.to_string(scope.scope())?;
            let options = crate::listeners::calling_script_options(&mut scope);
            let refused = !scope
                .scope()
                .get_current_context()
                .is_code_generation_from_strings_allowed();
            let check = if refused {
                dom_api::StringTimer {
                    source: string.to_rust_string_lossy(scope.scope()),
                    place: crate::state::script_place(&mut scope),
                }
            } else {
                dom_api::StringTimer::default()
            };
            Some((
                string,
                StringTimerArg {
                    check: Some(check),
                    options,
                },
            ))
        })?;
        self.string_timer = Some(timer);
        Some(Callback(string.into()))
    }

    fn is_buffer_source(&mut self, index: usize) -> bool {
        let value = K::arg(&self.info, index);
        value.is_array_buffer_view() || value.is_array_buffer() || value.is_shared_array_buffer()
    }

    #[inline(always)]
    fn is_dictionary_like(&mut self, index: usize) -> bool {
        let value = K::arg(&self.info, index);
        value.is_null_or_undefined() || value.is_object()
    }

    /// A dictionary argument: none for null or undefined (most: its
    /// defaults), an object as it is; anything else the whole front end's
    /// `TypeError`.
    #[inline(always)]
    fn dict_arg(&mut self, index: usize, name: &str) -> Option<Option<v8::Local<'s, v8::Object>>> {
        let value = K::arg(&self.info, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value) {
            return Some(Some(object));
        }
        self.with_scoped(|scoped| scoped.dict_arg(index, name))
    }

    // The results V8 allocates for: made by the whole front end, in a
    // scope.

    fn finish_objects(&mut self, objects: Vec<(ObjectRoot, usize)>) {
        self.with_scoped(|scoped| scoped.finish_objects(objects));
    }

    fn finish_frozen_objects(&mut self, objects: Vec<(ObjectRoot, usize)>) {
        self.with_scoped(|scoped| scoped.finish_frozen_objects(objects));
    }

    fn finish_strings(&mut self, strings: Vec<DomString>) {
        self.with_scoped(|scoped| scoped.finish_strings(strings));
    }

    fn finish_names(&mut self, names: Vec<dom_api::typed::NameOrText>) {
        self.with_scoped(|scoped| scoped.finish_names(names));
    }

    fn finish_frozen_strings(&mut self, strings: Vec<DomString>) {
        self.with_scoped(|scoped| scoped.finish_frozen_strings(strings));
    }

    fn finish_doubles(&mut self, numbers: Vec<f64>) {
        self.with_scoped(|scoped| scoped.finish_doubles(numbers));
    }

    fn finish_numbers(&mut self, numbers: Vec<f64>) {
        self.with_scoped(|scoped| scoped.finish_numbers(numbers));
    }

    fn string_sequence_arg(&mut self, index: usize) -> Option<Vec<String>> {
        self.with_scoped(|scoped| scoped.string_sequence_arg(index))
    }

    fn finish_ua_brands(&mut self, brands: Vec<dom_api::typed::BrandVersion>) {
        self.with_scoped(|scoped| scoped.finish_ua_brands(brands));
    }

    fn finish_container_conditions(
        &mut self,
        conditions: Vec<dom_api::typed::ContainerConditionItem>,
    ) {
        self.with_scoped(|scoped| scoped.finish_container_conditions(conditions));
    }

    fn finish_ua_data_values(&mut self, values: dom_api::typed::UaDataValues, as_promise: bool) {
        self.with_scoped(|scoped| scoped.finish_ua_data_values(values, as_promise));
    }

    fn finish_dictionary(&mut self, members: Vec<(&'static str, dom_api::typed::DictValue)>) {
        self.with_scoped(|scoped| scoped.finish_dictionary(members));
    }

    fn finish_records(&mut self, records: Vec<Vec<(String, dom_api::typed::DictValue)>>) {
        self.with_scoped(|scoped| scoped.finish_records(records));
    }

    fn finish_entry_detail(&mut self, entry: Persistent<dom::PerformanceEntry>) {
        self.with_scoped(|scoped| scoped.finish_entry_detail(entry));
    }

    fn finish_notification_data(&mut self, notification: Persistent<dom::EventTargetImpl>) {
        self.with_scoped(|scoped| scoped.finish_notification_data(notification));
    }

    fn finish_reader_error(&mut self, reader: Persistent<dom::EventTargetImpl>) {
        self.with_scoped(|scoped| scoped.finish_reader_error(reader));
    }

    fn finish_reader_buffer(&mut self, reader: Persistent<dom::EventTargetImpl>) {
        self.with_scoped(|scoped| scoped.finish_reader_buffer(reader));
    }

    fn finish_xhr_response(&mut self, xhr: Persistent<dom::EventTargetImpl>) {
        self.with_scoped(|scoped| scoped.finish_xhr_response(xhr));
    }

    fn finish_history_state(&mut self, history: Persistent<dom::History>) {
        self.with_scoped(|scoped| scoped.finish_history_state(history));
    }

    fn finish_cloned(&mut self, payload: dom::SerializedMessage, ports: Vec<(ObjectRoot, usize)>) {
        self.with_scoped(|scoped| scoped.finish_cloned(payload, ports));
    }

    fn finish_resolved(&mut self, object: ObjectRoot, interface: usize) {
        self.with_scoped(|scoped| scoped.finish_resolved(object, interface));
    }

    fn finish_resolved_string(&mut self, string: DomString) {
        self.with_scoped(|scoped| scoped.finish_resolved_string(string));
    }

    fn finish_resolved_json(&mut self, text: DomString) {
        self.with_scoped(|scoped| scoped.finish_resolved_json(text));
    }

    fn finish_resolved_undefined(&mut self) {
        self.with_scoped(|scoped| scoped.finish_resolved_undefined());
    }

    fn finish_resolved_bool(&mut self, value: bool) {
        self.with_scoped(|scoped| scoped.finish_resolved_bool(value));
    }

    fn finish_resolved_bytes(&mut self, bytes: Vec<u8>, view: bool) {
        self.with_scoped(|scoped| scoped.finish_resolved_bytes(bytes, view));
    }

    fn finish_animation_promise(
        &mut self,
        object: Persistent<dom::EventTargetImpl>,
        interface: usize,
        ready: bool,
        resolved: bool,
    ) {
        self.with_scoped(|scoped| {
            scoped.finish_animation_promise(object, interface, ready, resolved)
        });
    }

    fn finish_font_faces_load(&mut self, faces: Vec<(Persistent<dom::FontFace>, usize)>) {
        self.with_scoped(|scoped| scoped.finish_font_faces_load(faces));
    }

    fn finish_font_face_promise(&mut self, face: Persistent<dom::FontFace>, interface: usize) {
        self.with_scoped(|scoped| scoped.finish_font_face_promise(face, interface));
    }

    fn finish_font_face_set_ready(
        &mut self,
        set: Persistent<dom::EventTargetImpl>,
        interface: usize,
    ) {
        self.with_scoped(|scoped| scoped.finish_font_face_set_ready(set, interface));
    }

    fn finish_image_data_pixels(&mut self, image_data: Persistent<dom::ImageData>, bytes: Vec<u8>) {
        self.with_scoped(|scoped| scoped.finish_image_data_pixels(image_data, bytes));
    }

    fn finish_upgrading(&mut self, element: NodeRoot) {
        self.with_scoped(|scoped| scoped.finish_upgrading(element));
    }

    fn idb_utf16_arg(&mut self, index: usize) -> Option<Vec<u16>> {
        self.with_scoped(|scoped| scoped.idb_utf16_arg(index))
    }

    fn idb_store_names_arg(&mut self, index: usize) -> Option<Vec<Vec<u16>>> {
        self.with_scoped(|scoped| scoped.idb_store_names_arg(index))
    }

    fn idb_key_arg(
        &mut self,
        index: usize,
    ) -> Option<Result<protocol::indexed_db::EncodedIdbKey, ()>> {
        self.with_scoped(|scoped| scoped.idb_key_arg(index))
    }

    fn idb_enforce_range_u64_arg(&mut self, index: usize) -> Option<Option<u64>> {
        self.with_scoped(|scoped| scoped.idb_enforce_range_u64_arg(index))
    }

    fn idb_query_arg(
        &mut self,
        index: usize,
        optional: bool,
    ) -> Option<Result<protocol::indexed_db::IdbKeyRange, ()>> {
        self.with_scoped(|scoped| scoped.idb_query_arg(index, optional))
    }

    fn idb_enforce_range_u32_arg(&mut self, index: usize) -> Option<Option<u32>> {
        self.with_scoped(|scoped| scoped.idb_enforce_range_u32_arg(index))
    }

    fn idb_put_input_arg(
        &mut self,
        value_index: usize,
        key_index: usize,
    ) -> Option<Result<dom_api::IdbPreparedPut, dom_api::IdbPutFailure>> {
        self.with_scoped(|scoped| scoped.idb_put_input_arg(value_index, key_index))
    }

    fn idb_required_key_path_arg(
        &mut self,
        index: usize,
    ) -> Option<protocol::indexed_db::IdbKeyPath> {
        self.with_scoped(|scoped| scoped.idb_required_key_path_arg(index))
    }

    fn idb_opt_key_arg(
        &mut self,
        index: usize,
    ) -> Option<Option<Result<protocol::indexed_db::EncodedIdbKey, ()>>> {
        self.with_scoped(|scoped| scoped.idb_opt_key_arg(index))
    }

    fn idb_cursor_update_input_arg(
        &mut self,
        value_index: usize,
    ) -> Option<Result<dom_api::IdbPreparedCursorUpdate, dom_api::IdbPutFailure>> {
        self.with_scoped(|scoped| scoped.idb_cursor_update_input_arg(value_index))
    }

    fn finish_idb_key_path(&mut self, owner: dom_api::IdbKeyPathOwner) {
        self.with_scoped(|scoped| scoped.finish_idb_key_path(owner));
    }

    fn finish_idb_source_object(&mut self, source: dom_api::IdbSourceObject) {
        self.with_scoped(|scoped| scoped.finish_idb_source_object(source));
    }

    fn finish_idb_cursor_field(
        &mut self,
        cursor: Persistent<dom::IdbCursor>,
        field: dom_api::IdbCursorField,
    ) {
        self.with_scoped(|scoped| scoped.finish_idb_cursor_field(cursor, field));
    }

    fn finish_idb_utf16(&mut self, units: Vec<u16>) {
        self.with_scoped(|scoped| scoped.finish_idb_utf16(units));
    }

    fn finish_idb_opt_utf16(&mut self, units: Option<Vec<u16>>) {
        self.with_scoped(|scoped| scoped.finish_idb_opt_utf16(units));
    }

    fn finish_idb_key_range_bound(&mut self, range: Persistent<dom::IdbKeyRange>, is_upper: bool) {
        self.with_scoped(|scoped| scoped.finish_idb_key_range_bound(range, is_upper));
    }

    fn finish_idb_request_result(&mut self, request: Persistent<dom::EventTargetImpl>) {
        self.with_scoped(|scoped| scoped.finish_idb_request_result(request));
    }

    fn finish_idb_dom_error(
        &mut self,
        target: Persistent<dom::EventTargetImpl>,
        name: String,
        message: String,
    ) {
        self.with_scoped(|scoped| scoped.finish_idb_dom_error(target, name, message));
    }

    fn finish_pending_promise(&mut self, id: u64, existing: bool) {
        self.with_scoped(|scoped| scoped.finish_pending_promise(id, existing));
    }

    fn crypto_algorithm_name_arg(&mut self, index: usize) -> Option<String> {
        self.with_scoped(|scoped| crate::crypto::algorithm_name_arg(scoped, index))
    }

    fn crypto_encrypt_algorithm_arg(
        &mut self,
        index: usize,
        allow_kw: bool,
    ) -> Option<Result<webcrypto::EncryptAlgorithm, webcrypto::CryptoError>> {
        self.with_scoped(|scoped| crate::crypto::encrypt_algorithm_arg(scoped, index, allow_kw))
    }

    fn crypto_sign_algorithm_arg(
        &mut self,
        index: usize,
    ) -> Option<Result<webcrypto::SignAlgorithm, webcrypto::CryptoError>> {
        self.with_scoped(|scoped| crate::crypto::sign_algorithm_arg(scoped, index))
    }

    fn crypto_generate_algorithm_arg(
        &mut self,
        index: usize,
    ) -> Option<Result<webcrypto::GenerateAlgorithm, webcrypto::CryptoError>> {
        self.with_scoped(|scoped| crate::crypto::generate_algorithm_arg(scoped, index))
    }

    fn crypto_derive_algorithm_arg(
        &mut self,
        index: usize,
    ) -> Option<Result<webcrypto::DeriveAlgorithm, webcrypto::CryptoError>> {
        self.with_scoped(|scoped| crate::crypto::derive_algorithm_arg(scoped, index))
    }

    fn crypto_derived_key_algorithm_arg(
        &mut self,
        index: usize,
    ) -> Option<Result<webcrypto::DerivedKeyAlgorithm, webcrypto::CryptoError>> {
        self.with_scoped(|scoped| crate::crypto::derived_key_algorithm_arg(scoped, index))
    }

    fn crypto_import_algorithm_arg(
        &mut self,
        index: usize,
    ) -> Option<Result<webcrypto::ImportAlgorithm, webcrypto::CryptoError>> {
        self.with_scoped(|scoped| crate::crypto::import_algorithm_arg(scoped, index))
    }

    fn crypto_key_data_arg(
        &mut self,
        index: usize,
    ) -> Option<dom_api::typed::TakenCryptoKeyData<v8::Local<'s, v8::Value>>> {
        self.with_scoped(|scoped| crate::crypto::key_data_arg(scoped, index))
    }

    fn crypto_optional_length_arg(&mut self, index: usize) -> Option<Option<u32>> {
        self.with_scoped(|scoped| crate::crypto::optional_length_arg(scoped, index))
    }

    fn crypto_key_usages_arg(&mut self, index: usize) -> Option<webcrypto::KeyUsages> {
        self.with_scoped(|scoped| crate::crypto::key_usages_arg(scoped, index))
    }

    fn finish_crypto_key_algorithm(&mut self, key: elise::Persistent<dom::CryptoKey>) {
        self.with_scoped(|scoped| crate::crypto::finish_key_algorithm(scoped, key));
    }

    fn finish_crypto_key_usages(&mut self, key: elise::Persistent<dom::CryptoKey>) {
        self.with_scoped(|scoped| crate::crypto::finish_key_usages(scoped, key));
    }

    fn finish_resolved_constructor(
        &mut self,
        definition: Persistent<dom::CustomElementDefinition>,
    ) {
        self.with_scoped(|scoped| scoped.finish_resolved_constructor(definition));
    }

    fn inspect_readable_stream(
        &mut self,
        stream: &v8::Local<'s, v8::Object>,
    ) -> dom_api::typed::BodyStreamState {
        let stream = *stream;
        self.info.with_scope(|mut scope, _| {
            crate::streams::inspect_readable_stream(scope.scope(), stream.into())
        })
    }

    fn inspect_readable_stream_arg(&mut self, index: usize) -> dom_api::typed::BodyStreamState {
        if index >= K::length(&self.info) {
            return dom_api::typed::BodyStreamState::Empty;
        }
        let value = K::arg(&self.info, index);
        self.info.with_scope(|mut scope, _| {
            crate::streams::inspect_readable_stream(scope.scope(), value)
        })
    }

    fn inspect_request_body_stream(&mut self, index: usize) -> dom_api::typed::BodyStreamState {
        if index >= K::length(&self.info) {
            return dom_api::typed::BodyStreamState::Empty;
        }
        let value = K::arg(&self.info, index);
        let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
            return dom_api::typed::BodyStreamState::Empty;
        };
        let target = {
            let (state, mut no_gc) = self.info.state();
            state.dom.read(|cx| {
                no_gc
                    .unwrap::<dom::Request>(cx.gc, object)
                    .map(|req| cx.root_object(dom::ObjectRef::Request(req)))
            })
        };
        let Some(target) = target else {
            return dom_api::typed::BodyStreamState::Empty;
        };
        self.info
            .with_scope(|mut scope, _| crate::streams::body_stream_state(scope.scope(), &target))
    }

    fn install_dummy_body_stream(&mut self, request: &Persistent<dom::Request>) {
        self.info.with_scope(|mut scope, _| {
            crate::streams::install_dummy_body_stream(scope.scope(), request)
        });
    }

    fn disturb_and_lock_body_stream(&mut self, request: &Persistent<dom::Request>) {
        self.info.with_scope(|mut scope, _| {
            crate::streams::disturb_and_lock_body_stream(scope.scope(), request)
        });
    }

    fn start_body_stream_read(
        &mut self,
        target: &dom::ObjectRoot,
        promise: u64,
        kind: dom_api::BlobReadKind,
    ) {
        self.info.with_scope(|mut scope, _| {
            crate::streams::start_body_stream_read(scope.scope(), target, promise, kind);
        });
    }

    /// An event handler's source compiled, by the whole front end.
    fn compile_event_handler(&mut self, target: &dom::TargetRoot, event_type: dom::NameId) {
        self.with_scoped(|scoped| scoped.compile_event_handler(target, event_type));
    }

    /// A constructor's call: with `new` and enough arguments (the checks
    /// in place); else the whole front end's `TypeError`.
    #[inline(always)]
    fn construct(&mut self, interface: usize, required: usize) -> bool {
        // `[HTMLConstructor]`: `new.target` mustn't be `HTMLElement`
        // itself, which the whole front end tells (its realm's interface
        // object).
        if interface == const { dom_api::declare::interface_index("HTMLElement") } {
            return self.with_scoped(|scoped| scoped.construct(interface, required));
        }
        (!K::new_target(K::this(&self.info)).is_undefined() && K::length(&self.info) >= required)
            || self.with_scoped(|scoped| scoped.construct(interface, required))
    }

    /// The member asks for the current realm's window: found in the
    /// operation.
    #[inline(always)]
    fn prepare_window(&mut self) {
        self.window = true;
    }

    /// The window of `this`'s relevant realm (the realm its wrapper was
    /// made in): V8's to find, in a scope.
    #[inline(never)]
    fn prepare_relevant_window(&mut self) {
        let this = K::this_object(&self.info);
        self.other_window = Some(self.info.with_scope(|mut scope, _| {
            let scope = scope.scope();
            let context = this
                .get_creation_context(scope)
                .unwrap_or_else(|| scope.get_current_context());
            context.global(scope)
        }));
    }

    /// The incumbent realm's window: V8's to find, in a scope.
    #[inline(never)]
    fn prepare_incumbent_window(&mut self) {
        self.other_window = Some(self.info.with_scope(|mut scope, _| {
            let scope = scope.scope();
            let context = scope.get_incumbent_context();
            v8::Local::new(scope, context).global(scope)
        }));
    }

    /// The entry realm's window and the incumbent's: V8's to find, in a
    /// scope.
    #[inline(never)]
    fn prepare_entry_and_incumbent_windows(&mut self) {
        self.prepare_entry_window();
        self.incumbent_window = Some(self.info.with_scope(|mut scope, _| {
            let scope = scope.scope();
            let context = scope.get_incumbent_context();
            v8::Local::new(scope, context).global(scope)
        }));
    }

    /// The entry realm's window: V8's to find, in a scope.
    #[inline(never)]
    fn prepare_entry_window(&mut self) {
        self.other_window = Some(self.info.with_scope(|mut scope, _| {
            let scope = scope.scope();
            let context = scope.get_entered_or_microtask_context();
            v8::Local::new(scope, context).global(scope)
        }));
    }

    /// The argument itself; null for undefined, which V8 gives a scope.
    #[inline(always)]
    fn any_arg(&mut self, index: usize) -> AnyArg<v8::Local<'s, v8::Value>> {
        let value = K::arg(&self.info, index);
        if value.is_undefined() {
            return self.with_scoped(|scoped| scoped.any_arg(index));
        }
        AnyArg(value)
    }

    /// The argument itself; a new `AbortError` for undefined, made by
    /// the whole front end.
    #[inline(always)]
    fn abort_reason_arg(&mut self, index: usize) -> Option<AnyArg<v8::Local<'s, v8::Value>>> {
        let value = K::arg(&self.info, index);
        if value.is_undefined() {
            return self.with_scoped(|scoped| scoped.abort_reason_arg(index));
        }
        Some(AnyArg(value))
    }

    /// None with no more arguments (most calls: `setTimeout(f, 0)`);
    /// else a new array of them, made by the whole front end.
    #[inline(always)]
    fn rest_arg(&mut self, index: usize) -> Option<v8::Local<'s, v8::Array>> {
        if K::length(&self.info) <= index {
            return None;
        }
        self.with_scoped(|scoped| scoped.rest_arg(index))
    }

    // The arguments read whole into the DOM's values before the
    // operation (a sequence, a dictionary of its own shape, a structured
    // serialization, keyframes): reading one allocates and may run script,
    // so each is the whole front end's, in a scope.
    fn serialized_state_arg(&mut self, index: usize) -> Option<dom::StoredSerializedValue> {
        self.with_scoped(|scoped| scoped.serialized_state_arg(index))
    }

    fn message_arg(
        &mut self,
        index: usize,
        transfer: dom_api::typed::TransferArg,
        from_port: bool,
    ) -> Option<(dom::SerializedMessage, Vec<v8::Local<'s, v8::Object>>)> {
        self.with_scoped(|scoped| scoped.message_arg(index, transfer, from_port))
    }

    fn static_range_init(&mut self, index: usize) -> Option<[(v8::Local<'s, v8::Object>, u32); 2]> {
        self.with_scoped(|scoped| scoped.static_range_init(index))
    }

    fn intersection_observer_init(
        &mut self,
        index: usize,
    ) -> Option<(
        dom_api::typed::IntersectionInit,
        Option<v8::Local<'s, v8::Object>>,
    )> {
        self.with_scoped(|scoped| scoped.intersection_observer_init(index))
    }

    fn intersection_entry_init(
        &mut self,
        index: usize,
    ) -> Option<(
        dom_api::typed::IntersectionEntryInitValues,
        v8::Local<'s, v8::Object>,
    )> {
        self.with_scoped(|scoped| scoped.intersection_entry_init(index))
    }

    fn byte_string_pairs_arg(&mut self, index: usize) -> Option<dom_api::typed::StringPairsArg> {
        self.with_scoped(|scoped| scoped.byte_string_pairs_arg(index))
    }

    fn json_arg(&mut self, index: usize) -> Option<String> {
        self.with_scoped(|scoped| scoped.json_arg(index))
    }

    fn doubles_arg(&mut self, index: usize) -> Option<Vec<f64>> {
        self.with_scoped(|scoped| scoped.doubles_arg(index))
    }

    fn get_html_options(&mut self, index: usize) -> Option<(bool, Vec<v8::Local<'s, v8::Object>>)> {
        self.with_scoped(|scoped| scoped.get_html_options(index))
    }

    fn round_rect_radii_arg(&mut self, index: usize) -> Option<Vec<dom_api::typed::Radius>> {
        self.with_scoped(|scoped| scoped.round_rect_radii_arg(index))
    }

    fn animation_options_arg(&mut self, index: usize) -> Option<dom_api::typed::AnimationOptions> {
        self.with_scoped(|scoped| scoped.animation_options_arg(index))
    }

    fn effect_options_arg(&mut self, index: usize) -> Option<dom_api::typed::AnimationOptions> {
        self.with_scoped(|scoped| scoped.effect_options_arg(index))
    }

    fn optional_timing_arg(&mut self, index: usize) -> Option<animation::OptionalTiming> {
        self.with_scoped(|scoped| scoped.optional_timing_arg(index))
    }

    fn timeline_arg(&mut self, index: usize) -> Option<bool> {
        self.with_scoped(|scoped| scoped.timeline_arg(index))
    }

    fn keyframes_arg(&mut self, index: usize) -> Option<Option<animation::ScriptKeyframes>> {
        self.with_scoped(|scoped| scoped.keyframes_arg(index))
    }

    fn clone_arg(
        &mut self,
        index: usize,
    ) -> Option<(dom::SerializedMessage, Vec<v8::Local<'s, v8::Object>>)> {
        self.with_scoped(|scoped| scoped.clone_arg(index))
    }

    fn string_pairs_arg(&mut self, index: usize) -> Option<dom_api::typed::StringPairsArg> {
        self.with_scoped(|scoped| scoped.string_pairs_arg(index))
    }

    fn blob_parts_arg(
        &mut self,
        index: usize,
    ) -> Option<Option<Vec<dom_api::typed::BlobPartArg<v8::Local<'s, v8::Object>>>>> {
        self.with_scoped(|scoped| scoped.blob_parts_arg(index))
    }

    fn array_view_arg(&mut self, index: usize) -> Option<dom_api::typed::ArrayViewArg> {
        self.with_scoped(|scoped| scoped.array_view_arg(index))
    }

    fn array_buffer_arg(
        &mut self,
        index: usize,
        flags: dom_api::typed::BufferFlags,
    ) -> Option<Vec<u8>> {
        self.with_scoped(|scoped| scoped.array_buffer_arg(index, flags))
    }

    fn array_buffer_view_bytes_arg(
        &mut self,
        index: usize,
        flags: dom_api::typed::BufferFlags,
    ) -> Option<Vec<u8>> {
        self.with_scoped(|scoped| scoped.array_buffer_view_bytes_arg(index, flags))
    }

    fn buffer_source_arg(
        &mut self,
        index: usize,
        flags: dom_api::typed::BufferFlags,
    ) -> Option<v8::Local<'s, v8::Value>> {
        self.with_scoped(|scoped| scoped.buffer_source_arg(index, flags))
    }

    fn number_list_arg<T: ListNumber>(
        &mut self,
        index: usize,
    ) -> Option<NumberListTaken<v8::Local<'s, v8::Value>, T>> {
        self.with_scoped(|scoped| scoped.number_list_arg(index))
    }

    fn view_arg(
        &mut self,
        index: usize,
    ) -> Option<dom_api::typed::ViewTaken<v8::Local<'s, v8::Value>>> {
        self.with_scoped(|scoped| scoped.view_arg(index))
    }

    fn font_face_source_arg(
        &mut self,
        index: usize,
    ) -> Option<dom_api::typed::FontFaceSourceTaken<v8::Local<'s, v8::Value>>> {
        self.with_scoped(|scoped| scoped.font_face_source_arg(index))
    }

    fn uint8_array_arg(
        &mut self,
        index: usize,
        flags: dom_api::typed::BufferFlags,
    ) -> Option<usize> {
        self.with_scoped(|scoped| scoped.uint8_array_arg(index, flags))
    }

    fn dom_matrix_init_arg(&mut self, index: usize) -> Option<dom_api::typed::DomMatrixInitValue> {
        self.with_scoped(|scoped| scoped.dom_matrix_init_arg(index))
    }

    fn float32_array_arg(&mut self, index: usize) -> Option<Vec<f64>> {
        self.with_scoped(|scoped| scoped.float32_array_arg(index))
    }

    fn float64_array_arg(&mut self, index: usize) -> Option<Vec<f64>> {
        self.with_scoped(|scoped| scoped.float64_array_arg(index))
    }

    fn objects_arg<T: elise::HeapType>(
        &mut self,
        index: usize,
        interface: &str,
    ) -> Option<Vec<v8::Local<'s, v8::Object>>> {
        self.with_scoped(|scoped| scoped.objects_arg::<T>(index, interface))
    }

    /// A wrapper is told by its type's tag: no scope.
    #[inline]
    fn object_if<T: elise::HeapType>(&mut self, index: usize) -> Option<v8::Local<'s, v8::Object>> {
        let value = K::arg(&self.info, index);
        if bindings::is_wrapper::<T>(self.info.isolate(), value) {
            return v8::Local::<v8::Object>::try_from(value).ok();
        }
        None
    }

    /// A boolean itself: no scope.
    #[inline]
    fn bool_if(&mut self, index: usize) -> Option<bool> {
        let value = K::arg(&self.info, index);
        value.is_boolean().then(|| value.is_true())
    }

    /// A small integer is read from its handle; another number is the
    /// whole front end's.
    #[inline]
    fn number_if(&mut self, index: usize) -> Option<f64> {
        let value = K::arg(&self.info, index);
        if !value.is_number() {
            return None;
        }
        match v8::machopo::as_smi(value) {
            Some(number) => Some(f64::from(number)),
            None => self.with_scoped(|scoped| scoped.number_if(index)),
        }
    }

    /// The view is the first argument, as `array_view_arg` took it.
    fn finish_filled_view(&mut self, bytes: Vec<u8>) {
        self.with_scoped(|scoped| scoped.finish_filled_view(bytes));
    }

    fn finish_new_uint8_array(&mut self, bytes: Vec<u8>) {
        self.with_scoped(|scoped| scoped.finish_new_uint8_array(bytes));
    }

    fn finish_new_typed_array(&mut self, array: dom_api::typed::NewTypedArray) {
        self.with_scoped(|scoped| scoped.finish_new_typed_array(array));
    }

    fn finish_booleans(&mut self, booleans: Vec<bool>) {
        self.with_scoped(|scoped| scoped.finish_booleans(booleans));
    }

    fn finish_new_float32_array(&mut self, values: [f32; 16]) {
        self.with_scoped(|scoped| scoped.finish_new_float32_array(values));
    }

    fn finish_new_float64_array(&mut self, values: [f64; 16]) {
        self.with_scoped(|scoped| scoped.finish_new_float64_array(values));
    }

    fn finish_json_object(&mut self, members: Vec<(&'static str, dom_api::typed::PendingJson)>) {
        self.with_scoped(|scoped| scoped.finish_json_object(members));
    }

    fn finish_new_frozen_objects(&mut self, objects: Vec<(ObjectRoot, usize)>) {
        self.with_scoped(|scoped| scoped.finish_new_frozen_objects(objects));
    }

    fn finish_quad_json(&mut self, points: [dom::ObjectRoot; 4]) {
        self.with_scoped(|scoped| scoped.finish_quad_json(points));
    }

    fn finish_form_data_value(&mut self, value: Option<dom_api::typed::PendingFormDataValue>) {
        self.with_scoped(|scoped| scoped.finish_form_data_value(value));
    }

    fn finish_form_data_values(&mut self, values: Vec<dom_api::typed::PendingFormDataValue>) {
        self.with_scoped(|scoped| scoped.finish_form_data_values(values));
    }

    fn finish_read_back(&mut self, index: usize, read: Vec<dom_api::typed::ReadBack>) {
        self.with_scoped(|scoped| scoped.finish_read_back(index, read));
    }

    fn finish_encode_into(&mut self, result: dom_api::typed::EncodeIntoResult) {
        self.with_scoped(|scoped| scoped.finish_encode_into(result));
    }

    fn body_arg(
        &mut self,
        index: usize,
    ) -> Option<Option<dom_api::typed::BodyArg<v8::Local<'s, v8::Object>>>> {
        self.with_scoped(|scoped| scoped.body_arg(index))
    }

    fn xhr_body_arg(
        &mut self,
        index: usize,
    ) -> Option<Option<dom_api::typed::XhrBodyArg<v8::Local<'s, v8::Object>>>> {
        self.with_scoped(|scoped| scoped.xhr_body_arg(index))
    }

    fn websocket_protocols_arg(&mut self, index: usize) -> Option<Vec<String>> {
        self.with_scoped(|scoped| scoped.websocket_protocols_arg(index))
    }

    fn websocket_send_arg(
        &mut self,
        index: usize,
    ) -> Option<dom_api::typed::WebSocketSendArg<v8::Local<'s, v8::Object>>> {
        self.with_scoped(|scoped| scoped.websocket_send_arg(index))
    }

    fn broadcast_message_arg(
        &mut self,
        index: usize,
    ) -> Option<std::sync::Arc<dom::BroadcastMessageData>> {
        self.with_scoped(|scoped| scoped.broadcast_message_arg(index))
    }

    /// Live unshared, fixed-length `Uint8ClampedArray`s are accepted with no
    /// scope (`fixed_unshared_view_byte_length` checks the backing store
    /// without allocating on V8's heap). Zero-length (possibly detached or
    /// out-of-bounds resizable), shared, resizable, or non-array inputs fall
    /// back to `Scoped` for exact `classify_view` / `TypeError` handling.
    #[inline]
    fn uint8_clamped_arg(
        &mut self,
        index: usize,
    ) -> Option<dom_api::typed::Uint8ClampedArg<v8::Local<'s, v8::Value>>> {
        let value = K::arg(&self.info, index);
        if let Ok(array) = v8::Local::<v8::Uint8ClampedArray>::try_from(value)
            && let Some(len) = bindings::fixed_unshared_view_byte_length(&array)
        {
            return Some(dom_api::typed::Uint8ClampedArg { array: value, len });
        }
        self.with_scoped(|scoped| scoped.uint8_clamped_arg(index))
    }

    #[inline(always)]
    fn arg_count(&mut self) -> usize {
        K::length(&self.info)
    }

    #[inline(always)]
    fn is_undefined(&mut self, index: usize) -> bool {
        K::arg(&self.info, index).is_undefined()
    }

    #[inline(always)]
    fn is_null_or_undefined(&mut self, index: usize) -> bool {
        K::arg(&self.info, index).is_null_or_undefined()
    }

    /// A boolean itself is read at once, and so is what script most often
    /// passes for one: nothing (undefined, or null) and a small integer
    /// (`arc(.., 0)`), which `ToBoolean` tells by the value alone. Anything
    /// else (a string, an object, a double) is V8's `ToBoolean`, in a
    /// scope.
    #[inline(always)]
    fn bool_arg(&mut self, index: usize) -> bool {
        let value = K::arg(&self.info, index);
        if value.is_true() {
            return true;
        }
        if value.is_false() || value.is_null_or_undefined() {
            return false;
        }
        if let Some(integer) = v8::machopo::as_smi(value) {
            return integer != 0;
        }
        self.with_scoped(|scoped| scoped.bool_arg(index))
    }

    /// A small integer (most integer arguments) is read from its handle;
    /// anything else is `ToInt32`'s, which may run script.
    #[inline(always)]
    fn i32_arg(&mut self, index: usize) -> Option<i32> {
        let value = K::arg(&self.info, index);
        match v8::machopo::as_smi(value) {
            Some(value) => Some(value),
            // A missing optional one (`setTimeout(f)`): `ToInt32` of
            // undefined.
            None if value.is_undefined() => Some(0),
            None => self.with_scoped(|scoped| scoped.i32_arg(index)),
        }
    }

    /// As `i32_arg`: a negative small integer wraps, as `ToUint32` does.
    #[inline(always)]
    fn u32_arg(&mut self, index: usize) -> Option<u32> {
        // An indexed getter's index is a number already.
        if let Some(number) = K::number_arg(&self.info, index) {
            return Some(number);
        }
        let value = K::arg(&self.info, index);
        match v8::machopo::as_smi(value) {
            Some(value) => Some(value.cast_unsigned()),
            None if value.is_undefined() => Some(0),
            None => self.with_scoped(|scoped| scoped.u32_arg(index)),
        }
    }

    /// A number is read with no conversion (a small integer from its
    /// handle, another by V8's `Number::Value`); anything else is
    /// `ToNumber`'s, which may run script, and what isn't finite where it
    /// must be is the whole front end's `TypeError`.
    #[inline(always)]
    fn f64_arg(&mut self, index: usize, finite: bool) -> Option<f64> {
        let value = K::arg(&self.info, index);
        let number = match v8::machopo::as_smi(value) {
            Some(value) => Some(f64::from(value)),
            None => v8::Local::<v8::Number>::try_from(value)
                .ok()
                .map(|number| number.value()),
        };
        match number {
            Some(number) if !finite || number.is_finite() => Some(number),
            _ => self.with_scoped(|scoped| scoped.f64_arg(index, finite)),
        }
    }

    /// An object of the DOM's of type `T`, checked with the isolate
    /// alone; anything else is the whole front end's `TypeError`.
    #[inline(always)]
    fn object_arg<T: elise::HeapType>(
        &mut self,
        index: usize,
        interface: &str,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        let value = K::arg(&self.info, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        if bindings::is_wrapper::<T>(self.info.isolate(), value) {
            return v8::Local::<v8::Object>::try_from(value).ok().map(Some);
        }
        self.with_scoped(|scoped| scoped.object_arg::<T>(index, interface))
    }

    #[inline(always)]
    fn target_arg(
        &mut self,
        index: usize,
        interface: &str,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        let value = K::arg(&self.info, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        let isolate = self.info.isolate();
        if bindings::is_wrapper::<Node>(isolate, value)
            || bindings::is_wrapper::<Window>(isolate, value)
            || bindings::is_wrapper::<EventTargetImpl>(isolate, value)
        {
            return v8::Local::<v8::Object>::try_from(value).ok().map(Some);
        }
        self.with_scoped(|scoped| scoped.target_arg(index, interface))
    }

    /// The reactions' callbacks are script: the whole front end's, which
    /// is their script host.
    #[cold]
    #[inline(never)]
    fn invoke_ce_reactions(&mut self) {
        dom_api::typed::ScriptFront::invoke_left_reactions(self);
    }
}

/// What a member's function asks of its script host, in a scope each
/// makes for itself (`StateInfo::with_scope`): the handles it makes are
/// the callback's (V8's own handle scope of it), and nothing of one is
/// kept for the next but what the member's function passes on.
impl<'s, K: InfoKind<'s>> dom_api::typed::ScriptFront for InfoFront<'s, K> {
    /// The lifecycle callbacks `define` read: `connectedCallback`,
    /// `disconnectedCallback`, `adoptedCallback`,
    /// `attributeChangedCallback`.
    type Lifecycle = [Option<v8::Local<'s, v8::Function>>; 4];
    type Engine = crate::frames::V8Frames;

    fn with_frames<R>(
        &mut self,
        f: impl FnOnce(&mut crate::frames::Frames, &mut dom::Dom) -> R,
    ) -> R {
        let (state, _) = self.info.state_mut();
        f(&mut state.frames, &mut state.dom)
    }

    fn script_stack(&mut self) -> Option<std::rc::Rc<str>> {
        self.info
            .with_scope(|mut scope, _| crate::state::capture_stack(&mut scope))
    }

    fn constructor_is_constructor(
        &mut self,
        constructor: &Callback<v8::Local<'s, v8::Value>>,
    ) -> bool {
        v8::Local::<v8::Object>::try_from(constructor.0).is_ok_and(|object| object.is_constructor())
    }

    fn constructor_is_defined(
        &mut self,
        registry: &Persistent<dom::CustomElementRegistry>,
        constructor: &Callback<v8::Local<'s, v8::Value>>,
    ) -> bool {
        let constructor = *constructor;
        self.read(|cx, op| {
            let number = op.callback_number(constructor);
            cx.custom_element_definitions_numbered(registry.get(cx.gc), number)
                .into_iter()
                .any(|definition| {
                    op.same_callback(cx, cx.definition_edges(definition).constructor, constructor)
                })
        })
    }

    fn read_custom_element_constructor(
        &mut self,
        constructor: &Callback<v8::Local<'s, v8::Value>>,
    ) -> Result<(dom_api::typed::ConstructorInfo, Self::Lifecycle), ApiError> {
        let constructor =
            v8::Local::<v8::Object>::try_from(constructor.0).expect("a constructor, checked");
        let read = self.info.with_scope(|mut scope, _| {
            crate::custom_elements::read_constructor(scope.scope(), constructor)
        });
        // V8's exception is the member's: no other thrown over it.
        read.map(|(callbacks, info)| (info, callbacks))
            .ok_or(ApiError::Thrown)
    }

    fn store_custom_element_definition(
        &mut self,
        registry: &Persistent<dom::CustomElementRegistry>,
        definition: &Persistent<dom::CustomElementDefinition>,
        constructor: &Callback<v8::Local<'s, v8::Value>>,
        callbacks: Self::Lifecycle,
    ) {
        let constructor =
            v8::Local::<v8::Object>::try_from(constructor.0).expect("a constructor, checked");
        self.mutate(|cx, op| {
            let edges = cx.definition_edges(definition.get(cx.gc));
            op.no_gc.set_strong(edges.constructor, constructor);
            cx.set_definition_constructor_number(
                registry.get(cx.gc),
                definition.get(cx.gc),
                front::number(constructor),
            );
            let callback_edges = [
                (edges.connected, dom::Callback::Connected),
                (edges.disconnected, dom::Callback::Disconnected),
                (edges.adopted, dom::Callback::Adopted),
                (edges.attribute_changed, dom::Callback::AttributeChanged),
            ];
            let mut has = 0;
            for ((edge, which), callback) in callback_edges.into_iter().zip(callbacks) {
                if let Some(callback) = callback {
                    op.no_gc.set_strong(edge, callback.into());
                    has |= which.bit();
                }
            }
            cx.set_definition_callbacks(definition.get(cx.gc), has);
        });
    }

    /// The constructor constructed, in a `TryCatch`: what it threw, or a
    /// `TypeError` if it gave another object than `element`'s wrapper,
    /// reported at its realm.
    fn upgrade_element(
        &mut self,
        definition: &Persistent<dom::CustomElementDefinition>,
        element: &Persistent<Node>,
    ) -> bool {
        self.info.with_scope(|mut scope, _| {
            crate::state::report_before_script(&mut scope);
            crate::listeners::call_constructor(&mut scope, |scope| {
                front::upgrade_element(scope, definition, element)
            })
        })
    }

    fn call_lifecycle_callback(
        &mut self,
        element: &Persistent<Node>,
        definition: &Persistent<dom::CustomElementDefinition>,
        callback: dom_api::LifecycleCallback,
    ) {
        self.info.with_scope(|mut scope, _| {
            crate::state::report_before_script(&mut scope);
            crate::listeners::call_function(&mut scope, |scope| {
                front::call_lifecycle_callback(scope, element, definition, callback);
            });
        });
    }

    fn pending_input(&mut self, include_continuous: bool) -> Vec<dom_api::PendingInput> {
        self.info.with_scope(|mut scope, _| {
            crate::listeners::pending_input(&mut scope, include_continuous)
        })
    }

    fn related_top_documents(&mut self, document: &dom::NodeRoot) -> Vec<dom::NodeRoot> {
        self.info
            .with_scope(|mut scope, _| crate::frames::related_top_documents(&mut scope, document))
    }

    fn related_remote_windows(
        &mut self,
        document: &dom::NodeRoot,
    ) -> Vec<elise::Persistent<dom::RemoteWindow>> {
        self.info
            .with_scope(|mut scope, _| crate::frames::related_remote_windows(&mut scope, document))
    }

    fn new_root_realms(&mut self) -> Option<crate::frames::RootRealms> {
        Some(
            self.info
                .with_scope(|mut scope, _| crate::frames::new_root_realms(&mut scope)),
        )
    }

    fn create_window_realm(
        &mut self,
        cross_origin_isolated: bool,
        is_secure_context: bool,
        proxy_of: Option<&dom_api::WindowRoot>,
        origin: dom_api::RealmOrigin,
    ) -> (crate::frames::Realm, dom::NodeRoot) {
        self.info.with_scope(|mut scope, _| {
            crate::frames::create_realm(
                &mut scope,
                cross_origin_isolated,
                is_secure_context,
                proxy_of,
                origin,
            )
        })
    }

    fn realm_made(
        &mut self,
        realm: &crate::frames::Realm,
        local_root: dom_api::FrameId,
        is_local_root: bool,
        devtools: dom_api::DevToolsFrameToken,
        origin_of: &dom::NodeRoot,
    ) {
        self.info.with_scope(|mut scope, _| {
            crate::frames::realm_made(
                &mut scope,
                realm,
                local_root,
                is_local_root,
                devtools,
                origin_of,
            );
        });
    }

    fn open_storage_area(
        &mut self,
        document: &dom::NodeRoot,
        kind: dom::StorageKind,
    ) -> Option<dom_api::OpenedStorageArea> {
        self.info
            .with_scope(|mut scope, _| crate::frames::open_storage_area(&mut scope, document, kind))
    }

    fn cookie_call(
        &mut self,
        document: &dom::NodeRoot,
        url: &str,
        call: dom_api::CookieCall,
    ) -> dom_api::CookieReply {
        self.info
            .with_scope(|mut scope, _| crate::frames::cookie_call(&mut scope, document, url, call))
    }

    fn reject_promise_with_reason(&mut self, promise: u64, signal: &Persistent<EventTargetImpl>) {
        self.info.with_scope(|mut scope, _| {
            crate::listeners::reject_promise_with_reason(&mut scope, promise, signal);
        });
    }

    fn run_abort_callback(
        &mut self,
        algorithm: &Persistent<dom::AbortAlgorithm>,
        signal: &Persistent<EventTargetImpl>,
    ) {
        self.info.with_scope(|mut scope, _| {
            crate::listeners::run_abort_callback(&mut scope, algorithm, signal);
        });
    }

    fn match_validity_pattern(
        &mut self,
        control: &NodeRoot,
        pending: &dom::PendingPattern,
    ) -> dom::PatternOutcome {
        self.info.with_scope(|mut scope, _| {
            crate::listeners::match_validity_pattern(&mut scope, control, pending)
        })
    }

    fn resolve_when_defined(
        &mut self,
        pending: &[u64],
        _: &Persistent<dom::CustomElementDefinition>,
        constructor: &Callback<v8::Local<'s, v8::Value>>,
    ) {
        let constructor = constructor.0;
        self.info.with_scope(|mut scope, _| {
            for id in pending {
                let (state, _) = scope.state_mut();
                let Some(resolver) = state.when_defined.remove(id) else {
                    continue;
                };
                let scope = scope.scope();
                let resolver = v8::Local::new(scope, resolver);
                resolver.resolve(scope, constructor);
            }
        });
    }

    fn call_listener(&mut self, event: &Persistent<dom::Event>, index: usize) {
        self.info.with_scope(|mut scope, _| {
            crate::listeners::call_listener(&mut scope, event, index, false);
        });
    }

    fn import_script(&mut self, url: &url::Url) -> Result<(), dom_api::ImportError> {
        self.info
            .with_scope(|mut scope, _| crate::worker::import_script(&mut scope, url))
    }

    fn fetch_xhr_sync(
        &mut self,
        request: &dom::FetchRequest,
        timeout: Option<std::time::Duration>,
    ) -> dom_api::SyncXhrAnswer {
        self.info
            .with_scope(|mut scope, _| crate::frames::fetch_xhr_sync(&mut scope, request, timeout))
    }

    fn send_fetches(&mut self) {
        self.info
            .with_scope(|mut scope, _| crate::frames::send_fetches(&mut scope));
    }

    fn lookup_namespace_uri(
        &mut self,
        resolver: &Callback<v8::Local<'s, v8::Value>>,
        prefix: &str,
    ) -> Option<String> {
        let resolver =
            v8::Local::<v8::Object>::try_from(resolver.0).expect("a callback interface, checked");
        self.info.with_scope(|mut scope, _| {
            crate::listeners::call_function(&mut scope, |scope| {
                crate::listeners::lookup_namespace_uri(scope, resolver, prefix)
            })
        })
    }

    fn call_node_filter(
        &mut self,
        traversal: &dom::TraversalRoot,
        node: &NodeRoot,
    ) -> Result<u16, ApiError> {
        self.info.with_scope(|mut scope, _| {
            let filtered = crate::listeners::call_function(&mut scope, |scope| {
                crate::listeners::call_node_filter(scope, traversal, node)
            });
            // Caught so that the call's `TryCatch` ends, thrown again at
            // once: V8 holds it until the member returns, as it is.
            filtered.map_err(|thrown| {
                bindings::throw(scope.scope(), thrown);
                ApiError::Thrown
            })
        })
    }

    fn run_classic_script(
        &mut self,
        document: &dom::NodeRoot,
        script: &dom_api::ClassicScript<'_>,
    ) {
        self.info.with_scope(|mut scope, _| {
            crate::state::report_before_script(&mut scope);
            dom_api::ScriptHost::run_classic_script(
                &mut crate::listeners::Host { scope: &mut scope },
                document,
                script,
            );
        });
    }

    fn start_module_graph(&mut self, document: &dom::NodeRoot, start: dom_api::ModuleStart) {
        self.info.with_scope(|mut scope, _| {
            dom_api::ScriptHost::start_module_graph(
                &mut crate::listeners::Host { scope: &mut scope },
                document,
                start,
            );
        });
    }

    fn register_import_map(
        &mut self,
        document: &dom::NodeRoot,
        source: &str,
        base_url: Option<&url::Url>,
    ) {
        self.info.with_scope(|mut scope, _| {
            crate::state::report_before_script(&mut scope);
            dom_api::ScriptHost::register_import_map(
                &mut crate::listeners::Host { scope: &mut scope },
                document,
                source,
                base_url,
            );
        });
    }

    fn send_sheet_fetches(&mut self, document: &dom::NodeRoot) {
        self.info.with_scope(|mut scope, _| {
            dom_api::ScriptHost::send_sheet_fetches(
                &mut crate::listeners::Host { scope: &mut scope },
                document,
            );
        });
    }

    fn start_remote_blob_read(
        &mut self,
        handle: dom::RemoteBlob,
        offset: u64,
        len: u64,
        pending: dom_api::PendingRemoteBlobRead,
    ) -> Option<u64> {
        self.info
            .state_mut()
            .0
            .caches
            .hosts
            .start_blob_read(handle, offset, len, pending)
    }

    fn body_stream_state(&mut self, target: &dom::ObjectRoot) -> dom_api::typed::BodyStreamState {
        self.info
            .with_scope(|mut scope, _| crate::streams::body_stream_state(scope.scope(), target))
    }

    fn tee_body_stream(
        &mut self,
        src: &dom::ObjectRoot,
        dst: &dom::ObjectRoot,
    ) -> Result<(), ApiError> {
        self.info
            .with_scope(|mut scope, _| crate::streams::tee_body_stream(scope.scope(), src, dst))
    }
}

impl<'s, K: InfoKind<'s>> OpFront for InfoOp<'_, 's, K> {
    #[inline(always)]
    fn str_param<'a>(&mut self, string: &'a ArgString<'s>) -> &'a str {
        string.text_in_info(&mut self.no_gc)
    }

    #[inline(always)]
    fn this_as<'gc, T: elise::HeapType>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
    ) -> Option<elise::Gc<'gc, T>> {
        K::this_as(&mut self.no_gc, cx, self.this)
    }

    /// The call's new object made the object's wrapper (V8 returns it).
    #[inline(always)]
    fn construct_object<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, object: dom::ObjectRef<'gc>) {
        front::wrap_new_object(&mut self.no_gc, cx, K::new_object(self.this), object);
        front::count(&self.caches.wrappers_made);
    }

    /// A new element, or one being upgraded that has no wrapper: the
    /// call's new object made its. One that has a wrapper: that given
    /// as the call's result now (from its edge's handle), its prototype
    /// set after the operation.
    fn construct_html<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        constructed: dom_api::HtmlConstructed<'gc>,
    ) -> Option<NodeRoot> {
        let element = match constructed {
            dom_api::HtmlConstructed::New(element) => element,
            dom_api::HtmlConstructed::Upgrading(element) => {
                if self.no_gc.return_wrapper(cx.wrapper_edge(element)) {
                    return Some(cx.root(element));
                }
                element
            }
        };
        self.construct_object(cx, dom::ObjectRef::Node(element));
        None
    }

    /// `new.target`'s number (V8's identity hash), if it is an object.
    #[inline(always)]
    fn new_target_number(&mut self) -> Option<u32> {
        v8::Local::<v8::Object>::try_from(K::new_target(self.this))
            .ok()
            .map(front::number)
    }

    /// Compared in place, no local made of the edge's.
    #[inline(always)]
    fn is_new_target(&mut self, _: &ApiCx<'_, '_>, edge: &JsEdge) -> bool {
        self.no_gc.refers_to(edge, K::new_target(self.this))
    }

    /// In place, unless V8 keeps the bytes on its heap (a small array):
    /// copied to the stack then. The array's handle is the callback's own
    /// handle scope's.
    fn with_array_bytes(
        &mut self,
        _: &ApiCx<'_, '_>,
        edge: &JsEdge,
        f: &mut dyn FnMut(Option<&[u8]>),
    ) {
        let array = self
            .no_gc
            .strong_value(edge)
            .and_then(|value| v8::Local::<v8::Uint8ClampedArray>::try_from(value).ok());
        match array {
            Some(array) => bindings::with_view_bytes(&array, |bytes| f(Some(bytes))),
            None => f(None),
        }
    }

    fn copy_buffer_source(&mut self, value: v8::Local<'s, v8::Value>) -> Vec<u8> {
        front::copy_validated_buffer_source(value)
    }

    fn copy_number_list<T: ListNumber>(
        &mut self,
        array: v8::Local<'s, v8::Value>,
        which: Slice,
    ) -> NumberVec<T> {
        front::copy_number_list(array, which)
    }

    fn with_view_range<R>(
        &mut self,
        view: v8::Local<'s, v8::Value>,
        range: Range<usize>,
        f: impl FnOnce(&[u8]) -> R,
    ) -> Option<R> {
        front::with_view_range(view, range, f)
    }

    fn view_len(&mut self, view: v8::Local<'s, v8::Value>) -> usize {
        front::view_len(view)
    }

    fn incumbent_context<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
    ) -> Option<elise::Gc<'gc, dom::ExecutionContext>> {
        let Some(global) = self.incumbent_window else {
            return self.current_context(cx);
        };
        self.no_gc
            .unwrap::<Window>(cx.gc, global)
            .map(|window| cx.window_context(window))
    }

    #[inline(always)]
    fn current_context<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
    ) -> Option<elise::Gc<'gc, dom::ExecutionContext>> {
        let global = self.realm_global()?;
        if let Some(window) = self.no_gc.unwrap::<Window>(cx.gc, global) {
            return Some(cx.window_context(window));
        }
        // A worker's realm's.
        self.no_gc
            .unwrap::<dom::WorkerGlobalScope>(cx.gc, global)
            .map(|global| cx.worker_global_context(global))
    }

    fn worker_host(&mut self) -> Option<&dyn dom_api::WorkerHost> {
        self.caches.hosts.worker_host.as_deref()
    }

    fn worker_global_host(&mut self) -> Option<&dyn dom_api::WorkerGlobalHost> {
        self.caches.hosts.worker_global_host.as_deref()
    }

    fn register_idb_scope<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        context: elise::Gc<'gc, dom::ExecutionContext>,
    ) -> u64 {
        self.caches.hosts.indexed_db.register_scope(cx, context)
    }

    fn next_idb_id(&mut self) -> u64 {
        self.caches.hosts.indexed_db.next_id()
    }

    fn send_indexed_db(&mut self, request: dom_api::OutboundIdbRequest) {
        self.caches.hosts.indexed_db.send(request);
    }

    fn ask_storage_estimate(&mut self, loader: Option<u64>) -> Option<u64> {
        self.caches.hosts.storage_estimate_sink.as_ref()?(loader)
    }

    fn start_remote_blob_read(
        &mut self,
        handle: dom::RemoteBlob,
        offset: u64,
        len: u64,
        pending: dom_api::PendingRemoteBlobRead,
    ) -> Option<u64> {
        self.caches
            .hosts
            .start_blob_read(handle, offset, len, pending)
    }

    fn storage_changed(&mut self, change: dom::StorageChange) {
        if let Some(host) = self.caches.hosts.storage_host.as_deref() {
            host.storage_changed(change);
        }
    }

    fn set_cookie(&mut self, loader: u64, url: &str, line: &str) {
        if let Some(host) = self.caches.hosts.cookie_host.as_deref() {
            host.set_cookie(loader, url, line);
        }
    }

    fn set_body_stream(&mut self, edge: &JsEdge, stream: &v8::Local<'s, v8::Object>) {
        self.no_gc.set_strong(edge, *stream);
    }

    fn copy_body_stream(&mut self, from: &JsEdge, to: &JsEdge) -> bool {
        if let Some(value) = self.no_gc.strong_value(from)
            && let Ok(object) = v8::Local::<v8::Object>::try_from(value)
        {
            self.no_gc.set_strong(to, object);
            true
        } else {
            false
        }
    }

    #[inline(always)]
    fn node<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, node: &v8::Local<'s, v8::Object>) -> NodeRef<'gc> {
        self.no_gc
            .unwrap::<Node>(cx.gc, *node)
            .expect("a wrapper, checked as it was taken")
    }

    #[inline(always)]
    fn object<'gc, T: elise::HeapType>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        object: &v8::Local<'s, v8::Object>,
    ) -> elise::Gc<'gc, T> {
        self.no_gc
            .unwrap::<T>(cx.gc, *object)
            .expect("a wrapper, checked as it was taken")
    }

    #[inline(always)]
    fn target<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        object: &v8::Local<'s, v8::Object>,
    ) -> TargetRef<'gc> {
        if let Some(node) = self.no_gc.unwrap::<Node>(cx.gc, *object) {
            return TargetRef::Node(node);
        }
        if let Some(window) = self.no_gc.unwrap::<Window>(cx.gc, *object) {
            return TargetRef::Window(window);
        }
        if let Some(global) = self.no_gc.unwrap::<dom::WorkerGlobalScope>(cx.gc, *object) {
            return TargetRef::WorkerGlobal(global);
        }
        TargetRef::EventTarget(
            self.no_gc
                .unwrap::<EventTargetImpl>(cx.gc, *object)
                .expect("an event target, checked as it was taken"),
        )
    }

    /// Whether the edge's object is the callback: compared in place, no
    /// local made of the edge's.
    #[inline(always)]
    fn same_callback(
        &mut self,
        _: &ApiCx<'_, '_>,
        edge: &JsEdge,
        callback: Callback<v8::Local<'s, v8::Value>>,
    ) -> bool {
        self.no_gc.refers_to(edge, callback.0)
    }

    /// An object as an object's strong edge, a timer's string as any
    /// value's.
    #[inline(always)]
    fn store_callback(
        &mut self,
        _: &ApiCx<'_, '_>,
        edge: &JsEdge,
        callback: Callback<v8::Local<'s, v8::Value>>,
    ) {
        match v8::Local::<v8::Object>::try_from(callback.0) {
            Ok(object) => self.no_gc.set_strong(edge, object),
            Err(_) => self.no_gc.set_strong_value(edge, callback.0),
        }
    }

    #[inline(always)]
    fn store_any(
        &mut self,
        _: &ApiCx<'_, '_>,
        edge: &JsEdge,
        value: AnyArg<v8::Local<'s, v8::Value>>,
    ) {
        self.no_gc.set_strong_value(edge, value.0);
    }

    fn store_rest(&mut self, _: &ApiCx<'_, '_>, edge: &JsEdge, rest: v8::Local<'s, v8::Array>) {
        self.no_gc.set_strong_value(edge, rest.into());
    }

    fn string_timer(&mut self) -> Option<dom_api::StringTimer> {
        self.string_timer.as_mut()?.check.take()
    }

    /// The calling script's fetch options as the arguments: an array no
    /// script sees (`listeners::call_timer` reads it).
    fn store_string_timer_options(&mut self, _: &ApiCx<'_, '_>, edge: &JsEdge) {
        if let Some(options) = self.string_timer.as_ref().and_then(|timer| timer.options) {
            self.no_gc.set_strong_value(edge, options.into());
        }
    }

    /// The engine's number for the callback (V8's identity hash).
    fn callback_number(&mut self, callback: Callback<v8::Local<'s, v8::Value>>) -> u32 {
        v8::Local::<v8::Object>::try_from(callback.0).map_or(0, front::number)
    }

    // V8's `undefined` is the return value until set.
    fn ret_undefined(&mut self) {}

    #[inline(always)]
    fn ret_null(&mut self) {
        K::note_null(self.noted);
        self.no_gc.ret().set_null();
    }

    /// The value as it is, from the edge's own handle (no local made);
    /// undefined if none.
    #[inline(always)]
    fn ret_any<'gc>(&mut self, _: &ApiCx<'_, 'gc>, edge: &'gc JsEdge) {
        if !self.no_gc.return_value(edge) {
            self.no_gc.ret().set_undefined();
        }
    }

    #[inline(always)]
    fn ret_any_or_null<'gc>(&mut self, _: &ApiCx<'_, 'gc>, edge: &'gc JsEdge) {
        if !self.no_gc.return_value(edge) {
            self.no_gc.ret().set_null();
        }
    }

    #[inline(always)]
    fn ret_any_or_undefined<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, edge: Option<&'gc JsEdge>) {
        match edge {
            Some(edge) => self.ret_any(cx, edge),
            None => self.no_gc.ret().set_undefined(),
        }
    }

    #[inline(always)]
    fn ret_bool(&mut self, value: bool) {
        if K::note_bool(self.noted, value) {
            self.no_gc.ret().set_bool(value);
        }
    }

    /// A Smi's at once; past one a heap number, made after the operation.
    #[inline(always)]
    fn ret_u32(&mut self, value: u32) -> Option<f64> {
        (!self.no_gc.ret().set_smi_u32(value)).then(|| value.into())
    }

    #[inline(always)]
    fn ret_i32(&mut self, value: i32) -> Option<f64> {
        (!self.no_gc.ret().set_smi_i32(value)).then(|| value.into())
    }

    /// A Smi's at once (an integer in its range, not -0); another a heap
    /// number, made after the operation.
    #[inline(always)]
    fn ret_f64(&mut self, value: f64) -> Option<f64> {
        let integer = value.fract() == 0.0
            && value.abs() <= f64::from(i32::MAX)
            && !(value == 0.0 && value.is_sign_negative());
        let given = integer
            && self
                .no_gc
                .ret()
                .set_smi_i32(base::numerics::saturated_cast::<i32, f64>(value));
        (!given).then_some(value)
    }

    /// The string's cached V8 string, returned from the cache's weak
    /// handle; else made after the operation.
    #[inline(always)]
    fn ret_string(&mut self, value: &DomString) -> Option<PendingString> {
        // V8's own empty string, whatever string of the DOM's it is (one
        // made for the call is no entry of the cache).
        if value.is_empty() {
            K::note_empty(self.noted);
            self.no_gc.ret().set_empty_string();
            return None;
        }
        if K::note_some(self.noted) {
            return None;
        }
        let returned = self
            .caches
            .strings
            .find(value)
            .is_some_and(|weak| self.no_gc.return_weak(weak));
        (!returned).then(|| PendingString::String(value.clone()))
    }

    /// The text itself is carried out of the operation: no string of the
    /// DOM's is made of it, none looked up in the cache.
    #[inline(always)]
    fn ret_fresh_string(&mut self, value: std::borrow::Cow<'static, str>) -> Option<PendingString> {
        if value.is_empty() {
            K::note_empty(self.noted);
            self.no_gc.ret().set_empty_string();
            return None;
        }
        if K::note_some(self.noted) {
            return None;
        }
        front::count(&self.caches.fresh_strings);
        Some(PendingString::Fresh(value))
    }

    /// The name's V8 string, returned from its global; else made after
    /// the operation.
    #[inline(always)]
    fn ret_name(&mut self, id: NameId) -> Option<PendingString> {
        // The names table's empty string: V8's own.
        if id == names::NONE {
            K::note_empty(self.noted);
            self.no_gc.ret().set_empty_string();
            return None;
        }
        if K::note_some(self.noted) {
            return None;
        }
        match usize::try_from(id)
            .ok()
            .and_then(|index| self.caches.names.get(index))
            .and_then(Option::as_ref)
        {
            Some(string) => {
                self.no_gc.return_global(string);
                None
            }
            None => Some(PendingString::Name(id, names::string(id))),
        }
    }

    /// The node's wrapper, written from the node's reference to it; else
    /// made after the operation.
    #[inline(always)]
    fn ret_node<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> Option<PendingNode> {
        if K::note_some(self.noted) {
            return None;
        }
        if self.no_gc.return_wrapper(cx.wrapper_edge(node)) {
            return None;
        }
        Some(self.root_node(cx, node))
    }

    /// The object's wrapper, written from the object's reference to it;
    /// else made after the operation.
    #[inline(always)]
    fn ret_object<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        object: ObjectRef<'gc>,
    ) -> Option<(ObjectRoot, usize)> {
        if K::note_some(self.noted) {
            return None;
        }
        if self.no_gc.return_wrapper(cx.object_wrapper_edge(object)) {
            return None;
        }
        Some(self.root_object(cx, object))
    }

    /// A node its member made: the wrapper made ahead is its, if it is of
    /// the node's interface (most), with no root and no operation after;
    /// else as any node (one of another interface than foreseen, or none
    /// made ahead: its wrapper is made after).
    #[inline(always)]
    fn ret_new_node<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        node: NodeRef<'gc>,
        prepared: Option<(bindings::NewWrapper<'s>, usize)>,
    ) -> Option<PendingNode> {
        match prepared {
            Some((wrapper, interface)) if interface == front::interface_of(cx, node) => {
                let wrapper = self.no_gc.wrap_new(cx.gc, wrapper, node);
                self.no_gc.set_wrapper(cx.wrapper_edge(node), wrapper);
                front::count(&self.caches.wrappers_made);
                front::count(&self.caches.wrappers_ahead);
                self.no_gc.ret().set(wrapper.into());
                None
            }
            prepared => {
                if prepared.is_some() {
                    front::count(&self.caches.wrappers_wasted);
                }
                self.ret_node(cx, node)
            }
        }
    }

    /// A custom element to construct after the operation (its
    /// constructor is script).
    #[cold]
    #[inline(never)]
    fn ret_construct<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        definition: elise::Gc<'gc, dom::CustomElementDefinition>,
        document: NodeRef<'gc>,
    ) -> Option<PendingNode> {
        Some(PendingNode::Construct(
            Persistent::new(cx.gc, definition),
            cx.root(document),
        ))
    }
}

impl<'s, K: InfoKind<'s>> InfoOp<'_, 's, K> {
    /// The window of the realm a member that asked for one runs in
    /// (`InfoFront::prepare_window`): another realm's found before the
    /// operation (the incumbent or the entry realm's, or `this`'s relevant
    /// one), else the current realm's context's global, read from the
    /// isolate now; none if that isn't a window of the DOM's.
    #[inline(always)]
    fn realm_window<'gc>(&mut self, cx: &ApiCx<'_, 'gc>) -> Option<elise::Gc<'gc, Window>> {
        let global = self.realm_global()?;
        self.no_gc.unwrap::<Window>(cx.gc, global)
    }

    /// The global object of the realm the member asked for (`realm_window`'s
    /// window's, or a worker's global's): another realm's an argument
    /// prepared, else the current one's if it asked.
    #[inline(always)]
    fn realm_global(&mut self) -> Option<v8::Local<'s, v8::Object>> {
        if let Some(global) = self.other_window {
            return Some(global);
        }
        if !self.window {
            return None;
        }
        Some(self.no_gc.current_global())
    }

    /// As `root_node`, an object of any type.
    #[cold]
    #[inline(never)]
    fn root_object<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        object: ObjectRef<'gc>,
    ) -> (ObjectRoot, usize) {
        (cx.root_object(object), dom_api::interface_of(cx, object))
    }

    /// A node with no wrapper, rooted for after the operation, and its
    /// interface: out of line (the interface's lookup).
    #[cold]
    #[inline(never)]
    fn root_node<'gc>(&mut self, cx: &dom::Cx<'_, 'gc>, node: NodeRef<'gc>) -> PendingNode {
        // Its realm told here, in the operation it is already in: none
        // of its own after.
        let here = match dom_api::realm_document(cx, ObjectRef::Node(node)) {
            None => true,
            Some(document) => {
                let global = self.no_gc.current_global();
                self.no_gc
                    .unwrap::<Window>(cx.gc, global)
                    .is_some_and(|window| elise::Gc::ptr_eq(cx.window_document(window), document))
            }
        };
        let (root, interface) = (cx.root(node), front::interface_of(cx, node));
        if here {
            PendingNode::Node(root, interface)
        } else {
            PendingNode::Elsewhere(root, interface)
        }
    }
}
