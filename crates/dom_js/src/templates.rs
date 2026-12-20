//! The declaration table's interfaces as V8 templates (Blink's generated
//! `V8Node::InstallInterfaceTemplate`): each made at its first use, once
//! an isolate (`State::templates`, Blink's `V8PerIsolateData`'s template
//! map), inheriting its parent's; its constants on the interface object
//! and the prototype, its attributes accessor properties and its methods
//! functions on the prototype, each a callback of its own made from its
//! typed path (`member`), whose receiver V8 checks (a `Signature` of the
//! interface's template). An interface object is a constructor if the
//! table gives it one (`new Event(type)`; else `new Node()` throws), and is
//! a global's lazy property (`install`). A method declared more than once
//! (and the constructors, when there are several: WebIDL's overloads) is
//! one function that picks the form (`Overloaded`).

use std::marker::PhantomData;
use std::sync::OnceLock;

use dom_api::declare::{Observable, TypeDesc};
use dom_api::{CALLBACK_INTERFACES, INTERFACES, MemberKind, TypedMember, TypedVisitor};

use crate::cross_origin::{self, CrossOriginMember};
use crate::exception;
use crate::named::{IndexedSetter, NamedCalls, NamedProperties};
use crate::state::{self, Scope, State};
use crate::window::CachedAccessor;

/// Per-interface `[SecureContext]` members withheld from the shared
/// per-isolate `FunctionTemplate` and installed lazily per secure
/// `v8::Context` (Blink's `InstallConditionalFeatures`).
#[derive(Default)]
pub(crate) struct SecureMembers {
    /// Constants for the interface object (their prototype copies live in
    /// `prototype` in table order).
    constants: Vec<(&'static str, u32)>,
    /// Static methods and getters for the interface object (or namespace).
    static_members: Vec<SecureStatic>,
    /// Prototype members (or own members for `#[global]`), in table order.
    prototype: Vec<SecureProto>,
    /// `[LegacyUnforgeable]` own members (on `#[global]` interfaces).
    unforgeable: Vec<SecureProto>,
}

impl SecureMembers {
    fn is_empty(&self) -> bool {
        self.constants.is_empty()
            && self.static_members.is_empty()
            && self.prototype.is_empty()
            && self.unforgeable.is_empty()
    }
}

enum SecureStatic {
    Method(&'static str, v8::Global<v8::FunctionTemplate>),
    Getter(&'static str, v8::Global<v8::FunctionTemplate>),
}

enum SecureProto {
    Constant(&'static str, u32),
    Method(&'static str, v8::Global<v8::FunctionTemplate>),
    Attribute {
        name: &'static str,
        getter: v8::Global<v8::FunctionTemplate>,
        setter: Option<v8::Global<v8::FunctionTemplate>>,
    },
}

/// `INTERFACES[interface]`'s template (`DOMException`'s at
/// `INTERFACES.len()`, `QuotaExceededError`'s after it), made at the
/// first ask.
pub(crate) fn template<'s>(
    scope: &mut Scope<'_, 's, '_>,
    interface: usize,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let cached = {
        let (state, mut no_gc) = scope.state();
        state.templates[interface]
            .as_ref()
            .map(|template| no_gc.local(template))
    };
    if let Some(template) = cached {
        return template;
    }
    let template = if interface == INTERFACES.len() {
        exception::make_template(scope.scope())
    } else if interface == exception::quota_slot() {
        exception::make_quota_template(scope)
    } else {
        let (template, named, secure) = make_template(scope, interface);
        let parent_has_secure = INTERFACES[interface].parent.is_some_and(|parent| {
            let parent_idx = INTERFACES
                .iter()
                .position(|desc| desc.name == parent)
                .expect("a parent of the table");
            scope.state().0.has_secure_in_chain[parent_idx]
        });
        let has_own_secure = secure.is_some();
        let state = scope.state_mut().0;
        state.named[interface] = named;
        state.secure_members[interface] = secure;
        state.has_secure_in_chain[interface] = has_own_secure || parent_has_secure;
        template
    };
    let global = v8::Global::new(scope.scope(), template);
    scope.state_mut().0.templates[interface] = Some(global);
    template
}

/// `INTERFACES[interface]`'s template, its named properties' special
/// operations, and any `[SecureContext]` members withheld for per-context
/// installation.
fn make_template<'s>(
    scope: &mut Scope<'_, 's, '_>,
    interface: usize,
) -> (
    v8::Local<'s, v8::FunctionTemplate>,
    NamedCalls,
    Option<SecureMembers>,
) {
    let desc = INTERFACES[interface];
    let mut constructor = Constructor {
        scope: scope.scope(),
        interface,
        template: None,
    };
    dom_api::visit_typed(&mut constructor);
    let template = constructor.template.unwrap_or_else(|| {
        v8::FunctionTemplate::builder(illegal_constructor)
            .length(0)
            .build(scope.scope())
    });
    template.set_class_name(string(scope.scope(), desc.name));
    // WebIDL's interface object's `prototype`: not writable (Blink's
    // `InstallInterfaceTemplate`).
    template.read_only_prototype();
    if let Some(parent) = desc.parent {
        let parent = template_of(scope, parent);
        template.inherit(parent);
    }
    // The ancestors with unforgeable members, their templates: V8 doesn't
    // apply a parent's instance template to a child's instances, so each
    // object gets them from its own (as Blink's generated bindings install
    // them). Their other members are their prototypes', which the child's
    // inherits (a `[Global]` interface's ancestors' too: WebIDL puts only
    // its own on the global).
    let mut own_ancestors = Vec::new();
    let mut ancestor = desc.parent;
    while let Some(name) = ancestor {
        let index = INTERFACES
            .iter()
            .position(|desc| desc.name == name)
            .expect("a parent of the table");
        if INTERFACES[index]
            .members
            .iter()
            .any(|member| member.unforgeable)
        {
            own_ancestors.push((index, self::template(scope, index)));
        }
        ancestor = INTERFACES[index].parent;
    }
    let kind = scope.state().0.kind;
    let scope = scope.scope();
    let prototype = template.prototype_template(scope);
    to_string_tag(scope, prototype, desc.name);
    let mut secure = SecureMembers::default();
    // WebIDL's constants: on the interface object, read-only, not
    // configurable; on the prototype too, in the members' order (below).
    for member in desc.members {
        if let MemberKind::Constant(value) = member.kind {
            if member.secure_context {
                secure.constants.push((member.name, value));
            } else {
                let name = string(scope, member.name);
                let value = v8::Integer::new_from_unsigned(scope, value);
                template.set_with_attr(name.into(), value.into(), constant());
            }
        }
    }
    let signature = v8::Signature::new(scope, template);
    let instance = template.instance_template(scope);
    let mut members = Members {
        scope,
        interface,
        template,
        signature,
        prototype,
        instance,
        methods: Vec::new(),
        getters: Vec::new(),
        setters: Vec::new(),
        pairs: None,
        named: NamedCalls::default(),
        secure,
        only_unforgeable: false,
        kind,
    };
    dom_api::visit_typed(&mut members);
    members.install_ordered();
    let Members {
        scope,
        prototype,
        instance,
        pairs,
        named,
        secure,
        ..
    } = members;
    for (ancestor, ancestor_template) in own_ancestors {
        let signature = v8::Signature::new(scope, ancestor_template);
        let mut members = Members {
            scope: &mut *scope,
            interface: ancestor,
            template: ancestor_template,
            signature,
            prototype,
            instance,
            methods: Vec::new(),
            getters: Vec::new(),
            setters: Vec::new(),
            pairs: None,
            named: NamedCalls::default(),
            secure: SecureMembers::default(),
            only_unforgeable: true,
            kind,
        };
        dom_api::visit_typed(&mut members);
        members.install_ordered();
    }
    // An instance template doesn't inherit its parent's interceptors: an
    // ancestor's indexed getter is installed again (Blink's generated
    // bindings install each interface's, its own or inherited).
    if let Some(ancestor) = indexed_ancestor(interface) {
        dom_api::visit_typed(&mut InheritedIndexed {
            scope,
            interface,
            ancestor,
            instance,
        });
    }
    // HTML's [[IsHTMLDDA]] (`document.all`): V8's undetectable objects, as
    // Blink makes `HTMLAllCollection`'s; they must be callable, its `item`
    // (the visitor set the handler).
    if desc.is_html_dda {
        instance.mark_as_undetectable();
    }
    // HTML's cross-origin objects: a window and a location reached from
    // another origin go through their own interceptors.
    let cross_origin_data = match desc.name {
        "Window" => Some(cross_origin::WINDOW_DATA),
        "Location" => Some(cross_origin::LOCATION_DATA),
        _ => None,
    };
    if let Some(data) = cross_origin_data {
        let data = v8::Integer::new_from_unsigned(scope, data);
        bindings::set_state_access_check::<State, cross_origin::CrossOrigin>(
            scope,
            instance,
            data.into(),
        );
    }
    // HTML's `Location` objects: an own `valueOf` (`Object.prototype`'s)
    // and `@@toPrimitive` (`undefined`), unforgeable, so script can't
    // change how one converts; and their prototype can't change (their
    // `[[SetPrototypeOf]]`, as Blink's `SetImmutableProto`).
    if desc.name == "Location" {
        instance.set_immutable_proto();
        let value_of = string(scope, "valueOf");
        instance.set_intrinsic_data_property(
            value_of.into(),
            v8::Intrinsic::ObjProtoValueOf,
            v8::PropertyAttribute::READ_ONLY
                | v8::PropertyAttribute::DONT_DELETE
                | v8::PropertyAttribute::DONT_ENUM,
        );
        let to_primitive = v8::Symbol::get_to_primitive(scope);
        let undefined = v8::undefined(scope);
        instance.set_with_attr(
            to_primitive.into(),
            undefined.into(),
            v8::PropertyAttribute::READ_ONLY
                | v8::PropertyAttribute::DONT_ENUM
                | v8::PropertyAttribute::DONT_DELETE,
        );
    }
    if let Some(options) = named.options(desc.override_builtins, has_indexed(interface)) {
        let data =
            v8::Integer::new_from_unsigned(scope, u32::try_from(interface).expect("a small table"));
        bindings::set_state_named_properties::<State, NamedProperties>(
            scope,
            instance,
            options,
            data.into(),
        );
    }
    // The iterable's methods after the members (WebIDL's order): a value
    // iterator's `Array.prototype`'s functions, on an interface with an
    // indexed getter and `length`; a pair iterator's own.
    if desc.iterable {
        for (name, intrinsic) in [
            ("entries", v8::Intrinsic::ArrayProtoEntries),
            ("keys", v8::Intrinsic::ArrayProtoKeys),
            ("values", v8::Intrinsic::ArrayProtoValues),
            ("forEach", v8::Intrinsic::ArrayProtoForEach),
        ] {
            let name = string(scope, name);
            prototype.set_intrinsic_data_property(
                name.into(),
                intrinsic,
                v8::PropertyAttribute::NONE,
            );
        }
    }
    if let Some(install) = pairs {
        install(scope, prototype, signature);
    }
    match desc.name {
        "Blob" => crate::streams::install_blob_methods(scope, prototype, signature),
        "Request" => crate::streams::install_request_body_getter(scope, prototype, signature),
        "Response" => crate::streams::install_response_body_getter(scope, prototype, signature),
        _ => {}
    }
    (template, named, (!secure.is_empty()).then_some(secure))
}

/// An accessor's function named `prefix name` (WebIDL's for an attribute's
/// getter and setter).
fn name_accessor(
    scope: &mut v8::PinScope<'_, '_>,
    function: v8::Local<'_, v8::FunctionTemplate>,
    prefix: &str,
    name: &str,
) {
    let name = string(scope, &format!("{prefix} {name}"));
    function.set_class_name(name);
}

/// The template of the interface named `name`.
fn template_of<'s>(
    scope: &mut Scope<'_, 's, '_>,
    name: &str,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let index = INTERFACES
        .iter()
        .position(|interface| interface.name == name)
        .expect("an interface of the table");
    template(scope, index)
}

/// An interface's template, its constructor's callback if it has one
/// (WebIDL's constructor; else `new` throws), from its typed path.
struct Constructor<'a, 's, 'i> {
    scope: &'a mut v8::PinScope<'s, 'i>,
    interface: usize,
    template: Option<v8::Local<'s, v8::FunctionTemplate>>,
}

impl<'s> TypedVisitor for Constructor<'_, 's, '_> {
    fn constructor<M: TypedMember>(&mut self) {
        if M::INTERFACE != self.interface {
            return;
        }
        // Several: the one function that picks among them.
        if let Some(set) = overload_set(M::INTERFACE, M::MEMBER) {
            if self.template.is_none() {
                let (template, _) = overloaded_template(self.scope, set, Overload::Constructors);
                self.template = Some(template);
            }
            return;
        }
        let length = INTERFACES[M::INTERFACE].members[M::MEMBER].required();
        let configure = |builder: v8::FunctionBuilder<'s, v8::FunctionTemplate>| {
            builder.length(i32::try_from(length).expect("a few parameters"))
        };
        // Its callback is given V8's callback info alone, as a member's
        // (`InfoConstructor`).
        self.template = Some(bindings::state_info_function_template::<
            State,
            InfoConstructor<M>,
        >(self.scope, configure));
    }
}

/// One interface's members' functions, from their typed paths.
struct Members<'a, 's, 'i> {
    scope: &'a mut v8::PinScope<'s, 'i>,
    interface: usize,
    /// Where a static operation goes: the interface object.
    template: v8::Local<'s, v8::FunctionTemplate>,
    signature: v8::Local<'s, v8::Signature>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    /// Where an unforgeable member goes (WebIDL's `[LegacyUnforgeable]`):
    /// each object, not the prototype.
    instance: v8::Local<'s, v8::ObjectTemplate>,
    /// Each regular method's function (an overload set's, at its first
    /// form), whether unforgeable; by its index in the interface's members.
    methods: Vec<(
        usize,
        &'static str,
        v8::Local<'s, v8::FunctionTemplate>,
        bool,
    )>,
    /// Each attribute's getter, whether unforgeable; by its index.
    getters: Vec<(
        usize,
        &'static str,
        v8::Local<'s, v8::FunctionTemplate>,
        bool,
    )>,
    /// A pair iterator's methods, installed after the members.
    pairs: Option<InstallPairs>,
    /// Whether only the unforgeable members are wanted: an ancestor's,
    /// for each object of a descendant interface.
    only_unforgeable: bool,
    /// The kind of global the isolate's realms have: only the members
    /// exposed in it are wanted (WebIDL's `[Exposed]` on a member).
    kind: GlobalKind,
    setters: Vec<(&'static str, v8::Local<'s, v8::FunctionTemplate>)>,
    named: NamedCalls,
    secure: SecureMembers,
}

impl<'s> Members<'_, 's, '_> {
    /// Puts what was visited where it goes: the constants (on the
    /// prototype; not an ancestor's, which are its prototype's), methods
    /// and attributes.
    fn install_ordered(&mut self) {
        // The constants, the methods and the attributes in the table's order
        // (the order of the object's keys; WebIDL's and Blink's), each on the prototype, or on each object if unforgeable or of
        // a `[Global]` interface (the global's own).
        let desc = INTERFACES[self.interface];
        let mut ordered: Vec<(usize, Ordered<'s>)> = desc
            .members
            .iter()
            .enumerate()
            .filter(|_| !self.only_unforgeable)
            .filter_map(|(index, member)| match member.kind {
                MemberKind::Constant(value) => Some((index, Ordered::Constant(member.name, value))),
                _ => None,
            })
            .collect();
        ordered.extend(std::mem::take(&mut self.methods).into_iter().map(
            |(index, name, function, is_unforgeable)| {
                (index, Ordered::Method(name, function, is_unforgeable))
            },
        ));
        ordered.extend(std::mem::take(&mut self.getters).into_iter().map(
            |(index, name, getter, is_unforgeable)| {
                (index, Ordered::Attribute(name, getter, is_unforgeable))
            },
        ));
        ordered.sort_unstable_by_key(|(index, _)| *index);
        let global = desc.global;
        let signature = self.signature;
        let (scope, prototype, instance, setters, secure) = (
            &mut *self.scope,
            self.prototype,
            self.instance,
            &mut self.setters,
            &mut self.secure,
        );
        for (index, member) in ordered {
            let is_secure = desc.members[index].secure_context;
            match member {
                Ordered::Constant(name, value) => {
                    if is_secure {
                        secure.prototype.push(SecureProto::Constant(name, value));
                    } else {
                        let name = string(scope, name);
                        let value = v8::Integer::new_from_unsigned(scope, value);
                        prototype.set_with_attr(name.into(), value.into(), constant());
                    }
                }
                Ordered::Method(name, function, is_unforgeable) => {
                    if is_secure {
                        let entry = SecureProto::Method(name, v8::Global::new(scope, function));
                        if is_unforgeable {
                            secure.unforgeable.push(entry);
                        } else {
                            secure.prototype.push(entry);
                        }
                    } else {
                        let name = string(scope, name);
                        if is_unforgeable {
                            instance.set_with_attr(
                                name.into(),
                                function.into(),
                                unforgeable() | v8::PropertyAttribute::READ_ONLY,
                            );
                        } else if global {
                            instance.set(name.into(), function.into());
                        } else {
                            prototype.set(name.into(), function.into());
                        }
                    }
                }
                // An attribute: its getter, and its setter if it isn't
                // read-only. Their functions' names WebIDL's (`get x`, `set x`).
                Ordered::Attribute(name, getter, is_unforgeable) => {
                    let setter = setters
                        .iter()
                        .position(|(setter, _)| *setter == name)
                        .map(|index| setters.swap_remove(index).1)
                        .or_else(|| {
                            desc.members[index]
                                .replaceable
                                .then(|| replaceable_setter(scope, signature, name))
                        })
                        .or_else(|| {
                            desc.members[index]
                                .lenient_setter
                                .then(|| lenient_setter(scope, signature))
                        });
                    name_accessor(scope, getter, "get", name);
                    if let Some(setter) = setter {
                        name_accessor(scope, setter, "set", name);
                    }
                    if is_secure {
                        let entry = SecureProto::Attribute {
                            name,
                            getter: v8::Global::new(scope, getter),
                            setter: setter.map(|s| v8::Global::new(scope, s)),
                        };
                        if is_unforgeable {
                            secure.unforgeable.push(entry);
                        } else {
                            secure.prototype.push(entry);
                        }
                    } else {
                        let name = string(scope, name);
                        let (on, attributes) = if is_unforgeable {
                            (instance, unforgeable())
                        } else if global {
                            (instance, v8::PropertyAttribute::NONE)
                        } else {
                            (prototype, v8::PropertyAttribute::NONE)
                        };
                        on.set_accessor_property(name.into(), Some(getter), setter, attributes);
                    }
                }
            }
        }
        debug_assert!(setters.is_empty(), "each setter has its getter");
    }
}

/// WebIDL's `[Replaceable]` attribute's setter: the value a data property
/// of `this` (a window, by `signature`) of the attribute's name, which
/// shadows the attribute from then on.
fn replaceable_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    signature: v8::Local<'s, v8::Signature>,
    name: &'static str,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let data = string(scope, name);
    let setter = v8::FunctionTemplate::builder(replace)
        .data(data.into())
        .signature(signature)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    checks_receiver(setter);
    setter
}

/// WebIDL's `[LegacyLenientSetter]` attribute's setter: a brand-checked no-op
/// function of length 1 that silently ignores assignments.
fn lenient_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    signature: v8::Local<'s, v8::Signature>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let setter = v8::FunctionTemplate::builder(lenient_noop)
        .signature(signature)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    checks_receiver(setter);
    setter
}

fn lenient_noop(
    _: &mut v8::PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<'_>,
) {
}

fn replace(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<'_>,
) {
    let name = v8::Local::<v8::String>::try_from(args.data()).expect("the attribute's name");
    // HTML's `opener` setter: setting to `null` disowns the browsing context's
    // opener without turning `opener` into an own data property.
    if args.get(0).is_null()
        && name.to_rust_string_lossy(scope) == "opener"
        && let Some(mut state_scope) = state::scope(scope)
    {
        let this = args.this();
        let (state, mut no_gc) = state_scope.state_mut();
        state.dom.mutate(|cx| {
            if let Some(window) = no_gc.unwrap::<dom::Window>(cx.gc, this) {
                // The browser is told of one it had: what opened the tab
                // is no longer what the other processes know it by.
                let had = cx.window_opener(window).is_some();
                cx.set_window_opener(window, None);
                if had {
                    cx.request_navigation(cx.window_document(window), dom::FrameNavigation::Disown);
                }
            }
        });
        return;
    }
    // `None`: an exception (a proxy's trap threw), which propagates.
    if args
        .this()
        .create_data_property(scope, name.into(), args.get(0))
        == Some(false)
    {
        let message = format!("Cannot replace '{}'", name.to_rust_string_lossy(scope));
        crate::throw_type_error(scope, &message);
    }
}

/// `pairs::install` of a pair iterator's member.
type InstallPairs = for<'s, 'i> fn(
    &mut v8::PinScope<'s, 'i>,
    v8::Local<'s, v8::ObjectTemplate>,
    v8::Local<'s, v8::Signature>,
);

/// A constant, a method or an attribute of the prototype (or each
/// object), put there in the table's order.
enum Ordered<'s> {
    Constant(&'static str, u32),
    Method(&'static str, v8::Local<'s, v8::FunctionTemplate>, bool),
    Attribute(&'static str, v8::Local<'s, v8::FunctionTemplate>, bool),
}

/// An unforgeable member's attributes: not configurable (nor writable, for
/// a method's data property).
fn unforgeable() -> v8::PropertyAttribute {
    v8::PropertyAttribute::DONT_DELETE
}

impl TypedVisitor for Members<'_, '_, '_> {
    fn getter<M: TypedMember>(&mut self) {
        self.function::<M, InfoMember<M>>(true);
    }

    fn setter<M: TypedMember>(&mut self) {
        self.function::<M, InfoMember<M>>(true);
    }

    fn method<M: TypedMember>(&mut self) {
        self.function::<M, InfoMember<M>>(true);
    }

    fn static_member<M: TypedMember>(&mut self) {
        self.function::<M, InfoMember<M>>(true);
    }

    fn observable<M: TypedMember>(&mut self) {
        self.function::<M, InfoMember<M>>(true);
    }

    // A cross-origin property's (WebIDL's `[CrossOrigin]`): called on a
    // window or a location of any origin.
    fn cross_origin<M: TypedMember>(&mut self) {
        self.function::<M, CrossOriginMember<M>>(false);
    }

    fn indexed<M: TypedMember>(&mut self) {
        if !self.takes::<M>() {
            return;
        }
        install_indexed::<M>(self.scope, self.interface, self.instance, self.prototype);
        // Anonymous (`#[indexed(getter)]`): the interceptor's alone.
        if !INTERFACES[M::INTERFACE].members[M::MEMBER].name.is_empty() {
            self.function::<M, InfoMember<M>>(true);
        }
    }

    fn indexed_setter<M: TypedMember>(&mut self) {
        if self.takes::<M>() {
            self.named.add_indexed_setter::<M>();
        }
    }

    // Anonymous: the pair iterator's methods call it.
    fn pairs<M: TypedMember>(&mut self) {
        if self.takes::<M>() {
            self.pairs = Some(crate::pairs::install::<M>);
        }
    }

    // Anonymous: the setlike iterator's methods call it.
    fn setlike<M: TypedMember>(&mut self) {
        if self.takes::<M>() {
            self.pairs = Some(crate::pairs::install_setlike::<M>);
        }
    }

    // Anonymous: the interceptors' alone.
    fn named<M: TypedMember>(&mut self) {
        if self.takes::<M>()
            && let Some(named) = INTERFACES[M::INTERFACE].members[M::MEMBER].named
        {
            self.named.add::<M>(named);
        }
    }
}

impl Members<'_, '_, '_> {
    /// Whether `M` is one of the members wanted: this interface's (only
    /// its unforgeable ones for a descendant's objects) exposed in the
    /// isolate's kind of global.
    fn takes<M: TypedMember>(&self) -> bool {
        let desc = &INTERFACES[M::INTERFACE].members[M::MEMBER];
        M::INTERFACE == self.interface
            && (!self.only_unforgeable || (desc.unforgeable && !desc.secure_context))
            && self.kind.has(desc.exposed)
    }

    /// An attribute's accessor or an operation: its function, its
    /// callback `C` (given V8's callback info alone: `InfoMember`, or a
    /// cross-origin property's, `CrossOriginMember`, whose getter is
    /// called in its receiver's realm, where a wrapper it makes is made),
    /// its receiver checked (as the typed path takes it to be) if
    /// `checked` and it has one.
    fn function<M: TypedMember, C: bindings::StateInfoMethod<State>>(&mut self, checked: bool) {
        if !self.takes::<M>() {
            return;
        }
        let desc = &INTERFACES[M::INTERFACE].members[M::MEMBER];
        // An overload's forms: one function for them all, as its first is
        // reached.
        if M::KIND == MemberKind::Method
            && let Some(set) = overload_set(M::INTERFACE, M::MEMBER)
        {
            if OVERLOADS.get().expect("made by `overload_set`")[set].members[0] == M::MEMBER {
                let name = string(self.scope, M::NAME);
                // A static operation's (or a namespace's): on the interface
                // object, its `this` anything. Static and instance overloads
                // share promise-rejection wrapping and min-arity `length`.
                let kind = if desc.is_static {
                    Overload::Static
                } else {
                    Overload::Method(self.signature)
                };
                let (function, length) = overloaded_template(self.scope, set, kind);
                let function = maybe_rejecting(self.scope, function, desc.returns, length);
                if desc.is_static {
                    if desc.secure_context {
                        let global = v8::Global::new(self.scope, function);
                        self.secure
                            .static_members
                            .push(SecureStatic::Method(M::NAME, global));
                    } else {
                        self.template.set(name.into(), function.into());
                    }
                } else {
                    self.methods
                        .push((M::MEMBER, M::NAME, function, desc.unforgeable));
                }
            }
            return;
        }
        let length = match M::KIND {
            MemberKind::Setter => 1,
            MemberKind::Method => desc.required(),
            _ => 0,
        };
        // A static operation's `this` is anything (the interface object,
        // mostly): no signature.
        let signature = self.signature;
        let member_signature = (!desc.is_static).then_some(signature);
        let cached = (M::KIND == MemberKind::Getter)
            .then(|| CachedAccessor::of(INTERFACES[M::INTERFACE].name, M::NAME))
            .flatten();
        // With a signature, its callback's info has the receiver V8
        // checked against it.
        let function = match (cached, member_signature) {
            (Some(cached), Some(signature)) => {
                let key = cached.key(self.scope);
                bindings::state_cached_getter_template::<State, C>(self.scope, key, signature)
            }
            (Some(_), None) => unreachable!("a cached accessor is an instance's"),
            (None, Some(signature)) => {
                bindings::state_info_method_template::<State, C>(self.scope, signature, |builder| {
                    member_builder(builder, None, length)
                })
            }
            // A static operation's: its info has no receiver
            // (`InfoStatic`). None is a cross-origin property.
            (None, None) => bindings::state_info_function_template::<State, InfoStatic<M>>(
                self.scope,
                |builder| member_builder(builder, None, length),
            ),
        };
        if checked && !desc.is_static {
            checks_receiver(function);
        }
        let function = maybe_rejecting(self.scope, function, desc.returns, length);
        // An `[IsHTMLDDA]` interface's `item` is its `legacycaller`:
        // calling an object calls it, `this` the object. Its interface
        // known at compile time: the handler made for that member alone.
        if const { INTERFACES[M::INTERFACE].is_html_dda }
            && M::KIND == MemberKind::Method
            && M::NAME == "item"
        {
            bindings::set_state_call_as_function_handler::<State, LegacyCaller<M>>(
                self.scope,
                self.instance,
            );
        }
        // An observable array attribute: its getter's typed path gives the
        // list, its `#[observable(..)]` methods change it, all anonymous;
        // its accessors are the array's (`observable_array`).
        if let Some(observable) = desc.observable {
            let (attribute, set) = match observable {
                Observable::Set(attribute) => (attribute, true),
                Observable::DeleteLast(attribute) => (attribute, false),
            };
            let global = v8::Global::new(self.scope, function);
            let mut scope = state::scope(self.scope).expect("the isolate's state");
            let (state, _) = scope.state_mut();
            let templates = state
                .observable
                .iter_mut()
                .find(|templates| {
                    templates.interface == M::INTERFACE && templates.attribute == attribute
                })
                .expect("an observable array's operations after its attribute");
            *(if set {
                &mut templates.set
            } else {
                &mut templates.delete
            }) = Some(global);
            return;
        }
        if M::KIND == MemberKind::Getter
            && let TypeDesc::ObservableArray(item) = desc.returns
        {
            let item = INTERFACES
                .iter()
                .position(|interface| interface.name == item)
                .expect("an interface of the table");
            let list = v8::Global::new(self.scope, function);
            let code = {
                let mut scope = state::scope(self.scope).expect("the isolate's state");
                let (state, _) = scope.state_mut();
                state
                    .observable
                    .push(crate::observable_array::ObservableTemplates {
                        interface: M::INTERFACE,
                        attribute: M::NAME,
                        item,
                        list,
                        set: None,
                        delete: None,
                    });
                state.observable.len().saturating_sub(1)
            };
            let data = v8::Integer::new_from_unsigned(
                self.scope,
                u32::try_from(code).expect("a few attributes"),
            );
            let getter = v8::FunctionTemplate::builder(crate::observable_array::getter)
                .data(data.into())
                .signature(signature)
                .length(0)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(self.scope);
            let setter = v8::FunctionTemplate::builder(crate::observable_array::setter)
                .data(data.into())
                .signature(signature)
                .length(1)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(self.scope);
            checks_receiver(getter);
            checks_receiver(setter);
            self.getters
                .push((M::MEMBER, M::NAME, getter, desc.unforgeable));
            self.setters.push((M::NAME, setter));
            return;
        }
        match M::KIND {
            // A static attribute's (WebIDL's): an accessor of the interface
            // object, read-only.
            MemberKind::Getter if desc.is_static => {
                name_accessor(self.scope, function, "get", M::NAME);
                if desc.secure_context {
                    let global = v8::Global::new(self.scope, function);
                    self.secure
                        .static_members
                        .push(SecureStatic::Getter(M::NAME, global));
                } else {
                    let name = string(self.scope, M::NAME);
                    self.template.set_accessor_property(
                        name.into(),
                        Some(function),
                        None,
                        v8::PropertyAttribute::NONE,
                    );
                }
            }
            MemberKind::Getter => {
                self.getters
                    .push((M::MEMBER, M::NAME, function, desc.unforgeable));
            }
            MemberKind::Setter => self.setters.push((M::NAME, function)),
            MemberKind::Method => {
                if desc.is_static {
                    if desc.secure_context {
                        let global = v8::Global::new(self.scope, function);
                        self.secure
                            .static_members
                            .push(SecureStatic::Method(M::NAME, global));
                    } else {
                        let name = string(self.scope, M::NAME);
                        self.template.set(name.into(), function.into());
                    }
                } else {
                    self.methods
                        .push((M::MEMBER, M::NAME, function, desc.unforgeable));
                }
            }
            MemberKind::Constant(_)
            | MemberKind::Constructor
            | MemberKind::IndexedSetter
            | MemberKind::LegacyFactory => {
                unreachable!(
                    "a constant has no typed path, the rest are visited by kinds of their own"
                )
            }
        }
    }
}

/// Wraps `function` with [`rejecting`] whenever its WebIDL return type is a
/// `Promise<T>` (instance or static, operation or getter, single or overloaded).
fn maybe_rejecting<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    function: v8::Local<'s, v8::FunctionTemplate>,
    returns: TypeDesc,
    length: usize,
) -> v8::Local<'s, v8::FunctionTemplate> {
    if matches!(returns, TypeDesc::Promise(_)) {
        rejecting(scope, function, length)
    } else {
        function
    }
}

/// What a member returning a promise is installed as, in place of
/// `inner`, its function (whose `Signature` checks `this`, if any): a
/// function of no `Signature` that calls it, turning what it throws (a wrong
/// `this`, an argument that doesn't convert, the DOM's error) into a promise
/// rejected with that value (WebIDL's operations and attributes of promise
/// types; Blink's `ExceptionToRejectPromiseScope`). Only these members pay
/// for the call.
fn rejecting<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    inner: v8::Local<'s, v8::FunctionTemplate>,
    length: usize,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let global = v8::Global::new(scope, inner);
    let index = {
        let mut scope = state::scope(scope).expect("the isolate's state");
        let (state, _) = scope.state_mut();
        state.rejecting.push(global);
        state.rejecting.len().saturating_sub(1)
    };
    let data = v8::Integer::new_from_unsigned(
        scope,
        u32::try_from(index).expect("a few members return promises"),
    );
    v8::FunctionTemplate::builder(call_rejecting)
        .data(data.into())
        .length(i32::try_from(length).expect("a few parameters"))
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
}

/// Number of arguments buffered on the stack inside [`call_rejecting`] before
/// spilling to a heap `Vec`. Covers all common promise-returning WebIDL calls.
const REJECTING_INLINE_ARGS: usize = 4;

/// `rejecting`'s function: its member's called with `this` and the
/// arguments in a `TryCatch`; its result, or a promise rejected with what
/// it threw (script terminating: nothing, re-requesting termination).
fn call_rejecting(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_>,
) {
    let Some(index) = args
        .data()
        .uint32_value(scope)
        .and_then(|index| usize::try_from(index).ok())
    else {
        return;
    };
    let inner = {
        let mut scope = state::scope(scope).expect("the isolate's state");
        let (state, mut no_gc) = scope.state();
        no_gc.local(&state.rejecting[index])
    };
    let Some(function) = inner.get_function(scope) else {
        return;
    };
    let argc = usize::try_from(args.length()).unwrap_or(0);
    v8::tc_scope!(let tc, scope);
    let called = if argc == 0 {
        function.call(tc, args.this().into(), &[])
    } else if argc <= REJECTING_INLINE_ARGS {
        let first = args.get(0);
        let inline: [v8::Local<'_, v8::Value>; REJECTING_INLINE_ARGS] = std::array::from_fn(|at| {
            if at == 0 || at >= argc {
                first
            } else {
                args.get(i32::try_from(at).expect("at < REJECTING_INLINE_ARGS"))
            }
        });
        function.call(tc, args.this().into(), &inline[..argc])
    } else {
        let values: Vec<v8::Local<'_, v8::Value>> =
            (0..args.length()).map(|at| args.get(at)).collect();
        function.call(tc, args.this().into(), &values)
    };
    if let Some(result) = called {
        rv.set(result);
        return;
    }
    if tc.has_terminated() {
        bindings::stop_again(tc);
        return;
    }
    if !tc.can_continue() {
        tc.rethrow();
        return;
    }
    let Some(exception) = tc.exception() else {
        return;
    };
    tc.reset();
    let Some(resolver) = v8::PromiseResolver::new(tc) else {
        return;
    };
    resolver.reject(tc, exception);
    rv.set(resolver.get_promise(tc).into());
}

/// A member's function: its receiver checked by `signature` (none for a
/// static operation), `length` its `length`, not a constructor (WebIDL's
/// operations and accessors aren't).
fn member_builder<'s>(
    builder: v8::FunctionBuilder<'s, v8::FunctionTemplate>,
    signature: Option<v8::Local<'s, v8::Signature>>,
    length: usize,
) -> v8::FunctionBuilder<'s, v8::FunctionTemplate> {
    let builder = match signature {
        Some(signature) => builder.signature(signature),
        None => builder,
    };
    builder
        .length(i32::try_from(length).expect("a few parameters"))
        .constructor_behavior(v8::ConstructorBehavior::Throw)
}

/// A legacy caller's callback (an `[IsHTMLDDA]` object called): its
/// member's typed path through the front end that is V8's callback info
/// (`info_front::Called`), with no word of its receiver (the object
/// called, whatever called it), which is checked whole as it is
/// unwrapped.
struct LegacyCaller<M>(PhantomData<M>);

impl<M: TypedMember> bindings::StateInfoFunction<State> for LegacyCaller<M> {
    fn call(info: bindings::StateInfo<'_, State, bindings::Unsigned>) {
        let mut front = crate::info_front::InfoFront::<crate::info_front::Called>::new(info);
        census_label::<M>();
        M::call(&mut front);
        if M::KIND != MemberKind::Getter {
            front.report();
        }
    }
}

/// Names the running callback's member in the census (`base::census`);
/// nothing unless the census is kept.
#[inline(always)]
pub(crate) fn census_label<M: TypedMember>() {
    base::census::label(
        INTERFACES[M::INTERFACE].name,
        M::NAME,
        match M::KIND {
            MemberKind::Getter => "getter",
            MemberKind::Setter => "setter",
            MemberKind::Constructor => "constructor",
            _ => "method",
        },
    );
}

/// A member's callback: its typed path through the front end that is
/// V8's callback info (`info_front::InfoFront`), on the isolate's DOM,
/// its receiver checked against the function's signature; V8 told of the
/// DOM's growth after a call that may allocate.
pub(crate) struct InfoMember<M>(PhantomData<M>);

impl<M: TypedMember> bindings::StateInfoMethod<State> for InfoMember<M> {
    fn call(info: bindings::StateInfo<'_, State>) {
        let mut front = crate::info_front::InfoFront::<crate::info_front::Method>::new(info);
        census_label::<M>();
        M::call(&mut front);
        if M::KIND != MemberKind::Getter {
            front.report();
        }
    }
}

/// A static operation's callback (or a static attribute's getter's):
/// as `InfoMember`, with no receiver (its function has no signature).
pub(crate) struct InfoStatic<M>(PhantomData<M>);

impl<M: TypedMember> bindings::StateInfoFunction<State> for InfoStatic<M> {
    fn call(info: bindings::StateInfo<'_, State, bindings::Unsigned>) {
        let mut front = crate::info_front::InfoFront::<crate::info_front::Static>::new(info);
        census_label::<M>();
        M::call(&mut front);
        if M::KIND != MemberKind::Getter {
            front.report();
        }
    }
}

/// A constructor's callback (a legacy factory function's too): as
/// `InfoStatic` (a constructor's function has no signature), its `this`
/// the new object V8 made for the call, which the object it constructs is
/// wrapped by.
pub(crate) struct InfoConstructor<M>(PhantomData<M>);

impl<M: TypedMember> bindings::StateInfoFunction<State> for InfoConstructor<M> {
    fn call(info: bindings::StateInfo<'_, State, bindings::Unsigned>) {
        let mut front = crate::info_front::InfoFront::<crate::info_front::Construct>::new(info);
        census_label::<M>();
        M::call(&mut front);
        front.report();
    }
}

/// A form's call given V8's callback info alone (a method's, with its
/// receiver checked, and a static operation's or a constructor's): its
/// own function's callback.
type InfoCall = for<'s> fn(bindings::StateInfo<'s, State>);
type InfoStaticCall = for<'s> fn(bindings::StateInfo<'s, State, bindings::Unsigned>);

/// `M`'s call from a method's info.
fn info_call<M: TypedMember>(info: bindings::StateInfo<'_, State>) {
    <InfoMember<M> as bindings::StateInfoMethod<State>>::call(info);
}

/// As `info_call`, a static operation's or a constructor's.
fn info_static_call<M: TypedMember>(info: bindings::StateInfo<'_, State, bindings::Unsigned>) {
    if M::KIND == MemberKind::Constructor {
        <InfoConstructor<M> as bindings::StateInfoFunction<State>>::call(info);
    } else {
        <InfoStatic<M> as bindings::StateInfoFunction<State>>::call(info);
    }
}

/// What an overload set's function is.
#[derive(Clone, Copy)]
enum Overload<'s> {
    /// A method's: its receiver checked against the signature.
    Method(v8::Local<'s, v8::Signature>),
    /// A static operation's.
    Static,
    /// An interface's constructors'.
    Constructors,
}

/// An overloaded method's forms, or an interface's constructors when it has
/// several: their members (indexes in the interface's, the table's order)
/// and calls.
struct OverloadSet {
    interface: usize,
    members: Vec<usize>,
    info_calls: Vec<(InfoCall, InfoStaticCall)>,
}

impl OverloadSet {
    /// Its forms' descriptions, in `members`' order.
    fn forms(&self) -> impl Iterator<Item = &'static dom_api::Member> + '_ {
        let members = INTERFACES[self.interface].members;
        self.members.iter().map(move |&member| &members[member])
    }
}

/// Every overload set of the table, found at the first ask: derived from
/// the static table alone (each form's call is a function of the
/// process), so the same in every isolate and renderer, as Blink's
/// generated bindings' overload dispatch is code.
static OVERLOADS: OnceLock<Vec<OverloadSet>> = OnceLock::new();

/// Collects the overload sets: a method whose name another of its
/// interface's methods has, constructors when there are several.
#[derive(Default)]
struct CollectOverloads(Vec<OverloadSet>);

impl TypedVisitor for CollectOverloads {
    fn any<M: TypedMember>(&mut self) {
        // Known at compile time: only an overload's forms have their
        // calls' addresses taken (a function whose address is taken isn't
        // inlined as readily where V8's trampoline calls it: every
        // member's call would pay).
        if !const { dom_api::declare::is_overload(M::INTERFACE, M::MEMBER) } {
            return;
        }
        let members = INTERFACES[M::INTERFACE].members;
        let this = &members[M::MEMBER];
        let same = |member: &dom_api::Member| {
            member.kind == M::KIND && member.name == M::NAME && member.is_static == this.is_static
        };
        let info_call: (InfoCall, InfoStaticCall) = (info_call::<M>, info_static_call::<M>);
        let first = members.iter().position(same).expect("this member is one");
        match self
            .0
            .iter_mut()
            .find(|set| set.interface == M::INTERFACE && set.members.first() == Some(&first))
        {
            Some(set) => {
                set.members.push(M::MEMBER);
                set.info_calls.push(info_call);
            }
            None => self.0.push(OverloadSet {
                interface: M::INTERFACE,
                members: vec![M::MEMBER],
                info_calls: vec![info_call],
            }),
        }
    }
}

/// The overload set `INTERFACES[interface].members[member]` is a form of,
/// if any (by its index in `OVERLOADS`).
fn overload_set(interface: usize, member: usize) -> Option<usize> {
    OVERLOADS
        .get_or_init(|| {
            let mut collect = CollectOverloads::default();
            dom_api::visit_typed(&mut collect);
            // In the table's order, whatever order the visit took.
            for set in &mut collect.0 {
                let mut forms: Vec<_> = set
                    .members
                    .iter()
                    .copied()
                    .zip(set.info_calls.iter().copied())
                    .collect();
                forms.sort_by_key(|(member, _)| *member);
                (set.members, set.info_calls) = forms.into_iter().unzip();
            }
            collect.0
        })
        .iter()
        .position(|set| set.interface == interface && set.members.contains(&member))
}

/// The WebIDL `length` of an overload set: the fewest required arguments among
/// its forms.
fn overload_length(members: &[dom_api::Member], indices: &[usize]) -> usize {
    indices
        .iter()
        .map(|&member| members[member].required())
        .min()
        .unwrap_or(0)
}

/// The function of the overload set `set` and its WebIDL `length` (the fewest
/// arguments a form needs), its receiver checked by `signature` (a method's;
/// none for constructors and static operations).
fn overloaded_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    set: usize,
    kind: Overload<'s>,
) -> (v8::Local<'s, v8::FunctionTemplate>, usize) {
    let overloads = OVERLOADS.get().expect("made by `overload_set`");
    let members = INTERFACES[overloads[set].interface].members;
    let length = overload_length(members, &overloads[set].members);
    debug_assert!(
        overloads[set].members.windows(2).all(|pair| {
            matches!(members[pair[0]].returns, TypeDesc::Promise(_))
                == matches!(members[pair[1]].returns, TypeDesc::Promise(_))
        }),
        "overload forms must not mix promise and non-promise return types"
    );
    let data = v8::Integer::new_from_unsigned(scope, u32::try_from(set).expect("a few overloads"));
    let configure = |builder: v8::FunctionBuilder<'s, v8::FunctionTemplate>| {
        builder
            .data(data.into())
            .length(i32::try_from(length).expect("a few parameters"))
    };
    // Given V8's callback info alone, as a member's own function (the
    // form then called is too); with a signature, the form's info has the
    // receiver V8 checked against it.
    let template = match kind {
        Overload::Method(signature) => {
            let template = bindings::state_info_method_template::<State, Overloaded>(
                scope,
                signature,
                |builder| configure(builder).constructor_behavior(v8::ConstructorBehavior::Throw),
            );
            checks_receiver(template);
            template
        }
        Overload::Static | Overload::Constructors => {
            bindings::state_info_function_template::<State, Overloaded>(scope, configure)
        }
    };
    (template, length)
}

/// `template`, a member's function, made to have V8 check that its `this`
/// may be accessed: an object of an origin the calling realm's may not
/// reach (another security token) is refused before the call, as reading
/// its properties is (Blink's `IDLMemberInstaller` does it for every member
/// that isn't `[CrossOrigin]`; V8's default skips the check, so a realm's
/// own `document` getter would run on another origin's window). The
/// cross-origin properties' functions are others (`cross_origin`).
pub(crate) fn checks_receiver(template: v8::Local<'_, v8::FunctionTemplate>) {
    template.set_accept_any_receiver(false);
}

/// An overload set's function: the form for the arguments
/// (`resolve_overload`, an argument's interface told by its template),
/// called as its own function is; a `TypeError` for a number of them no
/// form takes.
struct Overloaded;

/// An overloaded method's (one with a signature): its form given the
/// info, whose receiver V8 checked.
impl bindings::StateInfoMethod<State> for Overloaded {
    fn call(mut info: bindings::StateInfo<'_, State>) {
        if let Some((set, form)) = Overloaded::info_form(&mut info) {
            (set.info_calls[form].0)(info);
        }
    }
}

/// An overloaded static operation's.
impl bindings::StateInfoFunction<State> for Overloaded {
    fn call(mut info: bindings::StateInfo<'_, State, bindings::Unsigned>) {
        if let Some((set, form)) = Overloaded::info_form(&mut info) {
            (set.info_calls[form].1)(info);
        }
    }
}

impl Overloaded {
    /// As `form`, of a call given its info alone: the set's number read
    /// from the function's data (a small integer, in place), the
    /// arguments told apart with the isolate; a scope only to throw.
    fn info_form<K>(
        info: &mut bindings::StateInfo<'_, State, K>,
    ) -> Option<(&'static OverloadSet, usize)> {
        let args = info.args();
        let set = v8::machopo::as_smi(args.data()).and_then(|set| usize::try_from(set).ok())?;
        let set = &OVERLOADS.get().expect("made with its template")[set];
        let mut forms = [&INTERFACES[set.interface].members[set.members[0]]; MOST_FORMS];
        let mut count = 0usize;
        for form in set.forms().take(MOST_FORMS) {
            forms[count] = form;
            count = count.saturating_add(1);
        }
        let forms = &forms[..count];
        let given = usize::try_from(args.length()).unwrap_or(0);
        let form = dom_api::resolve_overload(forms, given, |index, name| {
            let value = args.get(i32::try_from(index).unwrap_or(i32::MAX));
            implements(info.isolate(), value, name)
                .expect("an overload's interface `implements` knows")
        });
        match form {
            Ok(form) => Some((set, form)),
            Err(message) => {
                info.with_scope(|mut scope, _| {
                    crate::throw_type_error(
                        scope.scope(),
                        &format!("Failed to execute '{}': {message}", forms[0].name),
                    );
                });
                None
            }
        }
    }
}

/// The most forms an overload set has (`dom_api::resolve_overload` keeps
/// as many).
const MOST_FORMS: usize = 8;

/// The interfaces `implements` tells an object of.
const TOLD_APART: [&str; 3] = ["Uint8ClampedArray", "Path2D", "Blob"];

/// Whether `value` is an object of the interface named `name`, for the
/// interfaces an overload's forms are told apart by (`resolve_overload`,
/// `TOLD_APART`); `None` for another.
fn implements(
    scope: &mut v8::Isolate,
    value: v8::Local<'_, v8::Value>,
    name: &str,
) -> Option<bool> {
    Some(match name {
        "Uint8ClampedArray" => value.is_uint8_clamped_array(),
        "Path2D" => bindings::is_wrapper::<dom::Path2d>(scope, value),
        "Blob" => bindings::is_wrapper::<dom::Blob>(scope, value),
        _ => return None,
    })
}

/// The interfaces the table's overloads are told apart by that
/// `implements` doesn't tell (one would fail its resolution): none, the
/// tests check.
#[doc(hidden)]
pub fn overload_interfaces_untold() -> Vec<&'static str> {
    let _ = overload_set(0, 0);
    let mut names = Vec::new();
    for set in OVERLOADS.get().expect("just made") {
        let members = INTERFACES[set.interface].members;
        let forms: Vec<&dom_api::Member> =
            set.members.iter().map(|&member| &members[member]).collect();
        names.extend(
            dom_api::overload_interfaces(&forms)
                .into_iter()
                .filter(|name| !TOLD_APART.contains(name)),
        );
    }
    names
}

/// The nearest of `INTERFACES[interface]`'s ancestors with an indexed
/// getter, if it has none of its own.
fn indexed_ancestor(interface: usize) -> Option<usize> {
    let has = |desc: &dom_api::InterfaceDesc| desc.members.iter().any(|member| member.indexed);
    let mut at = INTERFACES[interface];
    if has(at) {
        return None;
    }
    while let Some(parent) = at.parent {
        let index = INTERFACES
            .iter()
            .position(|desc| desc.name == parent)
            .expect("a parent of the table");
        at = INTERFACES[index];
        if has(at) {
            return Some(index);
        }
    }
    None
}

/// The indexed getter of `ancestor` on another interface's instances
/// (`interface`'s, with its own indexed setter if it has one).
struct InheritedIndexed<'a, 's, 'i> {
    scope: &'a mut v8::PinScope<'s, 'i>,
    interface: usize,
    ancestor: usize,
    instance: v8::Local<'s, v8::ObjectTemplate>,
}

impl TypedVisitor for InheritedIndexed<'_, '_, '_> {
    fn indexed<M: TypedMember>(&mut self) {
        if M::INTERFACE == self.ancestor {
            set_indexed::<M>(self.scope, self.interface, self.instance);
        }
    }
}

/// `interface`'s instances' indexed getter, `M`, and its indexed setter if
/// it has one (`named::IndexedSetter`, which finds it by the interface's
/// index in the handler's data).
fn set_indexed<'s, M: TypedMember>(
    scope: &mut v8::PinScope<'s, '_>,
    interface: usize,
    instance: v8::Local<'s, v8::ObjectTemplate>,
) {
    let setter = INTERFACES[interface]
        .members
        .iter()
        .any(|member| member.kind == MemberKind::IndexedSetter);
    let data =
        v8::Integer::new_from_unsigned(scope, u32::try_from(interface).expect("a small table"));
    // The getter's interceptor is given V8's callback info alone, as a
    // member's function (`StateInfoIndexedGetter`).
    bindings::set_state_info_indexed_getter::<State, Indexed<M>, IndexedSetter>(
        scope,
        instance,
        data.into(),
        setter,
    );
}

/// Whether `INTERFACES[interface]` (or an ancestor) has an indexed getter.
fn has_indexed(interface: usize) -> bool {
    let mut at = Some(INTERFACES[interface]);
    while let Some(desc) = at {
        if desc.members.iter().any(|member| member.indexed) {
            return true;
        }
        at = desc
            .parent
            .and_then(|parent| INTERFACES.iter().find(|desc| desc.name == parent).copied());
    }
    false
}

/// An interface's indexed getter (`#[indexed]`, its typed path `M`):
/// `object[i]` calls it with `i`, its null no property (V8 then looks on
/// the prototype); `@@iterator` is `Array.prototype.values` (WebIDL's for an
/// interface with an indexed getter and `length`), on the prototype of the
/// interface that declares it. Its query and enumerator ask the getter
/// (`in`, `Object.keys`, a property's descriptor).
fn install_indexed<'s, M: TypedMember>(
    scope: &mut v8::PinScope<'s, '_>,
    interface: usize,
    instance: v8::Local<'s, v8::ObjectTemplate>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) {
    set_indexed::<M>(scope, interface, instance);
    // A window's child windows by index are its `WindowProxy`'s (HTML's
    // `[[GetOwnProperty]]`), no indexed getter of WebIDL's: not iterable.
    if INTERFACES[interface].name == "Window" {
        return;
    }
    let iterator = v8::Symbol::get_iterator(scope);
    prototype.set_intrinsic_data_property(
        iterator.into(),
        v8::Intrinsic::ArrayProtoValues,
        v8::PropertyAttribute::DONT_ENUM,
    );
}

/// `object[index]`: the indexed getter's typed path, its one argument the
/// index.
struct Indexed<M>(PhantomData<M>);

/// `object[index]` of a plain getter: through the front end that is the
/// interceptor's info, its index read as the number it is. A result that
/// is null or an empty string is no item (`info_front::NoItem`): V8 then
/// looks on the prototype.
impl<M: TypedMember> bindings::StateInfoIndexedGetter<State> for Indexed<M> {
    fn get(info: bindings::StateIndexInfo<'_, State>) -> v8::Intercepted {
        let mut front = crate::info_front::InfoFront::<crate::info_front::IndexedGet>::new(info);
        census_label::<M>();
        M::call(&mut front);
        if front.noted().0 {
            v8::Intercepted::kNo
        } else {
            v8::Intercepted::kYes
        }
    }

    /// WebIDL's supported property indices: those below the interface's
    /// `length`, read alone (no item is made, nothing is rooted). The
    /// property is writable if the object's interface has an indexed
    /// setter (its index is the interceptor's data).
    fn query(mut info: bindings::StateIndexInfo<'_, State>) -> Option<bool> {
        let index = info.index();
        let interface = v8::machopo::as_smi(info.data())
            .and_then(|interface| usize::try_from(interface).ok())
            .expect("indexed interceptors carry their interface's index");
        let writable = bindings::InfoState::state(&mut info).0.named[interface]
            .indexed_set
            .is_some();
        let mut front = crate::info_front::InfoFront::<crate::info_front::IndexedGet>::new(info);
        (index < M::indexed_length(&mut front)).then_some(writable)
    }

    fn length(info: bindings::StateIndexInfo<'_, State>) -> u32 {
        let mut front = crate::info_front::InfoFront::<crate::info_front::IndexedGet>::new(info);
        M::indexed_length(&mut front)
    }
}

fn illegal_constructor(
    scope: &mut v8::PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    crate::throw_type_error(scope, "Illegal constructor");
}

/// WebIDL's legacy callback interface object of `interface`: a function
/// named for it, without a `prototype`, that throws when called, with its
/// constants (read-only, enumerable, not configurable).
fn callback_interface_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    interface: &dom_api::declare::CallbackInterfaceDesc,
) -> Option<v8::Local<'s, v8::Function>> {
    let template = v8::FunctionTemplate::new(scope, illegal_constructor);
    template.set_class_name(string(scope, interface.name));
    template.remove_prototype();
    let function = template.get_function(scope)?;
    for &(name, value) in interface.constants {
        let name = string(scope, name);
        let value = v8::Integer::new_from_unsigned(scope, value);
        function.define_own_property(
            scope,
            name.into(),
            value.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
        )?;
    }
    Some(function)
}

/// A new wrapper of `INTERFACES[interface]`'s, in the current context,
/// wrapping nothing yet: a copy of the context's boilerplate (Blink's
/// `CreateWrapperFromCache`). V8 allocates: never in an operation of the
/// DOM.
pub(crate) fn new_wrapper<'s>(
    scope: &mut Scope<'_, 's, '_>,
    interface: usize,
) -> v8::Local<'s, v8::Object> {
    new_wrapper_unwrapped(scope, interface).into_object()
}

/// `new_wrapper`, as what it is: a copy of the boilerplate nothing else
/// holds, which wraps its object with no check (`InfoNoGc::wrap_new`).
pub(crate) fn new_wrapper_unwrapped<'s>(
    scope: &mut Scope<'_, 's, '_>,
    interface: usize,
) -> bindings::NewWrapper<'s> {
    let context = scope.scope().get_current_context();
    let cached = {
        let (state, mut no_gc) = scope.state();
        match &state.boilerplates[interface] {
            Some((of, boilerplate)) if *of == context => Some(no_gc.boilerplate(boilerplate)),
            _ => None,
        }
    };
    if let Some(boilerplate) = cached {
        return bindings::new_wrapper(scope.scope(), boilerplate);
    }
    let template = template(scope, interface);
    let scope_ = scope.scope();
    let instance = template.instance_template(scope_);
    let boilerplate =
        bindings::Boilerplate::instantiate(scope_, instance).expect("a wrapper boilerplate");
    let context = v8::Global::new(scope_, context);
    scope.state_mut().0.boilerplates[interface] = Some((context, boilerplate));
    if scope.state().0.has_secure_in_chain[interface] {
        ensure_secure_prototype_chain(scope, interface);
    }
    ensure_unscopables_chain(scope, interface);
    let boilerplate = {
        let (state, mut no_gc) = scope.state();
        let (_, boilerplate) = state.boilerplates[interface]
            .as_ref()
            .expect("the boilerplate just made");
        no_gc.boilerplate(boilerplate)
    };
    bindings::new_wrapper(scope.scope(), boilerplate)
}

/// The kind of global a realm's is: what its realm has of the table
/// (WebIDL's `[Exposed]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalKind {
    Window,
    DedicatedWorker,
    SharedWorker,
}

impl GlobalKind {
    /// Whether its realm has an interface exposed in `exposed`.
    pub(crate) fn has(self, exposed: dom_api::declare::Exposed) -> bool {
        match self {
            Self::Window => exposed.window,
            Self::DedicatedWorker => exposed.in_dedicated_worker(),
            Self::SharedWorker => exposed.in_shared_worker(),
        }
    }
}

/// Installs the interface objects of the table's interfaces exposed in a
/// global of `kind` (WebIDL's `[Exposed]`, `InterfaceDesc::exposed`),
/// `DOMException` and `QuotaExceededError`, and in a window the legacy
/// callback interface objects (`NodeFilter`), aliases and factory functions
/// (`Image`), on `global`: lazy data properties (made the first time they
/// are read), not enumerable, as WebIDL's interface objects. The isolate's
/// DOM is made with the first.
pub fn install(
    scope: &mut v8::PinScope<'_, '_>,
    global: v8::Local<'_, v8::Object>,
    kind: GlobalKind,
    is_secure_context: bool,
) {
    state::install(scope, kind);
    crate::streams::install(scope, global);
    let window = kind == GlobalKind::Window;
    let names = INTERFACES
        .iter()
        .map(|interface| {
            (
                interface.name,
                kind.has(interface.exposed)
                    && !interface.no_interface_object
                    && (!interface.secure_context || is_secure_context),
            )
        })
        .chain([("DOMException", true), ("QuotaExceededError", true)])
        .chain(
            CALLBACK_INTERFACES
                .iter()
                .map(|interface| (interface.name, window)),
        );
    for (index, (name, exposed)) in names.enumerate() {
        if !exposed {
            continue;
        }
        let name = string(scope, name);
        let data = v8::Integer::new(scope, i32::try_from(index).expect("a small table"));
        global.set_lazy_data_property_with_data(
            scope,
            name.into(),
            interface_object,
            data.into(),
            v8::PropertyAttribute::DONT_ENUM,
            v8::SideEffectType::HasNoSideEffect,
            v8::SideEffectType::HasSideEffect,
        );
    }
    if !window {
        return;
    }
    // WebIDL's `[LegacyWindowAlias]`es: the same interface object by
    // another name.
    for (alias, name) in LEGACY_WINDOW_ALIASES {
        let index = INTERFACES
            .iter()
            .position(|interface| interface.name == name)
            .expect("an interface of the table");
        if INTERFACES[index].secure_context && !is_secure_context {
            continue;
        }
        let alias = string(scope, alias);
        let data = v8::Integer::new(scope, i32::try_from(index).expect("a small table"));
        global.set_lazy_data_property_with_data(
            scope,
            alias.into(),
            interface_object,
            data.into(),
            v8::PropertyAttribute::DONT_ENUM,
            v8::SideEffectType::HasNoSideEffect,
            v8::SideEffectType::HasSideEffect,
        );
    }
    // WebIDL's legacy factory functions (`Option`), each by its interface's
    // and member's index.
    for (interface, desc) in INTERFACES.iter().enumerate() {
        for (member, entry) in desc.members.iter().enumerate() {
            if entry.kind != MemberKind::LegacyFactory {
                continue;
            }
            if (desc.secure_context || entry.secure_context) && !is_secure_context {
                continue;
            }
            let name = string(scope, entry.name);
            let data = v8::Integer::new_from_unsigned(scope, factory_data(interface, member));
            global.set_lazy_data_property_with_data(
                scope,
                name.into(),
                legacy_factory_object,
                data.into(),
                v8::PropertyAttribute::DONT_ENUM,
                v8::SideEffectType::HasNoSideEffect,
                v8::SideEffectType::HasSideEffect,
            );
        }
    }
}

/// Upgrades an existing reused initial `about:blank` realm whose
/// `is_secure_context` transitioned from `false` to `true`: installs missing
/// lazy `[SecureContext]` globals and adds `[SecureContext]` members to any
/// interface templates already instantiated in this isolate.
pub(crate) fn upgrade_to_secure_context(
    scope: &mut v8::PinScope<'_, '_>,
    global: v8::Local<'_, v8::Object>,
    kind: GlobalKind,
) {
    let window = kind == GlobalKind::Window;
    for (index, interface) in INTERFACES.iter().enumerate() {
        if !interface.secure_context || !kind.has(interface.exposed) {
            continue;
        }
        let name = string(scope, interface.name);
        if global.has_own_property(scope, name.into()) != Some(false) {
            continue;
        }
        let data = v8::Integer::new(scope, i32::try_from(index).expect("a small table"));
        global.set_lazy_data_property_with_data(
            scope,
            name.into(),
            interface_object,
            data.into(),
            v8::PropertyAttribute::DONT_ENUM,
            v8::SideEffectType::HasNoSideEffect,
            v8::SideEffectType::HasSideEffect,
        );
    }
    if window {
        for (alias, name) in LEGACY_WINDOW_ALIASES {
            let index = INTERFACES
                .iter()
                .position(|interface| interface.name == name)
                .expect("an interface of the table");
            if !INTERFACES[index].secure_context {
                continue;
            }
            let alias = string(scope, alias);
            if global.has_own_property(scope, alias.into()) != Some(false) {
                continue;
            }
            let data = v8::Integer::new(scope, i32::try_from(index).expect("a small table"));
            global.set_lazy_data_property_with_data(
                scope,
                alias.into(),
                interface_object,
                data.into(),
                v8::PropertyAttribute::DONT_ENUM,
                v8::SideEffectType::HasNoSideEffect,
                v8::SideEffectType::HasSideEffect,
            );
        }
        for (interface, desc) in INTERFACES.iter().enumerate() {
            for (member, entry) in desc.members.iter().enumerate() {
                if entry.kind != MemberKind::LegacyFactory
                    || !(desc.secure_context || entry.secure_context)
                {
                    continue;
                }
                let name = string(scope, entry.name);
                if global.has_own_property(scope, name.into()) != Some(false) {
                    continue;
                }
                let data = v8::Integer::new_from_unsigned(scope, factory_data(interface, member));
                global.set_lazy_data_property_with_data(
                    scope,
                    name.into(),
                    legacy_factory_object,
                    data.into(),
                    v8::PropertyAttribute::DONT_ENUM,
                    v8::SideEffectType::HasNoSideEffect,
                    v8::SideEffectType::HasSideEffect,
                );
            }
        }
    }
    let current = scope.get_current_context();
    let Some(mut state_scope) = state::scope(scope) else {
        return;
    };
    let to_update: Vec<usize> = {
        let state = state_scope.state_mut().0;
        for slot in &mut state.boilerplates {
            if slot.as_ref().is_some_and(|(ctx, _)| *ctx == current) {
                *slot = None;
            }
        }
        (0..INTERFACES.len())
            .filter(|&index| {
                !INTERFACES[index].namespace
                    && state.templates[index].is_some()
                    && state.secure_members[index].is_some()
            })
            .collect()
    };
    for index in to_update {
        let function = template(&mut state_scope, index).get_function(state_scope.scope());
        if let Some(function) = function {
            ensure_secure_on_interface(&mut state_scope, index, function);
        }
    }
}

/// Eagerly installs any `[SecureContext]` members declared on the `#[global]`
/// interface for `kind` and its ancestor prototype chain (e.g.
/// `WorkerGlobalScope.prototype`) in `context`.
pub(crate) fn install_global_secure_members(
    scope: &mut Scope<'_, '_, '_>,
    context: v8::Local<'_, v8::Context>,
    kind: GlobalKind,
) {
    let name = match kind {
        GlobalKind::Window => "Window",
        GlobalKind::DedicatedWorker => "DedicatedWorkerGlobalScope",
        GlobalKind::SharedWorker => "SharedWorkerGlobalScope",
    };
    let Some(index) = INTERFACES.iter().position(|desc| desc.name == name) else {
        return;
    };
    let _ = template(scope, index);
    if !scope.state().0.has_secure_in_chain[index] {
        return;
    }
    ensure_secure_prototype_chain(scope, index);
    if scope.state().0.secure_members[index].is_none() {
        return;
    }
    let global = context.global(scope.scope());
    let marker = secure_global_marker(scope);
    let scope_ = scope.scope();
    let Some(proto_val) = global.get_prototype(scope_) else {
        return;
    };
    let Ok(proto) = v8::Local::<v8::Object>::try_from(proto_val) else {
        return;
    };
    if proto.has_private(scope_, marker) == Some(true) {
        return;
    }
    let true_val = v8::Boolean::new(scope_, true);
    let _ = proto.set_private(scope_, marker, true_val.into());
    install_secure_proto_entries(scope, index, global, false, true);
    install_secure_proto_entries(scope, index, global, true, true);
}

fn secure_marker<'s>(scope: &mut Scope<'_, 's, '_>) -> v8::Local<'s, v8::Private> {
    let cached = {
        let (state, mut no_gc) = scope.state();
        state
            .secure_marker
            .as_ref()
            .map(|marker| no_gc.local(marker))
    };
    if let Some(marker) = cached {
        return marker;
    }
    let name = string(scope.scope(), "machopo:templates:secure_installed");
    let marker = v8::Private::for_api(scope.scope(), Some(name));
    let global = v8::Global::new(scope.scope(), marker);
    scope.state_mut().0.secure_marker = Some(global);
    marker
}

fn secure_global_marker<'s>(scope: &mut Scope<'_, 's, '_>) -> v8::Local<'s, v8::Private> {
    let cached = {
        let (state, mut no_gc) = scope.state();
        state
            .secure_global_marker
            .as_ref()
            .map(|marker| no_gc.local(marker))
    };
    if let Some(marker) = cached {
        return marker;
    }
    let name = string(scope.scope(), "machopo:templates:secure_global_installed");
    let marker = v8::Private::for_api(scope.scope(), Some(name));
    let global = v8::Global::new(scope.scope(), marker);
    scope.state_mut().0.secure_global_marker = Some(global);
    marker
}

/// Ensures `[SecureContext]` members are installed on `interface` and every
/// ancestor interface in the current realm, if the current realm is a secure
/// context.
fn ensure_secure_prototype_chain(scope: &mut Scope<'_, '_, '_>, interface: usize) {
    let context = scope.scope().get_current_context();
    if !crate::conditional_features::is_secure_context_in(scope, context) {
        return;
    }
    let mut current = Some(interface);
    while let Some(idx) = current {
        if !scope.state().0.has_secure_in_chain[idx] {
            break;
        }
        if scope.state().0.secure_members[idx].is_some()
            && let Some(function) = template(scope, idx).get_function(scope.scope())
        {
            ensure_secure_on_interface_unchecked(scope, idx, function);
        }
        current = INTERFACES[idx].parent.map(|parent| {
            INTERFACES
                .iter()
                .position(|desc| desc.name == parent)
                .expect("a parent of the table")
        });
    }
}

/// Ensures `[SecureContext]` members are installed on `function` and its
/// `prototype` in the current realm when it is a secure context.
fn ensure_secure_on_interface(
    scope: &mut Scope<'_, '_, '_>,
    interface: usize,
    function: v8::Local<'_, v8::Function>,
) {
    if scope.state().0.secure_members[interface].is_none() {
        return;
    }
    let context = scope.scope().get_current_context();
    if !crate::conditional_features::is_secure_context_in(scope, context) {
        return;
    }
    ensure_secure_on_interface_unchecked(scope, interface, function);
}

fn ensure_secure_on_interface_unchecked(
    scope: &mut Scope<'_, '_, '_>,
    interface: usize,
    function: v8::Local<'_, v8::Function>,
) {
    let marker = secure_marker(scope);
    let scope_ = scope.scope();
    let true_val = v8::Boolean::new(scope_, true);
    if function.has_private(scope_, marker) != Some(true) {
        let _ = function.set_private(scope_, marker, true_val.into());
        install_secure_statics(scope, interface, function.into(), true);
    }
    let proto_key = string(scope.scope(), "prototype");
    if let Some(proto_val) = function.get(scope.scope(), proto_key.into())
        && let Ok(proto) = v8::Local::<v8::Object>::try_from(proto_val)
    {
        let marker = secure_marker(scope);
        let scope_ = scope.scope();
        if proto.has_private(scope_, marker) != Some(true) {
            let _ = proto.set_private(scope_, marker, true_val.into());
            // For `#[global]` interfaces, methods and attributes belong on the
            // global object itself (installed by `install_global_secure_members`);
            // only constants go on its prototype.
            if INTERFACES[interface].global {
                let constants: Vec<(&'static str, u32)> = scope.state().0.secure_members[interface]
                    .as_ref()
                    .map(|secure| secure.constants.clone())
                    .unwrap_or_default();
                let scope_ = scope.scope();
                for (name, value) in constants {
                    let key = string(scope_, name);
                    let value = v8::Integer::new_from_unsigned(scope_, value);
                    let _ = proto.define_own_property(scope_, key.into(), value.into(), constant());
                }
            } else {
                install_secure_proto_entries(scope, interface, proto, false, false);
            }
        }
    }
}

enum LocalStatic<'s> {
    Method(&'static str, v8::Local<'s, v8::FunctionTemplate>),
    Getter(&'static str, v8::Local<'s, v8::FunctionTemplate>),
}

enum LocalProto<'s> {
    Constant(&'static str, u32),
    Method(&'static str, v8::Local<'s, v8::FunctionTemplate>),
    Attribute {
        name: &'static str,
        getter: v8::Local<'s, v8::FunctionTemplate>,
        setter: Option<v8::Local<'s, v8::FunctionTemplate>>,
    },
}

fn install_secure_statics(
    scope: &mut Scope<'_, '_, '_>,
    interface: usize,
    target: v8::Local<'_, v8::Object>,
    include_constants: bool,
) {
    let (constants, statics): (Vec<_>, Vec<_>) = {
        let (state, mut no_gc) = scope.state();
        let Some(secure) = state.secure_members[interface].as_ref() else {
            return;
        };
        let constants = if include_constants {
            secure.constants.clone()
        } else {
            Vec::new()
        };
        let statics = secure
            .static_members
            .iter()
            .map(|entry| match entry {
                SecureStatic::Method(name, ft) => LocalStatic::Method(name, no_gc.local(ft)),
                SecureStatic::Getter(name, ft) => LocalStatic::Getter(name, no_gc.local(ft)),
            })
            .collect();
        (constants, statics)
    };
    let scope_ = scope.scope();
    for (name, value) in constants {
        let key = string(scope_, name);
        let value = v8::Integer::new_from_unsigned(scope_, value);
        let _ = target.define_own_property(scope_, key.into(), value.into(), constant());
    }
    for entry in statics {
        match entry {
            LocalStatic::Method(name, ft) => {
                if let Some(function) = ft.get_function(scope_) {
                    let key = string(scope_, name);
                    function.set_name(key);
                    let _ = target.define_own_property(
                        scope_,
                        key.into(),
                        function.into(),
                        v8::PropertyAttribute::NONE,
                    );
                }
            }
            LocalStatic::Getter(name, ft) => {
                define_secure_accessor(scope_, target, name, ft, None, false);
            }
        }
    }
}

fn install_secure_proto_entries(
    scope: &mut Scope<'_, '_, '_>,
    interface: usize,
    target: v8::Local<'_, v8::Object>,
    unforgeable_entries: bool,
    skip_constants: bool,
) {
    let entries: Vec<LocalProto<'_>> = {
        let (state, mut no_gc) = scope.state();
        let Some(secure) = state.secure_members[interface].as_ref() else {
            return;
        };
        let list = if unforgeable_entries {
            &secure.unforgeable
        } else {
            &secure.prototype
        };
        list.iter()
            .filter_map(|entry| match entry {
                SecureProto::Constant(name, value) => {
                    (!skip_constants).then_some(LocalProto::Constant(name, *value))
                }
                SecureProto::Method(name, ft) => Some(LocalProto::Method(name, no_gc.local(ft))),
                SecureProto::Attribute {
                    name,
                    getter,
                    setter,
                } => Some(LocalProto::Attribute {
                    name,
                    getter: no_gc.local(getter),
                    setter: setter.as_ref().map(|s| no_gc.local(s)),
                }),
            })
            .collect()
    };
    let scope_ = scope.scope();
    for entry in entries {
        match entry {
            LocalProto::Constant(name, value) => {
                let key = string(scope_, name);
                let value = v8::Integer::new_from_unsigned(scope_, value);
                let _ = target.define_own_property(scope_, key.into(), value.into(), constant());
            }
            LocalProto::Method(name, ft) => {
                if let Some(function) = ft.get_function(scope_) {
                    let key = string(scope_, name);
                    function.set_name(key);
                    let attrs = if unforgeable_entries {
                        unforgeable() | v8::PropertyAttribute::READ_ONLY
                    } else {
                        v8::PropertyAttribute::NONE
                    };
                    let _ = target.define_own_property(scope_, key.into(), function.into(), attrs);
                }
            }
            LocalProto::Attribute {
                name,
                getter,
                setter,
            } => {
                define_secure_accessor(scope_, target, name, getter, setter, unforgeable_entries);
            }
        }
    }
}

fn define_secure_accessor(
    scope: &mut v8::PinScope<'_, '_>,
    target: v8::Local<'_, v8::Object>,
    name: &str,
    getter: v8::Local<'_, v8::FunctionTemplate>,
    setter: Option<v8::Local<'_, v8::FunctionTemplate>>,
    is_unforgeable: bool,
) {
    let Some(getter_fn) = getter.get_function(scope) else {
        return;
    };
    let getter_name = string(scope, &format!("get {name}"));
    getter_fn.set_name(getter_name);
    let setter_val: v8::Local<'_, v8::Value> = match setter {
        Some(setter) => {
            let Some(setter_fn) = setter.get_function(scope) else {
                return;
            };
            let setter_name = string(scope, &format!("set {name}"));
            setter_fn.set_name(setter_name);
            setter_fn.into()
        }
        None => v8::undefined(scope).into(),
    };
    let mut descriptor = v8::PropertyDescriptor::new_from_get_set(getter_fn.into(), setter_val);
    descriptor.set_enumerable(true);
    descriptor.set_configurable(!is_unforgeable);
    let key = string(scope, name);
    let _ = target.define_property(scope, key.into(), &descriptor);
}

/// The global's other names of interface objects, and theirs: Blink's
/// IDL gives `MutationObserver` `[LegacyWindowAlias=WebKitMutationObserver]`
/// (the DOM's doesn't) and Geometry gives `DOMMatrix`
/// `[LegacyWindowAlias=WebKitCSSMatrix]`.
const LEGACY_WINDOW_ALIASES: [(&str, &str); 2] = [
    ("WebKitMutationObserver", "MutationObserver"),
    ("WebKitCSSMatrix", "DOMMatrix"),
];

/// A legacy factory function's lazy property's data: its interface's and
/// member's indices.
fn factory_data(interface: usize, member: usize) -> u32 {
    let interface = u32::try_from(interface).expect("a small table");
    let member = u32::try_from(member).expect("a small interface");
    assert!(member < 1 << 10, "fewer than 1024 members");
    interface
        .checked_mul(1 << 10)
        .and_then(|index| index.checked_add(member))
        .expect("a small table")
}

/// A legacy factory function of the global, read the first time: a
/// function of its typed path (which checks it is called with `new`) whose
/// `prototype` is its interface's prototype object, read-only (WebIDL's).
fn legacy_factory_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let data = v8::Local::<v8::Integer>::try_from(args.data())
        .ok()
        .and_then(|data| u32::try_from(data.value()).ok())
        .expect("a legacy factory's lazy property carries its indices");
    let index = |bits: u32| usize::try_from(bits).expect("a small table");
    let (interface, member) = (index(data >> 10), index(data & ((1 << 10) - 1)));
    let Some(context) = args.holder().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(mut scope) = state::scope(scope) else {
        return;
    };
    let mut factory = Factory {
        scope: scope.scope(),
        interface,
        member,
        template: None,
    };
    dom_api::visit_typed(&mut factory);
    let template = factory.template.expect("a legacy factory's typed path");
    let Some(function) = template.get_function(scope.scope()) else {
        return;
    };
    let name = string(scope.scope(), INTERFACES[interface].members[member].name);
    function.set_name(name);
    let Some(object) = interface_function(&mut scope, interface) else {
        return;
    };
    let key = string(scope.scope(), "prototype");
    let Some(prototype) = object.get(scope.scope(), key.into()) else {
        return;
    };
    function.define_own_property(
        scope.scope(),
        key.into(),
        prototype,
        v8::PropertyAttribute::READ_ONLY
            | v8::PropertyAttribute::DONT_ENUM
            | v8::PropertyAttribute::DONT_DELETE,
    );
    rv.set(function.into());
}

/// A legacy factory function's template, from its typed path.
struct Factory<'a, 's, 'i> {
    scope: &'a mut v8::PinScope<'s, 'i>,
    interface: usize,
    member: usize,
    template: Option<v8::Local<'s, v8::FunctionTemplate>>,
}

impl TypedVisitor for Factory<'_, '_, '_> {
    fn legacy_factory<M: TypedMember>(&mut self) {
        if M::INTERFACE != self.interface || M::MEMBER != self.member {
            return;
        }
        let length = INTERFACES[M::INTERFACE].members[M::MEMBER].required();
        // Called as a constructor, its `new.target` read as one's.
        self.template = Some(bindings::state_info_function_template::<
            State,
            InfoConstructor<M>,
        >(self.scope, |builder| {
            builder.length(i32::try_from(length).expect("a few parameters"))
        }));
    }
}

/// An interface object of the global, read the first time: V8 replaces the
/// property with a data property of it.
fn interface_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let index = v8::Local::<v8::Integer>::try_from(args.data())
        .expect("an interface object's lazy property carries its index")
        .value();
    let index = usize::try_from(index).expect("an interface index");
    let Some(context) = args.holder().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(mut scope) = state::scope(scope) else {
        return;
    };
    if INTERFACES
        .get(index)
        .is_some_and(|interface| interface.namespace)
    {
        if let Some(object) = namespace_object(&mut scope, index) {
            rv.set(object.into());
        }
        return;
    }
    let function = match index.checked_sub(INTERFACES.len()) {
        None => interface_function(&mut scope, index),
        Some(0) => exception::interface_object(&mut scope),
        Some(1) => exception::quota_interface_object(&mut scope),
        Some(callback) => callback_interface_object(
            scope.scope(),
            &CALLBACK_INTERFACES[callback.saturating_sub(2)],
        ),
    };
    if let Some(function) = function {
        rv.set(function.into());
    }
}

/// The namespace `INTERFACES[interface]` (WebIDL's namespace object): a
/// plain object of the current realm (`Object.prototype`'s, not callable)
/// with its operations and its name as its class string, as Blink's
/// generated `InstallInterfaceTemplate` for a namespace makes it. Its
/// operations are the template's static ones, taken off its function.
fn namespace_object<'s>(
    scope: &mut Scope<'_, 's, '_>,
    interface: usize,
) -> Option<v8::Local<'s, v8::Object>> {
    let function = template(scope, interface).get_function(scope.scope())?;
    let current = scope.scope().get_current_context();
    let is_secure = crate::conditional_features::is_secure_context_in(scope, current);
    let object = {
        let scope_ = scope.scope();
        let object = v8::Object::new(scope_);
        let desc = &INTERFACES[interface];
        let mut names: Vec<&str> = desc
            .members
            .iter()
            .filter(|member| !member.secure_context)
            .map(|member| member.name)
            .collect();
        names.dedup();
        for name in names {
            let key = string(scope_, name);
            let operation = function.get(scope_, key.into())?;
            object.define_own_property(scope_, key.into(), operation, v8::PropertyAttribute::NONE);
        }
        object
    };
    if is_secure {
        install_secure_statics(scope, interface, object, false);
    }
    let scope_ = scope.scope();
    let desc = &INTERFACES[interface];
    let tag = v8::Symbol::get_to_string_tag(scope_);
    let name = string(scope_, desc.name);
    object.define_own_property(
        scope_,
        tag.into(),
        name.into(),
        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
    );
    Some(object)
}

/// `INTERFACES[interface]`'s interface object in the current realm, whose
/// prototype is its parent's (WebIDL's; V8's `Inherit` links only their
/// prototype objects), as Blink sets it.
fn interface_function<'s>(
    scope: &mut Scope<'_, 's, '_>,
    interface: usize,
) -> Option<v8::Local<'s, v8::Function>> {
    let function = template(scope, interface).get_function(scope.scope())?;
    if let Some(parent) = INTERFACES[interface].parent {
        let parent = INTERFACES
            .iter()
            .position(|interface| interface.name == parent)
            .expect("an interface of the table");
        let parent = interface_function(scope, parent)?;
        function.set_prototype(scope.scope(), parent.into())?;
    }
    ensure_secure_on_interface(scope, interface, function);
    ensure_unscopables_on_interface(scope, interface, function);
    Some(function)
}

fn interface_has_unscopables(interface: usize) -> bool {
    INTERFACES
        .get(interface)
        .is_some_and(|desc| desc.members.iter().any(|m| m.unscopable))
}

fn ensure_unscopables_chain(scope: &mut Scope<'_, '_, '_>, interface: usize) {
    let mut current = Some(interface);
    while let Some(idx) = current {
        if interface_has_unscopables(idx)
            && let Some(function) = template(scope, idx).get_function(scope.scope())
        {
            ensure_unscopables_on_interface(scope, idx, function);
        }
        current = INTERFACES.get(idx).and_then(|desc| {
            desc.parent.map(|parent| {
                INTERFACES
                    .iter()
                    .position(|d| d.name == parent)
                    .expect("a parent of the table")
            })
        });
    }
}

/// Installs WebIDL's `@@unscopables` null-prototype object on `function`'s
/// `prototype` for interfaces that declare any `#[unscopable]` members.
fn ensure_unscopables_on_interface(
    scope: &mut Scope<'_, '_, '_>,
    interface: usize,
    function: v8::Local<'_, v8::Function>,
) {
    if !interface_has_unscopables(interface) {
        return;
    }
    let scope_ = scope.scope();
    let proto_key = string(scope_, "prototype");
    let Some(proto_val) = function.get(scope_, proto_key.into()) else {
        return;
    };
    let Ok(proto) = v8::Local::<v8::Object>::try_from(proto_val) else {
        return;
    };
    let sym = v8::Symbol::get_unscopables(scope_);
    if proto.has_own_property(scope_, sym.into()) == Some(true) {
        return;
    }
    let mut seen: Vec<&'static str> = Vec::new();
    for member in INTERFACES[interface].members {
        if member.unscopable && !seen.contains(&member.name) {
            seen.push(member.name);
        }
    }
    let names: Vec<v8::Local<'_, v8::Name>> = seen
        .iter()
        .map(|name| string(scope_, name).into())
        .collect();
    let true_val: v8::Local<'_, v8::Value> = v8::Boolean::new(scope_, true).into();
    let values = vec![true_val; names.len()];
    let null = v8::null(scope_);
    let unscopables =
        v8::Object::with_prototype_and_properties(scope_, null.into(), &names, &values);
    let _ = proto.define_own_property(
        scope_,
        sym.into(),
        unscopables.into(),
        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
    );
}

/// The prototype's `Symbol.toStringTag`: the interface's name (WebIDL's
/// class string), read-only, not enumerable.
pub(crate) fn to_string_tag(
    scope: &mut v8::PinScope<'_, '_>,
    prototype: v8::Local<'_, v8::ObjectTemplate>,
    name: &str,
) {
    let tag = v8::Symbol::get_to_string_tag(scope);
    let name = string(scope, name);
    prototype.set_with_attr(
        tag.into(),
        name.into(),
        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
    );
}

/// A WebIDL constant's attributes: read-only, not configurable.
pub(crate) fn constant() -> v8::PropertyAttribute {
    v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE
}

/// An internalized string of `text`, a name.
pub(crate) fn string<'s>(
    scope: &v8::PinScope<'s, '_, ()>,
    text: &str,
) -> v8::Local<'s, v8::String> {
    v8::String::new_from_utf8(scope, text.as_bytes(), v8::NewStringType::Internalized)
        .expect("a short name")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use dom_api::declare::{Exposed, Param};
    use dom_api::{INTERFACES, Member, MemberKind, TypeDesc};

    use super::{GlobalKind, maybe_rejecting, overload_length, rejecting, state, string};

    const REQUIRED: Param = Param {
        name: "x",
        ty: TypeDesc::Undefined,
        optional: false,
    };
    const OPTIONAL: Param = Param {
        name: "y",
        ty: TypeDesc::Undefined,
        optional: true,
    };

    fn method_with(params: &'static [Param]) -> Member {
        Member {
            name: "m",
            kind: MemberKind::Method,
            params,
            returns: TypeDesc::Promise("undefined"),
            unforgeable: false,
            replaceable: false,
            lenient_setter: false,
            unscopable: false,
            indexed: false,
            named: None,
            observable: None,
            is_static: false,
            pairs: false,
            setlike: false,
            secure_context: false,
            exposed: Exposed {
                window: true,
                worker: false,
                dedicated_worker: false,
                shared_worker: false,
            },
        }
    }

    #[test]
    fn overload_length_picks_minimum_across_forms() {
        static THREE: [Param; 3] = [REQUIRED, REQUIRED, REQUIRED];
        static ONE: [Param; 2] = [REQUIRED, OPTIONAL];
        static TWO: [Param; 2] = [REQUIRED, REQUIRED];
        let members = [method_with(&THREE), method_with(&ONE), method_with(&TWO)];
        assert_eq!(overload_length(&members, &[0, 1, 2]), 1);
        assert_eq!(overload_length(&members, &[0, 2]), 2);
    }

    #[test]
    fn all_declared_promise_overloads_agree_and_rejection_event_is_promise() {
        for interface in INTERFACES {
            let mut groups: HashMap<(&str, bool), bool> = HashMap::new();
            for member in interface.members {
                if member.kind != MemberKind::Method {
                    continue;
                }
                let is_promise = matches!(member.returns, TypeDesc::Promise(_));
                if let Some(&first) = groups.get(&(member.name, member.is_static)) {
                    assert_eq!(
                        first, is_promise,
                        "{}.{} mixes promise and non-promise overloads",
                        interface.name, member.name
                    );
                } else {
                    groups.insert((member.name, member.is_static), is_promise);
                }
            }
        }
        let event = INTERFACES
            .iter()
            .find(|interface| interface.name == "PromiseRejectionEvent")
            .expect("PromiseRejectionEvent declared");
        let promise = event
            .members
            .iter()
            .find(|member| member.name == "promise" && member.kind == MemberKind::Getter)
            .expect("PromiseRejectionEvent.promise getter");
        assert!(matches!(promise.returns, TypeDesc::Promise("any")));
    }

    #[test]
    fn declared_secure_context_items_and_overload_agreement() {
        let mut secure_ifaces: Vec<&str> = Vec::new();
        let mut secure_members: Vec<String> = Vec::new();
        for interface in INTERFACES {
            if interface.secure_context {
                secure_ifaces.push(interface.name);
            }
            let mut groups: HashMap<(&str, bool), bool> = HashMap::new();
            for member in interface.members {
                if member.secure_context {
                    secure_members.push(format!("{}.{}", interface.name, member.name));
                }
                if member.kind != MemberKind::Method {
                    continue;
                }
                if let Some(&first) = groups.get(&(member.name, member.is_static)) {
                    assert_eq!(
                        first, member.secure_context,
                        "{}.{} mixes #[secure_context] overloads",
                        interface.name, member.name
                    );
                } else {
                    groups.insert((member.name, member.is_static), member.secure_context);
                }
            }
        }
        secure_ifaces.sort_unstable();
        secure_members.sort_unstable();
        assert_eq!(
            secure_ifaces,
            [
                "CryptoKey",
                "GeolocationCoordinates",
                "GeolocationPosition",
                "SubtleCrypto",
                "WakeLock",
                "WakeLockSentinel",
            ]
        );
        assert_eq!(
            secure_members,
            [
                "Crypto.randomUUID",
                "Crypto.subtle",
                "Navigator.userAgentData",
                "Navigator.wakeLock",
                "PointerEvent.getCoalescedEvents",
                "WorkerNavigator.userAgentData",
            ]
        );
    }

    fn eval<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        source: &str,
    ) -> Option<v8::Local<'s, v8::Value>> {
        let code = v8::String::new(scope, source)?;
        let script = v8::Script::compile(scope, code, None)?;
        script.run(scope)
    }

    fn throw_sentinel(
        scope: &mut v8::PinScope<'_, '_>,
        _: v8::FunctionCallbackArguments<'_>,
        _: v8::ReturnValue<'_>,
    ) {
        let global = scope.get_current_context().global(scope);
        let key = string(scope, "sentinel");
        let sentinel = global.get(scope, key.into()).expect("sentinel installed");
        scope.throw_exception(sentinel);
    }

    fn echo_args(
        scope: &mut v8::PinScope<'_, '_>,
        args: v8::FunctionCallbackArguments<'_>,
        mut rv: v8::ReturnValue<'_>,
    ) {
        let parts: Vec<String> = (0..args.length())
            .map(|at| args.get(at).to_rust_string_lossy(scope))
            .collect();
        let text = format!("{}:{}", args.length(), parts.join(","));
        rv.set(v8::String::new(scope, &text).expect("string").into());
    }

    fn terminate_now(
        scope: &mut v8::PinScope<'_, '_>,
        _: v8::FunctionCallbackArguments<'_>,
        _: v8::ReturnValue<'_>,
    ) {
        scope.terminate_execution();
        // Enter JS so V8's stack guard turns the pending request into a
        // termination exception before `function.call` returns to `call_rejecting`.
        let _ = eval(scope, "for (;;) {}");
    }

    #[test]
    fn maybe_rejecting_wraps_unsigned_promise_and_preserves_exact_exception() {
        bindings::initialize();
        let mut isolate = v8::Isolate::new(v8::CreateParams::default());
        v8::scope!(let scope, &mut isolate);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        state::install(scope, GlobalKind::Window);
        let global = context.global(scope);

        let inner_promise = v8::FunctionTemplate::new(scope, throw_sentinel);
        let wrapped = maybe_rejecting(scope, inner_promise, TypeDesc::Promise("any"), 2);
        let wrapped_fn = wrapped.get_function(scope).expect("wrapped function");
        let key = string(scope, "staticPromise");
        global.set(scope, key.into(), wrapped_fn.into());

        let inner_sync = v8::FunctionTemplate::new(scope, throw_sentinel);
        let plain = maybe_rejecting(scope, inner_sync, TypeDesc::Undefined, 1);
        let plain_fn = plain.get_function(scope).expect("plain function");
        let key = string(scope, "staticSync");
        global.set(scope, key.into(), plain_fn.into());

        let out = eval(
            scope,
            "var sentinel = { tag: 'exact' };
             var log = [];
             log.push(staticPromise.length);
             try { new staticPromise(); log.push('constructed'); } catch (e) { log.push(e.name); }
             try { staticSync(); log.push('no-throw'); } catch (e) { log.push(e === sentinel); }
             var p = staticPromise();
             log.push(p instanceof Promise);
             p.catch(e => log.push(e === sentinel));",
        );
        assert!(out.is_some());
        scope.perform_microtask_checkpoint();
        let result = eval(scope, "log.join('/')")
            .expect("log")
            .to_rust_string_lossy(scope);
        assert_eq!(result, "2/TypeError/true/true/true");
    }

    #[test]
    fn call_rejecting_forwards_zero_inline_and_spilled_arguments() {
        bindings::initialize();
        let mut isolate = v8::Isolate::new(v8::CreateParams::default());
        v8::scope!(let scope, &mut isolate);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        state::install(scope, GlobalKind::Window);
        let global = context.global(scope);

        let inner = v8::FunctionTemplate::new(scope, echo_args);
        let wrapped = rejecting(scope, inner, 0)
            .get_function(scope)
            .expect("wrapped");
        let key = string(scope, "echo");
        global.set(scope, key.into(), wrapped.into());

        let result = eval(
            scope,
            "[echo(), echo('a'), echo('a','b'), echo('a','b','c','d'),
              echo('a','b','c','d','e'), echo('a','b','c','d','e','f')].join(' | ')",
        )
        .expect("result")
        .to_rust_string_lossy(scope);
        assert_eq!(
            result,
            "0: | 1:a | 2:a,b | 4:a,b,c,d | 5:a,b,c,d,e | 6:a,b,c,d,e,f"
        );
    }

    #[test]
    fn call_rejecting_rearms_termination_without_rejecting() {
        bindings::initialize();
        let mut isolate = v8::Isolate::new(v8::CreateParams::default());
        v8::scope!(let scope, &mut isolate);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        state::install(scope, GlobalKind::Window);
        let global = context.global(scope);

        let inner = v8::FunctionTemplate::new(scope, terminate_now);
        let wrapped = rejecting(scope, inner, 0)
            .get_function(scope)
            .expect("wrapped");
        let key = string(scope, "stop");
        global.set(scope, key.into(), wrapped.into());

        {
            v8::tc_scope!(let first, scope);
            let res = wrapped.call(first, global.into(), &[]);
            assert!(res.is_none(), "terminated call must not return a promise");
            assert!(first.has_terminated(), "first TryCatch sees termination");
        }
        // Without `bindings::stop_again`, dropping `first` clears the caught
        // termination and a subsequent JS entry runs to completion.
        {
            v8::tc_scope!(let second, scope);
            let res = eval(second, "(() => 'ran')()");
            assert!(
                res.is_none(),
                "stop_again must keep termination armed across subsequent V8 calls"
            );
            assert!(second.has_terminated());
            second.cancel_terminate_execution();
        }
    }
}
