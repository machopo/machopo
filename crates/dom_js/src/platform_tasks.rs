//! The priority of V8's platform tasks, between the engine's host (which
//! knows no V8: `dom_api::PlatformTaskPriority`) and the bindings
//! (`bindings::PlatformTaskPriority`).

/// The host's priority as the bindings name it.
pub(crate) fn to_v8(priority: dom_api::PlatformTaskPriority) -> bindings::PlatformTaskPriority {
    match priority {
        dom_api::PlatformTaskPriority::Normal => bindings::PlatformTaskPriority::Normal,
        dom_api::PlatformTaskPriority::Low => bindings::PlatformTaskPriority::Low,
    }
}

/// The bindings' priority as the host names it.
fn from_v8(priority: bindings::PlatformTaskPriority) -> dom_api::PlatformTaskPriority {
    match priority {
        bindings::PlatformTaskPriority::Normal => dom_api::PlatformTaskPriority::Normal,
        bindings::PlatformTaskPriority::Low => dom_api::PlatformTaskPriority::Low,
    }
}

/// The host's waker as the bindings call it.
pub(crate) fn waker(waker: dom_api::PlatformTaskWaker) -> bindings::PlatformTaskWaker {
    std::sync::Arc::new(move |priority, at| waker(from_v8(priority), at))
}
