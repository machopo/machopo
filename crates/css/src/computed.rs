//! Computed values as Chrome writes them (Blink's
//! `CSSProperty::CSSValueFromComputedStyle` with `CSSValue::CssText`):
//! what `getComputedStyle` reads of a `ComputedStyle`. A property added
//! to the supported set adds its computed value here, next to its
//! declared value in `serialize.rs`.
//!
//! The values that depend on the box (`width`'s used size, say) are the
//! caller's: this takes only the style, and writes the computed value.

use computed_style::{
    ComputedColor, ComputedStyle, LengthPercentage, LengthPercentageOrAuto, MaxSize, Overflow,
    Size, StyleColor, SvgPaint, SvgPaintFallback, TransformOperation,
};
use gfx::SizeF;

use crate::animation::{
    animation_name_to_css, easing_to_css, fill_mode_name, iteration_count_to_css, play_state_name,
    playback_direction_name, seconds_to_css, transition_behavior_name, transition_property_to_css,
};
use crate::background::{
    attachments_to_css, boxes_to_css, clips_to_css, image_to_css, images_to_css,
    position_components_to_css, repeats_to_css, sizes_to_css,
};
use crate::content::content_to_css;
use crate::font::font_family_to_css;
use crate::grid::{
    auto_flow_to_css, grid_line_to_css, template_areas_to_css, track_list_to_css,
    track_sizes_to_css,
};
use crate::properties::{LonghandId, Shorthand};
use crate::property_registry::{PropertyRegistry, resolve_computed_custom_value_css};
use crate::property_set::{CssPropertyValueSet, is_custom_property_name};
use crate::serialize::{
    border_collapse_name, border_style_name, box_sizing_name, caption_side_name, clear_name,
    color_scheme_to_css, content_alignment_to_css, counter_changes, counter_reset, direction_name,
    display_name, empty_cells_name, fill_rule_name, flex_direction_name, flex_wrap_name,
    float_name, font_smoothing_name, font_style_name, forced_color_adjust_name, hyphens_name,
    image_rendering_name, item_alignment_to_css, list_style_position_name, list_style_type,
    outline_style_name, overflow_anchor_name, overflow_clip_margin_to_css, overflow_wrap_name,
    overscroll_behavior_name, percent_to_css, pointer_events_name, position_name,
    print_color_adjust_name, resize_name, scroll_behavior_name, scrollbar_gutter_name,
    scrollbar_width_name, stroke_linecap_name, stroke_linejoin_name, table_layout_name,
    text_align_name, text_decoration_line_to_css, text_overflow_name, text_rendering_name,
    text_transform_name, text_wrap_mode_name, touch_action_to_css, unicode_bidi_name,
    user_modify_name, user_select_name, vertical_align_name, visibility_name,
    white_space_collapse_name, word_break_name,
};
use crate::svg::{d_to_css, url_to_css};
use crate::values::write_number;

/// The longhands `getComputedStyle` lists, in name order, the prefixed
/// ones (`-webkit-`) last: what its `length` and `item()` go by (Blink's
/// `ComputableProperties`, which it keeps so). Shorthands aren't listed,
/// as Blink doesn't list them, though they are readable.
pub fn computable_properties() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = LonghandId::ALL.iter().map(|id| id.name()).collect();
    names.sort_unstable_by_key(|name| (name.starts_with('-'), *name));
    names
}

/// The custom properties `style` has, in no particular order: Chrome lists
/// them after the longhands (`CSSEnumeratedCustomProperties`), the ones
/// invalid at computed-value time too.
pub fn custom_property_names(style: &ComputedStyle) -> Vec<String> {
    style
        .variables
        .entries()
        .into_iter()
        .map(|(name, _)| name.to_string())
        .collect()
}

/// Custom properties enumerated by `getComputedStyle()` for `style` under
/// `registry`: inherited variables, non-inherited variables with a value, and
/// registered properties with a non-guaranteed-invalid initial value (not
/// overridden by an explicit guaranteed-invalid value on `style`).
pub fn custom_property_names_with_registry(
    style: &ComputedStyle,
    registry: &PropertyRegistry,
) -> Vec<String> {
    if registry.is_empty() && style.non_inherited_variables().is_empty() {
        return custom_property_names(style);
    }
    let mut seen: rustc_hash::FxHashSet<&str> = rustc_hash::FxHashSet::default();
    let mut names = Vec::new();
    for (name, value) in style.variables.value_entries() {
        let reg = registry.get(name);
        // A registered universal (`*`) or non-universal property explicitly
        // marked guaranteed-invalid (`None`) on `style` has no active value.
        if reg.is_some() && value.is_none() {
            seen.insert(name);
            continue;
        }
        if seen.insert(name) {
            names.push(name.to_string());
        }
    }
    for (name, value) in style.non_inherited_variables().value_entries() {
        if value.is_some() && seen.insert(name) {
            names.push(name.to_string());
        } else {
            seen.insert(name);
        }
    }
    for (name, reg) in registry.iter() {
        if reg.has_initial_value() && seen.insert(name) {
            names.push(name.to_string());
        }
    }
    names
}

/// Whether a property's resolved value is the used value, so reading it
/// needs the box laid out (Blink's `CSSProperty::IsLayoutDependent`).
pub fn is_layout_dependent(property: &str) -> bool {
    matches!(
        LonghandId::from_name(property).map(LonghandId::physical),
        Some(
            LonghandId::Top
                | LonghandId::Right
                | LonghandId::Bottom
                | LonghandId::Left
                | LonghandId::Width
                | LonghandId::Height
                | LonghandId::MarginTop
                | LonghandId::MarginRight
                | LonghandId::MarginBottom
                | LonghandId::MarginLeft
                | LonghandId::PaddingTop
                | LonghandId::PaddingRight
                | LonghandId::PaddingBottom
                | LonghandId::PaddingLeft
                | LonghandId::Transform
                | LonghandId::TransformOrigin
                | LonghandId::PerspectiveOrigin
        )
    )
}

/// The physical longhand's name for a flow-relative one on an element of
/// `style` (`margin-left` for `margin-inline-start` in `ltr`), whose
/// resolved value is that one's (Blink's `CSSProperty::
/// ResolveDirectionAwareProperty`); `None` for any other name.
pub fn physical_property(property: &str, style: &ComputedStyle) -> Option<&'static str> {
    let id = LonghandId::from_name(property)?;
    let physical = id.physical_for(style.writing_direction());
    (physical != id).then(|| physical.name())
}

/// `transform`'s resolved value: its functions as one matrix, the
/// percentages against `size`, the element's border box, as Chrome writes
/// it (Blink's `ComputedStyleUtils::ComputedTransform`, which excludes
/// `translate`/`scale`/`rotate` and `transform-origin`). `none` for an
/// element with no transform; `matrix(...)` when 2D, `matrix3d(...)` when 3D.
pub fn resolved_transform(style: &ComputedStyle, size: SizeF) -> String {
    if style.effects.transform.is_empty() {
        return "none".to_owned();
    }
    let mut out = String::new();
    write_matrix(&style.transform_property_matrix(size), &mut out);
    out
}

fn write_matrix(matrix: &gfx::Transform, dest: &mut String) {
    if matrix.is_2d() {
        dest.push_str("matrix(");
        for (i, value) in matrix.to_2d_f64().into_iter().enumerate() {
            if i > 0 {
                dest.push_str(", ");
            }
            write_number(dest, value);
        }
        dest.push(')');
    } else {
        dest.push_str("matrix3d(");
        for (i, value) in matrix.0.iter().copied().enumerate() {
            if i > 0 {
                dest.push_str(", ");
            }
            write_number(dest, value);
        }
        dest.push(')');
    }
}

/// `perspective-origin`'s resolved value: the vanishing point in px against
/// `border_box` (`ComputedStyleUtils::ValueForPerspectiveOrigin`).
pub fn resolved_perspective_origin(style: &ComputedStyle, border_box: SizeF) -> String {
    let origin = &style.rare.perspective_origin;
    let mut out = String::new();
    write_number(&mut out, origin.x.resolve(border_box.width).into());
    out.push_str("px ");
    write_number(&mut out, origin.y.resolve(border_box.height).into());
    out.push_str("px");
    out
}

/// `transform-origin`'s resolved value: the point in px, its percentages
/// of `reference`, the reference box's size (Blink's
/// `ComputedStyleUtils::ValueForTransformOrigin`), and the depth if it
/// isn't 0.
pub fn resolved_transform_origin(style: &ComputedStyle, reference: SizeF) -> String {
    let origin = &style.effects.transform_origin;
    let mut out = String::new();
    for (i, value) in [
        origin.x.resolve(reference.width),
        origin.y.resolve(reference.height),
        origin.z,
    ]
    .into_iter()
    .enumerate()
    {
        if i == 2 && value == 0.0 {
            break;
        }
        if i > 0 {
            out.push(' ');
        }
        write_number(&mut out, value.into());
        out.push_str("px");
    }
    out
}

/// `property`'s computed value in `style`, as Chrome writes it; `None` if
/// it isn't a longhand we support or a custom property. A custom property
/// with no value (not set, or invalid at computed-value time) is the
/// empty string. The caller substitutes the used value for the properties
/// whose resolved value is one (`width` and its kin), and assembles the
/// shorthands ([`shorthand_longhands`] and [`shorthand_value`]).
pub fn computed_value(style: &ComputedStyle, property: &str) -> Option<String> {
    if is_custom_property_name(property) {
        return Some(
            style
                .variables
                .get(property)
                .map_or_else(String::new, |value| value.to_string()),
        );
    }
    let id = LonghandId::from_name(property)?;
    let mut out = String::new();
    longhand_to_css(style, id, &mut out);
    Some(out)
}

/// `property`'s computed/resolved value in `style` under `registry`, resolving
/// non-inherited registered properties, initial values (including viewport
/// units and `light-dark()`), and `<color>` / gradient `currentcolor` against
/// `style.color`.
pub fn computed_value_with_registry(
    style: &ComputedStyle,
    property: &str,
    registry: &PropertyRegistry,
    viewport: SizeF,
    system_colors: &gfx::SystemColors,
) -> Option<String> {
    if is_custom_property_name(property) {
        let reg = registry.get(property);
        let inherits = reg.is_none_or(|r| r.inherits);
        return Some(match style.get_custom_property_state(property, inherits) {
            Some(Some(val)) => resolve_computed_custom_value_css(val, style),
            Some(None) => String::new(),
            None => registry
                .initial_css_for_style(property, style, viewport, system_colors)
                .unwrap_or_default(),
        });
    }
    computed_value(style, property)
}

/// The computed value of the shorthand `property` that Chrome writes from
/// the style itself, not its longhands' resolved values (Blink's
/// `CSSValueFromComputedStyleInternal` of the shorthand): `text-
/// decoration`, its values that aren't initial (the color left out while
/// it is `currentcolor`, which its resolved value doesn't tell), else
/// `none`. `None` for the other shorthands.
pub fn shorthand_from_style(style: &ComputedStyle, property: &str) -> Option<String> {
    if Shorthand::from_name(property)? != Shorthand::TextDecoration {
        return None;
    }
    let mut parts = Vec::new();
    let mut part = |write: &dyn Fn(&mut String)| {
        let mut text = String::new();
        write(&mut text);
        parts.push(text);
    };
    if !style.text_decoration_line.is_none() {
        part(&|dest| text_decoration_line_to_css(style.text_decoration_line, dest));
    }
    let rare = &style.rare;
    if rare.text_decoration_thickness != computed_style::TextDecorationThickness::Auto {
        part(&|dest| {
            crate::text_decor::computed_thickness_to_css(&rare.text_decoration_thickness, dest)
        });
    }
    if rare.text_decoration_style != computed_style::TextDecorationStyle::Solid {
        part(&|dest| {
            dest.push_str(crate::text_decor::text_decoration_style_name(
                rare.text_decoration_style,
            ))
        });
    }
    if rare.text_decoration_color != StyleColor::CurrentColor {
        part(&|dest| style_color_to_css(style, &rare.text_decoration_color, dest));
    }
    if parts.is_empty() {
        parts.push("none".to_owned());
    }
    Some(parts.join(" "))
}

/// The longhands `property`, a shorthand, sets; `None` if it isn't a
/// shorthand we support. `getComputedStyle` reads a shorthand by resolving
/// each of these and writing them back with [`shorthand_value`], as Blink
/// does (`StylePropertySerializer` over the computed style).
pub fn shorthand_longhands(property: &str) -> Option<Vec<&'static str>> {
    let shorthand = Shorthand::from_name(property)?;
    // `getComputedStyle(el).getPropertyValue("all")` is always the empty string.
    if shorthand == Shorthand::All {
        return None;
    }
    Some(
        shorthand
            .longhands()
            .into_iter()
            .map(LonghandId::name)
            .collect(),
    )
}

/// The shorthand `property` written from `values`, its longhands' values
/// by name (the serialization of a declaration block, through one):
/// `None` if they can't be written as it, which is what a shorthand of
/// Chrome's that also sets longhands machopo hasn't (`text-decoration`) always
/// comes to. `background` is written as Chrome's
/// resolved value is, every value of every layer, and `mask` with a layer
/// for each image; `border` from its
/// sides, `border-image` as Chrome writes it.
pub fn shorthand_value(property: &str, values: &[(&str, String)]) -> Option<String> {
    if Shorthand::from_name(property) == Some(Shorthand::All) {
        return None;
    }
    let mut block = CssPropertyValueSet::default();
    for (name, value) in values {
        // Chrome's `font` leaves out the weight while it is 400, as it
        // does `normal`.
        let value = if *name == "font-weight" && value == "400" {
            "normal"
        } else {
            value
        };
        block.set_property(name, value, "");
    }
    match Shorthand::from_name(property) {
        Some(Shorthand::Background) => return block.background_computed_text(),
        Some(Shorthand::Mask) => return block.mask_computed_text(),
        // Chrome's `text-wrap` also has `text-wrap-style`, left out of the
        // value while it is `auto`: the mode alone is what it writes.
        Some(Shorthand::TextWrap) => return values.first().map(|(_, value)| value.clone()),
        // Chrome writes `border` from the sides alone, whatever the
        // `border-image` (Blink's `Border::CSSValueFromComputedStyle`).
        Some(Shorthand::Border) => {
            for (name, value) in crate::properties::BORDER_IMAGE
                .iter()
                .zip(crate::border_image::initial_values())
            {
                let mut text = String::new();
                crate::serialize::value_to_css(&value, &mut text);
                block.set_property(name.name(), &text, "");
            }
        }
        // `none` without an image, else every value (Blink's
        // `ValueForNinePieceImage`).
        Some(Shorthand::BorderImage) => {
            let [source, slice, width, outset, repeat] = values else {
                return None;
            };
            return Some(if source.1 == "none" {
                "none".to_owned()
            } else {
                format!(
                    "{} {} / {} / {} {}",
                    source.1, slice.1, width.1, outset.1, repeat.1
                )
            });
        }
        _ => {}
    }
    let text = block.property_value(property);
    (!text.is_empty()).then_some(text)
}

/// `length`, as a computed length or percentage is written: `10px`, `50%`.
pub(crate) fn length_percentage(value: &LengthPercentage, dest: &mut String) {
    match value {
        LengthPercentage::Px(px) => px_to_css(*px, dest),
        LengthPercentage::Percent(percent) => {
            write_number(dest, (*percent).into());
            dest.push('%');
        }
        LengthPercentage::Calc { px, percent, .. } => {
            crate::calc::write_computed(*px, *percent, dest);
        }
        LengthPercentage::Expr(expr) => {
            crate::calc::write_computed_expr(expr, dest);
        }
    }
}

/// A number as CSS writes it (no trailing zeros), for a caller that
/// writes a used value of its own (`dom_api`'s resolved values).
pub fn write_css_number(value: f64) -> String {
    let mut out = String::new();
    write_number(&mut out, value);
    out
}

pub(crate) fn px_to_css(px: f32, dest: &mut String) {
    write_number(dest, px.into());
    dest.push_str("px");
}

/// A resolved `ComputedColor`: legacy sRGB uses `rgb()` / `rgba()`, while
/// extended colors serialize per CSS Color 4 § 15 (Blink's
/// `CSSColor::SerializeAsCSSComponentValue`).
fn computed_color_to_css(color: &ComputedColor, dest: &mut String) {
    match color {
        ComputedColor::Rgba(rgba) => crate::values::write_rgba(dest, *rgba),
        ComputedColor::Extended(ext) => crate::color::write_css_color(dest, &ext.color),
    }
}

/// The shortest alpha that comes back to the same byte (CSS Color 4's
/// "serializing alpha values").
pub(crate) fn alpha_to_css(alpha: u8) -> String {
    let mut out = String::new();
    crate::values::write_alpha(&mut out, alpha);
    out
}

/// `currentcolor` resolves to the element's own `color` (Blink's
/// `ComputedStyleUtils::CurrentColorOrValidColor`).
pub(crate) fn write_resolved_style_color(
    style: &ComputedStyle,
    value: &StyleColor,
    dest: &mut String,
) {
    style_color_to_css(style, value, dest);
}

fn style_color_to_css(style: &ComputedStyle, value: &StyleColor, dest: &mut String) {
    match value {
        StyleColor::CurrentColor => computed_color_to_css(&style.color, dest),
        StyleColor::Rgba(color) => crate::values::write_rgba(dest, *color),
        StyleColor::Extended(ext) => {
            let css = ext.resolve_css(&style.color);
            crate::color::write_css_color(dest, &css);
        }
    }
}

fn size_to_css(size: &Size, dest: &mut String) {
    match size {
        Size::Auto => dest.push_str("auto"),
        Size::MinContent => dest.push_str("min-content"),
        Size::MaxContent => dest.push_str("max-content"),
        Size::FitContent => dest.push_str("fit-content"),
        Size::FitContentLimit(value) => {
            dest.push_str("fit-content(");
            length_percentage(value, dest);
            dest.push(')');
        }
        Size::Stretch => dest.push_str("stretch"),
        Size::Px(px) => length_percentage(&LengthPercentage::Px(*px), dest),
        Size::Percent(percent) => length_percentage(&LengthPercentage::Percent(*percent), dest),
        Size::Calc {
            px,
            percent,
            non_negative,
        } => length_percentage(
            &LengthPercentage::Calc {
                px: *px,
                percent: *percent,
                non_negative: *non_negative,
            },
            dest,
        ),
        Size::Expr(expr) => crate::calc::write_computed_expr(expr, dest),
    }
}

fn max_size_to_css(size: &MaxSize, dest: &mut String) {
    match size {
        MaxSize::None => dest.push_str("none"),
        MaxSize::MinContent => dest.push_str("min-content"),
        MaxSize::MaxContent => dest.push_str("max-content"),
        MaxSize::FitContent => dest.push_str("fit-content"),
        MaxSize::FitContentLimit(value) => {
            dest.push_str("fit-content(");
            length_percentage(value, dest);
            dest.push(')');
        }
        MaxSize::Stretch => dest.push_str("stretch"),
        MaxSize::Px(px) => length_percentage(&LengthPercentage::Px(*px), dest),
        MaxSize::Percent(percent) => length_percentage(&LengthPercentage::Percent(*percent), dest),
        MaxSize::Calc {
            px,
            percent,
            non_negative,
        } => length_percentage(
            &LengthPercentage::Calc {
                px: *px,
                percent: *percent,
                non_negative: *non_negative,
            },
            dest,
        ),
        MaxSize::Expr(expr) => crate::calc::write_computed_expr(expr, dest),
    }
}

fn overflow_name(overflow: Overflow) -> &'static str {
    match overflow {
        Overflow::Visible => "visible",
        Overflow::Clip => "clip",
        Overflow::Hidden => "hidden",
        Overflow::Auto => "auto",
        Overflow::Scroll => "scroll",
    }
}

/// The transform functions, computed: lengths absolute, percentages left
/// for the box to resolve. Chrome writes a `matrix()` here, which needs
/// the box's size; the caller with a box makes it.
fn transform_to_css(functions: &[TransformOperation], dest: &mut String) {
    if functions.is_empty() {
        dest.push_str("none");
        return;
    }
    for (i, function) in functions.iter().enumerate() {
        if i > 0 {
            dest.push(' ');
        }
        match function {
            TransformOperation::Translate(x, y) => {
                dest.push_str("translate(");
                length_percentage(x, dest);
                dest.push_str(", ");
                length_percentage(y, dest);
                dest.push(')');
            }
            TransformOperation::Translate3d(x, y, z) => {
                dest.push_str("translate3d(");
                length_percentage(x, dest);
                dest.push_str(", ");
                length_percentage(y, dest);
                dest.push_str(", ");
                px_to_css(*z, dest);
                dest.push(')');
            }
            TransformOperation::Scale(x, y) => {
                dest.push_str("scale(");
                write_number(dest, (*x).into());
                dest.push_str(", ");
                write_number(dest, (*y).into());
                dest.push(')');
            }
            TransformOperation::Scale3d(x, y, z) => {
                dest.push_str("scale3d(");
                write_number(dest, (*x).into());
                dest.push_str(", ");
                write_number(dest, (*y).into());
                dest.push_str(", ");
                write_number(dest, (*z).into());
                dest.push(')');
            }
            TransformOperation::Rotate(degrees) => {
                dest.push_str("rotate(");
                write_number(dest, (*degrees).into());
                dest.push_str("deg)");
            }
            TransformOperation::Rotate3d(x, y, z, degrees) => {
                dest.push_str("rotate3d(");
                write_number(dest, (*x).into());
                dest.push_str(", ");
                write_number(dest, (*y).into());
                dest.push_str(", ");
                write_number(dest, (*z).into());
                dest.push_str(", ");
                write_number(dest, (*degrees).into());
                dest.push_str("deg)");
            }
            TransformOperation::SkewX(x) => {
                dest.push_str("skewX(");
                write_number(dest, (*x).into());
                dest.push_str("deg)");
            }
            TransformOperation::SkewY(y) => {
                dest.push_str("skewY(");
                write_number(dest, (*y).into());
                dest.push_str("deg)");
            }
            TransformOperation::Skew(x, y) => {
                dest.push_str("skew(");
                write_number(dest, (*x).into());
                dest.push_str("deg, ");
                write_number(dest, (*y).into());
                dest.push_str("deg)");
            }
            TransformOperation::Perspective(None) => dest.push_str("perspective(none)"),
            TransformOperation::Perspective(Some(d)) => {
                dest.push_str("perspective(");
                px_to_css(*d, dest);
                dest.push(')');
            }
            // Only a box resolves it; with none, its percentages are of
            // nothing.
            TransformOperation::Interpolated { .. } => {
                write_matrix(&function.matrix(gfx::SizeF::default()), dest);
            }
            TransformOperation::Matrix(m) => {
                dest.push_str("matrix(");
                for (j, value) in m.iter().enumerate() {
                    if j > 0 {
                        dest.push_str(", ");
                    }
                    write_number(dest, (*value).into());
                }
                dest.push(')');
            }
            TransformOperation::Matrix3d(m) => {
                write_matrix(&gfx::Transform(**m), dest);
            }
        }
    }
}

fn longhand_to_css(style: &ComputedStyle, id: LonghandId, dest: &mut String) {
    use LonghandId::*;

    let auto_or = |value: &LengthPercentageOrAuto, dest: &mut String| match value {
        LengthPercentageOrAuto::Auto => dest.push_str("auto"),
        LengthPercentageOrAuto::LengthPercentage(value) => length_percentage(value, dest),
    };
    // A flow-relative longhand's value is its physical one's.
    match id.physical_for(style.writing_direction()) {
        crate::properties::logical_longhands!() => unreachable!("mapped to a physical longhand"),
        Display => dest.push_str(display_name(style.display)),
        Position => dest.push_str(position_name(style.position)),
        Float => dest.push_str(float_name(style.float)),
        Clear => dest.push_str(clear_name(style.clear)),
        Content => content_to_css(Some(style), &style.rare.content, dest),
        CounterReset => counter_reset(&style.rare.counter_reset, dest),
        CounterIncrement => counter_changes(&style.rare.counter_increment, dest),
        CounterSet => counter_changes(&style.rare.counter_set, dest),
        ListStyleType => list_style_type(&style.rare_inherited.list_style_type, dest),
        ListStylePosition => dest.push_str(list_style_position_name(
            style.rare_inherited.list_style_position,
        )),
        ListStyleImage => {
            image_to_css(Some(style), &style.rare_inherited.list_style_image, dest);
        }
        // The computed value; Chrome's resolved value for a positioned box
        // is the used offset, which needs the box.
        Top => auto_or(&style.surround.inset.top, dest),
        Right => auto_or(&style.surround.inset.right, dest),
        Bottom => auto_or(&style.surround.inset.bottom, dest),
        Left => auto_or(&style.surround.inset.left, dest),
        BoxSizing => dest.push_str(box_sizing_name(style.box_data.box_sizing)),
        Width => size_to_css(&style.box_data.width, dest),
        Height => size_to_css(&style.box_data.height, dest),
        MinWidth => size_to_css(&style.box_data.min_width, dest),
        MinHeight => size_to_css(&style.box_data.min_height, dest),
        MaxWidth => max_size_to_css(&style.box_data.max_width, dest),
        MaxHeight => max_size_to_css(&style.box_data.max_height, dest),
        MarginTop => auto_or(&style.surround.margin.top, dest),
        MarginRight => auto_or(&style.surround.margin.right, dest),
        MarginBottom => auto_or(&style.surround.margin.bottom, dest),
        MarginLeft => auto_or(&style.surround.margin.left, dest),
        PaddingTop => length_percentage(&style.surround.padding.top, dest),
        PaddingRight => length_percentage(&style.surround.padding.right, dest),
        PaddingBottom => length_percentage(&style.surround.padding.bottom, dest),
        PaddingLeft => length_percentage(&style.surround.padding.left, dest),
        BorderTopWidth => px_to_css(style.border.width.top, dest),
        BorderRightWidth => px_to_css(style.border.width.right, dest),
        BorderBottomWidth => px_to_css(style.border.width.bottom, dest),
        BorderLeftWidth => px_to_css(style.border.width.left, dest),
        BorderTopStyle => dest.push_str(border_style_name(style.border.style.top)),
        BorderRightStyle => dest.push_str(border_style_name(style.border.style.right)),
        BorderBottomStyle => dest.push_str(border_style_name(style.border.style.bottom)),
        BorderLeftStyle => dest.push_str(border_style_name(style.border.style.left)),
        BorderTopColor => style_color_to_css(style, &style.border.color.top, dest),
        BorderRightColor => style_color_to_css(style, &style.border.color.right, dest),
        BorderBottomColor => style_color_to_css(style, &style.border.color.bottom, dest),
        BorderLeftColor => style_color_to_css(style, &style.border.color.left, dest),
        BorderTopLeftRadius => corner_radius_to_css(&style.rare.border_radius.top_left, dest),
        BorderTopRightRadius => corner_radius_to_css(&style.rare.border_radius.top_right, dest),
        BorderBottomRightRadius => {
            corner_radius_to_css(&style.rare.border_radius.bottom_right, dest)
        }
        BorderBottomLeftRadius => corner_radius_to_css(&style.rare.border_radius.bottom_left, dest),
        BoxShadow => shadows_to_css(style, &style.effects.box_shadow, true, dest),
        OutlineColor => style_color_to_css(style, &style.rare.outline_color, dest),
        OutlineStyle => dest.push_str(outline_style_name(style.rare.outline_style)),
        OutlineWidth => px_to_css(style.rare.outline_width, dest),
        OutlineOffset => px_to_css(style.rare.outline_offset, dest),
        BackgroundColor => style_color_to_css(style, &style.background_color, dest),
        BackgroundImage => images_to_css(style, dest),
        BackgroundPositionX => {
            position_components_to_css(&style.backgrounds.background_position_x, dest)
        }
        BackgroundPositionY => {
            position_components_to_css(&style.backgrounds.background_position_y, dest)
        }
        BackgroundSize => sizes_to_css(&style.backgrounds.background_size, dest),
        BackgroundRepeat => repeats_to_css(&style.backgrounds.background_repeat, dest),
        BackgroundAttachment => attachments_to_css(&style.backgrounds.background_attachment, dest),
        BackgroundBlendMode => {
            crate::blend_mode::blend_modes_to_css(&style.backgrounds.background_blend_mode, dest)
        }
        BackgroundClip => clips_to_css(&style.backgrounds.background_clip, dest),
        BackgroundOrigin => boxes_to_css(&style.backgrounds.background_origin, dest),
        MaskImage => crate::mask::images_to_css(style, dest),
        WebkitMaskPositionX => position_components_to_css(&style.rare.masks.position_x, dest),
        WebkitMaskPositionY => position_components_to_css(&style.rare.masks.position_y, dest),
        MaskSize => sizes_to_css(&style.rare.masks.size, dest),
        MaskRepeat => repeats_to_css(&style.rare.masks.repeat, dest),
        MaskOrigin => crate::mask::boxes_to_css(&style.rare.masks.origin, dest),
        MaskClip => crate::mask::clips_to_css(&style.rare.masks.clip, dest),
        MaskComposite => crate::mask::composites_to_css(&style.rare.masks.composite, dest),
        MaskMode => crate::mask::modes_to_css(&style.rare.masks.mode, dest),
        TextDecorationLine => text_decoration_line_to_css(style.text_decoration_line, dest),
        TextDecorationStyle => dest.push_str(crate::text_decor::text_decoration_style_name(
            style.rare.text_decoration_style,
        )),
        TextDecorationColor => style_color_to_css(style, &style.rare.text_decoration_color, dest),
        TextDecorationThickness => crate::text_decor::computed_thickness_to_css(
            &style.rare.text_decoration_thickness,
            dest,
        ),
        TextUnderlineOffset => match &style.rare_inherited.text_underline_offset {
            None => dest.push_str("auto"),
            Some(offset) => length_percentage(offset, dest),
        },
        TextUnderlinePosition => crate::text_decor::underline_position_to_css(
            style.rare_inherited.text_underline_position,
            dest,
        ),
        TextDecorationSkipInk => dest.push_str(crate::text_decor::text_decoration_skip_ink_name(
            style.rare_inherited.text_decoration_skip_ink,
        )),
        TextShadow => shadows_to_css(style, &style.rare_inherited.text_shadow, false, dest),
        WebkitTextFillColor => {
            style_color_to_css(style, &style.rare_inherited.text_fill_color, dest)
        }
        WebkitTextStrokeWidth => px_to_css(style.rare_inherited.text_stroke_width, dest),
        WebkitTextStrokeColor => {
            style_color_to_css(style, &style.rare_inherited.text_stroke_color, dest)
        }
        Filter => {
            crate::filter::computed_filter_to_css(&style.rare.filter, dest, &|color, dest| {
                style_color_to_css(style, color, dest)
            })
        }
        BackdropFilter => crate::filter::computed_filter_to_css(
            &style.rare.backdrop_filter,
            dest,
            &|color, dest| style_color_to_css(style, color, dest),
        ),
        Isolation => dest.push_str(crate::filter::isolation_name(style.rare.isolation)),
        MixBlendMode => dest.push_str(crate::blend_mode::blend_mode_name(
            style.rare.mix_blend_mode,
        )),
        Opacity => write_number(dest, style.opacity.into()),
        OverflowX => dest.push_str(overflow_name(style.overflow_x)),
        OverflowY => dest.push_str(overflow_name(style.overflow_y)),
        Transform => transform_to_css(&style.effects.transform, dest),
        Translate => match style.translate() {
            None => dest.push_str("none"),
            Some(t) => {
                length_percentage(&t.x, dest);
                if t.z != 0.0 {
                    dest.push(' ');
                    length_percentage(&t.y, dest);
                    dest.push(' ');
                    px_to_css(t.z, dest);
                } else if t.y != LengthPercentage::Px(0.0) {
                    dest.push(' ');
                    length_percentage(&t.y, dest);
                }
            }
        },
        Scale => match style.scale() {
            None => dest.push_str("none"),
            Some(s) => {
                write_number(dest, s.x.into());
                if s.z != 1.0 {
                    dest.push(' ');
                    write_number(dest, s.y.into());
                    dest.push(' ');
                    write_number(dest, s.z.into());
                } else if s.y != s.x {
                    dest.push(' ');
                    write_number(dest, s.y.into());
                }
            }
        },
        Rotate => match style.rotate() {
            None => dest.push_str("none"),
            Some(r) => {
                let [ax, ay, az] = r.axis;
                let mut angle = r.angle;
                if ax != 0.0 && ay == 0.0 && az == 0.0 {
                    dest.push_str("x ");
                    if ax < 0.0 {
                        angle = -angle;
                    }
                } else if ax == 0.0 && ay != 0.0 && az == 0.0 {
                    dest.push_str("y ");
                    if ay < 0.0 {
                        angle = -angle;
                    }
                } else if ax == 0.0 && ay == 0.0 && az != 0.0 {
                    if az < 0.0 {
                        angle = -angle;
                    }
                } else {
                    write_number(dest, ax.into());
                    dest.push(' ');
                    write_number(dest, ay.into());
                    dest.push(' ');
                    write_number(dest, az.into());
                    dest.push(' ');
                }
                if angle == 0.0 {
                    angle = 0.0;
                }
                write_number(dest, angle.into());
                dest.push_str("deg");
            }
        },
        TransformOrigin => {
            let origin = &style.effects.transform_origin;
            length_percentage(&origin.x, dest);
            dest.push(' ');
            length_percentage(&origin.y, dest);
            if origin.z != 0.0 {
                dest.push(' ');
                write_number(dest, origin.z.into());
                dest.push_str("px");
            }
        }
        TransformBox => dest.push_str(crate::effects::transform_box_name(
            style.effects.transform_box,
        )),
        Perspective => match style.rare.perspective {
            None => dest.push_str("none"),
            Some(d) => px_to_css(d, dest),
        },
        PerspectiveOrigin => {
            let position = &style.rare.perspective_origin;
            crate::background::position_component_to_css(&position.x, dest);
            dest.push(' ');
            crate::background::position_component_to_css(&position.y, dest);
        }
        BackfaceVisibility => dest.push_str(crate::effects::backface_visibility_name(
            style.effects.backface_visibility,
        )),
        TransformStyle => dest.push_str(crate::effects::transform_style_name(
            style.effects.transform_style,
        )),
        ObjectFit => dest.push_str(crate::serialize::object_fit_name(style.rare.object_fit)),
        ObjectPosition => {
            let position = &style.rare.object_position;
            crate::background::position_component_to_css(&position.x, dest);
            dest.push(' ');
            crate::background::position_component_to_css(&position.y, dest);
        }
        AspectRatio => crate::serialize::aspect_ratio_to_css(style.rare.aspect_ratio, dest),
        WebkitBoxOrient => dest.push_str(crate::serialize::box_orient_name(style.rare.box_orient)),
        WebkitBoxDirection => dest.push_str(crate::serialize::box_direction_name(
            style.rare.box_direction,
        )),
        WebkitBoxPack => dest.push_str(crate::serialize::box_pack_name(style.rare.box_pack)),
        WebkitBoxAlign => dest.push_str(crate::serialize::box_align_name(style.rare.box_align)),
        WebkitBoxFlex => write_number(dest, style.rare.box_flex.into()),
        WebkitBoxOrdinalGroup => dest.push_str(&style.rare.box_ordinal_group.to_string()),
        Contain => crate::properties::contain_to_css(style.rare.contain, true, dest),
        ContentVisibility => dest.push_str(crate::properties::content_visibility_name(
            style.rare.content_visibility,
        )),
        ContainerType => dest.push_str(crate::properties::container_type_name(
            style.rare.container_type,
        )),
        ContainerName => crate::properties::container_name_to_css(&style.rare.container_name, dest),
        ContainIntrinsicWidth => {
            contain_intrinsic_size_to_css(style.rare.contain_intrinsic_width, dest)
        }
        ContainIntrinsicHeight => {
            contain_intrinsic_size_to_css(style.rare.contain_intrinsic_height, dest)
        }
        Clip => crate::masking::computed_clip_to_css(style.rare.clip.as_ref(), dest),
        ClipPath => crate::masking::computed_clip_path_to_css(&style.rare.clip_path, dest),
        WebkitLineClamp => match style.rare.line_clamp {
            None => dest.push_str("none"),
            Some(lines) => dest.push_str(&lines.to_string()),
        },
        FlexDirection => dest.push_str(flex_direction_name(style.flex.flex_direction)),
        FlexWrap => dest.push_str(flex_wrap_name(style.flex.flex_wrap)),
        FlexGrow => write_number(dest, style.flex.flex_grow.into()),
        FlexShrink => write_number(dest, style.flex.flex_shrink.into()),
        FlexBasis => match &style.flex.flex_basis {
            computed_style::FlexBasis::Content => dest.push_str("content"),
            computed_style::FlexBasis::Size(size) => size_to_css(size, dest),
        },
        Order => dest.push_str(&style.flex.order.to_string()),
        JustifyContent => content_alignment_to_css(style.flex.justify_content, dest),
        AlignContent => content_alignment_to_css(style.flex.align_content, dest),
        AlignItems => item_alignment_to_css(Some(style.flex.align_items), dest),
        AlignSelf => item_alignment_to_css(style.flex.align_self, dest),
        RowGap => length_percentage(&style.flex.row_gap, dest),
        ColumnGap => length_percentage(&style.flex.column_gap, dest),
        GridTemplateColumns => track_list_to_css(&style.rare.grid_template_columns, dest),
        GridTemplateRows => track_list_to_css(&style.rare.grid_template_rows, dest),
        GridAutoColumns => track_sizes_to_css(&style.rare.grid_auto_columns, dest),
        GridAutoRows => track_sizes_to_css(&style.rare.grid_auto_rows, dest),
        GridAutoFlow => auto_flow_to_css(style.rare.grid_auto_flow, dest),
        GridTemplateAreas => template_areas_to_css(style.rare.grid_template_areas.as_deref(), dest),
        GridRowStart => grid_line_to_css(&style.rare.grid_row_start, dest),
        GridRowEnd => grid_line_to_css(&style.rare.grid_row_end, dest),
        GridColumnStart => grid_line_to_css(&style.rare.grid_column_start, dest),
        GridColumnEnd => grid_line_to_css(&style.rare.grid_column_end, dest),
        JustifyItems => item_alignment_to_css(Some(style.flex.justify_items), dest),
        JustifySelf => item_alignment_to_css(style.flex.justify_self, dest),
        ZIndex => match style.box_data.z_index {
            None => dest.push_str("auto"),
            Some(index) => dest.push_str(&index.to_string()),
        },
        Color => computed_color_to_css(&style.color, dest),
        FontFamily => font_family_to_css(&style.font.family, dest),
        FontSize => px_to_css(style.font.size, dest),
        FontWeight => write_number(dest, style.font.weight.into()),
        FontStyle => dest.push_str(font_style_name(style.font.style)),
        FontStretch => crate::serialize::percent_to_css(style.font.stretch, dest),
        FontVariantLigatures => {
            crate::font_features::ligatures_to_css(style.font.variant_ligatures, dest)
        }
        FontVariantNumeric => {
            crate::font_features::numeric_to_css(style.font.variant_numeric, dest)
        }
        FontVariantEastAsian => {
            crate::font_features::east_asian_to_css(style.font.variant_east_asian, dest)
        }
        FontVariantCaps => dest.push_str(crate::font_features::caps_name(style.font.variant_caps)),
        FontVariantAlternates => {
            crate::font_features::alternates_to_css(&style.font.variant_alternates, dest)
        }
        FontVariantPosition => dest.push_str(crate::font_features::position_name(
            style.font.variant_position,
        )),
        FontVariantEmoji => {
            dest.push_str(crate::font_features::emoji_name(style.font.variant_emoji))
        }
        // `from-font` stays: machopo doesn't read the font's metric (Chrome
        // writes it).
        FontSizeAdjust => crate::font_features::size_adjust_to_css(style.font.size_adjust, dest),
        FontLanguageOverride => crate::font_features::language_override_to_css(
            style.font.language_override.as_deref(),
            dest,
        ),
        WebkitLocale => crate::font_features::locale_to_css(style.font.locale.as_deref(), dest),
        FontKerning => dest.push_str(crate::font_features::kerning_name(style.font.kerning)),
        FontOpticalSizing => dest.push_str(crate::font_features::auto_or_none(
            style.font.optical_sizing,
        )),
        FontFeatureSettings => {
            crate::font_features::feature_settings_to_css(&style.font.feature_settings, dest)
        }
        FontVariationSettings => {
            crate::font_features::variation_settings_to_css(&style.font.variation_settings, dest)
        }
        FontSynthesisWeight => dest.push_str(crate::font_features::auto_or_none(
            style.font.synthesis_weight,
        )),
        FontSynthesisStyle => dest.push_str(crate::font_features::auto_or_none(
            style.font.synthesis_style,
        )),
        FontSynthesisSmallCaps => dest.push_str(crate::font_features::auto_or_none(
            style.font.synthesis_small_caps,
        )),
        // A number resolves against the font size here, as Chrome's does
        // (the spec leaves the number as the computed value): finite, as
        // Chrome's float is (`3.40282e+38px`), not as layout clamps it.
        LineHeight => match style.line_height {
            computed_style::LineHeight::Normal => dest.push_str("normal"),
            computed_style::LineHeight::Number(number) => {
                px_to_css(crate::values::finite(number * style.font.size), dest)
            }
            computed_style::LineHeight::Px(px) => px_to_css(px, dest),
        },
        TextAlign => dest.push_str(text_align_name(style.text_align)),
        Direction => dest.push_str(direction_name(style.rare_inherited.direction)),
        UnicodeBidi => dest.push_str(unicode_bidi_name(style.unicode_bidi)),
        VerticalAlign => match &style.box_data.vertical_align {
            computed_style::VerticalAlign::Length(length) => length_percentage(length, dest),
            keyword => dest.push_str(vertical_align_name(keyword)),
        },
        WhiteSpaceCollapse => dest.push_str(white_space_collapse_name(style.white_space_collapse)),
        TextWrapMode => dest.push_str(text_wrap_mode_name(style.text_wrap_mode)),
        TextTransform => dest.push_str(text_transform_name(style.text_transform)),
        TextOverflow => dest.push_str(text_overflow_name(style.text_overflow)),
        Appearance => dest.push_str(crate::serialize::appearance_name(style.appearance)),
        LetterSpacing => match style.rare_inherited.letter_spacing {
            None => dest.push_str("normal"),
            Some(px) => px_to_css(px, dest),
        },
        WordSpacing => px_to_css(style.rare_inherited.word_spacing, dest),
        TabSize => match style.rare_inherited.tab_size {
            computed_style::TabSize::Spaces(spaces) => write_number(dest, spaces.into()),
            computed_style::TabSize::Px(px) => px_to_css(px, dest),
        },
        TextIndent => length_percentage(&style.rare_inherited.text_indent, dest),
        WordBreak => dest.push_str(word_break_name(style.rare_inherited.word_break)),
        OverflowWrap => dest.push_str(overflow_wrap_name(style.rare_inherited.overflow_wrap)),
        Fill => paint_to_css(style, &style.svg.fill, dest),
        Stroke => paint_to_css(style, &style.svg.stroke, dest),
        FillOpacity => write_number(dest, style.svg.fill_opacity.into()),
        StrokeOpacity => write_number(dest, style.svg.stroke_opacity.into()),
        StopColor => style_color_to_css(style, &style.svg_non_inherited.stop_color, dest),
        StopOpacity => write_number(dest, style.svg_non_inherited.stop_opacity.into()),
        FillRule => dest.push_str(fill_rule_name(style.svg.fill_rule)),
        ClipRule => dest.push_str(fill_rule_name(style.svg.clip_rule)),
        TextAnchor => dest.push_str(crate::serialize::text_anchor_name(style.svg.text_anchor)),
        StrokeWidth => length_percentage(&style.svg.stroke_width, dest),
        StrokeLinecap => dest.push_str(stroke_linecap_name(style.svg.stroke_linecap)),
        StrokeLinejoin => dest.push_str(stroke_linejoin_name(style.svg.stroke_linejoin)),
        StrokeMiterlimit => write_number(dest, style.svg.stroke_miterlimit.into()),
        StrokeDasharray => {
            if style.svg.stroke_dasharray.is_empty() {
                dest.push_str("none");
            }
            for (i, dash) in style.svg.stroke_dasharray.iter().enumerate() {
                if i > 0 {
                    dest.push_str(", ");
                }
                length_percentage(dash, dest);
            }
        }
        StrokeDashoffset => length_percentage(&style.svg.stroke_dashoffset, dest),
        Cx => length_percentage(&style.svg_non_inherited.cx, dest),
        Cy => length_percentage(&style.svg_non_inherited.cy, dest),
        R => length_percentage(&style.svg_non_inherited.r, dest),
        Rx => auto_or(&style.svg_non_inherited.rx, dest),
        Ry => auto_or(&style.svg_non_inherited.ry, dest),
        X => length_percentage(&style.svg_non_inherited.x, dest),
        Y => length_percentage(&style.svg_non_inherited.y, dest),
        D => d_to_css(style.svg_non_inherited.d.as_deref(), dest),
        Visibility => dest.push_str(visibility_name(style.visibility)),
        WebkitTextSecurity => dest.push_str(crate::serialize::text_security_name(
            style.rare_inherited.text_security,
        )),
        PointerEvents => dest.push_str(pointer_events_name(style.pointer_events)),
        BorderCollapse => dest.push_str(border_collapse_name(style.rare_inherited.border_collapse)),
        WebkitBorderHorizontalSpacing => {
            px_to_css(style.rare_inherited.border_spacing.horizontal, dest)
        }
        WebkitBorderVerticalSpacing => {
            px_to_css(style.rare_inherited.border_spacing.vertical, dest)
        }
        TableLayout => dest.push_str(table_layout_name(style.table_layout)),
        CaptionSide => dest.push_str(caption_side_name(style.rare_inherited.caption_side)),
        EmptyCells => dest.push_str(empty_cells_name(style.rare_inherited.empty_cells)),
        ImageRendering => dest.push_str(image_rendering_name(style.rare_inherited.image_rendering)),
        UserSelect => dest.push_str(user_select_name(style.rare_inherited.user_select)),
        WebkitUserModify => dest.push_str(user_modify_name(style.rare_inherited.user_modify)),
        Hyphens => dest.push_str(hyphens_name(style.rare_inherited.hyphens)),
        ForcedColorAdjust => dest.push_str(forced_color_adjust_name(
            style.rare_inherited.forced_color_adjust,
        )),
        ColorScheme => color_scheme_to_css(&style.rare_inherited.color_scheme, dest),
        WebkitTapHighlightColor => {
            style_color_to_css(style, &style.rare_inherited.tap_highlight_color, dest)
        }
        // `auto` reads back as `currentcolor` does (Chrome).
        CaretColor => match &style.rare_inherited.caret_color {
            computed_style::CaretColor::Auto => computed_color_to_css(&style.color, dest),
            computed_style::CaretColor::Color(color) => style_color_to_css(style, color, dest),
        },
        TextSizeAdjust => match style.rare_inherited.text_size_adjust {
            computed_style::TextSizeAdjust::Auto => dest.push_str("auto"),
            computed_style::TextSizeAdjust::Percent(percent) => percent_to_css(percent, dest),
        },
        TextRendering => dest.push_str(text_rendering_name(style.font.text_rendering)),
        WebkitFontSmoothing => dest.push_str(font_smoothing_name(style.font.smoothing)),
        // Chrome's `auto` is `both` where text areas can be resized: always.
        Resize => dest.push_str(match style.rare.resize {
            computed_style::Resize::Auto => "both",
            resize => resize_name(resize),
        }),
        ScrollBehavior => dest.push_str(scroll_behavior_name(style.rare.scroll_behavior)),
        OverflowAnchor => dest.push_str(overflow_anchor_name(style.rare.overflow_anchor)),
        OverflowClipMargin => {
            let computed_style::OverflowClipMargin {
                reference_box,
                margin,
            } = style.rare.overflow_clip_margin;
            overflow_clip_margin_to_css(
                reference_box,
                (margin != 0.0).then_some(|dest: &mut String| px_to_css(margin, dest)),
                dest,
            );
        }
        ScrollMarginTop => px_to_css(style.rare.scroll_insets.margin.top, dest),
        ScrollMarginRight => px_to_css(style.rare.scroll_insets.margin.right, dest),
        ScrollMarginBottom => px_to_css(style.rare.scroll_insets.margin.bottom, dest),
        ScrollMarginLeft => px_to_css(style.rare.scroll_insets.margin.left, dest),
        ScrollPaddingTop => auto_or(&style.rare.scroll_insets.padding.top, dest),
        ScrollPaddingRight => auto_or(&style.rare.scroll_insets.padding.right, dest),
        ScrollPaddingBottom => auto_or(&style.rare.scroll_insets.padding.bottom, dest),
        ScrollPaddingLeft => auto_or(&style.rare.scroll_insets.padding.left, dest),
        OverscrollBehaviorX => {
            dest.push_str(overscroll_behavior_name(style.rare.overscroll_behavior_x))
        }
        OverscrollBehaviorY => {
            dest.push_str(overscroll_behavior_name(style.rare.overscroll_behavior_y))
        }
        ScrollbarWidth => dest.push_str(scrollbar_width_name(style.rare.scrollbar_width)),
        ScrollbarGutter => dest.push_str(scrollbar_gutter_name(style.rare.scrollbar_gutter)),
        ScrollbarColor => match style.rare_inherited.scrollbar_color.as_deref() {
            None => dest.push_str("auto"),
            Some(colors) => {
                style_color_to_css(style, &colors.thumb, dest);
                dest.push(' ');
                style_color_to_css(style, &colors.track, dest);
            }
        },
        WillChange => crate::will_change::to_css(style.rare.will_change.as_deref(), dest),
        TouchAction => touch_action_to_css(style.rare.touch_action, dest),
        PrintColorAdjust => dest.push_str(print_color_adjust_name(
            style.rare_inherited.print_color_adjust,
        )),
        Cursor => crate::cursor::to_css(&style.rare_inherited.cursor, dest),
        BorderImageSource => crate::border_image::source_to_css(style, dest),
        BorderImageSlice => crate::border_image::slice_to_css(&style.rare.border_image.slice, dest),
        BorderImageWidth => crate::border_image::width_to_css(&style.rare.border_image.width, dest),
        BorderImageOutset => {
            crate::border_image::outset_to_css(&style.rare.border_image.outset, dest)
        }
        BorderImageRepeat => {
            let (horizontal, vertical) = style.rare.border_image.repeat;
            crate::border_image::repeat_to_css(horizontal, vertical, dest)
        }
        TransitionProperty => list_to_css(
            &style.transitions.property,
            dest,
            transition_property_to_css,
        ),
        TransitionDuration => list_to_css(&style.transitions.duration, dest, |t, dest| {
            seconds_to_css(*t, dest)
        }),
        TransitionTimingFunction => {
            list_to_css(&style.transitions.timing_function, dest, easing_to_css)
        }
        TransitionDelay => list_to_css(&style.transitions.delay, dest, |t, dest| {
            seconds_to_css(*t, dest)
        }),
        TransitionBehavior => list_to_css(&style.transitions.behavior, dest, |b, dest| {
            dest.push_str(transition_behavior_name(*b))
        }),
        AnimationDuration => list_to_css(&style.rare.animations.duration, dest, |t, dest| {
            seconds_to_css(*t, dest)
        }),
        AnimationTimingFunction => {
            list_to_css(&style.rare.animations.timing_function, dest, easing_to_css)
        }
        AnimationDelay => list_to_css(&style.rare.animations.delay, dest, |t, dest| {
            seconds_to_css(*t, dest)
        }),
        AnimationIterationCount => {
            list_to_css(&style.rare.animations.iteration_count, dest, |c, dest| {
                iteration_count_to_css(*c, dest)
            })
        }
        AnimationDirection => list_to_css(&style.rare.animations.direction, dest, |d, dest| {
            dest.push_str(playback_direction_name(*d))
        }),
        AnimationFillMode => list_to_css(&style.rare.animations.fill_mode, dest, |f, dest| {
            dest.push_str(fill_mode_name(*f))
        }),
        AnimationPlayState => list_to_css(&style.rare.animations.play_state, dest, |s, dest| {
            dest.push_str(play_state_name(*s))
        }),
        AnimationName => list_to_css(&style.rare.animations.name, dest, animation_name_to_css),
        AnimationTimeline => list_to_css(
            &style.rare.animations.timeline,
            dest,
            crate::animation::animation_timeline_to_css,
        ),
        AnimationRangeStart => list_to_css(
            &style.rare.animations.range_start,
            dest,
            crate::animation::animation_range_boundary_to_css,
        ),
        AnimationRangeEnd => list_to_css(
            &style.rare.animations.range_end,
            dest,
            crate::animation::animation_range_boundary_to_css,
        ),
    }
}

fn list_to_css<T>(list: &[T], dest: &mut String, mut item: impl FnMut(&T, &mut String)) {
    for (i, value) in list.iter().enumerate() {
        if i > 0 {
            dest.push_str(", ");
        }
        item(value, dest);
    }
}

/// `fill` or `stroke`, its colors resolved (Blink's
/// `ComputedStyleUtils::ValueForSVGPaint`).
fn paint_to_css(style: &ComputedStyle, paint: &SvgPaint, dest: &mut String) {
    match paint {
        SvgPaint::None => dest.push_str("none"),
        SvgPaint::Color(color) => style_color_to_css(style, color, dest),
        SvgPaint::Url(url, fallback) => {
            url_to_css(url, dest);
            match fallback {
                SvgPaintFallback::Absent => {}
                SvgPaintFallback::None => dest.push_str(" none"),
                SvgPaintFallback::Color(color) => {
                    dest.push(' ');
                    style_color_to_css(style, color, dest);
                }
            }
        }
    }
}

/// `box-shadow` as Chrome resolves it (`ComputedStyleUtils::ValueForShadowList`):
/// each shadow's color, its four lengths, then `inset`.
/// `box-shadow` (with the spread), or `text-shadow`.
fn shadows_to_css(
    style: &ComputedStyle,
    shadows: &[computed_style::BoxShadow],
    spread: bool,
    dest: &mut String,
) {
    if shadows.is_empty() {
        dest.push_str("none");
        return;
    }
    for (i, shadow) in shadows.iter().enumerate() {
        if i > 0 {
            dest.push_str(", ");
        }
        style_color_to_css(style, &shadow.color, dest);
        let lengths = [shadow.x, shadow.y, shadow.blur, shadow.spread];
        for length in &lengths[..if spread { 4 } else { 3 }] {
            dest.push(' ');
            px_to_css(*length, dest);
        }
        if shadow.inset {
            dest.push_str(" inset");
        }
    }
}

/// Serializes computed `contain-intrinsic-{width,height}` (css-sizing 4 §5.1).
fn contain_intrinsic_size_to_css(value: computed_style::ContainIntrinsicSize, dest: &mut String) {
    match value {
        computed_style::ContainIntrinsicSize::None => dest.push_str("none"),
        computed_style::ContainIntrinsicSize::AutoNone => dest.push_str("auto none"),
        computed_style::ContainIntrinsicSize::Length(len) => px_to_css(len, dest),
        computed_style::ContainIntrinsicSize::AutoLength(len) => {
            dest.push_str("auto ");
            px_to_css(len, dest);
        }
    }
}

/// One radius when both are the same, else both.
fn corner_radius_to_css(radius: &computed_style::CornerRadius, dest: &mut String) {
    length_percentage(&radius.x, dest);
    if radius.y != radius.x {
        dest.push(' ');
        length_percentage(&radius.y, dest);
    }
}
