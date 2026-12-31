//! The DOM's JS front end (V8) (Blink's `bindings/core/v8`): the declaration table's interfaces as V8
//! templates (`templates`), each member's call through V8's front end
//! (`front`), `DOMException` (`exception`), the DOM's strings to and from
//! V8 (`strings`), and the isolate's DOM, whose heap V8's major GCs mark
//! (`state`); and `machopoDom` (`next`), a document of it in a realm of
//! the tests'. No `unsafe`: that is `bindings`' (`set_isolate_state_with_embedder_heap`,
//! `wrap`).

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

mod conditional_features;
mod cross_origin;
mod crypto;
mod custom_elements;
mod devtools;
mod devtools_page;
mod engine;
mod exception;
mod frames;
mod front;
mod handlers;
mod indexed_db;
mod info_front;
mod keyframes;
mod listeners;
mod machopo_dom;
mod modules;
mod named;
mod observable_array;
mod pairs;
mod platform_tasks;
mod serialize;
mod state;
mod streams;
pub mod strings;
mod templates;
mod wasm_response;
mod webdriver;
mod window;
mod window_properties;
mod worker;

pub use engine::{ScriptTerminator, V8Engine};
pub use front::names_by_identity_for_testing;
pub use info_front::size_report_scopes_for_testing;
pub use worker::V8WorkerEngine;

/// What the engines format for where script names no language: whoever starts
/// them says so before any is made (`Intl` keeps what there was then).
pub use bindings::set_default_locale;

/// The engine's cross-process message codec (`dom_api::MessageCodec`): needs
/// no V8 isolate, so a renderer's port bridge can install it before any
/// page engine exists (for example, in a worker-only process).
pub fn message_codec() -> std::sync::Arc<dyn dom_api::MessageCodec> {
    std::sync::Arc::new(serialize::Codec)
}

/// A Perfetto trace of the process: V8's events (GC, compiling, parsing)
/// and the embedder's spans together, as Chrome's trace has them. Started
/// before V8 is.
pub use bindings::trace;

/// The exit code of a renderer whose V8 ran out of memory.
pub use bindings::OUT_OF_MEMORY_EXIT;

pub use machopo_dom::{
    cached_strings, dom_mut, fresh_strings, heap_stats, install_machopo_dom, names_made,
    string_conversions, uncaught_exceptions, wrappers_ahead, wrappers_made, wrappers_wasted,
};
pub use strings::{ArgString, StringCache, arg_string, new_string, string_arg, throw_type_error};
pub use templates::{GlobalKind, install};
pub use window::{create_window_realm, instant_in, next_timer, run_dom_task};
