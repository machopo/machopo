//! The DOM (`dom`, `dom_api`) for wasm guests, on wasmtime:
//! the host functions of `machopo:dom` (`wit`), each member's typed
//! (`front`), and each store's handles to the DOM's nodes (`handles`)
//! (Blink's `bindings/core/v8` is the closest: the engine's side of the
//! DOM's interfaces). No renderer runs it yet: machopo has no wasm documents.
//!
//! A thread's wasm engine has one DOM (`WasmDom`), whose heap no JS engine
//! drives: its own GC, on elise's pool of workers. The guests' wasm GC
//! objects live in it too: the engine (`configure`) has its stores borrow
//! the DOM's heap (wasmtime's `EliseHeapProvider`, from the thread-local
//! below), and they are a `StoreSet`'s (`WasmDom::store_set`), which gives
//! the heap their roots. Each guest's store has a `WasmStore` in its data,
//! its handles' table in the DOM's state. The state is the thread's (a
//! thread-local the `WasmDom` installs), not a store's: a store's data must
//! be `Send` (an async store's is), the DOM's heap is the thread's, and the
//! host functions are the linker's.
//!
//! No `unsafe` (`#![forbid(unsafe_code)]`).

#![forbid(unsafe_code)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

use std::cell::RefCell;
use std::sync::Arc;

use dom::Dom;
use dom_api::MemberKind;
use wasmtime::component::Linker;
use wasmtime::{Config, EliseHeapProvider, Engine, StoreContextMut, StoreSet};

mod engine;
mod front;
mod handles;
mod turn;
mod wasi;
pub mod wit;

pub use engine::WasmEngine;
pub use front::{TYPE_ERROR, exception_code};
pub use turn::poll_until_idle;
pub use wasi::{
    CLOCK_RESOLUTION, GuestClock, GuestClockView, Output, OutputSink, WasmWasi, add_wasi_to_linker,
};

use handles::Tables;

/// The wasm engine's own in the frames' records: nothing (a guest's store
/// is its script's, not its frame's).
pub struct WasmFrames;

impl dom_api::FrameEngine for WasmFrames {
    type Frame = ();
    type Root = ();
    /// A guest's document is given by its host: none is made for a
    /// window a link would open.
    const OPENS_WINDOWS: bool = false;
}

/// The wasm engine's records of its frames.
pub type Frames = dom_api::Frames<WasmFrames>;

/// A window of a new, empty HTML document at `about:blank`, with the
/// cross-origin isolated capability or not: all a wasm frame is made of
/// (`ScriptHost::create_window_realm`; no realm, no global proxy).
fn blank_window(
    dom: &mut dom::Dom,
    cross_origin_isolated: bool,
    is_secure_context: bool,
) -> dom::NodeRoot {
    dom.mutate(|cx| {
        let document = cx.create_document(true);
        cx.set_document_url(document, "about:blank");
        let window = cx.create_window(document);
        let context = cx.window_context(window);
        cx.set_context_cross_origin_isolated(context, cross_origin_isolated);
        cx.set_context_is_secure_context(context, is_secure_context);
        cx.root(document)
    })
}

struct State {
    /// Which of the thread's `WasmDom`s it is: a store outliving its DOM
    /// leaves the next one alone.
    serial: u64,
    // Before the DOM: its holders are roots of the DOM's heap.
    tables: RefCell<Tables>,
    /// The engine's layouts, while its DOM is lent with them (`lend_page`):
    /// what a guest's calls read boxes from, and bring up to date. Empty else.
    layouts: dom_api::Layouts,
    /// The engine's records of its frames, while its DOM is lent with them
    /// (`lend_page`): what a guest's calls tell the frames' host through.
    /// Empty else.
    frames: RefCell<Frames>,
    /// The DOM, while it is here: an engine that owns it takes it
    /// (`WasmDom::take`) and lends it for each turn of its guests
    /// (`WasmDom::lend`), as the engine's own work needs the `Dom` itself.
    dom: Option<RefCell<Dom>>,
}

impl State {
    /// The DOM, which is here (`Slot::of` gave the state).
    fn dom(&self) -> &RefCell<Dom> {
        self.dom.as_ref().expect("the DOM, lent")
    }
}

/// The thread's DOM, if it has one, and how many it made (each one's
/// serial).
struct Slot {
    made: u64,
    state: Option<State>,
}

impl Slot {
    /// The state of the store `key`, if the thread's DOM is still its,
    /// and here (not with its engine, between its guests' turns).
    fn of(&self, key: Key) -> Option<&State> {
        self.state
            .as_ref()
            .filter(|state| state.serial == key.dom && state.dom.is_some())
    }
}

thread_local! {
    static STATE: RefCell<Slot> = const { RefCell::new(Slot { made: 0, state: None }) };
}

/// A listener's callback as its edge's word (`JsEdge::embedder_word`): the
/// store that gave it, by its number and one (0: no guest's, a handler
/// attribute's), in the high half, and the guest's own number for the
/// callback in the low.
pub(crate) fn listener_word(store: u32, callback: u32) -> u64 {
    (u64::from(store).saturating_add(1) << 32) | u64::from(callback)
}

/// The store and the guest's number a listener's word names, if it is a
/// guest's.
pub(crate) fn listener_of(word: u64) -> Option<(u32, u32)> {
    let store = u32::try_from(word >> 32).ok()?.checked_sub(1)?;
    Some((store, u32::try_from(word & 0xffff_ffff).ok()?))
}

fn no_store() -> wasmtime::Error {
    wasmtime::format_err!("the store's DOM is gone")
}

/// Sets `config` up for the thread's DOM's guests: wasm's GC, its objects
/// in the DOM's heap (elise, the stores borrowing the heap the thread's
/// `WasmDom` lends).
pub fn configure(config: &mut Config) {
    config.wasm_function_references(true);
    config.wasm_gc(true);
    config.collector(wasmtime::Collector::Elise);
    config.elise_heap_provider(Arc::new(DomHeap));
}

/// Lends the thread's DOM's heap to its stores, the DOM's serial its key:
/// as Blink finds cppgc's heap through the thread's `ThreadState`. A
/// store whose DOM is gone, or on another thread, finds none.
struct DomHeap;

impl EliseHeapProvider for DomHeap {
    fn key(&self) -> wasmtime::Result<u64> {
        STATE
            .with_borrow(|slot| slot.state.as_ref().map(|state| state.serial))
            .ok_or_else(no_store)
    }

    fn with_heap(&self, key: u64, f: &mut dyn FnMut(&mut elise::Heap)) -> wasmtime::Result<()> {
        STATE.with(|slot| {
            let busy = || wasmtime::format_err!("the DOM is in use");
            let slot = slot.try_borrow().map_err(|_| busy())?;
            let state = slot
                .state
                .as_ref()
                .filter(|state| state.serial == key)
                .ok_or_else(no_store)?;
            let dom = state.dom.as_ref().ok_or_else(no_store)?;
            let mut dom = dom.try_borrow_mut().map_err(|_| busy())?;
            f(dom.heap_mut());
            Ok(())
        })
    }
}

/// After a host function's DOM operation: the GC the heap is due to run,
/// through the store, whose wasm frames' roots wasmtime gives (the heap's
/// own safepoints don't run it while a store is lent: it can't see them).
fn collect_if_due<T>(cx: &mut StoreContextMut<'_, T>) -> wasmtime::Result<()> {
    let due = STATE.with_borrow(|slot| {
        slot.state
            .as_ref()
            .and_then(|state| state.dom.as_ref())
            .is_some_and(|dom| dom.try_borrow().is_ok_and(|dom| dom.should_collect()))
    });
    if due {
        cx.gc(None)?;
    }
    Ok(())
}

/// The thread's DOM for wasm guests (Blink's `V8PerIsolateData`'s DOM, a
/// thread's): made with the engine, gone with it.
pub struct WasmDom(());

impl WasmDom {
    /// # Panics
    ///
    /// If the thread has one already.
    pub fn new() -> Self {
        STATE.with_borrow_mut(|slot| {
            assert!(slot.state.is_none(), "a thread's one new DOM");
            slot.made = slot.made.checked_add(1).expect("2^64 DOMs");
            slot.state = Some(State {
                serial: slot.made,
                tables: RefCell::default(),
                layouts: dom_api::Layouts::new(),
                frames: RefCell::new(Frames::new()),
                dom: Some(RefCell::new(Dom::new())),
            });
        });
        Self(())
    }

    /// Takes the DOM out, for the engine that owns it: the page's work
    /// (style, layout, the parser) uses the `Dom` itself, and the guests
    /// reach it only in `lend`. Without it here a guest's call fails, a
    /// store can't be made, and one dropped leaves its table behind (and,
    /// with a GC heap, a root of the DOM's heap): the stores and their set
    /// are made and dropped in `lend`.
    ///
    /// # Panics
    ///
    /// If it is out already, or in use.
    pub fn take(&self) -> Dom {
        STATE.with_borrow_mut(|slot| {
            let state = slot.state.as_mut().expect("the thread's DOM");
            state.dom.take().expect("the DOM, here").into_inner()
        })
    }

    /// Puts the DOM its engine holds (`dom`, taken with `take`) back for
    /// `f`, a turn of its guests or the making and dropping of their
    /// stores, and hands it back after (if `f` unwinds too).
    ///
    /// # Panics
    ///
    /// If `dom` holds none, or the DOM is here already.
    pub fn lend<R>(&self, dom: &mut Option<Dom>, f: impl FnOnce() -> R) -> R {
        let mut empty = dom_api::Layouts::new();
        let mut none = Frames::new();
        self.lend_page(dom, &mut empty, &mut none, f)
    }

    /// `lend`, with the engine's layouts and its frames' records (swapped
    /// here and back with the DOM): what a guest's member tells the frames'
    /// host goes through the records; a guest's members that ask for boxes (`focus()` of what is
    /// rendered, an element's geometry) find the right document's layout, as
    /// a JS document's do.
    ///
    /// # Panics
    ///
    /// As `lend`.
    pub fn lend_page<R>(
        &self,
        dom: &mut Option<Dom>,
        layouts: &mut dom_api::Layouts,
        frames: &mut Frames,
        f: impl FnOnce() -> R,
    ) -> R {
        /// Hands the DOM, the layouts and the frames back as it goes.
        struct Lent<'a>(
            &'a mut Option<Dom>,
            &'a mut dom_api::Layouts,
            &'a mut Frames,
        );
        impl Drop for Lent<'_> {
            fn drop(&mut self) {
                let back = STATE.with_borrow_mut(|slot| {
                    let state = slot.state.as_mut()?;
                    std::mem::swap(&mut state.layouts, self.1);
                    std::mem::swap(state.frames.get_mut(), self.2);
                    Some(state.dom.take()?.into_inner())
                });
                *self.0 = back;
            }
        }
        let lent = dom.take().expect("the engine's DOM, not lent");
        STATE.with_borrow_mut(|slot| {
            let state = slot.state.as_mut().expect("the thread's DOM");
            assert!(state.dom.is_none(), "the DOM is here already");
            state.dom = Some(RefCell::new(lent));
            std::mem::swap(&mut state.layouts, layouts);
            std::mem::swap(state.frames.get_mut(), frames);
        });
        let _lent = Lent(dom, layouts, frames);
        f()
    }

    /// The DOM's heap's counts.
    pub fn heap_stats(&self) -> elise::HeapStats {
        with_state(|state| state.dom().borrow().stats())
    }

    /// Whether the DOM's heap is due to run a GC, for the tests.
    pub fn gc_due(&self) -> bool {
        with_state(|state| state.dom().borrow().should_collect())
    }

    /// A full GC of the DOM's heap, between calls.
    pub fn collect(&self) {
        with_state(|state| state.dom().borrow_mut().collect());
    }

    /// A set for the DOM's guests' stores (of an engine `configure` set
    /// up): the stores borrow its heap through it.
    ///
    /// # Errors
    ///
    /// If `engine` isn't `configure`d, or the DOM has a set already.
    pub fn store_set<T: 'static>(&self, engine: &Engine) -> wasmtime::Result<StoreSet<T>> {
        StoreSet::new(engine)
    }

    /// The entries of the stores' handles shared in the DOM (each of a node
    /// a store but the main one holds), for the tests.
    pub fn shared_entries(&self) -> usize {
        with_state(|state| state.tables.borrow().shared_entries())
    }
}

impl Default for WasmDom {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for WasmDom {
    fn drop(&mut self) {
        // The stores' tables first: their holders are the heap's roots.
        if let Some(state) = STATE.with_borrow_mut(|slot| slot.state.take()) {
            drop(state.tables);
        }
    }
}

fn with_state<R>(f: impl FnOnce(&State) -> R) -> R {
    STATE.with_borrow(|slot| f(slot.state.as_ref().expect("the thread's DOM")))
}

/// A store's number in its DOM, and the DOM's serial.
#[derive(Clone, Copy)]
struct Key {
    number: u32,
    dom: u64,
}

/// A store's place in the thread's DOM: its data holds it, and its table
/// goes with it. Its number isn't used again.
pub struct WasmStore {
    key: Key,
    /// The guest's `handle-event`, once it is instantiated (and if it
    /// exports one): what its listeners are called through.
    handler: Option<wasmtime::component::TypedFunc<(u32, u32), ()>>,
}

impl WasmStore {
    /// # Panics
    ///
    /// With no `WasmDom` on the thread, or its DOM not here (an engine's,
    /// outside `WasmDom::lend`).
    pub fn new() -> Self {
        let key = with_state(|state| {
            let mut tables = state.tables.borrow_mut();
            let number = state.dom().borrow_mut().mutate(|cx| tables.add_store(cx));
            Key {
                number,
                dom: state.serial,
            }
        });
        Self { key, handler: None }
    }

    /// The guest's listener export (`handle-event`), which its listeners
    /// are called through, the guest's own number for the callback and a
    /// handle to the event; none for a guest that exports none.
    pub fn set_handler(&mut self, handler: wasmtime::component::TypedFunc<(u32, u32), ()>) {
        self.handler = Some(handler);
    }

    pub(crate) fn handler(&self) -> Option<wasmtime::component::TypedFunc<(u32, u32), ()>> {
        self.handler
    }

    /// The store's number in its DOM, which its listeners' callbacks
    /// carry.
    pub fn number(&self) -> u32 {
        self.key.number
    }

    /// This store's handle to `node`, for its guest (the page's document,
    /// which its `start` takes): the same each time, as a member's result.
    ///
    /// # Errors
    ///
    /// If the store's DOM is gone, or away.
    pub fn give(&self, node: &dom::NodeRoot) -> wasmtime::Result<u32> {
        let number = self.key.number;
        STATE.with_borrow(|slot| {
            let state = slot.of(self.key).ok_or_else(no_store)?;
            let mut tables = state.tables.borrow_mut();
            tables.store(number).ok_or_else(no_store)?;
            Ok(state
                .dom()
                .borrow_mut()
                .mutate(|cx| tables.give(cx, number, node.get(cx.gc).into())))
        })
    }

    /// This store's handle to `event`, for its guest's listener: the host
    /// takes it back after the call (`release_if_held`).
    ///
    /// # Errors
    ///
    /// If the store's DOM is gone, or away.
    pub fn give_event(&self, event: &elise::Persistent<dom::Event>) -> wasmtime::Result<u32> {
        let number = self.key.number;
        STATE.with_borrow(|slot| {
            let state = slot.of(self.key).ok_or_else(no_store)?;
            let mut tables = state.tables.borrow_mut();
            tables.store(number).ok_or_else(no_store)?;
            Ok(state
                .dom()
                .borrow_mut()
                .mutate(|cx| tables.give(cx, number, event.get(cx.gc).into())))
        })
    }

    /// Lets `handle` go, if the store still holds it (its guest may have
    /// released it itself).
    pub fn release_if_held(&self, handle: u32) {
        let number = self.key.number;
        STATE.with_borrow(|slot| {
            let Some(state) = slot.of(self.key) else {
                return;
            };
            let mut tables = state.tables.borrow_mut();
            if tables
                .store(number)
                .is_some_and(|handles| handles.interface(handle).is_some())
            {
                state
                    .dom()
                    .borrow_mut()
                    .read(|cx| tables.release(cx, number, handle));
            }
        });
    }

    /// How many nodes the store holds, for the tests: 0 once its DOM is
    /// gone.
    pub fn held(&self) -> usize {
        STATE.with_borrow(|slot| {
            slot.of(self.key).map_or(0, |state| {
                state
                    .tables
                    .borrow()
                    .store(self.key.number)
                    .map_or(0, handles::Handles::held)
            })
        })
    }
}

impl Default for WasmStore {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for WasmStore {
    fn drop(&mut self) {
        STATE.with_borrow(|slot| {
            if let Some(state) = slot.of(self.key) {
                state.tables.borrow_mut().remove_store(self.key.number);
            }
        });
    }
}

/// Adds `machopo:dom`'s functions to `linker`, for stores whose
/// `WasmStore` `store` finds in their data.
///
/// # Errors
///
/// If one is in the linker already.
pub fn add_to_linker<T: 'static>(
    linker: &mut Linker<T>,
    store: fn(&T) -> &WasmStore,
) -> wasmtime::Result<()> {
    let mut instance = linker.instance(wit::INTERFACE)?;
    instance.func_wrap(
        "create-document",
        move |mut cx: StoreContextMut<'_, T>, (): ()| {
            let key = store(cx.data()).key;
            let number = key.number;
            let handle = STATE.with_borrow(|slot| -> wasmtime::Result<u32> {
                let state = slot.of(key).ok_or_else(no_store)?;
                let mut tables = state.tables.borrow_mut();
                tables.store(number).ok_or_else(no_store)?;
                Ok(state.dom().borrow_mut().mutate(|cx| {
                    let document = cx.create_document(true);
                    tables.give(cx, number, document.into())
                }))
            })?;
            collect_if_due(&mut cx)?;
            Ok((handle,))
        },
    )?;
    instance.func_wrap(
        "release",
        move |cx: StoreContextMut<'_, T>, (handle,): (u32,)| {
            let key = store(cx.data()).key;
            let number = key.number;
            STATE.with_borrow(|slot| {
                let state = slot.of(key).ok_or_else(no_store)?;
                let mut tables = state.tables.borrow_mut();
                let handles = tables.store(number).ok_or_else(no_store)?;
                if handles.interface(handle).is_none() {
                    return Err(wasmtime::format_err!(
                        "{handle:#x} is no handle of this store"
                    ));
                }
                // No allocation: no safepoint.
                state
                    .dom()
                    .borrow_mut()
                    .read(|cx| tables.release(cx, number, handle));
                Ok(())
            })
        },
    )?;
    // The plain members only (`wit::is_plain`): the others take or give
    // what a guest can't hold yet (an object besides a node, a
    // dictionary); and of them the frozen ones (`wit::FROZEN`).
    // The WIT's members (`wit::in_wit`): the frozen ones, plain, and the
    // added ones, each named here: only a member with an arm of its own,
    // or a plain one, is a host function (each is compiled for its types,
    // so the others' types need no wasm side).
    macro_rules! listed {
        ($interface:ident, $member:ident, $kind:ident, $path:ty) => {
            let name = wit::function_name(
                stringify!($interface),
                stringify!($member).trim_start_matches("r#"),
                MemberKind::$kind,
            );
            if wit::is_frozen(&name) || wit::is_added(&name) {
                front::add::<T, $path>(&mut instance, &name, store)?;
            }
        };
    }
    // One that calls script (it dispatches events as it runs): the
    // guest's listeners are called within it.
    macro_rules! scripted {
        ($interface:ident, $member:ident, $kind:ident, $path:ty) => {
            let name = wit::function_name(
                stringify!($interface),
                stringify!($member),
                MemberKind::$kind,
            );
            if wit::is_added(&name) {
                front::add_scripted::<T, $path>(&mut instance, &name, store)?;
            }
        };
    }
    macro_rules! member {
        (Document, body, $kind:ident, $path:ty, $class:ident) => {
            listed!(Document, body, $kind, $path);
        };
        (Document, defaultView, $kind:ident, $path:ty, $class:ident) => {
            listed!(Document, defaultView, $kind, $path);
        };
        (Document, querySelectorAll, $kind:ident, $path:ty, $class:ident) => {
            scripted!(Document, querySelectorAll, $kind, $path);
        };
        (Element, remove, $kind:ident, $path:ty, $class:ident) => {
            listed!(Element, remove, $kind, $path);
        };
        (Element, nextElementSibling, $kind:ident, $path:ty, $class:ident) => {
            listed!(Element, nextElementSibling, $kind, $path);
        };
        (Element, previousElementSibling, $kind:ident, $path:ty, $class:ident) => {
            listed!(Element, previousElementSibling, $kind, $path);
        };
        (Element, classList, $kind:ident, $path:ty, $class:ident) => {
            listed!(Element, classList, $kind, $path);
        };
        (Element, children, $kind:ident, $path:ty, $class:ident) => {
            listed!(Element, children, $kind, $path);
        };
        (Element, querySelectorAll, $kind:ident, $path:ty, $class:ident) => {
            scripted!(Element, querySelectorAll, $kind, $path);
        };
        (HTMLElement, focus, $kind:ident, $path:ty, $class:ident) => {
            scripted!(HTMLElement, focus, $kind, $path);
        };
        (HTMLElement, blur, $kind:ident, $path:ty, $class:ident) => {
            scripted!(HTMLElement, blur, $kind, $path);
        };
        (HTMLElement, click, $kind:ident, $path:ty, $class:ident) => {
            scripted!(HTMLElement, click, $kind, $path);
        };
        (HTMLElement, style, $kind:ident, $path:ty, $class:ident) => {
            listed!(HTMLElement, style, $kind, $path);
        };
        (HTMLInputElement, value, $kind:ident, $path:ty, $class:ident) => {
            listed!(HTMLInputElement, value, $kind, $path);
        };
        (HTMLInputElement, checked, $kind:ident, $path:ty, $class:ident) => {
            listed!(HTMLInputElement, checked, $kind, $path);
        };
        (DOMTokenList, length, $kind:ident, $path:ty, $class:ident) => {
            listed!(DOMTokenList, length, $kind, $path);
        };
        (DOMTokenList, item, $kind:ident, $path:ty, $class:ident) => {
            listed!(DOMTokenList, item, $kind, $path);
        };
        (DOMTokenList, contains, $kind:ident, $path:ty, $class:ident) => {
            listed!(DOMTokenList, contains, $kind, $path);
        };
        (DOMTokenList, add, $kind:ident, $path:ty, $class:ident) => {
            listed!(DOMTokenList, add, $kind, $path);
        };
        (DOMTokenList, remove, $kind:ident, $path:ty, $class:ident) => {
            listed!(DOMTokenList, remove, $kind, $path);
        };
        (DOMTokenList, toggle, $kind:ident, $path:ty, $class:ident) => {
            listed!(DOMTokenList, toggle, $kind, $path);
        };
        (CSSStyleDeclaration, cssText, $kind:ident, $path:ty, $class:ident) => {
            listed!(CSSStyleDeclaration, cssText, $kind, $path);
        };
        (CSSStyleDeclaration, getPropertyValue, $kind:ident, $path:ty, $class:ident) => {
            listed!(CSSStyleDeclaration, getPropertyValue, $kind, $path);
        };
        (CSSStyleDeclaration, setProperty, $kind:ident, $path:ty, $class:ident) => {
            listed!(CSSStyleDeclaration, setProperty, $kind, $path);
        };
        (CSSStyleDeclaration, removeProperty, $kind:ident, $path:ty, $class:ident) => {
            listed!(CSSStyleDeclaration, removeProperty, $kind, $path);
        };
        (HTMLCollection, length, $kind:ident, $path:ty, $class:ident) => {
            listed!(HTMLCollection, length, $kind, $path);
        };
        (HTMLCollection, item, $kind:ident, $path:ty, $class:ident) => {
            listed!(HTMLCollection, item, $kind, $path);
        };
        (NodeList, length, $kind:ident, $path:ty, $class:ident) => {
            listed!(NodeList, length, $kind, $path);
        };
        (NodeList, item, $kind:ident, $path:ty, $class:ident) => {
            listed!(NodeList, item, $kind, $path);
        };
        (EventTarget, addEventListener, $kind:ident, $path:ty, $class:ident) => {
            listed!(EventTarget, addEventListener, $kind, $path);
        };
        (EventTarget, removeEventListener, $kind:ident, $path:ty, $class:ident) => {
            listed!(EventTarget, removeEventListener, $kind, $path);
        };
        (Event, r#type, $kind:ident, $path:ty, $class:ident) => {
            listed!(Event, r#type, $kind, $path);
        };
        (Event, target, $kind:ident, $path:ty, $class:ident) => {
            listed!(Event, target, $kind, $path);
        };
        (Event, currentTarget, $kind:ident, $path:ty, $class:ident) => {
            listed!(Event, currentTarget, $kind, $path);
        };
        (Event, defaultPrevented, $kind:ident, $path:ty, $class:ident) => {
            listed!(Event, defaultPrevented, $kind, $path);
        };
        (Event, preventDefault, $kind:ident, $path:ty, $class:ident) => {
            listed!(Event, preventDefault, $kind, $path);
        };
        (Event, stopPropagation, $kind:ident, $path:ty, $class:ident) => {
            listed!(Event, stopPropagation, $kind, $path);
        };
        (UIEvent, detail, $kind:ident, $path:ty, $class:ident) => {
            listed!(UIEvent, detail, $kind, $path);
        };
        (MouseEvent, button, $kind:ident, $path:ty, $class:ident) => {
            listed!(MouseEvent, button, $kind, $path);
        };
        (KeyboardEvent, key, $kind:ident, $path:ty, $class:ident) => {
            listed!(KeyboardEvent, key, $kind, $path);
        };
        (Window, document, Getter, $path:ty, $class:ident) => {
            listed!(Window, document, Getter, $path);
        };
        (Window, location, Getter, $path:ty, $class:ident) => {
            listed!(Window, location, Getter, $path);
        };
        (Location, href, Getter, $path:ty, $class:ident) => {
            listed!(Location, href, Getter, $path);
        };
        (Location, hash, $kind:ident, $path:ty, $class:ident) => {
            listed!(Location, hash, $kind, $path);
        };
        // Pointer capture and SVG 2 `Document.rootElement` stay JS-only (not exposed in the WIT).
        (Element, setPointerCapture, $kind:ident, $path:ty, $class:ident) => {};
        (Element, releasePointerCapture, $kind:ident, $path:ty, $class:ident) => {};
        (Element, hasPointerCapture, $kind:ident, $path:ty, $class:ident) => {};
        (Document, rootElement, $kind:ident, $path:ty, $class:ident) => {};
        ($interface:ident, $member:ident, $kind:ident, $path:ty, object) => {};
        ($interface:ident, $member:ident, $kind:ident, $path:ty, plain) => {
            listed!($interface, $member, $kind, $path);
        };
    }
    dom_api::for_each_member!(member);
    Ok(())
}
