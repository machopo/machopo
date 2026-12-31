//! `mix-blend-mode` and `background-blend-mode` (compositing 1).

use computed_style::BlendMode;
use cssparser::match_ignore_ascii_case;

/// `<blend-mode>`: what `background-blend-mode` takes for a layer (Blink's
/// `ConsumeBackgroundBlendMode`).
pub(crate) fn blend_mode(keyword: &str) -> Option<BlendMode> {
    Some(match_ignore_ascii_case! { keyword,
        "normal" => BlendMode::Normal,
        "multiply" => BlendMode::Multiply,
        "screen" => BlendMode::Screen,
        "overlay" => BlendMode::Overlay,
        "darken" => BlendMode::Darken,
        "lighten" => BlendMode::Lighten,
        "color-dodge" => BlendMode::ColorDodge,
        "color-burn" => BlendMode::ColorBurn,
        "hard-light" => BlendMode::HardLight,
        "soft-light" => BlendMode::SoftLight,
        "difference" => BlendMode::Difference,
        "exclusion" => BlendMode::Exclusion,
        "hue" => BlendMode::Hue,
        "saturation" => BlendMode::Saturation,
        "color" => BlendMode::Color,
        "luminosity" => BlendMode::Luminosity,
        _ => return None,
    })
}

/// `mix-blend-mode`: `<blend-mode>`, or `plus-lighter`.
pub(crate) fn mix_blend_mode(keyword: &str) -> Option<BlendMode> {
    if keyword.eq_ignore_ascii_case("plus-lighter") {
        return Some(BlendMode::PlusLighter);
    }
    blend_mode(keyword)
}

pub(crate) fn blend_mode_name(value: BlendMode) -> &'static str {
    match value {
        BlendMode::Normal => "normal",
        BlendMode::Multiply => "multiply",
        BlendMode::Screen => "screen",
        BlendMode::Overlay => "overlay",
        BlendMode::Darken => "darken",
        BlendMode::Lighten => "lighten",
        BlendMode::ColorDodge => "color-dodge",
        BlendMode::ColorBurn => "color-burn",
        BlendMode::HardLight => "hard-light",
        BlendMode::SoftLight => "soft-light",
        BlendMode::Difference => "difference",
        BlendMode::Exclusion => "exclusion",
        BlendMode::Hue => "hue",
        BlendMode::Saturation => "saturation",
        BlendMode::Color => "color",
        BlendMode::Luminosity => "luminosity",
        BlendMode::PlusLighter => "plus-lighter",
    }
}

pub(crate) fn blend_modes_to_css(modes: &[BlendMode], dest: &mut String) {
    crate::background::list_to_css(modes, dest, |mode, dest| {
        dest.push_str(blend_mode_name(*mode));
    });
}
