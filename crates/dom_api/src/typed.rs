//! Typed paths: what `declare!` generates for each member, which a front
//! end makes a call of its own from (Blink's bindings generator makes one
//! V8 callback for each attribute and operation). Nothing here is of an
//! engine: a member's path is generic over its front end (`Front`), which
//! gets each one as a type (`TypedMember`) from a visit (`visit_typed`), so
//! that it makes one call of its own for each, with no lookup of the
//! member and no `dyn` between the engine and the member's function.
//!
//! A call converts its arguments first, which may run script (WebIDL's
//! `ToString` of an object), so outside the DOM's operation; then runs one
//! operation of the DOM, which the front end opens (`Front::mutate`;
//! `Front::read` for a getter, which needs no safepoint and borrows the
//! DOM shared): `this` and the arguments' nodes there, the member's
//! function, and its result handed to the front end's side in the
//! operation (`OpFront`) while its nodes are still the operation's; then,
//! the operation over, the front end makes what the result needs of its
//! engine (`Front::finish`). The engine's allocation may collect its heap,
//! and in a heap it drives, the DOM's too (V8's major GC marks it): never
//! in an operation, whose nodes are no roots. The front end's side in an
//! operation borrows the front end, so the engine's own calls (script,
//! allocation) are out of its reach there.

use std::marker::PhantomData;
use std::ops::Range;

use base::numerics::saturated_cast;
use dom::{
    DomString, EventTargetImpl, NameId, Node, NodeKind, NodeRef, NodeRoot, ObjectRef, ObjectRoot,
    StrRef, TargetRef, TargetRoot, TraversalRoot, names,
};
use elise::{Gc, HeapType, JsEdge, Persistent};
use smallvec::SmallVec;
use webgl::WebGlVersion;

use crate::ApiCx;

use crate::declare::{Interface, MemberKind, TypeDesc};
use crate::exception::ApiError;
/// One of `roundRect`'s radii as a front end reads it
/// (`Front::round_rect_radii_arg`).
pub use canvas::path::Radius;
pub use webgl::{ArrayKind, ReadBack, Slice};

/// What a front end's arguments are as its engine holds them, out of an
/// operation and in one alike.
pub trait FrontTypes {
    /// Whether the front end binds only some members, and so may leave
    /// the methods the others reach as they are here (each panics: "a
    /// front end binding such a member has it"). A front end every member
    /// is called through says no: a member's call that reaches such a
    /// method on it doesn't compile (the method's body asserts this as it
    /// is made for the front end).
    const STUBS: bool;
    /// A string argument: converted before the operation (`ToString`),
    /// its text read in it (`OpFront::str_param`), where the engine may
    /// lend its own characters (no copy) until the call drops the argument.
    type Str;
    /// A node argument (or another interface's object) as the engine holds
    /// it (a wrapper), converted before the operation and made the DOM's in
    /// it (`OpFront::node`, `OpFront::object`).
    type Node;
    /// A dictionary argument as the engine holds it (an object), whose
    /// members are read before the operation (`dict_bool`).
    type Dict;
    /// What a result leaves for after the operation when the front end
    /// can't give it in one (it would have its engine allocate, whose GC
    /// may reach the DOM): a string its engine has no copy of
    /// (`OpFront::ret_string`, `ret_name`), a node or another object with
    /// no wrapper (`ret_node`, `ret_object`), a number its engine must
    /// allocate (`ret_u32`, `ret_i32`, `ret_f64`). The member's call carries it out of the
    /// operation (`RetType::Pending`) and hands it back
    /// (`Front::finish_string`, `finish_node`, `finish_number`). A front
    /// end that always gives its result in the operation names a type with
    /// no value (`std::convert::Infallible`).
    type PendingString;
    type PendingNode;
    type PendingNumber;
    /// An object of any type with no wrapper (`OpFront::ret_object`,
    /// `Front::finish_object`).
    type PendingObject;
    /// What the front end makes ahead of the operation for a node its
    /// member will make (`Front::prepare_new_node`: a wrapper, which its
    /// engine can't allocate in the operation), carried into it by the
    /// member's call (`RetType::Prepared`) and taken as the node is given
    /// (`OpFront::ret_new_node`). `()` for a front end that makes none.
    type PreparedNode: Default;
    /// A callback argument as the engine holds it (an object: a function,
    /// or one with `handleEvent`; a timer's string), taken before the
    /// operation (`Front::callback_arg`...) and handed by the member's
    /// function back to the front end to store or compare
    /// (`OpFront::store_callback`): the function can't make one.
    type Callback: Copy;
    /// A value of any type as the engine holds it (WebIDL's `any`: an
    /// argument, a dictionary's member), taken before the operation
    /// (`Front::any_arg`, `dict_any`) and handed by the member's function
    /// back to the front end to store (`OpFront::store_any`).
    type Any: Copy;
    /// A call's last arguments (WebIDL's variadic `any...`) as the engine
    /// holds them to be stored (`Front::rest_arg`, `OpFront::store_rest`).
    type Rest: Copy;
}

/// A result type's `Pending` and `finish` when it leaves nothing for
/// after the operation.
macro_rules! no_pending {
    () => {
        $crate::typed::no_prepared!();
        type Pending<F: $crate::typed::FrontTypes> = ();

        #[inline(always)]
        fn finish<F: $crate::typed::Front>(_: &mut F, (): ()) {}
    };
}

/// A result type's `Pending`, `give` and `finish` when its value is plain
/// data (no reference into the DOM's heap) the engine must allocate for:
/// the value itself leaves the operation, which gives nothing, and the
/// front end's `$finish` makes it the call's result after.
macro_rules! finished_after {
    ($value:ty, $finish:ident) => {
        type Ret<'gc> = $value;
        $crate::typed::no_prepared!();
        type Pending<F: $crate::typed::FrontTypes> = $value;

        #[inline(always)]
        fn give<'gc, O: $crate::typed::OpFront>(
            _: &mut O,
            _: &$crate::ApiCx<'_, 'gc>,
            value: $value,
        ) -> $value {
            value
        }

        #[inline(always)]
        fn finish<F: $crate::typed::Front>(front: &mut F, value: $value) {
            front.$finish(value);
        }
    };
}

/// The objects of a result rooted with their interfaces, in the
/// operation: what a front end makes wrappers of after it.
fn rooted_objects<'gc, I: Interface>(
    cx: &ApiCx<'_, 'gc>,
    objects: Vec<<I::Object as ObjectType>::Ref<'gc>>,
) -> Vec<(ObjectRoot, usize)> {
    objects
        .into_iter()
        .map(|object| {
            let object = <I::Object as ObjectType>::object(object);
            (cx.root_object(object), interface_of(cx, object))
        })
        .collect()
}

/// The `OpFront` methods with no default that a member's function may
/// call whatever its types are (`with_array_bytes`, `HTMLElement`'s
/// constructor's), for a front end that binds no member whose function
/// does: each says so. A front end that binds them implements them.
#[macro_export]
macro_rules! unbound_op_methods {
    () => {
        fn with_array_bytes(
            &mut self,
            _: &$crate::ApiCx<'_, '_>,
            _: &::elise::JsEdge,
            _: &mut dyn FnMut(::std::option::Option<&[u8]>),
        ) {
            unreachable!("this front end binds no member reading an image's pixels")
        }

        fn construct_html<'gc>(
            &mut self,
            _: &$crate::ApiCx<'_, 'gc>,
            _: $crate::HtmlConstructed<'gc>,
        ) -> ::std::option::Option<::dom::NodeRoot> {
            unreachable!("this front end doesn't bind `HTMLElement`'s constructor")
        }

        fn new_target_number(&mut self) -> ::std::option::Option<u32> {
            unreachable!("this front end doesn't bind `HTMLElement`'s constructor")
        }

        fn is_new_target(&mut self, _: &$crate::ApiCx<'_, '_>, _: &::elise::JsEdge) -> bool {
            unreachable!("this front end doesn't bind `HTMLElement`'s constructor")
        }
    };
}

/// A result type's `Prepared` and `prepare` when nothing is made ahead of
/// the operation for it.
macro_rules! no_prepared {
    () => {
        type Prepared<F: $crate::typed::FrontTypes> = ();

        #[inline(always)]
        fn prepare<F: $crate::typed::Front>(_: &mut F, _: Option<usize>) {}
    };
}
pub(crate) use no_prepared;

/// A result type's `Pending` and `finish` when it may leave a string, a
/// node or a number (`$pending`, `$finish`: `PendingString` and
/// `finish_string`...) for after the operation. Always inlined: where the
/// front end names a type with no value, nothing is left of it.
macro_rules! pending {
    ($pending:ident, $finish:ident) => {
        no_prepared!();
        type Pending<F: FrontTypes> = Option<F::$pending>;

        #[inline(always)]
        fn finish<F: Front>(front: &mut F, pending: Option<F::$pending>) {
            if let Some(pending) = pending {
                front.$finish(pending);
            }
        }
    };
}

/// A front end's side of one call of a member, out of the DOM's operation:
/// its arguments, the operation it opens, what it makes of the result
/// after. An argument's method returning `None` has thrown already: the
/// call returns then.
/// A dictionary's members read from it, before the operation: a front
/// end's side of `DictMember::read`. A trait of its own, so that what
/// reads a dictionary (`ReadDict`) can run on what has these alone (a
/// front end that makes what its engine asks for a read only then).
pub trait DictFront: FrontTypes {
    /// `dict`'s member `member` as a `boolean`: `Some(None)` if it is
    /// undefined (missing); `None` if reading it threw (a getter may run).
    fn dict_bool(&mut self, dict: &Self::Dict, member: MemberName) -> Option<Option<bool>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding a member with a dictionary reads them")
    }

    /// `dict`'s member `member` as a number (`ToNumber`, which may run
    /// script): `Some(None)` if it is undefined (missing); `None` if
    /// reading or converting it threw. Its WebIDL type's conversion is the
    /// member's (`DictMember`).
    fn dict_number(&mut self, dict: &Self::Dict, member: MemberName) -> Option<Option<f64>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding a member with a dictionary of numbers reads them")
    }

    /// `dict`'s member `member` as a `boolean?`: `Some(None)` if it is
    /// undefined (missing), `Some(Some(None))` if it is null; `None` if
    /// reading it threw.
    fn dict_nullable_bool(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
    ) -> Option<Option<Option<bool>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding notifications reads theirs")
    }

    /// `dict`'s member `member` as a number or a sequence of them, each
    /// `ToNumber`ed (which may run script): `Some(None)` if it is undefined
    /// (missing); `None` if reading or converting it threw.
    fn dict_numbers(&mut self, dict: &Self::Dict, member: MemberName) -> Option<Option<Vec<f64>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding notifications reads theirs")
    }

    /// `dict`'s member `member` as a nullable number (`ToNumber`, which may run
    /// script): `Some(None)` if it is undefined (missing), `Some(Some(None))`
    /// if it is null; `None` if reading or converting it threw.
    fn dict_nullable_number(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
    ) -> Option<Option<Option<f64>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding a member with a nullable number reads them")
    }

    /// `dict`'s member `member` as IndexedDB's `(DOMString or sequence<DOMString>)?`
    /// keyPath in raw UTF-16 code units: `Some(None)` when undefined/missing,
    /// `Some(Some(None))` when null, `None` when reading or converting threw.
    fn dict_idb_key_path(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
    ) -> Option<Option<Option<protocol::indexed_db::IdbKeyPath>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding IndexedDB reads keyPath dictionary members")
    }

    /// `dict`'s member `member` as a `DOMString` (`ToString`, which may run
    /// script): `Some(None)` if it is undefined (missing); `None` if
    /// reading or converting it threw.
    fn dict_string(&mut self, dict: &Self::Dict, member: MemberName) -> Option<Option<String>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding a member with a dictionary of strings reads them")
    }

    /// `dict`'s member `member` as a `DOMString?` (`ToString`, which may
    /// run script): `Some(None)` if it is undefined (missing) or null;
    /// `None` if reading or converting it threw.
    fn dict_nullable_string(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
    ) -> Option<Option<String>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding a member with a dictionary of strings reads them")
    }

    /// `dict`'s member `member` as a `sequence<DOMString>`: `Some(None)`
    /// if it is undefined (missing); `None` if reading or converting it
    /// threw (not a sequence is a `TypeError`).
    fn dict_strings(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
    ) -> Option<Option<Vec<String>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding a member with a dictionary of strings reads them")
    }

    /// `dict`'s member `member` as a `sequence<T>` (`T`'s wrappers, of
    /// interface `interface`): `Some(None)` if it is undefined (missing);
    /// another value a `TypeError`, thrown.
    fn dict_objects<T: HeapType>(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
        interface: &str,
    ) -> Option<Option<Vec<Self::Node>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member, interface);
        unreachable!("a front end binding a dictionary with an object sequence reads it")
    }

    /// `dict`'s member `member` as an object (`T`'s wrapper, of interface
    /// `interface`): `Some(None)` if it is undefined (missing); another
    /// value a `TypeError`, thrown.
    fn dict_object<T: HeapType>(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
        interface: &str,
    ) -> Option<Option<Self::Node>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member, interface);
        unreachable!("a front end binding a dictionary with an object reads it")
    }

    /// `dict`'s member `member` as `BodyInit?`: `Some(None)` if missing,
    /// else null or the body, as `body_arg`.
    fn dict_body(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
    ) -> Option<Option<BodyMember<Self::Node>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding a dictionary with a body reads it")
    }

    /// `dict`'s member `member` as `HeadersInit`: `Some(None)` if missing,
    /// else as `byte_string_pairs_arg`.
    fn dict_headers(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
    ) -> Option<Option<StringPairsArg>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding a dictionary with headers reads them")
    }

    /// `dict`'s member `member` as a nullable object (`T`'s wrapper, of
    /// interface `interface`: an init dictionary's `view`, whose default
    /// is null): `Some(None)` if null or missing; another value a
    /// `TypeError`, thrown.
    fn dict_nullable_object<T: HeapType>(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
        interface: &str,
    ) -> Option<Option<Self::Node>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member, interface);
        unreachable!("a front end binding a dictionary with an object reads it")
    }

    /// `dict`'s member `member` as a nullable event target of any type
    /// (a node, a window, what `new EventTarget()` makes: an init
    /// dictionary's `relatedTarget`), as `target_arg`: `Some(None)` if
    /// null or missing; another value a `TypeError`, thrown.
    fn dict_nullable_target(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
    ) -> Option<Option<Self::Node>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding a dictionary with an event target reads it")
    }

    /// `dict`'s member `member` as `AbortSignal?`: `Some(None)` if missing,
    /// else null or the signal's wrapper (another value a `TypeError`,
    /// thrown).
    fn dict_signal(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
    ) -> Option<Option<SignalMember<Self::Node>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding a dictionary with a signal reads it")
    }

    /// `dict`'s member `member` as `any`, whether it is null: `Some(None)`
    /// if missing.
    fn dict_is_null(&mut self, dict: &Self::Dict, member: MemberName) -> Option<Option<bool>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding a dictionary with an `any` reads it")
    }

    /// Dictionary member `member` structured-serialized (HTML's
    /// `StructuredSerializeForStorage`: User Timing's `detail`), none if it
    /// is undefined; `None` if it threw (a `DataCloneError`).
    fn dict_serialized(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
    ) -> Option<Option<dom::StoredSerializedValue>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding User Timing serializes its detail")
    }

    /// Dictionary member `member` as WebIDL's `(DOMString or
    /// DOMHighResTimeStamp)`: a number as it is, anything else `ToString`;
    /// none if it is undefined.
    fn dict_string_or_number(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
    ) -> Option<Option<StringOrNumber>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding User Timing reads its marks")
    }

    /// `dict`'s member `member` as WebIDL's `any`: `Some(None)` if it is
    /// undefined (missing); `None` if reading it threw.
    fn dict_any(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
    ) -> Option<Option<AnyArg<Self::Any>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding a member with a dictionary of `any`s reads them")
    }

    /// `dict`'s member `member` as a nested WebIDL dictionary: `Some(None)` if
    /// missing, `undefined`, or `null`; `Some(Some(sub))` if an object; `None`
    /// if reading it threw or it was a non-object primitive (`TypeError`).
    fn dict_dictionary(
        &mut self,
        dict: &Self::Dict,
        member: MemberName,
    ) -> Option<Option<Self::Dict>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (dict, member);
        unreachable!("a front end binding a member with a nested dictionary reads it")
    }

    /// The error the call throws, after the operation.
    fn throw(&mut self, error: ApiError);
}

/// A front end that runs script in a member's call (`Front::whole`): what
/// the member's function asks of it as its script host (`FrontHost`), a
/// listener called, a filter, an observer's callback, a custom element's
/// reactions. A trait of its own: a front end that hands such a call to
/// another has none of these.
pub trait ScriptFront: Front {
    /// `ScriptHost::Engine`.
    type Engine: crate::FrameEngine;

    /// `ScriptHost::with_frames`.
    fn with_frames<R>(
        &mut self,
        f: impl FnOnce(&mut crate::Frames<Self::Engine>, &mut dom::Dom) -> R,
    ) -> R;

    /// `ScriptHost::script_stack`.
    fn script_stack(&mut self) -> Option<std::rc::Rc<str>>;

    /// `ScriptHost::new_root_realms`.
    fn new_root_realms(&mut self) -> Option<<Self::Engine as crate::FrameEngine>::Root>;

    /// `ScriptHost::create_window_realm`.
    fn create_window_realm(
        &mut self,
        cross_origin_isolated: bool,
        is_secure_context: bool,
        proxy_of: Option<&crate::WindowRoot>,
        origin: crate::RealmOrigin,
    ) -> (<Self::Engine as crate::FrameEngine>::Frame, NodeRoot);

    /// `ScriptHost::realm_made`.
    fn realm_made(
        &mut self,
        realm: &<Self::Engine as crate::FrameEngine>::Frame,
        local_root: crate::FrameId,
        is_local_root: bool,
        devtools: crate::DevToolsFrameToken,
        origin_of: &NodeRoot,
    );

    /// What `define` read off its constructor that the engine keeps: the
    /// lifecycle callbacks, handed from the reading to the storing
    /// (`read_custom_element_constructor`,
    /// `store_custom_element_definition`).
    type Lifecycle;

    /// `Front::invoke_ce_reactions`: a `[CEReactions]` member's element queue, left as its operation
    /// ended (`Cx::leave_ce_reactions` gave true): its reactions invoked
    /// (`custom_elements::invoke_reactions`), the front end as their script
    /// host. Out of line: most calls enqueue none.
    #[cold]
    #[inline(never)]
    fn invoke_left_reactions(&mut self)
    where
        Self: Sized,
    {
        let Some(queue) = self.mutate(|cx, _| cx.take_left_element_queue()) else {
            return;
        };
        crate::custom_elements::invoke_reactions(&mut FrontHost(self), &queue);
    }

    /// `ScriptHost::read_custom_element_constructor`, the call's callback
    /// argument's.
    fn read_custom_element_constructor(
        &mut self,
        constructor: &Callback<Self::Callback>,
    ) -> Result<(ConstructorInfo, Self::Lifecycle), ApiError> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = constructor;
        unreachable!("a front end binding `define` reads its constructor")
    }

    /// `ScriptHost::store_custom_element_definition`.
    fn store_custom_element_definition(
        &mut self,
        registry: &Persistent<dom::CustomElementRegistry>,
        definition: &Persistent<dom::CustomElementDefinition>,
        constructor: &Callback<Self::Callback>,
        lifecycle: Self::Lifecycle,
    ) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (registry, definition, constructor, lifecycle);
        unreachable!("a front end binding `define` stores its callbacks")
    }

    /// `ScriptHost::call_lifecycle_callback`.
    fn call_lifecycle_callback(
        &mut self,
        element: &Persistent<dom::Node>,
        definition: &Persistent<dom::CustomElementDefinition>,
        callback: crate::custom_elements::LifecycleCallback,
    ) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (element, definition, callback);
        unreachable!("a front end invoking custom element reactions calls their callbacks")
    }

    /// `ScriptHost::upgrade_element`.
    fn upgrade_element(
        &mut self,
        definition: &Persistent<dom::CustomElementDefinition>,
        element: &Persistent<dom::Node>,
    ) -> bool {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (definition, element);
        unreachable!("a front end binding a member upgrading elements constructs them")
    }

    /// `ScriptHost::constructor_is_constructor`.
    fn constructor_is_constructor(&mut self, constructor: &Callback<Self::Callback>) -> bool {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = constructor;
        unreachable!("a front end binding `define` checks its constructor")
    }

    /// `ScriptHost::constructor_is_defined`.
    fn constructor_is_defined(
        &mut self,
        registry: &Persistent<dom::CustomElementRegistry>,
        constructor: &Callback<Self::Callback>,
    ) -> bool {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (registry, constructor);
        unreachable!("a front end binding `define` compares its constructor")
    }

    /// `ScriptHost::resolve_when_defined`.
    fn resolve_when_defined(
        &mut self,
        pending: &[u64],
        definition: &Persistent<dom::CustomElementDefinition>,
        constructor: &Callback<Self::Callback>,
    ) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (pending, definition, constructor);
        unreachable!("a front end binding `define` resolves `whenDefined`'s promises")
    }

    /// `ScriptHost::call_mutation_callback`, for a member that calls
    /// script.
    fn call_mutation_callback(
        &mut self,
        observer: &Persistent<dom::MutationObserver>,
        records: &[Persistent<dom::MutationRecord>],
    ) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (observer, records);
        unreachable!("a front end binding a member that calls script calls observers")
    }

    /// `ScriptHost::call_listener`, for a member that calls script.
    fn call_listener(&mut self, event: &Persistent<dom::Event>, index: usize) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (event, index);
        unreachable!("a front end binding a member that calls script calls listeners")
    }

    /// `ScriptHost::reject_promise_with_reason`, for `abort()`'s steps.
    fn reject_promise_with_reason(&mut self, promise: u64, signal: &Persistent<EventTargetImpl>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (promise, signal);
        unreachable!("a front end binding `abort()` rejects an aborted fetch's promise")
    }

    /// Runs an engine-owned abort callback registered via
    /// `dom::Cx::add_callback_abort_algorithm`, strictly before the `abort`
    /// event is dispatched at `signal`.
    fn run_abort_callback(
        &mut self,
        algorithm: &Persistent<dom::AbortAlgorithm>,
        signal: &Persistent<EventTargetImpl>,
    ) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (algorithm, signal);
    }

    /// `ScriptHost::match_validity_pattern`, for HTML `<input pattern>`
    /// constraint validation.
    fn match_validity_pattern(
        &mut self,
        control: &NodeRoot,
        pending: &dom::PendingPattern,
    ) -> dom::PatternOutcome {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (control, pending);
        dom::PatternOutcome::Matched
    }

    /// `ScriptHost::pending_input`, for `isInputPending()`.
    fn pending_input(&mut self, include_continuous: bool) -> Vec<crate::PendingInput> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = include_continuous;
        unreachable!("a front end binding `isInputPending` asks the engine's monitor")
    }

    /// `ScriptHost::related_top_documents`, for `window.open`: none of a
    /// front end with no pages.
    fn related_top_documents(&mut self, document: &NodeRoot) -> Vec<NodeRoot> {
        let _ = document;
        Vec::new()
    }

    /// `ScriptHost::related_remote_windows`, for `window.open`: none of a
    /// front end with no pages.
    fn related_remote_windows(
        &mut self,
        document: &NodeRoot,
    ) -> Vec<Persistent<dom::RemoteWindow>> {
        let _ = document;
        Vec::new()
    }

    /// `ScriptHost::open_storage_area`, for `localStorage` and
    /// `sessionStorage`.
    fn open_storage_area(
        &mut self,
        document: &NodeRoot,
        kind: dom::StorageKind,
    ) -> Option<protocol::renderer::OpenedStorageArea> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (document, kind);
        unreachable!("a front end binding Web Storage asks the engine's storage host")
    }

    /// `ScriptHost::cookie_call`, for `document.cookie` and
    /// `navigator.cookieEnabled`.
    fn cookie_call(
        &mut self,
        document: &NodeRoot,
        url: &str,
        call: crate::CookieCall,
    ) -> crate::CookieReply {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (document, url, call);
        unreachable!("a front end binding cookies asks the engine's cookie host")
    }

    /// `ScriptHost::call_node_filter`.
    fn call_node_filter(
        &mut self,
        traversal: &TraversalRoot,
        node: &dom::NodeRoot,
    ) -> Result<u16, ApiError> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (traversal, node);
        unreachable!("a front end binding a traversal calls its filter")
    }

    /// `ScriptHost::lookup_namespace_uri`.
    fn lookup_namespace_uri(
        &mut self,
        resolver: &Callback<Self::Callback>,
        prefix: &str,
    ) -> Option<String> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (resolver, prefix);
        unreachable!("a front end binding XPath calls its resolvers")
    }

    /// `ScriptHost::import_script`, for `importScripts()`.
    fn import_script(&mut self, url: &url::Url) -> Result<(), crate::ImportError> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = url;
        unreachable!("a front end binding a worker's global imports its scripts")
    }

    /// `ScriptHost::run_classic_script`, for the scripts `document.write()`
    /// wrote.
    fn run_classic_script(&mut self, document: &dom::NodeRoot, script: &crate::ClassicScript<'_>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (document, script);
        unreachable!("a front end binding `document.write` runs the scripts written")
    }

    /// `ScriptHost::start_module_graph`, for a module script
    /// `document.write()` wrote.
    fn start_module_graph(&mut self, document: &dom::NodeRoot, start: crate::ModuleStart) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (document, start);
        unreachable!("a front end binding `document.write` fetches the modules written")
    }

    /// `ScriptHost::register_import_map`, for an `<script type="importmap">`
    /// `document.write()` wrote or script dynamically inserted.
    fn register_import_map(
        &mut self,
        document: &dom::NodeRoot,
        source: &str,
        base_url: Option<&url::Url>,
    ) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (document, source, base_url);
        unreachable!("a front end binding `document.write` registers import maps")
    }

    /// `ScriptHost::send_sheet_fetches`, for the `<link>`s
    /// `document.write()` wrote.
    fn send_sheet_fetches(&mut self, document: &dom::NodeRoot) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = document;
        unreachable!("a front end binding `document.write` asks for the sheets written")
    }

    /// Performs a synchronous `XMLHttpRequest` load in the current window or
    /// worker realm.
    fn fetch_xhr_sync(
        &mut self,
        request: &dom::FetchRequest,
        timeout: Option<std::time::Duration>,
    ) -> crate::SyncXhrAnswer {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (request, timeout);
        unreachable!("a front end binding `XMLHttpRequest.send` performs sync fetches")
    }

    /// `ScriptHost::send_fetches`, for the events that
    /// `XMLHttpRequest.abort()` fires.
    fn send_fetches(&mut self) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        unreachable!("a front end binding `XMLHttpRequest.abort` cancels fetches")
    }

    /// Starts an asynchronous remote blob stream read (used by body mixin
    /// consumers executing outside a DOM operation).
    fn start_remote_blob_read(
        &mut self,
        handle: dom::RemoteBlob,
        offset: u64,
        len: u64,
        pending: crate::PendingRemoteBlobRead,
    ) -> Option<u64> {
        let _ = (handle, offset, len, pending);
        None
    }

    /// Reads the current lock/disturbed state of `target`'s `body_stream` slot
    /// (`Request` or `Response`).
    fn body_stream_state(&mut self, target: &ObjectRoot) -> BodyStreamState {
        let _ = target;
        BodyStreamState::Empty
    }

    /// Tees `src`'s readable `body_stream` (`cloneForBranch2 = false`), storing
    /// branch 1 back onto `src` and branch 2 onto `dst`.
    fn tee_body_stream(&mut self, src: &ObjectRoot, dst: &ObjectRoot) -> Result<(), ApiError> {
        let _ = (src, dst);
        Ok(())
    }
}

pub trait Front: DictFront {
    /// The front end's side in the operation, borrowing it.
    type Op<'o>: OpFront<
            Str = Self::Str,
            Node = Self::Node,
            Dict = Self::Dict,
            PendingString = Self::PendingString,
            PendingNode = Self::PendingNode,
            PendingNumber = Self::PendingNumber,
            PendingObject = Self::PendingObject,
            PreparedNode = Self::PreparedNode,
            Callback = Self::Callback,
            Any = Self::Any,
            Rest = Self::Rest,
        >
    where
        Self: 'o;

    /// A dictionary's members read (`Dictionary::read`), each of which
    /// may run script (a getter): `reads` run on the front end that reads
    /// them, itself or (a front end that makes what its engine asks for a
    /// read only then) the one it makes for all of them at once, which
    /// holds its arguments as it does.
    fn reading<V: ReadDict<Self>>(&mut self, reads: V) -> V::Out
    where
        Self: Sized;

    /// A member's call that leaves script to run between its operations
    /// (`#[calls_script]`, `#[then_script]`), on the front end that runs
    /// script: itself, or (a front end that makes what its engine asks
    /// for only then) the one it makes for the call, which takes the
    /// arguments again.
    fn whole<C: WholeCall>(&mut self, call: C) -> C::Out
    where
        Self: Sized;

    /// Runs one operation of the DOM that allocates nothing (a getter's):
    /// no safepoint, the DOM borrowed shared.
    fn read<'o, R>(
        &'o mut self,
        f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>, &mut Self::Op<'o>) -> R,
    ) -> R;

    /// The window of the realm the call runs in (`prepare_window`), in its
    /// operation, if it is one of the DOM's: what a member the table marks
    /// `#[window]` is given. Only the code `declare!` makes calls it: a
    /// member's function has its operation's `OpFront`, and can't name the
    /// front end's type to call this, so a member of an interface a worker
    /// has too can't find a window (the table allows `#[window]` on an
    /// interface exposed in `Window` alone).
    fn op_window<'o, 'gc>(
        op: &mut Self::Op<'o>,
        cx: &ApiCx<'_, 'gc>,
    ) -> Option<Gc<'gc, dom::Window>>
    where
        Self: 'o,
    {
        let _ = (op, cx);
        None
    }

    /// Runs one operation of the DOM: a safepoint first (the heap may
    /// collect), the DOM borrowed whole.
    fn mutate<'o, R>(
        &'o mut self,
        f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>, &mut Self::Op<'o>) -> R,
    ) -> R;

    /// Whether the call has at least `required` arguments; else a
    /// `TypeError` thrown (`name` the member's).
    fn has_args(&mut self, name: &str, required: usize) -> bool;

    /// Argument `index` as a `DOMString` (WebIDL's: `ToString`, which may
    /// run script).
    fn string_arg(&mut self, index: usize) -> Option<Self::Str>;

    /// How many arguments the call has: where a variadic one ends.
    fn arg_count(&mut self) -> usize {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        unreachable!("a front end binding a member with variadic strings counts them")
    }

    /// Argument `index` as a `DOMString?`: `None` for null or undefined.
    fn nullable_string_arg(&mut self, index: usize) -> Option<Option<Self::Str>>;

    /// Argument `index` as a `[LegacyNullToEmptyString] DOMString`: `None`
    /// for null only (undefined is `"undefined"`).
    fn legacy_null_string_arg(&mut self, index: usize) -> Option<Option<Self::Str>>;

    /// Argument `index` as a node, if it is one; `Some(None)` for null or
    /// undefined; anything else is a `TypeError`, thrown.
    fn node_arg(&mut self, index: usize) -> Option<Option<Self::Node>>;

    /// Argument `index` as a `(Node or DOMString)`: a node if it is one,
    /// else `ToString` (which may run script).
    fn node_or_string_arg(&mut self, index: usize) -> Option<NodeOrStr<Self::Node, Self::Str>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member with nodes or strings reads them")
    }

    /// Argument `index` as a `(HTMLElement or long)?`: `Some(None)` for
    /// null or undefined, a node if it is one, else `ToNumber` and
    /// `ToInt32` (which may run script).
    fn node_or_long_arg(&mut self, index: usize) -> Option<Option<NodeOrLong<Self::Node>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member with a node or a long reads them")
    }

    /// Argument `index` as a dictionary (WebIDL's: `None` for undefined or
    /// null, whose members are their defaults); anything else but an
    /// object is a `TypeError`, thrown (`name` the dictionary's).
    fn dict_arg(&mut self, index: usize, name: &str) -> Option<Option<Self::Dict>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, name);
        unreachable!("a front end binding a member with a dictionary reads them")
    }

    /// Argument `index` as a callback function (`name`'s, `MutationCallback`):
    /// a function, kept by the front end, which the result names; anything
    /// else a `TypeError`, thrown.
    fn function_arg(&mut self, index: usize, name: &str) -> Option<Callback<Self::Callback>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, name);
        unreachable!("a front end binding a member with a callback function reads it")
    }

    /// Argument `index` as `(sequence<sequence<ByteString>> or
    /// record<ByteString, ByteString>)` (`HeadersInit`): as
    /// `string_pairs_arg`, but anything not an object, or a string with a
    /// character past U+00FF, a `TypeError`, thrown.
    fn byte_string_pairs_arg(&mut self, index: usize) -> Option<StringPairsArg> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `new Headers()` reads its init")
    }

    /// Argument `index` as an abort reason (`abort()`'s `any`): the value,
    /// kept as `any_arg` keeps one; undefined is a new `AbortError`
    /// `DOMException` of the current realm, made now.
    fn abort_reason_arg(&mut self, index: usize) -> Option<AnyArg<Self::Any>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `abort()` reads its reason")
    }

    /// Argument `index` as a `sequence<I>` of objects (`T`'s wrappers, of
    /// interface `interface`): each one kept; another value a `TypeError`,
    /// thrown.
    fn objects_arg<T: HeapType>(
        &mut self,
        index: usize,
        interface: &str,
    ) -> Option<Vec<Self::Node>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, interface);
        unreachable!("a front end binding a member with a sequence of objects reads it")
    }

    /// Argument `index` as `BodyInit?` (`new Response(body)`'s): `Some(None)`
    /// for null or undefined; another value as a `BodyInit` converts it
    /// (a string its `ToString`).
    fn body_arg(&mut self, index: usize) -> Option<Option<BodyArg<Self::Node>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member with a body reads it")
    }

    /// Argument `index` as `(Document or XMLHttpRequestBodyInit)?`
    /// (`XMLHttpRequest.send(body)`): `Some(None)` for null or undefined, a
    /// `Document` wrapper, or any `BodyInit`.
    fn xhr_body_arg(&mut self, index: usize) -> Option<Option<XhrBodyArg<Self::Node>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `XMLHttpRequest.send` reads its body")
    }

    /// Argument `index` as `(DOMString or sequence<DOMString>) = []`
    /// (`new WebSocket(url, protocols)`): returns an empty `Vec` when absent
    /// or `undefined`.
    fn websocket_protocols_arg(&mut self, index: usize) -> Option<Vec<String>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `new WebSocket` reads its protocols")
    }

    /// Argument `index` as `(BufferSource or Blob or USVString)`
    /// (`WebSocket.prototype.send(data)`).
    fn websocket_send_arg(&mut self, index: usize) -> Option<WebSocketSendArg<Self::Node>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `WebSocket.send` reads its payload")
    }

    /// Argument `index` serialized as JSON (`Response.json()`'s data): a
    /// value JSON can't serialize is a `TypeError`, and what serializing
    /// throws is thrown.
    fn json_arg(&mut self, index: usize) -> Option<String> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `Response.json` serializes its data")
    }

    /// Argument `index` as a nullable callback function (`name`'s,
    /// `PositionErrorCallback`), a member's second callback: `Some(None)`
    /// for null or undefined; a function kept by the front end, which the
    /// result names; anything else a `TypeError`, thrown.
    fn nullable_function_arg(
        &mut self,
        index: usize,
        name: &str,
    ) -> Option<Option<Callback<Self::Callback>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, name);
        unreachable!("a front end binding a member with a nullable callback function reads it")
    }

    /// Argument `index` as a `sequence<unrestricted double>`: an iterable
    /// of values each converted to a number; another value a `TypeError`.
    fn doubles_arg(&mut self, index: usize) -> Option<Vec<f64>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member taking numbers reads them")
    }

    /// Argument `index` as a `Uint8ClampedArray`: the array as the engine
    /// holds it and its length; another value a `TypeError`.
    fn uint8_clamped_arg(&mut self, index: usize) -> Option<Uint8ClampedArg<Self::Any>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member taking a typed array reads it")
    }

    /// Argument `index` as an `ArrayBufferView`, kept by the front end (one
    /// a call): what it is and how many bytes it views; another value a
    /// `TypeError`.
    fn array_view_arg(&mut self, index: usize) -> Option<ArrayViewArg> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `getRandomValues` reads its view")
    }

    /// Argument `index` as an `ArrayBuffer` (or `SharedArrayBuffer` when
    /// `flags.allow_shared`), its bytes copied according to `flags`; throws
    /// `TypeError` otherwise.
    fn array_buffer_arg(&mut self, index: usize, flags: BufferFlags) -> Option<Vec<u8>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, flags);
        unreachable!("a front end binding a member taking an ArrayBuffer reads it")
    }

    /// Argument `index` as an `ArrayBufferView`, its bytes copied according to
    /// `flags`; throws `TypeError` otherwise.
    fn array_buffer_view_bytes_arg(&mut self, index: usize, flags: BufferFlags) -> Option<Vec<u8>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, flags);
        unreachable!("a front end binding a member taking an ArrayBufferView reads it")
    }

    /// Argument `index` as a WebIDL `BufferSource` (`AllowSharedBufferSource`
    /// when `flags.allow_shared`), validated against `flags` without copying
    /// bytes yet; throws `TypeError` otherwise. Bytes are copied later via
    /// [`OpFront::copy_buffer_source`] after all argument conversions finish so
    /// detaches or writes performed by later getters are observed.
    fn buffer_source_arg(&mut self, index: usize, flags: BufferFlags) -> Option<Self::Any> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, flags);
        unreachable!("a front end binding a member taking a BufferSource validates it")
    }
    /// Whether argument `index` is an `ArrayBuffer`, a `SharedArrayBuffer` or a view of
    /// one: what WebIDL tells an overload with a `BufferSource` by.
    fn is_buffer_source(&mut self, index: usize) -> bool {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member with a union reads it")
    }
    /// Argument `index` as a [`NumberList`]: an array of its own type, validated as
    /// `[AllowShared]` without copying it yet ([`OpFront::copy_number_list`] does), or what
    /// any other object is as a sequence.
    fn number_list_arg<T: ListNumber>(
        &mut self,
        index: usize,
    ) -> Option<NumberListTaken<Self::Any, T>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member taking a list of numbers reads it")
    }
    /// Argument `index` as an `[AllowShared] ArrayBufferView`, validated without copying it
    /// yet ([`OpFront::with_view_range`] lends it).
    fn view_arg(&mut self, index: usize) -> Option<ViewTaken<Self::Any>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member taking an ArrayBufferView reads it")
    }
    /// Argument `index` as `(CSSOMString or BufferSource)` for `new FontFace`:
    /// buffer objects are validated as fixed, unshared `BufferSource` without
    /// copying bytes yet; all other values convert via WebIDL `ToString`.
    fn font_face_source_arg(&mut self, index: usize) -> Option<FontFaceSourceTaken<Self::Any>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding FontFace validates its source argument")
    }

    /// Argument `index` as a `Uint8Array` validated with `flags`, returning its
    /// current `byteLength` and keeping the view handle for `finish_encode_into`.
    fn uint8_array_arg(&mut self, index: usize, flags: BufferFlags) -> Option<usize> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, flags);
        unreachable!("a front end binding `encodeInto` validates its Uint8Array")
    }

    /// Argument `index` as Geometry's `optional (DOMString or sequence<unrestricted double>)`
    /// for `DOMMatrix` / `DOMMatrixReadOnly` constructors. Throws `TypeError`
    /// when a string is passed in a Worker realm.
    fn dom_matrix_init_arg(&mut self, index: usize) -> Option<DomMatrixInitValue> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `DOMMatrix` parses its constructor argument")
    }

    /// Argument `index` as WebIDL `Float32Array` (unshared, non-resizable),
    /// copied to `Vec<f64>` (`DOMMatrix.fromFloat32Array`).
    fn float32_array_arg(&mut self, index: usize) -> Option<Vec<f64>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `DOMMatrix.fromFloat32Array` reads a Float32Array")
    }

    /// Argument `index` as WebIDL `Float64Array` (unshared, non-resizable),
    /// copied to `Vec<f64>` (`DOMMatrix.fromFloat64Array`).
    fn float64_array_arg(&mut self, index: usize) -> Option<Vec<f64>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `DOMMatrix.fromFloat64Array` reads a Float64Array")
    }

    /// Argument `index`, any value, serialized for `structuredClone` (HTML's
    /// `StructuredSerializeWithTransfer`), its transfer list option
    /// `transfer` of the dictionary at `index + 1`: the serialization and
    /// the ports transferred, in its order. `None` if it threw (a
    /// `DataCloneError`, or what script threw).
    fn clone_arg(&mut self, index: usize) -> Option<(dom::SerializedMessage, Vec<Self::Node>)> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `structuredClone` serializes its value")
    }

    /// Argument `index` as an optional `sequence<BlobPart>` (File API's
    /// `BlobPart`: `(BufferSource or Blob or USVString)`): `Some(None)` if
    /// it is undefined (missing); each item a blob if it is one's wrapper,
    /// a copy of the bytes a buffer or a view of one has now, else
    /// `ToString` (a `USVString`: lone surrogates replaced). Another value
    /// a `TypeError`; `None` if it threw.
    fn blob_parts_arg(&mut self, index: usize) -> Option<Option<Vec<BlobPartArg<Self::Node>>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `Blob`'s constructor reads its parts")
    }

    /// Argument `index`, not undefined, as WebIDL's `(sequence<sequence<
    /// USVString>> or record<USVString, USVString> or USVString)`: an
    /// object with an `@@iterator` method a sequence of sequences, another
    /// object a record (its own enumerable keys in order), anything else
    /// `ToString`; each string a `USVString` (lone surrogates replaced).
    /// `None` if it threw (a sequence's item that isn't an object a
    /// `TypeError`).
    fn string_pairs_arg(&mut self, index: usize) -> Option<StringPairsArg> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `URLSearchParams`' constructor reads its init")
    }

    /// Argument `index`, a message, serialized for `postMessage` (HTML's
    /// `StructuredSerializeWithTransfer`), its transfer list where
    /// `transfer` says; `from_port`: `this` is a port, which can't be in
    /// it. The serialization and the ports transferred, in the order it
    /// numbers them; `None` if it threw (a `DataCloneError`, a transfer
    /// list that isn't a sequence, or what a getter threw).
    fn message_arg(
        &mut self,
        index: usize,
        transfer: TransferArg,
        from_port: bool,
    ) -> Option<(dom::SerializedMessage, Vec<Self::Node>)> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, transfer, from_port);
        unreachable!("a front end binding `postMessage` serializes its message")
    }

    /// Argument `index` serialized for `BroadcastChannel.prototype.postMessage`
    /// (HTML §9.5 `StructuredSerialize`, no transfer list). The front end
    /// checks `this`'s closed flag and throws `InvalidStateError` *before*
    /// running `StructuredSerialize` so closed channels reject uncloneable
    /// arguments with `InvalidStateError` rather than `DataCloneError`.
    fn broadcast_message_arg(
        &mut self,
        index: usize,
    ) -> Option<std::sync::Arc<dom::BroadcastMessageData>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `BroadcastChannel.postMessage` serializes its message")
    }

    /// Argument `index` as `roundRect`'s optional `radii` (WebIDL's
    /// `(unrestricted double or DOMPointInit or sequence<(unrestricted
    /// double or DOMPointInit)>)`, default 0): undefined one radius of 0;
    /// an object with an `@@iterator` a sequence, each item an object (or
    /// null, undefined) a `DOMPointInit`'s `x` and `y` (its members read
    /// in order: `w`, `x`, `y`, `z`), anything else a number; another
    /// object, or null, one `DOMPointInit`; anything else one number
    /// (`ToNumber`). `None` if it threw.
    fn round_rect_radii_arg(&mut self, index: usize) -> Option<Vec<Radius>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `roundRect` reads its radii")
    }

    /// Argument `index`, `animate()`'s options (`(unrestricted double or
    /// KeyframeAnimationOptions)`, its members read in WebIDL's order and
    /// its enumerations checked: a `TypeError` otherwise); its defaults for
    /// `undefined`. `None` if it threw.
    fn animation_options_arg(&mut self, index: usize) -> Option<AnimationOptions> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `animate` reads its options")
    }

    /// Argument `index`, `new KeyframeEffect()`'s options (`(unrestricted
    /// double or KeyframeEffectOptions)`), read as `animation_options_arg`
    /// reads its own but `KeyframeAnimationOptions`' members.
    /// Argument `index`, a history state serialized for storage (HTML's
    /// `StructuredSerializeForStorage`): `None` if it threw (a
    /// `DataCloneError`).
    fn serialized_state_arg(&mut self, index: usize) -> Option<dom::StoredSerializedValue> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `pushState` serializes its state")
    }

    fn effect_options_arg(&mut self, index: usize) -> Option<AnimationOptions> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `KeyframeEffect`'s constructor reads its options")
    }

    /// Argument `index`, `updateTiming()`'s `OptionalEffectTiming`: the
    /// members given, read in WebIDL's order. `None` if it threw.
    fn optional_timing_arg(&mut self, index: usize) -> Option<animation::OptionalTiming> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `updateTiming` reads its timing")
    }

    /// Argument `index`, an `AnimationTimeline?` with no default given:
    /// whether the animation has one (missing, or a `DocumentTimeline`:
    /// its document's; `null`: none); anything else a `TypeError`. `None`
    /// if it threw.
    fn timeline_arg(&mut self, index: usize) -> Option<bool> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `new Animation()` reads its timeline")
    }

    /// Argument `index`, a keyframes argument (web-animations 1's `object?`
    /// read as "process a keyframes argument" reads it, in its order): an
    /// iterable's keyframes, or one property-indexed keyframe; `null` or
    /// `undefined` none. `None` if it threw.
    fn keyframes_arg(&mut self, index: usize) -> Option<Option<animation::ScriptKeyframes>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `animate` reads its keyframes")
    }

    /// Argument `index`'s value if it is a number (WebIDL's `any`, read
    /// with no conversion: `toBlob`'s `quality`); none otherwise. It never
    /// throws.
    fn number_if(&mut self, index: usize) -> Option<f64> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member taking a number or anything reads it")
    }

    /// Argument `index`, if it is an object of GC type `T` (a wrapper of
    /// one): nothing thrown when it isn't (a union's other types).
    fn object_if<T: HeapType>(&mut self, index: usize) -> Option<Self::Node> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member taking a union of objects reads it")
    }

    /// Argument `index`'s value if it is a boolean (a union's member, read
    /// with no conversion); none otherwise. It never throws.
    fn bool_if(&mut self, index: usize) -> Option<bool> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member taking a union with a boolean reads it")
    }

    /// Argument `index` as a `boolean` (WebIDL's: `ToBoolean`, which runs
    /// nothing).
    fn bool_arg(&mut self, index: usize) -> bool {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member with a boolean reads it")
    }

    /// Whether argument `index` is undefined (or missing).
    fn is_undefined(&mut self, index: usize) -> bool {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member with an optional boolean reads it")
    }

    /// Whether argument `index` is null or undefined (or missing).
    fn is_null_or_undefined(&mut self, index: usize) -> bool {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member with a nullable number reads it")
    }

    /// Whether argument `index` is an object, null or undefined: what a
    /// union of a dictionary and a `boolean` converts as the dictionary.
    fn is_dictionary_like(&mut self, index: usize) -> bool {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member with a union reads it")
    }

    /// Argument `index` as a callback interface (`name`'s, `EventListener`):
    /// `Some(None)` for null or undefined; any other object kept by the
    /// front end, which the result names (`Callback`); anything else a
    /// `TypeError`, thrown.
    fn callback_arg(
        &mut self,
        index: usize,
        name: &str,
    ) -> Option<Option<Callback<Self::Callback>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, name);
        unreachable!("a front end binding a member with a callback reads it")
    }

    /// Argument `index` as HTML's `EventHandler` (`[LegacyTreatNonObjectAsNull]
    /// callback function`): any object kept by the front end, which the
    /// result names; anything else null (`None`). It never throws.
    fn event_handler_arg(&mut self, index: usize) -> Option<Callback<Self::Callback>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding an event handler reads it")
    }

    /// Argument `index` as WebIDL's `unsigned long` (`ToUint32`: undefined
    /// is 0); `None` if the conversion threw.
    fn u32_arg(&mut self, index: usize) -> Option<u32> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member with an `unsigned long` reads it")
    }

    /// Argument `index` as WebIDL's `long` (`ToInt32`: undefined is 0);
    /// `None` if the conversion threw.
    fn i32_arg(&mut self, index: usize) -> Option<i32> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member with a `long` reads it")
    }

    /// Argument `index` as WebIDL's `unrestricted double` (`ToNumber`:
    /// undefined is NaN), or with `finite` its `double` (a NaN or an
    /// infinity a `TypeError`, thrown); `None` if the conversion threw.
    fn f64_arg(&mut self, index: usize, finite: bool) -> Option<f64> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, finite);
        unreachable!("a front end binding a member with a `double` reads it")
    }

    /// Argument `index` as HTML's `TimerHandler`: a function kept as it is,
    /// anything else converted to a string (`ToString`: a handler the timer
    /// runs as a classic script), kept by the front end, which the result
    /// names; `None` if the conversion threw.
    fn timer_handler_arg(&mut self, index: usize) -> Option<Callback<Self::Callback>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member with a timer handler reads it")
    }

    /// The call's arguments from `index` on (WebIDL's variadic `any...`),
    /// as the front end holds them to be stored (a new array); none if
    /// there are none.
    fn rest_arg(&mut self, index: usize) -> Option<Self::Rest> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member with rest arguments reads them")
    }

    /// Argument `index` as WebIDL's `any` whose default is null
    /// (`initCustomEvent`'s `detail`): the value, null for undefined (or
    /// missing). It never throws.
    fn any_arg(&mut self, index: usize) -> AnyArg<Self::Any> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a member with an `any` reads it")
    }

    /// Argument `index` as an event target of any type (a node, a window,
    /// what `new EventTarget()` makes); `Some(None)` for null or undefined;
    /// anything else a `TypeError` naming `interface`, thrown.
    fn target_arg(&mut self, index: usize, interface: &str) -> Option<Option<Self::Node>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, interface);
        unreachable!("a front end binding a member with an event target reads it")
    }

    /// Argument `index` as an object of GC type `T` (a wrapper of one);
    /// `Some(None)` for null or undefined; anything else a `TypeError`
    /// naming `interface`, thrown.
    fn object_arg<T: HeapType>(
        &mut self,
        index: usize,
        interface: &str,
    ) -> Option<Option<Self::Node>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, interface);
        unreachable!("a front end binding a member with an object reads it")
    }

    /// A constructor's call, before its arguments: whether it was called as
    /// one (JS's `new`) with at least `required` arguments; else a
    /// `TypeError` thrown (`INTERFACES[interface]` the constructor's).
    fn construct(&mut self, interface: usize, required: usize) -> bool {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (interface, required);
        unreachable!("a front end binding a constructor checks its calls")
    }

    /// A call that may ask for its realm's execution context in its
    /// operation (`OpFront::current_context`), or be given its window
    /// (`Front::op_window`), before it: what the engine finds it by, found
    /// while it may.
    fn prepare_window(&mut self) {}

    /// `prepare_window` with the incumbent realm's window (HTML's: the
    /// realm of the most recent script on the stack, not the member's
    /// own): `postMessage`'s `source` and origin.
    fn prepare_incumbent_window(&mut self) {
        self.prepare_window();
    }

    /// `prepare_window` with the entry realm's window (HTML's entry
    /// settings object's: the realm the script that started the call stack
    /// is in): the document a `Location`'s URL is resolved against.
    fn prepare_entry_window(&mut self) {
        self.prepare_window();
    }

    /// `prepare_entry_window`, and the incumbent realm's window too
    /// (`OpFront::incumbent_context`): a `Location`'s navigation, its URL
    /// the entry realm's to resolve, its asker the incumbent's (HTML's
    /// Location-object navigate; Blink's `Location::SetLocation`).
    fn prepare_entry_and_incumbent_windows(&mut self) {
        self.prepare_entry_window();
    }

    /// `prepare_window` with the window of `this`'s relevant realm (the
    /// realm its wrapper was made in), not the member's function's: a
    /// blob read's task (File API's promise in this's relevant realm), so
    /// that another frame's `Blob.prototype.text` called on this frame's
    /// blob reads in this frame.
    fn prepare_relevant_window(&mut self) {
        self.prepare_window();
    }

    /// A new node's wrapper, of `INTERFACES[interface]`, made ahead of the
    /// operation that makes the node (WebIDL's `[NewObject]`): none in it.
    fn prepare_new_node(&mut self, interface: usize) -> Self::PreparedNode {
        let _ = interface;
        Self::PreparedNode::default()
    }

    /// `prepare_new_node` of the interface `this` is of: for a member
    /// whose new node is of it (`cloneNode`). None by default.
    fn prepare_node_like_this(&mut self) -> Self::PreparedNode {
        Self::PreparedNode::default()
    }

    /// `createElement`'s: what the local name `name` says of the element
    /// in an HTML document, read without making anything: the name's
    /// number if it found it as it is (lowercase), for the operation to
    /// use, and the interface the element will be of (what its wrapper is
    /// made ahead of, `prepare_new_node`); `HTMLElement` by default.
    /// Argument `index` as an element's local name told with no text read
    /// (an engine that knows its strings by their identity): the name's
    /// number, a plain one's (`is_plain_element_name`), and the interface
    /// its element is of in an HTML document. None: the name is taken as
    /// a string (`string_arg`, `foresee_element`).
    #[inline(always)]
    fn known_element_name(&mut self, index: usize) -> Option<(dom::NameId, usize)> {
        let _ = index;
        None
    }

    /// Argument `index` as an attribute's qualified name told with no
    /// text read (an engine that knows its strings by their identity):
    /// the name's number, a plain one's (`is_plain_attribute_name`).
    /// None: the name is taken as a string (`string_arg`,
    /// `look_up_attribute_name`).
    #[inline(always)]
    fn known_attribute_name(&mut self, index: usize) -> Option<dom::NameId> {
        let _ = index;
        None
    }

    /// What `name`, an attribute's qualified name taken as a string, is:
    /// looked up here once if the front end reads its text in place, so
    /// that the operation needn't again. `Unread` by default.
    #[inline(always)]
    fn look_up_attribute_name(&mut self, name: &Self::Str) -> AttributeLookup {
        let _ = name;
        AttributeLookup::Unread
    }

    fn foresee_element(&mut self, name: &Self::Str) -> (Option<dom::NameId>, usize) {
        let _ = name;
        (None, crate::declare::HTML_ELEMENT)
    }

    /// The result made the engine's value, after the operation, with none
    /// running: what the engine allocates for it (a string, a wrapper), and
    /// an operation of its own if it needs one (to wrap a node).
    fn finish(&mut self) {}

    /// What a result left for after the operation (`OpFront::ret_string`,
    /// `ret_node`, `ret_u32`...), made the engine's value now, with none
    /// running: a front end whose `Pending` types have values has these.
    fn finish_string(&mut self, pending: Self::PendingString) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = pending;
        unreachable!("a front end that leaves a string for after the operation finishes it")
    }
    fn finish_node(&mut self, pending: Self::PendingNode) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = pending;
        unreachable!("a front end that leaves a node for after the operation finishes it")
    }
    fn finish_number(&mut self, pending: Self::PendingNumber) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = pending;
        unreachable!("a front end that leaves a number for after the operation finishes it")
    }
    fn finish_object(&mut self, pending: Self::PendingObject) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = pending;
        unreachable!("a front end that leaves an object for after the operation finishes it")
    }

    /// A `[CEReactions]` member's element queue, left as its operation
    /// ended (`Cx::leave_ce_reactions` gave true): its reactions invoked,
    /// on a front end that runs script (`ScriptFront::invoke_left_reactions`).
    fn invoke_ce_reactions(&mut self);

    /// `getHTML`'s options (`GetHtmlOptionsArg`) at `index`: undefined or
    /// null the defaults, an object its `serializableShadowRoots` and its
    /// `shadowRoots` converted to a sequence of nodes; another value, or a
    /// `shadowRoots` item that isn't a node, a `TypeError`.
    /// `serializableShadowRoots`, and the nodes (none if `shadowRoots`
    /// wasn't given).
    fn get_html_options(&mut self, index: usize) -> Option<(bool, Vec<Self::Node>)> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `getHTML` reads its options")
    }

    /// Argument `index` as an `IntersectionObserverInit` (undefined or null
    /// its defaults): `root`, a node's wrapper, given with it; `threshold`
    /// a number or a sequence
    /// of them; the rest as its members' types. Another value, a `root`
    /// that isn't a node, or a number that isn't finite: a `TypeError`.
    fn intersection_observer_init(
        &mut self,
        index: usize,
    ) -> Option<(IntersectionInit, Option<Self::Node>)> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `IntersectionObserver` reads its options")
    }

    /// Argument `index` as an `IntersectionObserverEntryInit`, every
    /// member required: `target`, a node's wrapper, given with them; the
    /// rects `DOMRectInit`s (undefined
    /// or null their zeros, `rootBounds` null for none). Another value, a
    /// member missing, a `target` that isn't a node, or a `time` or
    /// `intersectionRatio` that isn't finite: a `TypeError`.
    fn intersection_entry_init(
        &mut self,
        index: usize,
    ) -> Option<(IntersectionEntryInitValues, Self::Node)> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `IntersectionObserverEntry` reads its init")
    }

    /// Argument `index` as a `StaticRangeInit`, every member required:
    /// `startContainer` and `endContainer`, nodes' wrappers; the offsets
    /// `ToUint32`'s. The start, then the end.
    /// Another value, a member missing, or a container that isn't a node:
    /// a `TypeError`.
    fn static_range_init(&mut self, index: usize) -> Option<[(Self::Node, u32); 2]> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `StaticRange` reads its init")
    }

    /// `ScriptHost::compile_event_handler`, for a member that calls script
    /// (an event handler's getter). None by default: an engine with no
    /// script of HTML's to compile leaves it uncompiled (it is never
    /// called).
    fn compile_event_handler(&mut self, target: &TargetRoot, event_type: NameId) {
        let _ = (target, event_type);
    }

    // What a result's type carries out of the operation for the engine
    // to allocate for (`RetType::Pending`): each made the engine's value
    // and the call's result, after it. None has a default: a front end
    // binding a member of such a result makes it.

    /// A new array of the objects (each with its interface): a
    /// `sequence<I>`.
    fn finish_objects(&mut self, objects: Vec<(ObjectRoot, usize)>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = objects;
        unreachable!("a front end binding a member giving a sequence makes it")
    }
    /// As `finish_objects`, a `FrozenArray<I>`: frozen, and the same
    /// array each time while its values are the same.
    fn finish_frozen_objects(&mut self, objects: Vec<(ObjectRoot, usize)>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = objects;
        unreachable!("a front end binding a member giving a frozen array makes it")
    }
    /// A new array of the strings.
    fn finish_strings(&mut self, strings: Vec<DomString>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = strings;
        unreachable!("a front end binding a member giving strings makes them")
    }
    /// A new array of names: one of the names table by its number (the
    /// front end may keep its engine's string of it), or text. As
    /// `finish_strings` of them, unless the front end has its own.
    fn finish_names(&mut self, names: Vec<NameOrText>) {
        self.finish_strings(
            names
                .into_iter()
                .map(|name| match name {
                    NameOrText::Name(id) => names::string(id),
                    NameOrText::Text(text) => DomString::from(text),
                })
                .collect(),
        );
    }
    /// As `finish_strings`, a `FrozenArray<DOMString>`.
    fn finish_frozen_strings(&mut self, strings: Vec<DomString>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = strings;
        unreachable!("a front end binding a member giving a frozen array makes it")
    }
    /// A new array of the numbers (`sequence<double>`).
    fn finish_doubles(&mut self, numbers: Vec<f64>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = numbers;
        unreachable!("a front end binding a member giving numbers makes them")
    }
    /// As `finish_doubles`, a `FrozenArray<double>`.
    fn finish_numbers(&mut self, numbers: Vec<f64>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = numbers;
        unreachable!("a front end binding a member giving a frozen array makes it")
    }
    /// Reads a required WebIDL `sequence<DOMString>` iterable at `index`.
    fn string_sequence_arg(&mut self, index: usize) -> Option<Vec<String>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding a sequence<DOMString> argument reads it")
    }
    /// Returns the cached `FrozenArray<NavigatorUABrandVersion>` for
    /// `NavigatorUAData.brands`.
    fn finish_ua_brands(&mut self, brands: Vec<BrandVersion>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = brands;
        unreachable!("a front end binding NavigatorUAData builds its brands")
    }
    /// Returns the cached `FrozenArray<CSSContainerCondition>` for
    /// `CSSContainerRule.conditions`.
    fn finish_container_conditions(&mut self, conditions: Vec<ContainerConditionItem>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = conditions;
        unreachable!("a front end binding CSSContainerRule builds its conditions")
    }
    /// Returns a `UADataValues` / `UALowEntropyJSON` dictionary object, or an
    /// immediately resolved `Promise<UADataValues>` when `as_promise` is true.
    fn finish_ua_data_values(&mut self, values: UaDataValues, as_promise: bool) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (values, as_promise);
        unreachable!("a front end binding NavigatorUAData builds UADataValues")
    }
    /// A new object of the members, in order (a dictionary).
    fn finish_dictionary(&mut self, members: Vec<(&'static str, DictValue)>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = members;
        unreachable!("a front end binding a member giving a dictionary makes it")
    }
    /// A new array of new objects (`getKeyframes()`'s records).
    fn finish_records(&mut self, records: Vec<Vec<(String, DictValue)>>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = records;
        unreachable!("a front end binding a member giving records makes them")
    }
    /// A mark's or a measure's `detail`: its serialization deserialized
    /// at the first ask, the same value after.
    fn finish_entry_detail(&mut self, entry: Persistent<dom::PerformanceEntry>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = entry;
        unreachable!("a front end binding User Timing gives its detail")
    }
    /// A `Notification`'s `data`, as `finish_entry_detail`.
    fn finish_notification_data(&mut self, notification: Persistent<EventTargetImpl>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = notification;
        unreachable!("a front end binding notifications gives their data")
    }
    /// A `FileReader`'s `error`: cached `NotReadableError` `DOMException` when
    /// the last read failed, or `null`.
    fn finish_reader_error(&mut self, reader: Persistent<EventTargetImpl>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = reader;
        unreachable!("a front end binding `FileReader` gives its error")
    }
    /// A `FileReader`'s `ArrayBuffer` result: made of its bytes at the
    /// first ask, the same buffer after.
    fn finish_reader_buffer(&mut self, reader: Persistent<EventTargetImpl>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = reader;
        unreachable!("a front end binding `FileReader` gives its buffer")
    }
    /// An `XMLHttpRequest`'s cached JS response (`ArrayBuffer` or parsed JSON),
    /// materialized once per completed request and reused on repeated reads.
    fn finish_xhr_response(&mut self, xhr: Persistent<EventTargetImpl>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = xhr;
        unreachable!("a front end binding `XMLHttpRequest.response` materializes JS responses")
    }
    /// Reads argument `index` via WebIDL `DOMString` conversion without replacing
    /// unpaired UTF-16 surrogates (for IndexedDB keys, names, and `DOMStringList`).
    fn idb_utf16_arg(&mut self, index: usize) -> Option<Vec<u16>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding IndexedDB reads raw UTF-16 strings")
    }
    /// Reads argument `index` as WebIDL `(DOMString or sequence<DOMString>)` in
    /// raw UTF-16 code units (`IDBDatabase.transaction`).
    fn idb_store_names_arg(&mut self, index: usize) -> Option<Vec<Vec<u16>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding IndexedDB reads store name lists")
    }
    /// Converts argument `index` into a canonical encoded IndexedDB key. Returns
    /// `None` if JS threw while evaluating the value, or `Some(Err(()))` if the
    /// value is not a valid IndexedDB key (`DataError`).
    fn idb_key_arg(
        &mut self,
        index: usize,
    ) -> Option<Result<protocol::indexed_db::EncodedIdbKey, ()>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding IndexedDB converts JS values to keys")
    }
    /// Reads argument `index` as `[EnforceRange] unsigned long long` for
    /// `IDBFactory.open(name, version)` (`undefined` yields `Some(None)`).
    fn idb_enforce_range_u64_arg(&mut self, index: usize) -> Option<Option<u64>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding IndexedDB enforces unsigned long long range")
    }
    /// Completes a return value with a raw UTF-16 string.
    fn finish_idb_utf16(&mut self, units: Vec<u16>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = units;
        unreachable!("a front end binding IndexedDB returns raw UTF-16 strings")
    }
    /// Completes a nullable return value with a raw UTF-16 string or `null`.
    fn finish_idb_opt_utf16(&mut self, units: Option<Vec<u16>>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = units;
        unreachable!("a front end binding IndexedDB returns optional raw UTF-16 strings")
    }
    /// Materializes and caches `IDBKeyRange.lower` (`is_upper = false`) or
    /// `upper` (`is_upper = true`).
    fn finish_idb_key_range_bound(&mut self, range: Persistent<dom::IdbKeyRange>, is_upper: bool) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (range, is_upper);
        unreachable!("a front end binding IDBKeyRange materializes key bounds")
    }
    /// Completes `IDBRequest.result` from the settled request state.
    fn finish_idb_request_result(&mut self, request: Persistent<EventTargetImpl>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = request;
        unreachable!("a front end binding IDBRequest returns its result")
    }
    /// Materializes and caches a `DOMException` in `target`'s `error_edge`.
    fn finish_idb_dom_error(
        &mut self,
        target: Persistent<EventTargetImpl>,
        name: String,
        message: String,
    ) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (target, name, message);
        unreachable!("a front end binding IndexedDB materializes DOMException attributes")
    }
    /// Reads argument `index` as an IndexedDB key or `IDBKeyRange` query. When
    /// `optional` is `true`, `undefined` or `null` resolves to an unbounded range.
    fn idb_query_arg(
        &mut self,
        index: usize,
        optional: bool,
    ) -> Option<Result<protocol::indexed_db::IdbKeyRange, ()>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, optional);
        unreachable!("a front end binding IndexedDB reads key range query arguments")
    }
    /// Reads argument `index` as an optional `[EnforceRange] unsigned long`
    /// (`IDBObjectStore.getAll` / `getAllKeys`).
    fn idb_enforce_range_u32_arg(&mut self, index: usize) -> Option<Option<u32>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding IndexedDB enforces unsigned long count arguments")
    }
    /// Validates `IDBObjectStore.put` / `add` preconditions in W3C step order,
    /// serializes `value` (`value_index`), and extracts or checks injectability
    /// of the key against `key_index` or the store's `keyPath`.
    fn idb_put_input_arg(
        &mut self,
        value_index: usize,
        key_index: usize,
    ) -> Option<Result<crate::indexed_db::IdbPreparedPut, crate::indexed_db::IdbPutFailure>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (value_index, key_index);
        unreachable!("a front end binding IDBObjectStore serializes put/add records")
    }
    /// Reads argument `index` as a required `(DOMString or sequence<DOMString>)`
    /// key path (`IDBObjectStore.createIndex`).
    fn idb_required_key_path_arg(
        &mut self,
        index: usize,
    ) -> Option<protocol::indexed_db::IdbKeyPath> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding IDBObjectStore reads createIndex keyPath arguments")
    }
    /// Reads argument `index` as an optional IndexedDB key (`undefined` maps
    /// to `Some(None)`; any other invalid key yields `Some(Some(Err(())))`).
    fn idb_opt_key_arg(
        &mut self,
        index: usize,
    ) -> Option<Option<Result<protocol::indexed_db::EncodedIdbKey, ()>>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding IDBCursor reads optional continue key arguments")
    }
    /// Validates `IDBCursor.update(value)` preconditions in W3C step order,
    /// serializes `value` (`value_index`), enforces inline key equality with
    /// the cursor's primary key, and extracts resolved index keys.
    fn idb_cursor_update_input_arg(
        &mut self,
        value_index: usize,
    ) -> Option<Result<crate::indexed_db::IdbPreparedCursorUpdate, crate::indexed_db::IdbPutFailure>>
    {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = value_index;
        unreachable!("a front end binding IDBCursor serializes update records")
    }
    /// Materializes (and caches when a sequence) `IDBObjectStore.keyPath` or
    /// `IDBIndex.keyPath`.
    fn finish_idb_key_path(&mut self, owner: crate::indexed_db::IdbKeyPathOwner) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = owner;
        unreachable!("a front end binding IndexedDB returns keyPath values")
    }
    /// Completes `IDBRequest.source` or `IDBCursor.source` with the wrapped
    /// `IDBObjectStore`, `IDBIndex`, or `IDBCursor`.
    fn finish_idb_source_object(&mut self, source: crate::indexed_db::IdbSourceObject) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = source;
        unreachable!("a front end binding IndexedDB returns source objects")
    }
    /// Materializes (and caches) `IDBCursor.key`, `IDBCursor.primaryKey`, or
    /// `IDBCursorWithValue.value`.
    fn finish_idb_cursor_field(
        &mut self,
        cursor: Persistent<dom::IdbCursor>,
        field: crate::indexed_db::IdbCursorField,
    ) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (cursor, field);
        unreachable!("a front end binding IDBCursor materializes cursor fields")
    }
    /// `history.state`: the current state's deserialization, made at the
    /// first ask and the same value after.
    fn finish_history_state(&mut self, history: Persistent<dom::History>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = history;
        unreachable!("a front end binding `history.state` gives it")
    }
    /// The first argument, an `ArrayBufferView` as `array_view_arg` took
    /// it, these bytes written to it: the result.
    fn finish_filled_view(&mut self, bytes: Vec<u8>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = bytes;
        unreachable!("a front end binding `getRandomValues` fills its view")
    }
    /// A brand-new `Uint8Array` owning `bytes` (`TextEncoder.encode`).
    fn finish_new_uint8_array(&mut self, bytes: Vec<u8>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = bytes;
        unreachable!("a front end binding `TextEncoder.encode` returns a Uint8Array")
    }
    /// A brand-new typed array of these numbers (`WebGLRenderingContext.getParameter`).
    fn finish_new_typed_array(&mut self, array: NewTypedArray) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = array;
        unreachable!("a front end binding `WebGLRenderingContext.getParameter` returns arrays")
    }
    /// A new array of these (`WebGLRenderingContext.getParameter`).
    fn finish_booleans(&mut self, booleans: Vec<bool>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = booleans;
        unreachable!("a front end binding `WebGLRenderingContext.getParameter` returns arrays")
    }
    /// A brand-new 16-element `Float32Array` (`DOMMatrixReadOnly.toFloat32Array`).
    fn finish_new_float32_array(&mut self, values: [f32; 16]) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = values;
        unreachable!(
            "a front end binding `DOMMatrixReadOnly.toFloat32Array` returns a Float32Array"
        )
    }
    /// A brand-new 16-element `Float64Array` (`DOMMatrixReadOnly.toFloat64Array`).
    fn finish_new_float64_array(&mut self, values: [f64; 16]) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = values;
        unreachable!(
            "a front end binding `DOMMatrixReadOnly.toFloat64Array` returns a Float64Array"
        )
    }
    /// A new plain object of `members`, those that are objects as their
    /// wrappers (`toJSON()` of `Performance` and its entries).
    fn finish_json_object(&mut self, members: Vec<(&'static str, PendingJson)>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = members;
        unreachable!("a front end binding a `toJSON()` of objects makes its object")
    }
    /// As `finish_frozen_objects`, a new array each time.
    fn finish_new_frozen_objects(&mut self, objects: Vec<(ObjectRoot, usize)>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = objects;
        unreachable!("a front end binding a member giving a frozen array makes it")
    }
    /// A plain `{ p1, p2, p3, p4 }` object whose values are the `[SameObject]`
    /// `DOMPoint` wrappers (`DOMQuad.toJSON`).
    fn finish_quad_json(&mut self, points: [ObjectRoot; 4]) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = points;
        unreachable!("a front end binding `DOMQuad.toJSON` returns a plain quad object")
    }
    /// A nullable `FormDataEntryValue` (`File`, `USVString`, or `null`).
    fn finish_form_data_value(&mut self, value: Option<PendingFormDataValue>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = value;
        unreachable!("a front end binding `FormData.get` returns a FormDataEntryValue")
    }
    /// A sequence of `FormDataEntryValue`s (`FormData.getAll` and pair iteration).
    fn finish_form_data_values(&mut self, values: Vec<PendingFormDataValue>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = values;
        unreachable!("a front end binding `FormData` returns FormDataEntryValues")
    }
    /// Writes `result.bytes` into the second argument (`Uint8Array` checked by
    /// `uint8_array_arg`) and returns `{ read, written }`.
    fn finish_encode_into(&mut self, result: EncodeIntoResult) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = result;
        unreachable!("a front end binding `TextEncoder.encodeInto` writes its destination")
    }
    /// Writes these into the array that [`view_arg`](Self::view_arg) took of the argument
    /// `index`.
    fn finish_read_back(&mut self, index: usize, read: Vec<ReadBack>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, read);
        unreachable!("a front end binding a member that fills an array writes it")
    }
    /// `payload` deserialized in the receiver's realm, its ports these
    /// objects (`structuredClone()`'s); a `DataCloneError` if it can't be.
    fn finish_cloned(&mut self, payload: dom::SerializedMessage, ports: Vec<(ObjectRoot, usize)>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (payload, ports);
        unreachable!("a front end binding `structuredClone` deserializes")
    }
    /// A new promise resolved with the object (`Promise<I>`).
    fn finish_resolved(&mut self, object: ObjectRoot, interface: usize) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (object, interface);
        unreachable!("a front end binding a member giving a promise makes it")
    }
    /// A new promise fulfilling with an array of wrapped `FontFace` objects
    /// once every face's `loaded` promise fulfills, or rejecting with the first
    /// failure (`FontFaceSet.prototype.load`).
    fn finish_font_faces_load(&mut self, faces: Vec<(Persistent<dom::FontFace>, usize)>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = faces;
        unreachable!("a front end binding FontFaceSet.load combines loaded promises")
    }
    /// A new promise resolved with the string.
    fn finish_resolved_string(&mut self, string: DomString) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = string;
        unreachable!("a front end binding a member giving a promise makes it")
    }
    /// A new promise resolved with the text parsed as JSON, or rejected
    /// with what parsing threw (the body mixin's `json()`).
    fn finish_resolved_json(&mut self, text: DomString) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = text;
        unreachable!("a front end binding a member giving a promise makes it")
    }
    /// A new promise resolved with undefined.
    fn finish_resolved_undefined(&mut self) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        unreachable!("a front end binding a member giving a promise makes it")
    }
    /// A new promise resolved with boolean `value`.
    fn finish_resolved_bool(&mut self, value: bool) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = value;
        unreachable!("a front end binding a member giving a promise makes it")
    }
    /// A new promise resolved with a new `ArrayBuffer` of the bytes (its
    /// own: no copy), or (`view`) a `Uint8Array` of one.
    fn finish_resolved_bytes(&mut self, bytes: Vec<u8>, view: bool) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (bytes, view);
        unreachable!("a front end binding a member giving a promise makes it")
    }
    /// A new `ImageData`'s array made of `bytes` (no copy: they become
    /// its buffer's), before the result or the constructed object is
    /// given.
    fn finish_image_data_pixels(&mut self, image_data: Persistent<dom::ImageData>, bytes: Vec<u8>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (image_data, bytes);
        unreachable!("a front end binding a member making an `ImageData` makes its array")
    }
    /// An element being upgraded whose wrapper `HTMLElement`'s
    /// constructor gave (`OpFront::construct_html`): the wrapper given
    /// `new.target`'s prototype.
    fn finish_upgrading(&mut self, element: NodeRoot) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = element;
        unreachable!("a front end binding `HTMLElement`'s constructor finishes an upgrade")
    }
    /// A pending promise: a new one, its resolver kept by the number
    /// `id`; or (`existing`) the promise of the resolver kept by it
    /// already.
    fn finish_pending_promise(&mut self, id: u64, existing: bool) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (id, existing);
        unreachable!("a front end binding a member giving a pending promise makes it")
    }
    /// Reads a Web Crypto `AlgorithmIdentifier` (`(object or DOMString)`) at
    /// `index` and returns its normalized `name` candidate without folding case.
    fn crypto_algorithm_name_arg(&mut self, index: usize) -> Option<String> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `SubtleCrypto` reads algorithm identifiers")
    }
    /// Reads a Web Crypto algorithm for `encrypt`/`decrypt` (`allow_kw = false`)
    /// or `wrapKey`/`unwrapKey` (`allow_kw = true`). Unrecognized algorithm
    /// names are deferred as `Ok`/`Err(CryptoError)` so later WebIDL parameter
    /// type checks (`CryptoKey`, `BufferSource`, `KeyUsage`) still run first.
    fn crypto_encrypt_algorithm_arg(
        &mut self,
        index: usize,
        allow_kw: bool,
    ) -> Option<Result<webcrypto::EncryptAlgorithm, webcrypto::CryptoError>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (index, allow_kw);
        unreachable!("a front end binding `SubtleCrypto` reads encryption algorithm params")
    }
    /// Reads a Web Crypto algorithm for `sign`/`verify`.
    fn crypto_sign_algorithm_arg(
        &mut self,
        index: usize,
    ) -> Option<Result<webcrypto::SignAlgorithm, webcrypto::CryptoError>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `SubtleCrypto` reads signature algorithm params")
    }
    /// Reads a Web Crypto algorithm for `generateKey`.
    fn crypto_generate_algorithm_arg(
        &mut self,
        index: usize,
    ) -> Option<Result<webcrypto::GenerateAlgorithm, webcrypto::CryptoError>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `SubtleCrypto` reads key generation algorithm params")
    }
    /// Reads a Web Crypto base derivation algorithm for `deriveBits`/`deriveKey`.
    fn crypto_derive_algorithm_arg(
        &mut self,
        index: usize,
    ) -> Option<Result<webcrypto::DeriveAlgorithm, webcrypto::CryptoError>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `SubtleCrypto` reads derivation algorithm params")
    }
    /// Reads a Web Crypto `derivedKeyType` parameter for `deriveKey`.
    fn crypto_derived_key_algorithm_arg(
        &mut self,
        index: usize,
    ) -> Option<Result<webcrypto::DerivedKeyAlgorithm, webcrypto::CryptoError>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `SubtleCrypto` reads derivedKeyType params")
    }
    /// Reads a Web Crypto algorithm for `importKey` and `unwrapKey`.
    fn crypto_import_algorithm_arg(
        &mut self,
        index: usize,
    ) -> Option<Result<webcrypto::ImportAlgorithm, webcrypto::CryptoError>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `SubtleCrypto` reads import algorithm params")
    }
    /// Converts `importKey`'s `(BufferSource or JsonWebKey)` argument without
    /// copying `BufferSource` bytes yet so getters on the following `algorithm`
    /// argument execute before the byte snapshot is taken.
    fn crypto_key_data_arg(&mut self, index: usize) -> Option<TakenCryptoKeyData<Self::Any>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `SubtleCrypto.importKey` reads keyData")
    }
    /// Reads an optional `[EnforceRange] unsigned long?` length for `deriveBits`.
    fn crypto_optional_length_arg(&mut self, index: usize) -> Option<Option<u32>> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `SubtleCrypto.deriveBits` reads length")
    }
    /// Reads a Web Crypto `sequence<KeyUsage>` iterable at `index`.
    fn crypto_key_usages_arg(&mut self, index: usize) -> Option<webcrypto::KeyUsages> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = index;
        unreachable!("a front end binding `SubtleCrypto` reads key usage lists")
    }
    /// Returns the lazily created, cached plain JS `CryptoKey.algorithm` object.
    fn finish_crypto_key_algorithm(&mut self, key: Persistent<dom::CryptoKey>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = key;
        unreachable!("a front end binding `CryptoKey.algorithm` materializes the cached object")
    }
    /// Returns the lazily created, cached frozen JS `CryptoKey.usages` array.
    fn finish_crypto_key_usages(&mut self, key: Persistent<dom::CryptoKey>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = key;
        unreachable!("a front end binding `CryptoKey.usages` materializes the cached frozen array")
    }
    /// A new promise resolved with the definition's constructor
    /// (`whenDefined()`'s of a name that is defined).
    fn finish_resolved_constructor(
        &mut self,
        definition: Persistent<dom::CustomElementDefinition>,
    ) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = definition;
        unreachable!("a front end binding `whenDefined` gives its promise")
    }
    /// An animation's object's `ready` (`ready`) or `finished` promise:
    /// the one kept on its object (of `interface`), made at the first
    /// ask, resolved at once if new and its animation's is (`resolved`).
    fn finish_animation_promise(
        &mut self,
        object: Persistent<EventTargetImpl>,
        interface: usize,
        ready: bool,
        resolved: bool,
    ) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (object, interface, ready, resolved);
        unreachable!("a front end binding animations gives their promises")
    }
    /// A `FontFace`'s cached `[SameObject]` `loaded` promise, lazily created
    /// and settled to match the face's current `status`.
    fn finish_font_face_promise(&mut self, face: Persistent<dom::FontFace>, interface: usize) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (face, interface);
        unreachable!("a front end binding FontFace gives its loaded promise")
    }
    /// A `FontFaceSet`'s `ready` promise for its current `ready_generation`,
    /// lazily created and resolved immediately when status is `"loaded"`.
    fn finish_font_face_set_ready(&mut self, set: Persistent<EventTargetImpl>, interface: usize) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (set, interface);
        unreachable!("a front end binding FontFaceSet gives its ready promise")
    }

    /// An event handler's getter's result left for after the operation
    /// (`EventHandler`'s `Pending`): `target`'s handler of `event_type`,
    /// uncompiled, is compiled, and its value then given (null if its
    /// source didn't compile).
    #[cold]
    #[inline(never)]
    fn finish_handler(&mut self, target: &TargetRoot, event_type: NameId) {
        self.compile_event_handler(target, event_type);
        self.read(
            |cx, op| match cx.event_handler(target.get(cx.gc), event_type) {
                Some(listener) => op.ret_any(cx, cx.callback_edge(listener)),
                None => op.ret_null(),
            },
        );
    }
    /// Snapshots whether the JS `ReadableStream` object `stream` is readable,
    /// locked, or disturbed (called outside a DOM operation).
    fn inspect_readable_stream(&mut self, stream: &Self::Node) -> BodyStreamState {
        let _ = stream;
        BodyStreamState::Empty
    }

    /// Snapshots `arg(index)` when it is a branded `ReadableStream` object
    /// (`Empty` otherwise).
    fn inspect_readable_stream_arg(&mut self, index: usize) -> BodyStreamState {
        let _ = index;
        BodyStreamState::Empty
    }

    /// Snapshots the `body_stream` slot of `arg(index)` when it is a `Request`
    /// wrapper (`Empty` otherwise).
    fn inspect_request_body_stream(&mut self, index: usize) -> BodyStreamState {
        let _ = index;
        BodyStreamState::Empty
    }

    /// Replaces `request`'s `body_stream` slot with a freshly allocated
    /// disturbed and locked dummy `ReadableStream` after its body was moved.
    fn install_dummy_body_stream(&mut self, request: &Persistent<dom::Request>) {
        let _ = request;
    }

    /// Locks and marks disturbed `request`'s materialized `body_stream`, if
    /// present (used when `fetch()` consumes a static `Request` whose `.body`
    /// getter had already been read).
    fn disturb_and_lock_body_stream(&mut self, request: &Persistent<dom::Request>) {
        let _ = request;
    }

    /// Starts native `READ_REQ_COLLECT_BYTES` collection against `target`'s
    /// readable `body_stream`, settling pending `promise` via `kind`.
    fn start_body_stream_read(
        &mut self,
        target: &ObjectRoot,
        promise: u64,
        kind: crate::BlobReadKind,
    ) {
        let _ = (target, promise, kind);
    }
}

/// A front end's side in a call's operation: the arguments made the DOM's,
/// and the result. It calls no script and allocates nothing of its
/// engine's (whose GC may reach the DOM): what the result needs of the
/// engine it keeps for `Front::finish`.
pub trait OpFront: FrontTypes {
    /// A string argument's text, borrowed from it.
    fn str_param<'a>(&mut self, string: &'a Self::Str) -> &'a str;

    /// `this` as a `T`, if it is one: the front end's checks (V8's
    /// `Signature`) made it one of the member's interface's objects, which
    /// may be of more than one type (`ObjectType::this`).
    fn this_as<'gc, T: HeapType>(&mut self, cx: &ApiCx<'_, 'gc>) -> Option<Gc<'gc, T>>;

    /// A node argument.
    fn node<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, node: &Self::Node) -> NodeRef<'gc>;

    /// An object argument.
    fn object<'gc, T: HeapType>(&mut self, cx: &ApiCx<'_, 'gc>, object: &Self::Node) -> Gc<'gc, T> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (cx, object);
        unreachable!("a front end binding a member with an object reads it")
    }

    /// An event target argument (`Front::target_arg`) as the DOM's.
    fn target<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, object: &Self::Node) -> TargetRef<'gc> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (cx, object);
        unreachable!("a front end binding a member with an event target reads it")
    }

    /// `edge` made to refer to the value `value` (`Front::any_arg`,
    /// `Front::dict_any`), strongly.
    fn store_any(&mut self, cx: &ApiCx<'_, '_>, edge: &JsEdge, value: AnyArg<Self::Any>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (cx, edge, value);
        unreachable!("a front end binding a member with an `any` stores it")
    }

    /// Whether `edge` (a listener's) refers to the callback `callback`
    /// names (DOM's listener comparison, Blink's
    /// `JSEventListener::operator==`).
    fn same_callback(
        &mut self,
        cx: &ApiCx<'_, '_>,
        edge: &JsEdge,
        callback: Callback<Self::Callback>,
    ) -> bool {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (cx, edge, callback);
        unreachable!("a front end binding a member with a callback compares them")
    }

    /// `edge` (a new listener's) made to refer to the callback `callback`
    /// names, strongly (the engine's minor GCs keep it).
    fn store_callback(
        &mut self,
        cx: &ApiCx<'_, '_>,
        edge: &JsEdge,
        callback: Callback<Self::Callback>,
    ) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (cx, edge, callback);
        unreachable!("a front end binding a member with a callback stores them")
    }

    /// `f` with the bytes of the array `edge` refers to, read in place
    /// where the engine lets them be (none if it refers to none). No
    /// default: a member's function may call it whatever its types are,
    /// so every front end says what it does.
    fn with_array_bytes(
        &mut self,
        cx: &ApiCx<'_, '_>,
        edge: &JsEdge,
        f: &mut dyn FnMut(Option<&[u8]>),
    );

    /// Copies the current bytes of a buffer source already validated by
    /// [`Front::buffer_source_arg`], after all WebIDL argument conversions have
    /// completed (detached buffers or views yield an empty `Vec`).
    fn copy_buffer_source(&mut self, value: Self::Any) -> Vec<u8> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = value;
        unreachable!("a front end binding a member taking a BufferSource reads it")
    }

    /// As [`OpFront::copy_buffer_source`], those numbers of an array that
    /// [`Front::number_list_arg`] took which are `which`: none if there aren't as many.
    fn copy_number_list<T: ListNumber>(&mut self, array: Self::Any, which: Slice) -> NumberVec<T> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (array, which);
        unreachable!("a front end binding a member taking a list of numbers reads it")
    }

    /// `f` of those bytes of a view that [`Front::view_arg`] took which are `range`, where
    /// they are: `f` calls nothing of the engine's, and reads each of them once. None if
    /// there aren't as many.
    fn with_view_range<R>(
        &mut self,
        view: Self::Any,
        range: Range<usize>,
        f: impl FnOnce(&[u8]) -> R,
    ) -> Option<R> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (view, range, f);
        unreachable!("a front end binding a member taking an ArrayBufferView reads it")
    }

    /// How many bytes such a view has.
    fn view_len(&mut self, view: Self::Any) -> usize {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = view;
        unreachable!("a front end binding a member taking an ArrayBufferView reads it")
    }

    /// `edge` (a new timer's) made to refer to the rest arguments `rest`
    /// (`Front::rest_arg`), strongly.
    fn store_rest(&mut self, cx: &ApiCx<'_, '_>, edge: &JsEdge, rest: Self::Rest) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (cx, edge, rest);
        unreachable!("a front end binding a member with rest arguments stores them")
    }

    /// The handler [`Front::timer_handler_arg`] read, if it was no
    /// function: what asking the realm's policies of the string needs.
    /// None for a front end whose handlers are all functions.
    fn string_timer(&mut self) -> Option<StringTimer> {
        None
    }

    /// `edge` (a new string timer's arguments', which it runs without) made
    /// to refer to the fetch options of the script that made the timer
    /// (HTML's timer initialization steps: what an `import()` in the
    /// string is fetched with). Nothing for a front end with no script
    /// options.
    fn store_string_timer_options(&mut self, cx: &ApiCx<'_, '_>, edge: &JsEdge) {
        let _ = (cx, edge);
    }

    /// A constructor's new object: the call's own new wrapper (JS's `this`
    /// in a constructor) made its.
    fn construct_object<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, object: ObjectRef<'gc>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (cx, object);
        unreachable!("a front end binding a constructor wraps its objects")
    }

    /// `HTMLElement`'s constructor's element (HTML's `[HTMLConstructor]`):
    /// a new one, the call's new wrapper made its; or one being upgraded,
    /// the call's new wrapper made its if it has none. One being upgraded
    /// that has a wrapper is given as that, the call's result, and rooted:
    /// its wrapper is given `new.target`'s prototype after the operation
    /// (`Front::finish_upgrading`). No default, as `with_array_bytes`.
    fn construct_html<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        constructed: HtmlConstructed<'gc>,
    ) -> Option<NodeRoot>;

    /// The engine's number for the constructor call's `new.target` (V8's
    /// identity hash), if it is an object: what a registry finds its
    /// definitions by (`Cx::custom_element_definitions_numbered`).
    /// No default, as `with_array_bytes`.
    fn new_target_number(&mut self) -> Option<u32>;

    /// Whether `edge` (a definition's constructor's) refers to the call's
    /// `new.target`.
    /// No default, as `with_array_bytes`.
    fn is_new_target(&mut self, cx: &ApiCx<'_, '_>, edge: &JsEdge) -> bool;

    /// The engine's number for the callback `callback` names (as
    /// `new_target_number`'s).
    fn callback_number(&mut self, callback: Callback<Self::Callback>) -> u32 {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = callback;
        unreachable!("a front end binding a member taking a constructor numbers it")
    }

    /// A custom element `createElement` is to construct, after the
    /// operation, with `definition`'s constructor, in `document`: the
    /// front end constructs it (`ScriptHost`-like, out of the operation),
    /// checks what it gave (`custom_elements::created`), and gives it.
    #[must_use = "what the operation couldn't give is finished after it"]
    fn ret_construct<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        definition: Gc<'gc, dom::CustomElementDefinition>,
        document: NodeRef<'gc>,
    ) -> Option<Self::PendingNode> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (cx, definition, document);
        unreachable!("a front end binding `createElement` constructs custom elements")
    }

    /// The execution context of the realm the call runs in (its current
    /// realm's global's, `Front::prepare_window`; or another realm's an
    /// argument prepared, the entry realm's), if it is one of the DOM's:
    /// what a new object of an interface a worker has too belongs to (an
    /// event's time origin, a signal's timer). Never its window: a member
    /// that needs that is `#[window]` (`Front::op_window`).
    fn current_context<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
    ) -> Option<Gc<'gc, dom::ExecutionContext>> {
        let _ = cx;
        None
    }

    /// The execution context of the incumbent realm, if an argument
    /// prepared it (`Front::prepare_entry_and_incumbent_windows`): the
    /// realm of the most recent script on the stack. `current_context`'s
    /// by default.
    fn incumbent_context<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
    ) -> Option<Gc<'gc, dom::ExecutionContext>> {
        self.current_context(cx)
    }

    /// The host of the dedicated workers the call's realm makes
    /// (`new Worker()`, `postMessage()`, `terminate()`), if the engine was
    /// given one.
    fn worker_host(&mut self) -> Option<&dyn crate::WorkerHost> {
        None
    }

    /// The host the call's realm sends to the realm that made it, if it is
    /// a dedicated worker's (`postMessage()`, `close()` of its global).
    fn worker_global_host(&mut self) -> Option<&dyn crate::WorkerGlobalHost> {
        None
    }

    /// Assigns and records a per-engine monotonic `scope_id` mapping back to
    /// `context` for inbound `IdbClientEvent` delivery and microtask cleanup.
    fn register_idb_scope<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        context: Gc<'gc, dom::ExecutionContext>,
    ) -> u64 {
        let _ = (cx, context);
        0
    }

    /// Allocates the next monotonic IndexedDB request or transaction id on this
    /// renderer thread.
    fn next_idb_id(&mut self) -> u64 {
        0
    }

    /// Sends an outbound IndexedDB request on a window execution context.
    fn send_indexed_db(&mut self, request: crate::OutboundIdbRequest) {
        let _ = request;
    }

    /// Asks the browser what a site stores and may
    /// ([`crate::StorageEstimateSink`]): the site of the document of `loader`,
    /// or on a worker's thread the worker's. The request's number, which the
    /// answer has; `None` if there was no one to ask.
    fn ask_storage_estimate(&mut self, loader: Option<u64>) -> Option<u64> {
        let _ = loader;
        None
    }

    /// Starts an asynchronous remote blob stream read registered against the
    /// thread's [`crate::StreamSink`], returning its read ID if a sink is attached.
    fn start_remote_blob_read(
        &mut self,
        handle: dom::RemoteBlob,
        offset: u64,
        len: u64,
        pending: crate::PendingRemoteBlobRead,
    ) -> Option<u64> {
        let _ = (handle, offset, len, pending);
        None
    }

    /// Forwards an immediate Web Storage mutation to the host [`crate::StorageHost`].
    fn storage_changed(&mut self, change: dom::StorageChange) {
        let _ = change;
    }

    /// Forwards an immediate `document.cookie` write to the host [`crate::CookieHost`].
    fn set_cookie(&mut self, loader: u64, url: &str, line: &str) {
        let _ = (loader, url, line);
    }

    /// Stores a caller-supplied JS `ReadableStream` object in `edge`.
    fn set_body_stream(&mut self, edge: &JsEdge, stream: &Self::Node) {
        let _ = (edge, stream);
    }

    /// Copies the JS `ReadableStream` stored in `from` into `to` (leaving `to`
    /// untouched and returning `false` when `from` is empty).
    fn copy_body_stream(&mut self, from: &JsEdge, to: &JsEdge) -> bool {
        let _ = (from, to);
        false
    }

    /// The call's result: kept, and made the engine's value after the
    /// operation (`Front::finish`), unless it needs nothing of the engine.
    fn ret_undefined(&mut self);
    fn ret_null(&mut self);
    fn ret_bool(&mut self, value: bool);
    /// A number: given, or what is left for after the operation
    /// (`FrontTypes::PendingNumber`).
    #[must_use = "what the operation couldn't give is finished after it"]
    fn ret_u32(&mut self, value: u32) -> Option<Self::PendingNumber>;
    #[must_use = "what the operation couldn't give is finished after it"]
    fn ret_f64(&mut self, value: f64) -> Option<Self::PendingNumber>;
    #[must_use = "what the operation couldn't give is finished after it"]
    fn ret_i32(&mut self, value: i32) -> Option<Self::PendingNumber> {
        self.ret_f64(value.into())
    }
    /// The value `edge` refers to (the engine's), undefined if none:
    /// WebIDL's `any`.
    fn ret_any<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, edge: &'gc JsEdge) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (cx, edge);
        unreachable!("a front end binding a member giving any value gives it")
    }
    /// As `ret_any`, null if none (`AnyOrNull`).
    fn ret_any_or_null<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, edge: &'gc JsEdge) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (cx, edge);
        unreachable!("a front end binding a member giving any value gives it")
    }
    /// A string: given, or what is left for after the operation
    /// (`FrontTypes::PendingString`).
    #[must_use = "what the operation couldn't give is finished after it"]
    fn ret_string(&mut self, value: &DomString) -> Option<Self::PendingString>;
    /// Text computed for the call (`DomStr::Fresh`): as a string of the
    /// DOM's made of it, unless the front end takes the text itself (no
    /// string of the DOM's made, none looked up in a cache).
    #[must_use = "what the operation couldn't give is finished after it"]
    fn ret_fresh_string(
        &mut self,
        value: std::borrow::Cow<'static, str>,
    ) -> Option<Self::PendingString> {
        self.ret_string(&DomString::from(value.into_owned()))
    }
    /// One of the thread's names (`DomStr::Name`), which live as long as
    /// the thread: as any string, unless the front keeps its own by number.
    #[must_use = "what the operation couldn't give is finished after it"]
    fn ret_name(&mut self, id: NameId) -> Option<Self::PendingString> {
        self.ret_string(&names::string(id))
    }
    /// A node: its wrapper, if it has one; else what is left for after
    /// the operation, to make one (`FrontTypes::PendingNode`).
    #[must_use = "what the operation couldn't give is finished after it"]
    fn ret_node<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        node: NodeRef<'gc>,
    ) -> Option<Self::PendingNode>;
    /// An object of any type: its wrapper, if it has one; else kept (a
    /// root) for a new one.
    #[must_use = "what the operation couldn't give is finished after it"]
    fn ret_object<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        object: ObjectRef<'gc>,
    ) -> Option<Self::PendingObject> {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (cx, object);
        unreachable!("a front end binding a member giving an object returns it")
    }

    /// What `edge` holds, or undefined if nothing (`AnyOrUndefined`).
    fn ret_any_or_undefined<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, edge: Option<&'gc JsEdge>) {
        const { assert!(Self::STUBS, "a front end with no stubs reaches one") };
        let _ = (cx, edge);
        unreachable!("a front end binding a member giving any value gives it")
    }

    /// A node its member made (`NewObject`), and what was made ahead for
    /// it (`Front::prepare_new_node`): as any node by default.
    #[must_use = "what the operation couldn't give is finished after it"]
    fn ret_new_node<'gc>(
        &mut self,
        cx: &ApiCx<'_, 'gc>,
        node: NodeRef<'gc>,
        prepared: Self::PreparedNode,
    ) -> Option<Self::PendingNode> {
        let _ = prepared;
        self.ret_node(cx, node)
    }
}

/// A callback argument the front end keeps, by its index (`callback_arg`):
/// what a member's function hands back to the front end to compare or
/// store it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Callback<H>(pub H);

/// A timer's handler that is a string, as the front end read it before the
/// operation: what the realm's policies are asked of it with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StringTimer {
    /// The string, for a violation's sample: read only where a policy
    /// may refuse it (empty elsewhere).
    pub source: String,
    /// The script that made the timer, where a policy may refuse it.
    pub place: Option<dom::ScriptPlace>,
}

/// An item of `Blob`'s constructor's parts as the front end took it
/// (`Front::blob_parts_arg`): a string, bytes copied, or a blob's wrapper.
#[derive(Debug, Clone)]
pub enum BlobPartArg<N> {
    String(String),
    Bytes(Vec<u8>),
    Blob(N),
}

/// A dictionary member's name as a front end reads it: its number in the
/// names table (Blink's `AtomicString`), fixed as the table is compiled
/// (`dom::names::fixed`), by which a front end finds its engine's string
/// of the name, made once (Blink's bindings keep a dictionary's keys'
/// V8 strings an isolate, `V8PerIsolateData::FindOrCreateEternalNameCache`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberName(dom::names::NameId);

impl MemberName {
    /// `name`, one of the fixed names: a dictionary's member that isn't
    /// (not in `dom`'s `dictionary_members.txt`) doesn't compile.
    pub const fn of(name: &'static str) -> Self {
        match dom::names::fixed(name) {
            Some(id) => Self(id),
            None => panic!("a dictionary member's name that isn't in dom's dictionary_members.txt"),
        }
    }

    /// The name's number.
    pub const fn id(self) -> dom::names::NameId {
        self.0
    }

    /// WebIDL's name (the table's text of the number: an error's message,
    /// an engine's string made the first time).
    pub fn name(self) -> &'static str {
        match dom::names::get(self.0) {
            dom::names::Name::Fixed(name) => name,
            dom::names::Name::Dynamic(_) => unreachable!("a member's name is a fixed one"),
        }
    }
}

impl std::fmt::Display for MemberName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// A `Uint8ClampedArray` argument (`uint8_clamped_arg`): the array as the
/// front end holds it (`FrontTypes::Any`), which the member's function
/// hands back to it to store (`OpFront::store_any`), and its length in
/// bytes, as it was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Uint8ClampedArg<A> {
    pub array: A,
    pub len: usize,
}

/// A dictionary member's value as a result has it (`ret_dictionary`).
#[derive(Debug, Clone, PartialEq)]
pub enum DictValue {
    Bool(bool),
    String(String),
    Number(f64),
    Null,
    Object(Vec<(&'static str, DictValue)>),
}

/// An `any` argument (or dictionary member) as the front end took it
/// (`any_arg`, `dict_any`: `FrontTypes::Any`): what a member's function
/// hands back to the front end to store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnyArg<A>(pub A);

/// A dictionary's `signal` (`AddEventListenerOptions`') as the front end
/// took it: an object's wrapper (`FrontTypes::Node`), which the member's
/// function has the front end make the DOM's (`OpFront::object`) and
/// checks to be an `AbortSignal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalObject<N>(pub N);

/// A dictionary's `formData` (`FormDataEventInit`') as the front end took it:
/// a `FormData`'s wrapper (`FrontTypes::Node`), made the DOM's by
/// `OpFront::object`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormDataObject<N>(pub N);

/// A dictionary's `clipboardData` (`ClipboardEventInit`: `DataTransfer?`, null
/// by default) as the front end took it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataTransferObject<N>(pub N);

impl<F: DictFront> DictHandle<F> for Option<DataTransferObject<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(Some(
            front
                .dict_nullable_object::<dom::DataTransfer>(dict, member, "DataTransfer")?
                .map(DataTransferObject),
        ))
    }
}

/// A dictionary's `submitter` (`SubmitEventInit`': `HTMLElement?`, null by
/// default) as the front end took it: a `Node`'s wrapper (`FrontTypes::Node`),
/// checked to be an `HTMLElement` inside the constructor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubmitterObject<N>(pub N);

impl<F: DictFront> DictHandle<F> for Option<SubmitterObject<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(Some(
            front
                .dict_nullable_object::<dom::Node>(dict, member, "HTMLElement")?
                .map(SubmitterObject),
        ))
    }
}

/// A dictionary's `track` (`TrackEventInit`': a track, null by default): any event target's
/// wrapper, checked to be a `TextTrack` inside the constructor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackObject<N>(pub N);

impl<F: DictFront> DictHandle<F> for Option<TrackObject<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(Some(
            front
                .dict_nullable_object::<dom::EventTargetImpl>(dict, member, "TextTrack")?
                .map(TrackObject),
        ))
    }
}

/// A dictionary's `source` (`ToggleEventInit`: `Element?`, null by default),
/// validated as a `dom::Node` wrapper here and narrowed to `NodeKind::Element`
/// inside `construct_toggle_event`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToggleSourceObject<N>(pub N);

impl<F: DictFront> DictHandle<F> for Option<ToggleSourceObject<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(Some(
            front
                .dict_nullable_object::<dom::Node>(dict, member, "Element")?
                .map(ToggleSourceObject),
        ))
    }
}

/// A dictionary's `source` (`ShowPopoverOptions` / `TogglePopoverOptions`:
/// non-nullable `HTMLElement`, omitted by default), validated as a `dom::Node`
/// wrapper here and narrowed to an HTML element in `ArgType::param`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopoverSourceObject<N>(pub N);

impl<F: DictFront> DictHandle<F> for Option<PopoverSourceObject<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(
            front
                .dict_object::<dom::Node>(dict, member, "HTMLElement")?
                .map(|object| Some(PopoverSourceObject(object))),
        )
    }
}

/// `ShowPopoverOptions` argument (`showPopover(options?)`), rooting its
/// optional `source: HTMLElement` across `#[calls_script]`.
pub struct ShowPopoverOptionsArg;

impl ArgType for ShowPopoverOptionsArg {
    const DESC: TypeDesc = TypeDesc::Dictionary("ShowPopoverOptions");
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = crate::interfaces::ShowPopoverOptions<T::Node>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<NodeRef<'gc>>;

    fn take<F: Front>(
        front: &mut F,
        index: usize,
    ) -> Option<crate::interfaces::ShowPopoverOptions<F::Node>> {
        <crate::interfaces::ShowPopoverOptions as Dictionary>::read(front, index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a crate::interfaces::ShowPopoverOptions<O::Node>,
        _: usize,
    ) -> Result<Option<NodeRef<'gc>>, ApiError> {
        let Some(PopoverSourceObject(handle)) = &taken.source else {
            return Ok(None);
        };
        let node = op.object::<dom::Node>(cx, handle);
        if !crate::popover::is_html_element(cx, node) {
            return Err(ApiError::type_error(
                "member source is not of type HTMLElement.",
            ));
        }
        Ok(Some(node))
    }
}

/// Resolved `togglePopover` options inside the operation (before rooting).
pub struct TogglePopoverInput<'gc> {
    pub(crate) force: Option<bool>,
    pub(crate) source: Option<NodeRef<'gc>>,
}

/// Rooted `togglePopover` options passed into `#[calls_script]`.
pub struct TogglePopoverInputRoot {
    pub(crate) force: Option<bool>,
    pub(crate) source: Option<NodeRoot>,
}

impl<'gc> Root<'gc> for TogglePopoverInput<'gc> {
    type Rooted = TogglePopoverInputRoot;

    fn root(self, cx: &ApiCx<'_, 'gc>) -> TogglePopoverInputRoot {
        TogglePopoverInputRoot {
            force: self.force,
            source: self.source.map(|n| cx.root(n)),
        }
    }
}

/// `(TogglePopoverOptions or boolean)` argument (`togglePopover(options?)`).
pub struct TogglePopoverOptionsArg;

impl ArgType for TogglePopoverOptionsArg {
    const DESC: TypeDesc = TypeDesc::DictOrBool("TogglePopoverOptions");
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = DictOrBool<crate::interfaces::TogglePopoverOptions<T::Node>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = TogglePopoverInput<'gc>;

    fn take<F: Front>(
        front: &mut F,
        index: usize,
    ) -> Option<DictOrBool<crate::interfaces::TogglePopoverOptions<F::Node>>> {
        if front.is_dictionary_like(index) {
            <crate::interfaces::TogglePopoverOptions as Dictionary>::read(front, index)
                .map(DictOrBool::Dict)
        } else {
            Some(DictOrBool::Bool(front.bool_arg(index)))
        }
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a DictOrBool<crate::interfaces::TogglePopoverOptions<O::Node>>,
        _: usize,
    ) -> Result<TogglePopoverInput<'gc>, ApiError> {
        match taken {
            DictOrBool::Bool(force) => Ok(TogglePopoverInput {
                force: Some(*force),
                source: None,
            }),
            DictOrBool::Dict(dict) => {
                let source = match &dict.source {
                    Some(PopoverSourceObject(handle)) => {
                        let node = op.object::<dom::Node>(cx, handle);
                        if !crate::popover::is_html_element(cx, node) {
                            return Err(ApiError::type_error(
                                "member source is not of type HTMLElement.",
                            ));
                        }
                        Some(node)
                    }
                    None => None,
                };
                Ok(TogglePopoverInput {
                    force: dict.force,
                    source,
                })
            }
        }
    }
}

/// An init dictionary's `sequence<PointerEvent>` (`coalescedEvents` and
/// `predictedEvents`), validated to hold `dom::Event` wrappers here and
/// narrowed to `PointerEvent` via `Cx::pointer_event_data` inside the op.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerEventListArg<N>(pub Vec<N>);

impl<F: DictFront> DictHandle<F> for Option<PointerEventListArg<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(Some(
            front
                .dict_objects::<dom::Event>(dict, member, "PointerEvent")?
                .map(PointerEventListArg),
        ))
    }
}

/// An init dictionary's `sequence<FontFace>` (`FontFaceSetLoadEventInit.fontfaces`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontFaceListArg<N>(pub Vec<N>);

impl<F: DictFront> DictHandle<F> for Option<FontFaceListArg<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(Some(
            front
                .dict_objects::<dom::FontFace>(dict, member, "FontFace")?
                .map(FontFaceListArg),
        ))
    }
}

/// An init dictionary's `sequence<ShadowRoot>` (`GetComposedRangesOptions.shadowRoots`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowRootListArg<N>(pub Vec<N>);

impl<F: DictFront> DictHandle<F> for Option<ShadowRootListArg<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(Some(
            front
                .dict_objects::<dom::Node>(dict, member, "ShadowRoot")?
                .map(ShadowRootListArg),
        ))
    }
}

/// An init dictionary's `sequence<StaticRange>` (`InputEventInit.targetRanges`),
/// validated to hold `dom::Range` wrappers here and narrowed to `StaticRange`
/// via `Cx::is_static_range` inside the constructor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticRangeListArg<N>(pub Vec<N>);

impl<F: DictFront> DictHandle<F> for Option<StaticRangeListArg<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(Some(
            front
                .dict_objects::<dom::Range>(dict, member, "StaticRange")?
                .map(StaticRangeListArg),
        ))
    }
}

/// Taken `(CSSOMString or BufferSource)` argument prior to copying bytes.
pub enum FontFaceSourceTaken<A> {
    Text(String),
    Buffer(A),
}

/// Materialized `(CSSOMString or BufferSource)` passed to `construct_font_face`.
pub enum FontFaceSourceValue {
    Text(String),
    Buffer(Vec<u8>),
}

/// WebIDL `(CSSOMString or BufferSource)` argument for `new FontFace`.
pub struct FontFaceSourceArg;

impl ArgType for FontFaceSourceArg {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = FontFaceSourceTaken<T::Any>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = FontFaceSourceValue;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<FontFaceSourceTaken<F::Any>> {
        front.font_face_source_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a FontFaceSourceTaken<O::Any>,
        _: usize,
    ) -> Result<FontFaceSourceValue, ApiError> {
        Ok(match taken {
            FontFaceSourceTaken::Text(text) => FontFaceSourceValue::Text(text.clone()),
            FontFaceSourceTaken::Buffer(raw) => {
                FontFaceSourceValue::Buffer(op.copy_buffer_source(*raw))
            }
        })
    }
}

/// An init dictionary's `view` (`Window?`, null by default) as the front
/// end took it: a window's wrapper (`FrontTypes::Node`), which the
/// member's function has the front end make the DOM's
/// (`OpFront::object`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewObject<N>(pub N);

/// An init dictionary's `storageArea` (`Storage?`, null by default) as the
/// front end took it: a `Storage`'s wrapper, made the DOM's by
/// `OpFront::object`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageAreaObject<N>(pub N);

impl<F: DictFront> DictHandle<F> for Option<StorageAreaObject<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(Some(
            front
                .dict_nullable_object::<dom::Storage>(dict, member, "Storage")?
                .map(StorageAreaObject),
        ))
    }
}

/// An init dictionary's `relatedTarget` (`EventTarget?`, null by default)
/// as the front end took it: a node's, a window's or a plain event
/// target's wrapper, made the DOM's by `OpFront::target`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelatedTarget<N>(pub N);

impl<F: DictFront> DictHandle<F> for Option<ViewObject<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(Some(
            front
                .dict_nullable_object::<dom::Window>(dict, member, "Window")?
                .map(ViewObject),
        ))
    }
}

impl<F: DictFront> DictHandle<F> for Option<RelatedTarget<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(Some(
            front.dict_nullable_target(dict, member)?.map(RelatedTarget),
        ))
    }
}

/// Lock and disturbed state observed on a JS `ReadableStream` argument or a
/// `Request`/`Response` `body_stream` edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BodyStreamState {
    #[default]
    Empty,
    Readable,
    Unusable {
        locked: bool,
        disturbed: bool,
    },
}

/// `BodyInit` (`(ReadableStream or XMLHttpRequestBodyInit)`) as the front end
/// took it: a string, a buffer's bytes (a copy, as the buffer was), a
/// `ReadableStream` object, or a blob's, a `FormData`'s, or a
/// `URLSearchParams`' wrapper (`FrontTypes::Node`, made the DOM's by
/// `OpFront::object`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyArg<N> {
    String(String),
    Bytes(Vec<u8>),
    Blob(N),
    FormData(N),
    SearchParams(N),
    Stream(N),
}

/// `(Document or XMLHttpRequestBodyInit)` for `XMLHttpRequest.send(body)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XhrBodyArg<N> {
    Document(N),
    Body(BodyArg<N>),
}

/// `(BufferSource or Blob or USVString)` for `WebSocket.prototype.send(data)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebSocketSendArg<N> {
    Text(String),
    Binary(Vec<u8>),
    Blob(N),
}

/// Inbound payload materialized by [`ScriptHost::websocket_message_value`]
/// immediately before dispatching a WebSocket `MessageEvent`.
pub enum WebSocketMessageData {
    Text(String),
    Blob(Persistent<dom::Blob>),
    ArrayBuffer(Vec<u8>),
}

/// `RequestInit`'s `body` (`BodyInit?`) given: null, or a body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyMember<N> {
    Null,
    Body(BodyArg<N>),
}

/// `RequestInit`'s `signal` (`AbortSignal?`) given: null, or a signal's
/// wrapper (`FrontTypes::Node`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalMember<N> {
    Null,
    Signal(N),
}

/// A dictionary member given (`RequestInit`'s `window`): whether it is
/// null.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsNull(pub bool);

/// `HeadersInit` as a dictionary's member (`RequestInit`'s, `ResponseInit`'s
/// `headers`): as `HeaderPairs` takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadersMember(pub StringPairsArg);

/// What calls script for the DOM (an engine, out of any operation), and
/// runs the DOM's operations between its calls: a dispatch's listeners
/// (Blink's `JSEventListener::Invoke`), a timer's callback.
pub trait ScriptHost {
    /// What the engine keeps of its own in its frames' records.
    type Engine: crate::FrameEngine;

    /// The engine's records of its frames, and the DOM they are of: what
    /// the frames' operations change together. Out of any operation of
    /// the DOM's (`read`, `mutate`).
    fn with_frames<R>(
        &mut self,
        f: impl FnOnce(&mut crate::Frames<Self::Engine>, &mut dom::Dom) -> R,
    ) -> R;

    /// The stack of the script running now, as DevTools shows a request's
    /// initiator; none with no script running, or of an engine that keeps
    /// none.
    fn script_stack(&mut self) -> Option<std::rc::Rc<str>>;

    /// What the engine keeps of its own with a new local root (its
    /// inspector's group for its realms); none of an engine whose pages
    /// open no others.
    fn new_root_realms(&mut self) -> Option<<Self::Engine as crate::FrameEngine>::Root>;

    /// A new realm whose global is a window of a new, empty HTML document
    /// at `about:blank`, with the cross-origin isolated capability or not:
    /// the engine's own of the frame's record to be, and the document. Its
    /// global proxy is that of `proxy_of`, the window its browsing context
    /// had before: a remote window whose frame it takes the place of (held
    /// from before its frame went), or the window of the document its
    /// frame showed before this one (`FrameHost::realm_left` told), so
    /// that the window script holds stays the same object as its document
    /// comes back to this process, or changes. The realm is of `origin`
    /// to the engine's own checks between realms, from the first: no realm
    /// is without one. Every engine makes one: an iframe has a browsing
    /// context whatever its document's scripts are.
    fn create_window_realm(
        &mut self,
        cross_origin_isolated: bool,
        is_secure_context: bool,
        proxy_of: Option<&crate::WindowRoot>,
        origin: crate::RealmOrigin,
    ) -> (<Self::Engine as crate::FrameEngine>::Frame, dom::NodeRoot);

    /// `realm` is made for the frame DevTools knows by `devtools`, under
    /// `local_root` (itself, if `is_local_root`), its origin that of
    /// `origin_of`'s document: the inspector told, and a local root's
    /// given what its engine gives one.
    fn realm_made(
        &mut self,
        realm: &<Self::Engine as crate::FrameEngine>::Frame,
        local_root: crate::FrameId,
        is_local_root: bool,
        devtools: crate::DevToolsFrameToken,
        origin_of: &dom::NodeRoot,
    );

    /// A value of the engine's the host stores in the DOM's JS edges (an
    /// exception thrown, a promise rejected), as it holds it.
    type Value;
    /// A callback argument of the call, as its front end took it
    /// (`define`'s constructor, which its steps are given).
    type Callback;
    /// What `define` read off its constructor that the engine keeps
    /// (`ScriptFront::Lifecycle`).
    type Lifecycle;

    /// Runs one operation of the DOM that allocates nothing: no safepoint,
    /// the DOM borrowed shared.
    fn read<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R;

    /// Runs one operation of the DOM: a safepoint first, the DOM borrowed
    /// whole.
    fn mutate<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R;

    /// `mutate`, with what stores the host's values in the DOM's JS edges
    /// in it (strongly), which the engine allows in an operation.
    fn mutate_storing<R>(
        &mut self,
        f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>, &mut dyn FnMut(&JsEdge, Self::Value)) -> R,
    ) -> R {
        let _ = f;
        unreachable!("a host reporting what script threw stores it")
    }

    /// Calls the listener at `index` of `event`'s snapshot, `this` the
    /// event's current target and the event its argument (DOM's "call a
    /// user object's operation": a function, or an object's `handleEvent`),
    /// reporting what it throws (HTML's "report the exception"), which
    /// doesn't stop the dispatch.
    fn call_listener(&mut self, event: &Persistent<dom::Event>, index: usize);

    /// Calls `traversal`'s filter with `node` (DOM's "filter", its call:
    /// a function, or an object's `acceptNode`, `this` the filter),
    /// giving its result as an `unsigned short`; what it throws, or a
    /// `TypeError` if its realm can't run script, is the error, thrown on
    /// by the member (Blink's `NodeIteratorBase::AcceptNode` rethrows).
    fn call_node_filter(
        &mut self,
        traversal: &TraversalRoot,
        node: &dom::NodeRoot,
    ) -> Result<u16, ApiError> {
        let _ = (traversal, node);
        unreachable!("a host running traversals calls their filters")
    }

    /// Calls an `XPathNSResolver` with `prefix`: a function, or an object's
    /// `lookupNamespaceURI`, `this` the resolver. The namespace it gives;
    /// none for null and undefined, and where it throws, which is reported
    /// (HTML's "report the exception"), as Blink's `XPathNSResolver` does.
    fn lookup_namespace_uri(
        &mut self,
        resolver: &Callback<Self::Callback>,
        prefix: &str,
    ) -> Option<String> {
        let _ = (resolver, prefix);
        unreachable!("a host running XPath calls its resolvers")
    }

    /// HTML's "getting the current value of the event handler" of
    /// `target`'s handler of `event_type`, if its listener holds an
    /// uncompiled one: compiled (its function in the listener's callback,
    /// `Cx::set_compiled_handler`); a source that doesn't compile is
    /// reported at the window and the handler's value is null (its
    /// listener stays, with no callback). None by default (a host with no
    /// script of HTML's).
    fn compile_event_handler(&mut self, target: &TargetRoot, event_type: NameId) {
        let _ = (target, event_type);
    }

    /// `importScripts()`'s script at `url` (HTML's "fetch a classic
    /// worker-imported script", the worker waiting for it), run in the
    /// current realm, a worker's (HTML's "run a classic script" with
    /// "rethrow errors"): what it throws is the member's to throw on, but
    /// a script of muted errors fails as one that couldn't be had. Fails
    /// by default (a host that fetches none).
    fn import_script(&mut self, url: &url::Url) -> Result<(), crate::ImportError> {
        let _ = url;
        Err(crate::ImportError::Failed)
    }

    /// Performs a synchronous `XMLHttpRequest` fetch in the current realm.
    fn fetch_xhr_sync(
        &mut self,
        request: &dom::FetchRequest,
        timeout: Option<std::time::Duration>,
    ) -> crate::SyncXhrAnswer {
        let _ = (request, timeout);
        crate::SyncXhrOutcome::NetworkError.into()
    }

    /// Starts and cancels the loads that the DOM has queued now, not once the
    /// call returns: the listeners it is about to call find a cancelled one
    /// over, its entry in `performance`. Nothing by default (a host that
    /// fetches none).
    fn send_fetches(&mut self) {}

    /// Throws `error` as the pending exception of the enclosing binding call
    /// (used by `#[then_script]` steps such as synchronous
    /// `XMLHttpRequest.send()`).
    fn throw_error(&mut self, error: ApiError) {
        let _ = error;
    }

    /// Runs `script`, a classic script, in the realm of the browsing
    /// context `document` is shown in (HTML's "run a classic script"),
    /// reporting what it throws there; nothing if none shows it. None by
    /// default (a host with no script of HTML's).
    fn run_classic_script(&mut self, document: &dom::NodeRoot, script: &crate::ClassicScript<'_>) {
        let _ = (document, script);
    }

    /// HTML's "fetch a module script graph" (or "fetch an inline module
    /// script graph") for a module script of `document`, in the realm of
    /// the browsing context showing it: once fetched, its pending script
    /// is told (`Cx::module_graph_fetched`). Nothing by default (a host
    /// with no modules).
    /// `document` (a frame's) reached `event` of HTML's "the end": its
    /// title, then `event`, told to the frame client
    /// (`ScriptEngine::tell_lifecycle`, as a task runs it). Nothing by
    /// default.
    fn tell_lifecycle(&mut self, document: &dom::NodeRoot, event: crate::DocumentLifecycle) {
        let _ = (document, event);
    }

    fn start_module_graph(&mut self, document: &dom::NodeRoot, start: crate::ModuleStart) {
        let _ = (document, start);
    }

    /// HTML's "register an import map" for an inline `<script type="importmap">`
    /// prepared in `document`. Nothing by default (a host with no JS modules).
    fn register_import_map(
        &mut self,
        document: &dom::NodeRoot,
        source: &str,
        base_url: Option<&url::Url>,
    ) {
        let _ = (document, source, base_url);
    }

    /// The sheets of the `<link>`s of `document`'s local root's frames not
    /// asked for yet, asked for now (`ScriptEngine`'s
    /// `local_root_send_sheet_fetches`, as a parser's run does before each
    /// script it stops at): `document.write()` does before each script
    /// written, so that a sheet written before it may block it. Nothing by
    /// default.
    fn send_sheet_fetches(&mut self, document: &dom::NodeRoot) {
        let _ = document;
    }

    /// HTML's processing of `link`, a connected `<link rel=modulepreload>`:
    /// its module fetched into its realm's module map, its `load` or
    /// `error` after. Nothing by default.
    fn preload_module(&mut self, link: &dom::NodeRoot) {
        let _ = link;
    }

    /// HTML's "run a module script" for the graph `root` numbers, in the
    /// realm of the browsing context showing `document`: evaluated, what
    /// it throws (or its error to rethrow) reported there. Nothing by
    /// default.
    fn run_module_script(&mut self, document: &dom::NodeRoot, root: u32) {
        let _ = (document, root);
    }

    /// The top-level documents of the pages a name `document`'s may find
    /// (HTML's browsing context group; Blink's `Page::RelatedPages`): those
    /// script opened from its page and the one that opened it, theirs in
    /// turn; not its own. None for a host with one page (by default).
    fn related_top_documents(&mut self, document: &dom::NodeRoot) -> Vec<dom::NodeRoot> {
        let _ = document;
        Vec::new()
    }

    /// The top-level windows of other pages whose documents are in other
    /// processes, which a name `document`'s may find too (Blink's
    /// `Page::RelatedPages` has pages whose main frame is remote): the
    /// main frames' proxies this process has, but its own page's. None by
    /// default.
    fn related_remote_windows(
        &mut self,
        document: &dom::NodeRoot,
    ) -> Vec<Persistent<dom::RemoteWindow>> {
        let _ = document;
        Vec::new()
    }

    /// `url` stands for `data` (a blob URL `document`'s realm made, or with
    /// none the worker's global's; File API's blob URL store's entry): the
    /// host keeps it, for as long as the realm lives. Nothing by default.
    fn register_blob_url(
        &mut self,
        document: Option<&dom::NodeRoot>,
        url: &str,
        data: &dom::BlobData,
    ) {
        let _ = (document, url, data);
    }

    /// `url` stands for nothing now, requested from `document`'s realm (or a
    /// worker's global when `None`). Nothing by default.
    fn revoke_blob_url(&mut self, document: Option<&dom::NodeRoot>, url: &str) {
        let _ = (document, url);
    }

    /// What a worker's global reported and didn't cancel, not thrown by
    /// its own script (the error of a worker it made): for its own
    /// `Worker`, through the worker's host (HTML's "report an exception" of
    /// a worker's global). Nothing by default.
    fn report_to_worker_owner(&mut self, info: &dom::ErrorInfo) {
        let _ = info;
    }

    /// `event`'s state (a `PopStateEvent`'s the UA fires) is `history`'s
    /// state as `history.state` gives it (the same object). Nothing by
    /// default.
    fn copy_history_state(
        &mut self,
        event: &Persistent<dom::Event>,
        history: &Persistent<dom::History>,
    ) {
        let _ = (event, history);
    }

    /// The images the DOM queued to fetch sent now, through the host's
    /// load sink (`image::send_image_fetches`). Nothing by default.
    fn send_image_fetches(&mut self) {}

    /// The players of the media elements' loads the DOM queued made now, by
    /// the host's load sink (`Frames::send_media_loads`). Nothing by default.
    fn send_media_loads(&mut self) {}

    /// The frame of the remote window whose token is `target` is to
    /// navigate to `url` (its entry replacing the current one if
    /// `replace`), as the frame showing `initiator` asked: its host told
    /// (Blink's `RemoteFrame::Navigate`). Nothing by default.
    fn navigate_remote(
        &mut self,
        target: [u8; 16],
        initiator: &dom::NodeRoot,
        url: &str,
        replace: bool,
        referrer_policy: dom::ReferrerPolicy,
    ) {
        let _ = (target, initiator, url, replace, referrer_policy);
    }

    /// Like [`Self::navigate_remote`], for a form's submission, `GET` or
    /// an HTTP(S) `POST` carrying `post` (`(content_type, body)`): the
    /// browser asks it of `form-action`. Nothing by default.
    fn navigate_remote_form(
        &mut self,
        target: [u8; 16],
        initiator: &dom::NodeRoot,
        url: &str,
        replace: bool,
        referrer_policy: dom::ReferrerPolicy,
        post: Option<(&str, &dom::BodyData)>,
    ) {
        let _ = (target, initiator, url, replace, referrer_policy, post);
    }

    /// `ask` of the top-level window of another process whose token is
    /// `target`, as the frame showing `initiator` asked (its `close()` or
    /// `focus()`, which this process found it may): its host tells the
    /// browser. Nothing by default.
    fn ask_remote_window(
        &mut self,
        target: [u8; 16],
        initiator: &dom::NodeRoot,
        ask: dom::RemoteWindowAsk,
    ) {
        let _ = (target, initiator, ask);
    }

    /// A message posted to a window of another process, as its task in
    /// its poster's queue runs: the host's to send on to that process
    /// (Blink's `RemoteDOMWindow::ForwardPostMessage`). Dropped by default:
    /// a host with no frames of other processes.
    fn forward_window_message(&mut self, message: RemoteWindowMessage) {
        let _ = message;
    }

    /// A message's serialization deserialized in `window`'s realm (HTML's
    /// `StructuredDeserializeWithTransfer`), its ports `ports`' objects:
    /// the value, or none if it can't be (then `messageerror`). None by
    /// default: a host with no messages.
    fn deserialize_message(
        &mut self,
        global: &dom::GlobalRoot,
        payload: dom::SerializedMessage,
        ports: &[Persistent<dom::EventTargetImpl>],
    ) -> Option<Self::Value> {
        let _ = (global, payload, ports);
        None
    }

    /// Deserializes a `BroadcastChannel` message (`StructuredDeserialize`,
    /// HTML §9.5) in `global`'s realm, returning `None` when deserialization
    /// fails or `payload` is locked to another agent cluster (`messageerror`).
    fn deserialize_broadcast_message(
        &mut self,
        global: &dom::GlobalRoot,
        payload: &dom::BroadcastMessageData,
    ) -> Option<Self::Value> {
        let _ = (global, payload);
        None
    }

    /// Delivers a control frame arriving on an internal hidden stream transfer
    /// port (`callback_id != 0`), bypassing `MessageEvent` allocation and DOM
    /// event dispatch. `payload` is `None` when the frame must be handled as a
    /// deserialization failure (`messageerror`).
    fn deliver_stream_port_message(
        &mut self,
        global: &dom::GlobalRoot,
        callback_id: u64,
        payload: Option<dom::SerializedMessage>,
    ) {
        let _ = (global, callback_id, payload);
    }

    /// Releases engine state associated with hidden stream transfer port
    /// `callback_id` once its pipe completes after peer closure or its owning
    /// document unloads.
    fn drop_stream_port(&mut self, callback_id: u64) {
        let _ = callback_id;
    }

    /// Materializes a WebSocket `MessageEvent.data` payload (`string`, `Blob`
    /// wrapper, or `ArrayBuffer`) in `global`'s realm at dispatch time.
    fn websocket_message_value(
        &mut self,
        global: &dom::GlobalRoot,
        data: WebSocketMessageData,
    ) -> Option<Self::Value> {
        let _ = (global, data);
        None
    }

    /// Materializes an `EventSource` `MessageEvent.data` string in `global`'s
    /// realm at dispatch time.
    fn event_source_message_value(
        &mut self,
        global: &dom::GlobalRoot,
        data: String,
    ) -> Option<Self::Value> {
        let _ = (global, data);
        None
    }

    /// HTML's "perform a microtask checkpoint" between the events the user
    /// agent dispatches one after another (its "clean up after running
    /// script", the stack empty after each), which a host that runs none
    /// leaves out.
    fn perform_microtask_checkpoint(&mut self) {}

    /// Returns this host's worker token when running inside a dedicated or
    /// shared worker global.
    fn idb_worker_token(&mut self) -> Option<protocol::WorkerToken> {
        None
    }

    /// Forwards an IndexedDB request to the browser IO thread.
    fn send_indexed_db(&mut self, request: crate::OutboundIdbRequest) {
        let _ = request;
    }

    /// Drops an unloaded document's `scope_id -> ExecutionContext` entry.
    fn forget_idb_scope(&mut self, scope_id: u64) {
        let _ = scope_id;
    }

    /// Settles a pending `IDBFactory.databases()` promise with an array of
    /// `{ name, version }` plain objects or rejects it with a `DOMException`.
    fn resolve_idb_databases_promise(
        &mut self,
        promise_id: u64,
        result: Result<
            Vec<protocol::indexed_db::IdbDatabaseInfo>,
            protocol::indexed_db::IdbWireError,
        >,
    ) {
        let _ = (promise_id, result);
    }

    /// Deserializes scanned object-store records (injecting generated inline
    /// primary keys when needed) and extracts deduplicated index keys for an
    /// in-flight `createIndex` backfill.
    fn extract_idb_index_backfill(
        &mut self,
        context: &Persistent<dom::ExecutionContext>,
        input: crate::indexed_db::IdbBackfillInput,
    ) -> Vec<protocol::indexed_db::IdbWireIndexBackfillEntry> {
        let _ = (context, input);
        Vec::new()
    }

    /// Calls animation frame callback `frame` of `global` with `time` (its
    /// argument, a `DOMHighResTimeStamp`), `this` undefined (WebIDL's
    /// "invoke a callback function"), reporting what it throws.
    fn call_animation_frame(
        &mut self,
        global: &dom::GlobalRoot,
        frame: &Persistent<dom::AnimationFrame>,
        time: f64,
    ) {
        let _ = (global, frame, time);
        unreachable!("a host running animation frames calls their callbacks")
    }

    /// Calls a `<video>`'s callback `request` with `time` and a new object of
    /// `metadata` (a `VideoFrameCallbackMetadata`), as an animation frame's.
    fn call_video_frame(
        &mut self,
        request: &Persistent<dom::AnimationFrame>,
        time: f64,
        metadata: Vec<(&'static str, DictValue)>,
    ) {
        let _ = (request, time, metadata);
        unreachable!("a host running video frame callbacks calls them")
    }

    /// Calls `timer`'s callback (HTML's timer task: its arguments the
    /// timer's, `this` its window, `window`), reporting what it throws; no
    /// microtask checkpoint after (the caller's, once the timer's nesting
    /// level is back to 0).
    fn call_timer(&mut self, global: &dom::GlobalRoot, timer: &Persistent<dom::Timer>);

    /// Calls `observer`'s callback with `records` (a new array) and the
    /// observer, `this` the observer (DOM's "notify mutation observers"),
    /// reporting what it throws.
    fn call_mutation_callback(
        &mut self,
        observer: &Persistent<dom::MutationObserver>,
        records: &[Persistent<dom::MutationRecord>],
    );

    /// Calls `observer`'s callback with `entries` (a new array) and the
    /// observer, `this` the observer (Intersection Observer's "notify
    /// intersection observers"), reporting what it throws.
    fn call_intersection_callback(
        &mut self,
        observer: &Persistent<dom::IntersectionObserver>,
        entries: &[Persistent<dom::IntersectionObserverEntry>],
    ) {
        let _ = (observer, entries);
        unreachable!("a host running the intersection observers' task calls them")
    }

    /// Calls `observer`'s callback with `list`, the observer and the
    /// options (`droppedEntriesCount` if given), `this` the observer
    /// (Performance Timeline's "queue the PerformanceObserver task"'s
    /// steps), reporting what it throws.
    fn call_performance_callback(
        &mut self,
        observer: &Persistent<dom::PerformanceObserver>,
        list: &Persistent<dom::PerformanceObserverEntryList>,
        dropped: Option<u32>,
    ) {
        let _ = (observer, list, dropped);
        unreachable!("a host running the performance timeline's task calls them")
    }

    /// Calls `observer`'s callback with `reports` (a new `Array` of `Report`
    /// objects) and `observer`, `this` the observer (W3C Reporting API §4.3),
    /// reporting what it throws.
    fn call_reporting_callback(
        &mut self,
        observer: &Persistent<dom::ReportingObserver>,
        reports: &[Persistent<dom::Report>],
    ) {
        let _ = (observer, reports);
        unreachable!("a host running the reporting observer task calls them")
    }

    /// Resolves `set`'s currently cached `ready` promise (if one exists for
    /// the current generation and is still pending) at the tail of the
    /// coalesced font-loading task.
    fn settle_font_face_set_ready(&mut self, set: &Persistent<EventTargetImpl>) {
        let _ = set;
        unreachable!("a host running the font loading task settles ready")
    }

    /// Calls an idle callback with `deadline`, `this` undefined (HTML's
    /// "invoke idle callbacks"), reporting what it throws.
    fn call_idle_callback(
        &mut self,
        callback: &Persistent<dom::IdleCallback>,
        deadline: &Persistent<dom::IdleDeadline>,
    ) {
        let _ = (callback, deadline);
        unreachable!("a host running idle callbacks calls them")
    }

    /// Calls a geolocation request's error callback, if it has one, with
    /// `error`, `this` undefined, reporting what it throws.
    fn call_geolocation_error(
        &mut self,
        request: &Persistent<dom::GeoRequest>,
        error: &Persistent<dom::GeolocationPositionError>,
    ) {
        let _ = (request, error);
        unreachable!("a host running geolocation's tasks calls its callbacks")
    }

    /// Calls a `Notification.requestPermission()`'s callback, if it has one,
    /// with `permission`, `this` undefined, reporting what it throws.
    fn call_notification_permission_callback(
        &mut self,
        request: &Persistent<dom::NotificationPermissionRequest>,
        permission: &str,
    ) {
        let _ = (request, permission);
        unreachable!("a host running notifications' tasks calls their callbacks")
    }

    /// The DOM's pending promise numbered `promise` (its resolver the
    /// engine's) resolved with `object`'s wrapper.
    fn resolve_promise_with(&mut self, promise: u64, object: &ObjectRoot) {
        let _ = (promise, object);
        unreachable!("a host settling a promise with an object resolves it")
    }

    /// The DOM's pending promise numbered `promise` resolved with a
    /// dictionary's `members`, in the order script sees them.
    fn resolve_promise_with_dictionary(
        &mut self,
        promise: u64,
        members: Vec<(&'static str, DictValue)>,
    ) {
        let _ = (promise, members);
        unreachable!("a host settling a promise with a dictionary resolves it")
    }

    /// The DOM's pending promise numbered `promise` (a blob read's)
    /// resolved with `read`'s string or bytes.
    fn resolve_promise_with_read(&mut self, promise: u64, read: dom::BlobRead) {
        let _ = (promise, read);
        unreachable!("a host reading blobs resolves their promises")
    }

    /// Settles the DOM's pending `SubtleCrypto` promise numbered `promise`
    /// with the finished off-thread `outcome`.
    fn settle_crypto_promise(&mut self, promise: u64, outcome: dom::CryptoOutcome) {
        let _ = (promise, outcome);
        unreachable!("a host running Web Crypto jobs settles their promises")
    }

    /// Starts an asynchronous remote blob stream read (used by `FileReader`).
    fn start_remote_blob_read(
        &mut self,
        handle: dom::RemoteBlob,
        offset: u64,
        len: u64,
        pending: crate::PendingRemoteBlobRead,
    ) -> Option<u64> {
        let _ = (handle, offset, len, pending);
        None
    }

    /// Cancels an active remote blob stream read immediately (e.g. `FileReader.abort()`).
    fn cancel_remote_blob_read(&mut self, read_id: u64) {
        let _ = read_id;
    }

    /// Reads the current lock/disturbed state of `target`'s `body_stream` slot
    /// (`Request` or `Response`).
    fn body_stream_state(&mut self, target: &ObjectRoot) -> BodyStreamState {
        let _ = target;
        BodyStreamState::Empty
    }

    /// Tees `src`'s readable `body_stream` (`cloneForBranch2 = false`), storing
    /// branch 1 back onto `src` and branch 2 onto `dst`.
    fn tee_body_stream(&mut self, src: &ObjectRoot, dst: &ObjectRoot) -> Result<(), ApiError> {
        let _ = (src, dst);
        Ok(())
    }

    /// Binds a pull-driven streaming `fetch()` response (`stream_id`) onto
    /// `response`'s `body_stream` slot and attaches a weak abort hook to
    /// `signal` (or cancels `stream_id` and stores an errored stream if
    /// `signal` is already aborted).
    fn bind_fetch_response_stream(
        &mut self,
        response: &Persistent<dom::Response>,
        signal: &Persistent<EventTargetImpl>,
        stream_id: u64,
    ) {
        let _ = (response, signal);
        self.cancel_fetch_stream(stream_id);
    }

    /// Cancels an unbound pull-driven streaming `fetch()` response (for
    /// example when the fetch was already aborted, opaque, opaque-redirect, or
    /// returned a null-body status).
    fn cancel_fetch_stream(&mut self, stream_id: u64) {
        let _ = stream_id;
    }

    /// What the input waiting for the main thread is for (the engine's
    /// `InputMonitor`'s answer); none without one.
    fn pending_input(&mut self, include_continuous: bool) -> Vec<crate::PendingInput> {
        let _ = include_continuous;
        Vec::new()
    }

    /// The `localStorage` or `sessionStorage` (`kind`) of the frame
    /// showing `document`, opened by the engine's storage host, which
    /// waits for it (`StorageHost`); none without one, or if the document
    /// may have none.
    fn open_storage_area(
        &mut self,
        document: &NodeRoot,
        kind: dom::StorageKind,
    ) -> Option<protocol::renderer::OpenedStorageArea> {
        let _ = (document, kind);
        None
    }

    /// `call` on the cookies of `document` at its cookie URL `url`, by the
    /// engine's cookie host, which waits for a read's answer
    /// (`CookieHost`); none without one: no cookies.
    fn cookie_call(
        &mut self,
        document: &NodeRoot,
        url: &str,
        call: crate::CookieCall,
    ) -> crate::CookieReply {
        let _ = (document, url, call);
        crate::CookieReply::None
    }

    /// The DOM's pending promise numbered `promise` rejected with
    /// `signal`'s abort reason (an aborted `fetch()`'s).
    fn reject_promise_with_reason(&mut self, promise: u64, signal: &Persistent<EventTargetImpl>) {
        let _ = (promise, signal);
        unreachable!("a host aborting a fetch rejects its promise")
    }

    /// Runs an engine-owned internal abort callback before firing `abort`.
    fn run_abort_callback(
        &mut self,
        algorithm: &Persistent<dom::AbortAlgorithm>,
        signal: &Persistent<EventTargetImpl>,
    ) {
        let _ = (algorithm, signal);
    }

    /// Compiles (when `pending.compile` is set) and evaluates an HTML
    /// `<input pattern>` against `pending.subjects` using Unicode-sets JS
    /// regular expression semantics anchored to the entire input string.
    fn match_validity_pattern(
        &mut self,
        control: &NodeRoot,
        pending: &dom::PendingPattern,
    ) -> dom::PatternOutcome;

    /// `signal`'s abort reason a new `DOMException` of `name` and
    /// `message`, of its realm (an `AbortSignal.timeout()`'s, as it fires).
    fn set_abort_reason(
        &mut self,
        signal: &Persistent<EventTargetImpl>,
        name: crate::ExceptionName,
        message: &str,
    ) {
        let _ = (signal, name, message);
        unreachable!("a host running native timers makes abort reasons")
    }

    /// Calls `observer`'s callback with `entries` (a new array) and the
    /// observer, `this` the observer (Resize Observer's "broadcast active
    /// resize observations"), reporting what it throws.
    fn call_resize_callback(
        &mut self,
        observer: &Persistent<dom::ResizeObserver>,
        entries: &[Persistent<dom::ResizeObserverEntry>],
    ) {
        let _ = (observer, entries);
        unreachable!("a host running the rendering update's resize observers calls them")
    }

    /// Calls a `toBlob` call's callback with its blob, or null
    /// (`Cx::canvas_blob_parts`), `this` undefined (WebIDL's "invoke a
    /// callback function"), reporting what it throws.
    fn call_blob_callback(&mut self, callback: &Persistent<dom::CanvasBlobCallback>) {
        let _ = callback;
        unreachable!("a host running a canvas's element tasks calls `toBlob`'s callbacks")
    }

    /// HTML's `define` steps on its constructor (the call's callback
    /// argument): `IsConstructor`, its `prototype` an object, the
    /// prototype's lifecycle callbacks (each a function or undefined),
    /// `observedAttributes` (with an `attributeChangedCallback`),
    /// `disabledFeatures`, `formAssociated`; the callbacks kept for
    /// `store_custom_element_definition`. What it throws, an error.
    fn read_custom_element_constructor(
        &mut self,
        constructor: &Callback<Self::Callback>,
    ) -> Result<(ConstructorInfo, Self::Lifecycle), ApiError> {
        let _ = constructor;
        unreachable!("a host defining custom elements reads their constructors")
    }

    /// `definition`'s edges given the constructor and the callbacks
    /// `read_custom_element_constructor` kept, and `registry` the engine's
    /// number for the constructor.
    fn store_custom_element_definition(
        &mut self,
        registry: &Persistent<dom::CustomElementRegistry>,
        definition: &Persistent<dom::CustomElementDefinition>,
        constructor: &Callback<Self::Callback>,
        lifecycle: Self::Lifecycle,
    ) {
        let _ = (registry, definition, constructor, lifecycle);
        unreachable!("a host defining custom elements stores their callbacks")
    }

    /// `definition`'s lifecycle callback `callback` invoked on `element`
    /// (`this`), with its arguments; what it throws reported at its realm.
    fn call_lifecycle_callback(
        &mut self,
        element: &Persistent<dom::Node>,
        definition: &Persistent<dom::CustomElementDefinition>,
        callback: crate::custom_elements::LifecycleCallback,
    ) {
        let _ = (element, definition, callback);
        unreachable!("a host invoking custom element reactions calls their callbacks")
    }

    /// The notices queued for `object`'s promises
    /// (`dom::Cx::take_animation_notices`), applied in order to the
    /// promises its animation keeps (`animation::notice_steps`): resolved
    /// with `object`, or rejected; let go of, the next one asked for new.
    fn settle_animation_notices(&mut self, object: &Persistent<dom::EventTargetImpl>) {
        let _ = object;
        unreachable!("a host running animations settles their promises")
    }

    /// The promises numbered `promises` (kept by the engine: `decode()`'s)
    /// resolved with undefined, or rejected with `error`.
    fn settle_promises(&mut self, promises: &[u64], error: Option<ApiError>) {
        let _ = (promises, error);
        unreachable!("a host running image tasks settles their promises")
    }

    /// Resolves pending promise `promise` with boolean `value`.
    fn resolve_promise_bool(&mut self, promise: u64, value: bool) {
        let _ = (promise, value);
    }

    /// Resolves pending promise `promise` with the string `value`.
    fn resolve_promise_string(&mut self, promise: u64, value: &str) {
        let _ = (promise, value);
        unreachable!("a host settling a promise with a string resolves it")
    }

    /// HTML's upgrade's construction: `definition`'s constructor
    /// constructed (`element` on its construction stack, which
    /// `HTMLElement`'s constructor gives), and checked to have given
    /// `element`; whether it did. What it threw (a `TypeError` if it gave
    /// another object) is reported, at the constructor's realm.
    fn upgrade_element(
        &mut self,
        definition: &Persistent<dom::CustomElementDefinition>,
        element: &Persistent<dom::Node>,
    ) -> bool {
        let _ = (definition, element);
        unreachable!("a host upgrading custom elements constructs them")
    }

    /// Whether the call's callback argument is a constructor (ECMAScript's
    /// `IsConstructor`).
    fn constructor_is_constructor(&mut self, constructor: &Callback<Self::Callback>) -> bool {
        let _ = constructor;
        unreachable!("a host defining custom elements checks their constructors")
    }

    /// Whether the call's callback argument is the constructor of one of
    /// `registry`'s definitions.
    fn constructor_is_defined(
        &mut self,
        registry: &Persistent<dom::CustomElementRegistry>,
        constructor: &Callback<Self::Callback>,
    ) -> bool {
        let _ = (registry, constructor);
        unreachable!("a host defining custom elements compares their constructors")
    }

    /// The `whenDefined` promises numbered `pending` resolved with
    /// `definition`'s constructor.
    fn resolve_when_defined(
        &mut self,
        pending: &[u64],
        definition: &Persistent<dom::CustomElementDefinition>,
        constructor: &Callback<Self::Callback>,
    ) {
        let _ = (pending, definition, constructor);
        unreachable!("a host defining custom elements resolves their promises")
    }
}

/// What the frames' own operations ask of the engine as frames are made
/// and go (`frame_ops`), besides what a new window's making asks (the
/// `ScriptHost`'s). The engine's own host only: a member's (`FrontHost`)
/// runs none of them, the iframes' steps coming after the member
/// (`update_elements`), so it isn't one. Blink's `LocalFrameClient`, as
/// far as it is the engine's: each is to be answered, by an empty body
/// where the engine has nothing to do.
pub trait FrameHost: ScriptHost {
    /// The dedicated workers of `documents`' windows, terminated: their
    /// documents gone with their frames (HTML terminates a discarded
    /// document's workers, Blink's `DedicatedWorker::ContextDestroyed`).
    fn terminate_workers(&mut self, documents: &[dom::NodeRoot]);

    /// The frames of `removed` are out of the engine's records: what the
    /// engine kept of its own for them is gone (their realms, for the
    /// inspector too).
    fn realms_gone(&mut self, removed: &[crate::LocalFrame<Self::Engine>]);

    /// Local root `root` is gone, `data` its records, its frames'
    /// documents discarded and out of the DOM's tree: what the engine
    /// kept of its own for the root goes (its realms as one, for the
    /// inspector).
    fn local_root_gone(&mut self, root: crate::FrameId, data: &crate::LocalRootData<Self::Engine>);

    /// `document`, which `frame` shows, unloads (`unload_document`) in its
    /// frame's realm; in the host's own, where frames have no realm each.
    fn unload_frame_document(&mut self, frame: crate::FrameId, document: &dom::NodeRoot);

    /// `frame`'s document is to leave its realm for another process, the
    /// realm kept for what holds its functions.
    fn window_leaving(&mut self, frame: crate::FrameId);

    /// `frame` is to show a new document in place of the one it shows
    /// (`install_new_document`): what the engine kept of its own for the
    /// one before is the frame's no more. Its realm stays for what holds
    /// its functions, its window proxy free for the next
    /// (`create_window_realm`'s `proxy_of`), and it is gone for the
    /// inspector, with every realm below it if `is_local_root`; the
    /// scripts of a document whose scripts aren't a realm's are dropped.
    fn realm_left(&mut self, frame: crate::FrameId, is_local_root: bool);

    /// The promises numbered `promises`, of windows that went (their
    /// registries' pending `whenDefined`), are never to be settled: what
    /// the engine kept to settle them by goes, and with it the realm it
    /// held.
    fn forget_promises(&mut self, promises: &[u64]);

    /// Remote window `window` is made: its global proxy too, that of
    /// `replaced` if it took a frame's place here (the engine's own of
    /// that frame's record), so that the window script holds stays the
    /// same object as its document goes to another process.
    fn make_remote_window_proxy(
        &mut self,
        window: &Persistent<dom::RemoteWindow>,
        replaced: Option<&<Self::Engine as crate::FrameEngine>::Frame>,
    );

    /// Whether script is running now: what is made now, script made
    /// (Blink's `is_created_by_script`).
    fn script_on_stack(&mut self) -> bool;

    /// `document`'s policies began or ceased to refuse strings compiled as
    /// script (`Cx::csp_refuses_string_compilation`): its window's realm
    /// compiles them without asking or asks first (Blink's
    /// `ScriptController::SetEvalForWorld`). Nothing for an engine that
    /// compiles no strings.
    fn code_generation_changed(&mut self, document: &dom::NodeRoot) {
        let _ = document;
    }
}

/// What HTML's `define` reads off a constructor
/// (`ScriptHost::read_custom_element_constructor`), besides the callbacks
/// the host keeps.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ConstructorInfo {
    /// `observedAttributes`, read only with an `attributeChangedCallback`.
    pub observed_attributes: Vec<String>,
    /// `disabledFeatures`.
    pub disabled_features: Vec<String>,
    /// `formAssociated`.
    pub form_associated: bool,
}

/// A member's front end as the script host of the member's function (a
/// member that calls script).
///
/// Of the frame tree's hooks it hands on those a new window's making asks
/// (`window.open()` is the one frame operation a member runs itself). It
/// is no `FrameHost`: what frames ask as they are made and go comes after
/// the member, under the engine's own host (`update_elements`).
pub struct FrontHost<'a, F>(pub &'a mut F);

impl<F: ScriptFront> ScriptHost for FrontHost<'_, F> {
    /// None: a member's call reports nothing in its operations.
    type Value = std::convert::Infallible;
    type Callback = F::Callback;
    type Lifecycle = F::Lifecycle;
    type Engine = F::Engine;

    fn with_frames<R>(
        &mut self,
        f: impl FnOnce(&mut crate::Frames<Self::Engine>, &mut dom::Dom) -> R,
    ) -> R {
        self.0.with_frames(f)
    }

    fn script_stack(&mut self) -> Option<std::rc::Rc<str>> {
        self.0.script_stack()
    }

    fn new_root_realms(&mut self) -> Option<<Self::Engine as crate::FrameEngine>::Root> {
        self.0.new_root_realms()
    }

    fn create_window_realm(
        &mut self,
        cross_origin_isolated: bool,
        is_secure_context: bool,
        proxy_of: Option<&crate::WindowRoot>,
        origin: crate::RealmOrigin,
    ) -> (<Self::Engine as crate::FrameEngine>::Frame, NodeRoot) {
        self.0
            .create_window_realm(cross_origin_isolated, is_secure_context, proxy_of, origin)
    }

    fn realm_made(
        &mut self,
        realm: &<Self::Engine as crate::FrameEngine>::Frame,
        local_root: crate::FrameId,
        is_local_root: bool,
        devtools: crate::DevToolsFrameToken,
        origin_of: &NodeRoot,
    ) {
        self.0
            .realm_made(realm, local_root, is_local_root, devtools, origin_of);
    }

    fn read<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
        self.0.read(|cx, _| f(cx))
    }

    fn mutate<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
        self.0.mutate(|cx, _| f(cx))
    }

    fn run_classic_script(&mut self, document: &dom::NodeRoot, script: &crate::ClassicScript<'_>) {
        self.0.run_classic_script(document, script);
    }

    fn start_module_graph(&mut self, document: &dom::NodeRoot, start: crate::ModuleStart) {
        self.0.start_module_graph(document, start);
    }

    fn register_import_map(
        &mut self,
        document: &dom::NodeRoot,
        source: &str,
        base_url: Option<&url::Url>,
    ) {
        self.0.register_import_map(document, source, base_url);
    }

    fn send_sheet_fetches(&mut self, document: &dom::NodeRoot) {
        self.0.send_sheet_fetches(document);
    }

    fn call_listener(&mut self, event: &Persistent<dom::Event>, index: usize) {
        self.0.call_listener(event, index);
    }

    fn call_node_filter(
        &mut self,
        traversal: &TraversalRoot,
        node: &dom::NodeRoot,
    ) -> Result<u16, ApiError> {
        self.0.call_node_filter(traversal, node)
    }

    fn lookup_namespace_uri(
        &mut self,
        resolver: &Callback<Self::Callback>,
        prefix: &str,
    ) -> Option<String> {
        self.0.lookup_namespace_uri(resolver, prefix)
    }

    fn import_script(&mut self, url: &url::Url) -> Result<(), crate::ImportError> {
        self.0.import_script(url)
    }

    fn fetch_xhr_sync(
        &mut self,
        request: &dom::FetchRequest,
        timeout: Option<std::time::Duration>,
    ) -> crate::SyncXhrAnswer {
        self.0.fetch_xhr_sync(request, timeout)
    }

    fn send_fetches(&mut self) {
        self.0.send_fetches();
    }

    fn throw_error(&mut self, error: ApiError) {
        self.0.throw(error);
    }

    fn compile_event_handler(&mut self, target: &TargetRoot, event_type: NameId) {
        self.0.compile_event_handler(target, event_type);
    }

    fn call_timer(&mut self, _: &dom::GlobalRoot, _: &Persistent<dom::Timer>) {
        unreachable!("timers run out of any member's call");
    }

    fn call_mutation_callback(
        &mut self,
        observer: &Persistent<dom::MutationObserver>,
        records: &[Persistent<dom::MutationRecord>],
    ) {
        self.0.call_mutation_callback(observer, records);
    }

    fn read_custom_element_constructor(
        &mut self,
        constructor: &Callback<Self::Callback>,
    ) -> Result<(ConstructorInfo, Self::Lifecycle), ApiError> {
        self.0.read_custom_element_constructor(constructor)
    }

    fn store_custom_element_definition(
        &mut self,
        registry: &Persistent<dom::CustomElementRegistry>,
        definition: &Persistent<dom::CustomElementDefinition>,
        constructor: &Callback<Self::Callback>,
        lifecycle: Self::Lifecycle,
    ) {
        self.0
            .store_custom_element_definition(registry, definition, constructor, lifecycle);
    }

    fn upgrade_element(
        &mut self,
        definition: &Persistent<dom::CustomElementDefinition>,
        element: &Persistent<dom::Node>,
    ) -> bool {
        self.0.upgrade_element(definition, element)
    }

    fn call_lifecycle_callback(
        &mut self,
        element: &Persistent<dom::Node>,
        definition: &Persistent<dom::CustomElementDefinition>,
        callback: crate::custom_elements::LifecycleCallback,
    ) {
        self.0
            .call_lifecycle_callback(element, definition, callback);
    }

    fn constructor_is_constructor(&mut self, constructor: &Callback<Self::Callback>) -> bool {
        self.0.constructor_is_constructor(constructor)
    }

    fn constructor_is_defined(
        &mut self,
        registry: &Persistent<dom::CustomElementRegistry>,
        constructor: &Callback<Self::Callback>,
    ) -> bool {
        self.0.constructor_is_defined(registry, constructor)
    }

    fn resolve_when_defined(
        &mut self,
        pending: &[u64],
        definition: &Persistent<dom::CustomElementDefinition>,
        constructor: &Callback<Self::Callback>,
    ) {
        self.0
            .resolve_when_defined(pending, definition, constructor);
    }

    fn pending_input(&mut self, include_continuous: bool) -> Vec<crate::PendingInput> {
        self.0.pending_input(include_continuous)
    }

    fn open_storage_area(
        &mut self,
        document: &NodeRoot,
        kind: dom::StorageKind,
    ) -> Option<protocol::renderer::OpenedStorageArea> {
        self.0.open_storage_area(document, kind)
    }

    fn related_top_documents(&mut self, document: &NodeRoot) -> Vec<NodeRoot> {
        self.0.related_top_documents(document)
    }

    fn related_remote_windows(
        &mut self,
        document: &NodeRoot,
    ) -> Vec<Persistent<dom::RemoteWindow>> {
        self.0.related_remote_windows(document)
    }

    fn cookie_call(
        &mut self,
        document: &NodeRoot,
        url: &str,
        call: crate::CookieCall,
    ) -> crate::CookieReply {
        self.0.cookie_call(document, url, call)
    }

    fn reject_promise_with_reason(&mut self, promise: u64, signal: &Persistent<EventTargetImpl>) {
        self.0.reject_promise_with_reason(promise, signal);
    }

    fn run_abort_callback(
        &mut self,
        algorithm: &Persistent<dom::AbortAlgorithm>,
        signal: &Persistent<EventTargetImpl>,
    ) {
        self.0.run_abort_callback(algorithm, signal);
    }

    fn match_validity_pattern(
        &mut self,
        control: &NodeRoot,
        pending: &dom::PendingPattern,
    ) -> dom::PatternOutcome {
        self.0.match_validity_pattern(control, pending)
    }

    fn start_remote_blob_read(
        &mut self,
        handle: dom::RemoteBlob,
        offset: u64,
        len: u64,
        pending: crate::PendingRemoteBlobRead,
    ) -> Option<u64> {
        self.0.start_remote_blob_read(handle, offset, len, pending)
    }

    fn body_stream_state(&mut self, target: &ObjectRoot) -> BodyStreamState {
        self.0.body_stream_state(target)
    }

    fn tee_body_stream(&mut self, src: &ObjectRoot, dst: &ObjectRoot) -> Result<(), ApiError> {
        self.0.tee_body_stream(src, dst)
    }
}

/// A value of an operation rooted, for a member that calls script (whose
/// function runs out of the operation).
pub trait Root<'gc> {
    type Rooted;
    fn root(self, cx: &ApiCx<'_, 'gc>) -> Self::Rooted;
}

impl<'gc, T: HeapType> Root<'gc> for Gc<'gc, T> {
    type Rooted = Persistent<T>;

    fn root(self, cx: &ApiCx<'_, 'gc>) -> Persistent<T> {
        Persistent::new(cx.gc, self)
    }
}

impl<'gc, T: HeapType> Root<'gc> for Option<Gc<'gc, T>> {
    type Rooted = Option<Persistent<T>>;

    fn root(self, cx: &ApiCx<'_, 'gc>) -> Option<Persistent<T>> {
        self.map(|value| Persistent::new(cx.gc, value))
    }
}

impl<'gc> Root<'gc> for TargetRef<'gc> {
    type Rooted = TargetRoot;

    fn root(self, cx: &ApiCx<'_, 'gc>) -> TargetRoot {
        cx.root_target(self)
    }
}

/// What a member that may leave script to do (`#[then_script]`) left,
/// rooted: done out of its operation, with the front end as the script
/// host, before the call returns (Blink's steps after a DOM change that
/// dispatch events, as `FrameSelection::SetFocusedNodeIfNeeded`).
pub trait ThenScript {
    fn run<H: ScriptHost>(self, host: &mut H);
}

/// A member that calls script's result, which its function gives out of
/// any operation, as its result type takes it in the operation that gives
/// it: a node as its root (`NodeRoot`), anything else as it is.
pub trait Unroot<'gc, T> {
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> T;
}

impl<'gc, T> Unroot<'gc, T> for T {
    fn unroot(self, _: &ApiCx<'_, 'gc>) -> T {
        self
    }
}

impl<'gc> Unroot<'gc, Option<NodeRef<'gc>>> for Option<NodeRoot> {
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> Option<NodeRef<'gc>> {
        self.map(|node| node.get(cx.gc))
    }
}

impl<'gc> Unroot<'gc, NodeRef<'gc>> for NodeRoot {
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> NodeRef<'gc> {
        self.get(cx.gc)
    }
}

impl<'gc> Unroot<'gc, Gc<'gc, dom::NodeList>> for Persistent<dom::NodeList> {
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> Gc<'gc, dom::NodeList> {
        self.get(cx.gc)
    }
}

impl<'gc> Unroot<'gc, Gc<'gc, dom::XPathExpression>> for Persistent<dom::XPathExpression> {
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> Gc<'gc, dom::XPathExpression> {
        self.get(cx.gc)
    }
}

impl<'gc> Unroot<'gc, Gc<'gc, dom::XPathResult>> for Persistent<dom::XPathResult> {
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> Gc<'gc, dom::XPathResult> {
        self.get(cx.gc)
    }
}

/// A `DOMString?` (`prompt()`'s), which roots nothing.
impl<'gc> Unroot<'gc, NullableStr<'gc>> for Option<DomString> {
    fn unroot(self, _: &ApiCx<'_, 'gc>) -> NullableStr<'gc> {
        self.into()
    }
}

/// An object that isn't a node, as its root.
impl<'gc> Unroot<'gc, Option<Gc<'gc, dom::Storage>>> for Option<Persistent<dom::Storage>> {
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> Option<Gc<'gc, dom::Storage>> {
        self.map(|storage| storage.get(cx.gc))
    }
}

/// A window, of this process or of another, as its root.
pub enum DomWindowRoot {
    Local(Persistent<dom::Window>),
    Remote(Persistent<dom::RemoteWindow>),
}

impl<'gc> Unroot<'gc, Option<dom::DomWindow<'gc>>> for Option<DomWindowRoot> {
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> Option<dom::DomWindow<'gc>> {
        self.map(|window| match window {
            DomWindowRoot::Local(window) => window.get(cx.gc).into(),
            DomWindowRoot::Remote(window) => window.get(cx.gc).into(),
        })
    }
}

impl<'gc> Unroot<'gc, Option<Gc<'gc, dom::Window>>> for Option<Persistent<dom::Window>> {
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> Option<Gc<'gc, dom::Window>> {
        self.map(|window| window.get(cx.gc))
    }
}

impl<'gc> Unroot<'gc, Gc<'gc, dom::FormData>> for Persistent<dom::FormData> {
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> Gc<'gc, dom::FormData> {
        self.get(cx.gc)
    }
}

impl<'gc> Unroot<'gc, Gc<'gc, dom::Request>> for Persistent<dom::Request> {
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> Gc<'gc, dom::Request> {
        self.get(cx.gc)
    }
}

impl<'gc> Unroot<'gc, Gc<'gc, dom::Response>> for Persistent<dom::Response> {
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> Gc<'gc, dom::Response> {
        self.get(cx.gc)
    }
}

impl<'gc> Unroot<'gc, BodyOutcome<Gc<'gc, dom::Blob>>> for BodyOutcome<Persistent<dom::Blob>> {
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> BodyOutcome<Gc<'gc, dom::Blob>> {
        match self {
            BodyOutcome::Ready(blob) => BodyOutcome::Ready(blob.get(cx.gc)),
            BodyOutcome::Pending(id) => BodyOutcome::Pending(id),
            BodyOutcome::PendingStream {
                target,
                promise,
                kind,
            } => BodyOutcome::PendingStream {
                target,
                promise,
                kind,
            },
        }
    }
}

impl<'gc> Unroot<'gc, BodyOutcome<Gc<'gc, dom::FormData>>>
    for BodyOutcome<Persistent<dom::FormData>>
{
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> BodyOutcome<Gc<'gc, dom::FormData>> {
        match self {
            BodyOutcome::Ready(form_data) => BodyOutcome::Ready(form_data.get(cx.gc)),
            BodyOutcome::Pending(id) => BodyOutcome::Pending(id),
            BodyOutcome::PendingStream {
                target,
                promise,
                kind,
            } => BodyOutcome::PendingStream {
                target,
                promise,
                kind,
            },
        }
    }
}

/// An optional string argument of a member that calls script: a copy.
impl<'gc> Root<'gc> for Option<&str> {
    type Rooted = Option<String>;

    fn root(self, _: &ApiCx<'_, 'gc>) -> Option<String> {
        self.map(str::to_owned)
    }
}

/// A string argument of a member that calls script: a copy.
impl<'gc> Root<'gc> for &str {
    type Rooted = String;

    fn root(self, _: &ApiCx<'_, 'gc>) -> String {
        self.to_owned()
    }
}

/// The strings of a variadic argument of a member that calls script
/// (`Strings`): copies.
impl<'gc> Root<'gc> for Vec<&str> {
    type Rooted = Vec<String>;

    fn root(self, _: &ApiCx<'_, 'gc>) -> Vec<String> {
        self.into_iter().map(str::to_owned).collect()
    }
}

/// An optional dictionary argument of a member that calls script, as one that isn't.
impl<'gc, D: Dictionary + Clone> Root<'gc> for Option<&D> {
    type Rooted = Option<D>;

    fn root(self, _: &ApiCx<'_, 'gc>) -> Option<D> {
        self.cloned()
    }
}

/// A callback argument of a member that calls script: the front end keeps
/// the callback for the call.
impl<'gc, H> Root<'gc> for Callback<H> {
    type Rooted = Callback<H>;

    fn root(self, _: &ApiCx<'_, 'gc>) -> Callback<H> {
        self
    }
}

/// A number argument of a member that calls script.
impl<'gc> Root<'gc> for u16 {
    type Rooted = u16;

    fn root(self, _: &ApiCx<'_, 'gc>) -> u16 {
        self
    }
}

/// An argument nothing is done with (`UnusedObject`).
impl<'gc> Root<'gc> for () {
    type Rooted = ();

    fn root(self, _: &ApiCx<'_, 'gc>) {}
}

/// An optional one of a member that calls script.
impl<'gc, H> Root<'gc> for Option<Callback<H>> {
    type Rooted = Option<Callback<H>>;

    fn root(self, _: &ApiCx<'_, 'gc>) -> Option<Callback<H>> {
        self
    }
}

/// A dictionary argument of a member that calls script: a copy, plain
/// values the heap doesn't hold.
impl<'gc, D: Dictionary + Clone> Root<'gc> for &D {
    type Rooted = D;

    fn root(self, _: &ApiCx<'_, 'gc>) -> D {
        self.clone()
    }
}

/// How a type of the table crosses a call as an argument: what is taken
/// from the front end before the operation (`Taken`), and what the
/// member's function gets of it in the operation (`Param`).
pub trait ArgType {
    const DESC: TypeDesc;
    /// Whether undefined converts to the type's default, so that an
    /// argument of it may be optional (`name?: Type` in the table): a
    /// dictionary's, whose members' defaults WebIDL's `= {}` gives.
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes>;
    /// What the member's function gets of it, in the operation: the DOM's
    /// own (a `&str`, a `NodeRef`, a number), or the front end `T`'s
    /// handle, given back to it as it is (`Callback`).
    type Param<'a, 'gc, T: FrontTypes + 'a>;

    /// Argument `index`, before the operation; `None` if it threw.
    fn take<F: Front>(front: &mut F, index: usize) -> Option<Self::Taken<F>>;

    /// The interface this argument foresees the member's new node to be
    /// of, if it does (`createElement`'s local name): what the result's
    /// `RetType::prepare` is given.
    #[inline(always)]
    fn foreseen_interface<F: FrontTypes>(taken: &Self::Taken<F>) -> Option<usize> {
        let _ = taken;
        None
    }

    /// What the function gets of `taken`, in the operation (argument
    /// `index`), through the front end's side there.
    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a Self::Taken<O>,
        index: usize,
    ) -> Result<Self::Param<'a, 'gc, O>, ApiError>;
}

/// How a type of the table crosses a call as a result: what the member's
/// function returns (`Ret`), handed back in the operation.
pub trait RetType {
    const DESC: TypeDesc;
    type Ret<'gc>;

    /// What the front end makes ahead of the operation for it, as the
    /// front end `F` names it (`FrontTypes::PreparedNode`): nothing (`()`)
    /// for most.
    type Prepared<F: FrontTypes>;

    /// Before the operation, the arguments taken: what the front end
    /// makes ahead of it. `foreseen` is the interface an argument foresaw
    /// the result to be of, if one did (`ArgType::foreseen_interface`).
    fn prepare<F: Front>(front: &mut F, foreseen: Option<usize>) -> Self::Prepared<F>;

    /// What it leaves for after the operation, as the front end `F` names
    /// it (`FrontTypes::PendingString`...): nothing (`()`) for a result
    /// that is always given in the operation or kept by the front end.
    type Pending<F: FrontTypes>;

    /// The function's result handed to the front end, in the operation:
    /// what is left of it to do after.
    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Self::Pending<O>;

    /// `give`, with what `prepare` made: dropped, unless the type takes it.
    #[inline(always)]
    fn give_prepared<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
        prepared: Self::Prepared<O>,
    ) -> Self::Pending<O> {
        let _ = prepared;
        Self::give(op, cx, value)
    }

    /// After the operation: what `give` left, finished.
    fn finish<F: Front>(front: &mut F, pending: Self::Pending<F>);
}

/// WebIDL's `[NewObject]` of interface `I`: a node the member always makes,
/// whose wrapper the front end makes ahead of the operation (Blink makes
/// the node, then the wrapper: Oilpan collects anywhere, machopo's heap between
/// operations only), of interface `L`, the one its nodes most likely are
/// (`NewObject<Element, HTMLElement>` for `createElement`): a node of
/// another is wrapped after.
pub struct NewObject<I, L = I>(PhantomData<(I, L)>);

impl<I: Interface, L: Interface> RetType for NewObject<I, L> {
    const DESC: TypeDesc = TypeDesc::Node(I::NAME);
    type Ret<'gc> = NodeRef<'gc>;
    type Prepared<F: FrontTypes> = F::PreparedNode;
    type Pending<F: FrontTypes> = Option<F::PendingNode>;

    #[inline(always)]
    fn prepare<F: Front>(front: &mut F, _: Option<usize>) -> F::PreparedNode {
        front.prepare_new_node(L::INDEX)
    }

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: NodeRef<'gc>,
    ) -> Option<O::PendingNode> {
        op.ret_node(cx, value)
    }

    #[inline(always)]
    fn give_prepared<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: NodeRef<'gc>,
        prepared: O::PreparedNode,
    ) -> Option<O::PendingNode> {
        op.ret_new_node(cx, value, prepared)
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, pending: Option<F::PendingNode>) {
        if let Some(pending) = pending {
            front.finish_node(pending);
        }
    }
}

/// An `ImageData` its member makes (`ImageDataWithPixels`): the object,
/// as `ImageData` gives one, and its pixels, carried out of the operation
/// for its array to be made of them (`Front::finish_image_data_pixels`)
/// before the object is given.
pub struct NewImageData;

impl RetType for NewImageData {
    const DESC: TypeDesc = <crate::interfaces::ImageData as RetType>::DESC;
    type Ret<'gc> = ImageDataWithPixels<'gc>;
    type Prepared<F: FrontTypes> = <crate::interfaces::ImageData as RetType>::Prepared<F>;
    type Pending<F: FrontTypes> = (
        Persistent<dom::ImageData>,
        Vec<u8>,
        <crate::interfaces::ImageData as RetType>::Pending<F>,
    );

    fn prepare<F: Front>(front: &mut F, foreseen: Option<usize>) -> Self::Prepared<F> {
        <crate::interfaces::ImageData as RetType>::prepare(front, foreseen)
    }

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: ImageDataWithPixels<'gc>,
    ) -> Self::Pending<O> {
        (
            Persistent::new(cx.gc, value.image_data),
            value.pixels,
            <crate::interfaces::ImageData as RetType>::give(op, cx, value.image_data),
        )
    }

    fn finish<F: Front>(front: &mut F, (image_data, pixels, object): Self::Pending<F>) {
        front.finish_image_data_pixels(image_data, pixels);
        <crate::interfaces::ImageData as RetType>::finish(front, object);
    }
}

/// Nothing: a method that returns nothing (WebIDL's `undefined`).
impl RetType for () {
    const DESC: TypeDesc = TypeDesc::Undefined;
    type Ret<'gc> = ();
    no_pending!();

    fn give<'gc, O: OpFront>(op: &mut O, _: &ApiCx<'_, 'gc>, (): ()) {
        op.ret_undefined();
    }
}

impl RetType for bool {
    const DESC: TypeDesc = TypeDesc::Bool;
    type Ret<'gc> = bool;
    no_pending!();

    fn give<'gc, O: OpFront>(op: &mut O, _: &ApiCx<'_, 'gc>, value: bool) {
        op.ret_bool(value);
    }
}

/// WebIDL's `unsigned long` (and `unsigned short`, which no value of the
/// DOM's overflows).
impl RetType for u32 {
    const DESC: TypeDesc = TypeDesc::U32;
    type Ret<'gc> = u32;
    pending!(PendingNumber, finish_number);

    fn give<'gc, O: OpFront>(op: &mut O, _: &ApiCx<'_, 'gc>, value: u32) -> Self::Pending<O> {
        op.ret_u32(value)
    }
}

/// `boolean` as an argument: `ToBoolean`, which makes undefined `false`,
/// so an optional one is one whose default is `false` (WebIDL's
/// `optional boolean x = false`).
impl ArgType for bool {
    const DESC: TypeDesc = TypeDesc::Bool;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = bool;
    type Param<'a, 'gc, T: FrontTypes + 'a> = bool;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<bool> {
        Some(front.bool_arg(index))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a bool,
        _: usize,
    ) -> Result<bool, ApiError> {
        Ok(*taken)
    }
}

/// An optional `boolean` with no default (`toggle`'s `force`): none if it
/// is missing or undefined (WebIDL's "not present").
impl ArgType for Option<bool> {
    const DESC: TypeDesc = TypeDesc::OptionalBool;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<bool>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<bool>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<bool>> {
        Some((!front.is_undefined(index)).then(|| front.bool_arg(index)))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<bool>,
        _: usize,
    ) -> Result<Option<bool>, ApiError> {
        Ok(*taken)
    }
}

/// WebIDL's union of dictionary `D` and `boolean` (`(AddEventListenerOptions
/// or boolean)`): an object, null or undefined is the dictionary (WebIDL's
/// union conversion), anything else the `boolean`.
#[derive(Debug, Clone, PartialEq)]
pub enum DictOrBool<D> {
    Dict(D),
    Bool(bool),
}

/// A dictionary of the table (`declare!` implements it): read from
/// argument `index` before the operation.
pub trait Dictionary {
    const NAME: &'static str;
    /// The dictionary as read by a front end `T`: itself, or (one with
    /// members that are the front end's handles) itself of `T`'s types
    /// of them, which `T`'s side in the operation shares.
    type Of<T: FrontTypes>;

    /// Argument `index` as the dictionary (its defaults for null or
    /// undefined); `None` if it threw.
    fn read<F: Front>(front: &mut F, index: usize) -> Option<Self::Of<F>>;
}

impl<D: Dictionary + 'static> ArgType for DictOrBool<D> {
    const DESC: TypeDesc = TypeDesc::DictOrBool(D::NAME);
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = DictOrBool<D::Of<T>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a DictOrBool<D::Of<T>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<DictOrBool<D::Of<F>>> {
        if front.is_dictionary_like(index) {
            D::read(front, index).map(DictOrBool::Dict)
        } else {
            Some(DictOrBool::Bool(front.bool_arg(index)))
        }
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a DictOrBool<D::Of<O>>,
        _: usize,
    ) -> Result<&'a DictOrBool<D::Of<O>>, ApiError> {
        Ok(taken)
    }
}

/// WebIDL's `unsigned short`.
impl RetType for u16 {
    const DESC: TypeDesc = TypeDesc::U16;
    type Ret<'gc> = u16;
    pending!(PendingNumber, finish_number);

    fn give<'gc, O: OpFront>(op: &mut O, _: &ApiCx<'_, 'gc>, value: u16) -> Self::Pending<O> {
        op.ret_u32(value.into())
    }
}

/// WebIDL's `unsigned short` as an argument: `ToUint16`, `ToUint32`'s low
/// bits.
impl ArgType for u16 {
    const DESC: TypeDesc = TypeDesc::U16;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = u16;
    type Param<'a, 'gc, T: FrontTypes + 'a> = u16;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<u16> {
        front
            .u32_arg(index)
            .map(|value| u16::try_from(value & 0xFFFF).expect("the low 16 bits"))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a u16,
        _: usize,
    ) -> Result<u16, ApiError> {
        Ok(*taken)
    }
}

/// WebIDL's `short`.
impl RetType for i16 {
    const DESC: TypeDesc = TypeDesc::I16;
    type Ret<'gc> = i16;
    pending!(PendingNumber, finish_number);

    fn give<'gc, O: OpFront>(op: &mut O, _: &ApiCx<'_, 'gc>, value: i16) -> Self::Pending<O> {
        op.ret_i32(value.into())
    }
}

/// `createNodeIterator`'s and `createTreeWalker`'s `whatToShow`: an
/// `unsigned long` whose default is `0xFFFFFFFF` (`NodeFilter.SHOW_ALL`).
pub struct WhatToShow;

impl ArgType for WhatToShow {
    const DESC: TypeDesc = TypeDesc::U32;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = u32;
    type Param<'a, 'gc, T: FrontTypes + 'a> = u32;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<u32> {
        if front.is_undefined(index) {
            return Some(u32::MAX);
        }
        front.u32_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a u32,
        _: usize,
    ) -> Result<u32, ApiError> {
        Ok(*taken)
    }
}

/// What a `StaticRangeInitArg` is in the operation: its containers found.
pub struct StaticRangeInit<'gc> {
    pub start: (NodeRef<'gc>, u32),
    pub end: (NodeRef<'gc>, u32),
}

/// `StaticRange`'s init, a dictionary with node members the front end
/// converts before the operation: its handles, made the DOM's in it.
pub struct StaticRangeInitArg;

impl ArgType for StaticRangeInitArg {
    const DESC: TypeDesc = TypeDesc::Dictionary("StaticRangeInit");
    type Taken<T: FrontTypes> = [(T::Node, u32); 2];
    type Param<'a, 'gc, T: FrontTypes + 'a> = StaticRangeInit<'gc>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<[(F::Node, u32); 2]> {
        front.static_range_init(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        [start, end]: &'a [(O::Node, u32); 2],
        _: usize,
    ) -> Result<StaticRangeInit<'gc>, ApiError> {
        Ok(StaticRangeInit {
            start: (op.node(cx, &start.0), start.1),
            end: (op.node(cx, &end.0), end.1),
        })
    }
}

/// WebIDL's `long`: `ToInt32`, which makes undefined 0, so an optional
/// one is one whose default is 0 (`optional long timeout = 0`).
impl ArgType for i32 {
    const DESC: TypeDesc = TypeDesc::I32;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = i32;
    type Param<'a, 'gc, T: FrontTypes + 'a> = i32;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<i32> {
        front.i32_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a i32,
        _: usize,
    ) -> Result<i32, ApiError> {
        Ok(*taken)
    }
}

/// WebIDL's `unsigned long`: `ToUint32`, which makes undefined 0.
impl ArgType for u32 {
    const DESC: TypeDesc = TypeDesc::U32;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = u32;
    type Param<'a, 'gc, T: FrontTypes + 'a> = u32;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<u32> {
        front.u32_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a u32,
        _: usize,
    ) -> Result<u32, ApiError> {
        Ok(*taken)
    }
}

/// An optional `unsigned long` with no default (`setRangeText`'s `start`
/// and `end`): none if it is missing or undefined (WebIDL's "not
/// present", which the overload of fewer arguments is).
impl ArgType for Option<u32> {
    const DESC: TypeDesc = TypeDesc::U32;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<u32>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<u32>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<u32>> {
        if front.is_undefined(index) {
            return Some(None);
        }
        front.u32_arg(index).map(Some)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<u32>,
        _: usize,
    ) -> Result<Option<u32>, ApiError> {
        Ok(*taken)
    }
}

/// The `long` of an overload of one argument more (`select.remove()` and
/// `remove(index)`): none if it isn't given, else `ToInt32` (of undefined
/// too, as WebIDL's overload resolution counts the arguments).
impl ArgType for Option<i32> {
    const DESC: TypeDesc = TypeDesc::I32;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<i32>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<i32>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<i32>> {
        if front.arg_count() <= index {
            return Some(None);
        }
        front.i32_arg(index).map(Some)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<i32>,
        _: usize,
    ) -> Result<Option<i32>, ApiError> {
        Ok(*taken)
    }
}

/// An optional `long` defaulting to -1 (`insertRow(index)`'s): missing or
/// undefined is -1, anything else `ToInt32`.
pub struct LongDefaultMinusOne;

impl ArgType for LongDefaultMinusOne {
    const DESC: TypeDesc = TypeDesc::I32;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = i32;
    type Param<'a, 'gc, T: FrontTypes + 'a> = i32;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<i32> {
        if front.is_undefined(index) {
            return Some(-1);
        }
        front.i32_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a i32,
        _: usize,
    ) -> Result<i32, ApiError> {
        Ok(*taken)
    }
}

/// An optional `long` defaulting to 1 (`stepUp(n)`'s): missing or
/// undefined is 1, anything else `ToInt32`.
pub struct LongDefaultOne;

impl ArgType for LongDefaultOne {
    const DESC: TypeDesc = TypeDesc::I32;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = i32;
    type Param<'a, 'gc, T: FrontTypes + 'a> = i32;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<i32> {
        if front.is_undefined(index) {
            return Some(1);
        }
        front.i32_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a i32,
        _: usize,
    ) -> Result<i32, ApiError> {
        Ok(*taken)
    }
}

/// An optional `unsigned short` defaulting to 302 (`Response.redirect()`'s
/// status): missing or undefined is 302, anything else `ToUint16`.
pub struct U16Default302;

impl ArgType for U16Default302 {
    const DESC: TypeDesc = TypeDesc::U16;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = u16;
    type Param<'a, 'gc, T: FrontTypes + 'a> = u16;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<u16> {
        if front.is_undefined(index) {
            return Some(302);
        }
        <u16 as ArgType>::take(front, index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a u16,
        _: usize,
    ) -> Result<u16, ApiError> {
        Ok(*taken)
    }
}

/// WebIDL's `unsigned long?` (`selectionStart`'s): null or undefined is
/// none, anything else `ToUint32`.
pub struct NullableU32;

impl ArgType for NullableU32 {
    const DESC: TypeDesc = TypeDesc::NullableU32;
    type Taken<T: FrontTypes> = Option<u32>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<u32>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<u32>> {
        if front.is_null_or_undefined(index) {
            return Some(None);
        }
        front.u32_arg(index).map(Some)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<u32>,
        _: usize,
    ) -> Result<Option<u32>, ApiError> {
        Ok(*taken)
    }
}

impl RetType for NullableU32 {
    const DESC: TypeDesc = TypeDesc::NullableU32;
    type Ret<'gc> = Option<u32>;
    pending!(PendingNumber, finish_number);

    fn give<'gc, O: OpFront>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: Option<u32>,
    ) -> Self::Pending<O> {
        match value {
            Some(value) => op.ret_u32(value),
            None => {
                op.ret_null();
                None
            }
        }
    }
}

impl RetType for i32 {
    const DESC: TypeDesc = TypeDesc::I32;
    type Ret<'gc> = i32;
    pending!(PendingNumber, finish_number);

    fn give<'gc, O: OpFront>(op: &mut O, _: &ApiCx<'_, 'gc>, value: i32) -> Self::Pending<O> {
        op.ret_i32(value)
    }
}

/// HTML's `TimerHandler` (`(Function or TrustedScript or DOMString)`): a
/// function, or a string the timer runs as a classic script (no Trusted
/// Types yet: any other value converts to the string).
pub struct TimerHandler;

impl ArgType for TimerHandler {
    const DESC: TypeDesc = TypeDesc::Function("TimerHandler");
    type Taken<T: FrontTypes> = Callback<T::Callback>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Callback<T::Callback>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Callback<F::Callback>> {
        front.timer_handler_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Callback<O::Callback>,
        _: usize,
    ) -> Result<Callback<O::Callback>, ApiError> {
        Ok(*taken)
    }
}

/// HTML's `EventHandler`: as an argument, an object (a function, or any
/// object: `[LegacyTreatNonObjectAsNull]`) or null; as a result, the
/// handler's listener, rooted by a getter that calls script (its source
/// compiled first), whose callback is given, or null.
pub struct EventHandler;

impl ArgType for EventHandler {
    const DESC: TypeDesc = TypeDesc::Function("EventHandler");
    type Taken<T: FrontTypes> = Option<Callback<T::Callback>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<Callback<T::Callback>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<Callback<F::Callback>>> {
        Some(front.event_handler_arg(index))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<Callback<O::Callback>>,
        _: usize,
    ) -> Result<Option<Callback<O::Callback>>, ApiError> {
        Ok(*taken)
    }
}

/// An event handler as its getter finds it (`EventHandler`'s result):
/// none (null), its listener, whose callback is the value, or one whose
/// source its engine hasn't compiled yet (a content attribute's), on its
/// target.
pub enum HandlerValue<'gc> {
    None,
    Listener(Gc<'gc, dom::Listener>),
    Uncompiled(TargetRef<'gc>, NameId),
}

/// HTML's "getting the current value of the event handler": the callback
/// its listener holds, given in the operation; an uncompiled one is left
/// for after it, where the front end compiles it (script) and gives what
/// it is then (`Front::finish_handler`).
impl RetType for EventHandler {
    const DESC: TypeDesc = TypeDesc::Function("EventHandler");
    type Ret<'gc> = HandlerValue<'gc>;
    no_prepared!();
    type Pending<F: FrontTypes> = Option<(TargetRoot, NameId)>;

    #[inline(always)]
    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: HandlerValue<'gc>,
    ) -> Option<(TargetRoot, NameId)> {
        match value {
            HandlerValue::None => op.ret_null(),
            HandlerValue::Listener(listener) => op.ret_any(cx, cx.callback_edge(listener)),
            HandlerValue::Uncompiled(target, event_type) => {
                return Some((cx.root_target(target), event_type));
            }
        }
        None
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, pending: Option<(TargetRoot, NameId)>) {
        if let Some((target, event_type)) = pending {
            front.finish_handler(&target, event_type);
        }
    }
}

/// Intersection Observer's `IntersectionObserverCallback`, as
/// `MutationCallback`.
pub struct IntersectionObserverCallback;

impl ArgType for IntersectionObserverCallback {
    const DESC: TypeDesc = TypeDesc::Function("IntersectionObserverCallback");
    type Taken<T: FrontTypes> = Callback<T::Callback>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Callback<T::Callback>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Callback<F::Callback>> {
        front.function_arg(index, "IntersectionObserverCallback")
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Callback<O::Callback>,
        _: usize,
    ) -> Result<Callback<O::Callback>, ApiError> {
        Ok(*taken)
    }
}

/// An `IntersectionObserverInit` as the front end read it (its `root`
/// kept: whether there is one).
#[derive(Debug, Clone, PartialEq)]
pub struct IntersectionInit {
    pub root_margin: String,
    pub scroll_margin: String,
    pub thresholds: Vec<f64>,
    pub delay: f64,
    pub track_visibility: bool,
}

impl Default for IntersectionInit {
    fn default() -> Self {
        Self {
            root_margin: "0px".to_owned(),
            scroll_margin: "0px".to_owned(),
            thresholds: vec![0.0],
            delay: 0.0,
            track_visibility: false,
        }
    }
}

/// Resize Observer's `ResizeObserverCallback`, as `MutationCallback`.
pub struct ResizeObserverCallback;

impl ArgType for ResizeObserverCallback {
    const DESC: TypeDesc = TypeDesc::Function("ResizeObserverCallback");
    type Taken<T: FrontTypes> = Callback<T::Callback>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Callback<T::Callback>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Callback<F::Callback>> {
        front.function_arg(index, "ResizeObserverCallback")
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Callback<O::Callback>,
        _: usize,
    ) -> Result<Callback<O::Callback>, ApiError> {
        Ok(*taken)
    }
}

/// What an `IntersectionObserverInitArg` is in the operation: its `root`
/// found.
pub struct IntersectionOptions<'gc> {
    pub root: Option<NodeRef<'gc>>,
    pub init: IntersectionInit,
}

/// `IntersectionObserver`'s options, a dictionary with a node member
/// (`root`) the front end converts before the operation: its handle,
/// made the DOM's in it.
pub struct IntersectionObserverInitArg;

impl ArgType for IntersectionObserverInitArg {
    const DESC: TypeDesc = TypeDesc::Dictionary("IntersectionObserverInit");
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = (IntersectionInit, Option<T::Node>);
    type Param<'a, 'gc, T: FrontTypes + 'a> = IntersectionOptions<'gc>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Self::Taken<F>> {
        front.intersection_observer_init(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        (init, root): &'a (IntersectionInit, Option<O::Node>),
        _: usize,
    ) -> Result<IntersectionOptions<'gc>, ApiError> {
        Ok(IntersectionOptions {
            root: root.as_ref().map(|root| op.node(cx, root)),
            init: init.clone(),
        })
    }
}

/// An `IntersectionObserverEntryInit` as the front end read it (but its
/// `target`): the rects `[x, y, width, height]`, doubles as a
/// `DOMRect`'s.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IntersectionEntryInitValues {
    pub time: f64,
    pub root_bounds: Option<[f64; 4]>,
    pub bounding_client_rect: [f64; 4],
    pub intersection_rect: [f64; 4],
    pub is_intersecting: bool,
    pub is_visible: bool,
    pub intersection_ratio: f64,
}

/// What an `IntersectionObserverEntryInitArg` is in the operation: its
/// `target` found (`None`: the node is gone, which a kept wrapper's isn't).
pub struct IntersectionEntryInit<'gc> {
    pub target: Option<NodeRef<'gc>>,
    pub values: IntersectionEntryInitValues,
}

/// `IntersectionObserverEntry`'s init, a dictionary with a node member
/// (`target`), as `IntersectionObserverInitArg`.
pub struct IntersectionObserverEntryInitArg;

impl ArgType for IntersectionObserverEntryInitArg {
    const DESC: TypeDesc = TypeDesc::Dictionary("IntersectionObserverEntryInit");
    type Taken<T: FrontTypes> = (IntersectionEntryInitValues, T::Node);
    type Param<'a, 'gc, T: FrontTypes + 'a> = IntersectionEntryInit<'gc>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Self::Taken<F>> {
        front.intersection_entry_init(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        (values, target): &'a (IntersectionEntryInitValues, O::Node),
        _: usize,
    ) -> Result<IntersectionEntryInit<'gc>, ApiError> {
        Ok(IntersectionEntryInit {
            target: Some(op.node(cx, target)),
            values: *values,
        })
    }
}

/// DOM's `MutationCallback`: a function, kept by the front end
/// (`Front::function_arg`); anything else is a `TypeError`.
pub struct MutationCallback;

impl ArgType for MutationCallback {
    const DESC: TypeDesc = TypeDesc::Function("MutationCallback");
    type Taken<T: FrontTypes> = Callback<T::Callback>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Callback<T::Callback>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Callback<F::Callback>> {
        front.function_arg(index, "MutationCallback")
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Callback<O::Callback>,
        _: usize,
    ) -> Result<Callback<O::Callback>, ApiError> {
        Ok(*taken)
    }
}

/// HTML's `FrameRequestCallback` (`requestAnimationFrame`'s): a function,
/// kept by the front end; anything else a `TypeError`.
pub struct FrameRequestCallback;

impl ArgType for FrameRequestCallback {
    const DESC: TypeDesc = TypeDesc::Function("FrameRequestCallback");
    type Taken<T: FrontTypes> = Callback<T::Callback>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Callback<T::Callback>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Callback<F::Callback>> {
        front.function_arg(index, "FrameRequestCallback")
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Callback<O::Callback>,
        _: usize,
    ) -> Result<Callback<O::Callback>, ApiError> {
        Ok(*taken)
    }
}

macro_rules! callback_functions {
    ($($(#[$meta:meta])* $name:ident;)*) => {$(
        $(#[$meta])*
        pub struct $name;

        impl ArgType for $name {
            const DESC: TypeDesc = TypeDesc::Function(stringify!($name));
            type Taken<T: FrontTypes> = Callback<T::Callback>;
            type Param<'a, 'gc, T: FrontTypes + 'a> = Callback<T::Callback>;

            fn take<F: Front>(front: &mut F, index: usize) -> Option<Callback<F::Callback>> {
                front.function_arg(index, stringify!($name))
            }

            fn param<'a, 'gc, O: OpFront + 'a>(
                _: &mut O,
                _: &ApiCx<'_, 'gc>,
                taken: &'a Callback<O::Callback>,
                _: usize,
            ) -> Result<Callback<O::Callback>, ApiError> {
                Ok(*taken)
            }
        }
    )*};
}

callback_functions! {
    /// `requestIdleCallback`'s: a function, kept by the front end;
    /// anything else a `TypeError`.
    IdleRequestCallback;
    /// Geolocation's success callback: a function, as above.
    PositionCallback;
    /// `requestVideoFrameCallback()`'s: a function, as above.
    VideoFrameRequestCallback;
}

/// Geolocation's `PositionErrorCallback?`, a member's second callback: a
/// function, kept by the front end, or none for null and undefined;
/// anything else a `TypeError`.
pub struct PositionErrorCallback;

impl ArgType for PositionErrorCallback {
    const DESC: TypeDesc = TypeDesc::Function("PositionErrorCallback");
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<Callback<T::Callback>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<Callback<T::Callback>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<Callback<F::Callback>>> {
        front.nullable_function_arg(index, "PositionErrorCallback")
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<Callback<O::Callback>>,
        _: usize,
    ) -> Result<Option<Callback<O::Callback>>, ApiError> {
        Ok(*taken)
    }
}

/// WebIDL's `optional object? = null` that nothing is done with
/// (`Document.evaluate()`'s `inResult`): anything else a `TypeError`.
pub struct UnusedObject;

impl ArgType for UnusedObject {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = ();
    type Param<'a, 'gc, T: FrontTypes + 'a> = ();

    fn take<F: Front>(front: &mut F, index: usize) -> Option<()> {
        front.callback_arg(index, "object").map(|_| ())
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        (): &'a (),
        _: usize,
    ) -> Result<(), ApiError> {
        Ok(())
    }
}

/// Notifications' `NotificationPermissionCallback`, optional, as
/// `PositionErrorCallback`.
pub struct NotificationPermissionCallback;

impl ArgType for NotificationPermissionCallback {
    const DESC: TypeDesc = TypeDesc::Function("NotificationPermissionCallback");
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<Callback<T::Callback>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<Callback<T::Callback>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<Callback<F::Callback>>> {
        front.nullable_function_arg(index, "NotificationPermissionCallback")
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<Callback<O::Callback>>,
        _: usize,
    ) -> Result<Option<Callback<O::Callback>>, ApiError> {
        Ok(*taken)
    }
}

/// An abort reason (`abort(reason)`'s `any`): the value, or a new
/// `AbortError` `DOMException` for undefined (`Front::abort_reason_arg`).
pub struct AbortReason;

impl ArgType for AbortReason {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = AnyArg<T::Any>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = AnyArg<T::Any>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<AnyArg<F::Any>> {
        front.abort_reason_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a AnyArg<O::Any>,
        _: usize,
    ) -> Result<AnyArg<O::Any>, ApiError> {
        Ok(*taken)
    }
}

/// `sequence<AbortSignal>` (`AbortSignal.any()`'s): event targets' wrappers
/// (`Front::objects_arg`), each an abort signal (else a `TypeError`).
pub struct AbortSignals;

impl ArgType for AbortSignals {
    const DESC: TypeDesc = TypeDesc::Sequence("AbortSignal");
    type Taken<T: FrontTypes> = Vec<T::Node>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Vec<Gc<'gc, EventTargetImpl>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Vec<F::Node>> {
        front.objects_arg::<EventTargetImpl>(index, "AbortSignal")
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a Vec<O::Node>,
        index: usize,
    ) -> Result<Vec<Gc<'gc, EventTargetImpl>>, ApiError> {
        taken
            .iter()
            .map(|object| {
                let signal = op.object::<EventTargetImpl>(cx, object);
                if cx.is_abort_signal(signal) {
                    Ok(signal)
                } else {
                    Err(ApiError::type_error(format!(
                        "parameter {}: Failed to convert value to 'AbortSignal'.",
                        index.saturating_add(1)
                    )))
                }
            })
            .collect()
    }
}

/// `sequence<MessagePort>`, optional (`initMessageEvent`'s `ports`): none if
/// missing or undefined; else event targets' wrappers
/// (`Front::objects_arg`), each a message port (else a `TypeError`).
pub struct MessagePorts;

impl ArgType for MessagePorts {
    const DESC: TypeDesc = TypeDesc::Sequence("MessagePort");
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Vec<T::Node>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Vec<Gc<'gc, EventTargetImpl>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Vec<F::Node>> {
        if front.is_undefined(index) {
            return Some(Vec::new());
        }
        front.objects_arg::<EventTargetImpl>(index, "MessagePort")
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a Vec<O::Node>,
        index: usize,
    ) -> Result<Vec<Gc<'gc, EventTargetImpl>>, ApiError> {
        taken
            .iter()
            .map(|object| {
                let port = op.object::<EventTargetImpl>(cx, object);
                if cx.is_message_port(port) {
                    Ok(port)
                } else {
                    Err(ApiError::type_error(format!(
                        "parameter {}: Failed to convert value to 'MessagePort'.",
                        index.saturating_add(1)
                    )))
                }
            })
            .collect()
    }
}

/// WebIDL's `[EnforceRange] unsigned long long` (`AbortSignal.timeout()`'s
/// milliseconds): `ToNumber`, its integer part, from 0 to 2^53 - 1; NaN,
/// the infinities and what is outside a `TypeError`. As a double, which
/// holds each.
pub struct EnforcedU64;

impl ArgType for EnforcedU64 {
    const DESC: TypeDesc = TypeDesc::Double;
    type Taken<T: FrontTypes> = f64;
    type Param<'a, 'gc, T: FrontTypes + 'a> = f64;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<f64> {
        const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
        let value = front.f64_arg(index, false)?;
        if !value.is_finite() {
            front.throw(ApiError::type_error(
                "Value is infinite and cannot be converted to an unsigned long long.",
            ));
            return None;
        }
        let value = value.trunc() + 0.0;
        if !(0.0..=MAX_SAFE_INTEGER).contains(&value) {
            front.throw(ApiError::type_error(
                "Value is outside the 'unsigned long long' value range.",
            ));
            return None;
        }
        Some(value)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a f64,
        _: usize,
    ) -> Result<f64, ApiError> {
        Ok(*taken)
    }
}

impl RetType for EnforcedU64 {
    const DESC: TypeDesc = TypeDesc::Double;
    type Ret<'gc> = f64;
    pending!(PendingNumber, finish_number);

    fn give<'gc, O: OpFront>(op: &mut O, _: &ApiCx<'_, 'gc>, value: f64) -> Self::Pending<O> {
        op.ret_f64(value)
    }
}

/// WebIDL enum `OffscreenRenderingContextId` (`OffscreenCanvas.getContext`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffscreenContextId {
    TwoD,
    BitmapRenderer,
    WebGl(WebGlVersion),
    WebGpu,
}

impl<'gc> Root<'gc> for OffscreenContextId {
    type Rooted = Self;

    fn root(self, _: &ApiCx<'_, 'gc>) -> Self {
        self
    }
}

/// WebIDL `[EnforceRange] unsigned long` dictionary member
/// (`ImageBitmapOptions.resizeWidth` / `resizeHeight`): truncates fractional
/// numbers (so `0.5` becomes `0`, later rejected with `InvalidStateError`) and
/// throws `TypeError` for non-finite or out-of-range values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnforcedU32(pub u32);

impl DictMember for Option<EnforcedU32> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Option<EnforcedU32>>> {
        let Some(value) = front.dict_number(dict, member)? else {
            return Some(None);
        };
        if !value.is_finite() {
            front.throw(ApiError::type_error(format!(
                "Value is infinite and cannot be converted to an unsigned long for '{member}'."
            )));
            return None;
        }
        let value = value.trunc() + 0.0;
        if !(0.0..=f64::from(u32::MAX)).contains(&value) {
            front.throw(ApiError::type_error(format!(
                "Value is outside the 'unsigned long' value range for '{member}'."
            )));
            return None;
        }
        Some(Some(Some(EnforcedU32(saturated_cast(value)))))
    }
}

/// WebIDL's `OffscreenRenderingContextId` argument: throws `TypeError` for any
/// unknown string before `OffscreenCanvas.getContext` steps run.
pub struct OffscreenRenderingContextId;

impl ArgType for OffscreenRenderingContextId {
    const DESC: TypeDesc = TypeDesc::String;
    type Taken<T: FrontTypes> = T::Str;
    type Param<'a, 'gc, T: FrontTypes + 'a> = OffscreenContextId;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<F::Str> {
        front.string_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a O::Str,
        _: usize,
    ) -> Result<OffscreenContextId, ApiError> {
        match op.str_param(taken) {
            "2d" => Ok(OffscreenContextId::TwoD),
            "bitmaprenderer" => Ok(OffscreenContextId::BitmapRenderer),
            "webgl" => Ok(OffscreenContextId::WebGl(WebGlVersion::One)),
            "webgl2" => Ok(OffscreenContextId::WebGl(WebGlVersion::Two)),
            "webgpu" => Ok(OffscreenContextId::WebGpu),
            other => Err(ApiError::type_error(format!(
                "Failed to execute 'getContext' on 'OffscreenCanvas': The provided value '{other}' is not a valid enum value of type OffscreenRenderingContextId."
            ))),
        }
    }
}

/// `getContext`'s `optional any options = null`: converts to
/// `CanvasContextCreationAttributes` when an object/null/undefined is given,
/// and ignores primitives (`false`, numbers, strings, symbols) without
/// throwing (HTML's 2D offscreen context creation steps).
pub struct OffscreenContextOptions;

impl ArgType for OffscreenContextOptions {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<crate::interfaces::CanvasContextCreationAttributes>;
    type Param<'a, 'gc, T: FrontTypes + 'a> =
        Option<&'a crate::interfaces::CanvasContextCreationAttributes>;

    fn take<F: Front>(
        front: &mut F,
        index: usize,
    ) -> Option<Option<crate::interfaces::CanvasContextCreationAttributes>> {
        if front.is_dictionary_like(index) {
            crate::interfaces::CanvasContextCreationAttributes::read(front, index).map(Some)
        } else {
            Some(None)
        }
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<crate::interfaces::CanvasContextCreationAttributes>,
        _: usize,
    ) -> Result<Option<&'a crate::interfaces::CanvasContextCreationAttributes>, ApiError> {
        Ok(taken.as_ref())
    }
}

/// WebIDL's `ByteString`: a string each of whose characters is a byte
/// (U+0000 to U+00FF); one past it a `TypeError`.
pub struct ByteString;

impl ArgType for ByteString {
    const DESC: TypeDesc = TypeDesc::String;
    type Taken<T: FrontTypes> = T::Str;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a str;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<F::Str> {
        front.string_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a O::Str,
        index: usize,
    ) -> Result<&'a str, ApiError> {
        let string = op.str_param(taken);
        if string.chars().any(|c| u32::from(c) > 0xFF) {
            return Err(ApiError::type_error(format!(
                "parameter {}: Cannot convert to a ByteString because it contains a character outside the range 0-255.",
                index.saturating_add(1)
            )));
        }
        Ok(string)
    }
}

/// `HeadersInit` (`(sequence<sequence<ByteString>> or record<ByteString,
/// ByteString>)`), optional (`new Headers()`'s): none if missing or
/// undefined; else as `Front::byte_string_pairs_arg` takes it.
pub struct HeaderPairs;

impl ArgType for HeaderPairs {
    const DESC: TypeDesc = TypeDesc::StringPairs;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<StringPairsArg>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = StringPairsInit<'a>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<StringPairsArg>> {
        if front.is_undefined(index) {
            return Some(None);
        }
        front.byte_string_pairs_arg(index).map(Some)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<StringPairsArg>,
        _: usize,
    ) -> Result<StringPairsInit<'a>, ApiError> {
        Ok(match taken {
            None => StringPairsInit::Sequences(&[]),
            Some(StringPairsArg::Sequences(items)) => StringPairsInit::Sequences(items),
            Some(StringPairsArg::Record(entries)) => StringPairsInit::Record(entries),
            Some(StringPairsArg::String(string)) => StringPairsInit::String(string),
        })
    }
}

/// `(Request or USVString)` (`RequestInfo`, `fetch()`'s and `new
/// Request()`'s input): a `Request`'s wrapper, or anything else's string.
pub struct RequestInfo;

/// What `RequestInfo` took.
pub enum RequestInfoArg<N, S> {
    Request(N),
    Url(S),
}

/// `RequestInfo` in the operation.
pub enum RequestInput<'a, 'gc> {
    Request(Gc<'gc, dom::Request>),
    Url(&'a str),
}

impl ArgType for RequestInfo {
    const DESC: TypeDesc = TypeDesc::StringOr(&["Request"]);
    type Taken<T: FrontTypes> = RequestInfoArg<T::Node, T::Str>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = RequestInput<'a, 'gc>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<RequestInfoArg<F::Node, F::Str>> {
        match front.object_if::<dom::Request>(index) {
            Some(request) => Some(RequestInfoArg::Request(request)),
            None => front.string_arg(index).map(RequestInfoArg::Url),
        }
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a RequestInfoArg<O::Node, O::Str>,
        _: usize,
    ) -> Result<RequestInput<'a, 'gc>, ApiError> {
        Ok(match taken {
            RequestInfoArg::Request(request) => {
                RequestInput::Request(op.object::<dom::Request>(cx, request))
            }
            RequestInfoArg::Url(url) => RequestInput::Url(op.str_param(url)),
        })
    }
}

/// `SharedWorker`'s constructor `options` argument: WebIDL's
/// `optional (DOMString or WorkerOptions) options = {}`. Null, undefined, and
/// objects convert to `WorkerOptions`; all other values convert to `DOMString`
/// as the worker's name.
pub struct SharedWorkerOptionsArg;

pub enum SharedWorkerOptionsTaken<S> {
    Dict(crate::interfaces::WorkerOptions),
    Name(S),
}

pub enum SharedWorkerOptionsInput<'a> {
    Dict(&'a crate::interfaces::WorkerOptions),
    Name(&'a str),
}

impl ArgType for SharedWorkerOptionsArg {
    const DESC: TypeDesc = TypeDesc::StringOr(&["WorkerOptions"]);
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = SharedWorkerOptionsTaken<T::Str>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = SharedWorkerOptionsInput<'a>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<SharedWorkerOptionsTaken<F::Str>> {
        if front.is_dictionary_like(index) {
            <crate::interfaces::WorkerOptions as Dictionary>::read(front, index)
                .map(SharedWorkerOptionsTaken::Dict)
        } else {
            front.string_arg(index).map(SharedWorkerOptionsTaken::Name)
        }
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a SharedWorkerOptionsTaken<O::Str>,
        _: usize,
    ) -> Result<SharedWorkerOptionsInput<'a>, ApiError> {
        Ok(match taken {
            SharedWorkerOptionsTaken::Dict(dict) => SharedWorkerOptionsInput::Dict(dict),
            SharedWorkerOptionsTaken::Name(name) => {
                SharedWorkerOptionsInput::Name(op.str_param(name))
            }
        })
    }
}

/// `BodyInit?` whose default is null (`new Response(body)`'s): none for
/// null or undefined (`Front::body_arg`).
pub struct NullableBody;

impl ArgType for NullableBody {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<BodyArg<T::Node>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<&'a BodyArg<T::Node>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<BodyArg<F::Node>>> {
        front.body_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<BodyArg<O::Node>>,
        _: usize,
    ) -> Result<Option<&'a BodyArg<O::Node>>, ApiError> {
        Ok(taken.as_ref())
    }
}

/// `RequestInit` argument paired with post-conversion lock/disturbed snapshots
/// of argument 0 (when it is a `Request`) and `init.body` (when it is a
/// `ReadableStream`), so getters inside `init` cannot stale the check.
pub struct FetchRequestInit;

pub struct FetchRequestInitTaken<N> {
    pub init: crate::interfaces::RequestInit<N>,
    pub input_stream: BodyStreamState,
    pub init_stream: BodyStreamState,
}

impl ArgType for FetchRequestInit {
    const DESC: TypeDesc = TypeDesc::Dictionary("RequestInit");
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = FetchRequestInitTaken<T::Node>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a FetchRequestInitTaken<T::Node>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<FetchRequestInitTaken<F::Node>> {
        let init = <crate::interfaces::RequestInit as Dictionary>::read(front, index)?;
        let input_stream = front.inspect_request_body_stream(0);
        let init_stream = match &init.body {
            Some(BodyMember::Body(BodyArg::Stream(stream))) => {
                front.inspect_readable_stream(stream)
            }
            _ => BodyStreamState::Empty,
        };
        Some(FetchRequestInitTaken {
            init,
            input_stream,
            init_stream,
        })
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a FetchRequestInitTaken<O::Node>,
        _: usize,
    ) -> Result<&'a FetchRequestInitTaken<O::Node>, ApiError> {
        Ok(taken)
    }
}

/// `ResponseInit` argument paired with a post-conversion lock/disturbed
/// snapshot of argument 0 when it is a `ReadableStream`.
pub struct FetchResponseInit;

pub struct FetchResponseInitTaken {
    pub init: crate::interfaces::ResponseInit,
    pub body_stream: BodyStreamState,
}

impl ArgType for FetchResponseInit {
    const DESC: TypeDesc = TypeDesc::Dictionary("ResponseInit");
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = FetchResponseInitTaken;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a FetchResponseInitTaken;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<FetchResponseInitTaken> {
        let init = <crate::interfaces::ResponseInit as Dictionary>::read(front, index)?;
        let body_stream = front.inspect_readable_stream_arg(0);
        Some(FetchResponseInitTaken { init, body_stream })
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a FetchResponseInitTaken,
        _: usize,
    ) -> Result<&'a FetchResponseInitTaken, ApiError> {
        Ok(taken)
    }
}

/// `(Document or XMLHttpRequestBodyInit)?` whose default is null
/// (`XMLHttpRequest.send(body)`).
pub struct NullableXhrBody;

impl ArgType for NullableXhrBody {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<XhrBodyArg<T::Node>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<&'a XhrBodyArg<T::Node>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<XhrBodyArg<F::Node>>> {
        front.xhr_body_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<XhrBodyArg<O::Node>>,
        _: usize,
    ) -> Result<Option<&'a XhrBodyArg<O::Node>>, ApiError> {
        Ok(taken.as_ref())
    }
}

/// `Response.json()`'s data: its JSON (`Front::json_arg`).
pub struct JsonData;

impl ArgType for JsonData {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = String;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a str;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<String> {
        front.json_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a String,
        _: usize,
    ) -> Result<&'a str, ApiError> {
        Ok(taken)
    }
}

/// WebIDL's `Promise<any>` of the body mixin's `json()`: a new promise,
/// resolved with the text parsed as JSON, rejected with what parsing threw
/// (`OpFront::ret_resolved_json`); a failure rejects it.
pub struct PromiseOfJson;

impl RetType for PromiseOfJson {
    const DESC: TypeDesc = TypeDesc::Promise("any");
    finished_after!(DomString, finish_resolved_json);
}

impl<F: DictFront> DictHandle<F> for Option<BodyMember<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(front.dict_body(dict, member)?.map(Some))
    }
}

impl DictMember for Option<HeadersMember> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Option<HeadersMember>>> {
        Some(
            front
                .dict_headers(dict, member)?
                .map(|pairs| Some(HeadersMember(pairs))),
        )
    }
}

impl<F: DictFront> DictHandle<F> for Option<SignalMember<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(front.dict_signal(dict, member)?.map(Some))
    }
}

impl DictMember for Option<IsNull> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Option<IsNull>>> {
        Some(
            front
                .dict_is_null(dict, member)?
                .map(|null| Some(IsNull(null))),
        )
    }
}

/// An `AbortSignal` member of a dictionary (`AddEventListenerOptions`'
/// `signal`): kept by the front end (`Front::dict_object`).
/// A member's call run on a front end that runs script (`Front::whole`):
/// the table's, of a member that leaves script to run.
pub trait WholeCall {
    type Out;

    fn run<F: ScriptFront>(self, front: &mut F) -> Self::Out;
}

/// A dictionary's members' reads (the table's: `Dictionary::read` makes
/// one), of a dictionary a front end `T` took: run on a front end that
/// holds its arguments as `T` does (`Front::reading`).
pub trait ReadDict<T: FrontTypes> {
    type Out;

    fn read<F>(self, front: &mut F) -> Self::Out
    where
        F: DictFront<Str = T::Str, Node = T::Node, Dict = T::Dict, Any = T::Any>;
}

/// `dict`'s member `member` read into `out`, if it has one
/// (`Dictionary::read`'s, of each member): `None` if reading it threw.
#[inline(always)]
pub fn read_member<F: DictFront, M: DictMember>(
    front: &mut F,
    dict: &F::Dict,
    member: MemberName,
    out: &mut M,
) -> Option<()> {
    if let Some(value) = M::read(front, dict, member)? {
        *out = value;
    }
    Some(())
}

/// As `read_member`, of a member that is the front end's handle.
#[inline(always)]
pub fn read_handle<F: DictFront, H: DictHandle<F>>(
    front: &mut F,
    dict: &F::Dict,
    member: MemberName,
    out: &mut H,
) -> Option<()> {
    if let Some(value) = H::read(front, dict, member)? {
        *out = value;
    }
    Some(())
}

/// A dictionary member's type that is a front end's handle (an object's
/// wrapper, a value of any type): read from the dictionary before the
/// operation as the front end `F` holds it, which the dictionary is then
/// of (`Dictionary::Of`). The member's function hands it back to the
/// front end in the operation.
pub trait DictHandle<F: DictFront>: Sized {
    /// As `DictMember::read`.
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>>;
}

impl<F: DictFront> DictHandle<F> for Option<SignalObject<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(
            front
                .dict_object::<EventTargetImpl>(dict, member, "AbortSignal")?
                .map(|object| Some(SignalObject(object))),
        )
    }
}

impl<F: DictFront> DictHandle<F> for Option<FormDataObject<F::Node>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(
            front
                .dict_object::<dom::FormData>(dict, member, "FormData")?
                .map(|object| Some(FormDataObject(object))),
        )
    }
}

/// An `any` member: none if it is undefined (missing).
impl<F: DictFront> DictHandle<F> for Option<AnyArg<F::Any>> {
    fn read(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<Self>> {
        Some(front.dict_any(dict, member)?.map(Some))
    }
}

/// WebIDL's variadic `any... arguments`, the last argument: the arguments
/// from its index on, as one array, none if there are none (the table's
/// `name?: Rest`, as it may be missing).
pub struct Rest;

impl ArgType for Rest {
    const DESC: TypeDesc = TypeDesc::Rest;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<T::Rest>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<T::Rest>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<F::Rest>> {
        Some(front.rest_arg(index))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<O::Rest>,
        _: usize,
    ) -> Result<Option<O::Rest>, ApiError> {
        Ok(*taken)
    }
}

/// WebIDL's variadic `DOMString...`, the last argument: each from its
/// index on converted (`ToString`, in order, which may run script), none
/// if there are none (the table's `name?: Strings`).
pub struct Strings;

impl ArgType for Strings {
    const DESC: TypeDesc = TypeDesc::Strings;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Vec<T::Str>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Vec<&'a str>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Vec<F::Str>> {
        (index..front.arg_count())
            .map(|index| front.string_arg(index))
            .collect()
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Vec<O::Str>,
        _: usize,
    ) -> Result<Vec<&'a str>, ApiError> {
        Ok(taken.iter().map(|taken| op.str_param(taken)).collect())
    }
}

/// A `(Node or DOMString)` argument as the front end took it.
pub enum NodeOrStr<N, S> {
    Node(N),
    Str(S),
}

/// A `(Node or DOMString)` argument in the operation.
#[derive(Clone, Copy)]
pub enum NodeOrString<'a, 'gc> {
    Node(NodeRef<'gc>),
    String(&'a str),
}

/// WebIDL's variadic `(Node or DOMString)...`, the last argument: each from
/// its index on, in order (the strings converted as they come), none if
/// there are none (the table's `name?: NodesOrStrings`).
pub struct NodesOrStrings;

impl ArgType for NodesOrStrings {
    const DESC: TypeDesc = TypeDesc::NodesOrStrings;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Vec<NodeOrStr<T::Node, T::Str>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Vec<NodeOrString<'a, 'gc>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Self::Taken<F>> {
        (index..front.arg_count())
            .map(|index| front.node_or_string_arg(index))
            .collect()
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a Self::Taken<O>,
        _: usize,
    ) -> Result<Vec<NodeOrString<'a, 'gc>>, ApiError> {
        Ok(taken
            .iter()
            .map(|taken| match taken {
                NodeOrStr::Node(node) => NodeOrString::Node(op.node(cx, node)),
                NodeOrStr::Str(string) => NodeOrString::String(op.str_param(string)),
            })
            .collect())
    }
}

/// A `(HTMLElement or long)?` argument as the front end took it.
pub enum NodeOrLong<N> {
    Node(N),
    Long(i32),
}

/// A `(HTMLElement or long)?` argument in the operation (`add`'s
/// `before`).
#[derive(Clone, Copy)]
pub enum ElementOrLong<'gc> {
    Element(NodeRef<'gc>),
    Long(i32),
}

/// WebIDL's `(HTMLElement or long)?`: null or undefined is none; a node
/// that isn't an HTML element is `ToNumber` of an object, `NaN`, so 0.
pub struct NullableElementOrLong;

impl ArgType for NullableElementOrLong {
    const DESC: TypeDesc = TypeDesc::NullableUnion(&["HTMLElement", "long"]);
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<NodeOrLong<T::Node>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<ElementOrLong<'gc>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Self::Taken<F>> {
        front.node_or_long_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a Self::Taken<O>,
        _: usize,
    ) -> Result<Option<ElementOrLong<'gc>>, ApiError> {
        Ok(taken.as_ref().map(|taken| match taken {
            NodeOrLong::Node(node) => {
                let node = op.node(cx, node);
                if cx
                    .qualified_name(node)
                    .is_some_and(|name| name.namespace() == dom::names::HTML_NAMESPACE)
                {
                    ElementOrLong::Element(node)
                } else {
                    ElementOrLong::Long(0)
                }
            }
            NodeOrLong::Long(long) => ElementOrLong::Long(*long),
        }))
    }
}

/// WebIDL's `(HTMLOptionElement or HTMLOptGroupElement)` (`add`'s
/// `element`): an option or an optgroup; anything else a `TypeError`.
pub struct OptionOrOptGroup;

const OPTION_OR_OPTGROUP: &str = "(HTMLOptionElement or HTMLOptGroupElement)";

impl ArgType for OptionOrOptGroup {
    const DESC: TypeDesc = TypeDesc::Union(&["HTMLOptionElement", "HTMLOptGroupElement"]);
    type Taken<T: FrontTypes> = T::Node;
    type Param<'a, 'gc, T: FrontTypes + 'a> = NodeRef<'gc>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<F::Node> {
        match front.node_arg(index)? {
            Some(node) => Some(node),
            None => {
                front.throw(ApiError::type_error(format!(
                    "parameter {} is not of type '{OPTION_OR_OPTGROUP}'",
                    index.saturating_add(1)
                )));
                None
            }
        }
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a O::Node,
        index: usize,
    ) -> Result<NodeRef<'gc>, ApiError> {
        let node = op.node(cx, taken);
        if cx.is_option(node) || cx.is_optgroup(node) {
            return Ok(node);
        }
        Err(ApiError::type_error(format!(
            "parameter {} is not of type '{OPTION_OR_OPTGROUP}'",
            index.saturating_add(1)
        )))
    }
}

/// WebIDL's variadic `(Element or Text)...`, the last argument: each from
/// its index on a node (null or undefined a `TypeError`, thrown), each an
/// element or a text (else a `TypeError`), none if there are none (the
/// table's `name?: Slottables`).
pub struct Slottables;

impl ArgType for Slottables {
    const DESC: TypeDesc = TypeDesc::Slottables;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Vec<T::Node>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Vec<NodeRef<'gc>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Vec<F::Node>> {
        (index..front.arg_count())
            .map(|index| match front.node_arg(index)? {
                Some(node) => Some(node),
                None => {
                    front.throw(slottable_error(index));
                    None
                }
            })
            .collect()
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a Vec<O::Node>,
        index: usize,
    ) -> Result<Vec<NodeRef<'gc>>, ApiError> {
        taken
            .iter()
            .zip(index..)
            .map(|(taken, index)| {
                let node = op.node(cx, taken);
                match cx.kind(node) {
                    NodeKind::Element | NodeKind::Text => Ok(node),
                    _ => Err(slottable_error(index)),
                }
            })
            .collect()
    }
}

fn slottable_error(index: usize) -> ApiError {
    ApiError::type_error(format!(
        "parameter {} is not of type '(Element or Text)'",
        index.saturating_add(1)
    ))
}

/// WebIDL's `sequence<unrestricted double>`: as an argument the numbers
/// (`Front::doubles_arg`), as a result a new array of them.
pub struct Doubles;

impl ArgType for Doubles {
    const DESC: TypeDesc = TypeDesc::Doubles;
    type Taken<T: FrontTypes> = Vec<f64>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Vec<f64>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Vec<f64>> {
        front.doubles_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Vec<f64>,
        _: usize,
    ) -> Result<Vec<f64>, ApiError> {
        Ok(taken.clone())
    }
}

impl RetType for Doubles {
    const DESC: TypeDesc = TypeDesc::Doubles;
    finished_after!(Vec<f64>, finish_doubles);
}

/// WebIDL's `FrozenArray<double>` as a result: a new array each time.
pub struct Numbers;

impl RetType for Numbers {
    const DESC: TypeDesc = TypeDesc::Numbers;
    finished_after!(Vec<f64>, finish_numbers);
}

/// WebIDL's `FrozenArray<DOMString>` as a result: a frozen array of the
/// strings, the same while they are (`OpFront::ret_frozen_strings`).
pub struct FrozenStrings;

impl RetType for FrozenStrings {
    const DESC: TypeDesc = TypeDesc::FrozenStrings;
    finished_after!(Vec<DomString>, finish_frozen_strings);
}

/// A name as a result's array has it: one of the names table (a local
/// name), by its number, or text made for it (a qualified name with a
/// prefix).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameOrText {
    Name(NameId),
    Text(String),
}

/// `sequence<DOMString>` of names (`getAttributeNames()`'s): a new array
/// each time, a name of the table given by its number
/// (`Front::finish_names`).
pub struct Names;

impl RetType for Names {
    const DESC: TypeDesc = TypeDesc::Strings;
    finished_after!(Vec<NameOrText>, finish_names);
}

/// As a result: a named properties' supported names (`#[named(names)]`).
impl RetType for Strings {
    const DESC: TypeDesc = TypeDesc::Strings;
    finished_after!(Vec<DomString>, finish_strings);
}

/// WebIDL's `any` as a result: a value the engine keeps for the DOM (a JS
/// edge's), which the member's function gives.
pub struct Any;

impl RetType for Any {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = &'gc JsEdge;
    no_pending!();

    fn give<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, edge: &'gc JsEdge) {
        op.ret_any(cx, edge);
    }
}

/// WebIDL's `Promise<any>` kept as a JS edge (`PromiseRejectionEvent.promise`):
/// read back as-is, with `TypeDesc::Promise("any")` so the JS front end wraps
/// its getter in promise-rejection conversion (WebIDL's promise-typed attribute).
pub struct PromiseEdge;

impl RetType for PromiseEdge {
    const DESC: TypeDesc = TypeDesc::Promise("any");
    type Ret<'gc> = &'gc JsEdge;
    no_pending!();

    fn give<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, edge: &'gc JsEdge) {
        op.ret_any(cx, edge);
    }
}

/// WebIDL's `any` as an argument, its default null (the table's,
/// `initCustomEvent`'s and `initMessageEvent`'s, have that one): kept by
/// the front end (`AnyArg`).
impl ArgType for Any {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = AnyArg<T::Any>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = AnyArg<T::Any>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<AnyArg<F::Any>> {
        Some(front.any_arg(index))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a AnyArg<O::Any>,
        _: usize,
    ) -> Result<AnyArg<O::Any>, ApiError> {
        Ok(*taken)
    }
}

/// WebIDL's `any` whose default is null (`CustomEvent`'s `detail`) as a
/// result: the value of the JS edge the member's function gives, null if
/// it refers to none (the DOM can't read an edge: the engine tells).
pub struct AnyOrNull;

impl RetType for AnyOrNull {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = &'gc JsEdge;
    no_pending!();

    fn give<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, edge: &'gc JsEdge) {
        op.ret_any_or_null(cx, edge);
    }
}

/// WebIDL's `double` (and `DOMHighResTimeStamp`, which is one).
impl RetType for f64 {
    const DESC: TypeDesc = TypeDesc::Double;
    type Ret<'gc> = f64;
    pending!(PendingNumber, finish_number);

    fn give<'gc, O: OpFront>(op: &mut O, _: &ApiCx<'_, 'gc>, value: f64) -> Self::Pending<O> {
        op.ret_f64(value)
    }
}

/// WebIDL's `double` as an argument: a finite number.
impl ArgType for f64 {
    const DESC: TypeDesc = TypeDesc::Double;
    type Taken<T: FrontTypes> = f64;
    type Param<'a, 'gc, T: FrontTypes + 'a> = f64;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<f64> {
        front.f64_arg(index, true)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a f64,
        _: usize,
    ) -> Result<f64, ApiError> {
        Ok(*taken)
    }
}

/// WebIDL's `double?` as a result: a number, or null.
impl RetType for Option<f64> {
    const DESC: TypeDesc = TypeDesc::Double;
    type Ret<'gc> = Option<f64>;
    pending!(PendingNumber, finish_number);

    fn give<'gc, O: OpFront>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: Option<f64>,
    ) -> Self::Pending<O> {
        match value {
            Some(value) => op.ret_f64(value),
            None => {
                op.ret_null();
                None
            }
        }
    }
}

/// WebIDL's `double?` as an argument: null (or undefined) none, else a
/// finite number.
impl ArgType for Option<f64> {
    const DESC: TypeDesc = TypeDesc::Double;
    type Taken<T: FrontTypes> = Option<f64>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<f64>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<f64>> {
        if front.is_null_or_undefined(index) {
            return Some(None);
        }
        front.f64_arg(index, true).map(Some)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<f64>,
        _: usize,
    ) -> Result<Option<f64>, ApiError> {
        Ok(*taken)
    }
}

/// An optional `unrestricted double` with no default (`fillText`'s
/// `maxWidth`): none if missing or undefined, else `ToNumber`.
pub struct OptionalUnrestrictedDouble;

impl ArgType for OptionalUnrestrictedDouble {
    const DESC: TypeDesc = TypeDesc::Double;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<f64>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<f64>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<f64>> {
        if front.is_undefined(index) {
            return Some(None);
        }
        front.f64_arg(index, false).map(Some)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<f64>,
        _: usize,
    ) -> Result<Option<f64>, ApiError> {
        Ok(*taken)
    }
}

/// WebIDL's `unrestricted double`: any number, NaN and the infinities too
/// (a `DOMRect`'s values).
pub struct UnrestrictedDouble;

impl ArgType for UnrestrictedDouble {
    const DESC: TypeDesc = TypeDesc::Double;
    type Taken<T: FrontTypes> = f64;
    type Param<'a, 'gc, T: FrontTypes + 'a> = f64;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<f64> {
        front.f64_arg(index, false)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a f64,
        _: usize,
    ) -> Result<f64, ApiError> {
        Ok(*taken)
    }
}

impl RetType for UnrestrictedDouble {
    const DESC: TypeDesc = TypeDesc::Double;
    type Ret<'gc> = f64;
    pending!(PendingNumber, finish_number);

    fn give<'gc, O: OpFront>(op: &mut O, _: &ApiCx<'_, 'gc>, value: f64) -> Self::Pending<O> {
        op.ret_f64(value)
    }
}

/// WebIDL's `unrestricted float`: any number, rounded to the nearest.
pub struct UnrestrictedFloat;

impl ArgType for UnrestrictedFloat {
    const DESC: TypeDesc = TypeDesc::Double;
    type Taken<T: FrontTypes> = f32;
    type Param<'a, 'gc, T: FrontTypes + 'a> = f32;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<f32> {
        front
            .f64_arg(index, false)
            .map(base::numerics::f32_from_f64)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a f32,
        _: usize,
    ) -> Result<f32, ApiError> {
        Ok(*taken)
    }
}

/// WebIDL's `long long`: one that is too large goes round, and what is no number is 0.
pub struct LongLong;

impl ArgType for LongLong {
    const DESC: TypeDesc = TypeDesc::Double;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = i64;
    type Param<'a, 'gc, T: FrontTypes + 'a> = i64;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<i64> {
        front.f64_arg(index, false).map(to_int64)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a i64,
        _: usize,
    ) -> Result<i64, ApiError> {
        Ok(*taken)
    }
}

/// WebIDL's ConvertToInt to 64 bits with a sign.
fn to_int64(value: f64) -> i64 {
    const ROUND: f64 = 18_446_744_073_709_551_616.0;
    const HALF: f64 = ROUND / 2.0;
    if !value.is_finite() {
        return 0;
    }
    let value = value.trunc() % ROUND;
    let value = if value >= HALF {
        value - ROUND
    } else if value < -HALF {
        value + ROUND
    } else {
        value
    };
    base::numerics::saturated_cast(value)
}

/// `bufferData`'s second argument, by which its overloads differ: `long long` or
/// `AllowSharedBufferSource?`.
pub struct BufferDataOrSize;

/// It as the front end took it: the bytes are read once all arguments are converted.
pub enum BufferDataTaken<A> {
    Size(i64),
    Null,
    Source(A),
}

/// It as the member's function gets it.
pub enum BufferDataSource {
    Size(i64),
    Null,
    Bytes(Vec<u8>),
}

impl ArgType for BufferDataOrSize {
    const DESC: TypeDesc = TypeDesc::Any;
    type Taken<T: FrontTypes> = BufferDataTaken<T::Any>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = BufferDataSource;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<BufferDataTaken<F::Any>> {
        if front.is_null_or_undefined(index) {
            Some(BufferDataTaken::Null)
        } else if front.is_buffer_source(index) {
            let source = AllowSharedBufferSource::take(front, index);
            source.map(BufferDataTaken::Source)
        } else {
            LongLong::take(front, index).map(BufferDataTaken::Size)
        }
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a BufferDataTaken<O::Any>,
        index: usize,
    ) -> Result<BufferDataSource, ApiError> {
        Ok(match taken {
            BufferDataTaken::Size(size) => BufferDataSource::Size(*size),
            BufferDataTaken::Null => BufferDataSource::Null,
            BufferDataTaken::Source(source) => {
                BufferDataSource::Bytes(AllowSharedBufferSource::param(op, cx, source, index)?)
            }
        })
    }
}

/// An `[AllowShared] ArrayBufferView` as the front end took it: its bytes are read, or
/// others written into it, once all arguments are converted.
pub struct ViewTaken<A> {
    pub view: A,
    pub kind: ArrayKind,
    /// How many bytes each of its elements has: a `DataView`'s are bytes.
    pub element: usize,
}

impl<A: Copy> ViewTaken<A> {
    /// Which of its bytes the elements are that `which` are. None if there aren't as many.
    pub fn bytes<O: OpFront<Any = A>>(&self, op: &mut O, which: Slice) -> Option<Range<usize>> {
        which.bytes(self.element, op.view_len(self.view))
    }
}

/// An `[AllowShared] ArrayBufferView` of which a page means a part, which comes with the
/// arguments after it (as [`NumberListPart`]).
pub struct ViewPart;

impl ArgType for ViewPart {
    const DESC: TypeDesc = TypeDesc::ArrayBufferView;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = ViewTaken<T::Any>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a ViewTaken<T::Any>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<ViewTaken<F::Any>> {
        front.view_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a ViewTaken<O::Any>,
        _: usize,
    ) -> Result<&'a ViewTaken<O::Any>, ApiError> {
        Ok(taken)
    }
}

/// `[AllowShared] ArrayBufferView?` of pixels: a [`ViewPart`], or null.
pub struct PixelSource;

impl ArgType for PixelSource {
    const DESC: TypeDesc = TypeDesc::NullableArrayBufferView;
    type Taken<T: FrontTypes> = Option<ViewTaken<T::Any>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<&'a ViewTaken<T::Any>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<ViewTaken<F::Any>>> {
        if front.is_null_or_undefined(index) {
            return Some(None);
        }
        front.view_arg(index).map(Some)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<ViewTaken<O::Any>>,
        _: usize,
    ) -> Result<Option<&'a ViewTaken<O::Any>>, ApiError> {
        Ok(taken.as_ref())
    }
}

/// The same for pixels to be written into it ([`ReadInto`]): all of its bytes.
pub struct PixelDestination;

impl ArgType for PixelDestination {
    const DESC: TypeDesc = TypeDesc::NullableArrayBufferView;
    type Taken<T: FrontTypes> = Option<ViewTaken<T::Any>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<(ArrayKind, Range<usize>)>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<ViewTaken<F::Any>>> {
        PixelSource::take(front, index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<ViewTaken<O::Any>>,
        _: usize,
    ) -> Result<Option<(ArrayKind, Range<usize>)>, ApiError> {
        let taken = taken.as_ref();
        Ok(taken.map(|taken| (taken.kind, 0..op.view_len(taken.view))))
    }
}

/// `undefined`, once what was read is in the array that is the member's argument `ARRAY`.
pub struct ReadInto<const ARRAY: usize>;

impl<const ARRAY: usize> RetType for ReadInto<ARRAY> {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Vec<ReadBack>;
    no_prepared!();
    type Pending<F: FrontTypes> = Vec<ReadBack>;

    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, read: Vec<ReadBack>) -> Vec<ReadBack> {
        read
    }

    fn finish<F: Front>(front: &mut F, read: Vec<ReadBack>) {
        front.finish_read_back(ARRAY, read);
    }
}

/// WebGL's `Float32List`, `Int32List` and `Uint32List`: `([AllowShared] Float32Array or
/// sequence<GLfloat>)`, and the same of `Int32Array` and `GLint`, and of `Uint32Array` and
/// `GLuint`. (The last is had where only a `sequence<GLenum>` is asked for, too: such an
/// array is one, if a slower one.)
pub struct NumberList<T>(PhantomData<T>);

pub type Float32List = NumberList<f32>;
pub type Int32List = NumberList<i32>;
pub type Uint32List = NumberList<u32>;

/// As many as a 4 by 4 matrix has, which a page draws each of its things with, need no
/// allocation.
pub type NumberVec<T> = SmallVec<[T; 16]>;

/// It as the front end took it: an array is read once all arguments are converted.
pub enum NumberListTaken<A, T> {
    Array(A),
    Sequence(NumberVec<T>),
}

impl<A: Copy, N: ListNumber> NumberListTaken<A, N> {
    /// The numbers that `which` are: none if there aren't as many.
    pub fn part<O: OpFront<Any = A>>(&self, op: &mut O, which: Slice) -> NumberVec<N> {
        match self {
            Self::Array(array) => op.copy_number_list(*array, which),
            Self::Sequence(numbers) => which.of(numbers).unwrap_or_default().into(),
        }
    }
}

/// A [`NumberList`] of which a page may mean a part (`srcOffset` and `srcLength`), which
/// comes with the arguments after it: the array may be all the memory of a page's
/// WebAssembly, so that no more is copied than what is meant.
pub struct NumberListPart<T>(PhantomData<T>);

pub type Float32ListPart = NumberListPart<f32>;
pub type Int32ListPart = NumberListPart<i32>;
pub type Uint32ListPart = NumberListPart<u32>;

impl<N: ListNumber> ArgType for NumberListPart<N> {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = NumberListTaken<T::Any, N>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a NumberListTaken<T::Any, N>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<NumberListTaken<F::Any, N>> {
        front.number_list_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a NumberListTaken<O::Any, N>,
        _: usize,
    ) -> Result<&'a NumberListTaken<O::Any, N>, ApiError> {
        Ok(taken)
    }
}

/// What a [`NumberList`] is one of: `f32`, `i32` or `u32`.
pub trait ListNumber: Copy + 'static {
    /// The typed array of them.
    const ARRAY: ListArray;
    /// What JavaScript's `number` is as one.
    fn of_number(number: f64) -> Self;
    fn of_bytes(bytes: [u8; 4]) -> Self;
}

/// The typed arrays that may be a [`NumberList`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListArray {
    Float32,
    Int32,
    Uint32,
}

impl ListNumber for f32 {
    const ARRAY: ListArray = ListArray::Float32;

    fn of_number(number: f64) -> Self {
        base::numerics::f32_from_f64(number)
    }

    fn of_bytes(bytes: [u8; 4]) -> Self {
        Self::from_ne_bytes(bytes)
    }
}

impl ListNumber for i32 {
    const ARRAY: ListArray = ListArray::Int32;

    fn of_number(number: f64) -> Self {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "WebIDL's `long`: what is too large goes round"
        )]
        let number = to_int64(number) as Self;
        number
    }

    fn of_bytes(bytes: [u8; 4]) -> Self {
        Self::from_ne_bytes(bytes)
    }
}

impl ListNumber for u32 {
    const ARRAY: ListArray = ListArray::Uint32;

    fn of_number(number: f64) -> Self {
        i32::of_number(number).cast_unsigned()
    }

    fn of_bytes(bytes: [u8; 4]) -> Self {
        Self::from_ne_bytes(bytes)
    }
}

impl<N: ListNumber> ArgType for NumberList<N> {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = NumberListTaken<T::Any, N>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = NumberVec<N>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<NumberListTaken<F::Any, N>> {
        front.number_list_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a NumberListTaken<O::Any, N>,
        _: usize,
    ) -> Result<NumberVec<N>, ApiError> {
        Ok(match taken {
            NumberListTaken::Array(array) => op.copy_number_list(*array, Slice::ALL),
            NumberListTaken::Sequence(numbers) => numbers.clone(),
        })
    }
}

/// A result that may be null, of a type whose own never is (WebIDL's nullable dictionary
/// or sequence).
pub struct Nullable<R>(PhantomData<R>);

impl<R: RetType> RetType for Nullable<R> {
    const DESC: TypeDesc = R::DESC;
    type Ret<'gc> = Option<R::Ret<'gc>>;
    type Prepared<F: FrontTypes> = R::Prepared<F>;
    type Pending<F: FrontTypes> = Option<R::Pending<F>>;

    #[inline(always)]
    fn prepare<F: Front>(front: &mut F, this: Option<usize>) -> R::Prepared<F> {
        R::prepare(front, this)
    }

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Option<R::Ret<'gc>>,
    ) -> Option<R::Pending<O>> {
        if value.is_none() {
            op.ret_null();
        }
        value.map(|value| R::give(op, cx, value))
    }

    fn finish<F: Front>(front: &mut F, pending: Option<R::Pending<F>>) {
        if let Some(pending) = pending {
            R::finish(front, pending);
        }
    }
}

/// A dictionary member's type: read from the dictionary before the
/// operation (WebIDL's conversion of the member's value).
pub trait DictMember: Sized {
    /// `dict`'s member `member`: `Some(None)` if it is undefined, `None`
    /// if reading it threw.
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Self>>;

    /// The member's value in a dictionary given as a result; none for a
    /// missing one (or one a result doesn't give).
    fn out(&self) -> Option<DictValue> {
        None
    }
}

impl DictMember for bool {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<bool>> {
        front.dict_bool(dict, member)
    }

    fn out(&self) -> Option<DictValue> {
        Some(DictValue::Bool(*self))
    }
}

/// A `boolean` member with no default: none if it is missing.
impl DictMember for Option<bool> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Option<bool>>> {
        Some(front.dict_bool(dict, member)?.map(Some))
    }
}

/// A `DOMString` member.
impl DictMember for String {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<String>> {
        front.dict_string(dict, member)
    }

    fn out(&self) -> Option<DictValue> {
        Some(DictValue::String(self.clone()))
    }
}

/// A non-nullable `DOMString` dictionary member with no default: `None` only
/// when missing or `undefined`; `null` converts to `"null"` via `dict_string`
/// (unlike `Option<String>`, which treats `null` as `None` for `DOMString?`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentString(pub String);

impl DictMember for Option<PresentString> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Option<PresentString>>> {
        Some(
            front
                .dict_string(dict, member)?
                .map(|value| Some(PresentString(value))),
        )
    }
}

/// An `unrestricted double` member with no default: none if it is
/// missing (`DOMMatrix2DInit`'s).
impl DictMember for Option<f64> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Option<f64>>> {
        Some(front.dict_number(dict, member)?.map(Some))
    }

    fn out(&self) -> Option<DictValue> {
        self.map(DictValue::Number)
    }
}

/// A nullable numeric dictionary member distinguishing explicit `null` from
/// `0` (`IDBVersionChangeEventInit.newVersion`).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct NullableNumber(pub Option<f64>);

impl DictMember for Option<NullableNumber> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Option<NullableNumber>>> {
        Some(
            front
                .dict_nullable_number(dict, member)?
                .map(|value| Some(NullableNumber(value))),
        )
    }
}

/// A `double` member: a finite number.
impl DictMember for f64 {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<f64>> {
        let Some(value) = front.dict_number(dict, member)? else {
            return Some(None);
        };
        if !value.is_finite() {
            front.throw(ApiError::type_error(format!(
                "The provided double value for '{member}' is non-finite."
            )));
            return None;
        }
        Some(Some(value))
    }
}

/// A WebIDL `double` member with no default (rejects non-finite numbers,
/// unlike `Option<f64>` which matches `unrestricted double`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FiniteDouble(pub f64);

impl DictMember for Option<FiniteDouble> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Self>> {
        Some(<f64 as DictMember>::read(front, dict, member)?.map(|v| Some(FiniteDouble(v))))
    }
}

/// A WebIDL `float` member: rounded from binary64 to binary32, throwing
/// `TypeError` when the rounded result is non-finite.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WebIdlFloat(pub f32);

impl DictMember for WebIdlFloat {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Self>> {
        let Some(value) = front.dict_number(dict, member)? else {
            return Some(None);
        };
        #[expect(
            clippy::cast_possible_truncation,
            reason = "WebIDL `float` rounds IEEE 754 binary64 to binary32 and rejects non-finite results"
        )]
        let rounded = value as f32;
        if !rounded.is_finite() {
            front.throw(ApiError::type_error(format!(
                "The provided float value for '{member}' is non-finite."
            )));
            return None;
        }
        Some(Some(Self(rounded)))
    }
}

/// WebIDL's conversion of a number to an integer type of `bits` bits
/// (`ToInt32` and its kin): NaN and the infinities 0, else truncated and
/// taken modulo 2^`bits`, `signed` from -2^(`bits` - 1).
pub(crate) fn webidl_integer(value: f64, bits: i32, signed: bool) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    let modulus = 2f64.powi(bits);
    let unsigned = value.trunc().rem_euclid(modulus);
    if signed && unsigned >= modulus / 2.0 {
        unsigned - modulus
    } else {
        unsigned
    }
}

/// `value` as a WebIDL `unsigned long`, converted modulo its size.
pub(crate) fn to_u32(value: f64) -> u32 {
    saturated_cast(webidl_integer(value, 32, false))
}

macro_rules! integer_members {
    ($($ty:ty: $bits:literal, $signed:literal;)*) => {$(
        /// A WebIDL integer member, converted modulo its size.
        impl DictMember for $ty {

            fn read<F: DictFront>(front: &mut F, dict: &F::Dict, member: MemberName) -> Option<Option<$ty>> {
                Some(
                    front
                        .dict_number(dict, member)?
                        .map(|value| saturated_cast(webidl_integer(value, $bits, $signed))),
                )
            }
        }
    )*};
}

// `long`, `short`, `unsigned long`, `unsigned short`: each value in range
// after the modulo, so the cast is exact.
integer_members! {
    i32: 32, true;
    i16: 16, true;
    u32: 32, false;
    u16: 16, false;
}

/// A WebIDL `long` member with no default: `None` when omitted.
impl DictMember for Option<i32> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Self>> {
        Some(<i32 as DictMember>::read(front, dict, member)?.map(Some))
    }
}

/// A `sequence<DOMString>` member with no default: none if it is missing.
/// A `DOMString?` member whose default is null: none if it is undefined
/// (missing) or null.
impl DictMember for Option<String> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Option<String>>> {
        Some(front.dict_nullable_string(dict, member)?.map(Some))
    }
}

impl DictMember for Option<Vec<String>> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Option<Vec<String>>>> {
        Some(front.dict_strings(dict, member)?.map(Some))
    }
}

/// What an interface's objects are, as its members get `this` (Blink's
/// `WrapperTypeInfo`'s C++ class): nodes (`NodeObject`), events
/// (`dom::Event`), or event targets of any type (`TargetObject`).
pub trait ObjectType {
    type Ref<'gc>: Copy + Root<'gc>;

    /// `this`, in the operation, one of `INTERFACES[interface]`'s objects.
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, interface: usize) -> Self::Ref<'gc>;

    /// One as an object of any type.
    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc>;

    /// Argument `index`, an object of interface `interface` (none for null
    /// or undefined), before the operation; `None` if it threw.
    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        let _ = (front, index, interface);
        unreachable!("no argument is of this interface")
    }

    /// An object argument, in the operation.
    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        let _ = (op, cx, taken);
        unreachable!("no argument is of this interface")
    }

    /// Whether an argument's `object` is one of the interface's, where its type is that of
    /// several interfaces.
    #[inline(always)]
    fn is_one<'gc>(cx: &ApiCx<'_, 'gc>, object: Self::Ref<'gc>) -> bool {
        let _ = (cx, object);
        true
    }
}

/// A node interface's objects.
pub struct NodeObject;

impl ObjectType for NodeObject {
    type Ref<'gc> = NodeRef<'gc>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, interface: usize) -> NodeRef<'gc> {
        let node = op
            .this_as::<Node>(cx)
            .expect("the front end's checks: `this` is one of the interface's");
        debug_assert!(accepts_node(cx, interface, node));
        node
    }

    fn object<'gc>(node: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Node(node)
    }
}

impl ObjectType for dom::Event {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event")
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::Event>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::Event>(cx, taken)
    }
}

/// `EventTarget`'s objects: nodes, and what `new EventTarget()` makes.
pub struct TargetObject;

impl ObjectType for TargetObject {
    type Ref<'gc> = TargetRef<'gc>;

    // In each member's call: the receiver's type is told by a few
    // compares, which a call of its own costs more than.
    #[inline(always)]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> TargetRef<'gc> {
        if let Some(node) = op.this_as::<Node>(cx) {
            return TargetRef::Node(node);
        }
        if let Some(window) = op.this_as::<dom::Window>(cx) {
            return TargetRef::Window(window);
        }
        if let Some(global) = op.this_as::<dom::WorkerGlobalScope>(cx) {
            return TargetRef::WorkerGlobal(global);
        }
        TargetRef::EventTarget(
            op.this_as::<EventTargetImpl>(cx)
                .expect("the front end's checks: `this` is an event target"),
        )
    }

    fn object<'gc>(target: Self::Ref<'gc>) -> ObjectRef<'gc> {
        target.into()
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.target_arg(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.target(cx, taken)
    }
}

impl ObjectType for dom::Window {
    type Ref<'gc> = Gc<'gc, dom::Window>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Window>(cx)
            .expect("the front end's checks: `this` is a window")
    }

    fn object<'gc>(window: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Window(window)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::Window>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::Window>(cx, taken)
    }
}

impl ObjectType for dom::WorkerGlobalScope {
    type Ref<'gc> = Gc<'gc, dom::WorkerGlobalScope>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::WorkerGlobalScope>(cx)
            .expect("the front end's checks: `this` is a worker's global")
    }

    fn object<'gc>(global: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::WorkerGlobal(global)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::WorkerGlobalScope>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::WorkerGlobalScope>(cx, taken)
    }
}

/// `ErrorEvent`'s objects: events with an error's data (an event's
/// interface is its data's, `interface_of`).
pub struct ErrorEventObject;

impl ObjectType for ErrorEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.error_event_data(event).is_some(),
            "the front end's checks: `this` is an error event"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `UIEvent`'s objects: events with a UI event's data (a mouse event's
/// too).
pub struct UiEventObject;

impl ObjectType for UiEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.is_ui_event(event),
            "the front end's checks: `this` is a UI event"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `MouseEvent`'s objects: events with a mouse event's data.
pub struct MouseEventObject;

impl ObjectType for MouseEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.mouse_event_data(event).is_some(),
            "the front end's checks: `this` is a mouse event"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `PointerEvent`'s objects: events with a pointer event's data.
pub struct PointerEventObject;

impl ObjectType for PointerEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.pointer_event_data(event).is_some(),
            "the front end's checks: `this` is a pointer event"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `WheelEvent`'s objects: events with a wheel event's data.
pub struct WheelEventObject;

impl ObjectType for WheelEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.wheel_event_data(event).is_some(),
            "the front end's checks: `this` is a wheel event"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `TextEvent`'s objects: events with a text event's data.
pub struct TextEventObject;

impl ObjectType for TextEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.text_event_data(event).is_some(),
            "the front end's checks: `this` is a text event"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `CompositionEvent`'s objects: events with a composition event's data.
pub struct CompositionEventObject;

impl ObjectType for CompositionEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.composition_event_data(event).is_some(),
            "the front end's checks: `this` is a composition event"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `InputEvent`'s objects: events with an input event's data.
pub struct InputEventObject;

impl ObjectType for InputEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.input_event_data(event).is_some(),
            "the front end's checks: `this` is an input event"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `CustomEvent`'s objects: events with a custom event's data.
pub struct CustomEventObject;

impl ObjectType for CustomEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.custom_event_data(event).is_some(),
            "the front end's checks: `this` is a custom event"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// A namespace's (`#[namespace]`): it has no objects of its own, its
/// members are static (no `this`).
pub struct NamespaceObject;

impl ObjectType for NamespaceObject {
    type Ref<'gc> = Gc<'gc, dom::Window>;

    fn this<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        unreachable!("a namespace's members are static")
    }

    fn object<'gc>(window: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Window(window)
    }
}

/// `MediaQueryList`'s objects: event targets with a list's data.
pub struct MediaQueryListObject;

impl ObjectType for MediaQueryListObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let list = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(
            cx.is_media_query_list(list),
            "the front end's checks: `this` is a MediaQueryList"
        );
        list
    }

    fn object<'gc>(list: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(list)
    }
}

/// `MediaQueryListEvent`'s objects: events with its data.
pub struct MediaQueryListEventObject;

impl ObjectType for MediaQueryListEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.media_query_list_event_data(event).is_some(),
            "the front end's checks: `this` is a MediaQueryListEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `TransitionEvent`'s and `AnimationEvent`'s objects: events with their
/// data (`transition` tells which).
pub struct AnimationEventObjectOf<const TRANSITION: bool>;

pub type TransitionEventObject = AnimationEventObjectOf<true>;
pub type AnimationEventObject = AnimationEventObjectOf<false>;

impl<const TRANSITION: bool> ObjectType for AnimationEventObjectOf<TRANSITION> {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.animation_event_data(event)
                .is_some_and(|data| data.transition == TRANSITION),
            "the front end's checks: `this` is a TransitionEvent or an AnimationEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `AnimationPlaybackEvent`'s objects: events with its data.
pub struct AnimationPlaybackEventObject;

impl ObjectType for AnimationPlaybackEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.animation_playback_event_data(event).is_some(),
            "the front end's checks: `this` is an AnimationPlaybackEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `PopStateEvent`'s objects: events with its data.
pub struct PopStateEventObject;

impl ObjectType for PopStateEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.pop_state_event_data(event).is_some(),
            "the front end's checks: `this` is a PopStateEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `FontFaceSetLoadEvent`'s objects: events carrying `FontFaceSetLoadEventData`.
pub struct FontFaceSetLoadEventObject;

impl ObjectType for FontFaceSetLoadEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.font_face_set_load_event_faces(event).is_some(),
            "the front end's checks: `this` is a FontFaceSetLoadEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `CloseEvent`'s objects: events carrying `CloseEventData`.
pub struct CloseEventObject;

impl ObjectType for CloseEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.is_close_event(event),
            "the front end's checks: `this` is a CloseEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `EventSource`'s objects: event targets carrying `EventSourceData`.
pub struct EventSourceObject;

impl ObjectType for EventSourceObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let es = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(
            cx.is_event_source(es),
            "the front end's checks: `this` is an EventSource"
        );
        es
    }

    fn object<'gc>(es: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(es)
    }
}

/// `BroadcastChannel`'s objects: event targets carrying `BroadcastChannelData`.
pub struct BroadcastChannelObject;

impl ObjectType for BroadcastChannelObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let bc = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(
            cx.is_broadcast_channel(bc),
            "the front end's checks: `this` is a BroadcastChannel"
        );
        bc
    }

    fn object<'gc>(bc: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(bc)
    }
}

/// Required `any` serialized via HTML §9.5 `StructuredSerialize` for
/// `BroadcastChannel.prototype.postMessage(message)`.
pub struct BroadcastMessage;

impl ArgType for BroadcastMessage {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = std::sync::Arc<dom::BroadcastMessageData>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a std::sync::Arc<dom::BroadcastMessageData>;

    fn take<F: Front>(
        front: &mut F,
        index: usize,
    ) -> Option<std::sync::Arc<dom::BroadcastMessageData>> {
        front.broadcast_message_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a std::sync::Arc<dom::BroadcastMessageData>,
        _: usize,
    ) -> Result<&'a std::sync::Arc<dom::BroadcastMessageData>, ApiError> {
        Ok(taken)
    }
}

/// `WebSocket`'s objects: event targets carrying `WebSocketData`.
pub struct WebSocketObject;

impl ObjectType for WebSocketObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let ws = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(
            cx.is_websocket(ws),
            "the front end's checks: `this` is a WebSocket"
        );
        ws
    }

    fn object<'gc>(ws: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(ws)
    }
}

/// Optional `(DOMString or sequence<DOMString>) = []` for `new WebSocket()`.
pub struct WebSocketProtocolsArg;

impl ArgType for WebSocketProtocolsArg {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Vec<String>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a [String];

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Vec<String>> {
        front.websocket_protocols_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Vec<String>,
        _: usize,
    ) -> Result<&'a [String], ApiError> {
        Ok(taken.as_slice())
    }
}

/// Required `(BufferSource or Blob or USVString)` for `WebSocket.prototype.send()`.
pub struct WebSocketSendData;

impl ArgType for WebSocketSendData {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = WebSocketSendArg<T::Node>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a WebSocketSendArg<T::Node>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<WebSocketSendArg<F::Node>> {
        front.websocket_send_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a WebSocketSendArg<O::Node>,
        _: usize,
    ) -> Result<&'a WebSocketSendArg<O::Node>, ApiError> {
        Ok(taken)
    }
}

/// Optional `[Clamp] unsigned short` (WebIDL `ConvertToInt` round-ties-to-even
/// clamped to `0..=65535`) for `WebSocket.prototype.close(code, reason)`.
pub struct OptionalClampedU16;

impl ArgType for OptionalClampedU16 {
    const DESC: TypeDesc = TypeDesc::Double;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<u16>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<u16>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<u16>> {
        if front.is_undefined(index) {
            return Some(None);
        }
        let value = front.f64_arg(index, false)?;
        let clamped = if value.is_nan() {
            0.0
        } else {
            value.clamp(0.0, f64::from(u16::MAX)).round_ties_even()
        };
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped and rounded strictly inside 0.0..=65535.0"
        )]
        Some(Some(clamped as u16))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<u16>,
        _: usize,
    ) -> Result<Option<u16>, ApiError> {
        Ok(*taken)
    }
}

/// `FormDataEvent`'s objects: events with its data.
pub struct FormDataEventObject;

impl ObjectType for FormDataEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.form_data_event_data(event).is_some(),
            "the front end's checks: `this` is a FormDataEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `SubmitEvent`'s objects: events with its data.
pub struct SubmitEventObject;

impl ObjectType for SubmitEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.submit_event_data(event).is_some(),
            "the front end's checks: `this` is a SubmitEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `TrackEvent`'s objects: events with its data.
pub struct TrackEventObject;

impl ObjectType for TrackEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.track_event_data(event).is_some(),
            "the front end's checks: `this` is a TrackEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `StorageEvent`'s objects: events with its data.
pub struct StorageEventObject;

impl ObjectType for StorageEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.storage_event_data(event).is_some(),
            "the front end's checks: `this` is a StorageEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `SecurityPolicyViolationEvent`'s objects: events with its data.
pub struct SecurityPolicyViolationEventObject;

impl ObjectType for SecurityPolicyViolationEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.security_policy_violation_event_data(event).is_some(),
            "the front end's checks: `this` is a SecurityPolicyViolationEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `HashChangeEvent`'s objects: events with its data.
pub struct HashChangeEventObject;

impl ObjectType for HashChangeEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.hash_change_event_data(event).is_some(),
            "the front end's checks: `this` is a HashChangeEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `WebGLContextEvent`'s objects: events with its data.
pub struct WebGlContextEventObject;

impl ObjectType for WebGlContextEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.webgl_context_event_message(event).is_some(),
            "the front end's checks: `this` is a WebGLContextEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `MessageEvent`'s objects: events with a message event's data.
pub struct MessageEventObject;

impl ObjectType for MessageEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.message_event_data(event).is_some(),
            "the front end's checks: `this` is a message event"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `Worker`'s objects: event targets with a worker's data.
pub struct WorkerObject;

impl ObjectType for WorkerObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let worker = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(
            cx.is_worker(worker),
            "the front end's checks: `this` is a `Worker`"
        );
        worker
    }

    fn object<'gc>(worker: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(worker)
    }
}

/// `SharedWorker`'s objects: event targets with a shared worker's data.
pub struct SharedWorkerObject;

impl ObjectType for SharedWorkerObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let worker = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(
            cx.is_shared_worker(worker),
            "the front end's checks: `this` is a `SharedWorker`"
        );
        worker
    }

    fn object<'gc>(worker: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(worker)
    }
}

/// `MessagePort`'s objects: event targets with a port's data.
pub struct MessagePortObject;

impl ObjectType for MessagePortObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let port = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(
            cx.is_message_port(port),
            "the front end's checks: `this` is a message port"
        );
        port
    }

    fn object<'gc>(port: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(port)
    }
}

impl ObjectType for dom::MessageChannel {
    type Ref<'gc> = Gc<'gc, dom::MessageChannel>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::MessageChannel>(cx)
            .expect("the front end's checks: `this` is a `MessageChannel`")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::MessageChannel(object)
    }
}

/// `FocusEvent`'s objects: events with a focus event's data.
pub struct FocusEventObject;

impl ObjectType for FocusEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.focus_event_data(event).is_some(),
            "the front end's checks: `this` is a focus event"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `ToggleEvent`'s objects: events carrying `dom::ToggleEventData`.
pub struct ToggleEventObject;

impl ObjectType for ToggleEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.is_toggle_event(event),
            "the front end's checks: `this` is a toggle event"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `KeyboardEvent`'s objects: events with a keyboard event's data.
pub struct KeyboardEventObject;

impl ObjectType for KeyboardEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.keyboard_event_data(event).is_some(),
            "the front end's checks: `this` is a keyboard event"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// `PromiseRejectionEvent`'s objects: events with a rejection's data.
pub struct PromiseRejectionEventObject;

impl ObjectType for PromiseRejectionEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.promise_rejection_data(event).is_some(),
            "the front end's checks: `this` is a rejection's event"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

impl ObjectType for dom::HtmlCollection {
    type Ref<'gc> = Gc<'gc, dom::HtmlCollection>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::HtmlCollection>(cx)
            .expect("the front end's checks: `this` is a collection")
    }

    fn object<'gc>(collection: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::HtmlCollection(collection)
    }
}

/// `HTMLFormControlsCollection`'s objects: forms' `elements`.
pub struct FormControlsCollectionObject;

impl ObjectType for FormControlsCollectionObject {
    type Ref<'gc> = Gc<'gc, dom::HtmlCollection>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let collection = op
            .this_as::<dom::HtmlCollection>(cx)
            .expect("the front end's checks: `this` is a collection");
        debug_assert!(
            cx.is_form_controls_collection(collection),
            "the front end's checks: `this` is a form's elements"
        );
        collection
    }

    fn object<'gc>(collection: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::HtmlCollection(collection)
    }
}

/// `HTMLAllCollection`'s objects: documents' `all`.
pub struct AllCollectionObject;

impl ObjectType for AllCollectionObject {
    type Ref<'gc> = Gc<'gc, dom::HtmlCollection>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let collection = op
            .this_as::<dom::HtmlCollection>(cx)
            .expect("the front end's checks: `this` is a collection");
        debug_assert!(
            cx.is_all_collection(collection),
            "the front end's checks: `this` is a document's all"
        );
        collection
    }

    fn object<'gc>(collection: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::HtmlCollection(collection)
    }
}

/// `(HTMLCollection or Element)?` (`document.all`'s `namedItem`): an
/// element, or a collection of those a name names when there are several.
pub struct HTMLCollectionOrElement;

/// What a member giving an `HTMLCollectionOrElement` gives.
pub enum CollectionOrElement<'gc> {
    Element(NodeRef<'gc>),
    Collection(Gc<'gc, dom::HtmlCollection>),
}

impl RetType for Option<HTMLCollectionOrElement> {
    const DESC: TypeDesc = TypeDesc::NullableUnion(&["HTMLCollection", "Element"]);
    type Ret<'gc> = Option<CollectionOrElement<'gc>>;
    pending!(PendingObject, finish_object);

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Self::Pending<O> {
        match value {
            Some(CollectionOrElement::Element(element)) => {
                op.ret_object(cx, ObjectRef::Node(element))
            }
            Some(CollectionOrElement::Collection(collection)) => {
                op.ret_object(cx, ObjectRef::HtmlCollection(collection))
            }
            None => {
                op.ret_null();
                None
            }
        }
    }
}

/// HTML's `WindowProxy?`: a browsing context's window, of this process or
/// of another (Blink's `DOMWindow`, a `LocalDOMWindow` or a
/// `RemoteDOMWindow`), where a member can give either.
pub struct WindowProxy;

impl RetType for Option<WindowProxy> {
    const DESC: TypeDesc = TypeDesc::NullableNode("Window");
    type Ret<'gc> = Option<dom::DomWindow<'gc>>;
    pending!(PendingObject, finish_object);

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Self::Pending<O> {
        match value {
            Some(window) => op.ret_object(cx, window.into()),
            None => {
                op.ret_null();
                None
            }
        }
    }
}

/// A `MessageEvent`'s `source` (HTML's `MessageEventSource`): an event
/// target of this process (a window, a port), or a window of another.
pub struct MessageEventSource;

/// What a member giving a `MessageEventSource` gives.
pub enum MessageSource<'gc> {
    Target(dom::TargetRef<'gc>),
    Remote(Gc<'gc, dom::RemoteWindow>),
}

impl RetType for Option<MessageEventSource> {
    const DESC: TypeDesc = TypeDesc::NullableNode("EventTarget");
    type Ret<'gc> = Option<MessageSource<'gc>>;
    pending!(PendingObject, finish_object);

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Self::Pending<O> {
        match value {
            Some(MessageSource::Target(target)) => op.ret_object(cx, target.into()),
            Some(MessageSource::Remote(remote)) => op.ret_object(cx, remote.into()),
            None => {
                op.ret_null();
                None
            }
        }
    }
}

/// A message for a window of another process, taken from its poster's
/// queue (`ScriptHost::forward_window_message`): its poster's window (none
/// if that has no browsing context any more) and origin, the window it is
/// for, the origin it is for (none: any), and the message.
pub struct RemoteWindowMessage {
    pub source: Option<Persistent<dom::Window>>,
    pub target: Persistent<dom::RemoteWindow>,
    pub origin: String,
    pub target_origin: Option<String>,
    pub payload: dom::SerializedMessage,
}

/// `HTMLOptionsCollection`'s objects: selects' `options`.
pub struct OptionsCollectionObject;

impl ObjectType for OptionsCollectionObject {
    type Ref<'gc> = Gc<'gc, dom::HtmlCollection>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let collection = op
            .this_as::<dom::HtmlCollection>(cx)
            .expect("the front end's checks: `this` is a collection");
        debug_assert!(
            cx.is_options_collection(collection),
            "the front end's checks: `this` is a select's options"
        );
        collection
    }

    fn object<'gc>(collection: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::HtmlCollection(collection)
    }
}

/// `RadioNodeList`'s objects: a form's elements of a name.
pub struct RadioNodeListObject;

impl ObjectType for RadioNodeListObject {
    type Ref<'gc> = Gc<'gc, dom::NodeList>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let list = op
            .this_as::<dom::NodeList>(cx)
            .expect("the front end's checks: `this` is a list of nodes");
        debug_assert!(
            cx.is_radio_node_list(list),
            "the front end's checks: `this` is a radio node list"
        );
        list
    }

    fn object<'gc>(list: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::NodeList(list)
    }
}

/// WebIDL's `(RadioNodeList or Element)?` as a result (`Option` of it): a
/// form's named getter's, its `elements`' `namedItem`'s.
pub struct RadioNodeListOrElement;

impl RetType for Option<RadioNodeListOrElement> {
    const DESC: TypeDesc = TypeDesc::NullableUnion(&["RadioNodeList", "Element"]);
    type Ret<'gc> = Option<dom::FormItem<'gc>>;
    pending!(PendingObject, finish_object);

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Self::Pending<O> {
        match value {
            Some(dom::FormItem::Element(element)) => op.ret_object(cx, ObjectRef::Node(element)),
            Some(dom::FormItem::List(list)) => op.ret_object(cx, ObjectRef::NodeList(list)),
            None => {
                op.ret_null();
                None
            }
        }
    }
}

impl ObjectType for dom::NodeList {
    type Ref<'gc> = Gc<'gc, dom::NodeList>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::NodeList>(cx)
            .expect("the front end's checks: `this` is a list of nodes")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::NodeList(object)
    }
}

impl ObjectType for dom::DomTokenList {
    type Ref<'gc> = Gc<'gc, dom::DomTokenList>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::DomTokenList>(cx)
            .expect("the front end's checks: `this` is a token list")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::DomTokenList(object)
    }
}

impl ObjectType for dom::NamedNodeMap {
    type Ref<'gc> = Gc<'gc, dom::NamedNodeMap>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::NamedNodeMap>(cx)
            .expect("the front end's checks: `this` is an attributes map")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::NamedNodeMap(object)
    }
}

impl ObjectType for dom::Range {
    type Ref<'gc> = Gc<'gc, dom::Range>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Range>(cx)
            .expect("the front end's checks: `this` is a range")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Range(object)
    }

    /// A range's wrapper: a `StaticRange`'s too, which a member taking a
    /// `Range` turns away (`compareBoundaryPoints`).
    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::Range>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::Range>(cx, taken)
    }
}

impl ObjectType for dom::Selection {
    type Ref<'gc> = Gc<'gc, dom::Selection>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Selection>(cx)
            .expect("the front end's checks: `this` is a selection")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Selection(object)
    }
}

impl ObjectType for dom::NodeIterator {
    type Ref<'gc> = Gc<'gc, dom::NodeIterator>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::NodeIterator>(cx)
            .expect("the front end's checks: `this` is a node iterator")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::NodeIterator(object)
    }
}

impl ObjectType for dom::TreeWalker {
    type Ref<'gc> = Gc<'gc, dom::TreeWalker>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::TreeWalker>(cx)
            .expect("the front end's checks: `this` is a tree walker")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::TreeWalker(object)
    }
}

impl ObjectType for dom::XPathEvaluator {
    type Ref<'gc> = Gc<'gc, dom::XPathEvaluator>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::XPathEvaluator>(cx)
            .expect("the front end's checks: `this` is an `XPathEvaluator`")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::XPathEvaluator(object)
    }
}

impl ObjectType for dom::XPathExpression {
    type Ref<'gc> = Gc<'gc, dom::XPathExpression>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::XPathExpression>(cx)
            .expect("the front end's checks: `this` is an `XPathExpression`")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::XPathExpression(object)
    }
}

impl ObjectType for dom::XPathResult {
    type Ref<'gc> = Gc<'gc, dom::XPathResult>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::XPathResult>(cx)
            .expect("the front end's checks: `this` is an `XPathResult`")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::XPathResult(object)
    }
}

impl ObjectType for dom::DomParser {
    type Ref<'gc> = Gc<'gc, dom::DomParser>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::DomParser>(cx)
            .expect("the front end's checks: `this` is a DOMParser")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::DomParser(object)
    }
}

impl ObjectType for dom::XmlSerializer {
    type Ref<'gc> = Gc<'gc, dom::XmlSerializer>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::XmlSerializer>(cx)
            .expect("the front end's checks: `this` is an XMLSerializer")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::XmlSerializer(object)
    }
}

impl ObjectType for dom::TextDecoder {
    type Ref<'gc> = Gc<'gc, dom::TextDecoder>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::TextDecoder>(cx)
            .expect("the front end's checks: `this` is a TextDecoder")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::TextDecoder(object)
    }
}

impl ObjectType for dom::TextEncoder {
    type Ref<'gc> = Gc<'gc, dom::TextEncoder>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::TextEncoder>(cx)
            .expect("the front end's checks: `this` is a TextEncoder")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::TextEncoder(object)
    }
}

impl ObjectType for dom::DomStringMap {
    type Ref<'gc> = Gc<'gc, dom::DomStringMap>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::DomStringMap>(cx)
            .expect("the front end's checks: `this` is a dataset")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::DomStringMap(object)
    }
}

impl ObjectType for dom::ValidityState {
    type Ref<'gc> = Gc<'gc, dom::ValidityState>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::ValidityState>(cx)
            .expect("the front end's checks: `this` is a ValidityState")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::ValidityState(object)
    }
}

impl ObjectType for dom::PermissionsPolicy {
    type Ref<'gc> = Gc<'gc, dom::PermissionsPolicy>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::PermissionsPolicy>(cx)
            .expect("the front end's checks: `this` is a PermissionsPolicy")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::PermissionsPolicy(object)
    }
}

impl ObjectType for dom::MediaError {
    type Ref<'gc> = Gc<'gc, dom::MediaError>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::MediaError>(cx)
            .expect("the front end's checks: `this` is a MediaError")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::MediaError(object)
    }
}

impl ObjectType for dom::TimeRanges {
    type Ref<'gc> = Gc<'gc, dom::TimeRanges>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::TimeRanges>(cx)
            .expect("the front end's checks: `this` is a TimeRanges")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::TimeRanges(object)
    }
}

impl ObjectType for dom::TextTrackCueList {
    type Ref<'gc> = Gc<'gc, dom::TextTrackCueList>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::TextTrackCueList>(cx)
            .expect("the front end's checks: `this` is a TextTrackCueList")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::TextTrackCueList(object)
    }
}

impl ObjectType for dom::VideoPlaybackQuality {
    type Ref<'gc> = Gc<'gc, dom::VideoPlaybackQuality>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::VideoPlaybackQuality>(cx)
            .expect("the front end's checks: `this` is a VideoPlaybackQuality")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::VideoPlaybackQuality(object)
    }
}

impl ObjectType for dom::CssStyleDeclaration {
    type Ref<'gc> = Gc<'gc, dom::CssStyleDeclaration>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::CssStyleDeclaration>(cx)
            .expect("the front end's checks: `this` is a style declaration")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::CssStyleDeclaration(object)
    }
}

impl ObjectType for dom::MutationObserver {
    type Ref<'gc> = Gc<'gc, dom::MutationObserver>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::MutationObserver>(cx)
            .expect("the front end's checks: `this` is a mutation observer")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::MutationObserver(object)
    }
}

impl ObjectType for dom::IntersectionObserver {
    type Ref<'gc> = Gc<'gc, dom::IntersectionObserver>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::IntersectionObserver>(cx)
            .expect("the front end's checks: `this` is an intersection observer")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::IntersectionObserver(object)
    }
}

impl ObjectType for dom::IntersectionObserverEntry {
    type Ref<'gc> = Gc<'gc, dom::IntersectionObserverEntry>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::IntersectionObserverEntry>(cx)
            .expect("the front end's checks: `this` is an intersection observer entry")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::IntersectionObserverEntry(object)
    }
}

impl ObjectType for dom::ResizeObserver {
    type Ref<'gc> = Gc<'gc, dom::ResizeObserver>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::ResizeObserver>(cx)
            .expect("the front end's checks: `this` is a resize observer")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::ResizeObserver(object)
    }
}

impl ObjectType for dom::ResizeObserverEntry {
    type Ref<'gc> = Gc<'gc, dom::ResizeObserverEntry>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::ResizeObserverEntry>(cx)
            .expect("the front end's checks: `this` is a resize observer entry")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::ResizeObserverEntry(object)
    }
}

impl ObjectType for dom::ResizeObserverSize {
    type Ref<'gc> = Gc<'gc, dom::ResizeObserverSize>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::ResizeObserverSize>(cx)
            .expect("the front end's checks: `this` is a resize observer size")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::ResizeObserverSize(object)
    }
}

impl ObjectType for dom::CanvasRenderingContext2d {
    type Ref<'gc> = Gc<'gc, dom::CanvasRenderingContext2d>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::CanvasRenderingContext2d>(cx)
            .expect("the front end's checks: `this` is a 2D context")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::CanvasRenderingContext2d(object)
    }
}

impl ObjectType for dom::OffscreenCanvasRenderingContext2d {
    type Ref<'gc> = Gc<'gc, dom::OffscreenCanvasRenderingContext2d>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::OffscreenCanvasRenderingContext2d>(cx)
            .expect("the front end's checks: `this` is an offscreen 2D context")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::OffscreenCanvasRenderingContext2d(object)
    }
}

impl ObjectType for dom::ImageBitmap {
    type Ref<'gc> = Gc<'gc, dom::ImageBitmap>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::ImageBitmap>(cx)
            .expect("the front end's checks: `this` is an ImageBitmap")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::ImageBitmap(object)
    }
}

impl ObjectType for dom::ImageBitmapRenderingContext {
    type Ref<'gc> = Gc<'gc, dom::ImageBitmapRenderingContext>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::ImageBitmapRenderingContext>(cx)
            .expect("the front end's checks: `this` is an ImageBitmapRenderingContext")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::ImageBitmapRenderingContext(object)
    }
}

/// HTML's `RenderingContext` (`HTMLCanvasElement.getContext()` return union).
pub struct RenderingContext;

/// Value returned by `HTMLCanvasElement.getContext()`.
pub enum RenderingContextRet<'gc> {
    TwoD(Gc<'gc, dom::CanvasRenderingContext2d>),
    BitmapRenderer(Gc<'gc, dom::ImageBitmapRenderingContext>),
    WebGl(Gc<'gc, dom::WebGlRenderingContext>),
}

impl RetType for Option<RenderingContext> {
    const DESC: TypeDesc = TypeDesc::NullableUnion(&[
        "CanvasRenderingContext2D",
        "ImageBitmapRenderingContext",
        "WebGLRenderingContext",
        "WebGL2RenderingContext",
    ]);
    type Ret<'gc> = Option<RenderingContextRet<'gc>>;
    pending!(PendingObject, finish_object);

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Self::Pending<O> {
        match value {
            Some(RenderingContextRet::TwoD(ctx)) => {
                op.ret_object(cx, ObjectRef::CanvasRenderingContext2d(ctx))
            }
            Some(RenderingContextRet::BitmapRenderer(ctx)) => {
                op.ret_object(cx, ObjectRef::ImageBitmapRenderingContext(ctx))
            }
            Some(RenderingContextRet::WebGl(ctx)) => {
                op.ret_object(cx, ObjectRef::WebGlRenderingContext(ctx))
            }
            None => {
                op.ret_null();
                None
            }
        }
    }
}

/// What `getContext()` gives that may call script: a WebGL context.
impl<'gc> Unroot<'gc, Option<RenderingContextRet<'gc>>>
    for Option<Persistent<dom::WebGlRenderingContext>>
{
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> Option<RenderingContextRet<'gc>> {
        self.map(|context| RenderingContextRet::WebGl(context.get(cx.gc)))
    }
}

/// HTML's `OffscreenRenderingContext` (`OffscreenCanvas.getContext()` return union).
pub struct OffscreenRenderingContext;

/// Value returned by `OffscreenCanvas.getContext()`.
pub enum OffscreenRenderingContextRet<'gc> {
    TwoD(Gc<'gc, dom::OffscreenCanvasRenderingContext2d>),
    BitmapRenderer(Gc<'gc, dom::ImageBitmapRenderingContext>),
    WebGl(Gc<'gc, dom::WebGlRenderingContext>),
}

impl RetType for Option<OffscreenRenderingContext> {
    const DESC: TypeDesc = TypeDesc::NullableUnion(&[
        "OffscreenCanvasRenderingContext2D",
        "ImageBitmapRenderingContext",
        "WebGLRenderingContext",
        "WebGL2RenderingContext",
    ]);
    type Ret<'gc> = Option<OffscreenRenderingContextRet<'gc>>;
    pending!(PendingObject, finish_object);

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Self::Pending<O> {
        match value {
            Some(OffscreenRenderingContextRet::TwoD(ctx)) => {
                op.ret_object(cx, ObjectRef::OffscreenCanvasRenderingContext2d(ctx))
            }
            Some(OffscreenRenderingContextRet::BitmapRenderer(ctx)) => {
                op.ret_object(cx, ObjectRef::ImageBitmapRenderingContext(ctx))
            }
            Some(OffscreenRenderingContextRet::WebGl(ctx)) => {
                op.ret_object(cx, ObjectRef::WebGlRenderingContext(ctx))
            }
            None => {
                op.ret_null();
                None
            }
        }
    }
}

/// What `OffscreenCanvas.getContext()` gives that may call script: a WebGL context.
impl<'gc> Unroot<'gc, Option<OffscreenRenderingContextRet<'gc>>>
    for Option<Persistent<dom::WebGlRenderingContext>>
{
    fn unroot(self, cx: &ApiCx<'_, 'gc>) -> Option<OffscreenRenderingContextRet<'gc>> {
        self.map(|context| OffscreenRenderingContextRet::WebGl(context.get(cx.gc)))
    }
}

/// `(HTMLCanvasElement or OffscreenCanvas)`: the `canvas` of a context that either may have.
pub struct AnyCanvas;

impl RetType for AnyCanvas {
    const DESC: TypeDesc = TypeDesc::Union(&["HTMLCanvasElement", "OffscreenCanvas"]);
    type Ret<'gc> = dom::CanvasHost<'gc>;
    pending!(PendingObject, finish_object);

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Self::Pending<O> {
        let canvas = match value {
            dom::CanvasHost::Html(canvas) => ObjectRef::Node(canvas),
            dom::CanvasHost::Offscreen(canvas) => ObjectRef::EventTarget(canvas),
        };
        op.ret_object(cx, canvas)
    }
}

impl ObjectType for dom::WebGlRenderingContext {
    type Ref<'gc> = Gc<'gc, dom::WebGlRenderingContext>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::WebGlRenderingContext>(cx)
            .expect("the front end's checks: `this` is a WebGL context")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::WebGlRenderingContext(object)
    }
}

impl ObjectType for dom::WebGlObject {
    type Ref<'gc> = Gc<'gc, dom::WebGlObject>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::WebGlObject>(cx)
            .expect("the front end's checks: `this` is a WebGLObject")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::WebGlObject(object)
    }
}

/// The objects of each interface that has [`dom::WebGlObject`] for its type: those of
/// one kind.
macro_rules! webgl_objects {
    ($($(#[$doc:meta])* $name:ident is $kind:ident($of:pat) $(if $is_it:expr)?;)*) => {$(
        $(#[$doc])*
        pub struct $name;

        impl ObjectType for $name {
            type Ref<'gc> = Gc<'gc, dom::WebGlObject>;

            #[inline]
            fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, of: usize) -> Self::Ref<'gc> {
                <dom::WebGlObject as ObjectType>::this(op, cx, of)
            }

            fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
                ObjectRef::WebGlObject(object)
            }

            fn take_arg<F: Front>(
                front: &mut F,
                index: usize,
                interface: &str,
            ) -> Option<Option<F::Node>> {
                front.object_arg::<dom::WebGlObject>(index, interface)
            }

            fn arg<'gc, O: OpFront>(
                op: &mut O,
                cx: &ApiCx<'_, 'gc>,
                taken: &O::Node,
            ) -> Self::Ref<'gc> {
                op.object::<dom::WebGlObject>(cx, taken)
            }

            fn is_one<'gc>(cx: &ApiCx<'_, 'gc>, object: Self::Ref<'gc>) -> bool {
                matches!(cx.webgl_object_kind(object), dom::WebGlObjectKind::$kind($of) $(if $is_it)?)
            }
        }
    )*};
}

webgl_objects! {
    /// `WebGLBuffer`'s.
    WebGlBufferObject is Buffer(_);
    /// `WebGLFramebuffer`'s.
    WebGlFramebufferObject is Framebuffer(_);
    /// `WebGLProgram`'s.
    WebGlProgramObject is Program(_);
    /// `WebGLQuery`'s.
    WebGlQueryObject is Query(_);
    /// `WebGLRenderbuffer`'s.
    WebGlRenderbufferObject is Renderbuffer(_);
    /// `WebGLSampler`'s.
    WebGlSamplerObject is Sampler(_);
    /// `WebGLShader`'s.
    WebGlShaderObject is Shader(_);
    /// `WebGLSync`'s.
    WebGlSyncObject is Sync(_);
    /// `WebGLTexture`'s.
    WebGlTextureObject is Texture(_);
    /// `WebGLTransformFeedback`'s.
    WebGlTransformFeedbackObject is TransformFeedback(_);
    /// `WebGLVertexArrayObject`'s.
    WebGlVertexArrayObject is VertexArray(array) if array.version() == WebGlVersion::Two;
    /// `WebGLVertexArrayObjectOES`'s.
    WebGlVertexArrayObjectOes is VertexArray(array) if array.version() == WebGlVersion::One;
}

impl ObjectType for dom::WebGlExtension {
    type Ref<'gc> = Gc<'gc, dom::WebGlExtension>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, interface: usize) -> Self::Ref<'gc> {
        let extension = op
            .this_as::<dom::WebGlExtension>(cx)
            .expect("the front end's checks: `this` is an extension");
        debug_assert!(webgl_extension_interface(cx.webgl_extension_kind(extension)) == interface);
        extension
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::WebGlExtension(object)
    }
}

/// Which interface has what a page gets as `extension`: it has the same name.
fn webgl_extension_interface(extension: webgl::Extension) -> usize {
    const ALL: &[webgl::Extension] = webgl::Extension::ALL;
    static OF_EACH: [usize; ALL.len()] = {
        let mut of_each = [0; ALL.len()];
        let mut index = 0;
        while index < ALL.len() {
            of_each[ALL[index] as usize] = crate::declare::interface_index(ALL[index].name());
            index += 1;
        }
        of_each
    };
    OF_EACH[extension as usize]
}

/// `getExtension`'s `object?`: of the interface that the extension has.
pub struct AnyWebGlExtension;

impl RetType for Option<AnyWebGlExtension> {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Option<Gc<'gc, dom::WebGlExtension>>;
    pending!(PendingObject, finish_object);

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        extension: Self::Ret<'gc>,
    ) -> Self::Pending<O> {
        match extension {
            Some(extension) => op.ret_object(cx, ObjectRef::WebGlExtension(extension)),
            None => {
                op.ret_null();
                None
            }
        }
    }
}

impl ObjectType for dom::WebGlUniformLocation {
    type Ref<'gc> = Gc<'gc, dom::WebGlUniformLocation>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::WebGlUniformLocation>(cx)
            .expect("the front end's checks: `this` is a `WebGLUniformLocation`")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::WebGlUniformLocation(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::WebGlUniformLocation>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::WebGlUniformLocation>(cx, taken)
    }
}

impl ObjectType for dom::WebGlActiveInfo {
    type Ref<'gc> = Gc<'gc, dom::WebGlActiveInfo>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::WebGlActiveInfo>(cx)
            .expect("the front end's checks: `this` is a `WebGLActiveInfo`")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::WebGlActiveInfo(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::WebGlActiveInfo>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::WebGlActiveInfo>(cx, taken)
    }
}

impl ObjectType for dom::WebGlShaderPrecisionFormat {
    type Ref<'gc> = Gc<'gc, dom::WebGlShaderPrecisionFormat>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::WebGlShaderPrecisionFormat>(cx)
            .expect("the front end's checks: `this` is a `WebGLShaderPrecisionFormat`")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::WebGlShaderPrecisionFormat(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::WebGlShaderPrecisionFormat>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::WebGlShaderPrecisionFormat>(cx, taken)
    }
}

/// What a WebGL context tells of one of its numbers (WebIDL's `any`): each has a type of
/// its own.
pub struct WebGlParameter;

/// What `getParameter` and those like it return.
pub enum WebGlParameterRet<'gc> {
    Value(webgl::Parameter),
    Object(Gc<'gc, dom::WebGlObject>),
}

/// The same out of the DOM's operation, by what the front end has pending of each.
pub enum PendingWebGlParameter<N, S, O> {
    Number(N),
    Text(S),
    Object(O),
    Booleans(Vec<bool>),
    List(Vec<f64>),
    Array(NewTypedArray),
}

impl RetType for WebGlParameter {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = WebGlParameterRet<'gc>;
    no_prepared!();
    type Pending<F: FrontTypes> =
        Option<PendingWebGlParameter<F::PendingNumber, F::PendingString, F::PendingObject>>;

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: WebGlParameterRet<'gc>,
    ) -> Self::Pending<O> {
        use PendingWebGlParameter as Pending;
        use webgl::Parameter;
        let value = match value {
            WebGlParameterRet::Value(value) => value,
            WebGlParameterRet::Object(object) => {
                let object = op.ret_object(cx, ObjectRef::WebGlObject(object));
                return object.map(Pending::Object);
            }
        };
        match value {
            Parameter::None => {
                op.ret_null();
                None
            }
            Parameter::Bool(is) => {
                op.ret_bool(is);
                None
            }
            Parameter::Number(number) => op.ret_i32(number).map(Pending::Number),
            #[expect(clippy::cast_precision_loss, reason = "WebIDL's `long long`")]
            Parameter::Long(number) => op.ret_f64(number as f64).map(Pending::Number),
            Parameter::Enum(number) => op.ret_u32(number).map(Pending::Number),
            Parameter::Float(number) => op.ret_f64(number.into()).map(Pending::Number),
            Parameter::Text(text) => op.ret_fresh_string(text).map(Pending::Text),
            Parameter::Bools(all) => Some(Pending::Booleans(all)),
            #[expect(clippy::cast_precision_loss, reason = "none has more than 32 bits")]
            Parameter::List(all) => Some(Pending::List(
                all.into_iter().map(|one| one as f64).collect(),
            )),
            Parameter::Numbers(all) => Some(Pending::Array(NewTypedArray::Int32(all))),
            Parameter::Enums(all) => Some(Pending::Array(NewTypedArray::Uint32(all))),
            Parameter::Floats(all) => Some(Pending::Array(NewTypedArray::Float32(all))),
        }
    }

    fn finish<F: Front>(front: &mut F, pending: Self::Pending<F>) {
        match pending {
            None => {}
            Some(PendingWebGlParameter::Number(number)) => front.finish_number(number),
            Some(PendingWebGlParameter::Text(text)) => front.finish_string(text),
            Some(PendingWebGlParameter::Object(object)) => front.finish_object(object),
            Some(PendingWebGlParameter::Booleans(all)) => front.finish_booleans(all),
            Some(PendingWebGlParameter::List(all)) => front.finish_doubles(all),
            Some(PendingWebGlParameter::Array(array)) => front.finish_new_typed_array(array),
        }
    }
}

/// The numbers of a new typed array, by the array's type.
#[derive(Debug, Clone, PartialEq)]
pub enum NewTypedArray {
    Float32(Vec<f32>),
    Int32(Vec<i32>),
    Uint32(Vec<u32>),
}

/// Required nullable `ImageBitmap?` (`transferFromImageBitmap(bitmap)`).
pub struct NullableImageBitmap;

impl ArgType for NullableImageBitmap {
    const DESC: TypeDesc = TypeDesc::NullableNode("ImageBitmap");
    type Taken<T: FrontTypes> = Option<T::Node>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<Gc<'gc, dom::ImageBitmap>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<F::Node>> {
        if front.is_null_or_undefined(index) {
            return Some(None);
        }
        if let Some(bitmap) = front.object_if::<dom::ImageBitmap>(index) {
            return Some(Some(bitmap));
        }
        front.throw(ApiError::type_error(format!(
            "parameter {} is not of type 'ImageBitmap'.",
            index.saturating_add(1)
        )));
        None
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a Option<O::Node>,
        _: usize,
    ) -> Result<Option<Gc<'gc, dom::ImageBitmap>>, ApiError> {
        Ok(taken
            .as_ref()
            .map(|node| op.object::<dom::ImageBitmap>(cx, node)))
    }
}

impl ObjectType for dom::CanvasGradient {
    type Ref<'gc> = Gc<'gc, dom::CanvasGradient>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::CanvasGradient>(cx)
            .expect("the front end's checks: `this` is a gradient")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::CanvasGradient(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::CanvasGradient>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::CanvasGradient>(cx, taken)
    }
}

impl ObjectType for dom::CanvasPattern {
    type Ref<'gc> = Gc<'gc, dom::CanvasPattern>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::CanvasPattern>(cx)
            .expect("the front end's checks: `this` is a pattern")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::CanvasPattern(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::CanvasPattern>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::CanvasPattern>(cx, taken)
    }
}

impl ObjectType for dom::ImageData {
    type Ref<'gc> = Gc<'gc, dom::ImageData>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::ImageData>(cx)
            .expect("the front end's checks: `this` is an `ImageData`")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::ImageData(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::ImageData>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::ImageData>(cx, taken)
    }
}

impl ObjectType for dom::SvgAnimatedString {
    type Ref<'gc> = Gc<'gc, dom::SvgAnimatedString>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::SvgAnimatedString>(cx)
            .expect("the front end's checks: `this` is an `SVGAnimatedString`")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::SvgAnimatedString(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::SvgAnimatedString>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::SvgAnimatedString>(cx, taken)
    }
}

impl ObjectType for dom::SvgMatrix {
    type Ref<'gc> = Gc<'gc, dom::SvgMatrix>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::SvgMatrix>(cx)
            .expect("the front end's checks: `this` is an `SVGMatrix`")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::SvgMatrix(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::SvgMatrix>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::SvgMatrix>(cx, taken)
    }
}

impl ObjectType for dom::SvgPoint {
    type Ref<'gc> = Gc<'gc, dom::SvgPoint>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::SvgPoint>(cx)
            .expect("the front end's checks: `this` is an `SVGPoint`")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::SvgPoint(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::SvgPoint>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::SvgPoint>(cx, taken)
    }
}

impl ObjectType for dom::SvgRect {
    type Ref<'gc> = Gc<'gc, dom::SvgRect>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::SvgRect>(cx)
            .expect("the front end's checks: `this` is an `SVGRect`")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::SvgRect(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::SvgRect>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::SvgRect>(cx, taken)
    }
}

impl ObjectType for dom::TextMetrics {
    type Ref<'gc> = Gc<'gc, dom::TextMetrics>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::TextMetrics>(cx)
            .expect("the front end's checks: `this` is a `TextMetrics`")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::TextMetrics(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::TextMetrics>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::TextMetrics>(cx, taken)
    }
}

impl ObjectType for dom::Path2d {
    type Ref<'gc> = Gc<'gc, dom::Path2d>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Path2d>(cx)
            .expect("the front end's checks: `this` is a `Path2D`")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Path2d(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::Path2d>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::Path2d>(cx, taken)
    }
}

impl ObjectType for dom::Blob {
    type Ref<'gc> = Gc<'gc, dom::Blob>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Blob>(cx)
            .expect("the front end's checks: `this` is a blob")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Blob(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::Blob>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::Blob>(cx, taken)
    }
}

/// `ClipboardEvent`'s objects: events with clipboard event data.
pub struct ClipboardEventObject;

impl ObjectType for ClipboardEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.is_clipboard_event(event),
            "the front end's checks: `this` is a ClipboardEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

impl ObjectType for dom::DataTransfer {
    type Ref<'gc> = Gc<'gc, dom::DataTransfer>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::DataTransfer>(cx)
            .expect("the front end's checks: `this` is a DataTransfer")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::DataTransfer(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::DataTransfer>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::DataTransfer>(cx, taken)
    }
}

impl ObjectType for dom::FormData {
    type Ref<'gc> = Gc<'gc, dom::FormData>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::FormData>(cx)
            .expect("the front end's checks: `this` is a FormData")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::FormData(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::FormData>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::FormData>(cx, taken)
    }
}

impl ObjectType for dom::FontFace {
    type Ref<'gc> = Gc<'gc, dom::FontFace>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::FontFace>(cx)
            .expect("the front end's checks: `this` is a FontFace")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::FontFace(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::FontFace>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::FontFace>(cx, taken)
    }
}

/// `FontFace`'s cached `loaded` promise (`Promise<FontFace>`).
pub struct PromiseOfFontFace;

impl RetType for PromiseOfFontFace {
    const DESC: TypeDesc = TypeDesc::Promise("FontFace");
    type Ret<'gc> = Gc<'gc, dom::FontFace>;
    no_prepared!();
    type Pending<F: FrontTypes> = (Persistent<dom::FontFace>, usize);

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        face: Gc<'gc, dom::FontFace>,
    ) -> (Persistent<dom::FontFace>, usize) {
        (
            Persistent::new(cx.gc, face),
            const { crate::declare::interface_index("FontFace") },
        )
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, (face, interface): (Persistent<dom::FontFace>, usize)) {
        front.finish_font_face_promise(face, interface);
    }
}

/// `FontFaceSet`'s `ready` promise (`Promise<FontFaceSet>`).
pub struct PromiseOfFontFaceSet;

impl RetType for PromiseOfFontFaceSet {
    const DESC: TypeDesc = TypeDesc::Promise("FontFaceSet");
    type Ret<'gc> = Gc<'gc, EventTargetImpl>;
    no_prepared!();
    type Pending<F: FrontTypes> = (Persistent<EventTargetImpl>, usize);

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        set: Gc<'gc, EventTargetImpl>,
    ) -> (Persistent<EventTargetImpl>, usize) {
        (
            Persistent::new(cx.gc, set),
            const { crate::declare::interface_index("FontFaceSet") },
        )
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, (set, interface): (Persistent<EventTargetImpl>, usize)) {
        front.finish_font_face_set_ready(set, interface);
    }
}

/// `Promise<sequence<FontFace>>` resolved once every matched face's `loaded`
/// promise fulfills, or rejected with the first face's rejection reason.
pub struct PromiseOfFontFaces;

impl RetType for PromiseOfFontFaces {
    const DESC: TypeDesc = TypeDesc::Promise("any");
    type Ret<'gc> = Vec<Gc<'gc, dom::FontFace>>;
    no_prepared!();
    type Pending<F: FrontTypes> = Vec<(Persistent<dom::FontFace>, usize)>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        faces: Vec<Gc<'gc, dom::FontFace>>,
    ) -> Vec<(Persistent<dom::FontFace>, usize)> {
        let interface = const { crate::declare::interface_index("FontFace") };
        faces
            .into_iter()
            .map(|face| (Persistent::new(cx.gc, face), interface))
            .collect()
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, faces: Vec<(Persistent<dom::FontFace>, usize)>) {
        front.finish_font_faces_load(faces);
    }
}

/// An optional non-nullable interface argument (`optional HTMLFormElement form`):
/// omitted or `undefined` gives `None`; `null` or any wrong type throws
/// `TypeError` (unlike `Option<I>`, which converts `null` to `None`).
pub struct OptionalInterface<I>(PhantomData<I>);

impl<I: Interface + ArgType> ArgType for OptionalInterface<I> {
    const DESC: TypeDesc = TypeDesc::Node(I::NAME);
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<I::Taken<T>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<I::Param<'a, 'gc, T>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Self::Taken<F>> {
        if front.is_undefined(index) {
            return Some(None);
        }
        I::take(front, index).map(Some)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a Self::Taken<O>,
        index: usize,
    ) -> Result<Self::Param<'a, 'gc, O>, ApiError> {
        taken
            .as_ref()
            .map(|value| I::param(op, cx, value, index))
            .transpose()
    }
}

/// One `FormDataEntryValue` (`File` or `USVString`) rooted to cross out of a
/// DOM operation.
pub enum PendingFormDataValue {
    String(DomString),
    File(ObjectRoot, usize),
}

fn root_form_data_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    value: dom::FormDataValue<'gc>,
) -> PendingFormDataValue {
    match value {
        dom::FormDataValue::String(text) => PendingFormDataValue::String(text),
        dom::FormDataValue::File(file) => {
            let object = ObjectRef::Blob(file);
            PendingFormDataValue::File(cx.root_object(object), interface_of(cx, object))
        }
    }
}

/// WebIDL's `FormDataEntryValue?` (`(File or USVString)?`) as a result.
pub struct FormDataEntryValue;

impl RetType for FormDataEntryValue {
    const DESC: TypeDesc = TypeDesc::NullableUnion(&["File", "USVString"]);
    type Ret<'gc> = Option<dom::FormDataValue<'gc>>;
    no_prepared!();
    type Pending<F: FrontTypes> = Option<PendingFormDataValue>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Option<PendingFormDataValue> {
        value.map(|entry| root_form_data_value(cx, entry))
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, pending: Option<PendingFormDataValue>) {
        front.finish_form_data_value(pending);
    }
}

/// WebIDL's `sequence<FormDataEntryValue>` (also used for `FormData`'s pair
/// iterator step `[USVString, FormDataEntryValue]`).
pub struct FormDataEntryValues;

impl RetType for FormDataEntryValues {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Vec<dom::FormDataValue<'gc>>;
    no_prepared!();
    type Pending<F: FrontTypes> = Vec<PendingFormDataValue>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        values: Self::Ret<'gc>,
    ) -> Vec<PendingFormDataValue> {
        values
            .into_iter()
            .map(|entry| root_form_data_value(cx, entry))
            .collect()
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, pending: Vec<PendingFormDataValue>) {
        front.finish_form_data_values(pending);
    }
}

impl ObjectType for dom::MutationRecord {
    type Ref<'gc> = Gc<'gc, dom::MutationRecord>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::MutationRecord>(cx)
            .expect("the front end's checks: `this` is a mutation record")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::MutationRecord(object)
    }
}

impl ObjectType for dom::DomPoint {
    type Ref<'gc> = Gc<'gc, dom::DomPoint>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::DomPoint>(cx)
            .expect("the front end's checks: `this` is a point")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::DomPoint(object)
    }
}

impl ObjectType for dom::DomQuad {
    type Ref<'gc> = Gc<'gc, dom::DomQuad>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::DomQuad>(cx)
            .expect("the front end's checks: `this` is a quad")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::DomQuad(object)
    }
}

impl ObjectType for dom::DomMatrix {
    type Ref<'gc> = Gc<'gc, dom::DomMatrix>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::DomMatrix>(cx)
            .expect("the front end's checks: `this` is a matrix")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::DomMatrix(object)
    }
}

impl ObjectType for dom::DomRect {
    type Ref<'gc> = Gc<'gc, dom::DomRect>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::DomRect>(cx)
            .expect("the front end's checks: `this` is a rect")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::DomRect(object)
    }
}

impl ObjectType for dom::CustomElementRegistry {
    type Ref<'gc> = Gc<'gc, dom::CustomElementRegistry>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::CustomElementRegistry>(cx)
            .expect("the front end's checks: `this` is a registry")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::CustomElementRegistry(object)
    }
}

impl ObjectType for dom::CssStyleSheet {
    type Ref<'gc> = Gc<'gc, dom::CssStyleSheet>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::CssStyleSheet>(cx)
            .expect("the front end's checks: `this` is a sheet")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::CssStyleSheet(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::CssStyleSheet>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::CssStyleSheet>(cx, taken)
    }
}

impl ObjectType for dom::CssRule {
    type Ref<'gc> = Gc<'gc, dom::CssRule>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::CssRule>(cx)
            .expect("the front end's checks: `this` is a rule")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::CssRule(object)
    }
}

impl ObjectType for dom::CssRuleList {
    type Ref<'gc> = Gc<'gc, dom::CssRuleList>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::CssRuleList>(cx)
            .expect("the front end's checks: `this` is a rule list")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::CssRuleList(object)
    }
}

impl ObjectType for dom::MediaList {
    type Ref<'gc> = Gc<'gc, dom::MediaList>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::MediaList>(cx)
            .expect("the front end's checks: `this` is a media list")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::MediaList(object)
    }
}

impl ObjectType for dom::StyleSheetList {
    type Ref<'gc> = Gc<'gc, dom::StyleSheetList>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::StyleSheetList>(cx)
            .expect("the front end's checks: `this` is a sheet list")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::StyleSheetList(object)
    }
}

impl ObjectType for dom::DomImplementation {
    type Ref<'gc> = Gc<'gc, dom::DomImplementation>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::DomImplementation>(cx)
            .expect("the front end's checks: `this` is an implementation")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::DomImplementation(object)
    }
}

impl ObjectType for dom::DomRectList {
    type Ref<'gc> = Gc<'gc, dom::DomRectList>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::DomRectList>(cx)
            .expect("the front end's checks: `this` is a list of rects")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::DomRectList(object)
    }
}

impl ObjectType for dom::CaretPosition {
    type Ref<'gc> = Gc<'gc, dom::CaretPosition>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::CaretPosition>(cx)
            .expect("the front end's checks: `this` is a caret position")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::CaretPosition(object)
    }
}

impl ObjectType for dom::History {
    type Ref<'gc> = Gc<'gc, dom::History>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::History>(cx)
            .expect("the front end's checks: `this` is a history")
    }

    fn object<'gc>(history: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::History(history)
    }
}

impl ObjectType for dom::Url {
    type Ref<'gc> = Gc<'gc, dom::Url>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Url>(cx)
            .expect("the front end's checks: `this` is a URL")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Url(object)
    }
}

impl ObjectType for dom::UrlSearchParams {
    type Ref<'gc> = Gc<'gc, dom::UrlSearchParams>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::UrlSearchParams>(cx)
            .expect("the front end's checks: `this` is a URLSearchParams")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::UrlSearchParams(object)
    }
}

impl ObjectType for dom::Crypto {
    type Ref<'gc> = Gc<'gc, dom::Crypto>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Crypto>(cx)
            .expect("the front end's checks: `this` is a crypto")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Crypto(object)
    }
}

impl ObjectType for dom::SubtleCrypto {
    type Ref<'gc> = Gc<'gc, dom::SubtleCrypto>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::SubtleCrypto>(cx)
            .expect("the front end's checks: `this` is a subtle crypto")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::SubtleCrypto(object)
    }
}

impl ObjectType for dom::CryptoKey {
    type Ref<'gc> = Gc<'gc, dom::CryptoKey>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::CryptoKey>(cx)
            .expect("the front end's checks: `this` is a crypto key")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::CryptoKey(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::CryptoKey>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::CryptoKey>(cx, taken)
    }
}

/// Web Crypto `AlgorithmIdentifier` (`(object or DOMString)`) normalized down
/// to its raw `name` string without case folding.
pub struct CryptoAlgorithmName;

impl ArgType for CryptoAlgorithmName {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = String;
    type Param<'a, 'gc, T: FrontTypes + 'a> = String;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<String> {
        front.crypto_algorithm_name_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a String,
        _: usize,
    ) -> Result<String, ApiError> {
        Ok(taken.clone())
    }
}

/// Web Crypto `sequence<KeyUsage>` converted eagerly during WebIDL argument
/// processing into a compact bitset.
pub struct CryptoKeyUsagesArg;

impl ArgType for CryptoKeyUsagesArg {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = webcrypto::KeyUsages;
    type Param<'a, 'gc, T: FrontTypes + 'a> = webcrypto::KeyUsages;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<webcrypto::KeyUsages> {
        front.crypto_key_usages_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a webcrypto::KeyUsages,
        _: usize,
    ) -> Result<webcrypto::KeyUsages, ApiError> {
        Ok(*taken)
    }
}

/// Intermediate `(BufferSource or JsonWebKey)` captured during `ArgType::take`
/// so buffer copying is deferred to `ArgType::param` after later parameters run.
pub enum TakenCryptoKeyData<A> {
    Buffer(A),
    Jwk(Box<webcrypto::JsonWebKey>),
}

/// Web Crypto encryption/wrapping algorithm parameter (`ALLOW_KW = true` permits
/// `AES-KW` for `wrapKey`/`unwrapKey`).
pub struct CryptoEncryptAlgorithm<const ALLOW_KW: bool>;

impl<const ALLOW_KW: bool> ArgType for CryptoEncryptAlgorithm<ALLOW_KW> {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = Result<webcrypto::EncryptAlgorithm, webcrypto::CryptoError>;
    type Param<'a, 'gc, T: FrontTypes + 'a> =
        Result<webcrypto::EncryptAlgorithm, webcrypto::CryptoError>;

    fn take<F: Front>(
        front: &mut F,
        index: usize,
    ) -> Option<Result<webcrypto::EncryptAlgorithm, webcrypto::CryptoError>> {
        front.crypto_encrypt_algorithm_arg(index, ALLOW_KW)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Result<webcrypto::EncryptAlgorithm, webcrypto::CryptoError>,
        _: usize,
    ) -> Result<Result<webcrypto::EncryptAlgorithm, webcrypto::CryptoError>, ApiError> {
        Ok(taken.clone())
    }
}

/// Type alias for `encrypt` / `decrypt` (excludes `AES-KW`).
pub type CryptoCipherAlgorithm = CryptoEncryptAlgorithm<false>;
/// Type alias for `wrapKey` / `unwrapKey` (includes `AES-KW`).
pub type CryptoWrapAlgorithm = CryptoEncryptAlgorithm<true>;

/// Web Crypto algorithm parameter for `sign` and `verify`.
pub struct CryptoSignAlgorithm;

impl ArgType for CryptoSignAlgorithm {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = Result<webcrypto::SignAlgorithm, webcrypto::CryptoError>;
    type Param<'a, 'gc, T: FrontTypes + 'a> =
        Result<webcrypto::SignAlgorithm, webcrypto::CryptoError>;

    fn take<F: Front>(
        front: &mut F,
        index: usize,
    ) -> Option<Result<webcrypto::SignAlgorithm, webcrypto::CryptoError>> {
        front.crypto_sign_algorithm_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Result<webcrypto::SignAlgorithm, webcrypto::CryptoError>,
        _: usize,
    ) -> Result<Result<webcrypto::SignAlgorithm, webcrypto::CryptoError>, ApiError> {
        Ok(taken.clone())
    }
}

/// Web Crypto algorithm parameter for `generateKey`.
pub struct CryptoGenerateAlgorithm;

impl ArgType for CryptoGenerateAlgorithm {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = Result<webcrypto::GenerateAlgorithm, webcrypto::CryptoError>;
    type Param<'a, 'gc, T: FrontTypes + 'a> =
        Result<webcrypto::GenerateAlgorithm, webcrypto::CryptoError>;

    fn take<F: Front>(
        front: &mut F,
        index: usize,
    ) -> Option<Result<webcrypto::GenerateAlgorithm, webcrypto::CryptoError>> {
        front.crypto_generate_algorithm_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Result<webcrypto::GenerateAlgorithm, webcrypto::CryptoError>,
        _: usize,
    ) -> Result<Result<webcrypto::GenerateAlgorithm, webcrypto::CryptoError>, ApiError> {
        Ok(taken.clone())
    }
}

/// Web Crypto base derivation algorithm parameter for `deriveBits` / `deriveKey`.
pub struct CryptoDeriveAlgorithm;

impl ArgType for CryptoDeriveAlgorithm {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = Result<webcrypto::DeriveAlgorithm, webcrypto::CryptoError>;
    type Param<'a, 'gc, T: FrontTypes + 'a> =
        Result<webcrypto::DeriveAlgorithm, webcrypto::CryptoError>;

    fn take<F: Front>(
        front: &mut F,
        index: usize,
    ) -> Option<Result<webcrypto::DeriveAlgorithm, webcrypto::CryptoError>> {
        front.crypto_derive_algorithm_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Result<webcrypto::DeriveAlgorithm, webcrypto::CryptoError>,
        _: usize,
    ) -> Result<Result<webcrypto::DeriveAlgorithm, webcrypto::CryptoError>, ApiError> {
        Ok(taken.clone())
    }
}

/// Web Crypto `derivedKeyType` parameter for `deriveKey`.
pub struct CryptoDerivedKeyAlgorithm;

impl ArgType for CryptoDerivedKeyAlgorithm {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = Result<webcrypto::DerivedKeyAlgorithm, webcrypto::CryptoError>;
    type Param<'a, 'gc, T: FrontTypes + 'a> =
        Result<webcrypto::DerivedKeyAlgorithm, webcrypto::CryptoError>;

    fn take<F: Front>(
        front: &mut F,
        index: usize,
    ) -> Option<Result<webcrypto::DerivedKeyAlgorithm, webcrypto::CryptoError>> {
        front.crypto_derived_key_algorithm_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Result<webcrypto::DerivedKeyAlgorithm, webcrypto::CryptoError>,
        _: usize,
    ) -> Result<Result<webcrypto::DerivedKeyAlgorithm, webcrypto::CryptoError>, ApiError> {
        Ok(taken.clone())
    }
}

/// Web Crypto import algorithm parameter for `importKey` and `unwrapKey`.
pub struct CryptoImportAlgorithm;

impl ArgType for CryptoImportAlgorithm {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = Result<webcrypto::ImportAlgorithm, webcrypto::CryptoError>;
    type Param<'a, 'gc, T: FrontTypes + 'a> =
        Result<webcrypto::ImportAlgorithm, webcrypto::CryptoError>;

    fn take<F: Front>(
        front: &mut F,
        index: usize,
    ) -> Option<Result<webcrypto::ImportAlgorithm, webcrypto::CryptoError>> {
        front.crypto_import_algorithm_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Result<webcrypto::ImportAlgorithm, webcrypto::CryptoError>,
        _: usize,
    ) -> Result<Result<webcrypto::ImportAlgorithm, webcrypto::CryptoError>, ApiError> {
        Ok(taken.clone())
    }
}

/// Required `(BufferSource or JsonWebKey)` slot for `SubtleCrypto.importKey`.
pub struct CryptoKeyDataArg;

impl ArgType for CryptoKeyDataArg {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = TakenCryptoKeyData<T::Any>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = webcrypto::ImportKeyData;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<TakenCryptoKeyData<F::Any>> {
        front.crypto_key_data_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a TakenCryptoKeyData<O::Any>,
        _: usize,
    ) -> Result<webcrypto::ImportKeyData, ApiError> {
        match taken {
            TakenCryptoKeyData::Buffer(raw) => {
                Ok(webcrypto::ImportKeyData::Bytes(op.copy_buffer_source(*raw)))
            }
            TakenCryptoKeyData::Jwk(jwk) => Ok(webcrypto::ImportKeyData::Jwk(jwk.clone())),
        }
    }
}

/// Optional `[EnforceRange] unsigned long?` (`SubtleCrypto.deriveBits`'s `length`).
pub struct OptionalNullableU32;

impl ArgType for OptionalNullableU32 {
    const DESC: TypeDesc = TypeDesc::NullableU32;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<u32>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<u32>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<u32>> {
        if index >= front.arg_count() || front.is_null_or_undefined(index) {
            return Some(None);
        }
        front.crypto_optional_length_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<u32>,
        _: usize,
    ) -> Result<Option<u32>, ApiError> {
        Ok(*taken)
    }
}

/// Pending `Promise<any>` returned by `SubtleCrypto` operations; reuses the
/// shared pending resolver table via `Front::finish_pending_promise`.
pub struct PendingCryptoPromise;

impl RetType for PendingCryptoPromise {
    const DESC: TypeDesc = TypeDesc::Promise("any");
    type Ret<'gc> = u64;
    no_prepared!();
    type Pending<F: FrontTypes> = u64;

    #[inline(always)]
    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, promise: u64) -> u64 {
        promise
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, promise: u64) {
        front.finish_pending_promise(promise, false);
    }
}

/// Lazily initialized, cached plain JS `CryptoKey.algorithm` object.
pub struct CryptoKeyAlgorithm;

impl RetType for CryptoKeyAlgorithm {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Gc<'gc, dom::CryptoKey>;
    no_prepared!();
    type Pending<F: FrontTypes> = Persistent<dom::CryptoKey>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        key: Gc<'gc, dom::CryptoKey>,
    ) -> Persistent<dom::CryptoKey> {
        Persistent::new(cx.gc, key)
    }

    fn finish<F: Front>(front: &mut F, key: Persistent<dom::CryptoKey>) {
        front.finish_crypto_key_algorithm(key);
    }
}

/// Lazily initialized, cached frozen JS `CryptoKey.usages` array.
pub struct CryptoKeyUsages;

impl RetType for CryptoKeyUsages {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Gc<'gc, dom::CryptoKey>;
    no_prepared!();
    type Pending<F: FrontTypes> = Persistent<dom::CryptoKey>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        key: Gc<'gc, dom::CryptoKey>,
    ) -> Persistent<dom::CryptoKey> {
        Persistent::new(cx.gc, key)
    }

    fn finish<F: Front>(front: &mut F, key: Persistent<dom::CryptoKey>) {
        front.finish_crypto_key_usages(key);
    }
}

impl ObjectType for dom::Navigator {
    type Ref<'gc> = Gc<'gc, dom::Navigator>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Navigator>(cx)
            .expect("the front end's checks: `this` is a navigator")
    }

    fn object<'gc>(navigator: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Navigator(navigator)
    }
}

impl ObjectType for dom::UserActivation {
    type Ref<'gc> = Gc<'gc, dom::UserActivation>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::UserActivation>(cx)
            .expect("the front end's checks: `this` is a user activation")
    }

    fn object<'gc>(activation: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::UserActivation(activation)
    }
}

impl ObjectType for dom::Location {
    type Ref<'gc> = Gc<'gc, dom::Location>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Location>(cx)
            .expect("the front end's checks: `this` is a location")
    }

    fn object<'gc>(location: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Location(location)
    }
}

/// An object interface `I`'s object as a result (`I` or `Option<I>` in the
/// table, `declare!` implements them): given as an object of any type.
pub fn give_object<'gc, I: Interface, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    object: <I::Object as ObjectType>::Ref<'gc>,
) -> Option<O::PendingObject> {
    op.ret_object(cx, <I::Object as ObjectType>::object(object))
}

/// A non-nullable object interface's argument taken: null or undefined is a
/// `TypeError`.
pub fn take_object<I: Interface, F: Front>(front: &mut F, index: usize) -> Option<F::Node> {
    match <I::Object as ObjectType>::take_arg(front, index, I::DESC.name)? {
        Some(object) => Some(object),
        None => {
            front.throw(ApiError::type_error(format!(
                "parameter {} is not of type '{}'",
                index.saturating_add(1),
                I::DESC.name
            )));
            None
        }
    }
}

/// An object argument of interface `I`, in the operation: a `TypeError` if it is one of
/// another interface's of the same type.
#[inline(always)]
pub fn object_param<'gc, I: Interface, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    taken: &O::Node,
    index: usize,
) -> Result<<I::Object as ObjectType>::Ref<'gc>, ApiError> {
    let object = <I::Object as ObjectType>::arg(op, cx, taken);
    if <I::Object as ObjectType>::is_one(cx, object) {
        return Ok(object);
    }
    Err(ApiError::type_error(format!(
        "parameter {} is not of type '{}'.",
        index.saturating_add(1),
        I::DESC.name
    )))
}

/// `createElement`'s local name: a string, and the wrapper of the element's
/// interface its name has made ahead (`Front::prepare_new_element`; with
/// `NewHtmlElement` as the result).
pub struct ElementLocalName;

/// `createElement`'s local name as the front end took it: a name told
/// with no text read, or the string and its number if it is one already.
pub enum ElementNameArg<S> {
    Known(dom::NameId),
    Text(S, Option<dom::NameId>),
}

/// `createElement`'s local name in the operation.
#[derive(Clone, Copy)]
pub enum ElementName<'a> {
    /// A plain name (`is_plain_element_name`): a valid local name,
    /// lowercase, with no hyphen. Its text isn't read.
    Known(dom::NameId),
    /// The text, and its number if it is a name already as it is.
    Text(&'a str, Option<dom::NameId>),
}

/// Whether the fixed name `id` is a plain element name: a valid element
/// local name with no ASCII uppercase letter (an HTML document makes its
/// element by the name as it is) and no hyphen (not a custom element's).
/// False for a name interned at run time. One bit of a table made at the
/// first ask.
#[inline]
pub fn is_plain_element_name(id: dom::NameId) -> bool {
    static PLAIN: std::sync::OnceLock<Box<[u64]>> = std::sync::OnceLock::new();
    let plain = PLAIN.get_or_init(|| {
        fixed_names_bits(|name| {
            crate::names_check::is_valid_element_local_name(name)
                && !name.contains('-')
                && !name.bytes().any(|byte| byte.is_ascii_uppercase())
        })
    });
    usize::try_from(id)
        .ok()
        .and_then(|index| Some(plain.get(index / 64)? >> (index % 64) & 1 != 0))
        .unwrap_or(false)
}

/// What a front end found an attribute's qualified name to be
/// (`Front::look_up_attribute_name`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeLookup {
    /// Its text wasn't read.
    Unread,
    /// No ASCII uppercase letter and no colon in it; its number, if it is
    /// a name at all.
    Lowercase(Option<dom::NameId>),
}

/// An attribute's qualified name as the front end took it.
pub enum AttributeNameArg<S> {
    Known(dom::NameId),
    Lowercase(S, Option<dom::NameId>),
    Text(S),
}

/// An attribute's qualified name in the operation.
#[derive(Clone, Copy)]
pub enum AttributeName<'a> {
    /// A plain name (`is_plain_attribute_name`): a valid attribute local
    /// name with no uppercase letter and no colon. Its text isn't read.
    Known(dom::NameId),
    /// One with no ASCII uppercase letter and no colon (it is itself in
    /// any document, and names no attribute with a prefix), not checked
    /// for validity; its number, if it is a name at all.
    Lowercase(&'a str, Option<dom::NameId>),
    /// Any other, as it was given.
    Text(&'a str),
}

/// Whether the fixed name `id` is a plain attribute name: a valid
/// attribute local name with no ASCII uppercase letter (it is itself in an
/// HTML document and any other) and no colon (it names no attribute with a
/// prefix). False for a name interned at run time. One bit of a table
/// made at the first ask.
#[inline]
pub fn is_plain_attribute_name(id: dom::NameId) -> bool {
    static PLAIN_ATTRIBUTES: std::sync::OnceLock<Box<[u64]>> = std::sync::OnceLock::new();
    let plain = PLAIN_ATTRIBUTES.get_or_init(|| {
        fixed_names_bits(|name| {
            crate::names_check::is_valid_attribute_local_name(name)
                && !name.contains(':')
                && !name.bytes().any(|byte| byte.is_ascii_uppercase())
        })
    });
    usize::try_from(id)
        .ok()
        .and_then(|index| Some(plain.get(index / 64)? >> (index % 64) & 1 != 0))
        .unwrap_or(false)
}

/// A bit for each fixed name, by its number: whether `is` of its text.
fn fixed_names_bits(is: impl Fn(&str) -> bool) -> Box<[u64]> {
    let mut bits = Vec::new();
    let mut id: dom::NameId = 0;
    while let Some(name) = dom::names::fixed_text(id) {
        let index = usize::try_from(id).expect("a fixed number fits a usize");
        if index % 64 == 0 {
            bits.push(0u64);
        }
        if is(name) {
            *bits.last_mut().expect("a word just pushed") |= 1 << (index % 64);
        }
        id = id.checked_add(1).expect("fewer fixed names than numbers");
    }
    bits.into_boxed_slice()
}

/// An attribute's qualified name (`getAttribute`'s, `setAttribute`'s): a
/// `DOMString` the front end may tell with no text read, or look up as it
/// takes it.
pub struct AttributeQualifiedName;

impl ArgType for AttributeQualifiedName {
    const DESC: TypeDesc = TypeDesc::String;
    type Taken<T: FrontTypes> = AttributeNameArg<T::Str>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = AttributeName<'a>;

    #[inline(always)]
    fn take<F: Front>(front: &mut F, index: usize) -> Option<AttributeNameArg<F::Str>> {
        if let Some(id) = front.known_attribute_name(index) {
            return Some(AttributeNameArg::Known(id));
        }
        let name = front.string_arg(index)?;
        Some(match front.look_up_attribute_name(&name) {
            AttributeLookup::Unread => AttributeNameArg::Text(name),
            AttributeLookup::Lowercase(id) => AttributeNameArg::Lowercase(name, id),
        })
    }

    #[inline(always)]
    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a AttributeNameArg<O::Str>,
        _: usize,
    ) -> Result<AttributeName<'a>, ApiError> {
        Ok(match taken {
            AttributeNameArg::Known(id) => AttributeName::Known(*id),
            AttributeNameArg::Lowercase(name, id) => {
                AttributeName::Lowercase(op.str_param(name), *id)
            }
            AttributeNameArg::Text(name) => AttributeName::Text(op.str_param(name)),
        })
    }
}

impl ArgType for ElementLocalName {
    const DESC: TypeDesc = TypeDesc::String;
    /// The name (told with no text read, or the string and its number if
    /// it is one already), and the interface its element will be of in an
    /// HTML document (`Front::known_element_name`,
    /// `Front::foresee_element`).
    type Taken<T: FrontTypes> = (ElementNameArg<T::Str>, usize);
    type Param<'a, 'gc, T: FrontTypes + 'a> = ElementName<'a>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<(ElementNameArg<F::Str>, usize)> {
        if let Some((id, interface)) = front.known_element_name(index) {
            return Some((ElementNameArg::Known(id), interface));
        }
        let name = front.string_arg(index)?;
        let (id, interface) = front.foresee_element(&name);
        Some((ElementNameArg::Text(name, id), interface))
    }

    #[inline(always)]
    fn foreseen_interface<F: FrontTypes>(taken: &(ElementNameArg<F::Str>, usize)) -> Option<usize> {
        Some(taken.1)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a (ElementNameArg<O::Str>, usize),
        _: usize,
    ) -> Result<ElementName<'a>, ApiError> {
        Ok(match &taken.0 {
            ElementNameArg::Known(id) => ElementName::Known(*id),
            ElementNameArg::Text(name, id) => ElementName::Text(op.str_param(name), *id),
        })
    }
}

/// `createElement`'s element, its wrapper made ahead by its local name's
/// argument (`ElementLocalName`), or the custom element to construct.
pub struct NewHtmlElement;

impl RetType for NewHtmlElement {
    const DESC: TypeDesc = TypeDesc::Node("Element");
    type Ret<'gc> = Created<'gc>;
    type Prepared<F: FrontTypes> = F::PreparedNode;
    type Pending<F: FrontTypes> = Option<F::PendingNode>;

    #[inline(always)]
    fn prepare<F: Front>(front: &mut F, foreseen: Option<usize>) -> F::PreparedNode {
        NewElement::<crate::interfaces::HTMLElement>::prepare(front, foreseen)
    }

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Created<'gc>,
    ) -> Option<O::PendingNode> {
        NewElement::<crate::interfaces::HTMLElement>::give(op, cx, value)
    }

    #[inline(always)]
    fn give_prepared<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Created<'gc>,
        prepared: O::PreparedNode,
    ) -> Option<O::PendingNode> {
        NewElement::<crate::interfaces::HTMLElement>::give_prepared(op, cx, value, prepared)
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, pending: Option<F::PendingNode>) {
        if let Some(pending) = pending {
            front.finish_node(pending);
        }
    }
}

/// A new node of the interface `this` is of (`cloneNode`'s copy): its
/// wrapper made ahead of the operation, as `NewObject`'s, of the
/// interface the front end finds `this` to be of
/// (`Front::prepare_node_like_this`); one of another interface after all is
/// given as any node.
pub struct NewNodeLikeThis;

impl RetType for NewNodeLikeThis {
    const DESC: TypeDesc = TypeDesc::Node("Node");
    type Ret<'gc> = NodeRef<'gc>;
    type Prepared<F: FrontTypes> = F::PreparedNode;
    type Pending<F: FrontTypes> = Option<F::PendingNode>;

    #[inline(always)]
    fn prepare<F: Front>(front: &mut F, _: Option<usize>) -> F::PreparedNode {
        front.prepare_node_like_this()
    }

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: NodeRef<'gc>,
    ) -> Option<O::PendingNode> {
        op.ret_node(cx, value)
    }

    #[inline(always)]
    fn give_prepared<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: NodeRef<'gc>,
        prepared: O::PreparedNode,
    ) -> Option<O::PendingNode> {
        op.ret_new_node(cx, value, prepared)
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, pending: Option<F::PendingNode>) {
        if let Some(pending) = pending {
            front.finish_node(pending);
        }
    }
}

/// `createElement`'s and `createElementNS`'s element (`NewObject<Element,
/// L>`'s: its wrapper of interface `L` made ahead), or the custom element
/// to construct after the operation (HTML's "create an element" with a
/// definition and the synchronous custom elements flag).
pub struct NewElement<L>(PhantomData<L>);

/// What a member giving a `NewElement` gives.
pub enum Created<'gc> {
    Element(NodeRef<'gc>),
    Construct {
        definition: Gc<'gc, dom::CustomElementDefinition>,
        document: NodeRef<'gc>,
    },
}

impl<L: Interface> RetType for NewElement<L> {
    const DESC: TypeDesc = TypeDesc::Node("Element");
    type Ret<'gc> = Created<'gc>;
    type Prepared<F: FrontTypes> = F::PreparedNode;
    type Pending<F: FrontTypes> = Option<F::PendingNode>;

    /// A wrapper of the interface an argument foresaw (`createElement`'s
    /// local name), else `L`'s.
    #[inline(always)]
    fn prepare<F: Front>(front: &mut F, foreseen: Option<usize>) -> F::PreparedNode {
        front.prepare_new_node(foreseen.unwrap_or(L::INDEX))
    }

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Created<'gc>,
    ) -> Option<O::PendingNode> {
        Self::give_prepared(op, cx, value, O::PreparedNode::default())
    }

    #[inline(always)]
    fn give_prepared<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Created<'gc>,
        prepared: O::PreparedNode,
    ) -> Option<O::PendingNode> {
        match value {
            Created::Element(element) => op.ret_new_node(cx, element, prepared),
            Created::Construct {
                definition,
                document,
            } => op.ret_construct(cx, definition, document),
        }
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, pending: Option<F::PendingNode>) {
        if let Some(pending) = pending {
            front.finish_node(pending);
        }
    }
}

impl<'gc> From<NodeRef<'gc>> for Created<'gc> {
    fn from(element: NodeRef<'gc>) -> Self {
        Self::Element(element)
    }
}

/// What `HTMLElement`'s constructor makes (`OpFront::construct_html`).
pub enum HtmlConstructed<'gc> {
    New(NodeRef<'gc>),
    Upgrading(NodeRef<'gc>),
}

/// A constructor's function's result, given to the call: an object, the
/// call's new wrapper made its; `HTMLElement`'s element; an `ImageData`
/// with its pixels. What it leaves for after the operation it gives back.
pub trait Constructed<'gc> {
    fn construct<O: OpFront>(self, op: &mut O, cx: &ApiCx<'_, 'gc>) -> ConstructPending;
}

/// What a constructed object leaves for after the operation
/// (`finish_constructed`): for the engine to allocate, or to set.
pub enum ConstructPending {
    None,
    /// A new `ImageData`'s pixels, its array to make of them.
    Pixels(Persistent<dom::ImageData>, Vec<u8>),
    /// An element being upgraded, whose wrapper is the result.
    Upgrading(NodeRoot),
    /// An input `Request` whose body moved to a freshly constructed `Request`
    /// and now needs a disturbed, locked dummy `ReadableStream`.
    DummyRequestBody(Persistent<dom::Request>),
}

/// Result of `new Request(input, init)` carrying the optional source `Request`
/// whose body moved and must receive a dummy disturbed and locked stream.
pub(crate) struct ConstructedRequest<'gc> {
    pub(crate) request: Gc<'gc, dom::Request>,
    pub(crate) moved_input: Option<Gc<'gc, dom::Request>>,
}

impl<'gc> Constructed<'gc> for ConstructedRequest<'gc> {
    fn construct<O: OpFront>(self, op: &mut O, cx: &ApiCx<'_, 'gc>) -> ConstructPending {
        op.construct_object(cx, self.request.into());
        match self.moved_input {
            Some(input) => ConstructPending::DummyRequestBody(Persistent::new(cx.gc, input)),
            None => ConstructPending::None,
        }
    }
}

/// What a constructor's call does after its operation with what its
/// object left.
#[inline(always)]
pub fn finish_constructed<F: Front>(front: &mut F, pending: ConstructPending) {
    match pending {
        ConstructPending::None => {}
        ConstructPending::Pixels(image_data, bytes) => {
            front.finish_image_data_pixels(image_data, bytes);
        }
        ConstructPending::Upgrading(element) => front.finish_upgrading(element),
        ConstructPending::DummyRequestBody(request) => front.install_dummy_body_stream(&request),
    }
}

impl<'gc, T: elise::HeapType> Constructed<'gc> for Gc<'gc, T>
where
    Gc<'gc, T>: Into<ObjectRef<'gc>>,
{
    #[inline(always)]
    fn construct<O: OpFront>(self, op: &mut O, cx: &ApiCx<'_, 'gc>) -> ConstructPending {
        op.construct_object(cx, self.into());
        ConstructPending::None
    }
}

impl<'gc> Constructed<'gc> for HtmlConstructed<'gc> {
    fn construct<O: OpFront>(self, op: &mut O, cx: &ApiCx<'_, 'gc>) -> ConstructPending {
        match op.construct_html(cx, self) {
            Some(element) => ConstructPending::Upgrading(element),
            None => ConstructPending::None,
        }
    }
}

/// A new `ImageData` and the pixels its array is made of after the
/// operation (the engine allocates it): what a member making one gives.
pub struct ImageDataWithPixels<'gc> {
    pub image_data: Gc<'gc, dom::ImageData>,
    pub pixels: Vec<u8>,
}

impl<'gc> Constructed<'gc> for ImageDataWithPixels<'gc> {
    fn construct<O: OpFront>(self, op: &mut O, cx: &ApiCx<'_, 'gc>) -> ConstructPending {
        op.construct_object(cx, ObjectRef::ImageData(self.image_data));
        ConstructPending::Pixels(Persistent::new(cx.gc, self.image_data), self.pixels)
    }
}

/// HTML's `GetHTMLOptions` (`getHTML`'s): `serializableShadowRoots`, and
/// `shadowRoots`, a sequence of `ShadowRoot`s the front end converts and
/// keeps before the operation (a dictionary of the table holds no
/// objects), its nodes found in it (`OpFront::listed_shadow_roots`).
pub struct GetHtmlOptionsArg;

/// What a `GetHtmlOptionsArg` is in the operation.
pub struct GetHtmlOptions<'gc> {
    pub serializable_shadow_roots: bool,
    pub shadow_roots: Vec<NodeRef<'gc>>,
}

impl ArgType for GetHtmlOptionsArg {
    const DESC: TypeDesc = TypeDesc::Dictionary("GetHTMLOptions");
    const UNDEFINED_IS_DEFAULT: bool = true;
    /// `serializableShadowRoots`, and `shadowRoots`' nodes.
    type Taken<T: FrontTypes> = (bool, Vec<T::Node>);
    type Param<'a, 'gc, T: FrontTypes + 'a> = GetHtmlOptions<'gc>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<(bool, Vec<F::Node>)> {
        front.get_html_options(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        (serializable_shadow_roots, listed): &'a (bool, Vec<O::Node>),
        _: usize,
    ) -> Result<GetHtmlOptions<'gc>, ApiError> {
        // Each a shadow root (WebIDL's conversion of the sequence's
        // items, told in the operation).
        let shadow_roots = listed
            .iter()
            .map(|node| {
                let node = op.node(cx, node);
                if cx.is_shadow_root(node) {
                    Ok(node)
                } else {
                    Err(ApiError::type_error(
                        "Failed to execute 'getHTML': Failed to read the 'shadowRoots' property from 'GetHTMLOptions': Failed to convert value to 'ShadowRoot'.",
                    ))
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(GetHtmlOptions {
            serializable_shadow_roots: *serializable_shadow_roots,
            shadow_roots,
        })
    }
}

/// HTML's `CustomElementConstructor` (`define`'s and `getName`'s): a
/// function (callable), kept by the front end; anything else a
/// `TypeError`. Whether it is a constructor `define` asks of the host.
pub struct CustomElementConstructor;

impl ArgType for CustomElementConstructor {
    const DESC: TypeDesc = TypeDesc::Function("CustomElementConstructor");
    type Taken<T: FrontTypes> = Callback<T::Callback>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Callback<T::Callback>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Callback<F::Callback>> {
        front.function_arg(index, "CustomElementConstructor")
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Callback<O::Callback>,
        _: usize,
    ) -> Result<Callback<O::Callback>, ApiError> {
        Ok(*taken)
    }
}

/// A value the DOM holds for the engine (a JS edge's), or `undefined` if
/// none (`customElements.get`'s `(CustomElementConstructor or undefined)`).
pub struct AnyOrUndefined;

impl RetType for AnyOrUndefined {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Option<&'gc JsEdge>;
    no_pending!();

    fn give<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, edge: Option<&'gc JsEdge>) {
        op.ret_any_or_undefined(cx, edge);
    }
}

/// An event, or `undefined` if none (`window.event`'s `(Event or
/// undefined)`).
pub struct EventOrUndefined;

impl RetType for EventOrUndefined {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Option<Gc<'gc, dom::Event>>;
    pending!(PendingObject, finish_object);

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        event: Option<Gc<'gc, dom::Event>>,
    ) -> Self::Pending<O> {
        match event {
            Some(event) => op.ret_object(cx, ObjectRef::Event(event)),
            None => {
                op.ret_undefined();
                None
            }
        }
    }
}

/// A promise of a value the DOM holds for the engine (`whenDefined`'s
/// `Promise<CustomElementConstructor>`): resolved after the operation with
/// what an edge holds, or pending, its resolver kept in an edge; a failure
/// rejects it (WebIDL's for an operation returning a promise).
pub struct PromiseOfAny;

/// What a member giving a `PromiseOfAny` gives.
pub enum PromiseOf<'gc> {
    /// Resolved with the definition's constructor.
    Defined(Gc<'gc, dom::CustomElementDefinition>),
    /// A new one, its resolver to keep by the number.
    Pending(u64),
    /// The one whose resolver is kept by the number.
    Existing(u64),
}

/// What a `PromiseOfAny` leaves for after the operation: the definition
/// whose constructor a new promise is resolved with, or the number a
/// pending one's resolver is kept by (and whether one is already).
pub enum PromisePending {
    Defined(Persistent<dom::CustomElementDefinition>),
    Pending(u64, bool),
}

impl RetType for PromiseOfAny {
    const DESC: TypeDesc = TypeDesc::Promise("any");
    type Ret<'gc> = PromiseOf<'gc>;
    no_prepared!();
    type Pending<F: FrontTypes> = PromisePending;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: PromiseOf<'gc>,
    ) -> PromisePending {
        match value {
            PromiseOf::Defined(definition) => {
                PromisePending::Defined(Persistent::new(cx.gc, definition))
            }
            PromiseOf::Pending(id) => PromisePending::Pending(id, false),
            PromiseOf::Existing(id) => PromisePending::Pending(id, true),
        }
    }

    fn finish<F: Front>(front: &mut F, pending: PromisePending) {
        match pending {
            PromisePending::Defined(definition) => front.finish_resolved_constructor(definition),
            PromisePending::Pending(id, existing) => front.finish_pending_promise(id, existing),
        }
    }
}

/// WebIDL's `ObservableArray<I>`, an attribute's type: the getter gives the
/// backing list, which the front end's array reads (and changes through
/// the attribute's `#[observable(..)]` operations).
pub struct ObservableArray<I>(PhantomData<I>);

impl<I: Interface> RetType for ObservableArray<I> {
    const DESC: TypeDesc = TypeDesc::ObservableArray(I::NAME);
    type Ret<'gc> = Vec<<I::Object as ObjectType>::Ref<'gc>>;
    no_prepared!();
    type Pending<F: FrontTypes> = Vec<(ObjectRoot, usize)>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Vec<(ObjectRoot, usize)> {
        rooted_objects::<I>(cx, value)
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, objects: Vec<(ObjectRoot, usize)>) {
        front.finish_objects(objects);
    }
}

/// WebIDL's `Promise<I>` as a result: a new promise, resolved with the
/// member's object, or (its function failed) rejected with the error
/// (WebIDL's for an operation returning a promise).
pub struct Promise<I>(PhantomData<I>);

impl<I: Interface> RetType for Promise<I> {
    const DESC: TypeDesc = TypeDesc::Promise(I::NAME);
    type Ret<'gc> = <I::Object as ObjectType>::Ref<'gc>;
    no_prepared!();
    type Pending<F: FrontTypes> = (ObjectRoot, usize);

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> (ObjectRoot, usize) {
        let object = <I::Object as ObjectType>::object(value);
        (cx.root_object(object), interface_of(cx, object))
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, (object, interface): (ObjectRoot, usize)) {
        front.finish_resolved(object, interface);
    }
}

/// WebIDL's `Promise<I>` settled later (`wakeLock.request()`'s): a new
/// promise, pending, its resolver kept by the engine by the number the
/// member gives (`ScriptHost::resolve_promise_with`, `settle_promises`); a
/// failure rejects it.
/// Deferred body-stream finalization for `fetch(input, init)` so an input
/// `Request` still receives its disturbed, locked dummy stream even when
/// `fetch()` rejects immediately after constructing the internal request.
pub struct FetchStartOutcome {
    pub(crate) result: Result<u64, ApiError>,
    pub(crate) moved_input: Option<Persistent<dom::Request>>,
    pub(crate) disturb_request: Option<Persistent<dom::Request>>,
}

pub struct FetchPromise;

impl RetType for FetchPromise {
    const DESC: TypeDesc = TypeDesc::Promise("Response");
    type Ret<'gc> = FetchStartOutcome;
    no_prepared!();
    type Pending<F: FrontTypes> = FetchStartOutcome;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        outcome: FetchStartOutcome,
    ) -> FetchStartOutcome {
        outcome
    }

    fn finish<F: Front>(front: &mut F, outcome: FetchStartOutcome) {
        if let Some(moved) = outcome.moved_input {
            front.install_dummy_body_stream(&moved);
        }
        if let Some(disturb) = outcome.disturb_request {
            front.disturb_and_lock_body_stream(&disturb);
        }
        match outcome.result {
            Ok(promise) => front.finish_pending_promise(promise, false),
            Err(error) => front.throw(error),
        }
    }
}

pub struct PendingPromise<I>(PhantomData<I>);

impl<I: Interface> RetType for PendingPromise<I> {
    const DESC: TypeDesc = TypeDesc::Promise(I::NAME);
    type Ret<'gc> = u64;
    no_prepared!();
    type Pending<F: FrontTypes> = u64;

    #[inline(always)]
    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, promise: u64) -> u64 {
        promise
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, promise: u64) {
        front.finish_pending_promise(promise, false);
    }
}

/// WebIDL's `Promise<undefined>` settled asynchronously later via
/// `ScriptHost::settle_promises(&[id], None | Some(err))`.
pub struct PendingPromiseOfUndefined;

impl RetType for PendingPromiseOfUndefined {
    const DESC: TypeDesc = TypeDesc::Promise("undefined");
    type Ret<'gc> = u64;
    no_prepared!();
    type Pending<F: FrontTypes> = u64;

    #[inline(always)]
    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, promise: u64) -> u64 {
        promise
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, promise: u64) {
        front.finish_pending_promise(promise, false);
    }
}

/// WebIDL's `Promise<DOMString>` of a pending promise, settled later
/// (`ScriptHost::resolve_promise_string`).
pub struct PendingPromiseOfString;

impl RetType for PendingPromiseOfString {
    const DESC: TypeDesc = TypeDesc::Promise("DOMString");
    type Ret<'gc> = u64;
    no_prepared!();
    type Pending<F: FrontTypes> = u64;

    #[inline(always)]
    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, promise: u64) -> u64 {
        promise
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, promise: u64) {
        front.finish_pending_promise(promise, false);
    }
}

/// Outcome of a `Promise<boolean>` method that may settle immediately
/// (`Resolved`) or asynchronously later via `ScriptHost::resolve_promise_bool`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingBool {
    Resolved(bool),
    Pending(u64),
}

/// WebIDL's `Promise<boolean>` settled immediately or asynchronously later.
pub struct PendingPromiseOfBool;

impl RetType for PendingPromiseOfBool {
    const DESC: TypeDesc = TypeDesc::Promise("boolean");
    type Ret<'gc> = PendingBool;
    no_prepared!();
    type Pending<F: FrontTypes> = PendingBool;

    #[inline(always)]
    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, value: PendingBool) -> PendingBool {
        value
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, value: PendingBool) {
        match value {
            PendingBool::Resolved(b) => front.finish_resolved_bool(b),
            PendingBool::Pending(id) => front.finish_pending_promise(id, false),
        }
    }
}

/// Outcome of a `Promise<undefined>` method that may settle immediately
/// (`Resolved`) or asynchronously later via `ScriptHost::settle_promises`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingUndefined {
    Resolved,
    Pending(u64),
}

/// WebIDL's `Promise<undefined>` settled immediately or asynchronously later.
pub struct PendingOrResolvedUndefined;

impl RetType for PendingOrResolvedUndefined {
    const DESC: TypeDesc = TypeDesc::Promise("undefined");
    type Ret<'gc> = PendingUndefined;
    no_prepared!();
    type Pending<F: FrontTypes> = PendingUndefined;

    #[inline(always)]
    fn give<'gc, O: OpFront>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: PendingUndefined,
    ) -> PendingUndefined {
        value
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, value: PendingUndefined) {
        match value {
            PendingUndefined::Resolved => front.finish_resolved_undefined(),
            PendingUndefined::Pending(id) => front.finish_pending_promise(id, false),
        }
    }
}

/// WebIDL's `sequence<PointerEvent>` returned from `PointerEvent`'s own
/// methods (`getCoalescedEvents`, `getPredictedEvents`): avoids the const-eval
/// cycle that `Sequence<PointerEvent>` triggers through `PointerEvent::DESC`.
pub struct PointerEventSequence;

impl RetType for PointerEventSequence {
    const DESC: TypeDesc = TypeDesc::Sequence("PointerEvent");
    type Ret<'gc> = Vec<Gc<'gc, dom::Event>>;
    no_prepared!();
    type Pending<F: FrontTypes> = Vec<(ObjectRoot, usize)>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Vec<(ObjectRoot, usize)> {
        rooted_objects::<crate::interfaces::PointerEvent>(cx, value)
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, objects: Vec<(ObjectRoot, usize)>) {
        front.finish_objects(objects);
    }
}

/// WebIDL's `sequence<I>` as a result: a new array of `I`'s objects.
pub struct Sequence<I>(PhantomData<I>);

impl<I: Interface> RetType for Sequence<I> {
    const DESC: TypeDesc = TypeDesc::Sequence(I::DESC.name);
    type Ret<'gc> = Vec<<I::Object as ObjectType>::Ref<'gc>>;
    no_prepared!();
    type Pending<F: FrontTypes> = Vec<(ObjectRoot, usize)>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Vec<(ObjectRoot, usize)> {
        rooted_objects::<I>(cx, value)
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, objects: Vec<(ObjectRoot, usize)>) {
        front.finish_objects(objects);
    }
}

/// WebIDL's `FrozenArray<I>` as a result: a frozen array of `I`'s
/// objects, the same while they are (`OpFront::ret_frozen_objects`).
pub struct FrozenArray<I>(PhantomData<I>);

impl<I: Interface> RetType for FrozenArray<I> {
    const DESC: TypeDesc = TypeDesc::FrozenArray(I::DESC.name);
    type Ret<'gc> = Vec<<I::Object as ObjectType>::Ref<'gc>>;
    no_prepared!();
    type Pending<F: FrontTypes> = Vec<(ObjectRoot, usize)>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Vec<(ObjectRoot, usize)> {
        rooted_objects::<I>(cx, value)
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, objects: Vec<(ObjectRoot, usize)>) {
        front.finish_frozen_objects(objects);
    }
}

/// As `FrozenArray<I>`, a new array each time, as Blink makes one of a
/// `HeapVector` (`serverTiming`): its objects are the same.
pub struct NewFrozenArray<I>(PhantomData<I>);

impl<I: Interface> RetType for NewFrozenArray<I> {
    const DESC: TypeDesc = TypeDesc::FrozenArray(I::DESC.name);
    type Ret<'gc> = Vec<<I::Object as ObjectType>::Ref<'gc>>;
    no_prepared!();
    type Pending<F: FrontTypes> = Vec<(ObjectRoot, usize)>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Vec<(ObjectRoot, usize)> {
        rooted_objects::<I>(cx, value)
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, objects: Vec<(ObjectRoot, usize)>) {
        front.finish_new_frozen_objects(objects);
    }
}

/// The document whose realm a new wrapper of `object` is made in (HTML's
/// relevant realm; Blink makes a wrapper in its holder's creation
/// context): a node's, and that of the node a collection, a node's
/// attributes, its class list, its dataset or an element's style (its own
/// or computed) belongs to; a window's own objects' (its `location`,
/// `history`, `navigator` and theirs, `performance` and its entries, an
/// event target of a window's: a port, a reader, a signal), its document;
/// a node of a document with no window, its relevant global's document;
/// a style sheet's, its document's, and its rules' and their lists'.
/// None for the others: made in the current realm (an `IdleDeadline`, in
/// the callback's, which its caller enters).
pub fn realm_document<'gc>(cx: &dom::Cx<'_, 'gc>, object: ObjectRef<'gc>) -> Option<NodeRef<'gc>> {
    let window = match object {
        ObjectRef::Location(location) => cx.location_window(location),
        ObjectRef::History(history) => Some(cx.history_window(history)),
        ObjectRef::Navigator(navigator) => cx.navigator_window(navigator),
        ObjectRef::UserActivation(activation) => Some(cx.user_activation_window(activation)),
        ObjectRef::Scheduling(scheduling) => Some(cx.scheduling_window(scheduling)),
        ObjectRef::NavigatorUAData(data) => cx.user_agent_data_window(data),
        ObjectRef::PluginArray(array) => cx.plugin_array_window(array),
        ObjectRef::MimeTypeArray(array) => cx.mime_type_array_window(array),
        ObjectRef::Plugin(plugin) => cx.plugin_window(plugin),
        ObjectRef::MimeType(mime_type) => cx.mime_type_window(mime_type),
        ObjectRef::Screen(screen) => Some(cx.screen_window(screen)),
        ObjectRef::BarProp(bar_prop) => Some(cx.bar_prop_window(bar_prop)),
        ObjectRef::Storage(storage) => Some(cx.storage_window(storage)),
        ObjectRef::Geolocation(geolocation) => Some(cx.geolocation_window(geolocation)),
        ObjectRef::WakeLock(wake_lock) => Some(cx.wake_lock_window(wake_lock)),
        ObjectRef::Permissions(permissions) => {
            cx.context_window(cx.permissions_context(permissions))
        }
        ObjectRef::StorageManager(storage) => {
            cx.context_window(cx.storage_manager_context(storage))
        }
        ObjectRef::PerformanceTiming(timing) => Some(cx.performance_timing_window(timing)),
        ObjectRef::PerformanceServerTiming(timing) => cx.server_timing_window(timing),
        ObjectRef::PerformanceEntry(entry) => cx.performance_entry_window(entry),
        ObjectRef::EventTarget(target) if cx.is_performance(target) => {
            cx.performance_window(target)
        }
        ObjectRef::EventTarget(target) => cx.target_window(dom::TargetRef::EventTarget(target)),
        // Trusted UI/mouse/pointer/keyboard/focus events wrap in their target
        // window's realm rather than whichever caller context first invokes a
        // listener; untrusted events retain their constructing realm.
        ObjectRef::Event(event) if cx.event_flags(event).trusted => {
            cx.ui_event_view_and_detail(event).0
        }
        _ => None,
    };
    if let Some(window) = window {
        return Some(cx.window_document(window));
    }
    // A rule's sheet's (none out of one).
    let rule_document = |rule| {
        cx.css_rule_sheet(rule)
            .map(|sheet| cx.style_sheet_document(sheet))
    };
    let node = match object {
        ObjectRef::Node(node) => node,
        ObjectRef::HtmlCollection(collection) => cx.collection_root(collection),
        ObjectRef::NamedNodeMap(map) => cx.attribute_map_element(map),
        ObjectRef::DomTokenList(list) => cx.token_list_element(list),
        ObjectRef::DomStringMap(map) => cx.dataset_element(map),
        ObjectRef::ValidityState(state) => cx.validity_state_element(state),
        ObjectRef::PermissionsPolicy(policy) => cx.permissions_policy_owner(policy),
        ObjectRef::CssStyleDeclaration(declaration) => {
            match cx.style_declaration_owner(declaration) {
                dom::DeclarationOwner::Element(element)
                | dom::DeclarationOwner::Computed(element, _) => element,
                dom::DeclarationOwner::Rule(rule) => rule_document(rule)?,
            }
        }
        // CSSOM's: a sheet's document (a constructed one's constructor
        // document), its rules' and their lists'.
        ObjectRef::CssStyleSheet(sheet) => cx.style_sheet_document(sheet),
        ObjectRef::CssRule(rule) => rule_document(rule)?,
        ObjectRef::CssRuleList(list) => match cx.rule_list_parent(list) {
            dom::RuleParent::Sheet(sheet) => cx.style_sheet_document(sheet),
            dom::RuleParent::Rule(rule) => rule_document(rule)?,
        },
        // Web Animations': their document's (an `animate()`'s: its
        // target's).
        ObjectRef::EventTarget(target) => cx.animation_of_object(target)?.2,
        ObjectRef::KeyframeEffect(effect) => cx.effect_of_object(effect).1,
        ObjectRef::DocumentTimeline(timeline) => cx.timeline_document(timeline),
        _ => return None,
    };
    // A document of no window: its relevant global's (the window whose
    // script made it).
    let document = cx.document_of(node);
    if cx.window_of(document).is_none()
        && let Some(window) = cx.document_relevant_window(document)
    {
        return Some(cx.window_document(window));
    }
    Some(document)
}

/// The interface an object's wrapper is of: a node's kind's most derived
/// one, an event's `Event`, a plain target's `EventTarget`.
pub fn interface_of<'gc>(cx: &ApiCx<'_, 'gc>, object: ObjectRef<'gc>) -> usize {
    match object {
        ObjectRef::Node(node) => node_interface_of(cx, node),
        ObjectRef::Event(event) => {
            if cx.error_event_data(event).is_some() {
                const { crate::declare::interface_index("ErrorEvent") }
            } else if cx.promise_rejection_data(event).is_some() {
                const { crate::declare::interface_index("PromiseRejectionEvent") }
            } else if cx.message_event_data(event).is_some() {
                const { crate::declare::interface_index("MessageEvent") }
            } else if cx.custom_event_data(event).is_some() {
                const { crate::declare::interface_index("CustomEvent") }
            } else if cx.wheel_event_data(event).is_some() {
                // Before `MouseEvent`: a wheel event's mouse data is one's.
                const { crate::declare::interface_index("WheelEvent") }
            } else if cx.pointer_event_data(event).is_some() {
                // Before `MouseEvent`: a pointer event's mouse data is one's.
                const { crate::declare::interface_index("PointerEvent") }
            } else if cx.mouse_event_data(event).is_some() {
                const { crate::declare::interface_index("MouseEvent") }
            } else if cx.keyboard_event_data(event).is_some() {
                const { crate::declare::interface_index("KeyboardEvent") }
            } else if cx.focus_event_data(event).is_some() {
                const { crate::declare::interface_index("FocusEvent") }
            } else if cx.input_event_data(event).is_some() {
                const { crate::declare::interface_index("InputEvent") }
            } else if cx.media_query_list_event_data(event).is_some() {
                const { crate::declare::interface_index("MediaQueryListEvent") }
            } else if cx.animation_playback_event_data(event).is_some() {
                const { crate::declare::interface_index("AnimationPlaybackEvent") }
            } else if cx.pop_state_event_data(event).is_some() {
                const { crate::declare::interface_index("PopStateEvent") }
            } else if cx.form_data_event_data(event).is_some() {
                const { crate::declare::interface_index("FormDataEvent") }
            } else if cx.is_clipboard_event(event) {
                const { crate::declare::interface_index("ClipboardEvent") }
            } else if cx.font_face_set_load_event_faces(event).is_some() {
                const { crate::declare::interface_index("FontFaceSetLoadEvent") }
            } else if cx.is_close_event(event) {
                const { crate::declare::interface_index("CloseEvent") }
            } else if cx.is_toggle_event(event) {
                const { crate::declare::interface_index("ToggleEvent") }
            } else if cx.submit_event_data(event).is_some() {
                const { crate::declare::interface_index("SubmitEvent") }
            } else if cx.track_event_data(event).is_some() {
                const { crate::declare::interface_index("TrackEvent") }
            } else if cx.idb_version_change_event_data(event).is_some() {
                const { crate::declare::interface_index("IDBVersionChangeEvent") }
            } else if cx.progress_event_data(event).is_some() {
                const { crate::declare::interface_index("ProgressEvent") }
            } else if cx.hash_change_event_data(event).is_some() {
                const { crate::declare::interface_index("HashChangeEvent") }
            } else if cx.storage_event_data(event).is_some() {
                const { crate::declare::interface_index("StorageEvent") }
            } else if cx.webgl_context_event_message(event).is_some() {
                const { crate::declare::interface_index("WebGLContextEvent") }
            } else if cx.security_policy_violation_event_data(event).is_some() {
                const { crate::declare::interface_index("SecurityPolicyViolationEvent") }
            } else if let Some(data) = cx.animation_event_data(event) {
                if data.transition {
                    const { crate::declare::interface_index("TransitionEvent") }
                } else {
                    const { crate::declare::interface_index("AnimationEvent") }
                }
            } else if cx.text_event_data(event).is_some() {
                const { crate::declare::interface_index("TextEvent") }
            } else if cx.composition_event_data(event).is_some() {
                const { crate::declare::interface_index("CompositionEvent") }
            } else if cx.is_ui_event(event) {
                const { crate::declare::interface_index("UIEvent") }
            } else {
                const { crate::declare::interface_index("Event") }
            }
        }
        ObjectRef::EventTarget(target) if cx.is_performance(target) => {
            const { crate::declare::interface_index("Performance") }
        }
        ObjectRef::EventTarget(target) if cx.is_file_reader(target) => {
            const { crate::declare::interface_index("FileReader") }
        }
        ObjectRef::EventTarget(target) if cx.is_xhr(target) => {
            const { crate::declare::interface_index("XMLHttpRequest") }
        }
        ObjectRef::EventTarget(target) if cx.is_xhr_upload(target) => {
            const { crate::declare::interface_index("XMLHttpRequestUpload") }
        }
        ObjectRef::EventTarget(target) if cx.is_websocket(target) => {
            const { crate::declare::interface_index("WebSocket") }
        }
        ObjectRef::EventTarget(target) if cx.is_event_source(target) => {
            const { crate::declare::interface_index("EventSource") }
        }
        ObjectRef::EventTarget(target) if cx.is_broadcast_channel(target) => {
            const { crate::declare::interface_index("BroadcastChannel") }
        }
        ObjectRef::EventTarget(target) if cx.is_abort_signal(target) => {
            const { crate::declare::interface_index("AbortSignal") }
        }
        ObjectRef::EventTarget(target) if cx.is_wake_lock_sentinel(target) => {
            const { crate::declare::interface_index("WakeLockSentinel") }
        }
        ObjectRef::EventTarget(target) if cx.is_notification(target) => {
            const { crate::declare::interface_index("Notification") }
        }
        ObjectRef::EventTarget(target) if cx.is_permission_status(target) => {
            const { crate::declare::interface_index("PermissionStatus") }
        }
        ObjectRef::EventTarget(target) if cx.is_network_information(target) => {
            const { crate::declare::interface_index("NetworkInformation") }
        }
        ObjectRef::EventTarget(target) if cx.is_clipboard(target) => {
            const { crate::declare::interface_index("Clipboard") }
        }
        ObjectRef::EventTarget(target) if cx.is_screen_orientation(target) => {
            const { crate::declare::interface_index("ScreenOrientation") }
        }
        ObjectRef::EventTarget(target) if cx.is_visual_viewport(target) => {
            const { crate::declare::interface_index("VisualViewport") }
        }
        ObjectRef::EventTarget(target) if cx.is_worker(target) => {
            const { crate::declare::interface_index("Worker") }
        }
        ObjectRef::EventTarget(target) if cx.is_shared_worker(target) => {
            const { crate::declare::interface_index("SharedWorker") }
        }
        ObjectRef::EventTarget(target) if cx.is_offscreen_canvas(target) => {
            const { crate::declare::interface_index("OffscreenCanvas") }
        }
        ObjectRef::EventTarget(target) if cx.is_media_source(target) => {
            const { crate::declare::interface_index("MediaSource") }
        }
        ObjectRef::EventTarget(target) if cx.is_source_buffer(target) => {
            const { crate::declare::interface_index("SourceBuffer") }
        }
        ObjectRef::EventTarget(target) if cx.is_source_buffer_list(target) => {
            const { crate::declare::interface_index("SourceBufferList") }
        }
        ObjectRef::EventTarget(target) if cx.is_text_track(target) => {
            const { crate::declare::interface_index("TextTrack") }
        }
        ObjectRef::EventTarget(target) if cx.is_text_track_list(target) => {
            const { crate::declare::interface_index("TextTrackList") }
        }
        ObjectRef::EventTarget(target) if cx.is_font_face_set(target) => {
            const { crate::declare::interface_index("FontFaceSet") }
        }
        ObjectRef::EventTarget(target) if cx.is_idb_open_db_request(target) => {
            const { crate::declare::interface_index("IDBOpenDBRequest") }
        }
        ObjectRef::EventTarget(target) if cx.is_idb_request(target) => {
            const { crate::declare::interface_index("IDBRequest") }
        }
        ObjectRef::EventTarget(target) if cx.is_idb_database(target) => {
            const { crate::declare::interface_index("IDBDatabase") }
        }
        ObjectRef::EventTarget(target) if cx.is_idb_transaction(target) => {
            const { crate::declare::interface_index("IDBTransaction") }
        }
        ObjectRef::EventTarget(target) if cx.is_message_port(target) => {
            const { crate::declare::interface_index("MessagePort") }
        }
        ObjectRef::EventTarget(target) if cx.is_media_query_list(target) => {
            const { crate::declare::interface_index("MediaQueryList") }
        }
        ObjectRef::EventTarget(target) if cx.is_animation_object(target) => {
            match cx.animation_of_object(target).map(|(_, class, _)| class) {
                Some(dom::AnimationClass::CssTransition) => {
                    const { crate::declare::interface_index("CSSTransition") }
                }
                Some(dom::AnimationClass::CssAnimation) => {
                    const { crate::declare::interface_index("CSSAnimation") }
                }
                _ => const { crate::declare::interface_index("Animation") },
            }
        }
        ObjectRef::EventTarget(_) => const { crate::declare::interface_index("EventTarget") },
        ObjectRef::MessageChannel(_) => const { crate::declare::interface_index("MessageChannel") },
        // A remote window's proxy is of the same template as a window's.
        ObjectRef::Window(_) | ObjectRef::RemoteWindow(_) => {
            const { crate::declare::interface_index("Window") }
        }
        // Its realm's global object, which the engine makes with the realm
        // as a window's.
        ObjectRef::WorkerGlobal(global) => match cx.worker_global_kind(global) {
            dom::WorkerKind::Dedicated => {
                const { crate::declare::interface_index("DedicatedWorkerGlobalScope") }
            }
            dom::WorkerKind::Shared => {
                const { crate::declare::interface_index("SharedWorkerGlobalScope") }
            }
        },
        ObjectRef::Location(location) if cx.location_worker(location).is_some() => {
            const { crate::declare::interface_index("WorkerLocation") }
        }
        ObjectRef::Location(_) => const { crate::declare::interface_index("Location") },
        ObjectRef::History(_) => const { crate::declare::interface_index("History") },
        ObjectRef::Navigator(navigator) if cx.navigator_window(navigator).is_none() => {
            const { crate::declare::interface_index("WorkerNavigator") }
        }
        ObjectRef::Navigator(_) => const { crate::declare::interface_index("Navigator") },
        ObjectRef::Url(_) => const { crate::declare::interface_index("URL") },
        ObjectRef::UrlSearchParams(_) => {
            const { crate::declare::interface_index("URLSearchParams") }
        }
        ObjectRef::Crypto(_) => const { crate::declare::interface_index("Crypto") },
        ObjectRef::SubtleCrypto(_) => const { crate::declare::interface_index("SubtleCrypto") },
        ObjectRef::CryptoKey(_) => const { crate::declare::interface_index("CryptoKey") },
        ObjectRef::IdleDeadline(_) => const { crate::declare::interface_index("IdleDeadline") },
        ObjectRef::AbortController(_) => {
            const { crate::declare::interface_index("AbortController") }
        }
        ObjectRef::Headers(_) => const { crate::declare::interface_index("Headers") },
        ObjectRef::Request(_) => const { crate::declare::interface_index("Request") },
        ObjectRef::Response(_) => const { crate::declare::interface_index("Response") },
        ObjectRef::Geolocation(_) => const { crate::declare::interface_index("Geolocation") },
        ObjectRef::GeolocationPositionError(_) => {
            const { crate::declare::interface_index("GeolocationPositionError") }
        }
        ObjectRef::WakeLock(_) => const { crate::declare::interface_index("WakeLock") },
        ObjectRef::Permissions(_) => const { crate::declare::interface_index("Permissions") },
        ObjectRef::StorageManager(_) => const { crate::declare::interface_index("StorageManager") },
        ObjectRef::Scheduling(_) => const { crate::declare::interface_index("Scheduling") },
        ObjectRef::NavigatorUAData(_) => {
            const { crate::declare::interface_index("NavigatorUAData") }
        }
        ObjectRef::PluginArray(_) => const { crate::declare::interface_index("PluginArray") },
        ObjectRef::MimeTypeArray(_) => const { crate::declare::interface_index("MimeTypeArray") },
        ObjectRef::Plugin(_) => const { crate::declare::interface_index("Plugin") },
        ObjectRef::MimeType(_) => const { crate::declare::interface_index("MimeType") },
        ObjectRef::Screen(_) => const { crate::declare::interface_index("Screen") },
        ObjectRef::BarProp(_) => const { crate::declare::interface_index("BarProp") },
        ObjectRef::Storage(_) => const { crate::declare::interface_index("Storage") },
        ObjectRef::PerformanceEntry(entry) => match cx.performance_entry_type(entry) {
            dom::PerformanceEntryType::Mark => {
                const { crate::declare::interface_index("PerformanceMark") }
            }
            dom::PerformanceEntryType::Measure => {
                const { crate::declare::interface_index("PerformanceMeasure") }
            }
            dom::PerformanceEntryType::Navigation => {
                const { crate::declare::interface_index("PerformanceNavigationTiming") }
            }
            dom::PerformanceEntryType::Resource => {
                const { crate::declare::interface_index("PerformanceResourceTiming") }
            }
        },
        ObjectRef::PerformanceTiming(timing) => match cx.performance_timing_kind(timing) {
            dom::PerformanceTimingKind::Timing => {
                const { crate::declare::interface_index("PerformanceTiming") }
            }
            dom::PerformanceTimingKind::Navigation => {
                const { crate::declare::interface_index("PerformanceNavigation") }
            }
            dom::PerformanceTimingKind::Confidence(_) => {
                const { crate::declare::interface_index("PerformanceTimingConfidence") }
            }
        },
        ObjectRef::PerformanceServerTiming(_) => {
            const { crate::declare::interface_index("PerformanceServerTiming") }
        }
        ObjectRef::PerformanceObserver(_) => {
            const { crate::declare::interface_index("PerformanceObserver") }
        }
        ObjectRef::PerformanceObserverEntryList(_) => {
            const { crate::declare::interface_index("PerformanceObserverEntryList") }
        }
        ObjectRef::ReportingObserver(_) => {
            const { crate::declare::interface_index("ReportingObserver") }
        }
        ObjectRef::Report(_) => const { crate::declare::interface_index("Report") },
        ObjectRef::ReportBody(body) => match cx.report_body_kind(body) {
            dom::ReportBodyKind::Test { .. } => {
                const { crate::declare::interface_index("TestReportBody") }
            }
            dom::ReportBodyKind::CspViolation(_) => {
                const { crate::declare::interface_index("CSPViolationReportBody") }
            }
            dom::ReportBodyKind::Coep(_) => {
                const { crate::declare::interface_index("COEPReportBody") }
            }
        },
        ObjectRef::UserActivation(_) => const { crate::declare::interface_index("UserActivation") },
        ObjectRef::HtmlCollection(collection) => {
            if cx.is_all_collection(collection) {
                const { crate::declare::interface_index("HTMLAllCollection") }
            } else if cx.is_form_controls_collection(collection) {
                const { crate::declare::interface_index("HTMLFormControlsCollection") }
            } else if cx.is_options_collection(collection) {
                const { crate::declare::interface_index("HTMLOptionsCollection") }
            } else {
                const { crate::declare::interface_index("HTMLCollection") }
            }
        }
        ObjectRef::NodeList(list) => {
            if cx.is_radio_node_list(list) {
                const { crate::declare::interface_index("RadioNodeList") }
            } else {
                const { crate::declare::interface_index("NodeList") }
            }
        }
        ObjectRef::DomTokenList(_) => const { crate::declare::interface_index("DOMTokenList") },
        ObjectRef::DomStringMap(_) => const { crate::declare::interface_index("DOMStringMap") },
        ObjectRef::ValidityState(_) => const { crate::declare::interface_index("ValidityState") },
        ObjectRef::PermissionsPolicy(_) => {
            const { crate::declare::interface_index("PermissionsPolicy") }
        }
        ObjectRef::MediaError(_) => const { crate::declare::interface_index("MediaError") },
        ObjectRef::TimeRanges(_) => const { crate::declare::interface_index("TimeRanges") },
        ObjectRef::TextTrackCueList(_) => {
            const { crate::declare::interface_index("TextTrackCueList") }
        }
        ObjectRef::VideoPlaybackQuality(_) => {
            const { crate::declare::interface_index("VideoPlaybackQuality") }
        }
        ObjectRef::NamedNodeMap(_) => const { crate::declare::interface_index("NamedNodeMap") },
        ObjectRef::DomParser(_) => const { crate::declare::interface_index("DOMParser") },
        ObjectRef::XmlSerializer(_) => const { crate::declare::interface_index("XMLSerializer") },
        ObjectRef::TextDecoder(_) => const { crate::declare::interface_index("TextDecoder") },
        ObjectRef::TextEncoder(_) => const { crate::declare::interface_index("TextEncoder") },
        ObjectRef::Range(range) => {
            if cx.is_static_range(range) {
                const { crate::declare::interface_index("StaticRange") }
            } else {
                const { crate::declare::interface_index("Range") }
            }
        }
        ObjectRef::NodeIterator(_) => const { crate::declare::interface_index("NodeIterator") },
        ObjectRef::TreeWalker(_) => const { crate::declare::interface_index("TreeWalker") },
        ObjectRef::XPathEvaluator(_) => const { crate::declare::interface_index("XPathEvaluator") },
        ObjectRef::XPathExpression(_) => {
            const { crate::declare::interface_index("XPathExpression") }
        }
        ObjectRef::XPathResult(_) => const { crate::declare::interface_index("XPathResult") },
        ObjectRef::Selection(_) => const { crate::declare::interface_index("Selection") },
        ObjectRef::CssStyleDeclaration(declaration) => {
            if let dom::DeclarationOwner::Rule(rule) = cx.style_declaration_owner(declaration)
                && cx.css_rule_kind(rule) == dom::RuleKind::FontFace
            {
                const { crate::declare::interface_index("CSSFontFaceDescriptors") }
            } else {
                const { crate::declare::interface_index("CSSStyleProperties") }
            }
        }
        ObjectRef::MutationObserver(_) => {
            const { crate::declare::interface_index("MutationObserver") }
        }
        ObjectRef::MutationRecord(_) => const { crate::declare::interface_index("MutationRecord") },
        ObjectRef::IntersectionObserver(_) => {
            const { crate::declare::interface_index("IntersectionObserver") }
        }
        ObjectRef::IntersectionObserverEntry(_) => {
            const { crate::declare::interface_index("IntersectionObserverEntry") }
        }
        ObjectRef::ResizeObserver(_) => const { crate::declare::interface_index("ResizeObserver") },
        ObjectRef::ResizeObserverEntry(_) => {
            const { crate::declare::interface_index("ResizeObserverEntry") }
        }
        ObjectRef::ResizeObserverSize(_) => {
            const { crate::declare::interface_index("ResizeObserverSize") }
        }
        ObjectRef::CanvasRenderingContext2d(_) => {
            const { crate::declare::interface_index("CanvasRenderingContext2D") }
        }
        ObjectRef::OffscreenCanvasRenderingContext2d(_) => {
            const { crate::declare::interface_index("OffscreenCanvasRenderingContext2D") }
        }
        ObjectRef::ImageBitmap(_) => const { crate::declare::interface_index("ImageBitmap") },
        ObjectRef::ImageBitmapRenderingContext(_) => {
            const { crate::declare::interface_index("ImageBitmapRenderingContext") }
        }
        ObjectRef::WebGlRenderingContext(context) => match cx.webgl_version(context) {
            WebGlVersion::One => const { crate::declare::interface_index("WebGLRenderingContext") },
            WebGlVersion::Two => {
                const { crate::declare::interface_index("WebGL2RenderingContext") }
            }
        },
        ObjectRef::WebGlObject(object) => match cx.webgl_object_kind(object) {
            dom::WebGlObjectKind::Buffer(_) => {
                const { crate::declare::interface_index("WebGLBuffer") }
            }
            dom::WebGlObjectKind::Framebuffer(_) => {
                const { crate::declare::interface_index("WebGLFramebuffer") }
            }
            dom::WebGlObjectKind::Program(_) => {
                const { crate::declare::interface_index("WebGLProgram") }
            }
            dom::WebGlObjectKind::Query(_) => {
                const { crate::declare::interface_index("WebGLQuery") }
            }
            dom::WebGlObjectKind::Renderbuffer(_) => {
                const { crate::declare::interface_index("WebGLRenderbuffer") }
            }
            dom::WebGlObjectKind::Sampler(_) => {
                const { crate::declare::interface_index("WebGLSampler") }
            }
            dom::WebGlObjectKind::Shader(_) => {
                const { crate::declare::interface_index("WebGLShader") }
            }
            dom::WebGlObjectKind::Sync(_) => const { crate::declare::interface_index("WebGLSync") },
            dom::WebGlObjectKind::Texture(_) => {
                const { crate::declare::interface_index("WebGLTexture") }
            }
            dom::WebGlObjectKind::TransformFeedback(_) => {
                const { crate::declare::interface_index("WebGLTransformFeedback") }
            }
            dom::WebGlObjectKind::VertexArray(array) => match array.version() {
                WebGlVersion::One => {
                    const { crate::declare::interface_index("WebGLVertexArrayObjectOES") }
                }
                WebGlVersion::Two => {
                    const { crate::declare::interface_index("WebGLVertexArrayObject") }
                }
            },
        },
        ObjectRef::WebGlExtension(extension) => {
            webgl_extension_interface(cx.webgl_extension_kind(extension))
        }
        ObjectRef::WebGlUniformLocation(_) => {
            const { crate::declare::interface_index("WebGLUniformLocation") }
        }
        ObjectRef::WebGlActiveInfo(_) => {
            const { crate::declare::interface_index("WebGLActiveInfo") }
        }
        ObjectRef::WebGlShaderPrecisionFormat(_) => {
            const { crate::declare::interface_index("WebGLShaderPrecisionFormat") }
        }
        ObjectRef::CanvasGradient(_) => const { crate::declare::interface_index("CanvasGradient") },
        ObjectRef::CanvasPattern(_) => const { crate::declare::interface_index("CanvasPattern") },
        ObjectRef::ImageData(_) => const { crate::declare::interface_index("ImageData") },
        ObjectRef::Blob(blob) if cx.blob_data(blob).file().is_some() => {
            const { crate::declare::interface_index("File") }
        }
        ObjectRef::Blob(_) => const { crate::declare::interface_index("Blob") },
        ObjectRef::FormData(_) => const { crate::declare::interface_index("FormData") },
        ObjectRef::FontFace(_) => const { crate::declare::interface_index("FontFace") },
        ObjectRef::Path2d(_) => const { crate::declare::interface_index("Path2D") },
        ObjectRef::TextMetrics(_) => const { crate::declare::interface_index("TextMetrics") },
        ObjectRef::SvgAnimatedString(_) => {
            const { crate::declare::interface_index("SVGAnimatedString") }
        }
        ObjectRef::SvgMatrix(_) => const { crate::declare::interface_index("SVGMatrix") },
        ObjectRef::SvgPoint(_) => const { crate::declare::interface_index("SVGPoint") },
        ObjectRef::SvgRect(_) => const { crate::declare::interface_index("SVGRect") },
        ObjectRef::DomPoint(point) if cx.is_read_only_point(point) => {
            const { crate::declare::interface_index("DOMPointReadOnly") }
        }
        ObjectRef::DomPoint(_) => const { crate::declare::interface_index("DOMPoint") },
        ObjectRef::DomQuad(_) => const { crate::declare::interface_index("DOMQuad") },
        ObjectRef::DomMatrix(matrix) if cx.is_read_only_matrix(matrix) => {
            const { crate::declare::interface_index("DOMMatrixReadOnly") }
        }
        ObjectRef::DomMatrix(_) => const { crate::declare::interface_index("DOMMatrix") },
        ObjectRef::DomRect(rect) if cx.is_read_only_rect(rect) => {
            const { crate::declare::interface_index("DOMRectReadOnly") }
        }
        ObjectRef::DomRect(_) => const { crate::declare::interface_index("DOMRect") },
        ObjectRef::DomRectList(_) => const { crate::declare::interface_index("DOMRectList") },
        ObjectRef::CaretPosition(_) => const { crate::declare::interface_index("CaretPosition") },
        ObjectRef::DomImplementation(_) => {
            const { crate::declare::interface_index("DOMImplementation") }
        }
        ObjectRef::CssStyleSheet(_) => const { crate::declare::interface_index("CSSStyleSheet") },
        ObjectRef::CssRule(rule) => match cx.css_rule_kind(rule) {
            dom::RuleKind::Style => const { crate::declare::interface_index("CSSStyleRule") },
            dom::RuleKind::NestedDeclarations => {
                const { crate::declare::interface_index("CSSNestedDeclarations") }
            }
            dom::RuleKind::Import => const { crate::declare::interface_index("CSSImportRule") },
            dom::RuleKind::Media => const { crate::declare::interface_index("CSSMediaRule") },
            dom::RuleKind::Supports => const { crate::declare::interface_index("CSSSupportsRule") },
            dom::RuleKind::Container => {
                const { crate::declare::interface_index("CSSContainerRule") }
            }
            dom::RuleKind::Scope => const { crate::declare::interface_index("CSSScopeRule") },
            dom::RuleKind::LayerBlock => {
                const { crate::declare::interface_index("CSSLayerBlockRule") }
            }
            dom::RuleKind::LayerStatement => {
                const { crate::declare::interface_index("CSSLayerStatementRule") }
            }
            dom::RuleKind::Keyframes => {
                const { crate::declare::interface_index("CSSKeyframesRule") }
            }
            dom::RuleKind::Keyframe => const { crate::declare::interface_index("CSSKeyframeRule") },
            dom::RuleKind::FontFace => const { crate::declare::interface_index("CSSFontFaceRule") },
            dom::RuleKind::Property => const { crate::declare::interface_index("CSSPropertyRule") },
        },
        ObjectRef::CssRuleList(_) => const { crate::declare::interface_index("CSSRuleList") },
        ObjectRef::MediaList(_) => const { crate::declare::interface_index("MediaList") },
        ObjectRef::KeyframeEffect(_) => const { crate::declare::interface_index("KeyframeEffect") },
        ObjectRef::DocumentTimeline(_) => {
            const { crate::declare::interface_index("DocumentTimeline") }
        }
        ObjectRef::StyleSheetList(_) => const { crate::declare::interface_index("StyleSheetList") },
        ObjectRef::CustomElementRegistry(_) => {
            const { crate::declare::interface_index("CustomElementRegistry") }
        }
        ObjectRef::DomStringList(_) => const { crate::declare::interface_index("DOMStringList") },
        ObjectRef::IdbKeyRange(_) => const { crate::declare::interface_index("IDBKeyRange") },
        ObjectRef::IdbFactory(_) => const { crate::declare::interface_index("IDBFactory") },
        ObjectRef::IdbObjectStore(_) => const { crate::declare::interface_index("IDBObjectStore") },
        ObjectRef::IdbIndex(_) => const { crate::declare::interface_index("IDBIndex") },
        ObjectRef::IdbCursor(cursor) => {
            if cx.idb_cursor_key_only(cursor) {
                const { crate::declare::interface_index("IDBCursor") }
            } else {
                const { crate::declare::interface_index("IDBCursorWithValue") }
            }
        }
        ObjectRef::DataTransfer(_) => const { crate::declare::interface_index("DataTransfer") },
    }
}

/// A string result: one the function made, or one of the DOM's where it
/// is (`StrRef`: an attribute's value, a text's data; `Name`: one of its
/// names), which the front end borrows as it is given: no clone, so no
/// reference counted (an atomic add and subtract) when the front end has
/// its own string cached, nor the string's three words moved about.
pub enum DomStr<'gc> {
    Owned(DomString),
    InPlace(StrRef<'gc>),
    Name(NameId),
    /// Text the function computed for this call (a serialization), or a
    /// constant of the program's (a keyword): no string of the DOM's is
    /// made of it, the front end takes the text (`DomStr::fresh`).
    Fresh(std::borrow::Cow<'static, str>),
}

impl From<DomString> for DomStr<'_> {
    fn from(string: DomString) -> Self {
        Self::Owned(string)
    }
}

impl<'gc> From<StrRef<'gc>> for DomStr<'gc> {
    fn from(string: StrRef<'gc>) -> Self {
        Self::InPlace(string)
    }
}

impl DomStr<'_> {
    /// Text that is no string of the DOM's: a `String` computed for the
    /// call (moved, not copied), or a constant (`&'static str`: nothing
    /// allocated).
    pub fn fresh(text: impl Into<std::borrow::Cow<'static, str>>) -> Self {
        Self::Fresh(text.into())
    }

    /// Its text, for a result that has it inside another value.
    fn into_string(self) -> String {
        match self {
            Self::Owned(string) => string.to_str().into_owned(),
            Self::InPlace(string) => string.borrow().to_str().into_owned(),
            Self::Name(id) => names::string(id).to_str().into_owned(),
            Self::Fresh(text) => text.into_owned(),
        }
    }

    /// Always inlined: one call a string getter, into the front end's own
    /// inlined returns (left out of line, its call and the string moved
    /// to it cost a `getAttribute` some 40 instructions).
    #[inline(always)]
    fn give<O: OpFront>(self, op: &mut O) -> Option<O::PendingString> {
        match self {
            Self::Owned(string) => op.ret_string(&string),
            Self::InPlace(string) => op.ret_string(&string.borrow()),
            Self::Name(id) => op.ret_name(id),
            Self::Fresh(text) => op.ret_fresh_string(text),
        }
    }
}

/// A `DOMString?` result: none, or a string as `DomStr` has it.
pub struct NullableStr<'gc>(pub Option<DomStr<'gc>>);

impl From<Option<DomString>> for NullableStr<'_> {
    fn from(string: Option<DomString>) -> Self {
        Self(string.map(DomStr::Owned))
    }
}

impl<'gc> From<Option<StrRef<'gc>>> for NullableStr<'gc> {
    fn from(string: Option<StrRef<'gc>>) -> Self {
        Self(string.map(DomStr::InPlace))
    }
}

impl<'gc> From<Option<DomStr<'gc>>> for NullableStr<'gc> {
    fn from(string: Option<DomStr<'gc>>) -> Self {
        Self(string)
    }
}

/// `DOMString`: the function gets the argument's text, and returns a
/// string of the DOM (`DomStr`: kept, or where it is).
impl ArgType for DomString {
    const DESC: TypeDesc = TypeDesc::String;
    type Taken<T: FrontTypes> = T::Str;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a str;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<F::Str> {
        front.string_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a O::Str,
        _: usize,
    ) -> Result<&'a str, ApiError> {
        Ok(op.str_param(taken))
    }
}

impl RetType for DomString {
    const DESC: TypeDesc = TypeDesc::String;
    type Ret<'gc> = DomStr<'gc>;
    pending!(PendingString, finish_string);

    // As `DomStr::give`: inlined into the member's call.
    #[inline(always)]
    fn give<'gc, O: OpFront>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: DomStr<'gc>,
    ) -> Self::Pending<O> {
        value.give(op)
    }
}

/// WebIDL's `[EnforceRange] long` (`getImageData`'s, `putImageData`'s,
/// `createImageData`'s): `ToNumber`, its integer part, in `long`'s range;
/// `NaN`, the infinities and what is outside a `TypeError`.
pub struct EnforcedI32;

impl ArgType for EnforcedI32 {
    const DESC: TypeDesc = TypeDesc::I32;
    type Taken<T: FrontTypes> = i32;
    type Param<'a, 'gc, T: FrontTypes + 'a> = i32;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<i32> {
        let value = front.f64_arg(index, false)?;
        if !value.is_finite() {
            front.throw(ApiError::type_error(
                "Value is infinite and cannot be converted to a long.",
            ));
            return None;
        }
        let value = value.trunc() + 0.0;
        if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&value) {
            front.throw(ApiError::type_error(
                "Value is outside the 'long' value range.",
            ));
            return None;
        }
        Some(saturated_cast(value))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a i32,
        _: usize,
    ) -> Result<i32, ApiError> {
        Ok(*taken)
    }
}

/// A `Uint8ClampedArray`: as an argument, the script's own, as the front
/// end holds it (`Uint8ClampedArg`); as a result, the one an `ImageData`
/// holds (its `JsEdge`), the same each time.
pub struct Uint8ClampedArray;

impl ArgType for Uint8ClampedArray {
    const DESC: TypeDesc = TypeDesc::Uint8ClampedArray;
    type Taken<T: FrontTypes> = Uint8ClampedArg<T::Any>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Uint8ClampedArg<T::Any>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Uint8ClampedArg<F::Any>> {
        front.uint8_clamped_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Uint8ClampedArg<O::Any>,
        _: usize,
    ) -> Result<Uint8ClampedArg<O::Any>, ApiError> {
        Ok(*taken)
    }
}

impl RetType for Uint8ClampedArray {
    const DESC: TypeDesc = TypeDesc::Uint8ClampedArray;
    type Ret<'gc> = &'gc JsEdge;
    no_pending!();

    fn give<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, value: &'gc JsEdge) {
        op.ret_any(cx, value);
    }
}

/// A 2D context's `fillStyle` and `strokeStyle` (WebIDL's `(DOMString or
/// CanvasGradient or CanvasPattern)`): as an argument, a gradient's or a
/// pattern's wrapper is the object, anything else `ToString`ed; as a
/// result, the color serialized or the object.
pub struct CanvasStyleValue;

const CANVAS_STYLE_OBJECTS: &[&str] = &["CanvasGradient", "CanvasPattern"];

/// What a `CanvasStyleValue` argument is as the front end took it.
pub enum CanvasStyleTaken<N, S> {
    Gradient(N),
    Pattern(N),
    String(S),
}

/// What a `CanvasStyleValue` argument is in the operation.
pub enum CanvasStyleParam<'a, 'gc> {
    String(&'a str),
    Object(dom::CanvasStyleObject<'gc>),
}

/// What a `CanvasStyleValue` result is.
pub enum CanvasStyleRet<'gc> {
    String(DomStr<'gc>),
    Object(dom::CanvasStyleObject<'gc>),
}

impl ArgType for CanvasStyleValue {
    const DESC: TypeDesc = TypeDesc::StringOr(CANVAS_STYLE_OBJECTS);
    type Taken<T: FrontTypes> = CanvasStyleTaken<T::Node, T::Str>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = CanvasStyleParam<'a, 'gc>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<CanvasStyleTaken<F::Node, F::Str>> {
        if let Some(object) = front.object_if::<dom::CanvasGradient>(index) {
            return Some(CanvasStyleTaken::Gradient(object));
        }
        if let Some(object) = front.object_if::<dom::CanvasPattern>(index) {
            return Some(CanvasStyleTaken::Pattern(object));
        }
        front.string_arg(index).map(CanvasStyleTaken::String)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a CanvasStyleTaken<O::Node, O::Str>,
        _: usize,
    ) -> Result<CanvasStyleParam<'a, 'gc>, ApiError> {
        use dom::CanvasStyleObject;
        Ok(match taken {
            CanvasStyleTaken::Gradient(object) => {
                CanvasStyleParam::Object(CanvasStyleObject::Gradient(op.object(cx, object)))
            }
            CanvasStyleTaken::Pattern(object) => {
                CanvasStyleParam::Object(CanvasStyleObject::Pattern(op.object(cx, object)))
            }
            CanvasStyleTaken::String(string) => CanvasStyleParam::String(op.str_param(string)),
        })
    }
}

impl RetType for CanvasStyleValue {
    const DESC: TypeDesc = TypeDesc::StringOr(CANVAS_STYLE_OBJECTS);
    type Ret<'gc> = CanvasStyleRet<'gc>;
    no_prepared!();
    type Pending<F: FrontTypes> = (Option<F::PendingString>, Option<F::PendingObject>);

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, (string, object): Self::Pending<F>) {
        if let Some(string) = string {
            front.finish_string(string);
        }
        if let Some(object) = object {
            front.finish_object(object);
        }
    }

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: CanvasStyleRet<'gc>,
    ) -> Self::Pending<O> {
        use dom::CanvasStyleObject;
        match value {
            CanvasStyleRet::String(string) => (string.give(op), None),
            CanvasStyleRet::Object(CanvasStyleObject::Gradient(gradient)) => {
                (None, op.ret_object(cx, ObjectRef::CanvasGradient(gradient)))
            }
            CanvasStyleRet::Object(CanvasStyleObject::Pattern(pattern)) => {
                (None, op.ret_object(cx, ObjectRef::CanvasPattern(pattern)))
            }
        }
    }
}

/// WebIDL's `CanvasImageSource` (`drawImage`'s, `createPattern`'s `image`), of
/// the sources machopo has: an `<img>`, a `<video>`, a `<canvas>`, an
/// `OffscreenCanvas`, or an `ImageBitmap`; anything else is a `TypeError`.
pub struct CanvasImageSource;

/// What a [`CanvasImageSource`] is as taken by the front end.
pub enum CanvasImageSourceTaken<N> {
    Node(N),
    EventTarget(N),
    ImageBitmap(N),
}

/// What a [`CanvasImageSource`] resolves to inside an operation.
#[derive(Clone, Copy)]
pub enum CanvasImageSourceParam<'gc> {
    Node(NodeRef<'gc>),
    Offscreen(Gc<'gc, dom::EventTargetImpl>),
    ImageBitmap(Gc<'gc, dom::ImageBitmap>),
}

const CANVAS_IMAGE_SOURCE: &str =
    "(HTMLImageElement or HTMLVideoElement or HTMLCanvasElement or OffscreenCanvas or ImageBitmap)";

fn canvas_image_source_error(index: usize) -> ApiError {
    ApiError::type_error(format!(
        "parameter {} is not of type '{CANVAS_IMAGE_SOURCE}'.",
        index.saturating_add(1)
    ))
}

impl ArgType for CanvasImageSource {
    const DESC: TypeDesc = TypeDesc::Union(&[
        "HTMLImageElement",
        "HTMLVideoElement",
        "HTMLCanvasElement",
        "OffscreenCanvas",
        "ImageBitmap",
    ]);
    type Taken<T: FrontTypes> = CanvasImageSourceTaken<T::Node>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = CanvasImageSourceParam<'gc>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<CanvasImageSourceTaken<F::Node>> {
        if let Some(node) = front.object_if::<dom::Node>(index) {
            return Some(CanvasImageSourceTaken::Node(node));
        }
        if let Some(target) = front.object_if::<dom::EventTargetImpl>(index) {
            return Some(CanvasImageSourceTaken::EventTarget(target));
        }
        if let Some(bitmap) = front.object_if::<dom::ImageBitmap>(index) {
            return Some(CanvasImageSourceTaken::ImageBitmap(bitmap));
        }
        front.throw(canvas_image_source_error(index));
        None
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a CanvasImageSourceTaken<O::Node>,
        index: usize,
    ) -> Result<CanvasImageSourceParam<'gc>, ApiError> {
        match taken {
            CanvasImageSourceTaken::Node(node) => {
                let node = op.node(cx, node);
                if cx.is_img(node) || cx.is_video(node) || cx.is_canvas(node) {
                    return Ok(CanvasImageSourceParam::Node(node));
                }
            }
            CanvasImageSourceTaken::EventTarget(target) => {
                let target = op.object::<dom::EventTargetImpl>(cx, target);
                if cx.is_offscreen_canvas(target) {
                    return Ok(CanvasImageSourceParam::Offscreen(target));
                }
            }
            CanvasImageSourceTaken::ImageBitmap(bitmap) => {
                return Ok(CanvasImageSourceParam::ImageBitmap(
                    op.object::<dom::ImageBitmap>(cx, bitmap),
                ));
            }
        }
        Err(canvas_image_source_error(index))
    }
}

/// WebIDL's `(Blob or MediaSource)` (`URL.createObjectURL()`'s `obj`).
pub struct BlobOrMediaSource;

/// What a [`BlobOrMediaSource`] is as taken by the front end.
pub enum BlobOrMediaSourceTaken<N> {
    Blob(N),
    EventTarget(N),
}

/// What a [`BlobOrMediaSource`] is in the operation.
#[derive(Clone, Copy)]
pub enum BlobOrMediaSourceParam<'gc> {
    Blob(Gc<'gc, dom::Blob>),
    MediaSource(Gc<'gc, dom::EventTargetImpl>),
}

fn blob_or_media_source_error(index: usize) -> ApiError {
    ApiError::type_error(format!(
        "parameter {} is not of type '(Blob or MediaSource)'.",
        index.saturating_add(1)
    ))
}

impl ArgType for BlobOrMediaSource {
    const DESC: TypeDesc = TypeDesc::Union(&["Blob", "MediaSource"]);
    type Taken<T: FrontTypes> = BlobOrMediaSourceTaken<T::Node>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = BlobOrMediaSourceParam<'gc>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<BlobOrMediaSourceTaken<F::Node>> {
        if let Some(blob) = front.object_if::<dom::Blob>(index) {
            return Some(BlobOrMediaSourceTaken::Blob(blob));
        }
        if let Some(target) = front.object_if::<dom::EventTargetImpl>(index) {
            return Some(BlobOrMediaSourceTaken::EventTarget(target));
        }
        front.throw(blob_or_media_source_error(index));
        None
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a BlobOrMediaSourceTaken<O::Node>,
        index: usize,
    ) -> Result<BlobOrMediaSourceParam<'gc>, ApiError> {
        match taken {
            BlobOrMediaSourceTaken::Blob(blob) => {
                let blob = op.object::<dom::Blob>(cx, blob);
                Ok(BlobOrMediaSourceParam::Blob(blob))
            }
            BlobOrMediaSourceTaken::EventTarget(target) => {
                let target = op.object::<dom::EventTargetImpl>(cx, target);
                let source = cx.is_media_source(target).then_some(target);
                source
                    .map(BlobOrMediaSourceParam::MediaSource)
                    .ok_or_else(|| blob_or_media_source_error(index))
            }
        }
    }
}

/// WebIDL's `ImageBitmapSource` (`createImageBitmap`'s `image`).
pub struct ImageBitmapSource;

/// What an [`ImageBitmapSource`] is as taken by the front end.
pub enum ImageBitmapSourceTaken<N> {
    Node(N),
    EventTarget(N),
    ImageBitmap(N),
    Blob(N),
    ImageData(N),
}

/// What an [`ImageBitmapSource`] resolves to inside `createImageBitmap()`.
#[derive(Clone, Copy)]
pub enum ImageBitmapSourceParam<'gc> {
    Node(NodeRef<'gc>),
    Offscreen(Gc<'gc, dom::EventTargetImpl>),
    ImageBitmap(Gc<'gc, dom::ImageBitmap>),
    Blob(Gc<'gc, dom::Blob>),
    ImageData(Gc<'gc, dom::ImageData>),
}

const IMAGE_BITMAP_SOURCE: &str = "(HTMLImageElement or HTMLVideoElement or HTMLCanvasElement or OffscreenCanvas or ImageBitmap or Blob or ImageData)";

fn image_bitmap_source_error(index: usize) -> ApiError {
    ApiError::type_error(format!(
        "parameter {} is not of type '{IMAGE_BITMAP_SOURCE}'.",
        index.saturating_add(1)
    ))
}

impl ArgType for ImageBitmapSource {
    const DESC: TypeDesc = TypeDesc::Union(&[
        "HTMLImageElement",
        "HTMLVideoElement",
        "HTMLCanvasElement",
        "OffscreenCanvas",
        "ImageBitmap",
        "Blob",
        "ImageData",
    ]);
    type Taken<T: FrontTypes> = ImageBitmapSourceTaken<T::Node>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = ImageBitmapSourceParam<'gc>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<ImageBitmapSourceTaken<F::Node>> {
        if let Some(source) = take_tex_image_source(front, index) {
            return Some(source);
        }
        if let Some(blob) = front.object_if::<dom::Blob>(index) {
            return Some(ImageBitmapSourceTaken::Blob(blob));
        }
        front.throw(image_bitmap_source_error(index));
        None
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a ImageBitmapSourceTaken<O::Node>,
        index: usize,
    ) -> Result<ImageBitmapSourceParam<'gc>, ApiError> {
        image_bitmap_source_param(op, cx, taken).ok_or_else(|| image_bitmap_source_error(index))
    }
}

/// An [`ImageBitmapSource`] that no node or event target of another kind is.
fn image_bitmap_source_param<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    taken: &ImageBitmapSourceTaken<O::Node>,
) -> Option<ImageBitmapSourceParam<'gc>> {
    Some(match taken {
        ImageBitmapSourceTaken::Node(node) => {
            let node = op.node(cx, node);
            if !cx.is_img(node) && !cx.is_video(node) && !cx.is_canvas(node) {
                return None;
            }
            ImageBitmapSourceParam::Node(node)
        }
        ImageBitmapSourceTaken::EventTarget(target) => {
            let target = op.object::<dom::EventTargetImpl>(cx, target);
            if !cx.is_offscreen_canvas(target) {
                return None;
            }
            ImageBitmapSourceParam::Offscreen(target)
        }
        ImageBitmapSourceTaken::ImageBitmap(bitmap) => {
            ImageBitmapSourceParam::ImageBitmap(op.object::<dom::ImageBitmap>(cx, bitmap))
        }
        ImageBitmapSourceTaken::Blob(blob) => {
            ImageBitmapSourceParam::Blob(op.object::<dom::Blob>(cx, blob))
        }
        ImageBitmapSourceTaken::ImageData(image_data) => {
            ImageBitmapSourceParam::ImageData(op.object::<dom::ImageData>(cx, image_data))
        }
    })
}

/// WebGL's `TexImageSource`: an [`ImageBitmapSource`] that isn't a `Blob`.
pub struct TexImageSource;

fn take_tex_image_source<F: Front>(
    front: &mut F,
    index: usize,
) -> Option<ImageBitmapSourceTaken<F::Node>> {
    if let Some(node) = front.object_if::<dom::Node>(index) {
        return Some(ImageBitmapSourceTaken::Node(node));
    }
    if let Some(target) = front.object_if::<dom::EventTargetImpl>(index) {
        return Some(ImageBitmapSourceTaken::EventTarget(target));
    }
    if let Some(bitmap) = front.object_if::<dom::ImageBitmap>(index) {
        return Some(ImageBitmapSourceTaken::ImageBitmap(bitmap));
    }
    let image_data = front.object_if::<dom::ImageData>(index)?;
    Some(ImageBitmapSourceTaken::ImageData(image_data))
}

fn tex_image_source_error(index: usize) -> ApiError {
    ApiError::type_error(format!(
        "parameter {} is not of type '(ImageBitmap or ImageData or HTMLImageElement or HTMLCanvasElement or HTMLVideoElement or OffscreenCanvas)'.",
        index.saturating_add(1)
    ))
}

impl ArgType for TexImageSource {
    const DESC: TypeDesc = TypeDesc::Union(&[
        "ImageBitmap",
        "ImageData",
        "HTMLImageElement",
        "HTMLCanvasElement",
        "HTMLVideoElement",
        "OffscreenCanvas",
    ]);
    type Taken<T: FrontTypes> = ImageBitmapSourceTaken<T::Node>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = ImageBitmapSourceParam<'gc>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<ImageBitmapSourceTaken<F::Node>> {
        let source = take_tex_image_source(front, index);
        if source.is_none() {
            front.throw(tex_image_source_error(index));
        }
        source
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a ImageBitmapSourceTaken<O::Node>,
        index: usize,
    ) -> Result<ImageBitmapSourceParam<'gc>, ApiError> {
        image_bitmap_source_param(op, cx, taken).ok_or_else(|| tex_image_source_error(index))
    }
}

/// `new Path2D()`'s optional `(Path2D or DOMString)`: none if missing or
/// undefined; a `Path2D`'s wrapper is the path, anything else `ToString`.
pub struct OptionalPath2dOrString;

/// What an `OptionalPath2dOrString` is as the front end took it.
pub enum Path2dOrStringTaken<N, S> {
    Path(N),
    String(S),
}

/// What an `OptionalPath2dOrString` is in the operation.
pub enum Path2dOrString<'a, 'gc> {
    Path(Gc<'gc, dom::Path2d>),
    String(&'a str),
}

impl ArgType for OptionalPath2dOrString {
    const DESC: TypeDesc = TypeDesc::StringOr(&["Path2D"]);
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<Path2dOrStringTaken<T::Node, T::Str>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<Path2dOrString<'a, 'gc>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Self::Taken<F>> {
        if front.is_undefined(index) {
            return Some(None);
        }
        if let Some(path) = front.object_if::<dom::Path2d>(index) {
            return Some(Some(Path2dOrStringTaken::Path(path)));
        }
        front
            .string_arg(index)
            .map(|string| Some(Path2dOrStringTaken::String(string)))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a Self::Taken<O>,
        _: usize,
    ) -> Result<Option<Path2dOrString<'a, 'gc>>, ApiError> {
        Ok(taken.as_ref().map(|taken| match taken {
            Path2dOrStringTaken::Path(path) => Path2dOrString::Path(op.object(cx, path)),
            Path2dOrStringTaken::String(string) => Path2dOrString::String(op.str_param(string)),
        }))
    }
}

/// `roundRect`'s optional `radii` (`Front::round_rect_radii_arg`): the
/// radii as script gave them, one to four checked in the operation. Any
/// value to the table (its union converts any).
pub struct RoundRectRadii;

impl ArgType for RoundRectRadii {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Vec<Radius>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a [Radius];

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Vec<Radius>> {
        front.round_rect_radii_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Vec<Radius>,
        _: usize,
    ) -> Result<&'a [Radius], ApiError> {
        Ok(taken)
    }
}

/// `getKeyframes()`'s value: a new object for each keyframe, its members
/// in order (JS's only: keyframes are script objects).
pub struct Records;

impl RetType for Records {
    const DESC: TypeDesc = TypeDesc::Any;
    finished_after!(Vec<Vec<(String, DictValue)>>, finish_records);
}

/// A dictionary result whose members are given at run time (`getTiming()`,
/// `getComputedTiming()`: a `duration` a number or `"auto"`, a member
/// `null`).
pub struct DictionaryOut;

impl RetType for DictionaryOut {
    const DESC: TypeDesc = TypeDesc::Any;
    finished_after!(Vec<(&'static str, DictValue)>, finish_dictionary);
}

/// `animate()`'s options as the front end read them
/// (`Front::animation_options_arg`): a number is its duration.
#[derive(Debug, Clone)]
pub struct AnimationOptions {
    pub timing: animation::OptionalTiming,
    /// `composite`: machopo composites every effect as `replace`.
    pub composite: String,
    pub pseudo_element: Option<String>,
    pub id: String,
    /// `timeline`: missing (its document's) or a `DocumentTimeline`, not
    /// `null`.
    pub has_timeline: bool,
}

impl Default for AnimationOptions {
    fn default() -> Self {
        Self {
            timing: animation::OptionalTiming {
                duration: Some(animation::DurationInput::Text("auto".into())),
                fill: Some(animation::FillInput::Auto),
                ..Default::default()
            },
            composite: "replace".into(),
            pseudo_element: None,
            id: String::new(),
            has_timeline: true,
        }
    }
}

impl ArgType for AnimationOptions {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = AnimationOptions;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a AnimationOptions;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<AnimationOptions> {
        front.animation_options_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a AnimationOptions,
        _: usize,
    ) -> Result<&'a AnimationOptions, ApiError> {
        Ok(taken)
    }
}

/// `new KeyframeEffect()`'s options (`Front::effect_options_arg`).
pub struct EffectOptions;

impl ArgType for EffectOptions {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = AnimationOptions;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a AnimationOptions;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<AnimationOptions> {
        front.effect_options_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a AnimationOptions,
        _: usize,
    ) -> Result<&'a AnimationOptions, ApiError> {
        Ok(taken)
    }
}

/// `updateTiming()`'s `OptionalEffectTiming` (`Front::optional_timing_arg`).
pub struct OptionalTimingArg;

impl ArgType for OptionalTimingArg {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = animation::OptionalTiming;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a animation::OptionalTiming;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<animation::OptionalTiming> {
        front.optional_timing_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a animation::OptionalTiming,
        _: usize,
    ) -> Result<&'a animation::OptionalTiming, ApiError> {
        Ok(taken)
    }
}

/// `new Animation()`'s `timeline` (`AnimationTimeline?`, its absence its
/// document's): whether it has one (`Front::timeline_arg`).
pub struct TimelineArg;

impl ArgType for TimelineArg {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = bool;
    type Param<'a, 'gc, T: FrontTypes + 'a> = bool;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<bool> {
        front.timeline_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a bool,
        _: usize,
    ) -> Result<bool, ApiError> {
        Ok(*taken)
    }
}

/// `ready` and `finished`: `Promise<Animation>`, kept on the animation's
/// object (Blink's `ScriptPromiseProperty`).
pub struct AnimationPromise<'gc> {
    pub object: Gc<'gc, dom::EventTargetImpl>,
    /// `ready`'s, else `finished`'s.
    pub ready: bool,
    /// Its animation's is settled already: resolved at once.
    pub resolved: bool,
}

pub struct PromiseOfAnimation;

impl RetType for PromiseOfAnimation {
    const DESC: TypeDesc = TypeDesc::Promise("Animation");
    type Ret<'gc> = AnimationPromise<'gc>;
    no_prepared!();
    /// The animation's object rooted, its interface, which promise and
    /// whether it is resolved.
    type Pending<F: FrontTypes> = (Persistent<EventTargetImpl>, usize, bool, bool);

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        promise: AnimationPromise<'gc>,
    ) -> (Persistent<EventTargetImpl>, usize, bool, bool) {
        (
            Persistent::new(cx.gc, promise.object),
            interface_of(cx, ObjectRef::EventTarget(promise.object)),
            promise.ready,
            promise.resolved,
        )
    }

    #[inline(always)]
    fn finish<F: Front>(
        front: &mut F,
        (object, interface, ready, resolved): (Persistent<EventTargetImpl>, usize, bool, bool),
    ) {
        front.finish_animation_promise(object, interface, ready, resolved);
    }
}

/// `Animation`'s, `CSSTransition`'s and `CSSAnimation`'s objects: event
/// targets with an animation's data.
pub struct AnimationObject;

impl ObjectType for AnimationObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let target = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(
            cx.is_animation_object(target),
            "the front end's checks: `this` is an Animation"
        );
        target
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(object)
    }
}

impl ObjectType for dom::KeyframeEffectObject {
    type Ref<'gc> = Gc<'gc, dom::KeyframeEffectObject>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::KeyframeEffectObject>(cx)
            .expect("the front end's checks: `this` is an effect")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::KeyframeEffect(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::KeyframeEffectObject>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::KeyframeEffectObject>(cx, taken)
    }
}

impl ObjectType for dom::DocumentTimeline {
    type Ref<'gc> = Gc<'gc, dom::DocumentTimeline>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::DocumentTimeline>(cx)
            .expect("the front end's checks: `this` is a timeline")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::DocumentTimeline(object)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::DocumentTimeline>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::DocumentTimeline>(cx, taken)
    }
}

/// A keyframes argument (`animate()`'s `object? keyframes`), as the front
/// end read it (`Front::keyframes_arg`): processed by the member.
pub struct Keyframes;

impl ArgType for Keyframes {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<animation::ScriptKeyframes>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<&'a animation::ScriptKeyframes>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<animation::ScriptKeyframes>> {
        front.keyframes_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<animation::ScriptKeyframes>,
        _: usize,
    ) -> Result<Option<&'a animation::ScriptKeyframes>, ApiError> {
        Ok(taken.as_ref())
    }
}

/// `toBlob`'s `BlobCallback`: a function, kept by the front end; anything
/// else a `TypeError`.
pub struct BlobCallback;

impl ArgType for BlobCallback {
    const DESC: TypeDesc = TypeDesc::Function("BlobCallback");
    type Taken<T: FrontTypes> = Callback<T::Callback>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Callback<T::Callback>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Callback<F::Callback>> {
        front.function_arg(index, "BlobCallback")
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Callback<O::Callback>,
        _: usize,
    ) -> Result<Callback<O::Callback>, ApiError> {
        Ok(*taken)
    }
}

/// `hidden`'s `(boolean or unrestricted double or DOMString)?`, as WebIDL
/// converts it: null or undefined none, a boolean or a number as it is,
/// anything else `ToString`.
pub enum HiddenValue<S> {
    Bool(bool),
    Number(f64),
    String(S),
}

/// `hidden` as an argument (`HiddenValue`) and as a result: the string
/// `until-found` or a boolean.
pub struct Hidden;

impl ArgType for Hidden {
    const DESC: TypeDesc = TypeDesc::Any;
    type Taken<T: FrontTypes> = Option<HiddenValue<T::Str>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<HiddenValue<&'a str>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<HiddenValue<F::Str>>> {
        if front.is_null_or_undefined(index) {
            return Some(None);
        }
        if let Some(value) = front.bool_if(index) {
            return Some(Some(HiddenValue::Bool(value)));
        }
        if let Some(value) = front.number_if(index) {
            return Some(Some(HiddenValue::Number(value)));
        }
        front
            .string_arg(index)
            .map(|value| Some(HiddenValue::String(value)))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<HiddenValue<O::Str>>,
        _: usize,
    ) -> Result<Option<HiddenValue<&'a str>>, ApiError> {
        Ok(taken.as_ref().map(|value| match value {
            HiddenValue::Bool(value) => HiddenValue::Bool(*value),
            HiddenValue::Number(value) => HiddenValue::Number(*value),
            HiddenValue::String(value) => HiddenValue::String(op.str_param(value)),
        }))
    }
}

/// `hidden`'s state as its getter gives it.
pub enum HiddenState {
    /// Whether the attribute is there.
    Hidden(bool),
    /// In the hidden until found state: the string `until-found`.
    UntilFound,
}

impl RetType for Hidden {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = HiddenState;
    pending!(PendingString, finish_string);

    fn give<'gc, O: OpFront>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: HiddenState,
    ) -> Self::Pending<O> {
        match value {
            HiddenState::Hidden(hidden) => {
                op.ret_bool(hidden);
                None
            }
            HiddenState::UntilFound => DomStr::Owned(dom::DomString::new("until-found")).give(op),
        }
    }
}

/// `toDataURL`'s and `toBlob`'s `optional any quality`: its value if it
/// is a number (HTML reads nothing else), else none; no conversion, so it
/// runs no script.
pub struct NumberIfNumber;

impl ArgType for NumberIfNumber {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<f64>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<f64>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<f64>> {
        Some(front.number_if(index))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<f64>,
        _: usize,
    ) -> Result<Option<f64>, ApiError> {
        Ok(*taken)
    }
}

/// An optional `[Clamp] long long` (`slice`'s): none if missing or
/// undefined; else `ToNumber`, NaN 0, clamped to a safe integer's range
/// (±(2^53 − 1)) and rounded to the nearest, ties to even (WebIDL's
/// `ConvertToInt`). A number to the table (as `double`: no other member
/// takes a 64-bit integer).
pub struct OptionalClampedI64;

/// WebIDL's largest safe integer, `long long`'s bound with `[Clamp]`.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

impl ArgType for OptionalClampedI64 {
    const DESC: TypeDesc = TypeDesc::Double;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<i64>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<i64>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<i64>> {
        if front.is_undefined(index) {
            return Some(None);
        }
        let value = front.f64_arg(index, false)?;
        let value = if value.is_nan() {
            0.0
        } else {
            value
                .clamp(-MAX_SAFE_INTEGER, MAX_SAFE_INTEGER)
                .round_ties_even()
        };
        Some(Some(base::numerics::clamp_floor::<i64>(value)))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<i64>,
        _: usize,
    ) -> Result<Option<i64>, ApiError> {
        Ok(*taken)
    }
}

/// Where a message's transfer list is (`Front::message_arg`): an
/// argument (WebIDL's `optional sequence<object> transfer = []`: undefined
/// is none, anything that isn't a sequence a `TypeError`), an options
/// dictionary argument's `transfer` (`StructuredSerializeOptions`), or
/// either, the overloads of a port's `postMessage` told apart as WebIDL
/// does (an iterable object is the sequence).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferArg {
    Sequence(usize),
    Options(usize),
    SequenceOrOptions(usize),
}

/// WebIDL extended-attribute flags for `ArrayBuffer`, `ArrayBufferView`, and
/// `BufferSource` conversions (`[AllowShared]`, `[AllowResizable]`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BufferFlags {
    pub allow_shared: bool,
    pub allow_resizable: bool,
}

impl BufferFlags {
    /// Strict WebIDL default: rejects both shared and resizable buffers.
    pub const DEFAULT: Self = Self {
        allow_shared: false,
        allow_resizable: false,
    };

    /// Constructs flags for `[AllowShared]` and `[AllowResizable]`.
    pub const fn new(allow_shared: bool, allow_resizable: bool) -> Self {
        Self {
            allow_shared,
            allow_resizable,
        }
    }
}

/// WebIDL `ArrayBuffer` argument copied to bytes; `RESIZABLE` corresponds to
/// `[AllowResizable]`.
pub struct ArrayBufferInput<const RESIZABLE: bool>;

impl<const RESIZABLE: bool> ArgType for ArrayBufferInput<RESIZABLE> {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = Vec<u8>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a [u8];

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Vec<u8>> {
        front.array_buffer_arg(index, BufferFlags::new(false, RESIZABLE))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Vec<u8>,
        _: usize,
    ) -> Result<&'a [u8], ApiError> {
        Ok(taken.as_slice())
    }
}

/// WebIDL `ArrayBufferView` argument copied to bytes; `SHARED` and `RESIZABLE`
/// correspond to `[AllowShared]` and `[AllowResizable]`.
pub struct ArrayBufferViewInput<const SHARED: bool, const RESIZABLE: bool>;

impl<const SHARED: bool, const RESIZABLE: bool> ArgType
    for ArrayBufferViewInput<SHARED, RESIZABLE>
{
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = Vec<u8>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a [u8];

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Vec<u8>> {
        front.array_buffer_view_bytes_arg(index, BufferFlags::new(SHARED, RESIZABLE))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Vec<u8>,
        _: usize,
    ) -> Result<&'a [u8], ApiError> {
        Ok(taken.as_slice())
    }
}

/// WebIDL `BufferSource` (`ArrayBufferView or ArrayBuffer`, or
/// `AllowSharedBufferSource` when `SHARED` is `true`) copied to bytes.
pub struct BufferSourceArg<const SHARED: bool, const RESIZABLE: bool>;

impl<const SHARED: bool, const RESIZABLE: bool> ArgType for BufferSourceArg<SHARED, RESIZABLE> {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = T::Any;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Vec<u8>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<F::Any> {
        front.buffer_source_arg(index, BufferFlags::new(SHARED, RESIZABLE))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a O::Any,
        _: usize,
    ) -> Result<Vec<u8>, ApiError> {
        Ok(op.copy_buffer_source(*taken))
    }
}

impl<const SHARED: bool, const RESIZABLE: bool> ArgType
    for Option<BufferSourceArg<SHARED, RESIZABLE>>
{
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<T::Any>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<Vec<u8>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<F::Any>> {
        if front.is_undefined(index) {
            return Some(None);
        }
        front
            .buffer_source_arg(index, BufferFlags::new(SHARED, RESIZABLE))
            .map(Some)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<O::Any>,
        _: usize,
    ) -> Result<Option<Vec<u8>>, ApiError> {
        Ok(taken.map(|value| op.copy_buffer_source(value)))
    }
}

/// WebIDL `[AllowShared] Uint8Array` argument (`TextEncoder.encodeInto`):
/// validates `Uint8Array` (not other typed arrays or `DataView`) with
/// `allow_shared = true, allow_resizable = false`, yielding `byteLength`.
pub struct AllowSharedUint8Array;

impl ArgType for AllowSharedUint8Array {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = usize;
    type Param<'a, 'gc, T: FrontTypes + 'a> = usize;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<usize> {
        front.uint8_array_arg(index, BufferFlags::new(true, false))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a usize,
        _: usize,
    ) -> Result<usize, ApiError> {
        Ok(*taken)
    }
}

/// `[NewObject] Uint8Array` return value (`TextEncoder.encode`).
pub struct NewUint8Array;

impl RetType for NewUint8Array {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Vec<u8>;
    no_prepared!();
    type Pending<F: FrontTypes> = Vec<u8>;

    #[inline(always)]
    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, bytes: Vec<u8>) -> Vec<u8> {
        bytes
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, bytes: Vec<u8>) {
        front.finish_new_uint8_array(bytes);
    }
}

/// Nested `DOMPointInit` dictionary member (`DOMQuadInit.p1..p4`), reading
/// `w`, `x`, `y`, `z` in WebIDL lexical order.
impl DictMember for Option<crate::interfaces::DOMPointInit> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Self>> {
        match front.dict_dictionary(dict, member)? {
            Some(sub) => {
                let w = front.dict_number(&sub, const { MemberName::of("w") })?;
                let x = front.dict_number(&sub, const { MemberName::of("x") })?;
                let y = front.dict_number(&sub, const { MemberName::of("y") })?;
                let z = front.dict_number(&sub, const { MemberName::of("z") })?;
                Some(Some(Some(crate::interfaces::DOMPointInit { w, x, y, z })))
            }
            None => Some(None),
        }
    }
}

/// Decoded constructor argument for `DOMMatrix` / `DOMMatrixReadOnly`:
/// `optional (DOMString or sequence<unrestricted double>) init`.
#[derive(Debug, Clone, PartialEq)]
pub enum DomMatrixInitValue {
    Default,
    Sequence(Vec<f64>),
    String(String),
}

/// `optional (DOMString or sequence<unrestricted double>) init` argument.
pub struct DomMatrixInitArg;

impl ArgType for DomMatrixInitArg {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = DomMatrixInitValue;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a DomMatrixInitValue;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<DomMatrixInitValue> {
        front.dom_matrix_init_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a DomMatrixInitValue,
        _: usize,
    ) -> Result<&'a DomMatrixInitValue, ApiError> {
        Ok(taken)
    }
}

/// WebIDL `Float32Array` argument (`DOMMatrix.fromFloat32Array`), widened to `f64`.
pub struct Float32ArrayArg;

impl ArgType for Float32ArrayArg {
    const DESC: TypeDesc = TypeDesc::Any;
    type Taken<T: FrontTypes> = Vec<f64>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a [f64];

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Vec<f64>> {
        front.float32_array_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Vec<f64>,
        _: usize,
    ) -> Result<&'a [f64], ApiError> {
        Ok(taken)
    }
}

/// WebIDL `Float64Array` argument (`DOMMatrix.fromFloat64Array`).
pub struct Float64ArrayArg;

impl ArgType for Float64ArrayArg {
    const DESC: TypeDesc = TypeDesc::Any;
    type Taken<T: FrontTypes> = Vec<f64>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a [f64];

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Vec<f64>> {
        front.float64_array_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Vec<f64>,
        _: usize,
    ) -> Result<&'a [f64], ApiError> {
        Ok(taken)
    }
}

/// `[NewObject] Float32Array` return value (`DOMMatrixReadOnly.toFloat32Array`).
pub struct NewFloat32Array;

impl RetType for NewFloat32Array {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = [f32; 16];
    no_prepared!();
    type Pending<F: FrontTypes> = [f32; 16];

    #[inline(always)]
    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, values: [f32; 16]) -> [f32; 16] {
        values
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, values: [f32; 16]) {
        front.finish_new_float32_array(values);
    }
}

/// `[NewObject] Float64Array` return value (`DOMMatrixReadOnly.toFloat64Array`).
pub struct NewFloat64Array;

impl RetType for NewFloat64Array {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = [f64; 16];
    no_prepared!();
    type Pending<F: FrontTypes> = [f64; 16];

    #[inline(always)]
    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, values: [f64; 16]) -> [f64; 16] {
        values
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, values: [f64; 16]) {
        front.finish_new_float64_array(values);
    }
}

/// `[Default] object toJSON()` return value for `DOMQuad`, preserving the
/// four `[SameObject]` `DOMPoint` wrappers under `p1..p4`.
pub struct QuadJson;

impl RetType for QuadJson {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = [Gc<'gc, dom::DomPoint>; 4];
    no_prepared!();
    type Pending<F: FrontTypes> = [ObjectRoot; 4];

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        points: [Gc<'gc, dom::DomPoint>; 4],
    ) -> [ObjectRoot; 4] {
        points.map(|point| cx.root_object(ObjectRef::DomPoint(point)))
    }

    fn finish<F: Front>(front: &mut F, points: [ObjectRoot; 4]) {
        front.finish_quad_json(points);
    }
}

/// A member of what `toJSON()` gives (`JsonObject`).
pub enum JsonMember<'gc> {
    Value(DictValue),
    /// One that stays what it is: its own `toJSON()` is `JSON.stringify()`'s
    /// to call.
    Object(ObjectRef<'gc>),
    /// A `FrozenArray` of such.
    Objects(Vec<ObjectRef<'gc>>),
}

impl From<f64> for JsonMember<'_> {
    fn from(value: f64) -> Self {
        Self::Value(DictValue::Number(value))
    }
}

impl From<u32> for JsonMember<'_> {
    fn from(value: u32) -> Self {
        f64::from(value).into()
    }
}

impl From<DomStr<'_>> for JsonMember<'_> {
    fn from(value: DomStr<'_>) -> Self {
        Self::Value(DictValue::String(value.into_string()))
    }
}

/// An attribute that is always `null`.
impl From<()> for JsonMember<'_> {
    fn from((): ()) -> Self {
        Self::Value(DictValue::Null)
    }
}

impl<'gc> From<Gc<'gc, dom::PerformanceTiming>> for JsonMember<'gc> {
    fn from(object: Gc<'gc, dom::PerformanceTiming>) -> Self {
        Self::Object(object.into())
    }
}

impl<'gc> From<Vec<Gc<'gc, dom::PerformanceServerTiming>>> for JsonMember<'gc> {
    fn from(objects: Vec<Gc<'gc, dom::PerformanceServerTiming>>) -> Self {
        Self::Objects(objects.into_iter().map(ObjectRef::from).collect())
    }
}

/// A `JsonMember` once the operation is over (each object with its
/// interface).
pub enum PendingJson {
    Value(DictValue),
    Object(ObjectRoot, usize),
    Objects(Vec<(ObjectRoot, usize)>),
}

/// WebIDL's default `toJSON()`'s object, in the order its members are given.
pub struct JsonObject;

impl RetType for JsonObject {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Vec<(&'static str, JsonMember<'gc>)>;
    no_prepared!();
    type Pending<F: FrontTypes> = Vec<(&'static str, PendingJson)>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        members: Self::Ret<'gc>,
    ) -> Vec<(&'static str, PendingJson)> {
        let root = |object| (cx.root_object(object), interface_of(cx, object));
        let pending = |member| match member {
            JsonMember::Value(value) => PendingJson::Value(value),
            JsonMember::Object(object) => {
                let (root, interface) = root(object);
                PendingJson::Object(root, interface)
            }
            JsonMember::Objects(objects) => {
                PendingJson::Objects(objects.into_iter().map(root).collect())
            }
        };
        members
            .into_iter()
            .map(|(name, member)| (name, pending(member)))
            .collect()
    }

    fn finish<F: Front>(front: &mut F, members: Vec<(&'static str, PendingJson)>) {
        front.finish_json_object(members);
    }
}

/// Result payload of `TextEncoder.encodeInto`: bytes to write into arg 1 plus
/// `{ read, written }` counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodeIntoResult {
    pub read: usize,
    pub written: usize,
    pub bytes: Vec<u8>,
}

/// Return wrapper for `TextEncoder.encodeInto`: writes `bytes` into the
/// destination `[AllowShared] Uint8Array` (arg 1) and returns `{ read, written }`.
pub struct EncodeIntoWritten;

impl RetType for EncodeIntoWritten {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = EncodeIntoResult;
    no_prepared!();
    type Pending<F: FrontTypes> = EncodeIntoResult;

    #[inline(always)]
    fn give<'gc, O: OpFront>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        result: EncodeIntoResult,
    ) -> EncodeIntoResult {
        result
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, result: EncodeIntoResult) {
        front.finish_encode_into(result);
    }
}

/// Readable WebIDL aliases for [`ArrayBufferInput`], [`ArrayBufferViewInput`],
/// and [`BufferSourceArg`].
pub type ArrayBuffer = ArrayBufferInput<false>;
pub type AllowResizableArrayBuffer = ArrayBufferInput<true>;
pub type ArrayBufferView = ArrayBufferViewInput<false, false>;
pub type AllowSharedArrayBufferView = ArrayBufferViewInput<true, false>;
pub type AllowResizableArrayBufferView = ArrayBufferViewInput<false, true>;
pub type AllowSharedResizableArrayBufferView = ArrayBufferViewInput<true, true>;
pub type BufferSource = BufferSourceArg<false, false>;
pub type AllowSharedBufferSource = BufferSourceArg<true, false>;
pub type AllowResizableBufferSource = BufferSourceArg<false, true>;
pub type AllowSharedResizableBufferSource = BufferSourceArg<true, true>;

/// What an `ArrayBufferView` argument is (`Front::array_view_arg`): its
/// interface's name (`Uint8Array`, `DataView`), whether it is an integer
/// typed array, and how many bytes it views.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArrayViewArg {
    pub name: &'static str,
    pub integer: bool,
    pub byte_length: usize,
}

/// An `ArrayBufferView` the front end keeps for the call
/// (`getRandomValues`' argument), as what it is.
pub struct ArrayView;

impl ArgType for ArrayView {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = ArrayViewArg;
    type Param<'a, 'gc, T: FrontTypes + 'a> = ArrayViewArg;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<ArrayViewArg> {
        front.array_view_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a ArrayViewArg,
        _: usize,
    ) -> Result<ArrayViewArg, ApiError> {
        Ok(*taken)
    }
}

/// The `ArrayView` argument as a result, its bytes these now
/// (`OpFront::ret_filled_view`).
pub struct FilledView;

impl RetType for FilledView {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Vec<u8>;
    no_prepared!();
    type Pending<F: FrontTypes> = Vec<u8>;

    #[inline(always)]
    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, bytes: Vec<u8>) -> Vec<u8> {
        bytes
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, bytes: Vec<u8>) {
        front.finish_filled_view(bytes);
    }
}

/// `structuredClone`'s value and options, serialized by the front end
/// (`Front::clone_arg`).
pub struct CloneValue;

/// `CloneValue` as taken: the serialization, taken by the operation, and
/// the ports transferred.
pub struct CloneTaken<N> {
    payload: std::cell::Cell<Option<dom::SerializedMessage>>,
    ports: Vec<N>,
}

/// `CloneValue` in the operation.
pub struct CloneParam<'a, 'gc> {
    pub payload: &'a std::cell::Cell<Option<dom::SerializedMessage>>,
    pub ports: Vec<Gc<'gc, dom::EventTargetImpl>>,
}

impl ArgType for CloneValue {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = CloneTaken<T::Node>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = CloneParam<'a, 'gc>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<CloneTaken<F::Node>> {
        let (payload, ports) = front.clone_arg(index)?;
        Some(CloneTaken {
            payload: std::cell::Cell::new(Some(payload)),
            ports,
        })
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a CloneTaken<O::Node>,
        _: usize,
    ) -> Result<CloneParam<'a, 'gc>, ApiError> {
        Ok(CloneParam {
            payload: &taken.payload,
            ports: taken
                .ports
                .iter()
                .map(|port| op.object::<dom::EventTargetImpl>(cx, port))
                .collect(),
        })
    }
}

/// `structuredClone`'s result: a serialization and its ports, deserialized
/// by the front end in the current realm (`OpFront::ret_cloned`).
pub struct Cloned;

impl RetType for Cloned {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = (dom::SerializedMessage, Vec<Gc<'gc, dom::EventTargetImpl>>);
    no_prepared!();
    type Pending<F: FrontTypes> = (dom::SerializedMessage, Vec<(ObjectRoot, usize)>);

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        (payload, ports): Self::Ret<'gc>,
    ) -> Self::Pending<O> {
        let ports = ports
            .into_iter()
            .map(|port| {
                let object = ObjectRef::EventTarget(port);
                (cx.root_object(object), interface_of(cx, object))
            })
            .collect();
        (payload, ports)
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, (payload, ports): Self::Pending<F>) {
        front.finish_cloned(payload, ports);
    }
}

/// `FileReader.error`'s nullable `DOMException`: cached per failed read via
/// `Front::finish_reader_error`.
pub struct ReaderError;

impl RetType for ReaderError {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Gc<'gc, dom::EventTargetImpl>;
    no_prepared!();
    type Pending<F: FrontTypes> = Option<Persistent<EventTargetImpl>>;

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        reader: Gc<'gc, dom::EventTargetImpl>,
    ) -> Option<Persistent<EventTargetImpl>> {
        if cx.file_reader_has_error(reader) {
            Some(Persistent::new(cx.gc, reader))
        } else {
            op.ret_null();
            None
        }
    }

    fn finish<F: Front>(front: &mut F, pending: Option<Persistent<EventTargetImpl>>) {
        if let Some(reader) = pending {
            front.finish_reader_error(reader);
        }
    }
}

/// `FileReader.result`'s `(DOMString or ArrayBuffer)?` (the reader's
/// result as it stands): an `ArrayBuffer` the same one each time for a
/// read (`OpFront::ret_reader_buffer`).
pub struct ReaderResult;

/// What a `FileReader`'s `result` leaves for after the operation: a
/// string its engine has no copy of, or its buffer to make.
pub enum ReaderPending<S> {
    String(S),
    Buffer(Persistent<EventTargetImpl>),
}

impl RetType for ReaderResult {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Gc<'gc, dom::EventTargetImpl>;
    no_prepared!();
    type Pending<F: FrontTypes> = Option<ReaderPending<F::PendingString>>;

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        reader: Gc<'gc, dom::EventTargetImpl>,
    ) -> Self::Pending<O> {
        match cx.file_reader_result(reader) {
            dom::FileReaderResult::None => {
                op.ret_null();
                None
            }
            dom::FileReaderResult::Text(text) => op
                .ret_string(&DomString::new(&text))
                .map(ReaderPending::String),
            dom::FileReaderResult::Bytes(_) => {
                Some(ReaderPending::Buffer(Persistent::new(cx.gc, reader)))
            }
        }
    }

    fn finish<F: Front>(front: &mut F, pending: Self::Pending<F>) {
        match pending {
            Some(ReaderPending::String(string)) => front.finish_string(string),
            Some(ReaderPending::Buffer(reader)) => front.finish_reader_buffer(reader),
            None => {}
        }
    }
}

/// `XMLHttpRequest.response`'s `any`: `null`, string, `Blob`, `Document`, or a
/// cached `ArrayBuffer` / parsed JSON value (`Front::finish_xhr_response`).
pub struct XhrResponse;

/// What `XMLHttpRequest.response` leaves for after the operation.
pub enum XhrResponsePending<S, N, O> {
    String(S),
    Node(N),
    Object(O),
    Js(Persistent<EventTargetImpl>),
}

impl RetType for XhrResponse {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = crate::xhr::XhrResponseValue<'gc>;
    no_prepared!();
    type Pending<F: FrontTypes> =
        Option<XhrResponsePending<F::PendingString, F::PendingNode, F::PendingObject>>;

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: Self::Ret<'gc>,
    ) -> Self::Pending<O> {
        match value {
            crate::xhr::XhrResponseValue::Null => {
                op.ret_null();
                None
            }
            crate::xhr::XhrResponseValue::Text(text) => op
                .ret_string(&DomString::new(&text))
                .map(XhrResponsePending::String),
            crate::xhr::XhrResponseValue::Document(doc) => {
                op.ret_node(cx, doc).map(XhrResponsePending::Node)
            }
            crate::xhr::XhrResponseValue::Blob(blob) => op
                .ret_object(cx, ObjectRef::Blob(blob))
                .map(XhrResponsePending::Object),
            crate::xhr::XhrResponseValue::Js(xhr) => {
                Some(XhrResponsePending::Js(Persistent::new(cx.gc, xhr)))
            }
        }
    }

    fn finish<F: Front>(front: &mut F, pending: Self::Pending<F>) {
        match pending {
            Some(XhrResponsePending::String(string)) => front.finish_string(string),
            Some(XhrResponsePending::Node(node)) => front.finish_node(node),
            Some(XhrResponsePending::Object(object)) => front.finish_object(object),
            Some(XhrResponsePending::Js(xhr)) => front.finish_xhr_response(xhr),
            None => {}
        }
    }
}

/// WebIDL's `(DOMString or DOMHighResTimeStamp)` (User Timing's marks), as
/// the front end took it.
#[derive(Debug, Clone, PartialEq)]
pub enum StringOrNumber {
    String(String),
    Number(f64),
}

/// A dictionary member `(DOMString or DOMHighResTimeStamp)` with no
/// default: none if it is missing.
impl DictMember for Option<StringOrNumber> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Option<StringOrNumber>>> {
        Some(front.dict_string_or_number(dict, member)?.map(Some))
    }
}

/// A dictionary member `any` structured-serialized as it is read (User
/// Timing's `detail`): none if it is missing (its default, `null`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Serialized(pub dom::StoredSerializedValue);

impl DictMember for Option<Serialized> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Option<Serialized>>> {
        Some(
            front
                .dict_serialized(dict, member)?
                .map(|bytes| Some(Serialized(bytes))),
        )
    }
}

/// `measure()`'s `(DOMString or PerformanceMeasureOptions)`, optional: the
/// options for an object, null or undefined (WebIDL's union with a
/// dictionary), the start mark's name for anything else; none if missing.
pub struct MeasureStart;

/// `MeasureStart` as taken and in the operation.
pub enum MeasureStartArg<S> {
    None,
    Mark(S),
    Options(crate::interfaces::PerformanceMeasureOptions),
}

impl ArgType for MeasureStart {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = MeasureStartArg<T::Str>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = MeasureStartParam<'a>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<MeasureStartArg<F::Str>> {
        // Missing or undefined: not given (WebIDL's optional argument).
        if front.is_undefined(index) {
            return Some(MeasureStartArg::None);
        }
        if front.is_dictionary_like(index) {
            return crate::interfaces::PerformanceMeasureOptions::read(front, index)
                .map(MeasureStartArg::Options);
        }
        front.string_arg(index).map(MeasureStartArg::Mark)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a MeasureStartArg<O::Str>,
        _: usize,
    ) -> Result<MeasureStartParam<'a>, ApiError> {
        Ok(match taken {
            MeasureStartArg::None => MeasureStartParam::None,
            MeasureStartArg::Mark(mark) => MeasureStartParam::Mark(op.str_param(mark)),
            MeasureStartArg::Options(options) => MeasureStartParam::Options(options),
        })
    }
}

pub enum MeasureStartParam<'a> {
    None,
    Mark(&'a str),
    Options(&'a crate::interfaces::PerformanceMeasureOptions),
}

/// Performance Timeline's `PerformanceObserverCallback`, as
/// `MutationCallback`.
pub struct PerformanceObserverCallback;

impl ArgType for PerformanceObserverCallback {
    const DESC: TypeDesc = TypeDesc::Function("PerformanceObserverCallback");
    type Taken<T: FrontTypes> = Callback<T::Callback>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Callback<T::Callback>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Callback<F::Callback>> {
        front.function_arg(index, "PerformanceObserverCallback")
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Callback<O::Callback>,
        _: usize,
    ) -> Result<Callback<O::Callback>, ApiError> {
        Ok(*taken)
    }
}

/// W3C Reporting API's `ReportingObserverCallback`, as
/// `PerformanceObserverCallback`.
pub struct ReportingObserverCallback;

impl ArgType for ReportingObserverCallback {
    const DESC: TypeDesc = TypeDesc::Function("ReportingObserverCallback");
    type Taken<T: FrontTypes> = Callback<T::Callback>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Callback<T::Callback>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Callback<F::Callback>> {
        front.function_arg(index, "ReportingObserverCallback")
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Callback<O::Callback>,
        _: usize,
    ) -> Result<Callback<O::Callback>, ApiError> {
        Ok(*taken)
    }
}

/// A mark's or measure's `detail` (`any`): `OpFront::ret_entry_detail`.
pub struct EntryDetail;

impl RetType for EntryDetail {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Gc<'gc, dom::PerformanceEntry>;
    no_prepared!();
    type Pending<F: FrontTypes> = Persistent<dom::PerformanceEntry>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        cx: &ApiCx<'_, 'gc>,
        entry: Self::Ret<'gc>,
    ) -> Persistent<dom::PerformanceEntry> {
        Persistent::new(cx.gc, entry)
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, entry: Persistent<dom::PerformanceEntry>) {
        front.finish_entry_detail(entry);
    }
}

macro_rules! marked_objects {
    ($($(#[$meta:meta])* $name:ident: $ty:ty, $check:ident, $what:literal, $variant:ident;)*) => {$(
        $(#[$meta])*
        pub struct $name;

        impl ObjectType for $name {
            type Ref<'gc> = Gc<'gc, $ty>;

            #[inline]
            fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
                let object = op
                    .this_as::<$ty>(cx)
                    .expect(concat!("the front end's checks: `this` is ", $what));
                debug_assert!($check(cx, object), concat!("the front end's checks: `this` is ", $what));
                object
            }

            fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
                ObjectRef::$variant(object)
            }
        }
    )*};
}

fn is_performance<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_performance(target)
}

fn is_entry_of<'gc>(
    cx: &ApiCx<'_, 'gc>,
    entry: Gc<'gc, dom::PerformanceEntry>,
    of: &[dom::PerformanceEntryType],
) -> bool {
    of.contains(&cx.performance_entry_type(entry))
}

fn is_mark<'gc>(cx: &ApiCx<'_, 'gc>, entry: Gc<'gc, dom::PerformanceEntry>) -> bool {
    is_entry_of(cx, entry, &[dom::PerformanceEntryType::Mark])
}

fn is_measure<'gc>(cx: &ApiCx<'_, 'gc>, entry: Gc<'gc, dom::PerformanceEntry>) -> bool {
    is_entry_of(cx, entry, &[dom::PerformanceEntryType::Measure])
}

fn is_navigation<'gc>(cx: &ApiCx<'_, 'gc>, entry: Gc<'gc, dom::PerformanceEntry>) -> bool {
    is_entry_of(cx, entry, &[dom::PerformanceEntryType::Navigation])
}

fn has_network_times<'gc>(cx: &ApiCx<'_, 'gc>, entry: Gc<'gc, dom::PerformanceEntry>) -> bool {
    is_entry_of(
        cx,
        entry,
        &[
            dom::PerformanceEntryType::Resource,
            dom::PerformanceEntryType::Navigation,
        ],
    )
}

fn is_any_entry<'gc>(_: &ApiCx<'_, 'gc>, _: Gc<'gc, dom::PerformanceEntry>) -> bool {
    true
}

fn is_timing<'gc>(cx: &ApiCx<'_, 'gc>, timing: Gc<'gc, dom::PerformanceTiming>) -> bool {
    cx.performance_timing_kind(timing) == dom::PerformanceTimingKind::Timing
}

fn is_legacy_navigation<'gc>(cx: &ApiCx<'_, 'gc>, timing: Gc<'gc, dom::PerformanceTiming>) -> bool {
    cx.performance_timing_kind(timing) == dom::PerformanceTimingKind::Navigation
}

fn is_confidence<'gc>(cx: &ApiCx<'_, 'gc>, timing: Gc<'gc, dom::PerformanceTiming>) -> bool {
    matches!(
        cx.performance_timing_kind(timing),
        dom::PerformanceTimingKind::Confidence(_)
    )
}

marked_objects! {
    /// A window's `performance`: an event target with its data.
    PerformanceObject: dom::EventTargetImpl, is_performance, "a performance", EventTarget;
    PerformanceEntryObject: dom::PerformanceEntry, is_any_entry, "a performance entry", PerformanceEntry;
    PerformanceMarkObject: dom::PerformanceEntry, is_mark, "a mark", PerformanceEntry;
    PerformanceMeasureObject: dom::PerformanceEntry, is_measure, "a measure", PerformanceEntry;
    /// A resource entry, or a navigation entry.
    ResourceTimingObject: dom::PerformanceEntry, has_network_times, "a resource entry", PerformanceEntry;
    /// A navigation entry.
    NavigationTimingObject: dom::PerformanceEntry, is_navigation, "a navigation entry", PerformanceEntry;
    PerformanceTimingObject: dom::PerformanceTiming, is_timing, "performance.timing", PerformanceTiming;
    PerformanceNavigationObject: dom::PerformanceTiming, is_legacy_navigation, "performance.navigation", PerformanceTiming;
    ConfidenceObject: dom::PerformanceTiming, is_confidence, "a confidence", PerformanceTiming;
    /// An abort signal: an event target with its state.
    AbortSignalObject: dom::EventTargetImpl, is_abort_signal, "an abort signal", EventTarget;
    /// A wake lock's sentinel: an event target with its data.
    WakeLockSentinelObject: dom::EventTargetImpl, is_wake_lock_sentinel, "a wake lock sentinel", EventTarget;
    /// A `Notification`: an event target with its data.
    NotificationObject: dom::EventTargetImpl, is_notification, "a notification", EventTarget;
    /// A `PermissionStatus`: an event target with its data.
    PermissionStatusObject: dom::EventTargetImpl, is_permission_status, "a permission status", EventTarget;
    /// A navigator's `connection`: an event target of its window's.
    NetworkInformationObject: dom::EventTargetImpl, is_network_information, "a network information", EventTarget;
    /// A navigator's `clipboard`: an event target of its window's.
    ClipboardObject: dom::EventTargetImpl, is_clipboard, "a clipboard", EventTarget;
    /// A screen's `orientation`: an event target of its window's.
    ScreenOrientationObject: dom::EventTargetImpl, is_screen_orientation, "a screen orientation", EventTarget;
    /// A window's `visualViewport`: an event target of its window's.
    VisualViewportObject: dom::EventTargetImpl, is_visual_viewport, "a visual viewport", EventTarget;
    /// An `OffscreenCanvas`: an event target with its bitmap dimensions and context mode.
    OffscreenCanvasObject: dom::EventTargetImpl, is_offscreen_canvas, "an OffscreenCanvas", EventTarget;
    /// A document's `FontFaceSet` (`document.fonts`).
    FontFaceSetObject: dom::EventTargetImpl, is_font_face_set, "a FontFaceSet", EventTarget;
    MediaSourceObject: dom::EventTargetImpl, is_media_source, "a MediaSource", EventTarget;
    SourceBufferListObject: dom::EventTargetImpl, is_source_buffer_list, "a SourceBufferList", EventTarget;
    TextTrackObject: dom::EventTargetImpl, is_text_track, "a TextTrack", EventTarget;
    TextTrackListObject: dom::EventTargetImpl, is_text_track_list, "a TextTrackList", EventTarget;
    /// `GeolocationPosition`'s and `GeolocationCoordinates`': none is made
    /// (machopo has no position), so the front end's check stops every call.
    NoPositionObject: dom::GeolocationPositionError, no_position, "a geolocation position", GeolocationPositionError;
    /// An interface none of whose objects is made (`NotRestoredReasons`:
    /// machopo has no back-forward cache): the front end's check stops every
    /// call.
    NoObject: dom::GeolocationPositionError, no_position, "an object", GeolocationPositionError;
}

fn is_abort_signal<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_abort_signal(target)
}

fn is_wake_lock_sentinel<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_wake_lock_sentinel(target)
}

fn is_notification<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_notification(target)
}

fn is_permission_status<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_permission_status(target)
}

fn is_network_information<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_network_information(target)
}

fn is_clipboard<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_clipboard(target)
}

fn is_screen_orientation<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_screen_orientation(target)
}

fn is_visual_viewport<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_visual_viewport(target)
}

fn is_offscreen_canvas<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_offscreen_canvas(target)
}

fn is_font_face_set<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_font_face_set(target)
}

fn is_media_source<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_media_source(target)
}

fn is_text_track<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_text_track(target)
}

fn is_text_track_list<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_text_track_list(target)
}

fn is_source_buffer_list<'gc>(cx: &ApiCx<'_, 'gc>, target: Gc<'gc, dom::EventTargetImpl>) -> bool {
    cx.is_source_buffer_list(target)
}

/// `SourceBuffer`'s objects. As an argument one is any event target: the member looks at
/// which.
pub struct SourceBufferObject;

impl ObjectType for SourceBufferObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let buffer = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(
            cx.is_source_buffer(buffer),
            "the front end's checks: `this` is a SourceBuffer"
        );
        buffer
    }

    fn object<'gc>(buffer: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(buffer)
    }

    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::EventTargetImpl>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::EventTargetImpl>(cx, taken)
    }
}

fn no_position<'gc>(_: &ApiCx<'_, 'gc>, _: Gc<'gc, dom::GeolocationPositionError>) -> bool {
    false
}

impl ObjectType for dom::IdleDeadline {
    type Ref<'gc> = Gc<'gc, dom::IdleDeadline>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::IdleDeadline>(cx)
            .expect("the front end's checks: `this` is an idle deadline")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::IdleDeadline(object)
    }
}

impl ObjectType for dom::Geolocation {
    type Ref<'gc> = Gc<'gc, dom::Geolocation>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Geolocation>(cx)
            .expect("the front end's checks: `this` is a geolocation")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Geolocation(object)
    }
}

impl ObjectType for dom::GeolocationPositionError {
    type Ref<'gc> = Gc<'gc, dom::GeolocationPositionError>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::GeolocationPositionError>(cx)
            .expect("the front end's checks: `this` is a geolocation position error")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::GeolocationPositionError(object)
    }
}

impl ObjectType for dom::WakeLock {
    type Ref<'gc> = Gc<'gc, dom::WakeLock>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::WakeLock>(cx)
            .expect("the front end's checks: `this` is a wake lock")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::WakeLock(object)
    }
}

impl ObjectType for dom::Permissions {
    type Ref<'gc> = Gc<'gc, dom::Permissions>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Permissions>(cx)
            .expect("the front end's checks: `this` is a permissions")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Permissions(object)
    }
}

impl ObjectType for dom::StorageManager {
    type Ref<'gc> = Gc<'gc, dom::StorageManager>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::StorageManager>(cx)
            .expect("the front end's checks: `this` is a storage manager")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::StorageManager(object)
    }
}

impl ObjectType for dom::Scheduling {
    type Ref<'gc> = Gc<'gc, dom::Scheduling>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Scheduling>(cx)
            .expect("the front end's checks: `this` is a scheduling")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Scheduling(object)
    }
}

impl ObjectType for dom::NavigatorUAData {
    type Ref<'gc> = Gc<'gc, dom::NavigatorUAData>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::NavigatorUAData>(cx)
            .expect("the front end's checks: `this` is a NavigatorUAData")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::NavigatorUAData(object)
    }
}

impl ObjectType for dom::PluginArray {
    type Ref<'gc> = Gc<'gc, dom::PluginArray>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::PluginArray>(cx)
            .expect("the front end's checks: `this` is a PluginArray")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::PluginArray(object)
    }
}

impl ObjectType for dom::MimeTypeArray {
    type Ref<'gc> = Gc<'gc, dom::MimeTypeArray>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::MimeTypeArray>(cx)
            .expect("the front end's checks: `this` is a MimeTypeArray")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::MimeTypeArray(object)
    }
}

impl ObjectType for dom::Plugin {
    type Ref<'gc> = Gc<'gc, dom::Plugin>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Plugin>(cx)
            .expect("the front end's checks: `this` is a Plugin")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Plugin(object)
    }
}

impl ObjectType for dom::MimeType {
    type Ref<'gc> = Gc<'gc, dom::MimeType>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::MimeType>(cx)
            .expect("the front end's checks: `this` is a MimeType")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::MimeType(object)
    }
}

/// Required WebIDL `sequence<DOMString>` argument (`getHighEntropyValues(hints)`).
pub struct StringSequence;

impl ArgType for StringSequence {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = Vec<String>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a [String];

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Vec<String>> {
        front.string_sequence_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Vec<String>,
        _: usize,
    ) -> Result<&'a [String], ApiError> {
        Ok(taken.as_slice())
    }
}

pub use site::user_agent::BrandVersion;

/// Engine-independent `UADataValues` / `UALowEntropyJSON` payload produced by
/// `NavigatorUAData.toJSON()` and `NavigatorUAData.getHighEntropyValues()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UaDataValues {
    pub brands: Vec<BrandVersion>,
    pub mobile: bool,
    pub platform: String,
    pub architecture: Option<String>,
    pub bitness: Option<String>,
    pub form_factors: Option<Vec<String>>,
    pub full_version_list: Option<Vec<BrandVersion>>,
    pub model: Option<String>,
    pub platform_version: Option<String>,
    pub ua_full_version: Option<String>,
    pub wow64: Option<bool>,
}

impl UaDataValues {
    pub fn low_entropy(meta: &site::user_agent::UserAgentMetadata) -> Self {
        Self {
            brands: meta.brands.clone(),
            mobile: meta.mobile,
            platform: meta.platform.clone(),
            architecture: None,
            bitness: None,
            form_factors: None,
            full_version_list: None,
            model: None,
            platform_version: None,
            ua_full_version: None,
            wow64: None,
        }
    }
}

/// `FrozenArray<NavigatorUABrandVersion>` result (`NavigatorUAData.brands`).
pub struct UaBrands;

impl RetType for UaBrands {
    const DESC: TypeDesc = TypeDesc::Any;
    finished_after!(Vec<BrandVersion>, finish_ua_brands);
}

/// One `CSSContainerCondition` dictionary item (`{ name, query }`).
pub struct ContainerConditionItem {
    pub name: String,
    pub query: String,
}

/// `FrozenArray<CSSContainerCondition>` result (`CSSContainerRule.conditions`).
pub struct ContainerConditions;

impl RetType for ContainerConditions {
    const DESC: TypeDesc = TypeDesc::FrozenArray("CSSContainerCondition");
    finished_after!(Vec<ContainerConditionItem>, finish_container_conditions);
}

/// `UALowEntropyJSON` dictionary result (`NavigatorUAData.toJSON()`).
pub struct UaLowEntropyJson;

impl RetType for UaLowEntropyJson {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = UaDataValues;
    no_prepared!();
    type Pending<F: FrontTypes> = UaDataValues;

    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, value: UaDataValues) -> UaDataValues {
        value
    }

    fn finish<F: Front>(front: &mut F, value: UaDataValues) {
        front.finish_ua_data_values(value, false);
    }
}

/// `Promise<UADataValues>` result (`NavigatorUAData.getHighEntropyValues()`).
pub struct UaDataValuesPromise;

impl RetType for UaDataValuesPromise {
    const DESC: TypeDesc = TypeDesc::Promise("UADataValues");
    type Ret<'gc> = UaDataValues;
    no_prepared!();
    type Pending<F: FrontTypes> = UaDataValues;

    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, value: UaDataValues) -> UaDataValues {
        value
    }

    fn finish<F: Front>(front: &mut F, value: UaDataValues) {
        front.finish_ua_data_values(value, true);
    }
}

impl ObjectType for dom::Screen {
    type Ref<'gc> = Gc<'gc, dom::Screen>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Screen>(cx)
            .expect("the front end's checks: `this` is a screen")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Screen(object)
    }
}

impl ObjectType for dom::BarProp {
    type Ref<'gc> = Gc<'gc, dom::BarProp>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::BarProp>(cx)
            .expect("the front end's checks: `this` is a bar prop")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::BarProp(object)
    }
}

impl ObjectType for dom::Storage {
    type Ref<'gc> = Gc<'gc, dom::Storage>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Storage>(cx)
            .expect("the front end's checks: `this` is a storage")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Storage(object)
    }

    /// `initStorageEvent`'s `storageArea`.
    fn take_arg<F: Front>(front: &mut F, index: usize, interface: &str) -> Option<Option<F::Node>> {
        front.object_arg::<dom::Storage>(index, interface)
    }

    fn arg<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, taken: &O::Node) -> Self::Ref<'gc> {
        op.object::<dom::Storage>(cx, taken)
    }
}

impl ObjectType for dom::AbortController {
    type Ref<'gc> = Gc<'gc, dom::AbortController>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::AbortController>(cx)
            .expect("the front end's checks: `this` is an abort controller")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::AbortController(object)
    }
}

impl ObjectType for dom::Headers {
    type Ref<'gc> = Gc<'gc, dom::Headers>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Headers>(cx)
            .expect("the front end's checks: `this` is a headers")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Headers(object)
    }
}

impl ObjectType for dom::Request {
    type Ref<'gc> = Gc<'gc, dom::Request>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Request>(cx)
            .expect("the front end's checks: `this` is a request")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Request(object)
    }
}

impl ObjectType for dom::Response {
    type Ref<'gc> = Gc<'gc, dom::Response>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Response>(cx)
            .expect("the front end's checks: `this` is a response")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Response(object)
    }
}

impl ObjectType for dom::PerformanceObserver {
    type Ref<'gc> = Gc<'gc, dom::PerformanceObserver>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::PerformanceObserver>(cx)
            .expect("the front end's checks: `this` is a performance observer")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::PerformanceObserver(object)
    }
}

impl ObjectType for dom::PerformanceObserverEntryList {
    type Ref<'gc> = Gc<'gc, dom::PerformanceObserverEntryList>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::PerformanceObserverEntryList>(cx)
            .expect("the front end's checks: `this` is an entry list")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::PerformanceObserverEntryList(object)
    }
}

impl ObjectType for dom::PerformanceServerTiming {
    type Ref<'gc> = Gc<'gc, dom::PerformanceServerTiming>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::PerformanceServerTiming>(cx)
            .expect("the front end's checks: `this` is a server timing")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::PerformanceServerTiming(object)
    }
}

impl ObjectType for dom::ReportingObserver {
    type Ref<'gc> = Gc<'gc, dom::ReportingObserver>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::ReportingObserver>(cx)
            .expect("the front end's checks: `this` is a reporting observer")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::ReportingObserver(object)
    }
}

impl ObjectType for dom::Report {
    type Ref<'gc> = Gc<'gc, dom::Report>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Report>(cx)
            .expect("the front end's checks: `this` is a report")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Report(object)
    }
}

impl ObjectType for dom::ReportBody {
    type Ref<'gc> = Gc<'gc, dom::ReportBody>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::ReportBody>(cx)
            .expect("the front end's checks: `this` is a report body")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::ReportBody(object)
    }
}

/// `TestReportBody`'s objects: [`dom::ReportBody`] instances whose payload is
/// [`dom::ReportBodyKind::Test`].
pub struct TestReportBodyObject;

impl ObjectType for TestReportBodyObject {
    type Ref<'gc> = Gc<'gc, dom::ReportBody>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let body = op
            .this_as::<dom::ReportBody>(cx)
            .expect("the front end's checks: `this` is a report body");
        debug_assert!(
            matches!(cx.report_body_kind(body), dom::ReportBodyKind::Test { .. }),
            "the front end's checks: `this` is a TestReportBody"
        );
        body
    }

    fn object<'gc>(body: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::ReportBody(body)
    }
}

/// `CSPViolationReportBody`'s objects: [`dom::ReportBody`] instances whose
/// payload is [`dom::ReportBodyKind::CspViolation`].
pub struct CspViolationReportBodyObject;

impl ObjectType for CspViolationReportBodyObject {
    type Ref<'gc> = Gc<'gc, dom::ReportBody>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let body = op
            .this_as::<dom::ReportBody>(cx)
            .expect("the front end's checks: `this` is a report body");
        debug_assert!(
            matches!(
                cx.report_body_kind(body),
                dom::ReportBodyKind::CspViolation(_)
            ),
            "the front end's checks: `this` is a CSPViolationReportBody"
        );
        body
    }

    fn object<'gc>(body: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::ReportBody(body)
    }
}

/// `COEPReportBody`'s objects: [`dom::ReportBody`] instances whose payload is
/// [`dom::ReportBodyKind::Coep`].
pub struct CoepReportBodyObject;

impl ObjectType for CoepReportBodyObject {
    type Ref<'gc> = Gc<'gc, dom::ReportBody>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let body = op
            .this_as::<dom::ReportBody>(cx)
            .expect("the front end's checks: `this` is a report body");
        debug_assert!(
            matches!(cx.report_body_kind(body), dom::ReportBodyKind::Coep(_)),
            "the front end's checks: `this` is a COEPReportBody"
        );
        body
    }

    fn object<'gc>(body: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::ReportBody(body)
    }
}

/// A result that is always `null` (`FileReader.error`'s `DOMException?`:
/// reading bytes in memory doesn't fail).
pub struct AlwaysNull;

impl RetType for AlwaysNull {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = ();
    no_pending!();

    fn give<'gc, O: OpFront>(op: &mut O, _: &ApiCx<'_, 'gc>, (): ()) {
        op.ret_null();
    }
}

/// `File`'s objects: blobs with a file's name and time.
pub struct FileObject;

impl ObjectType for FileObject {
    type Ref<'gc> = Gc<'gc, dom::Blob>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::Blob>(cx)
            .expect("the front end's checks: `this` is a blob")
    }

    fn object<'gc>(blob: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Blob(blob)
    }
}

/// `FileReader`'s objects: event targets with a reader's data.
pub struct FileReaderObject;

impl ObjectType for FileReaderObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let reader = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(
            cx.is_file_reader(reader),
            "the front end's checks: `this` is a FileReader"
        );
        reader
    }

    fn object<'gc>(reader: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(reader)
    }
}

/// `XMLHttpRequestEventTarget`'s objects: `XMLHttpRequest` or `XMLHttpRequestUpload`.
pub struct XhrEventTargetObject;

impl ObjectType for XhrEventTargetObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let target = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(
            cx.is_xhr(target) || cx.is_xhr_upload(target),
            "the front end's checks: `this` is an XMLHttpRequestEventTarget"
        );
        target
    }

    fn object<'gc>(target: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(target)
    }
}

/// `XMLHttpRequestUpload`'s objects: event targets with upload data.
pub struct XhrUploadObject;

impl ObjectType for XhrUploadObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let upload = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(
            cx.is_xhr_upload(upload),
            "the front end's checks: `this` is an XMLHttpRequestUpload"
        );
        upload
    }

    fn object<'gc>(upload: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(upload)
    }
}

/// `XMLHttpRequest`'s objects: event targets with XHR data.
pub struct XhrObject;

impl ObjectType for XhrObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let xhr = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(
            cx.is_xhr(xhr),
            "the front end's checks: `this` is an XMLHttpRequest"
        );
        xhr
    }

    fn object<'gc>(xhr: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(xhr)
    }
}

/// `IDBVersionChangeEvent`'s objects: events carrying version-change payload.
pub struct IdbVersionChangeEventObject;

impl ObjectType for IdbVersionChangeEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.idb_version_change_event_data(event).is_some(),
            "the front end's checks: `this` is an IDBVersionChangeEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

impl ObjectType for dom::DomStringList {
    type Ref<'gc> = Gc<'gc, dom::DomStringList>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::DomStringList>(cx)
            .expect("the front end's checks: `this` is a DOMStringList")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::DomStringList(object)
    }
}

impl ObjectType for dom::IdbKeyRange {
    type Ref<'gc> = Gc<'gc, dom::IdbKeyRange>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::IdbKeyRange>(cx)
            .expect("the front end's checks: `this` is an IDBKeyRange")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::IdbKeyRange(object)
    }
}

impl ObjectType for dom::IdbFactory {
    type Ref<'gc> = Gc<'gc, dom::IdbFactory>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::IdbFactory>(cx)
            .expect("the front end's checks: `this` is an IDBFactory")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::IdbFactory(object)
    }
}

/// `IDBRequest` (and `IDBOpenDBRequest`) event targets.
pub struct IdbRequestObject;

impl ObjectType for IdbRequestObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let target = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(cx.is_idb_request(target));
        target
    }

    fn object<'gc>(target: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(target)
    }
}

/// `IDBOpenDBRequest` event targets.
pub struct IdbOpenDbRequestObject;

impl ObjectType for IdbOpenDbRequestObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let target = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(cx.is_idb_open_db_request(target));
        target
    }

    fn object<'gc>(target: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(target)
    }
}

/// `IDBDatabase` event targets.
pub struct IdbDatabaseObject;

impl ObjectType for IdbDatabaseObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let target = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(cx.is_idb_database(target));
        target
    }

    fn object<'gc>(target: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(target)
    }
}

/// `IDBTransaction` event targets.
pub struct IdbTransactionObject;

impl ObjectType for IdbTransactionObject {
    type Ref<'gc> = Gc<'gc, dom::EventTargetImpl>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let target = op
            .this_as::<dom::EventTargetImpl>(cx)
            .expect("the front end's checks: `this` is an event target");
        debug_assert!(cx.is_idb_transaction(target));
        target
    }

    fn object<'gc>(target: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::EventTarget(target)
    }
}

/// Raw UTF-16 `DOMString` preserving unpaired surrogates.
pub struct IdbUtf16;

impl ArgType for IdbUtf16 {
    const DESC: TypeDesc = TypeDesc::String;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = Vec<u16>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a [u16];

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Vec<u16>> {
        front.idb_utf16_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Vec<u16>,
        _: usize,
    ) -> Result<&'a [u16], ApiError> {
        Ok(taken.as_slice())
    }
}

impl RetType for IdbUtf16 {
    const DESC: TypeDesc = TypeDesc::String;
    type Ret<'gc> = Vec<u16>;
    no_prepared!();
    type Pending<F: FrontTypes> = Vec<u16>;

    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, value: Vec<u16>) -> Vec<u16> {
        value
    }

    fn finish<F: Front>(front: &mut F, value: Vec<u16>) {
        front.finish_idb_utf16(value);
    }
}

/// Nullable raw UTF-16 `DOMString?` preserving unpaired surrogates.
pub struct IdbOptUtf16;

impl RetType for IdbOptUtf16 {
    const DESC: TypeDesc = TypeDesc::NullableString;
    type Ret<'gc> = Option<Vec<u16>>;
    no_prepared!();
    type Pending<F: FrontTypes> = Option<Vec<u16>>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: Option<Vec<u16>>,
    ) -> Option<Vec<u16>> {
        value
    }

    fn finish<F: Front>(front: &mut F, value: Option<Vec<u16>>) {
        front.finish_idb_opt_utf16(value);
    }
}

/// `(DOMString or sequence<DOMString>)` in raw UTF-16 code units.
pub struct IdbStoreNames;

impl ArgType for IdbStoreNames {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = Vec<Vec<u16>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a [Vec<u16>];

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Vec<Vec<u16>>> {
        front.idb_store_names_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Vec<Vec<u16>>,
        _: usize,
    ) -> Result<&'a [Vec<u16>], ApiError> {
        Ok(taken.as_slice())
    }
}

/// JS value converted to a canonical encoded IndexedDB key.
pub struct IdbKeyArg;

impl ArgType for IdbKeyArg {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = Result<protocol::indexed_db::EncodedIdbKey, ()>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Result<&'a protocol::indexed_db::EncodedIdbKey, ()>;

    fn take<F: Front>(
        front: &mut F,
        index: usize,
    ) -> Option<Result<protocol::indexed_db::EncodedIdbKey, ()>> {
        front.idb_key_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Result<protocol::indexed_db::EncodedIdbKey, ()>,
        _: usize,
    ) -> Result<Result<&'a protocol::indexed_db::EncodedIdbKey, ()>, ApiError> {
        Ok(match taken {
            Ok(key) => Ok(key),
            Err(()) => Err(()),
        })
    }
}

impl ObjectType for dom::IdbObjectStore {
    type Ref<'gc> = Gc<'gc, dom::IdbObjectStore>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::IdbObjectStore>(cx)
            .expect("the front end's checks: `this` is an IDBObjectStore")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::IdbObjectStore(object)
    }
}

impl ObjectType for dom::IdbIndex {
    type Ref<'gc> = Gc<'gc, dom::IdbIndex>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::IdbIndex>(cx)
            .expect("the front end's checks: `this` is an IDBIndex")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::IdbIndex(object)
    }
}

impl ObjectType for dom::IdbCursor {
    type Ref<'gc> = Gc<'gc, dom::IdbCursor>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        op.this_as::<dom::IdbCursor>(cx)
            .expect("the front end's checks: `this` is an IDBCursor")
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::IdbCursor(object)
    }
}

/// Marker `ObjectType` for WebIDL subinterface `IDBCursorWithValue : IDBCursor`.
pub struct IdbCursorWithValueObject;

impl ObjectType for IdbCursorWithValueObject {
    type Ref<'gc> = Gc<'gc, dom::IdbCursor>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let cursor = op
            .this_as::<dom::IdbCursor>(cx)
            .expect("the front end's checks: `this` is an IDBCursorWithValue");
        debug_assert!(!cx.idb_cursor_key_only(cursor));
        cursor
    }

    fn object<'gc>(object: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::IdbCursor(object)
    }
}

/// Required `(DOMString or sequence<DOMString>)` argument for
/// `IDBObjectStore.createIndex(name, keyPath, options)`.
pub struct IdbReqKeyPathArg;

impl ArgType for IdbReqKeyPathArg {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = protocol::indexed_db::IdbKeyPath;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a protocol::indexed_db::IdbKeyPath;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<protocol::indexed_db::IdbKeyPath> {
        front.idb_required_key_path_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a protocol::indexed_db::IdbKeyPath,
        _: usize,
    ) -> Result<&'a protocol::indexed_db::IdbKeyPath, ApiError> {
        Ok(taken)
    }
}

/// Optional IndexedDB key argument (`IDBCursor.continue(key)`): `undefined`
/// maps to `None`; any other supplied value is converted without throwing so
/// algorithm preconditions run before `DataError`.
pub struct IdbOptKeyArg;

impl ArgType for IdbOptKeyArg {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<Result<protocol::indexed_db::EncodedIdbKey, ()>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> =
        Option<Result<&'a protocol::indexed_db::EncodedIdbKey, ()>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Self::Taken<F>> {
        front.idb_opt_key_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Self::Taken<O>,
        _: usize,
    ) -> Result<Self::Param<'a, 'gc, O>, ApiError> {
        Ok(taken.as_ref().map(|res| match res {
            Ok(key) => Ok(key),
            Err(()) => Err(()),
        }))
    }
}

/// Required `[EnforceRange] unsigned long` count for `IDBCursor.advance(count)`.
pub struct IdbReqEnforceRangeU32;

impl ArgType for IdbReqEnforceRangeU32 {
    const DESC: TypeDesc = TypeDesc::Double;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = Option<u32>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<u32>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<u32>> {
        front.idb_enforce_range_u32_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<u32>,
        _: usize,
    ) -> Result<Option<u32>, ApiError> {
        Ok(*taken)
    }
}

/// Prepared `IDBCursor.update(value)` payload serialized after precondition checks.
pub struct IdbCursorUpdateInput;

impl ArgType for IdbCursorUpdateInput {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> =
        Result<crate::indexed_db::IdbPreparedCursorUpdate, crate::indexed_db::IdbPutFailure>;
    type Param<'a, 'gc, T: FrontTypes + 'a> =
        Result<&'a crate::indexed_db::IdbPreparedCursorUpdate, crate::indexed_db::IdbPutFailure>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Self::Taken<F>> {
        front.idb_cursor_update_input_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Self::Taken<O>,
        _: usize,
    ) -> Result<Self::Param<'a, 'gc, O>, ApiError> {
        Ok(match taken {
            Ok(prepared) => Ok(prepared),
            Err(failure) => Err(*failure),
        })
    }
}

/// Optional `(DOMString or sequence<DOMString>)?` dictionary member for
/// `IDBObjectStoreParameters.keyPath`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct IdbKeyPathMember(pub Option<protocol::indexed_db::IdbKeyPath>);

impl DictMember for Option<IdbKeyPathMember> {
    fn read<F: DictFront>(
        front: &mut F,
        dict: &F::Dict,
        member: MemberName,
    ) -> Option<Option<Option<IdbKeyPathMember>>> {
        Some(
            front
                .dict_idb_key_path(dict, member)?
                .map(|value| Some(IdbKeyPathMember(value))),
        )
    }
}

/// Required IndexedDB key or `IDBKeyRange` query parameter.
pub struct IdbQueryArg;

impl ArgType for IdbQueryArg {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> = Result<protocol::indexed_db::IdbKeyRange, ()>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Result<&'a protocol::indexed_db::IdbKeyRange, ()>;

    fn take<F: Front>(
        front: &mut F,
        index: usize,
    ) -> Option<Result<protocol::indexed_db::IdbKeyRange, ()>> {
        front.idb_query_arg(index, false)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Result<protocol::indexed_db::IdbKeyRange, ()>,
        _: usize,
    ) -> Result<Result<&'a protocol::indexed_db::IdbKeyRange, ()>, ApiError> {
        Ok(match taken {
            Ok(range) => Ok(range),
            Err(()) => Err(()),
        })
    }
}

/// Optional IndexedDB key or `IDBKeyRange` query parameter (`undefined`/`null`
/// map to an unbounded key range).
pub struct IdbOptQueryArg;

impl ArgType for IdbOptQueryArg {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Result<protocol::indexed_db::IdbKeyRange, ()>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Result<&'a protocol::indexed_db::IdbKeyRange, ()>;

    fn take<F: Front>(
        front: &mut F,
        index: usize,
    ) -> Option<Result<protocol::indexed_db::IdbKeyRange, ()>> {
        front.idb_query_arg(index, true)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Result<protocol::indexed_db::IdbKeyRange, ()>,
        _: usize,
    ) -> Result<Result<&'a protocol::indexed_db::IdbKeyRange, ()>, ApiError> {
        Ok(match taken {
            Ok(range) => Ok(range),
            Err(()) => Err(()),
        })
    }
}

/// Optional `[EnforceRange] unsigned long` count parameter for `getAll` and
/// `getAllKeys`.
pub struct IdbEnforceRangeU32;

impl ArgType for IdbEnforceRangeU32 {
    const DESC: TypeDesc = TypeDesc::Double;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<u32>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<u32>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<u32>> {
        front.idb_enforce_range_u32_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<u32>,
        _: usize,
    ) -> Result<Option<u32>, ApiError> {
        Ok(*taken)
    }
}

/// Prepared `IDBObjectStore.put(value, key)` / `add(value, key)` payload
/// reading argument `index` (`value`) and optional argument `index + 1` (`key`).
pub struct IdbPutInput;

impl ArgType for IdbPutInput {
    const DESC: TypeDesc = TypeDesc::Any;
    const UNDEFINED_IS_DEFAULT: bool = false;
    type Taken<T: FrontTypes> =
        Result<crate::indexed_db::IdbPreparedPut, crate::indexed_db::IdbPutFailure>;
    type Param<'a, 'gc, T: FrontTypes + 'a> =
        Result<&'a crate::indexed_db::IdbPreparedPut, crate::indexed_db::IdbPutFailure>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Self::Taken<F>> {
        front.idb_put_input_arg(index, index.saturating_add(1))
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Self::Taken<O>,
        _: usize,
    ) -> Result<Self::Param<'a, 'gc, O>, ApiError> {
        Ok(match taken {
            Ok(prepared) => Ok(prepared),
            Err(failure) => Err(*failure),
        })
    }
}

/// `IDBObjectStore.keyPath` and `IDBIndex.keyPath` getter return type.
pub struct IdbKeyPathRet;

impl RetType for IdbKeyPathRet {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = crate::indexed_db::IdbKeyPathOwner;
    no_prepared!();
    type Pending<F: FrontTypes> = crate::indexed_db::IdbKeyPathOwner;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: crate::indexed_db::IdbKeyPathOwner,
    ) -> crate::indexed_db::IdbKeyPathOwner {
        value
    }

    fn finish<F: Front>(front: &mut F, owner: crate::indexed_db::IdbKeyPathOwner) {
        front.finish_idb_key_path(owner);
    }
}

/// Nullable `IDBRequest.source` getter return type (`IDBObjectStore`,
/// `IDBIndex`, `IDBCursor`, or `null`).
pub struct IdbRequestSource;

impl RetType for IdbRequestSource {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Option<crate::indexed_db::IdbSourceObject>;
    no_prepared!();
    type Pending<F: FrontTypes> = Option<crate::indexed_db::IdbSourceObject>;

    fn give<'gc, O: OpFront>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: Option<crate::indexed_db::IdbSourceObject>,
    ) -> Option<crate::indexed_db::IdbSourceObject> {
        if value.is_none() {
            op.ret_null();
        }
        value
    }

    fn finish<F: Front>(front: &mut F, source: Option<crate::indexed_db::IdbSourceObject>) {
        if let Some(source) = source {
            front.finish_idb_source_object(source);
        }
    }
}

/// Non-nullable `IDBCursor.source` getter return type (`IDBObjectStore` or
/// `IDBIndex`).
pub struct IdbCursorSource;

impl RetType for IdbCursorSource {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = crate::indexed_db::IdbSourceObject;
    no_prepared!();
    type Pending<F: FrontTypes> = crate::indexed_db::IdbSourceObject;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: crate::indexed_db::IdbSourceObject,
    ) -> crate::indexed_db::IdbSourceObject {
        value
    }

    fn finish<F: Front>(front: &mut F, source: crate::indexed_db::IdbSourceObject) {
        front.finish_idb_source_object(source);
    }
}

/// `IDBCursor.key` getter return type.
pub struct IdbCursorKey;

impl RetType for IdbCursorKey {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Persistent<dom::IdbCursor>;
    no_prepared!();
    type Pending<F: FrontTypes> = Persistent<dom::IdbCursor>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: Persistent<dom::IdbCursor>,
    ) -> Persistent<dom::IdbCursor> {
        value
    }

    fn finish<F: Front>(front: &mut F, cursor: Persistent<dom::IdbCursor>) {
        front.finish_idb_cursor_field(cursor, crate::indexed_db::IdbCursorField::Key);
    }
}

/// `IDBCursor.primaryKey` getter return type.
pub struct IdbCursorPrimaryKey;

impl RetType for IdbCursorPrimaryKey {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Persistent<dom::IdbCursor>;
    no_prepared!();
    type Pending<F: FrontTypes> = Persistent<dom::IdbCursor>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: Persistent<dom::IdbCursor>,
    ) -> Persistent<dom::IdbCursor> {
        value
    }

    fn finish<F: Front>(front: &mut F, cursor: Persistent<dom::IdbCursor>) {
        front.finish_idb_cursor_field(cursor, crate::indexed_db::IdbCursorField::PrimaryKey);
    }
}

/// `IDBCursorWithValue.value` getter return type.
pub struct IdbCursorValue;

impl RetType for IdbCursorValue {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Persistent<dom::IdbCursor>;
    no_prepared!();
    type Pending<F: FrontTypes> = Persistent<dom::IdbCursor>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: Persistent<dom::IdbCursor>,
    ) -> Persistent<dom::IdbCursor> {
        value
    }

    fn finish<F: Front>(front: &mut F, cursor: Persistent<dom::IdbCursor>) {
        front.finish_idb_cursor_field(cursor, crate::indexed_db::IdbCursorField::Value);
    }
}

/// Optional `[EnforceRange] unsigned long long` for `IDBFactory.open`.
pub struct IdbEnforceRangeU64;

impl ArgType for IdbEnforceRangeU64 {
    const DESC: TypeDesc = TypeDesc::Double;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<u64>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<u64>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<u64>> {
        front.idb_enforce_range_u64_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<u64>,
        _: usize,
    ) -> Result<Option<u64>, ApiError> {
        Ok(*taken)
    }
}

/// Cached `IDBKeyRange.lower` / `upper` getter return type.
pub struct IdbKeyRangeBound;

impl RetType for IdbKeyRangeBound {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = (Persistent<dom::IdbKeyRange>, bool);
    no_prepared!();
    type Pending<F: FrontTypes> = (Persistent<dom::IdbKeyRange>, bool);

    fn give<'gc, O: OpFront>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: (Persistent<dom::IdbKeyRange>, bool),
    ) -> (Persistent<dom::IdbKeyRange>, bool) {
        value
    }

    fn finish<F: Front>(front: &mut F, (range, is_upper): (Persistent<dom::IdbKeyRange>, bool)) {
        front.finish_idb_key_range_bound(range, is_upper);
    }
}

/// `IDBRequest.result` getter return type.
pub struct IdbRequestResult;

impl RetType for IdbRequestResult {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Persistent<EventTargetImpl>;
    no_prepared!();
    type Pending<F: FrontTypes> = Persistent<EventTargetImpl>;

    fn give<'gc, O: OpFront>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: Persistent<EventTargetImpl>,
    ) -> Persistent<EventTargetImpl> {
        value
    }

    fn finish<F: Front>(front: &mut F, request: Persistent<EventTargetImpl>) {
        front.finish_idb_request_result(request);
    }
}

/// Cached nullable `DOMException?` getter return type for `IDBRequest.error`
/// and `IDBTransaction.error`.
pub struct IdbDomError;

impl RetType for IdbDomError {
    const DESC: TypeDesc = TypeDesc::Any;
    type Ret<'gc> = Option<crate::indexed_db::IdbDomErrorValue>;
    no_prepared!();
    type Pending<F: FrontTypes> = Option<crate::indexed_db::IdbDomErrorValue>;

    fn give<'gc, O: OpFront>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: Option<crate::indexed_db::IdbDomErrorValue>,
    ) -> Option<crate::indexed_db::IdbDomErrorValue> {
        if value.is_none() {
            op.ret_null();
        }
        value
    }

    fn finish<F: Front>(front: &mut F, value: Option<crate::indexed_db::IdbDomErrorValue>) {
        if let Some(err) = value {
            front.finish_idb_dom_error(err.target, err.name, err.message);
        }
    }
}

/// Pending `Promise<sequence<IDBDatabaseInfo>>` returned by `IDBFactory.databases()`.
pub struct IdbDatabasesPromise;

impl RetType for IdbDatabasesPromise {
    const DESC: TypeDesc = TypeDesc::Promise("any");
    type Ret<'gc> = u64;
    no_prepared!();
    type Pending<F: FrontTypes> = u64;

    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, promise: u64) -> u64 {
        promise
    }

    fn finish<F: Front>(front: &mut F, promise: u64) {
        front.finish_pending_promise(promise, false);
    }
}

/// `ProgressEvent`'s objects: events with its data.
pub struct ProgressEventObject;

impl ObjectType for ProgressEventObject {
    type Ref<'gc> = Gc<'gc, dom::Event>;

    #[inline]
    fn this<'gc, O: OpFront>(op: &mut O, cx: &ApiCx<'_, 'gc>, _: usize) -> Self::Ref<'gc> {
        let event = op
            .this_as::<dom::Event>(cx)
            .expect("the front end's checks: `this` is an event");
        debug_assert!(
            cx.progress_event_data(event).is_some(),
            "the front end's checks: `this` is a ProgressEvent"
        );
        event
    }

    fn object<'gc>(event: Self::Ref<'gc>) -> ObjectRef<'gc> {
        ObjectRef::Event(event)
    }
}

/// What `Front::string_pairs_arg` took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StringPairsArg {
    /// Each item's strings (a pair's, if it has two).
    Sequences(Vec<Vec<String>>),
    Record(Vec<(String, String)>),
    String(String),
}

/// An optional `(sequence<sequence<USVString>> or record<USVString,
/// USVString> or USVString)` whose default is the empty string
/// (`URLSearchParams`' init), as `Front::string_pairs_arg` takes it.
pub struct StringPairs;

/// `StringPairs` in the operation.
pub enum StringPairsInit<'a> {
    Sequences(&'a [Vec<String>]),
    Record(&'a [(String, String)]),
    String(&'a str),
}

impl ArgType for StringPairs {
    const DESC: TypeDesc = TypeDesc::StringPairs;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<StringPairsArg>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = StringPairsInit<'a>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<StringPairsArg>> {
        if front.is_undefined(index) {
            return Some(None);
        }
        front.string_pairs_arg(index).map(Some)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        _: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<StringPairsArg>,
        _: usize,
    ) -> Result<StringPairsInit<'a>, ApiError> {
        Ok(match taken {
            None => StringPairsInit::String(""),
            Some(StringPairsArg::Sequences(items)) => StringPairsInit::Sequences(items),
            Some(StringPairsArg::Record(entries)) => StringPairsInit::Record(entries),
            Some(StringPairsArg::String(string)) => StringPairsInit::String(string),
        })
    }
}

/// An optional `sequence<BlobPart>` (`new Blob()`'s): none if missing or
/// undefined; each item as the front end took it (`Front::blob_parts_arg`),
/// a blob made the DOM's in the operation.
pub struct BlobParts;

/// A part of a blob, in the operation.
pub enum BlobPart<'a, 'gc> {
    String(&'a str),
    Bytes(&'a [u8]),
    Blob(Gc<'gc, dom::Blob>),
}

impl ArgType for BlobParts {
    const DESC: TypeDesc = TypeDesc::Sequence("BlobPart");
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<Vec<BlobPartArg<T::Node>>>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Vec<BlobPart<'a, 'gc>>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Self::Taken<F>> {
        front.blob_parts_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        taken: &'a Self::Taken<O>,
        _: usize,
    ) -> Result<Vec<BlobPart<'a, 'gc>>, ApiError> {
        Ok(taken
            .iter()
            .flatten()
            .map(|part| match part {
                BlobPartArg::String(string) => BlobPart::String(string),
                BlobPartArg::Bytes(bytes) => BlobPart::Bytes(bytes),
                BlobPartArg::Blob(blob) => BlobPart::Blob(op.object::<dom::Blob>(cx, blob)),
            })
            .collect())
    }
}

/// WebIDL's `Promise<undefined>` (`scrollTo()`): a new promise, resolved
/// once the member's steps are done; a failure rejects it.
pub struct PromiseOfUndefined;

impl RetType for PromiseOfUndefined {
    const DESC: TypeDesc = TypeDesc::Promise("undefined");
    type Ret<'gc> = ();
    no_prepared!();
    type Pending<F: FrontTypes> = ();

    #[inline(always)]
    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, (): ()) {}

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, (): ()) {
        front.finish_resolved_undefined();
    }
}

/// WebIDL's `Promise<USVString>` (`text()`): a new promise, resolved with
/// the string; the JS wrapper converts thrown errors into rejections.
pub struct PromiseOfString;

impl RetType for PromiseOfString {
    const DESC: TypeDesc = TypeDesc::Promise("USVString");
    finished_after!(DomString, finish_resolved_string);
}

/// WebIDL's `Promise<ArrayBuffer>` (`arrayBuffer()`), or with `VIEW`
/// `Promise<Uint8Array>` (`bytes()`): a new promise, resolved with a new
/// buffer of the bytes; the JS wrapper converts thrown errors into rejections.
pub struct PromiseOfBytes<const VIEW: bool>;

impl<const VIEW: bool> RetType for PromiseOfBytes<VIEW> {
    const DESC: TypeDesc = TypeDesc::Promise(if VIEW { "Uint8Array" } else { "ArrayBuffer" });
    type Ret<'gc> = Vec<u8>;
    no_prepared!();
    type Pending<F: FrontTypes> = Vec<u8>;

    #[inline(always)]
    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, value: Vec<u8>) -> Vec<u8> {
        value
    }

    #[inline(always)]
    fn finish<F: Front>(front: &mut F, value: Vec<u8>) {
        front.finish_resolved_bytes(value, VIEW);
    }
}

pub type PromiseOfArrayBuffer = PromiseOfBytes<false>;
pub type PromiseOfUint8Array = PromiseOfBytes<true>;

/// Return value of Fetch body mixin readers (`text()`, `json()`,
/// `arrayBuffer()`, `bytes()`, `blob()`, `formData()`): immediately resolved
/// when backed by inline bytes, linked to a pending remote blob promise, or
/// drained from a materialized JS `ReadableStream`.
pub enum BodyOutcome<T> {
    Ready(T),
    Pending(u64),
    PendingStream {
        target: ObjectRoot,
        promise: u64,
        kind: crate::BlobReadKind,
    },
}

/// Deferred front-end payload accompanying [`BodyOutcome`].
pub enum BodyOutcomePending<P> {
    Ready(P),
    Pending(u64),
    PendingStream {
        target: ObjectRoot,
        promise: u64,
        kind: crate::BlobReadKind,
    },
}

/// Adapts an immediately-resolved promise [`RetType`] to also support pending
/// asynchronous settlement without altering microtask ordering for inline bodies.
pub struct PromiseOrPending<R>(PhantomData<R>);

impl<R: RetType> RetType for PromiseOrPending<R> {
    const DESC: TypeDesc = R::DESC;
    type Ret<'gc> = BodyOutcome<R::Ret<'gc>>;
    no_prepared!();
    type Pending<F: FrontTypes> = BodyOutcomePending<R::Pending<F>>;

    fn give<'gc, O: OpFront>(
        op: &mut O,
        cx: &ApiCx<'_, 'gc>,
        value: BodyOutcome<R::Ret<'gc>>,
    ) -> BodyOutcomePending<R::Pending<O>> {
        match value {
            BodyOutcome::Ready(ready) => BodyOutcomePending::Ready(R::give(op, cx, ready)),
            BodyOutcome::Pending(id) => BodyOutcomePending::Pending(id),
            BodyOutcome::PendingStream {
                target,
                promise,
                kind,
            } => BodyOutcomePending::PendingStream {
                target,
                promise,
                kind,
            },
        }
    }

    fn finish<F: Front>(front: &mut F, pending: BodyOutcomePending<R::Pending<F>>) {
        match pending {
            BodyOutcomePending::Ready(ready) => R::finish(front, ready),
            BodyOutcomePending::Pending(id) => front.finish_pending_promise(id, false),
            BodyOutcomePending::PendingStream {
                target,
                promise,
                kind,
            } => {
                front.finish_pending_promise(promise, false);
                front.start_body_stream_read(&target, promise, kind);
            }
        }
    }
}

pub type BodyPromiseString = PromiseOrPending<PromiseOfString>;
pub type BodyPromiseJson = PromiseOrPending<PromiseOfJson>;
pub type BodyPromiseArrayBuffer = PromiseOrPending<PromiseOfArrayBuffer>;
pub type BodyPromiseUint8Array = PromiseOrPending<PromiseOfUint8Array>;
pub type BodyPromiseBlob = PromiseOrPending<Promise<crate::interfaces::Blob>>;
pub type BodyPromiseFormData = PromiseOrPending<Promise<crate::interfaces::FormData>>;

/// WebIDL's `optional DOMString x = ""` (`initKeyboardEvent`'s `keyArg`):
/// undefined is the empty string, null is `"null"`.
pub struct EmptyStringDefault;

impl ArgType for EmptyStringDefault {
    const DESC: TypeDesc = TypeDesc::String;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<T::Str>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a str;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<F::Str>> {
        if front.is_undefined(index) {
            return Some(None);
        }
        front.string_arg(index).map(Some)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<O::Str>,
        _: usize,
    ) -> Result<&'a str, ApiError> {
        Ok(taken.as_ref().map_or("", |taken| op.str_param(taken)))
    }
}

/// An optional `DOMString` with no default (`new Option`'s `value`):
/// none if it is missing or undefined (WebIDL's "not present"), else
/// `ToString` (null is `"null"`).
pub struct OptionalString;

impl ArgType for OptionalString {
    const DESC: TypeDesc = TypeDesc::String;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<T::Str>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<&'a str>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<F::Str>> {
        if front.is_undefined(index) {
            return Some(None);
        }
        front.string_arg(index).map(Some)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<O::Str>,
        _: usize,
    ) -> Result<Option<&'a str>, ApiError> {
        Ok(taken.as_ref().map(|taken| op.str_param(taken)))
    }
}

/// `DOMString?`.
impl ArgType for Option<DomString> {
    const DESC: TypeDesc = TypeDesc::NullableString;
    /// An optional one's missing is undefined, which is none, as null.
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: FrontTypes> = Option<T::Str>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = Option<&'a str>;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<F::Str>> {
        front.nullable_string_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<O::Str>,
        _: usize,
    ) -> Result<Option<&'a str>, ApiError> {
        Ok(taken.as_ref().map(|taken| op.str_param(taken)))
    }
}

impl RetType for Option<DomString> {
    const DESC: TypeDesc = TypeDesc::NullableString;
    type Ret<'gc> = NullableStr<'gc>;
    pending!(PendingString, finish_string);

    // As `DomStr::give`: inlined into the member's call.
    #[inline(always)]
    fn give<'gc, O: OpFront>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: NullableStr<'gc>,
    ) -> Self::Pending<O> {
        match value.0 {
            Some(value) => value.give(op),
            None => {
                op.ret_null();
                None
            }
        }
    }
}

/// `[LegacyNullToEmptyString] DOMString`: null is the empty string. A
/// getter of such an attribute returns a `DOMString`.
pub struct LegacyNullToEmptyString;

impl ArgType for LegacyNullToEmptyString {
    const DESC: TypeDesc = TypeDesc::NullableString;
    type Taken<T: FrontTypes> = Option<T::Str>;
    type Param<'a, 'gc, T: FrontTypes + 'a> = &'a str;

    fn take<F: Front>(front: &mut F, index: usize) -> Option<Option<F::Str>> {
        front.legacy_null_string_arg(index)
    }

    fn param<'a, 'gc, O: OpFront + 'a>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        taken: &'a Option<O::Str>,
        _: usize,
    ) -> Result<&'a str, ApiError> {
        Ok(taken.as_ref().map_or("", |taken| op.str_param(taken)))
    }
}

impl RetType for LegacyNullToEmptyString {
    const DESC: TypeDesc = TypeDesc::String;
    type Ret<'gc> = DomStr<'gc>;
    pending!(PendingString, finish_string);

    // As `DomStr::give`: inlined into the member's call.
    #[inline(always)]
    fn give<'gc, O: OpFront>(
        op: &mut O,
        _: &ApiCx<'_, 'gc>,
        value: DomStr<'gc>,
    ) -> Self::Pending<O> {
        value.give(op)
    }
}

/// An interface's node argument, in the operation: a `TypeError` unless
/// the node is one of `I`'s.
pub(crate) fn node_param<'gc, I: Interface, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    taken: &O::Node,
    index: usize,
) -> Result<NodeRef<'gc>, ApiError> {
    let node = op.node(cx, taken);
    if !accepts_node(cx, I::INDEX, node) {
        return Err(ApiError::type_error(format!(
            "parameter {} is not of type '{}'",
            index.saturating_add(1),
            I::DESC.name
        )));
    }
    Ok(node)
}

/// A non-nullable interface's argument taken: null or undefined is a
/// `TypeError`.
pub(crate) fn take_node<I: Interface, F: Front>(front: &mut F, index: usize) -> Option<F::Node> {
    match front.node_arg(index)? {
        Some(node) => Some(node),
        None => {
            front.throw(ApiError::type_error(format!(
                "parameter {} is not of type '{}'",
                index.saturating_add(1),
                I::DESC.name
            )));
            None
        }
    }
}

/// Interface/typed-array tags used to distinguish same-arity WebIDL overloads
/// at a distinguishing argument position. Resolved at compile time by
/// `declare!` so adding an overload with a new distinguishing interface fails
/// compilation until engines handle it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverloadInterface {
    Uint8ClampedArray,
    Path2d,
    Blob,
    /// Any view, or a `DataView`.
    ArrayBufferView,
    /// The same, null or `undefined`.
    NullableArrayBufferView,
    /// An object that may be one: a node, of whatever kind.
    TexImageSource,
}

/// Engine-provided hooks for compile-time static WebIDL overload dispatch
/// ([`TypedOverload::dispatch`]). Consuming `self` in [`Self::call`] and
/// [`Self::throw_arity`] proves statically that every dispatch path resolves
/// to exactly one outcome without an `Option` wrapper around callback info.
pub trait OverloadHost: Sized {
    /// Whether argument `index` implements `interface`.
    fn is_interface(&mut self, index: usize, interface: OverloadInterface) -> bool;
    /// Invokes the resolved overload form `M`.
    fn call<M: TypedMember>(self);
    /// Throws the WebIDL arity `TypeError` for `name` when `given` arguments
    /// match no form (`valid_arities` is preformatted like `"[0, 1, 2]"`).
    fn throw_arity(self, name: &'static str, valid_arities: &'static str, given: usize);
}

/// One WebIDL overload set (multiple methods of the same name and staticness,
/// or multiple constructors of an interface), generated at compile time by
/// `declare!`.
pub trait TypedOverload: 'static {
    /// Its interface's index in `INTERFACES`, and its first form's index in
    /// `INTERFACES[INTERFACE].members`.
    const INTERFACE: usize;
    const FIRST_MEMBER: usize;
    const NAME: &'static str;
    const KIND: MemberKind;
    const IS_STATIC: bool;
    /// WebIDL `length`: fewest required parameters across all forms.
    const LENGTH: usize;
    /// Maximum parameter count across all forms.
    const MAX_ARITY: usize;
    /// Preformatted valid arities list (e.g. `"[0, 1, 2]"`).
    const VALID_ARITIES: &'static str;

    /// Statically dispatches a call with `given` arguments to the matching
    /// form's [`TypedMember`] (or calls [`OverloadHost::throw_arity`]).
    fn dispatch<H: OverloadHost>(host: H, given: usize);
}

/// A member's typed path, as a type of its own: `declare!` makes one for
/// each member.
pub trait TypedMember: 'static {
    /// Its interface's index in `INTERFACES`, and its index in the
    /// interface's `members`.
    const INTERFACE: usize;
    const MEMBER: usize;
    const NAME: &'static str;
    const KIND: MemberKind;
    /// Its arguments' types of the table (`ArgType`s), as a tuple, and its
    /// result's: what an engine expanding code of each member's own types
    /// (`for_each_member!`) converts them as.
    type Args;
    type Ret: RetType;

    /// One call, through `front` (which opens its operations).
    fn call<F: Front>(front: &mut F);

    /// An indexed getter's interface's `length`, of `front`'s `this`: its
    /// supported property indices are those below it (WebIDL's, which an
    /// interceptor's query and enumerator ask for, with no item made).
    /// One operation with no safepoint. Only an indexed getter has one.
    fn indexed_length<F: Front>(_front: &mut F) -> u32 {
        unreachable!("only an indexed getter tells its interface's length")
    }
}

/// What visits every member's typed path (a front end making its calls),
/// by the member's kind: `visit_typed` calls the one method of each
/// member's, picked as the table expands, so a visitor's generic code is
/// made for the members it takes alone, not for every member to be
/// dropped as dead after (Blink's generated bindings have each member's own
/// callbacks only). Each method's default is `any`'s, which does nothing:
/// a visitor of every member overrides `any`. `M` is a typed path of
/// `INTERFACES[M::INTERFACE]`'s.
pub trait TypedVisitor {
    /// Any member's, unless its kind's method is overridden.
    fn any<M: TypedMember>(&mut self) {}
    /// A regular attribute's getter.
    fn getter<M: TypedMember>(&mut self) {
        self.any::<M>();
    }
    /// A regular attribute's setter.
    fn setter<M: TypedMember>(&mut self) {
        self.any::<M>();
    }
    /// A regular operation.
    fn method<M: TypedMember>(&mut self) {
        self.any::<M>();
    }
    /// A static attribute's getter or a static operation (WebIDL's
    /// `static`, a namespace's operation).
    fn static_member<M: TypedMember>(&mut self) {
        self.any::<M>();
    }
    /// An attribute's getter or setter or an operation that is a
    /// cross-origin property's (`#[cross_origin]`, WebIDL's
    /// `[CrossOrigin]`).
    fn cross_origin<M: TypedMember>(&mut self) {
        self.any::<M>();
    }
    /// A constructor.
    fn constructor<M: TypedMember>(&mut self) {
        self.any::<M>();
    }
    /// A legacy factory function (`#[legacy_factory]`).
    fn legacy_factory<M: TypedMember>(&mut self) {
        self.any::<M>();
    }
    /// The indexed getter (`#[indexed]`, `#[indexed(getter)]`).
    fn indexed<M: TypedMember>(&mut self) {
        self.any::<M>();
    }
    /// The indexed setter (`#[indexed(setter)]`).
    fn indexed_setter<M: TypedMember>(&mut self) {
        self.any::<M>();
    }
    /// A named properties' special operation (`#[named(..)]`).
    fn named<M: TypedMember>(&mut self) {
        self.any::<M>();
    }
    /// A pair iterator's pair at an index (`#[pairs]`).
    fn pairs<M: TypedMember>(&mut self) {
        self.any::<M>();
    }
    /// A setlike interface's value at an index (`#[setlike]`).
    fn setlike<M: TypedMember>(&mut self) {
        self.any::<M>();
    }
    /// An observable array's operation (`#[observable(..)]`).
    fn observable<M: TypedMember>(&mut self) {
        self.any::<M>();
    }
    /// A WebIDL overload set (multiple methods of one name and staticness, or
    /// multiple constructors of one interface), visited once per overload set
    /// at its first form's position.
    fn overload<O: TypedOverload>(&mut self) {}
}

/// Every interface's typed paths, in `INTERFACES` order.
pub fn visit_typed<V: TypedVisitor>(visitor: &mut V) {
    crate::interfaces::visit_typed(visitor);
}

/// One interface's typed paths (`INTERFACES[interface]`), in declaration
/// order, jumping directly to that interface without scanning the rest of the
/// table.
pub fn visit_interface<V: TypedVisitor>(interface: usize, visitor: &mut V) {
    crate::interfaces::visit_interface(interface, visitor);
}

/// Whether a node of `kind` is one of `INTERFACES[interface]`'s: its own
/// kinds, or those of an interface it is an ancestor of (Blink's
/// `WrapperTypeInfo` along `parent_class`), from the table worked out at
/// compile time.
#[inline]
pub fn accepts(interface: usize, kind: NodeKind) -> bool {
    crate::declare::ACCEPTED[interface] & crate::declare::kind_bit(kind) != 0
}

/// Whether an object whose wrapper is of the interface `of` (`interface_of`)
/// is one of `INTERFACES[interface]`'s: `of` is it, or a descendant of it.
/// What a front end that keeps each object's interface checks a receiver
/// by, with no DOM (a node's too: its name is in `of`).
#[inline]
pub fn is_interface(interface: usize, of: usize) -> bool {
    crate::declare::DESCENDANTS[interface][of / 128] >> (of % 128) & 1 != 0
}

/// The interface a node of `kind`'s wrapper is of: its kind's most derived
/// one (an element's of the table's `Element`: `node_interface_of` reads
/// its name).
#[inline]
pub fn node_interface(kind: NodeKind) -> usize {
    crate::declare::NODE_INTERFACES[kind as usize]
}

/// The interface `node`'s wrapper is of: an HTML or SVG element's by its
/// local name (`html_element_interface`, `svg_element_interface`), another
/// node's by its kind.
#[inline]
pub fn node_interface_of<'gc>(cx: &dom::Cx<'_, 'gc>, node: NodeRef<'gc>) -> usize {
    match cx.element_name(node) {
        Some(name) if name.namespace == dom::names::HTML_NAMESPACE => {
            let interface = html_element_interface(name.local);
            // A failed custom element (its name is a valid one, never a
            // fixed one's with an interface of its own).
            if interface == crate::declare::HTML_ELEMENT
                && cx.custom_element_state(node) == dom::CustomElementState::Failed
            {
                return crate::declare::HTML_UNKNOWN_ELEMENT;
            }
            interface
        }
        Some(name) if name.namespace == dom::names::SVG_NAMESPACE => {
            svg_element_interface(name.local)
        }
        // A fragment that is a shadow root, a text that is a CDATA section,
        // an `XMLDocument` (no node kinds of their own).
        None if cx.is_shadow_root(node) => SHADOW_ROOT,
        None if cx.is_cdata_section(node) => {
            const { crate::declare::interface_index("CDATASection") }
        }
        None if cx.is_xml_document_interface(node) => {
            const { crate::declare::interface_index("XMLDocument") }
        }
        _ => node_interface(cx.kind(node)),
    }
}

/// `ShadowRoot`'s index: the interface of the fragments that are shadow
/// roots, which no node kind's is (`node_interface_of`, `accepts_node`).
const SHADOW_ROOT: usize = crate::declare::interface_index("ShadowRoot");

/// An HTML element's interface by its local name: a table read by the
/// name's number (Blink's element factory by `html_names`); a name past
/// the fixed ones `HTMLElement` if it is a valid custom element name, else
/// `HTMLUnknownElement` (out of line: few elements have one).
#[inline]
pub fn html_element_interface(local: dom::NameId) -> usize {
    match usize::try_from(local)
        .ok()
        .and_then(|local| crate::declare::HTML_TAGS.get(local))
    {
        Some(&interface) => usize::from(interface),
        None => unfixed_html_element_interface(local),
    }
}

/// An SVG element's interface by its local name (`declare::SVG_TAGS`): a
/// name past the fixed ones `SVGElement`.
#[inline]
pub fn svg_element_interface(local: dom::NameId) -> usize {
    usize::try_from(local)
        .ok()
        .and_then(|local| crate::declare::SVG_TAGS.get(local))
        .map_or(crate::declare::SVG_ELEMENT, |&interface| {
            usize::from(interface)
        })
}

#[cold]
#[inline(never)]
fn unfixed_html_element_interface(local: dom::NameId) -> usize {
    if dom::is_valid_custom_element_name(&dom::names::get(local)) {
        crate::declare::HTML_ELEMENT
    } else {
        crate::declare::HTML_UNKNOWN_ELEMENT
    }
}

/// Whether `node` is one of `INTERFACES[interface]`'s: its kind (`accepts`),
/// and its name for an element interface's (whose interface it is must
/// be `interface` or a descendant).
#[inline]
pub fn accepts_node<'gc>(cx: &dom::Cx<'_, 'gc>, interface: usize, node: NodeRef<'gc>) -> bool {
    if interface == SHADOW_ROOT {
        return cx.is_shadow_root(node);
    }
    if !accepts(interface, cx.kind(node)) {
        return false;
    }
    if !crate::declare::BY_NAME[interface] {
        return true;
    }
    let of = node_interface_of(cx, node);
    crate::declare::DESCENDANTS[interface][of / 128] >> (of % 128) & 1 != 0
}

#[cfg(test)]
mod tests {
    use dom::{Dom, DomString, NodeRef, NodeRoot, QualName};

    use super::{DictFront, Front, FrontTypes, OpFront, node_param, take_node};
    use crate::interfaces::{CharacterData, Element};
    use crate::{ApiCx, ApiError};

    /// A front end whose only argument is one node, or null; its own side
    /// in an operation, which the test opens itself.
    struct OneNode {
        node: Option<NodeRoot>,
        thrown: Option<ApiError>,
    }

    impl FrontTypes for OneNode {
        // It binds some members only.
        const STUBS: bool = true;
        type Str = String;
        type Node = ();
        type Dict = ();
        type PendingString = std::convert::Infallible;
        type PendingNode = std::convert::Infallible;
        type PendingNumber = std::convert::Infallible;
        type PendingObject = std::convert::Infallible;
        type PreparedNode = ();
        type Callback = usize;
        type Any = std::convert::Infallible;
        type Rest = std::convert::Infallible;
    }

    impl DictFront for OneNode {
        fn throw(&mut self, error: ApiError) {
            self.thrown = Some(error);
        }
    }

    /// A front end of no frames.
    struct NoFrames;

    impl crate::FrameEngine for NoFrames {
        type Frame = ();
        type Root = ();
        const OPENS_WINDOWS: bool = false;
    }

    impl super::ScriptFront for OneNode {
        type Lifecycle = ();
        type Engine = NoFrames;

        fn with_frames<R>(
            &mut self,
            _: impl FnOnce(&mut crate::Frames<NoFrames>, &mut dom::Dom) -> R,
        ) -> R {
            unreachable!("the members it binds change no frame")
        }

        /// No script's stack.
        fn script_stack(&mut self) -> Option<std::rc::Rc<str>> {
            None
        }

        /// No frames: no root's realms.
        fn new_root_realms(&mut self) -> Option<()> {
            None
        }

        /// No frames: no window made.
        fn create_window_realm(
            &mut self,
            _: bool,
            _: bool,
            _: Option<&crate::WindowRoot>,
            _: crate::RealmOrigin,
        ) -> ((), dom::NodeRoot) {
            unreachable!("the members it binds open no window")
        }

        /// No realm made.
        fn realm_made(
            &mut self,
            _: &(),
            _: crate::FrameId,
            _: bool,
            _: crate::DevToolsFrameToken,
            _: &dom::NodeRoot,
        ) {
        }
    }

    impl Front for OneNode {
        /// Script runs on this front end itself.
        fn whole<C: super::WholeCall>(&mut self, call: C) -> C::Out {
            call.run(self)
        }

        fn invoke_ce_reactions(&mut self) {
            super::ScriptFront::invoke_left_reactions(self);
        }

        type Op<'o> = OneNode;
        fn reading<V: crate::typed::ReadDict<Self>>(&mut self, reads: V) -> V::Out {
            reads.read(self)
        }

        fn read<'o, R>(
            &'o mut self,
            _: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>, &mut Self::Op<'o>) -> R,
        ) -> R {
            unreachable!()
        }
        fn mutate<'o, R>(
            &'o mut self,
            _: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>, &mut Self::Op<'o>) -> R,
        ) -> R {
            unreachable!()
        }
        fn has_args(&mut self, _: &str, _: usize) -> bool {
            true
        }
        fn string_arg(&mut self, _: usize) -> Option<String> {
            None
        }
        fn nullable_string_arg(&mut self, _: usize) -> Option<Option<String>> {
            None
        }
        fn legacy_null_string_arg(&mut self, _: usize) -> Option<Option<String>> {
            None
        }
        fn node_arg(&mut self, _: usize) -> Option<Option<()>> {
            Some(self.node.as_ref().map(|_| ()))
        }
    }

    impl OpFront for OneNode {
        crate::unbound_op_methods!();

        fn str_param<'a>(&mut self, string: &'a String) -> &'a str {
            string
        }
        fn this_as<'gc, T: elise::HeapType>(
            &mut self,
            _: &ApiCx<'_, 'gc>,
        ) -> Option<elise::Gc<'gc, T>> {
            unreachable!()
        }
        fn node<'gc>(&mut self, cx: &ApiCx<'_, 'gc>, (): &()) -> NodeRef<'gc> {
            self.node.as_ref().unwrap().get(cx.gc)
        }
        fn ret_undefined(&mut self) {}
        fn ret_null(&mut self) {}
        fn ret_bool(&mut self, _: bool) {}
        fn ret_u32(&mut self, _: u32) -> Option<std::convert::Infallible> {
            None
        }
        fn ret_f64(&mut self, _: f64) -> Option<std::convert::Infallible> {
            None
        }
        fn ret_string(&mut self, _: &DomString) -> Option<std::convert::Infallible> {
            None
        }
        fn ret_node<'gc>(
            &mut self,
            _: &ApiCx<'_, 'gc>,
            _: NodeRef<'gc>,
        ) -> Option<std::convert::Infallible> {
            None
        }
    }

    /// An interface's argument takes its own objects only: a text for an
    /// element is a `TypeError` naming the parameter and the interface.
    #[test]
    fn a_node_argument_of_another_interface_is_a_type_error() {
        let mut dom = Dom::new();
        let (element, text) = dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let element = cx.create_element(doc, QualName::html("p"));
            (cx.root(element), cx.root(cx.create_text(doc, "t")))
        });
        let mut front = OneNode {
            node: Some(text),
            thrown: None,
        };
        dom.mutate(|cx| {
            let cx = &ApiCx::new(cx);
            let error = node_param::<Element, _>(&mut front, cx, &(), 1).unwrap_err();
            assert_eq!(
                error,
                ApiError::type_error("parameter 2 is not of type 'Element'")
            );
            assert!(node_param::<CharacterData, _>(&mut front, cx, &(), 0).is_ok());
        });
        front.node = Some(element);
        dom.mutate(|cx| {
            let cx = &ApiCx::new(cx);
            assert!(node_param::<Element, _>(&mut front, cx, &(), 0).is_ok());
            assert!(node_param::<CharacterData, _>(&mut front, cx, &(), 0).is_err());
        });
        // Null for a node that can't be null: thrown as it is taken.
        front.node = None;
        assert!(take_node::<Element, _>(&mut front, 0).is_none());
        assert_eq!(
            front.thrown,
            Some(ApiError::type_error("parameter 1 is not of type 'Element'"))
        );
    }
}
