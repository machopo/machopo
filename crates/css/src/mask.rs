//! `mask` and its longhands (css-masking 1): what they have that the
//! background's don't. Their images, positions, sizes and repeats are
//! parsed and written by [`crate::background`].

use std::sync::Arc;

use computed_style::{
    BackgroundImage, BackgroundRepeat, CompositingOperator, ComputedStyle, CoordBox, MaskClip,
    MaskMode,
};
use cssparser::{Parser, match_ignore_ascii_case};

use crate::background::{
    SpecifiedBackgroundSize, SpecifiedImage, SpecifiedPosition, SpecifiedPositionComponent,
    image_to_css, parse_image, parse_list, parse_repeat, repeats_to_css, specified_list_to_css,
};
use crate::properties::{LonghandId, Shorthand, Value};
use crate::serialize::position_to_css;
use crate::values::{ComputeContext, LengthPercentage, ParseResult};

/// `mask`'s longhands, in Blink's order, which its serialization goes by.
pub(crate) const MASK: [LonghandId; 9] = [
    LonghandId::MaskImage,
    LonghandId::WebkitMaskPositionX,
    LonghandId::WebkitMaskPositionY,
    LonghandId::MaskSize,
    LonghandId::MaskRepeat,
    LonghandId::MaskOrigin,
    LonghandId::MaskClip,
    LonghandId::MaskComposite,
    LonghandId::MaskMode,
];

/// Whether `name` is an alias that takes other values than the property it
/// is of (Blink's `CSSParserLocalContext::UseAliasParsing`).
pub(crate) fn is_prefixed(name: &str) -> bool {
    match_ignore_ascii_case! { name,
        "-webkit-mask"
        | "-webkit-mask-clip"
        | "-webkit-mask-composite"
        | "-webkit-mask-origin"
        | "-webkit-mask-position" => true,
        _ => false,
    }
}

/// `id`'s value as its `-webkit-` alias ([`is_prefixed`]) takes it.
pub(crate) fn parse_prefixed<'i>(
    id: LonghandId,
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, Value> {
    Ok(match id {
        LonghandId::MaskClip => Value::MaskClips(parse_list(input, parse_prefixed_clip)?),
        LonghandId::MaskOrigin => Value::CoordBoxes(parse_list(input, parse_prefixed_box)?),
        LonghandId::MaskComposite => {
            Value::MaskComposites(parse_list(input, parse_prefixed_composite)?)
        }
        _ => return Err(input.new_custom_error(())),
    })
}

fn keyword<'i, T>(
    input: &mut Parser<'i, '_>,
    value: impl FnOnce(&str) -> Option<T>,
) -> ParseResult<'i, T> {
    let location = input.current_source_location();
    let ident = input.expect_ident()?;
    value(ident).ok_or_else(|| location.new_custom_error(()))
}

/// `<coord-box>`.
pub(crate) fn parse_coord_box<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, CoordBox> {
    keyword(input, |ident| {
        Some(match_ignore_ascii_case! { ident,
            "border-box" => CoordBox::BorderBox,
            "padding-box" => CoordBox::PaddingBox,
            "content-box" => CoordBox::ContentBox,
            "fill-box" => CoordBox::FillBox,
            "stroke-box" => CoordBox::StrokeBox,
            "view-box" => CoordBox::ViewBox,
            _ => return None,
        })
    })
}

/// `<coord-box> | no-clip`.
pub(crate) fn parse_clip<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, MaskClip> {
    if input
        .try_parse(|i| i.expect_ident_matching("no-clip"))
        .is_ok()
    {
        return Ok(MaskClip::NoClip);
    }
    parse_coord_box(input).map(MaskClip::Box)
}

/// `-webkit-mask-origin`: a CSS box, by its old name too (Blink's
/// `ConsumePrefixedBackgroundBox`).
fn parse_prefixed_box<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, CoordBox> {
    keyword(input, |ident| {
        Some(match_ignore_ascii_case! { ident,
            "border" | "border-box" => CoordBox::BorderBox,
            "padding" | "padding-box" => CoordBox::PaddingBox,
            "content" | "content-box" => CoordBox::ContentBox,
            _ => return None,
        })
    })
}

/// `-webkit-mask-clip`: as `-webkit-mask-origin`, or `text`.
fn parse_prefixed_clip<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, MaskClip> {
    if input.try_parse(|i| i.expect_ident_matching("text")).is_ok() {
        return Ok(MaskClip::Text);
    }
    parse_prefixed_box(input).map(MaskClip::Box)
}

/// `<compositing-operator>`.
pub(crate) fn parse_composite<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, CompositingOperator> {
    keyword(input, |ident| {
        Some(match_ignore_ascii_case! { ident,
            "add" => CompositingOperator::Add,
            "subtract" => CompositingOperator::Subtract,
            "intersect" => CompositingOperator::Intersect,
            "exclude" => CompositingOperator::Exclude,
            _ => return None,
        })
    })
}

/// `-webkit-mask-composite`'s keywords, none of them
/// `<compositing-operator>`'s (Blink's `ConsumePrefixedMaskComposite`).
fn parse_prefixed_composite<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, CompositingOperator> {
    keyword(input, |ident| {
        Some(match_ignore_ascii_case! { ident,
            "clear" => CompositingOperator::Clear,
            "copy" => CompositingOperator::Copy,
            "source-over" => CompositingOperator::SourceOver,
            "source-in" => CompositingOperator::SourceIn,
            "source-out" => CompositingOperator::SourceOut,
            "source-atop" => CompositingOperator::SourceAtop,
            "destination-over" => CompositingOperator::DestinationOver,
            "destination-in" => CompositingOperator::DestinationIn,
            "destination-out" => CompositingOperator::DestinationOut,
            "destination-atop" => CompositingOperator::DestinationAtop,
            "xor" => CompositingOperator::Xor,
            "plus-lighter" => CompositingOperator::PlusLighter,
            _ => return None,
        })
    })
}

/// `<masking-mode>`.
pub(crate) fn parse_mode<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, MaskMode> {
    keyword(input, |ident| {
        Some(match_ignore_ascii_case! { ident,
            "alpha" => MaskMode::Alpha,
            "luminance" => MaskMode::Luminance,
            "match-source" => MaskMode::MatchSource,
            _ => return None,
        })
    })
}

fn box_name(value: CoordBox) -> &'static str {
    match value {
        CoordBox::BorderBox => "border-box",
        CoordBox::PaddingBox => "padding-box",
        CoordBox::ContentBox => "content-box",
        CoordBox::FillBox => "fill-box",
        CoordBox::StrokeBox => "stroke-box",
        CoordBox::ViewBox => "view-box",
    }
}

fn clip_name(value: MaskClip) -> &'static str {
    match value {
        MaskClip::Box(value) => box_name(value),
        MaskClip::NoClip => "no-clip",
        MaskClip::Text => "text",
    }
}

fn composite_name(value: CompositingOperator) -> &'static str {
    match value {
        CompositingOperator::Add => "add",
        CompositingOperator::Subtract => "subtract",
        CompositingOperator::Intersect => "intersect",
        CompositingOperator::Exclude => "exclude",
        CompositingOperator::Clear => "clear",
        CompositingOperator::Copy => "copy",
        CompositingOperator::SourceOver => "source-over",
        CompositingOperator::SourceIn => "source-in",
        CompositingOperator::SourceOut => "source-out",
        CompositingOperator::SourceAtop => "source-atop",
        CompositingOperator::DestinationOver => "destination-over",
        CompositingOperator::DestinationIn => "destination-in",
        CompositingOperator::DestinationOut => "destination-out",
        CompositingOperator::DestinationAtop => "destination-atop",
        CompositingOperator::Xor => "xor",
        CompositingOperator::PlusLighter => "plus-lighter",
    }
}

fn mode_name(value: MaskMode) -> &'static str {
    match value {
        MaskMode::MatchSource => "match-source",
        MaskMode::Alpha => "alpha",
        MaskMode::Luminance => "luminance",
    }
}

pub(crate) fn boxes_to_css(boxes: &[CoordBox], dest: &mut String) {
    specified_list_to_css(boxes, dest, |v, dest| dest.push_str(box_name(*v)));
}

pub(crate) fn clips_to_css(clips: &[MaskClip], dest: &mut String) {
    specified_list_to_css(clips, dest, |v, dest| dest.push_str(clip_name(*v)));
}

pub(crate) fn composites_to_css(composites: &[CompositingOperator], dest: &mut String) {
    specified_list_to_css(composites, dest, |v, dest| {
        dest.push_str(composite_name(*v))
    });
}

pub(crate) fn modes_to_css(modes: &[MaskMode], dest: &mut String) {
    specified_list_to_css(modes, dest, |v, dest| dest.push_str(mode_name(*v)));
}

/// `mask-image`'s computed value, as `background-image`'s.
pub(crate) fn images_to_css(style: &ComputedStyle, dest: &mut String) {
    specified_list_to_css(&style.rare.masks.image, dest, |image, dest| {
        image_to_css(Some(style), image, dest)
    });
}

/// A layer's computed image: a reference into the document stays as
/// written (Blink's `CSSUrlData::IsLocal`), which is how it is told from an
/// image to load.
pub(crate) fn compute_image(image: &SpecifiedImage, cx: &ComputeContext<'_>) -> BackgroundImage {
    match image {
        SpecifiedImage::Url(url) if url.is_local() => {
            BackgroundImage::Url(url.image_at(url.specified().clone()))
        }
        image => image.compute(cx),
    }
}

/// The initial value of each axis's position.
const START: SpecifiedPositionComponent =
    SpecifiedPositionComponent::Offset(LengthPercentage::Percent(0.0));
const REPEAT: (BackgroundRepeat, BackgroundRepeat) =
    (BackgroundRepeat::Repeat, BackgroundRepeat::Repeat);

/// The `mask` shorthand: comma-separated layers, each any of an image, a
/// position (with a size after `/`), a repeat style, one or two boxes (one
/// is both `mask-origin` and `mask-clip`, unless `no-clip` is there too), a
/// compositing operator and a mode, in any order. What a layer leaves out
/// is reset to its initial value; a longhand left out of every layer is
/// marked as such, as `background`'s are. `prefixed`: as `-webkit-mask`,
/// whose boxes are its longhands'.
pub(crate) fn parse_mask<'i>(
    input: &mut Parser<'i, '_>,
    prefixed: bool,
) -> ParseResult<'i, Vec<(Value, bool)>> {
    #[derive(Default)]
    struct Layer {
        image: Option<SpecifiedImage>,
        position: Option<SpecifiedPosition>,
        size: Option<SpecifiedBackgroundSize>,
        repeat: Option<(BackgroundRepeat, BackgroundRepeat)>,
        origin: Option<CoordBox>,
        clip: Option<MaskClip>,
        composite: Option<CompositingOperator>,
        mode: Option<MaskMode>,
    }
    fn parse_layer<'i>(input: &mut Parser<'i, '_>, prefixed: bool) -> ParseResult<'i, Layer> {
        let mut layer = Layer::default();
        let mut any = false;
        loop {
            if layer.image.is_none()
                && let Ok(v) = input.try_parse(parse_image)
            {
                layer.image = Some(v);
            } else if layer.position.is_none()
                && let Ok(v) = input.try_parse(SpecifiedPosition::parse)
            {
                layer.position = Some(v);
                if input.try_parse(|i| i.expect_delim('/')).is_ok() {
                    layer.size = Some(SpecifiedBackgroundSize::parse(input)?);
                }
            } else if layer.repeat.is_none()
                && let Ok(v) = input.try_parse(parse_repeat)
            {
                layer.repeat = Some(v);
            } else if layer.origin.is_none()
                && let Ok(v) = input.try_parse(|i| match prefixed {
                    true => parse_prefixed_box(i),
                    false => parse_coord_box(i),
                })
            {
                layer.origin = Some(v);
            } else if layer.clip.is_none()
                && let Ok(v) = input.try_parse(|i| match prefixed {
                    true => parse_prefixed_clip(i),
                    false => parse_clip(i),
                })
            {
                layer.clip = Some(v);
            } else if layer.composite.is_none()
                && let Ok(v) = input.try_parse(parse_composite)
            {
                layer.composite = Some(v);
            } else if layer.mode.is_none()
                && let Ok(v) = input.try_parse(parse_mode)
            {
                layer.mode = Some(v);
            } else {
                break;
            }
            any = true;
        }
        if !any {
            return Err(input.new_custom_error(()));
        }
        layer.clip = layer.clip.or(layer.origin.map(MaskClip::Box));
        Ok(layer)
    }
    let layers = input.parse_comma_separated(|i| parse_layer(i, prefixed))?;
    fn list<T: Clone>(
        layers: &[Layer],
        get: impl Fn(&Layer) -> Option<T>,
        initial: T,
        value: impl FnOnce(Arc<[T]>) -> Value,
    ) -> (Value, bool) {
        let implicit = layers.iter().all(|layer| get(layer).is_none());
        let values = layers
            .iter()
            .map(|layer| get(layer).unwrap_or_else(|| initial.clone()))
            .collect();
        (value(values), implicit)
    }
    let layers = &layers[..];
    Ok(vec![
        list(
            layers,
            |l| l.image.clone(),
            SpecifiedImage::None,
            Value::BackgroundImages,
        ),
        list(
            layers,
            |l| l.position.as_ref().map(|p| p.x.clone()),
            START,
            Value::PositionsX,
        ),
        list(
            layers,
            |l| l.position.as_ref().map(|p| p.y.clone()),
            START,
            Value::PositionsY,
        ),
        list(
            layers,
            |l| l.size.clone(),
            SpecifiedBackgroundSize::AUTO,
            Value::BackgroundSizes,
        ),
        list(layers, |l| l.repeat, REPEAT, Value::BackgroundRepeats),
        list(layers, |l| l.origin, CoordBox::BorderBox, Value::CoordBoxes),
        list(
            layers,
            |l| l.clip,
            MaskClip::Box(CoordBox::BorderBox),
            Value::MaskClips,
        ),
        list(
            layers,
            |l| l.composite,
            CompositingOperator::Add,
            Value::MaskComposites,
        ),
        list(layers, |l| l.mode, MaskMode::MatchSource, Value::MaskModes),
    ])
}

/// `mask` from its longhands' values ([`MASK`]'s): each layer's values but
/// those at their initial value, `none` for one with nothing to write. A
/// size stays with a position before it. The declared value and the
/// resolved one are written alike (Blink's `GetLayeredShorthandValue` and
/// `ValuesForMaskShorthand`), but only the resolved one's lists are
/// `repeated` to have a value for each image: a declaration whose lists
/// aren't one length has no `mask`.
pub(crate) fn mask_to_css(values: &[(&Value, bool)], repeated: bool) -> Option<String> {
    let [
        (Value::BackgroundImages(images), _),
        (Value::PositionsX(x), _),
        (Value::PositionsY(y), _),
        (Value::BackgroundSizes(sizes), _),
        (Value::BackgroundRepeats(repeats), _),
        (Value::CoordBoxes(origins), _),
        (Value::MaskClips(clips), _),
        (Value::MaskComposites(composites), _),
        (Value::MaskModes(modes), _),
    ] = values
    else {
        unreachable!("{:?}'s longhands", Shorthand::Mask)
    };
    let lengths = [
        x.len(),
        y.len(),
        sizes.len(),
        repeats.len(),
        origins.len(),
        clips.len(),
        composites.len(),
        modes.len(),
    ];
    if !repeated && lengths.iter().any(|&len| len != images.len()) {
        return None;
    }
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "a longhand's list has an item at least"
    )]
    fn nth<T>(list: &[T], i: usize) -> &T {
        &list[i % list.len()]
    }
    let layers: Vec<String> = images
        .iter()
        .enumerate()
        .map(|(i, image)| {
            let mut parts = Vec::new();
            let mut part = |write: &dyn Fn(&mut String)| {
                let mut text = String::new();
                write(&mut text);
                parts.push(text);
            };
            if *image != SpecifiedImage::None {
                part(&|dest| image.to_css(dest));
            }
            let (x, y, size) = (nth(x, i), nth(y, i), nth(sizes, i));
            // `auto auto` and `auto` are the same.
            let mut size_text = String::new();
            size.to_css(&mut size_text);
            let sized = size_text != "auto";
            if *x != START || *y != START || sized {
                part(&|dest| {
                    dest.push_str(&position_to_css(x, y));
                    if sized {
                        dest.push_str(" / ");
                        dest.push_str(&size_text);
                    }
                });
            }
            let repeat = *nth(repeats, i);
            if repeat != REPEAT {
                part(&|dest| repeats_to_css(&[repeat], dest));
            }
            let (origin, clip) = (*nth(origins, i), *nth(clips, i));
            if clip == MaskClip::Box(origin) {
                // One box is both; neither, the border box.
                if origin != CoordBox::BorderBox {
                    part(&|dest| dest.push_str(box_name(origin)));
                }
            } else {
                // `no-clip` is no origin: alone, it leaves that initial.
                if origin != CoordBox::BorderBox || clip != MaskClip::NoClip {
                    part(&|dest| dest.push_str(box_name(origin)));
                }
                part(&|dest| dest.push_str(clip_name(clip)));
            }
            let composite = *nth(composites, i);
            if composite != CompositingOperator::Add {
                part(&|dest| dest.push_str(composite_name(composite)));
            }
            let mode = *nth(modes, i);
            if mode != MaskMode::MatchSource {
                part(&|dest| dest.push_str(mode_name(mode)));
            }
            if parts.is_empty() {
                parts.push("none".to_owned());
            }
            parts.join(" ")
        })
        .collect();
    Some(layers.join(", "))
}
