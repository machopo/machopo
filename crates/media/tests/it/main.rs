//! `media` from its outside.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod aac;
mod adts;
mod broken;
mod broken_pictures;
mod chunks;
mod download;
mod files;
mod flac;
#[cfg(any(target_os = "linux", windows))]
mod h264;
#[cfg(any(target_os = "linux", windows))]
mod h264_decoder;
mod hardware;
mod mp3;
mod mp3_frames;
mod mp3_seek;
mod mp4;
mod mp4_forms;
mod mp4_fragments;
mod mp4_pictures;
mod ogg;
mod opus;
mod player;
mod player_loop;
mod player_rate;
mod player_seek;
mod player_unwatched;
mod player_video;
mod player_waits;
mod screen;
mod speaker;
mod video_decoder;
mod wav;
mod webm;
mod webm_pictures;
