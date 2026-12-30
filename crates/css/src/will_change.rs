//! `will-change` (css-will-change 1): `auto | <animateable-feature>#`, where
//! a feature is `scroll-position`, `contents` or a property's name.
//!
//! What the names do to the box is worked out as the value is parsed
//! ([`computed_style::WillChangeEffects`]), so layout and paint compare no
//! names.

use std::sync::Arc;

use computed_style::{WillChange, WillChangeEffects};
use cssparser::{Parser, match_ignore_ascii_case};

use crate::values::ParseResult;

/// `None` is `auto` (Blink's `WillChange::ParseSingleValue`).
pub(crate) fn parse<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Option<Arc<WillChange>>> {
    if input.try_parse(|i| i.expect_ident_matching("auto")).is_ok() {
        return Ok(None);
    }
    let names = input.parse_comma_separated(|input| {
        let name = input.expect_ident()?.clone();
        Ok(match_ignore_ascii_case! { &name,
            // Keywords are written in lower case; every other name stays as
            // the author wrote it, a property's too.
            "contents" => Arc::from("contents"),
            "scroll-position" => Arc::from("scroll-position"),
            // What the grammar leaves out, and what no `<custom-ident>` is
            // (css-values 4).
            "auto" | "none" | "all" | "will-change"
            | "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "revert-rule"
            | "default" => return Err(input.new_custom_error(())),
            _ => Arc::from(name.as_ref()),
        })
    })?;
    let effects = names
        .iter()
        .fold(WillChangeEffects::NONE, |all, name: &Arc<str>| {
            all.union(effects_of(name))
        });
    Ok(Some(Arc::new(WillChange {
        names: names.into(),
        effects,
    })))
}

/// What naming `property` does (Blink's
/// `HasPropertyThatCreatesStackingContext`, `ComputeIsFixedContainer`,
/// `ComputeIsAbsoluteContainer` and `HasStackingGroupingProperty`): of a
/// shorthand, what naming its longhands does; an alias is its property.
///
/// By name, not by [`crate::properties::LonghandId`]: a property that isn't
/// supported does the same, as pages count on the order that this paints
/// them in.
fn effects_of(property: &str) -> WillChangeEffects {
    use WillChangeEffects as Effects;
    let stacks = Effects::STACKING_CONTEXT;
    match_ignore_ascii_case! { property,
        "transform" | "-webkit-transform"
        | "translate" | "rotate" | "scale"
        | "perspective" | "-webkit-perspective"
        | "transform-style" | "-webkit-transform-style"
        | "offset" | "offset-path" | "offset-position" => stacks.union(Effects::TRANSFORM),
        "filter" | "-webkit-filter" | "backdrop-filter" | "-webkit-backdrop-filter" => stacks
            .union(Effects::FILTER)
            .union(Effects::FLATTENS)
            .union(Effects::BACKDROP_ROOT),
        "opacity" | "-webkit-opacity" => stacks
            .union(Effects::FLATTENS)
            .union(Effects::BACKDROP_ROOT),
        "clip-path" | "-webkit-clip-path"
        | "mask" | "-webkit-mask"
        | "mask-image" | "-webkit-mask-image"
        | "-webkit-mask-box-image" | "-webkit-mask-box-image-source"
        | "mix-blend-mode" => stacks.union(Effects::BACKDROP_ROOT),
        "contain" => stacks.union(Effects::CONTAIN),
        "position" => stacks.union(Effects::POSITION),
        "isolation" | "view-transition-name" | "-webkit-box-reflect" => stacks,
        "z-index" => Effects::Z_INDEX,
        _ => Effects::NONE,
    }
}

pub(crate) fn to_css(value: Option<&WillChange>, dest: &mut String) {
    let Some(value) = value else {
        dest.push_str("auto");
        return;
    };
    for (i, name) in value.names.iter().enumerate() {
        if i > 0 {
            dest.push_str(", ");
        }
        let _ = cssparser::serialize_identifier(name, dest);
    }
}

#[cfg(test)]
mod tests {
    use cssparser::ParserInput;

    use super::*;

    fn parsed(css: &str) -> Option<Option<Arc<WillChange>>> {
        let mut input = ParserInput::new(css);
        Parser::new(&mut input).parse_entirely(parse).ok()
    }

    /// Every property that does something, by all its names: longhand,
    /// alias and the shorthands it is in, in any case.
    #[test]
    fn what_naming_a_property_does() {
        use WillChangeEffects as Effects;
        let all = |effects: &[Effects]| {
            effects
                .iter()
                .fold(Effects::STACKING_CONTEXT, |all, &e| all.union(e))
        };
        let table: [(&[&str], Effects); 7] = [
            (
                &[
                    "transform",
                    "-webkit-transform",
                    "translate",
                    "rotate",
                    "scale",
                    "perspective",
                    "-webkit-perspective",
                    "transform-style",
                    "-webkit-transform-style",
                    "offset",
                    "offset-path",
                    "offset-position",
                ],
                all(&[Effects::TRANSFORM]),
            ),
            (
                &[
                    "filter",
                    "-webkit-filter",
                    "backdrop-filter",
                    "-webkit-backdrop-filter",
                ],
                all(&[Effects::FILTER, Effects::FLATTENS, Effects::BACKDROP_ROOT]),
            ),
            (
                &["opacity", "-webkit-opacity"],
                all(&[Effects::FLATTENS, Effects::BACKDROP_ROOT]),
            ),
            (
                &[
                    "clip-path",
                    "-webkit-clip-path",
                    "mask",
                    "-webkit-mask",
                    "mask-image",
                    "-webkit-mask-image",
                    "-webkit-mask-box-image",
                    "-webkit-mask-box-image-source",
                    "mix-blend-mode",
                ],
                all(&[Effects::BACKDROP_ROOT]),
            ),
            (&["contain"], all(&[Effects::CONTAIN])),
            (&["position"], all(&[Effects::POSITION])),
            (
                &["isolation", "view-transition-name", "-webkit-box-reflect"],
                all(&[]),
            ),
        ];
        let effects = |name: &str| parsed(name).unwrap().unwrap().effects;
        for (names, expected) in table {
            for name in names {
                assert_eq!(effects(name), expected, "{name}");
                assert_eq!(effects(&name.to_ascii_uppercase()), expected, "{name}");
            }
        }
        assert_eq!(effects("z-index"), Effects::Z_INDEX);
        for name in [
            "contents",
            "scroll-position",
            "color",
            "top",
            "transform-origin",
            "perspective-origin",
            "container-type",
            "mask-size",
            "--transform",
            "not-a-property",
        ] {
            assert_eq!(effects(name), Effects::NONE, "{name}");
        }
        // Of a list, what each does.
        assert_eq!(
            effects("color, position, z-index, contain"),
            all(&[Effects::POSITION, Effects::Z_INDEX, Effects::CONTAIN])
        );
        assert_eq!(parsed("AUTO"), Some(None));
    }

    /// The table goes by name: one that is a supported property, or an
    /// alias of one, is still that.
    #[test]
    fn an_alias_does_what_its_property_does() {
        use crate::properties::LonghandId;
        for alias in [
            "-webkit-transform",
            "-webkit-perspective",
            "-webkit-transform-style",
            "-webkit-filter",
            "-webkit-backdrop-filter",
            "-webkit-opacity",
            "-webkit-clip-path",
        ] {
            if let Some(property) = LonghandId::from_name(alias) {
                assert_eq!(effects_of(alias), effects_of(property.name()), "{alias}");
            }
        }
    }
}
