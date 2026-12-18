//! The animation model (`blink/renderer/core/animation`): the timing
//! model, CSS animations and CSS transitions. It knows styles, not nodes:
//! `dom` keeps each element's [`ElementAnimations`] (off the GC heap, by
//! node id), `style` starts and samples them as it styles elements (and
//! computes CSS animations' keyframes), and the renderer ticks them at
//! each frame and dispatches their events.
//!
//! Times are in milliseconds on the document timeline, whose time is the
//! frame's (what `requestAnimationFrame` callbacks get).

#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

mod animation;
mod css_animation;
mod event;
mod keyframes;
mod playback;
mod timing;
mod timing_input;
mod transition;

use std::sync::Arc;

pub use computed_style::{FillMode, PlaybackDirection, VariableValue};
use css::properties::LonghandId;

/// Either a standard CSS longhand or a custom property (`--*`) animated by a
/// transition, `@keyframes`, or Web Animations effect (Blink's
/// `PropertyHandle`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PropertyName {
    Longhand(LonghandId),
    Custom(Arc<str>),
}

impl PropertyName {
    /// The CSS property name (`"opacity"`, `"--angle"`, etc.).
    #[inline]
    pub fn name(&self) -> &str {
        match self {
            Self::Longhand(id) => id.name(),
            Self::Custom(name) => name,
        }
    }

    #[inline]
    pub fn as_longhand(&self) -> Option<LonghandId> {
        match self {
            Self::Longhand(id) => Some(*id),
            Self::Custom(_) => None,
        }
    }

    #[inline]
    pub fn as_custom(&self) -> Option<&str> {
        match self {
            Self::Longhand(_) => None,
            Self::Custom(name) => Some(name),
        }
    }

    #[inline]
    pub fn is_custom(&self) -> bool {
        matches!(self, Self::Custom(_))
    }
}

impl From<LonghandId> for PropertyName {
    #[inline]
    fn from(id: LonghandId) -> Self {
        Self::Longhand(id)
    }
}

/// One custom property's sampled animation value for a frame, injected into
/// `Recascade` so `var()` references in standard and other custom properties
/// read the interpolated value.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimatedCustomProperty {
    pub name: Arc<str>,
    pub value: Option<VariableValue>,
    pub inherits: bool,
    /// `true` when produced by a CSS transition (outranks author `!important`),
    /// `false` when produced by a CSS/Web Animation (`LEVEL_ANIMATION`).
    pub is_transition: bool,
}

/// Before-change and after-change property registries plus viewport/system
/// colors used by CSS Transitions to resolve registered initial values and
/// detect `@property` `initial-value` changes.
#[derive(Clone, Copy)]
pub struct CustomTransitionEnv<'a> {
    pub before_registry: &'a css::PropertyRegistry,
    pub after_registry: &'a css::PropertyRegistry,
    pub viewport: (f32, f32),
    pub system_colors: &'a css::SystemColors,
}

pub use crate::animation::{
    Animation, CssAnimationOwner, CustomTransitionEndpoints, Owner, ReplaceState, TransitionOwner,
};
pub use crate::css_animation::{
    ComputedKeyframe, ComputedKeyframeValue, CssAnimations, DeclaredKeyframe, DeclaredKeyframes,
    EffectFor, Keyframe, KeyframeEffect, KeyframeSource, KeyframesInput,
};
pub use crate::event::{
    AnimationEvent, CssAnimationEvent, CssAnimationEventKind, PlaybackEvent, TransitionEvent,
    TransitionEventKind,
};
pub use crate::keyframes::{
    KeyframeLike, OneOrList, ScriptKeyframes, is_animation_property, process_keyframes,
};
pub use crate::playback::{Notice, PendingTask, PlayState, Playback, PlaybackError};
pub use crate::timing::{ComputedTiming, Phase, Timing, TimingOverrides};
pub use crate::timing_input::{
    DurationInput, FillInput, OptionalTiming, TimingInput, apply_timing, default_timing,
};
pub use crate::transition::{
    AnimatedStyle, ElementAnimations, SampledAnimation, SampledAnimations,
};
