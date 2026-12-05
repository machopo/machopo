//! Linux presentation on Wayland (the content on a `wl_subsurface` with a
//! `wp_viewport` of its own, over a one-pixel theme backdrop on the window's
//! surface) and display VSync (the compositor's `wl_surface.frame` callbacks,
//! read on a dedicated `VizVSyncWayland` thread).
//!
//! An X11 window, or a compositor without what this needs, gets neither: its
//! host presents on the window's own surface, ticked by a software timer.

mod vsync;
mod wayland;

pub use vsync::WaylandVSyncSource;
pub use wayland::{
    WaylandSubsurfacePresenter, WaylandWindow, WaylandWindowExtent, create_wayland_window,
};

#[cfg(test)]
mod tests;
