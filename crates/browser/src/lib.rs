//! Browser-side content layer (`//content/browser`).
//!
//! [`WebContents`] is one tab. It owns a [`RenderProcessHost`] (for now a
//! renderer *thread*), allocates `LocalSurfaceId`s when the tab's geometry
//! changes, and forwards navigations. Messages coming back from the renderer
//! arrive on an IO thread and are handed to the embedder's callback, which
//! posts them to the UI thread — the same hop Chromium makes.

// What a renderer sends reaches this crate's code in the browser's process, where a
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

mod about_memory;
mod audio_service;
mod bad_message;
mod broadcast_channel;
mod child_process_launcher;
mod clipboard;
mod content_settings;
mod cookie_crypto;
mod cross_origin_opener_policy;
mod debug_urls;
mod dom_storage;
mod error_page;
mod external_protocol_handler;
mod font_data_service;
mod frame_lifecycle;
mod frame_tree;
mod fullscreen;
mod gpu_host;
mod gpu_memory;
mod hang_monitor;
mod host_frame_sinks;
mod indexed_db;
mod input_router;
mod javascript_dialog;
pub mod loader;
pub mod memory_instrumentation;
mod name_changes;
mod navigation_controller;
mod navigation_request;
mod origin_bound;
mod port_router;
mod profile;
mod relay_contents;
mod render_process_host;
mod renderer_budget;
mod renderer_claim;
mod shared_worker;
pub mod shutdown;
mod site_info;
mod site_instance;
mod storage_partition;
mod storage_quota;
mod unique_name;
mod user_agent;
mod web_contents;
mod webdriver_router;
mod webgl_blocks;
mod websocket;

pub use audio_service::AudioService;
pub use bad_message::{BadMessageGuard, BadMessageReason};
pub use child_process_launcher::ChildProcess;
pub use clipboard::{
    ClipboardRead, ClipboardReadAnswer, ClipboardReadId, ClipboardSource, ClipboardWriteRequest,
};
pub use content_settings::{
    ContentSettings, ExternalProtocolPermission, STORAGE_ACCESS_EXPLICIT_LIFETIME,
    StorageAccessDecision, StorageAccessEntry,
};
pub use cookie_crypto::{
    failing_cookie_crypto, mock_cookie_crypto, mock_cookie_crypto_with_key, system_cookie_crypto,
};
pub use dom_storage::{CommitOptions, DomStorageContext, DomStorageLimits, OpenAnswer, ToRenderer};
pub use external_protocol_handler::{
    ExternalProtocolDelegate, ExternalProtocolDialog, ExternalProtocolHandler,
    ExternalProtocolReply,
};
pub use frame_tree::{FrameTree, FrameTreeNodeId, MAX_TAB_SRCDOC_BYTES};
pub use gpu_host::{
    CopyOutputCallback, GpuConnected, GpuFallBack, GpuHost, GpuHostEvent, GpuHostOutcome,
    GpuLauncher, GpuPresentation,
};
pub use gpu_memory::{shared_image_limits, tile_memory_limit};
pub use hang_monitor::{HangTimeouts, Overdue};
pub use javascript_dialog::{JavaScriptDialog, JavaScriptDialogEvent};
pub use navigation_controller::{
    FrameNavigationEntry, MAX_SESSION_HISTORY_ENTRIES, MAX_TAB_HISTORY_STATE_BYTES,
    NavigationController, NavigationEntry,
};
pub use net::{
    CookieCryptoDelegate, HostMapping, HostMappingRules, NetworkContext, NetworkContextParams,
};
pub use profile::{
    Platform, Profile, ProfileError, default_user_data_dir, user_cache_dir_on, user_data_dir_on,
};
pub use render_process_host::{
    ChildProcessTerminationInfo, GaveUp, LocalRootInit, RenderProcessHost, RendererHandle,
    RendererId, RendererLauncher, RenderersEnding,
};
pub use renderer::{
    ChildExit, ChildInit, NEW_CONTENT_RENDERING_DELAY, ParserBudget, QUEUE_FULL_EXIT,
    RendererFlags, ScriptEngineFactory, run_child_process,
};
pub use renderer_budget::{BudgetItem, BudgetReading, RendererBudgetReading};
pub use site::{PermissionName, PermissionState, Site};
pub use site_instance::{BrowsingInstanceId, RenderProcessHosts, Route, SiteInstance};
pub use storage_partition::StoragePartition;
pub use user_agent::{UserAgentMetadata, accept_language, user_agent, user_agent_metadata};
pub use web_contents::{
    BlockedPopup, ContentsEvent, ContentsEventCallback, FrameTarget, InitiatedElsewhere,
    InitiatorState, MAX_BLOCKED_POPUPS, MAX_RESIZE_BACKPRESSURE_FRAMES, MAX_TITLE_CHARS,
    NavigationStarted, NewWindowParams, OpenUrlParams, Peers, PermissionChange,
    StorageAccessPromptResponse, WebContents, viz_host_event,
};
pub use webgl_blocks::WebGlBlocks;
