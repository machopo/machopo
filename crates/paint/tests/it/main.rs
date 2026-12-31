//! `paint`'s integration tests, one binary: a change in `paint` or below links this
//! once, not once per file, and a new test file joins it (a module here).

#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod artifact;
mod background_attachment;
mod blend_mode;
mod border_image;
mod child_frames;
mod cull;
mod fieldset;
mod generated_images;
mod geometry;
mod hit_test;
mod ink;
mod intersection;
mod layerize;
mod mask;
mod page;
mod paint_controller;
mod property_trees;
mod raster_invalidation;
mod skip_ink;
mod stacking;
mod svg;
mod symbols;
mod tables;
mod text_clip;
mod theme;
