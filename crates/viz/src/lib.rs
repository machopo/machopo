//! Viz service (`//components/viz/service`).
//!
//! Receives [`CompositorFrame`](protocol::viz::CompositorFrame)s from frame
//! sinks, aggregates the surfaces into one frame
//! ([`surface_aggregator`]) and hands it to a [`DirectRenderer`], which
//! draws it to the output: with wgpu ([`WgpuRenderer`], our `SkiaRenderer`
//! and `SkiaOutputSurface`), into a window's surface or, with no window
//! (`--headless`, tests), a texture of its own, on the
//! process's one device ([`gpu_context`]). There is no software
//! compositing: without a GPU, wgpu's CPU adapter draws.
//!
//! As in Chromium, it runs in a GPU process of its own
//! ([`run_gpu_process`], Chromium's `VizMainImpl`), or on threads of the
//! browser's ("VizCompositorThread" and "CrGpuMain", Chromium's
//! `--in-process-gpu`): the same threads either way, which know nothing of
//! which process they are in.

// What a renderer sends Viz reaches this crate's code in the browser's process, where a
// panic ends every tab: each place that can panic says why it doesn't
// (`#[expect(..., reason)]`, as integer overflow does; `crates/base/README.md`).
#![warn(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unreachable,
    clippy::let_underscore_must_use
)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unreachable,
        clippy::let_underscore_must_use,
        reason = "tests"
    )
)]

mod begin_frame_source;
mod bsp_tree;
mod canvases_for_webgl;
#[cfg(windows)]
mod d3d12_video_decoder;
#[cfg(windows)]
mod d3d_video_decoders;
mod decoded_pictures;
mod display;
mod display_scheduler;
mod draw_polygon;
mod filters;
pub mod gpu_context;
pub mod gpu_driver_bug_list;
mod gpu_raster;
mod gpu_texture;
mod gpu_watchdog;
#[cfg(any(windows, target_os = "linux"))]
mod h264_pictures;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod h264_stream;
pub mod hit_test;
#[cfg(windows)]
mod media_foundation_video_decoder;
mod picture_reader;
mod presented;
mod raster_images;
mod rounded_corner;
mod sink_auth;
pub mod surface_aggregator;
pub mod test_decoder;
mod thread;
#[cfg(target_os = "linux")]
mod vaapi_video_decoder;
mod video;
mod video_converter;
mod video_decoders;
mod video_streams;
#[cfg(any(target_os = "macos", test))]
mod video_toolbox_output_queue;
#[cfg(target_os = "macos")]
mod video_toolbox_video_decoder;
mod viz_main;
#[cfg(any(target_os = "macos", test))]
mod vp9_stream;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod webgl;
mod webgl_converter;
mod webgl_images;
mod wgpu_renderer;

pub use begin_frame_source::{BeginFrameClient, BeginFrameSource};
#[cfg(windows)]
pub use d3d_video_decoders::D3dVideoDecoders;
pub use decoded_pictures::{DecodedPicture, DecodedPlanes, DecodingDevice};
pub use display::{
    BeforeTiles, CopyFailure, DirectRenderer, Display, HitTestObserver, NoMoreTiles, Pixels,
    RecorderId, SharedImageFailure, TellClient, TileToDraw, Tiles, TilesNotDrawn,
};
pub use display_scheduler::{DEFAULT_MAX_PENDING_SWAPS, DisplayScheduler};
pub use gpu_watchdog::{
    DEFAULT_TIMEOUT as DEFAULT_GPU_WATCHDOG_TIMEOUT, GpuWatchdog, HUNG_EXIT as GPU_HUNG_EXIT, Task,
    Watchdog, WatchedThread,
};
pub use hit_test::{HitTestAggregator, HitTestQuery, HitTestTarget};
pub use picture_reader::CanvasReading;
pub use sink_auth::{Checked, SinkGrants};
pub use surface_aggregator::{
    ActivatedSurface, AggregatedFrame, MAX_ACTIVE_SURFACES_PER_SINK, OwnedAggregatedFrame, Surface,
};
pub use thread::{
    FrameSinkManagerClient, VizThreadsWatched, spawn_viz_compositor_thread,
    spawn_viz_compositor_thread_watched, spawn_viz_compositor_thread_with_vsync,
};
#[cfg(target_os = "linux")]
pub use vaapi_video_decoder::VaapiVideoDecoders;
pub use video_decoders::{
    AllVideoDecoders, CantDecode, ClientVideoDecoders, Decoded, PastRoom, PictureDecoder,
    PictureDecoderFactories, PictureDecoderFactory, SizeChanged, UnfinishedPicture, VideoDecoders,
};
#[cfg(target_os = "macos")]
pub use video_toolbox_video_decoder::VideoToolboxDecoders;
pub use viz_main::{
    BeforeDevice, BesideViz, EnterSandbox, GpuExit, GpuSandbox, MadeDevice, RendererChannels,
    run_gpu_process, serve_gpu_channel,
};
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use webgl::{ClientWebGl, Picture as WebGlPicture, Pictures as WebGlPictures, WebGl};
pub use webgl_images::WebGlImages;
pub use wgpu_renderer::{GpuSharedImages, MakeSurface, WgpuRenderer};
// What drives `VizCompositorThread`'s `BeginFrame`s, for whoever starts it.
pub use viz_platform::{ForwardTicks, SoftwareVSyncSource, VSyncSource, VSyncTick};
