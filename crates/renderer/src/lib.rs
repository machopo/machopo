//! Renderer (`//content/renderer`): the renderer main thread.
//!
//! Owns the event loop, the script engine and the main-thread half of the
//! compositor, and drives the rendering pipeline once per frame
//! (`BeginMainFrame`). The engine is whichever `ScriptEngineFactory` its
//! starter gives makes: the renderer only sees `dom_api::ScriptEngine`.
//!
//! A navigation's body is parsed by `html` into a document of the DOM,
//! stopping for its scripts (`render_thread::next`); each frame then runs
//! the document lifecycle (`style` -> `layout` -> `paint`, driven by
//! `FrameView`) and hands the display list to the compositor (tile,
//! raster, draw) -> `CompositorFrame` -> Viz.
//!
//! The renderer runs as a thread named `CrRendererMain`; moving it into its own
//! process should not change the message types. The thread waits on one
//! task queue (`task_queue`): the browser's messages arrive there as tasks,
//! sent through a [`RendererSender`]. The compositor's impl side runs on a
//! thread of its own (`Compositor`), which takes Viz's `BeginFrame`s and
//! the browser's input ([`CompositorSender`]), asks the main thread for
//! main frames, and passes the input on.

#![warn(clippy::let_underscore_must_use)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::let_underscore_must_use,
        reason = "tests"
    )
)]

mod animated_images;
mod audio_output;
mod blob;
mod body_collector;
mod broadcast_channel;
mod canvas;
mod canvas_encoder;
mod canvas_raster;
pub mod canvas_readback;
mod child_process;
mod clock;
mod compositing;
mod crypto_worker;
mod document;
mod eventsource;
mod fetch_stream;
mod font_data;
mod font_decoder;
mod frame_view;
mod frame_widget;
mod idle_memory;
mod idleness_detector;
mod initiator;
mod loader;
mod navigation_timing;
mod pending_user_input;
mod port_bridge;
mod progress_bars;
mod relay_collector;
mod render_thread;
mod resource_timing;
mod scroll;
mod scroll_anchor;
mod selection;
mod storage_estimate;
mod style_images;
mod svg_image;
mod task_queue;
#[cfg(test)]
mod testing;
pub mod video_decoder;
mod video_output;
mod web_fonts;
pub mod webgl;
mod websocket;
mod worker_thread;

pub use audio_output::{AudioOutput, AudioStream};
pub use child_process::{
    ChildExit, ChildInit, NewVizChannel, QUEUE_FULL_EXIT, run_child_process, serve_viz_channel,
};
pub use compositor::CompositorSender;
pub use dom::AcceptLanguages;
pub use dom_api::DevToolsQueued;
pub use render_thread::{
    MainThreadTerminator, NEW_CONTENT_RENDERING_DELAY, ParserBudget, RendererEndpoints,
    RendererFlags, ScriptEngineFactory, SystemFontSource, spawn_renderer_main_thread,
};
pub use task_queue::{RendererGone, RendererReceiver, RendererSender, channel};
