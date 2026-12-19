//! CSS animations (css-animations 1; Blink's
//! `CSSAnimations::CalculateAnimationUpdate`, `CSSAnimation` and its
//! `StringKeyframeEffectModel`): which animations a style change keeps,
//! starts, updates and cancels, and the values keyframes give a style at
//! a time (a transition's effect is two of them).
//!
//! An animation's keyframes come computed for its element (`style` cascades
//! each keyframe's declarations on it), each a whole style: a frame only
//! interpolates between the two around the animation's progress, for each
//! property a keyframe declares.

use std::collections::HashMap;
use std::sync::Arc;

use computed_style::{
    AnimationName, AnimationPlayState, AnimationTiming, ComputedStyle, EasingFunction,
    VariableValue,
};
use css::interpolate::{AnimationType, interpolate, interpolate_custom_value};
use css::properties::LonghandId;
use css::{CssPropertyValueSet, KeyframesRule};

use crate::animation::{Animation, CssAnimationOwner, Owner};
use crate::event::AnimationEvent;
use crate::timing::{Timing, TimingOverrides, milliseconds};
use crate::{AnimatedCustomProperty, PropertyName};

/// One keyframe as computed for an element, at one offset (a keyframe
/// with several selectors is one of these for each).
#[derive(Debug, Clone)]
pub struct Keyframe {
    /// From 0 to 1.
    pub offset: f64,
    /// The element's style with the keyframe's declarations.
    pub style: Arc<ComputedStyle>,
    /// The longhands it declares, as written (logical ones too).
    pub properties: Vec<LonghandId>,
    /// The custom properties it declares: `(name, inherits, effective_value)`.
    pub custom_properties: Vec<(Arc<str>, bool, Option<VariableValue>)>,
    /// Its `animation-timing-function`, if it declares one: the easing
    /// from it to the next keyframe.
    pub easing: Option<EasingFunction>,
}

/// A keyframe script gave (web-animations 1's processed keyframe): its
/// offset (`None`: spaced between its neighbors), its easing, and its
/// declarations; with what was written, for `getKeyframes()`.
#[derive(Debug, Clone)]
pub struct DeclaredKeyframe {
    pub offset: Option<f64>,
    pub easing: EasingFunction,
    /// The easing as written.
    pub easing_text: String,
    /// Its `composite` as written (`auto`, or an operation: machopo composites
    /// each as `replace`).
    pub composite: String,
    pub block: Arc<CssPropertyValueSet>,
    /// The properties (their CSS names) and their values, serialized.
    pub values: Vec<(String, String)>,
}

/// An effect's keyframes as script gave them (Blink's
/// `StringKeyframeEffectModel` before it is resolved).
#[derive(Debug, Clone, Default)]
pub struct DeclaredKeyframes {
    pub keyframes: Vec<DeclaredKeyframe>,
}

/// One property's entry in a computed keyframe (`KeyframeEffect::computed_keyframes`).
#[derive(Debug, Clone)]
pub struct ComputedKeyframeValue {
    pub property: PropertyName,
    pub style: Arc<ComputedStyle>,
    /// Resolved effective value when `property` is [`PropertyName::Custom`].
    pub custom_value: Option<Option<VariableValue>>,
}

/// A keyframe as computed (`KeyframeEffect::computed_keyframes`): its
/// offset, the easing from there, and its properties with the styles
/// their values are in.
pub type ComputedKeyframe = (f64, EasingFunction, Vec<ComputedKeyframeValue>);

impl DeclaredKeyframes {
    /// Each keyframe's computed offset (web-animations 1, "compute missing
    /// keyframe offsets"): as given, the first 0 and the last 1 if not
    /// given (a single one at 1), the others spaced evenly between the
    /// ones around them that have one.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "indices below n, which is above 0 past the first check; i < j < n"
    )]
    pub fn computed_offsets(&self) -> Vec<f64> {
        let n = self.keyframes.len();
        let mut offsets: Vec<Option<f64>> = self.keyframes.iter().map(|k| k.offset).collect();
        if n == 0 {
            return Vec::new();
        }
        if n > 1 && offsets[0].is_none() {
            offsets[0] = Some(0.0);
        }
        if offsets[n - 1].is_none() {
            offsets[n - 1] = Some(1.0);
        }
        let mut i = 0;
        while i < n {
            let Some(from) = offsets[i] else {
                i += 1;
                continue;
            };
            let next = (i + 1..n).find(|&j| offsets[j].is_some());
            if let Some(j) = next {
                let to = offsets[j].expect("found");
                for (k, offset) in offsets.iter_mut().enumerate().take(j).skip(i + 1) {
                    *offset = Some(from + (to - from) * (k - i) as f64 / (j - i) as f64);
                }
                i = j;
            } else {
                i += 1;
            }
        }
        offsets.into_iter().map(|o| o.unwrap_or(0.0)).collect()
    }
}

/// What an effect's keyframes are of: a `@keyframes` rule's, or script's.
#[derive(Clone)]
pub enum KeyframesInput {
    Rule(Arc<KeyframesRule>),
    Declared(Arc<DeclaredKeyframes>),
}

impl KeyframesInput {
    fn is(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Rule(a), Self::Rule(b)) => Arc::ptr_eq(a, b),
            (Self::Declared(a), Self::Declared(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// What an effect's keyframes were computed from: while all of it is the
/// same, they are too, and a style change keeps them.
#[derive(Clone)]
pub struct KeyframeSource {
    pub input: KeyframesInput,
    /// The element's style without animations, which the missing 0% and
    /// 100% keyframes are.
    pub base: Arc<ComputedStyle>,
    /// What the keyframes inherit from.
    pub parent: Arc<ComputedStyle>,
    /// What `rem`, root font-metric units, font-relative units, viewport
    /// units, and container query units are of.
    pub root_font: css::RootFontMetrics,
    pub font_generation: (u64, u64),
    pub viewport: (f32, f32),
    pub container_sizes: css::values::ContainerUnitSizes,
    /// Document `PropertyRegistry` generation when these keyframes were
    /// cascaded: invalidates cached keyframes when `@property` or
    /// `CSS.registerProperty()` changes.
    pub property_registry_generation: u64,
    /// Whether any keyframe block in `input` references `var()` (so another
    /// animation's custom property value may require re-cascading).
    pub has_var: bool,
}

impl std::fmt::Debug for KeyframeSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match &self.input {
            KeyframesInput::Rule(rule) => rule.name.to_string(),
            KeyframesInput::Declared(_) => "(script's)".to_owned(),
        };
        f.debug_struct("KeyframeSource")
            .field("input", &name)
            .finish_non_exhaustive()
    }
}

impl KeyframeSource {
    /// Whether keyframes computed from `self` are those of the rest.
    #[expect(
        clippy::too_many_arguments,
        reason = "compares all KeyframeSource cache-key inputs without allocating a temporary struct"
    )]
    pub fn is(
        &self,
        input: &KeyframesInput,
        base: &ComputedStyle,
        parent: &ComputedStyle,
        root_font: css::RootFontMetrics,
        font_generation: (u64, u64),
        viewport: (f32, f32),
        container_sizes: css::values::ContainerUnitSizes,
        property_registry_generation: u64,
    ) -> bool {
        self.input.is(input)
            && self.property_registry_generation == property_registry_generation
            && self.root_font.bits_eq(root_font)
            && self.font_generation == font_generation
            && self.viewport == viewport
            && self.container_sizes.bits_eq(container_sizes)
            && *self.base == *base
            && *self.parent == *parent
    }
}

/// A property's keyframe: where, the style its value is in, and the easing
/// to the next one.
#[derive(Debug, Clone)]
struct PropertyKeyframe {
    offset: f64,
    style: Arc<ComputedStyle>,
    easing: EasingFunction,
}

/// One custom property's keyframe: its offset, cascaded style (used for
/// `currentcolor` resolution), resolved effective value (including any
/// registered initial value), and easing to the next keyframe.
#[derive(Debug, Clone)]
struct CustomPropertyKeyframe {
    offset: f64,
    style: Arc<ComputedStyle>,
    value: Option<VariableValue>,
    easing: EasingFunction,
}

#[derive(Debug, Clone)]
struct CustomPropertyTrack {
    name: Arc<str>,
    inherits: bool,
    frames: Vec<CustomPropertyKeyframe>,
}

/// An animation's keyframes for one element (Blink's
/// `StringKeyframeEffectModel`, its values computed): for each property a
/// keyframe declares, its keyframes by offset, from 0 to 1.
#[derive(Debug, Clone)]
pub struct KeyframeEffect {
    /// What its keyframes were computed from; `None` for a transition's,
    /// and for script's not yet computed.
    pub source: Option<KeyframeSource>,
    /// Script's keyframes, which style computes on the target
    /// (`KeyframeEffect::declared`).
    pub declared: Option<Arc<DeclaredKeyframes>>,
    properties: Vec<(LonghandId, Vec<PropertyKeyframe>)>,
    /// Custom property (`--*`) tracks; empty (zero allocation) for standard
    /// longhand-only animations.
    custom_properties: Vec<CustomPropertyTrack>,
    /// Environment-dependent unit flags across keyframes (viewport, font
    /// metrics, root font metrics): propagated onto the element's style.
    unit_flags: computed_style::UnitFlags,
}

impl KeyframeEffect {
    /// The effect of `keyframes`, in the order written. For each property,
    /// a later keyframe at the same offset wins (keyframes cascade,
    /// css-animations 1); without one at 0% or 100%, the base style is
    /// there, with `easing` (the animation's `animation-timing-function`),
    /// as is a keyframe's that declares none. A property that doesn't
    /// animate is left out. A flow-relative one is the physical one of the
    /// element's writing direction (its base style's; a new base makes a
    /// new effect).
    pub fn new(
        source: KeyframeSource,
        keyframes: &[Keyframe],
        easing: &EasingFunction,
        mut neutral_custom: impl FnMut(&str) -> (bool, Option<VariableValue>),
    ) -> Self {
        let writing_direction = source.base.writing_direction();
        let mut properties: Vec<(LonghandId, Vec<PropertyKeyframe>)> = Vec::new();
        let mut custom_properties: Vec<CustomPropertyTrack> = Vec::new();
        for keyframe in keyframes {
            for id in &keyframe.properties {
                let id = id.physical_for(writing_direction);
                if id.animation_type() == AnimationType::NotAnimatable {
                    continue;
                }
                let frame = PropertyKeyframe {
                    offset: keyframe.offset,
                    style: keyframe.style.clone(),
                    easing: keyframe.easing.clone().unwrap_or_else(|| easing.clone()),
                };
                let frames = match properties.iter_mut().find(|(other, _)| *other == id) {
                    Some((_, frames)) => frames,
                    None => {
                        properties.push((id, Vec::new()));
                        &mut properties.last_mut().expect("just pushed").1
                    }
                };
                match frames.iter_mut().find(|f| f.offset == keyframe.offset) {
                    Some(same) => *same = frame,
                    None => frames.push(frame),
                }
            }
            for (name, inherits, value) in &keyframe.custom_properties {
                let frame = CustomPropertyKeyframe {
                    offset: keyframe.offset,
                    style: keyframe.style.clone(),
                    value: value.clone(),
                    easing: keyframe.easing.clone().unwrap_or_else(|| easing.clone()),
                };
                let track = match custom_properties.iter_mut().find(|t| t.name == *name) {
                    Some(track) => track,
                    None => {
                        custom_properties.push(CustomPropertyTrack {
                            name: Arc::clone(name),
                            inherits: *inherits,
                            frames: Vec::new(),
                        });
                        custom_properties.last_mut().expect("just pushed")
                    }
                };
                match track
                    .frames
                    .iter_mut()
                    .find(|f| f.offset == keyframe.offset)
                {
                    Some(same) => *same = frame,
                    None => track.frames.push(frame),
                }
            }
        }
        for (_, frames) in &mut properties {
            frames.sort_by(|a, b| a.offset.total_cmp(&b.offset));
            let neutral = |offset| PropertyKeyframe {
                offset,
                style: source.base.clone(),
                easing: easing.clone(),
            };
            if frames.first().is_none_or(|f| f.offset != 0.0) {
                frames.insert(0, neutral(0.0));
            }
            if frames.last().is_none_or(|f| f.offset != 1.0) {
                frames.push(neutral(1.0));
            }
        }
        for track in &mut custom_properties {
            track.frames.sort_by(|a, b| a.offset.total_cmp(&b.offset));
            let needs_start = track.frames.first().is_none_or(|f| f.offset != 0.0);
            let needs_end = track.frames.last().is_none_or(|f| f.offset != 1.0);
            if needs_start || needs_end {
                let (inherits, neutral_val) = neutral_custom(&track.name);
                track.inherits = inherits;
                if needs_start {
                    track.frames.insert(
                        0,
                        CustomPropertyKeyframe {
                            offset: 0.0,
                            style: source.base.clone(),
                            value: neutral_val.clone(),
                            easing: easing.clone(),
                        },
                    );
                }
                if needs_end {
                    track.frames.push(CustomPropertyKeyframe {
                        offset: 1.0,
                        style: source.base.clone(),
                        value: neutral_val,
                        easing: easing.clone(),
                    });
                }
            }
        }
        let unit_flags = keyframes
            .iter()
            .fold(computed_style::UnitFlags::NONE, |acc, k| {
                acc.union(k.style.unit_flags)
            });
        Self {
            declared: match &source.input {
                KeyframesInput::Declared(declared) => Some(declared.clone()),
                KeyframesInput::Rule(_) => None,
            },
            source: Some(source),
            properties,
            custom_properties,
            unit_flags,
        }
    }

    /// A transition's: `property` from its value in `from` to its value in
    /// `to`, linearly (its timing's easing eases it).
    pub fn transition(
        property: LonghandId,
        from: Arc<ComputedStyle>,
        to: Arc<ComputedStyle>,
    ) -> Self {
        let frame = |offset, style| PropertyKeyframe {
            offset,
            style,
            easing: EasingFunction::Linear,
        };
        let unit_flags = from.unit_flags.union(to.unit_flags);
        Self {
            source: None,
            declared: None,
            properties: vec![(property, vec![frame(0.0, from), frame(1.0, to)])],
            custom_properties: Vec::new(),
            unit_flags,
        }
    }

    /// A custom property transition's effect from `(from_style, from_value)` to
    /// `(to_style, to_value)`.
    pub fn transition_custom(
        name: Arc<str>,
        inherits: bool,
        from_style: Arc<ComputedStyle>,
        from_value: Option<VariableValue>,
        to_style: Arc<ComputedStyle>,
        to_value: Option<VariableValue>,
    ) -> Self {
        let frame = |offset, style, value| CustomPropertyKeyframe {
            offset,
            style,
            value,
            easing: EasingFunction::Linear,
        };
        let unit_flags = from_style.unit_flags.union(to_style.unit_flags);
        Self {
            source: None,
            declared: None,
            properties: Vec::new(),
            custom_properties: vec![CustomPropertyTrack {
                name,
                inherits,
                frames: vec![
                    frame(0.0, from_style, from_value),
                    frame(1.0, to_style, to_value),
                ],
            }],
            unit_flags,
        }
    }

    /// Script's keyframes, not yet computed on an element: it animates
    /// nothing until style computes them (`declared` keeps them).
    pub fn declared_only(keyframes: Arc<DeclaredKeyframes>) -> Self {
        Self {
            source: None,
            declared: Some(keyframes),
            properties: Vec::new(),
            custom_properties: Vec::new(),
            unit_flags: computed_style::UnitFlags::NONE,
        }
    }

    /// An effect of no keyframes (an animation without an effect).
    pub fn empty() -> Self {
        Self::declared_only(Arc::default())
    }

    /// Environment-dependent unit flags referenced by any keyframe of this effect.
    #[inline]
    pub fn unit_flags(&self) -> computed_style::UnitFlags {
        self.unit_flags
    }

    /// Whether style has to compute script's keyframes on an element whose
    /// style without animations is `base` under `property_registry_generation`:
    /// not yet, or for another style or property registry.
    pub fn needs_computing(
        &self,
        base: &Arc<ComputedStyle>,
        property_registry_generation: u64,
    ) -> bool {
        self.declared.is_some()
            && self.source.as_ref().is_none_or(|source| {
                source.property_registry_generation != property_registry_generation
                    || (!Arc::ptr_eq(&source.base, base) && *source.base != **base)
            })
    }

    /// Whether any track animates a custom property (`--*`).
    #[inline]
    pub fn has_custom_properties(&self) -> bool {
        !self.custom_properties.is_empty()
    }

    /// Whether any keyframe block in this effect references `var()`.
    #[inline]
    pub fn has_var(&self) -> bool {
        self.source.as_ref().is_some_and(|s| s.has_var)
    }

    /// The style a property's last keyframe is in (a transition's end
    /// value's).
    pub fn last_style(&self, property: &PropertyName) -> Option<&Arc<ComputedStyle>> {
        match property {
            PropertyName::Longhand(target) => {
                let (_, frames) = self.properties.iter().find(|(id, _)| id == target)?;
                Some(&frames.last()?.style)
            }
            PropertyName::Custom(target) => {
                let track = self
                    .custom_properties
                    .iter()
                    .find(|track| track.name == *target)?;
                Some(&track.frames.last()?.style)
            }
        }
    }

    /// The standard longhand properties it animates (zero-allocation fast path).
    pub fn longhand_properties(&self) -> impl Iterator<Item = LonghandId> + '_ {
        self.properties.iter().map(|(id, _)| *id)
    }

    /// All properties (standard longhands and custom `--*` properties) it animates.
    pub fn properties(&self) -> impl Iterator<Item = PropertyName> + '_ {
        self.properties
            .iter()
            .map(|(id, _)| PropertyName::Longhand(*id))
            .chain(
                self.custom_properties
                    .iter()
                    .map(|track| PropertyName::Custom(Arc::clone(&track.name))),
            )
    }

    /// Its keyframes as computed, by offset (`getKeyframes()` of a CSS
    /// animation's or transition's effect): each offset's properties with
    /// the styles their values are in, and the easing from there.
    pub fn computed_keyframes(&self) -> Vec<ComputedKeyframe> {
        let mut keyframes: Vec<ComputedKeyframe> = Vec::new();
        for (id, frames) in &self.properties {
            for frame in frames {
                let entry = ComputedKeyframeValue {
                    property: PropertyName::Longhand(*id),
                    style: frame.style.clone(),
                    custom_value: None,
                };
                match keyframes
                    .iter_mut()
                    .find(|(offset, _, _)| *offset == frame.offset)
                {
                    Some((_, _, values)) => values.push(entry),
                    None => keyframes.push((frame.offset, frame.easing.clone(), vec![entry])),
                }
            }
        }
        for track in &self.custom_properties {
            for frame in &track.frames {
                let entry = ComputedKeyframeValue {
                    property: PropertyName::Custom(Arc::clone(&track.name)),
                    style: frame.style.clone(),
                    custom_value: Some(frame.value.clone()),
                };
                match keyframes
                    .iter_mut()
                    .find(|(offset, _, _)| *offset == frame.offset)
                {
                    Some((_, _, values)) => values.push(entry),
                    None => keyframes.push((frame.offset, frame.easing.clone(), vec![entry])),
                }
            }
        }
        keyframes.sort_by(|a, b| a.0.total_cmp(&b.0));
        keyframes
    }

    /// Its values at the iteration progress `progress`, written into
    /// `style`: for each property, between the keyframes around it, eased
    /// as the first of the two says (web-animations 1, "The effect value
    /// of a keyframe effect"). `before`: the animation is in its before
    /// phase, for a step easing.
    pub(crate) fn apply(&self, progress: f64, before: bool, style: &mut ComputedStyle) {
        for (id, frames) in &self.properties {
            // The last keyframe at or before it, but the last but one at
            // 1 (the first is at 0).
            #[expect(
                clippy::arithmetic_side_effects,
                reason = "a property has two keyframes at least (at 0 and at 1), and i <= len - 2"
            )]
            let (from, to) = {
                let i = frames
                    .iter()
                    .rposition(|f| f.offset <= progress)
                    .unwrap_or(0)
                    .min(frames.len() - 2);
                (&frames[i], &frames[i + 1])
            };
            let local = (progress - from.offset) / (to.offset - from.offset);
            let eased = from.easing.evaluate(local, before);
            interpolate(*id, &from.style, &to.style, eased, style);
        }
        for track in &self.custom_properties {
            let value = sample_custom_track(track, progress, before);
            if track.inherits {
                style.variables.set_value(Arc::clone(&track.name), value);
            } else {
                style
                    .rare_mut()
                    .non_inherited_variables
                    .set_value(Arc::clone(&track.name), value);
            }
        }
    }

    /// Samples all custom property tracks at `progress` and upserts them into
    /// `out` in composite order.
    pub(crate) fn sample_custom_properties(
        &self,
        progress: f64,
        before: bool,
        is_transition: bool,
        out: &mut Vec<AnimatedCustomProperty>,
    ) {
        for track in &self.custom_properties {
            let value = sample_custom_track(track, progress, before);
            if let Some(existing) = out.iter_mut().find(|e| e.name == track.name) {
                existing.value = value;
                existing.inherits = track.inherits;
                existing.is_transition = is_transition;
            } else {
                out.push(AnimatedCustomProperty {
                    name: Arc::clone(&track.name),
                    value,
                    inherits: track.inherits,
                    is_transition,
                });
            }
        }
    }
}

fn sample_custom_track(
    track: &CustomPropertyTrack,
    progress: f64,
    before: bool,
) -> Option<VariableValue> {
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "a property has two keyframes at least (at 0 and at 1), and i <= len - 2"
    )]
    let (from, to) = {
        let i = track
            .frames
            .iter()
            .rposition(|f| f.offset <= progress)
            .unwrap_or(0)
            .min(track.frames.len() - 2);
        (&track.frames[i], &track.frames[i + 1])
    };
    let local = (progress - from.offset) / (to.offset - from.offset);
    let eased = from.easing.evaluate(local, before);
    interpolate_custom_value(
        from.value.as_ref(),
        to.value.as_ref(),
        eased,
        &from.style,
        &to.style,
    )
}

/// The `i`th animation's timing (css-animations 1: its easing is each
/// keyframe's, the effect's own linear).
fn timing_of(timing: &AnimationTiming<'_>) -> Timing {
    Timing {
        delay: milliseconds(timing.delay),
        end_delay: 0.0,
        fill: timing.fill_mode,
        iteration_start: 0.0,
        iterations: f64::from(timing.iteration_count),
        duration: milliseconds(timing.duration),
        direction: timing.direction,
        easing: EasingFunction::Linear,
    }
}

/// Gives the keyframes of an animation-name's `i`th name, given the ones
/// its animation had (`None`: no `@keyframes` of it).
pub type EffectFor<'a> =
    dyn FnMut(usize, &str, Option<&Arc<KeyframeEffect>>) -> Option<Arc<KeyframeEffect>> + 'a;

/// An element's CSS animations, in the order of its `animation-name`
/// (their composite order).
#[derive(Debug, Clone, Default)]
pub struct CssAnimations {
    pub animations: Vec<Animation>,
    /// Those canceled since the last [`take_removed`](Self::take_removed):
    /// script may still hold them.
    pub(crate) removed: Vec<Animation>,
}

fn owner(animation: &Animation) -> &CssAnimationOwner {
    match &animation.owner {
        Owner::CssAnimation(owner) => owner,
        _ => unreachable!("a CSS animation"),
    }
}

/// The CSS animation events among `events` ordered as the animation at
/// `place` in `animation-name` (css-animations 2's composite order).
fn in_place(events: &mut [AnimationEvent], place: usize) {
    for event in events {
        if let AnimationEvent::Animation(event) = event {
            event.order = place as u64;
        }
    }
}

impl CssAnimations {
    /// A style change (css-animations 1): `style`'s `animation-name`
    /// keeps the animations of the names it still has (the last of a name
    /// for its last, and so on), with its timing and play state
    /// (unless script played or paused it), starts one for each other name
    /// with keyframes, and cancels the rest, as one whose keyframes are
    /// gone (their events into `events`). `effect` gives the `i`th name's
    /// keyframes (`None`: no `@keyframes` of it), given the ones it had.
    /// `order` numbers new ones.
    pub fn style_change(
        &mut self,
        style: &ComputedStyle,
        now: f64,
        order: &mut u64,
        effect: &mut EffectFor<'_>,
        events: &mut Vec<AnimationEvent>,
    ) {
        let names = &style.rare.animations.name;
        if self.animations.is_empty()
            && !names
                .iter()
                .any(|name| matches!(name, AnimationName::Name(_)))
        {
            return;
        }
        let mut old = std::mem::take(&mut self.animations);
        // Where each was in `animation-name`: a canceled one's events go
        // in that order (css-animations 2's composite order then).
        let places: HashMap<u64, usize> = old.iter().enumerate().map(|(i, a)| (a.id, i)).collect();
        let mut canceled = Vec::new();
        // The animation each name keeps: from the ends of both lists, the
        // last of a name keeps the last of that name, and so on
        // (css-animations 1, `animation-name`).
        let mut kept: Vec<Option<Animation>> = names.iter().map(|_| None).collect();
        for (i, name) in names.iter().enumerate().rev() {
            if let AnimationName::Name(name) = name
                && let Some(at) = old.iter().rposition(|a| owner(a).name == *name)
            {
                kept[i] = Some(old.remove(at));
            }
        }
        for (i, name) in names.iter().enumerate() {
            let AnimationName::Name(name) = name else {
                continue;
            };
            let existing = kept[i].take();
            let Some(keyframes) = effect(i, name, existing.as_ref().map(|a| &a.effect)) else {
                canceled.extend(existing);
                continue;
            };
            let timing = style.rare.animations.timing(i);
            let paused = timing.play_state == AnimationPlayState::Paused;
            let timing = timing_of(&timing);
            match existing {
                Some(mut animation) => {
                    let owner = match &animation.owner {
                        Owner::CssAnimation(owner) => owner.clone(),
                        _ => unreachable!("a CSS animation"),
                    };
                    // What script set (css-animations 2), style no
                    // longer does.
                    if !owner.keyframes_overridden {
                        animation.effect = keyframes;
                    }
                    let timing = owner.timing_overrides.apply(&timing, &animation.timing);
                    if animation.timing != timing {
                        animation.timing = timing;
                        let _ = animation.control(now, events, |playback, at, end, notices| {
                            playback.update_finished_state(false, false, at, end, notices);
                            Ok(())
                        });
                    }
                    let Owner::CssAnimation(owner) = &mut animation.owner else {
                        unreachable!("a CSS animation");
                    };
                    let play_state_changed = owner.style_paused != paused;
                    owner.style_paused = paused;
                    if play_state_changed && !owner.play_state_overridden {
                        let _ = animation.control(now, events, |playback, at, end, notices| {
                            if paused {
                                playback.pause(at, end, notices)
                            } else {
                                playback.play(false, at, end, notices)
                            }
                        });
                    }
                    self.animations.push(animation);
                }
                None => {
                    #[expect(
                        clippy::arithmetic_side_effects,
                        reason = "one per animation made: a u64 doesn't run out"
                    )]
                    {
                        *order += 1;
                    }
                    let owner = Owner::CssAnimation(CssAnimationOwner {
                        name: name.clone(),
                        style_paused: paused,
                        play_state_overridden: false,
                        keyframes_overridden: false,
                        timing_overrides: TimingOverrides::default(),
                    });
                    self.animations.push(Animation::new(
                        *order, keyframes, timing, owner, paused, now, events,
                    ));
                }
            }
        }
        canceled.extend(old);
        for mut animation in canceled {
            let from = events.len();
            animation.cancel(now, events);
            in_place(&mut events[from..], places[&animation.id]);
            self.removed.push(animation);
        }
    }

    /// The animations canceled since the last call.
    pub fn take_removed(&mut self) -> Vec<Animation> {
        std::mem::take(&mut self.removed)
    }

    pub fn is_empty(&self) -> bool {
        self.animations.is_empty()
    }

    pub fn is_running(&self) -> bool {
        self.animations.iter().any(Animation::is_running)
    }

    /// Whether one animates `property`.
    pub fn animates(&self, property: LonghandId) -> bool {
        self.animations
            .iter()
            .any(|a| a.effect.longhand_properties().any(|id| id == property))
    }

    /// Whether any CSS animation animates a custom property (`--*`).
    pub fn has_custom_properties(&self) -> bool {
        self.animations
            .iter()
            .any(|a| a.effect.has_custom_properties())
    }

    /// The properties they animate.
    pub fn properties(&self) -> impl Iterator<Item = PropertyName> + '_ {
        self.animations.iter().flat_map(|a| a.effect.properties())
    }

    /// Samples all custom properties animated by CSS animations at `now`.
    pub(crate) fn sample_custom_properties(&self, now: f64, out: &mut Vec<AnimatedCustomProperty>) {
        for animation in &self.animations {
            animation.sample_custom_properties(now, false, out);
        }
    }

    /// Union of environment-dependent unit flags used by any keyframe.
    pub fn unit_flags(&self) -> computed_style::UnitFlags {
        self.animations
            .iter()
            .fold(computed_style::UnitFlags::NONE, |acc, a| {
                acc.union(a.effect.unit_flags)
            })
    }

    pub fn commit_pending(&mut self, now: f64, events: &mut Vec<AnimationEvent>) -> bool {
        let mut started = false;
        for animation in &mut self.animations {
            started |= animation.commit_pending(now, events);
        }
        started
    }

    pub fn tick(&mut self, now: f64, events: &mut Vec<AnimationEvent>) {
        for (place, animation) in self.animations.iter_mut().enumerate() {
            let from = events.len();
            animation.tick(now, events);
            in_place(&mut events[from..], place);
        }
    }

    /// Their values at `now`, written into `style`, the later names' over
    /// the earlier's.
    pub fn apply(&self, now: f64, style: &mut ComputedStyle) {
        for animation in &self.animations {
            animation.apply(now, style);
        }
    }
}
