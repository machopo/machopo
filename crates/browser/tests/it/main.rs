//! `browser`'s integration tests, one binary, as every crate's: a new test file
//! joins it (a module here) instead of being a binary of its own.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod audio_element;
mod audio_output;
mod authorization;
mod autoplay;
mod bad_messages;
mod clipboard;
mod compromised_renderer_fuzz;
mod content_security_policy;
mod cookies;
mod cross_origin_embedder_policy;
mod cross_origin_isolation;
mod cross_origin_opener_policy;
mod devtools_session;
mod dom_storage;
mod external_protocols;
mod fake_renderer;
mod fullscreen;
mod gpu_message_fuzz;
mod gpu_process;
mod gpu_to_renderer_fuzz;
mod hsts;
mod javascript_dialogs;
mod loaders;
mod message_generator;
mod multi_local_root;
mod navigation;
mod origin_agent_cluster;
mod permissions;
mod popup_blocker;
mod process_swap;
mod profile;
mod referrer;
mod renderer_gone;
mod renderer_message_fuzz;
mod renderer_process;
mod renderer_to_gpu_fuzz;
mod request_results;
mod resource_timing;
mod site_per_process;
mod storage_access;
mod video_decoder;
mod video_element;
mod visible_url;
mod webgl;
mod window_open;
