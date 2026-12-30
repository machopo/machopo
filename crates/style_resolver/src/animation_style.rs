//! Animations in the style phase, as the style engine (`style`)
//! drives them (Blink's `CSSAnimations` as the style resolver drives it):
//! what one target's style change event does to its animations, which it
//! keeps in an [`AnimatedStyle`], which the DOM holds. Each style change event
//! of an element (or one of its pseudo-elements) starts, updates and
//! cancels its CSS animations (each keyframe cascaded on it, at the
//! animation origin), then starts, replaces and cancels its transitions,
//! and the style it gets is the cascade's with their values at the
//! document timeline's time. A frame that only moves them on applies them
//! to the style the cascade last made (Blink's base computed style),
//! unless they animate an inherited property or `font-size`
//! ([`needs_cascade`]): the element's descendants or its `em`s depend on
//! those, and are styled again.

use std::sync::Arc;

use animation::{
    AnimatedCustomProperty, AnimatedStyle, Animation, AnimationEvent, CustomTransitionEnv,
    ElementAnimations, Keyframe, KeyframeEffect, KeyframeSource, KeyframesInput, PropertyName,
};
use computed_style::{
    AnimationName, ComputedStyle, Display, EasingFunction, PseudoId, VariableValue,
};
use css::properties::LonghandId;
use css::{CssPropertyValueSet, KeyframesRule, PropertyRegistry};

use crate::cascade::{
    Block, BlockSource, Blocks, CascadeFonts, CascadePriority, Environment, MatchedPropertiesCache,
    Position, cascade_blocks_animated,
};
use crate::theme;

/// How the cascade styles a target again, for its animations.
pub trait Restyle {
    /// With `font-size` this (an animation's): its `em`s follow.
    fn with_font_size(&self, font_size: f32) -> ComputedStyle;
    /// With optional animated `font-size` and sampled animated custom property
    /// overrides injected at their animation/transition cascade origins.
    fn with_animated_overrides(
        &self,
        font_size: Option<f32>,
        _custom: &[AnimatedCustomProperty],
    ) -> ComputedStyle {
        match font_size {
            Some(size) => self.with_font_size(size),
            None => self.with_keyframe(&CssPropertyValueSet::default()),
        }
    }
    /// With `block`, a keyframe's declarations, at the animation origin:
    /// over its normal declarations, under its `!important` ones.
    fn with_keyframe(&self, block: &CssPropertyValueSet) -> ComputedStyle;
    /// With `block` at the animation origin plus cross-animation sampled custom
    /// property overrides.
    fn with_keyframe_and_custom(
        &self,
        block: &CssPropertyValueSet,
        _custom: &[AnimatedCustomProperty],
    ) -> ComputedStyle {
        self.with_keyframe(block)
    }
    /// The style it inherits from.
    fn parent(&self) -> &ComputedStyle;
    fn root_font(&self) -> css::RootFontMetrics;
    fn font_generation(&self) -> (u64, u64);
    /// The viewport's width and height, in px.
    fn viewport(&self) -> (f32, f32);
    /// Nearest eligible ancestor container sizes for `cq*` units.
    fn container_sizes(&self) -> css::values::ContainerUnitSizes {
        css::values::ContainerUnitSizes::NONE
    }
    /// Active document [`PropertyRegistry`], if any.
    fn property_registry(&self) -> Option<&PropertyRegistry> {
        None
    }
    /// Active system colors for computing dynamic initial values.
    fn system_colors(&self) -> &css::SystemColors {
        &css::SystemColors::DEFAULT
    }
}

/// The `@keyframes` an element's `animation-name` names.
pub type FindKeyframes<'a> = dyn Fn(&str) -> Option<Arc<KeyframesRule>> + 'a;

/// An element's or a pseudo-element's declarations, and what they are
/// cascaded with: what its animations cascade again.
pub struct Recascade<'a, 'b> {
    pub blocks: &'b [Block<'a>],
    pub parent: &'b ComputedStyle,
    pub layout_parent: &'b ComputedStyle,
    pub is_root: bool,
    pub env: &'b Environment,
    /// The form control the element is, if any (a pseudo-element is none).
    pub control: Option<theme::Control>,
    pub applies: fn(LonghandId) -> bool,
    /// `parent`, if shared (an element's: a pseudo-element's is being
    /// made).
    pub shared_parent: Option<&'b Arc<ComputedStyle>>,
    /// The element has a blocking `wheel` listener of its own (a
    /// pseudo-element inherits its element's): what it adds to what it
    /// inherits of `inside_blocking_wheel_event_handler`.
    pub blocking_wheel: bool,
    /// Forced inertness override (`Position::inert`).
    pub inert: Option<bool>,
    /// Whether this element is in its document's top layer (`Position::in_top_layer`).
    pub in_top_layer: bool,
    /// The pseudo-element it is of its parent, if it is one.
    pub pseudo: Option<PseudoId>,
    /// Lazy font-metrics inputs for `ex`/`cap`/`ch`/`ic`, `lh` under
    /// `line-height: normal`, and unresolved root font metrics.
    pub fonts: CascadeFonts<'b>,
}

impl Recascade<'_, '_> {
    /// The style its blocks give, with `font_size` (an animation's) if
    /// given, and `keyframe`'s declarations at the animation origin.
    pub fn cascade(
        &self,
        font_size: Option<f32>,
        keyframe: Option<&CssPropertyValueSet>,
        cache: Option<&mut MatchedPropertiesCache>,
    ) -> Arc<ComputedStyle> {
        self.cascade_with_custom(font_size, keyframe, &[], cache)
    }

    /// [`cascade`](Self::cascade) with sampled animated custom property
    /// overrides injected at their cascade origins.
    pub fn cascade_with_custom(
        &self,
        font_size: Option<f32>,
        keyframe: Option<&CssPropertyValueSet>,
        animated_custom: &[AnimatedCustomProperty],
        cache: Option<&mut MatchedPropertiesCache>,
    ) -> Arc<ComputedStyle> {
        let position = Position {
            is_root: self.is_root,
            in_flex_or_grid: self.layout_parent.display.blockifies_children(),
            in_webkit_box: self.layout_parent.display.is_webkit_box(),
            control: self.control,
            blocking_wheel: self.blocking_wheel,
            inert: self.inert,
            in_top_layer: self.in_top_layer,
            pseudo: self.pseudo,
        };
        let Some(block) = keyframe else {
            return cascade_blocks_animated(
                self.blocks,
                self.parent,
                self.layout_parent,
                position,
                self.env,
                self.applies,
                font_size,
                animated_custom,
                self.shared_parent,
                cache,
                self.fonts,
            );
        };
        let mut blocks: Blocks<'_> = Blocks::with_capacity(self.blocks.len().saturating_add(1));
        let insert_at = self
            .blocks
            .partition_point(|(priority, ..)| *priority <= CascadePriority::ANIMATION);
        blocks.extend_from_slice(&self.blocks[..insert_at]);
        blocks.push((CascadePriority::ANIMATION, block, false, BlockSource::Own));
        blocks.extend_from_slice(&self.blocks[insert_at..]);
        cascade_blocks_animated(
            &blocks,
            self.parent,
            self.layout_parent,
            position,
            self.env,
            self.applies,
            font_size,
            animated_custom,
            self.shared_parent,
            cache,
            self.fonts,
        )
    }
}

impl Restyle for Recascade<'_, '_> {
    // Neither is cached: their styles are their own.
    fn with_font_size(&self, font_size: f32) -> ComputedStyle {
        Arc::unwrap_or_clone(self.cascade(Some(font_size), None, None))
    }

    fn with_animated_overrides(
        &self,
        font_size: Option<f32>,
        custom: &[AnimatedCustomProperty],
    ) -> ComputedStyle {
        Arc::unwrap_or_clone(self.cascade_with_custom(font_size, None, custom, None))
    }

    fn with_keyframe(&self, block: &CssPropertyValueSet) -> ComputedStyle {
        Arc::unwrap_or_clone(self.cascade(None, Some(block), None))
    }

    fn with_keyframe_and_custom(
        &self,
        block: &CssPropertyValueSet,
        custom: &[AnimatedCustomProperty],
    ) -> ComputedStyle {
        Arc::unwrap_or_clone(self.cascade_with_custom(None, Some(block), custom, None))
    }

    fn parent(&self) -> &ComputedStyle {
        self.parent
    }

    fn root_font(&self) -> css::RootFontMetrics {
        self.env.root_font
    }

    fn font_generation(&self) -> (u64, u64) {
        self.env.font_generation
    }

    fn viewport(&self) -> (f32, f32) {
        (self.env.viewport.width, self.env.viewport.height)
    }

    fn container_sizes(&self) -> css::values::ContainerUnitSizes {
        self.fonts.container_sizes
    }

    fn property_registry(&self) -> Option<&PropertyRegistry> {
        self.fonts.property_registry
    }

    fn system_colors(&self) -> &css::SystemColors {
        &self.env.system_colors
    }
}

/// A target's style change event: its style as of the last one (`old`,
/// with its animations), the cascade's now (`base`), and how to cascade
/// it again.
pub struct StyleChange<'a> {
    pub old: Option<&'a Arc<ComputedStyle>>,
    pub base: Arc<ComputedStyle>,
    /// Neither it nor an ancestor is `display: none` (a pseudo-element
    /// has a box): else its animations are canceled.
    pub rendered: bool,
    /// It or an ancestor was removed from its tree since it was styled and
    /// is back: `old` is from before, which a transition doesn't start
    /// from (css-transitions 1), and its CSS animations and transitions
    /// stop.
    pub moved: bool,
    /// Cascades it again, with an animation's `font-size` (the `em`s
    /// follow), animated custom property overrides, or a keyframe.
    pub restyle: &'a dyn Restyle,
    /// Finds the keyframes of its `animation-name`.
    pub find: &'a FindKeyframes<'a>,
    /// Document `PropertyRegistry` before this style update (used when the
    /// target had no prior `AnimatedStyle` slot and `@property` changed an
    /// `initial-value`).
    pub before_registry: &'a Arc<PropertyRegistry>,
    /// Active document `PropertyRegistry` for this style update.
    pub after_registry: &'a Arc<PropertyRegistry>,
}

/// Where a style change event's animations go: the document timeline's
/// time, the last animation's number (their order), and what it sent and
/// what left its target (canceled, replaced, done), which script may hold.
pub struct Timeline<'a> {
    pub now: f64,
    pub order: &'a mut u64,
    pub sent: &'a mut Vec<AnimationEvent>,
    pub removed: &'a mut Vec<Animation>,
}

/// Whether a style change event of a target with no animations (`slot` is
/// empty) could start one: most elements' can't, and the DOM need look no
/// further.
pub fn may_start(style: &ComputedStyle) -> bool {
    may_animate(style) || may_transition(style)
}

/// Tighter pre-check for a target with no existing animations (`slot` is
/// empty): skips entering `style_change` when the target is not rendered, has
/// no `animation-name` and either has no prior rendered style (new or moved),
/// has no nonzero transition timing, or has an unchanged computed style.
#[inline]
pub fn may_start_change(
    old: Option<&Arc<ComputedStyle>>,
    base: &Arc<ComputedStyle>,
    rendered: bool,
    moved: bool,
    registry_changed: bool,
    has_registered_properties: bool,
) -> bool {
    if !rendered {
        return false;
    }
    if may_animate(base) {
        return true;
    }
    if moved {
        return false;
    }
    let Some(old) = old else {
        return false;
    };
    if old.display == Display::None {
        return false;
    }
    if registry_changed {
        return may_transition(base);
    }
    if Arc::ptr_eq(old, base) {
        return false;
    }
    if !may_transition(base) {
        return false;
    }
    let mut diff = css::interpolate::diff_groups(old, base);
    // Unregistered custom properties can never start a CSS transition; ignore
    // variable-only diffs when no `@property` / `CSS.registerProperty()` entry
    // is registered so parallel style workers stay off the main thread.
    if !has_registered_properties {
        diff = diff.without(css::interpolate::StyleGroupMask::VARIABLES);
    }
    !diff.is_empty()
}

/// `change`'s target's style change event, its animations in `slot` (none
/// if it has none, and none once it has none left): its style with their
/// values.
pub fn style_change(
    slot: &mut Option<AnimatedStyle>,
    change: StyleChange<'_>,
    timeline: &mut Timeline<'_>,
) -> Arc<ComputedStyle> {
    let StyleChange {
        old,
        base,
        rendered,
        moved,
        restyle,
        find,
        before_registry,
        after_registry,
    } = change;
    let now = timeline.now;
    if slot.is_none() && !may_start(&base) {
        return base;
    }
    if !rendered {
        if let Some(mut gone) = slot.take() {
            gone.animations.cancel_all(now, timeline.sent);
            timeline.removed.extend(gone.animations.take_removed());
        }
        return base;
    }
    // A style from before it was removed (and inserted again) is no
    // before-change style: its transitions and CSS animations stop;
    // script's stay on it.
    if moved && let Some(entry) = slot.as_mut() {
        entry.animations.cancel_markup(now, timeline.sent);
        timeline.removed.extend(entry.animations.take_removed());
    }
    let effective_before_registry: Arc<PropertyRegistry> =
        match slot.as_ref().and_then(|entry| entry.base_registry.as_ref()) {
            Some(reg) => Arc::clone(reg),
            None => Arc::clone(before_registry),
        };
    let custom_env =
        (!effective_before_registry.is_empty() || !after_registry.is_empty()).then(|| {
            CustomTransitionEnv {
                before_registry: &effective_before_registry,
                after_registry,
                viewport: restyle.viewport(),
                system_colors: restyle.system_colors(),
            }
        });
    // The before-change style has its animations' values now (the style
    // stored may be an earlier frame's, or have one that ended since, or
    // keyframes script set since, computed here first): applied again to
    // the base style they were last applied to.
    if let Some(entry) = slot.as_mut() {
        let last = entry.base.clone();
        let last_gen = entry
            .base_registry
            .as_deref()
            .map_or(after_registry.generation(), PropertyRegistry::generation);
        for animation in entry.animations.animations_mut() {
            if animation.effect.needs_computing(&last, last_gen) {
                animation.effect = script_effect(&last, &animation.effect, restyle);
            }
        }
    }
    let resampled = slot
        .as_ref()
        .map(|entry| Arc::new(entry.animations.apply(now, &entry.base)));
    let old = if moved {
        None
    } else {
        resampled.as_ref().or(old)
    };
    let was_rendered = old.is_some_and(|old| old.display != Display::None);
    let registry_changed = effective_before_registry.generation() != after_registry.generation();
    // Transition-only fast path when no animations exist yet: evaluate
    // transitions directly on a stack `ElementAnimations` so elements whose
    // changed properties don't start any transition avoid constructing
    // `AnimatedStyle`, cloning `base`, or touching `CssAnimations`.
    if slot.is_none() && !may_animate(&base) {
        let Some(old) = old.filter(|_| was_rendered) else {
            return base;
        };
        if (Arc::ptr_eq(old, &base) && !registry_changed) || !may_transition(&base) {
            return base;
        }
        let mut animations = ElementAnimations::default();
        animations.style_change_with_registry(
            old,
            &base,
            now,
            timeline.order,
            timeline.sent,
            custom_env,
        );
        if animations.is_empty() {
            return base;
        }
        let mut style = if animations.is_running() {
            Arc::new(apply_with_recascade(&animations, now, &base, restyle))
        } else {
            base.clone()
        };
        let keyframe_units = animations.unit_flags();
        if !style.unit_flags.contains(keyframe_units) {
            let style_mut = Arc::make_mut(&mut style);
            style_mut.unit_flags = style_mut.unit_flags.union(keyframe_units);
        }
        *slot = Some(AnimatedStyle {
            animations,
            base,
            base_registry: Some(Arc::clone(after_registry)),
        });
        return style;
    }
    let entry = slot.get_or_insert_with(|| AnimatedStyle {
        animations: Default::default(),
        base: base.clone(),
        base_registry: Some(Arc::clone(after_registry)),
    });
    // Its CSS animations first: transitions start from and to styles with
    // their values.
    entry.animations.css_animations.style_change(
        &base,
        now,
        timeline.order,
        &mut |i, name, previous| effect(&base, i, name, previous, restyle, find, &[]),
        timeline.sent,
    );
    // Script's keyframes on it, computed for this style.
    for animation in entry.animations.animations_mut() {
        // Computed again if anything they depend on changed (the parent's
        // style, the root's font size, the viewport, or the property registry).
        if animation.effect.declared.is_some() {
            animation.effect = script_effect_with_custom(&base, &animation.effect, restyle, &[]);
        }
    }
    // Cross-animation keyframe `var()` convergence: if any animation
    // on this element has a keyframe referencing `var()` while another
    // animation animates a custom property, re-cascade the `var()`-bearing
    // keyframes against the other animations' sampled custom property values.
    if entry.animations.has_custom_properties()
        && entry.animations.animations().any(|a| a.effect.has_var())
    {
        recompute_cross_animation_var_keyframes(&mut entry.animations, &base, now, restyle);
    }
    // The after-change style has the CSS animations' and script's values
    // too (as the before-change one does): a property they animate on
    // both sides doesn't transition.
    let after = if entry.animations.css_animations.is_empty() && entry.animations.others.is_empty()
    {
        base.clone()
    } else {
        let css_custom = entry.animations.sample_css_animation_custom_properties(now);
        if css_custom.is_empty() {
            Arc::new(entry.animations.apply_css_animations(now, &base))
        } else {
            let recascaded = restyle.with_animated_overrides(None, &css_custom);
            Arc::new(entry.animations.apply_css_animations(now, &recascaded))
        }
    };
    if let Some(old) = old.filter(|_| was_rendered) {
        entry.animations.style_change_with_registry(
            old,
            &after,
            now,
            timeline.order,
            timeline.sent,
            custom_env,
        );
    }
    entry.base = base.clone();
    entry.base_registry = Some(Arc::clone(after_registry));
    // Script's apply too when they don't run: paused, or filling.
    let mut style = if entry.animations.is_running()
        || !entry.animations.css_animations.is_empty()
        || !entry.animations.others.is_empty()
    {
        Arc::new(apply_with_recascade(&entry.animations, now, &base, restyle))
    } else {
        base.clone()
    };
    // A new viewport, font load, or root font change styles it again for its
    // keyframes' and transitions' environment-dependent units.
    let keyframe_units = entry.animations.unit_flags();
    if !style.unit_flags.contains(keyframe_units) {
        let style_mut = Arc::make_mut(&mut style);
        style_mut.unit_flags = style_mut.unit_flags.union(keyframe_units);
    }
    // Those style canceled stay on it: script may still play them.
    entry.animations.keep_canceled();
    if entry.animations.is_empty() {
        *slot = None;
    }
    style
}

/// Applies `animations` to `base` at `now`, re-cascading through `restyle`
/// whenever `font-size` or any custom property is animated so `em`s and `var()`
/// references on the element follow the frame's interpolated values.
fn apply_with_recascade(
    animations: &ElementAnimations,
    now: f64,
    base: &ComputedStyle,
    restyle: &dyn Restyle,
) -> ComputedStyle {
    let mut style = animations.apply(now, base);
    let animated_font_size = (animations.animates(LonghandId::FontSize)
        && style.font.size != base.font.size)
        .then_some(style.font.size);
    let animated_custom = if animations.has_custom_properties() {
        animations.sample_custom_properties(now)
    } else {
        Vec::new()
    };
    if animated_font_size.is_some() || !animated_custom.is_empty() {
        let recascaded = restyle.with_animated_overrides(animated_font_size, &animated_custom);
        style = animations.apply(now, &recascaded);
    }
    style
}

/// Re-cascades any `var()`-bearing keyframe effects against the sampled custom
/// properties of all *other* animations on the same element.
fn recompute_cross_animation_var_keyframes(
    animations: &mut ElementAnimations,
    base: &Arc<ComputedStyle>,
    now: f64,
    restyle: &dyn Restyle,
) {
    // Collect `(id, is_css_or_script)` of animations with `has_var()`.
    let var_ids: Vec<u64> = animations
        .animations()
        .filter(|a| a.effect.has_var())
        .map(|a| a.id)
        .collect();
    if var_ids.is_empty() {
        return;
    }
    let mut updates: Vec<(u64, Arc<KeyframeEffect>)> = Vec::new();
    for target_id in var_ids {
        // Sample custom properties from all other active animations on this
        // element (excluding `target_id` itself).
        let mut custom_overrides: Vec<AnimatedCustomProperty> = Vec::new();
        for other in &animations.css_animations.animations {
            if other.id != target_id && other.effect.has_custom_properties() {
                sample_one_animation_custom(other, now, false, &mut custom_overrides);
            }
        }
        let mut others: Vec<&Animation> = animations.others.iter().collect();
        if others.len() > 1 {
            others.sort_by_key(|a| a.global_order);
        }
        for other in others {
            if other.id != target_id && other.effect.has_custom_properties() {
                sample_one_animation_custom(other, now, false, &mut custom_overrides);
            }
        }
        for other in &animations.transitions {
            if other.id != target_id && other.effect.has_custom_properties() {
                sample_one_animation_custom(other, now, true, &mut custom_overrides);
            }
        }
        if custom_overrides.is_empty() {
            continue;
        }
        let Some(target) = animations.animations().find(|a| a.id == target_id) else {
            continue;
        };
        let Some(source) = target.effect.source.as_ref() else {
            continue;
        };
        let easing = match &target.owner {
            animation::Owner::CssAnimation(owner) => base
                .rare
                .animations
                .name
                .iter()
                .position(|n| matches!(n, AnimationName::Name(s) if *s == owner.name))
                .map(|i| base.rare.animations.timing(i).timing_function.clone())
                .unwrap_or(EasingFunction::Linear),
            _ => EasingFunction::Linear,
        };
        let recomputed = computed_effect(
            base,
            source.input.clone(),
            &easing,
            None,
            restyle,
            &custom_overrides,
        );
        updates.push((target_id, recomputed));
    }
    for (id, effect) in updates {
        if let Some(anim) = animations.animation_mut(id) {
            anim.effect = effect;
        }
    }
}

fn sample_one_animation_custom(
    animation: &Animation,
    now: f64,
    is_transition: bool,
    out: &mut Vec<AnimatedCustomProperty>,
) {
    let mut single = ElementAnimations::default();
    if is_transition {
        single.transitions.push(animation.clone());
    } else {
        single.others.push(animation.clone());
    }
    for entry in single.sample_custom_properties(now) {
        if let Some(existing) = out.iter_mut().find(|e| e.name == entry.name) {
            *existing = entry;
        } else {
            out.push(entry);
        }
    }
}

/// Whether an element's animations need the cascade, not only its base
/// style: its own (`own`) animate an inherited property (its
/// descendants, pseudo-elements too, inherit the values), `font-size`
/// (its `em`s follow), or any custom property (`var()` on the element and
/// inherited descendants follow), or script's keyframes on it or on a
/// pseudo-element of it (`all`, each target's animations and base style,
/// its own among them) aren't computed for its style or active
/// `PropertyRegistry` yet.
pub fn needs_cascade<'a>(
    own: Option<&ElementAnimations>,
    all: impl IntoIterator<Item = (&'a ElementAnimations, &'a Arc<ComputedStyle>)>,
    property_registry_generation: u64,
) -> bool {
    let needs_restyle = own.is_some_and(|animations| {
        animations.has_custom_properties()
            || animations.properties().any(|prop| {
                matches!(
                    prop,
                    PropertyName::Longhand(id)
                        if id == LonghandId::FontSize || id.is_inherited()
                )
            })
    });
    needs_restyle
        || all.into_iter().any(|(animations, base)| {
            animations.animations().any(|animation| {
                animation
                    .effect
                    .needs_computing(base, property_registry_generation)
            })
        })
}

/// Whether an element (`own`, its animations) has any (CSS animations,
/// transitions or script's): their keyframes may take its parent's values
/// explicitly (`margin-left: inherit`), and they are kept across its
/// restyles, so its parent's other values changing styles it again (with
/// `ComputedStyle::explicit_inheritance`).
pub fn animated(own: Option<&ElementAnimations>) -> bool {
    own.is_some_and(|animations| animations.animations().next().is_some())
}

/// The keyframes of the `@keyframes` the `i`th name of `base`'s
/// `animation-name` (`name`) finds, cascaded on the target (`restyle`):
/// `previous`, the animation's keyframes so far, if they were computed
/// from the same rule, base style, parent style, root font size and
/// viewport; `None` without such a rule.
fn effect(
    base: &Arc<ComputedStyle>,
    i: usize,
    name: &str,
    previous: Option<&Arc<KeyframeEffect>>,
    restyle: &dyn Restyle,
    find: &FindKeyframes<'_>,
    custom_overrides: &[AnimatedCustomProperty],
) -> Option<Arc<KeyframeEffect>> {
    let rule = find(name)?;
    let easing = base.rare.animations.timing(i).timing_function.clone();
    Some(computed_effect(
        base,
        KeyframesInput::Rule(rule),
        &easing,
        previous,
        restyle,
        custom_overrides,
    ))
}

/// Script's keyframes (`previous` has them) cascaded on the target, as a
/// CSS animation's are: `previous` itself if they were computed for the
/// same styles.
pub fn script_effect(
    base: &Arc<ComputedStyle>,
    previous: &Arc<KeyframeEffect>,
    restyle: &dyn Restyle,
) -> Arc<KeyframeEffect> {
    script_effect_with_custom(base, previous, restyle, &[])
}

fn script_effect_with_custom(
    base: &Arc<ComputedStyle>,
    previous: &Arc<KeyframeEffect>,
    restyle: &dyn Restyle,
    custom_overrides: &[AnimatedCustomProperty],
) -> Arc<KeyframeEffect> {
    let declared = previous
        .declared
        .clone()
        .expect("only script's effects are computed so");
    computed_effect(
        base,
        KeyframesInput::Declared(declared),
        &EasingFunction::Linear,
        Some(previous),
        restyle,
        custom_overrides,
    )
}

fn block_has_var(block: &CssPropertyValueSet) -> bool {
    block.has_unparsed()
        || block
            .custom_declarations(false)
            .any(|(_, value)| css::variables::has_substitution(value))
}

fn extract_custom_keyframe_values(
    block: &CssPropertyValueSet,
    style: &ComputedStyle,
    registry: Option<&PropertyRegistry>,
    viewport: (f32, f32),
    system_colors: &css::SystemColors,
) -> Vec<(Arc<str>, bool, Option<VariableValue>)> {
    if !block.has_custom(false) {
        return Vec::new();
    }
    let mut out: Vec<(Arc<str>, bool, Option<VariableValue>)> = Vec::new();
    for (name, _) in block.custom_declarations(false) {
        if out.iter().any(|(seen, _, _)| seen == name) {
            continue;
        }
        let (inherits, value) =
            resolve_custom_in_style(name, style, registry, viewport, system_colors);
        out.push((Arc::clone(name), inherits, value));
    }
    out
}

fn resolve_custom_in_style(
    name: &str,
    style: &ComputedStyle,
    registry: Option<&PropertyRegistry>,
    viewport: (f32, f32),
    system_colors: &css::SystemColors,
) -> (bool, Option<VariableValue>) {
    match registry {
        Some(reg_map) if !reg_map.is_empty() => {
            let inherits = reg_map.get(name).is_none_or(|r| r.inherits);
            let value = reg_map.effective_value_for_style(name, style, viewport, system_colors);
            (inherits, value)
        }
        _ => (true, style.variables.get_value(name).cloned()),
    }
}

/// The keyframes of `input` cascaded on the target (`restyle`), each one's
/// easing `easing` unless it gives its own: `previous` if it was computed
/// from the same input, base style, parent style, root font size,
/// viewport, and property registry generation.
fn computed_effect(
    base: &Arc<ComputedStyle>,
    input: KeyframesInput,
    easing: &EasingFunction,
    previous: Option<&Arc<KeyframeEffect>>,
    restyle: &dyn Restyle,
    custom_overrides: &[AnimatedCustomProperty],
) -> Arc<KeyframeEffect> {
    let (root_font, font_generation, viewport, container_sizes) = (
        restyle.root_font(),
        restyle.font_generation(),
        restyle.viewport(),
        restyle.container_sizes(),
    );
    let registry = restyle.property_registry();
    let property_registry_generation = registry.map_or(0, PropertyRegistry::generation);
    let system_colors = restyle.system_colors();
    if custom_overrides.is_empty()
        && let Some(previous) = previous
        && previous.source.as_ref().is_some_and(|source| {
            source.is(
                &input,
                base,
                restyle.parent(),
                root_font,
                font_generation,
                viewport,
                container_sizes,
                property_registry_generation,
            )
        })
    {
        return previous.clone();
    }
    let mut keyframes = Vec::new();
    let mut has_var = false;
    match &input {
        KeyframesInput::Rule(rule) => {
            for keyframe in rule.keyframes() {
                has_var |= block_has_var(&keyframe.block);
                let style =
                    Arc::new(restyle.with_keyframe_and_custom(&keyframe.block, custom_overrides));
                let properties: Vec<LonghandId> =
                    keyframe.block.declarations(false).map(|d| d.id).collect();
                let custom_properties = extract_custom_keyframe_values(
                    &keyframe.block,
                    &style,
                    registry,
                    viewport,
                    system_colors,
                );
                let easing = properties
                    .contains(&LonghandId::AnimationTimingFunction)
                    .then(|| style.rare.animations.timing_function[0].clone());
                for offset in &keyframe.offsets {
                    keyframes.push(Keyframe {
                        offset: f64::from(*offset),
                        style: style.clone(),
                        properties: properties.clone(),
                        custom_properties: custom_properties.clone(),
                        easing: easing.clone(),
                    });
                }
            }
        }
        // Each keyframe's own easing; where none is written, linear.
        KeyframesInput::Declared(declared) => {
            for (keyframe, offset) in declared.keyframes.iter().zip(declared.computed_offsets()) {
                has_var |= block_has_var(&keyframe.block);
                let style =
                    Arc::new(restyle.with_keyframe_and_custom(&keyframe.block, custom_overrides));
                let custom_properties = extract_custom_keyframe_values(
                    &keyframe.block,
                    &style,
                    registry,
                    viewport,
                    system_colors,
                );
                keyframes.push(Keyframe {
                    offset,
                    style,
                    properties: keyframe.block.declarations(false).map(|d| d.id).collect(),
                    custom_properties,
                    easing: Some(keyframe.easing.clone()),
                });
            }
        }
    }
    let source = KeyframeSource {
        input,
        base: base.clone(),
        parent: Arc::new(restyle.parent().clone()),
        root_font,
        font_generation,
        viewport,
        container_sizes,
        property_registry_generation,
        has_var,
    };
    Arc::new(KeyframeEffect::new(source, &keyframes, easing, |name| {
        resolve_custom_in_style(name, base, registry, viewport, system_colors)
    }))
}

/// Whether a style's `animation-name` names something.
#[inline]
fn may_animate(style: &ComputedStyle) -> bool {
    style
        .rare
        .animations
        .name
        .iter()
        .any(|name| matches!(name, AnimationName::Name(_)))
}

/// Whether a style's `transition` could start one: some entry with time
/// (a duration or a delay above 0) for some property.
#[inline]
fn may_transition(style: &ComputedStyle) -> bool {
    let transitions = &style.transitions;
    (transitions.duration.iter().any(|d| *d > 0.0) || transitions.delay.iter().any(|d| *d > 0.0))
        && !matches!(
            &*transitions.property,
            [computed_style::TransitionProperty::None]
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use computed_style::TransitionProperty;

    struct DummyRestyle(ComputedStyle);
    impl Restyle for DummyRestyle {
        fn with_font_size(&self, _: f32) -> ComputedStyle {
            self.0.clone()
        }
        fn with_keyframe(&self, _: &CssPropertyValueSet) -> ComputedStyle {
            self.0.clone()
        }
        fn parent(&self) -> &ComputedStyle {
            &self.0
        }
        fn root_font(&self) -> css::RootFontMetrics {
            css::RootFontMetrics::INITIAL_FALLBACK
        }
        fn font_generation(&self) -> (u64, u64) {
            (0, 0)
        }
        fn viewport(&self) -> (f32, f32) {
            (800.0, 600.0)
        }
    }

    fn with_transition_all(opacity: f32, duration: f32, delay: f32) -> Arc<ComputedStyle> {
        let mut s = ComputedStyle::initial();
        s.opacity = opacity;
        let t = s.transitions_mut();
        t.property = Arc::new([TransitionProperty::All]);
        t.duration = Arc::new([duration]);
        t.delay = Arc::new([delay]);
        Arc::new(s)
    }

    #[test]
    fn may_start_change_guards_every_non_starting_condition() {
        let base = with_transition_all(1.0, 1.0, 0.0);
        let changed = with_transition_all(0.5, 1.0, 0.0);
        let equal_clone = Arc::new((*base).clone());

        // Not rendered -> false even with animation-name.
        let mut animated = (*base).clone();
        animated.rare_mut().animations.name = Arc::new([AnimationName::Name("fade".into())]);
        let animated = Arc::new(animated);
        assert!(!may_start_change(
            Some(&base),
            &animated,
            false,
            false,
            false,
            false
        ));
        // Rendered + animation-name -> true even when new or moved.
        assert!(may_start_change(None, &animated, true, false, false, false));
        assert!(may_start_change(
            Some(&base),
            &animated,
            true,
            true,
            false,
            false
        ));

        // Transitions: never on new element, moved element, display: none old,
        // pointer-equal style, value-equal style, or zero duration/delay.
        assert!(!may_start_change(None, &changed, true, false, false, false));
        assert!(!may_start_change(
            Some(&base),
            &changed,
            true,
            true,
            false,
            false
        ));
        let mut hidden = (*base).clone();
        hidden.display = Display::None;
        let hidden = Arc::new(hidden);
        assert!(!may_start_change(
            Some(&hidden),
            &changed,
            true,
            false,
            false,
            false
        ));
        assert!(!may_start_change(
            Some(&base),
            &base,
            true,
            false,
            false,
            false
        ));
        assert!(!may_start_change(
            Some(&base),
            &equal_clone,
            true,
            false,
            false,
            false
        ));
        // Registry change with unchanged style still checks transitions (initial-value change).
        assert!(may_start_change(
            Some(&base),
            &base,
            true,
            false,
            true,
            true
        ));

        let zero = with_transition_all(0.5, 0.0, 0.0);
        assert!(!may_start_change(
            Some(&base),
            &zero,
            true,
            false,
            false,
            false
        ));
        let delayed = with_transition_all(0.5, 0.0, 0.5);
        assert!(may_start_change(
            Some(&base),
            &delayed,
            true,
            false,
            false,
            false
        ));
        let mut prop_none = (*changed).clone();
        prop_none.transitions_mut().property = Arc::new([TransitionProperty::None]);
        assert!(!may_start_change(
            Some(&base),
            &Arc::new(prop_none),
            true,
            false,
            false,
            false
        ));

        // Actual transition candidate -> true.
        assert!(may_start_change(
            Some(&base),
            &changed,
            true,
            false,
            false,
            false
        ));

        // Unregistered custom-property-only diff cannot transition when registry is empty,
        // but must check transitions when registered custom properties exist.
        let mut var_changed = (*base).clone();
        var_changed
            .variables
            .set("--theme".into(), Some("dark".into()));
        let var_changed = Arc::new(var_changed);
        assert!(!may_start_change(
            Some(&base),
            &var_changed,
            true,
            false,
            false,
            false
        ));
        assert!(may_start_change(
            Some(&base),
            &var_changed,
            true,
            false,
            false,
            true
        ));
    }

    #[test]
    fn style_change_returns_early_without_allocating_slot_on_unchanged_transition_all() {
        let old = with_transition_all(1.0, 1.0, 0.0);
        let same_value = Arc::new((*old).clone());
        let restyle = DummyRestyle(ComputedStyle::initial());
        let find = |_: &str| None;
        let empty_reg = PropertyRegistry::empty();
        let mut slot = None;
        let mut order = 0;
        let mut sent = Vec::new();
        let mut removed = Vec::new();
        let out = style_change(
            &mut slot,
            StyleChange {
                old: Some(&old),
                base: same_value.clone(),
                rendered: true,
                moved: false,
                restyle: &restyle,
                find: &find,
                before_registry: &empty_reg,
                after_registry: &empty_reg,
            },
            &mut Timeline {
                now: 0.0,
                order: &mut order,
                sent: &mut sent,
                removed: &mut removed,
            },
        );
        assert!(Arc::ptr_eq(&out, &same_value));
        assert!(slot.is_none());
        assert_eq!(order, 0);
        assert!(sent.is_empty() && removed.is_empty());
    }

    #[test]
    fn may_start_change_ignores_transition_property_only_diff() {
        let mut old = ComputedStyle::initial();
        old.transitions_mut().duration = Arc::new([0.0]);
        let old = Arc::new(old);
        let changed_timing = with_transition_all(1.0, 0.5, 0.0);
        assert!(!may_start_change(
            Some(&old),
            &changed_timing,
            true,
            false,
            false,
            false
        ));
    }

    #[test]
    fn style_change_transition_only_fast_path_skips_slot_when_unmatched_and_handles_font_size() {
        use std::cell::Cell;

        struct CountingRestyle {
            base: ComputedStyle,
            font_size_calls: Cell<usize>,
        }
        impl Restyle for CountingRestyle {
            fn with_font_size(&self, font_size: f32) -> ComputedStyle {
                self.font_size_calls
                    .set(self.font_size_calls.get().saturating_add(1));
                let mut s = self.base.clone();
                s.font_mut().size = font_size;
                s
            }
            fn with_keyframe(&self, _: &CssPropertyValueSet) -> ComputedStyle {
                self.base.clone()
            }
            fn parent(&self) -> &ComputedStyle {
                &self.base
            }
            fn root_font(&self) -> css::RootFontMetrics {
                css::RootFontMetrics::INITIAL_FALLBACK
            }
            fn font_generation(&self) -> (u64, u64) {
                (0, 0)
            }
            fn viewport(&self) -> (f32, f32) {
                (800.0, 600.0)
            }
        }

        // Unmatched property change (`opacity` changed while transition watches `color`):
        // fast path starts nothing, leaves `slot == None`, and returns `base` unchanged.
        let mut old = ComputedStyle::initial();
        old.transitions_mut().property = Arc::new([TransitionProperty::Name("color".into())]);
        old.transitions_mut().duration = Arc::new([0.2]);
        let mut base = old.clone();
        base.opacity = 0.5;
        let (old, base) = (Arc::new(old), Arc::new(base));
        let restyle = CountingRestyle {
            base: ComputedStyle::initial(),
            font_size_calls: Cell::new(0),
        };
        let find = |_: &str| None;
        let empty_reg = PropertyRegistry::empty();
        let mut slot = None;
        let mut order = 0;
        let mut sent = Vec::new();
        let mut removed = Vec::new();
        let out = style_change(
            &mut slot,
            StyleChange {
                old: Some(&old),
                base: base.clone(),
                rendered: true,
                moved: false,
                restyle: &restyle,
                find: &find,
                before_registry: &empty_reg,
                after_registry: &empty_reg,
            },
            &mut Timeline {
                now: 0.0,
                order: &mut order,
                sent: &mut sent,
                removed: &mut removed,
            },
        );
        assert!(Arc::ptr_eq(&out, &base));
        assert!(slot.is_none());
        assert_eq!(order, 0);

        // Matched `font-size` transition populates `slot` and re-cascades via `with_font_size`.
        let mut fs_old = ComputedStyle::initial();
        fs_old.font_mut().size = 16.0;
        fs_old.transitions_mut().property =
            Arc::new([TransitionProperty::Name("font-size".into())]);
        fs_old.transitions_mut().duration = Arc::new([1.0]);
        let mut fs_base = fs_old.clone();
        fs_base.font_mut().size = 32.0;
        let (fs_old, fs_base) = (Arc::new(fs_old), Arc::new(fs_base));
        let out = style_change(
            &mut slot,
            StyleChange {
                old: Some(&fs_old),
                base: fs_base,
                rendered: true,
                moved: false,
                restyle: &restyle,
                find: &find,
                before_registry: &empty_reg,
                after_registry: &empty_reg,
            },
            &mut Timeline {
                now: 0.0,
                order: &mut order,
                sent: &mut sent,
                removed: &mut removed,
            },
        );
        assert!(slot.is_some());
        assert_eq!(out.font.size, 16.0);
        assert_eq!(restyle.font_size_calls.get(), 1);
    }
}
