//! The bindings the release holds, made with its library from the same
//! headers.

#[allow(warnings, clippy::all, reason = "bindgen's")]
mod bindings {
    include!(env!("MANGLE_BINDINGS"));
}

pub use bindings::*;
