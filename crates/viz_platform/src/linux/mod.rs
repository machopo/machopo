//! Linux presentation on Wayland (the content on a `wl_subsurface` with a
//! `wp_viewport` of its own, over a one-pixel theme backdrop on the window's
//! surface) and display VSync (the compositor's `wl_surface.frame` callbacks,
//! read on a dedicated `VizVSyncWayland` thread).
//!
//! An X11 window, or a compositor without what this needs, gets neither,
//! and machopo opens no window there ([`wayland_window_supported`] says
//! what is missing before it does).
//!
//! With Viz in a GPU process the content subsurface and the VSync stay in
//! the browser: the GPU process draws into dmabufs it shares
//! ([`DmabufPresenter`]), which the browser shows ([`DmabufHost`]), and the
//! ticks are forwarded to it from `VizVSyncWayland`.

mod dmabuf;
mod dmabuf_host;
mod lent_texture;
mod nv12;
mod shared_texture;
pub mod test_decoder;
mod vsync;
mod vulkan;
mod wayland;

pub use dmabuf::{
    BufferEvent, BufferReleaser, BufferReleases, CompositorFormats, DmabufPresenter, MAX_BUFFERS,
    buffer_releases,
};
pub use dmabuf_host::{
    DmabufHost, WaylandDmabufWindow, WaylandLack, create_wayland_dmabuf_window,
    wayland_window_supported,
};
pub use lent_texture::LentTexture;
pub use nv12::{ImportedPlane, PlaneMemory, open_render_node};
pub use shared_texture::{
    AcquiredTexture, SharedMemory, SharedTexture, SharedTextures, wait_for_sync_file,
};
pub use vsync::WaylandVSyncSource;
pub use vulkan::{
    DmabufPlane, VulkanDriver, gpu_memory, gpu_memory_in_use, request_device_exporting_sync_files,
    vulkan_driver,
};
pub use wayland::{
    WaylandSubsurfacePresenter, WaylandWindow, WaylandWindowExtent, create_wayland_window,
};

#[cfg(test)]
mod tests;
