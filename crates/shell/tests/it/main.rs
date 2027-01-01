//! `shell`'s integration tests, one binary (each file was one): a change
//! below `shell` links this once, not once per file. `scenarios` and
//! `webgl_sandbox_windows` have their own `main`, so they are binaries of
//! their own.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod accelerated_video;
mod automation_pipe;
mod blob_registry;
mod broadcast_channel;
mod browser_view;
mod canvas;
mod clear_site_data;
mod clipboard;
mod css_animations;
mod css_imports;
mod details;
mod devtools;
mod devtools_cookies;
mod devtools_css;
mod devtools_dom;
mod devtools_initiators;
mod devtools_lifecycle;
mod devtools_log;
mod devtools_network;
mod devtools_overlay;
mod documents;
mod error_pages;
mod event_loop;
mod eventsource;
mod executable;
mod fetch;
mod file_reader;
mod focus;
mod forms;
mod fullscreen;
mod geometry;
mod gpu_raster;
#[cfg(any(target_os = "linux", windows))]
mod gpu_sandbox;
#[cfg(target_os = "linux")]
mod gpu_sandbox_linux;
#[cfg(target_os = "macos")]
mod gpu_sandbox_macos;
#[cfg(windows)]
mod gpu_sandbox_windows;
mod history;
mod hot_paths;
mod images;
mod ime;
mod indexed_db;
mod inserted_scripts;
mod intersection_observers;
mod javascript_dialogs;
mod keepalive;
mod keys;
mod languages;
mod lazy_images;
mod limits;
mod memory_usage;
mod messaging;
mod modules;
mod mouse;
mod navigation_timing;
mod navigator;
mod navigator_clipboard;
mod network;
#[cfg(target_os = "linux")]
mod open_files;
mod performance;
mod remote_debugging;
mod renderer_process;
#[cfg(target_os = "linux")]
mod renderer_sandbox;
#[cfg(target_os = "macos")]
mod renderer_sandbox_macos;
#[cfg(windows)]
mod renderer_sandbox_windows;
mod resize_observers;
mod resource_timing;
mod scheduling;
mod script;
mod scroll_anchoring;
mod selection_painting;
mod selections;
mod site_per_process;
mod sites;
mod style_sheets;
mod trace;
mod transitions;
mod unwanted_loads;
mod video_decoders;
mod video_element;
mod videos;
mod wasm_documents;
mod wasm_streaming;
mod web_animations;
mod web_fonts;
mod webdriver;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod webgl;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod webgl_drawing;
mod websocket;
mod wheel;
mod window_apis;
#[cfg(target_os = "linux")]
mod window_linux;
mod window_open;
mod windowless;
mod workers;
mod xhr;
