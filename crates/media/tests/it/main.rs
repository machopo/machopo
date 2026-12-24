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
mod download;
mod files;
mod flac;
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
mod speaker;
mod wav;
mod webm;
