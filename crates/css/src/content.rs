//! `content` (css-content 3): parsed, computed and serialized.

use std::sync::Arc;

use computed_style::{Content, ContentItem, ListStyleType};
use cssparser::{Parser, Token};

use crate::background::{SpecifiedImage, image_to_css, parse_image_value};
use crate::properties::{parse_counter_name, parse_counter_style_argument};
use crate::serialize::list_style_type;
use crate::values::{ComputeContext, ParseResult};

/// `content` as written.
#[derive(Debug, Clone, PartialEq)]
pub enum SpecifiedContent {
    Normal,
    None,
    Items {
        /// At least one.
        items: Arc<[SpecifiedContentItem]>,
        /// The alternative text after the `/`, if there is one.
        alt: Arc<[ContentItem]>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum SpecifiedContentItem {
    Image(SpecifiedImage),
    /// Anything else, which computes to what was written.
    Other(ContentItem),
}

impl SpecifiedContent {
    /// `normal | none | [ <image> | <string> | attr(<ident>) | counter() |
    /// counters() ]+ [ / [ <string> | attr() | counter() | counters() ]+ ]?`.
    /// The other items (the quotes, `element()`) aren't supported: the
    /// declaration is invalid, as an unsupported value is.
    pub(crate) fn parse<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Self> {
        if input
            .try_parse(|i| i.expect_ident_matching("normal"))
            .is_ok()
        {
            return Ok(Self::Normal);
        }
        if input.try_parse(|i| i.expect_ident_matching("none")).is_ok() {
            return Ok(Self::None);
        }
        let mut items = Vec::new();
        let mut slash = false;
        while !input.is_exhausted() && !slash {
            if let Ok(image) = input.try_parse(|i| parse_image_value(i, true)) {
                items.push(SpecifiedContentItem::Image(image));
            } else if input.try_parse(|i| i.expect_delim('/')).is_ok() {
                slash = true;
            } else {
                items.push(SpecifiedContentItem::Other(parse_item(input)?));
            }
        }
        let mut alt = Vec::new();
        while slash && !input.is_exhausted() {
            alt.push(parse_item(input)?);
        }
        if items.is_empty() || slash == alt.is_empty() {
            return Err(input.new_custom_error(()));
        }
        Ok(Self::Items {
            items: items.into(),
            alt: alt.into(),
        })
    }

    pub(crate) fn images(&self) -> impl Iterator<Item = &SpecifiedImage> {
        let items: &[SpecifiedContentItem] = match self {
            Self::Items { items, .. } => items,
            Self::Normal | Self::None => &[],
        };
        items.iter().filter_map(|item| match item {
            SpecifiedContentItem::Image(image) => Some(image),
            SpecifiedContentItem::Other(_) => None,
        })
    }

    /// Itself with each image changed by `change`.
    pub(crate) fn map_images(&self, change: impl Fn(&SpecifiedImage) -> SpecifiedImage) -> Self {
        let Self::Items { items, alt } = self else {
            return self.clone();
        };
        let items = items.iter().map(|item| match item {
            SpecifiedContentItem::Image(image) => SpecifiedContentItem::Image(change(image)),
            other => other.clone(),
        });
        Self::Items {
            items: items.collect(),
            alt: alt.clone(),
        }
    }

    /// Whether it has a `url()` not resolved yet.
    pub(crate) fn has_unresolved_urls(&self) -> bool {
        self.images().any(SpecifiedImage::has_unresolved_urls)
    }

    pub(crate) fn any_unit(&self, pred: fn(crate::values::LengthUnit) -> bool) -> bool {
        self.images().any(|image| image.any_unit(pred))
    }

    pub(crate) fn compute(&self, cx: &ComputeContext<'_>) -> Content {
        match self {
            Self::Normal => Content::Normal,
            Self::None => Content::None,
            Self::Items { items, alt } => Content::Items {
                items: items
                    .iter()
                    .map(|item| match item {
                        SpecifiedContentItem::Image(image) => ContentItem::Image(image.compute(cx)),
                        SpecifiedContentItem::Other(item) => item.clone(),
                    })
                    .collect(),
                alt: alt.clone(),
            },
        }
    }

    pub(crate) fn to_css(&self, dest: &mut String) {
        match self {
            Self::Normal => dest.push_str("normal"),
            Self::None => dest.push_str("none"),
            Self::Items { items, alt } => {
                items_to_css(items, alt, dest, |item, dest| match item {
                    SpecifiedContentItem::Image(image) => image.to_css(dest),
                    SpecifiedContentItem::Other(item) => item_to_css(item, dest),
                });
            }
        }
    }
}

/// An item that isn't an image.
fn parse_item<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, ContentItem> {
    let location = input.current_source_location();
    Ok(match input.next()?.clone() {
        Token::QuotedString(string) => ContentItem::String(Arc::from(&*string)),
        Token::Function(name) if name.eq_ignore_ascii_case("attr") => {
            input.parse_nested_block(|input| {
                let name = input.expect_ident()?.clone();
                Ok(ContentItem::Attr {
                    name: Arc::from(&*name),
                    value: Arc::from(""),
                })
            })?
        }
        // `counter( <counter-name>, <counter-style>? )` and
        // `counters( <counter-name>, <string>, <counter-style>? )`.
        Token::Function(name) if name.eq_ignore_ascii_case("counter") => {
            input.parse_nested_block(|input| {
                let name = parse_counter_name(input)?;
                let style = parse_counter_style_argument(input)?;
                Ok(ContentItem::Counter { name, style })
            })?
        }
        Token::Function(name) if name.eq_ignore_ascii_case("counters") => input
            .parse_nested_block(|input| {
                let name = parse_counter_name(input)?;
                input.expect_comma()?;
                let separator = Arc::from(&*input.expect_string()?.clone());
                let style = parse_counter_style_argument(input)?;
                Ok(ContentItem::Counters {
                    name,
                    separator,
                    style,
                })
            })?,
        token => return Err(location.new_unexpected_token_error(token)),
    })
}

/// `content`'s computed value, as Chrome writes it: its keyword, or its
/// items with a space between them, each string quoted and each `attr()` as
/// the function (not the value it stands for). `style`'s, for a gradient's
/// colors.
pub(crate) fn content_to_css(
    style: Option<&computed_style::ComputedStyle>,
    content: &Content,
    dest: &mut String,
) {
    match content {
        Content::Normal => dest.push_str("normal"),
        Content::None => dest.push_str("none"),
        Content::Items { items, alt } => {
            items_to_css(items, alt, dest, |item, dest| match item {
                ContentItem::Image(image) => image_to_css(style, image, dest),
                item => item_to_css(item, dest),
            });
        }
    }
}

fn items_to_css<T>(
    items: &[T],
    alt: &[ContentItem],
    dest: &mut String,
    to_css: impl Fn(&T, &mut String),
) {
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            dest.push(' ');
        }
        to_css(item, dest);
    }
    for (i, item) in alt.iter().enumerate() {
        dest.push_str(if i == 0 { " / " } else { " " });
        item_to_css(item, dest);
    }
}

fn item_to_css(item: &ContentItem, dest: &mut String) {
    match item {
        ContentItem::String(string) => {
            cssparser::serialize_string(string, dest).expect("writing to a String");
        }
        ContentItem::Attr { name, .. } => {
            dest.push_str("attr(");
            cssparser::serialize_identifier(name, dest).expect("writing to a String");
            dest.push(')');
        }
        ContentItem::Counter { name, style } => {
            dest.push_str("counter(");
            cssparser::serialize_identifier(name, dest).expect("writing to a String");
            counter_style_argument(style, dest);
            dest.push(')');
        }
        ContentItem::Counters {
            name,
            separator,
            style,
        } => {
            dest.push_str("counters(");
            cssparser::serialize_identifier(name, dest).expect("writing to a String");
            dest.push_str(", ");
            cssparser::serialize_string(separator, dest).expect("writing to a String");
            counter_style_argument(style, dest);
            dest.push(')');
        }
        ContentItem::Image(_) => unreachable!("written by who has it"),
    }
}

/// A counter function's style after a comma, left out when it is
/// `decimal`, as Chrome writes it.
fn counter_style_argument(style: &ListStyleType, dest: &mut String) {
    if *style != ListStyleType::Decimal {
        dest.push_str(", ");
        list_style_type(style, dest);
    }
}
