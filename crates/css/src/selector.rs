//! `selectors`' `SelectorImpl` for machopo and its selector parser: what a
//! selector is made of and how it parses and serializes. Matching selectors
//! against the DOM (`selectors::Element`) is `style`'s.
//!
//! Besides what `selectors` implements itself (tree-structural
//! pseudo-classes, `:not()`, `:is()`, `:where()`, `:has()`), only the link,
//! user-action, form, `:defined`, `:target` and `:lang()` pseudo-classes
//! and the `::before` and `::after` pseudo-elements are parsed; a rule
//! using any other pseudo-class or pseudo-element is dropped as invalid.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use cssparser::{CowRcStr, Parser, ParserInput, SourceLocation, ToCss};
use precomputed_hash::PrecomputedHash;

use selectors::SelectorImpl;
/// How an attribute selector compares a value, and what matching leaves on
/// the elements it looked at: for `dom`, which looks at what `:has()`s ask
/// for as it changes.
pub use selectors::attr::{AttrSelectorOperator, CaseSensitivity};
pub use selectors::matching::ElementSelectorFlags;
use selectors::parser::{
    Combinator, Component, ParseRelative, Selector, SelectorList, SelectorParseErrorKind,
};

#[derive(Debug, Clone)]
pub struct Impl;

impl SelectorImpl for Impl {
    type ExtraMatchingData<'a> = ();
    type AttrValue = CssString;
    type Identifier = CssIdent;
    type LocalName = CssIdent;
    type NamespaceUrl = CssIdent;
    type NamespacePrefix = CssIdent;
    type BorrowedLocalName = CssIdent;
    type BorrowedNamespaceUrl = CssIdent;
    type NonTSPseudoClass = PseudoClass;
    type PseudoElement = PseudoElement;
}

/// An identifier, name or namespace URL in a selector, and what an
/// embedder keeps of it on its thread (`IdentAtom`): equal by its text.
#[derive(Debug, Clone, Default)]
pub struct CssIdent(pub String, pub IdentAtom);

impl PartialEq for CssIdent {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for CssIdent {}

impl From<&str> for CssIdent {
    fn from(s: &str) -> Self {
        Self(s.to_owned(), IdentAtom::default())
    }
}

/// A number an embedder gives an identifier on one thread (the DOM's
/// style: the name's in its thread's table, Blink's selector holding an
/// `AtomicString`), with that thread's serial: so that matching compares
/// numbers, not text, and a thread that isn't the one that set it finds
/// none (a sheet's rules are shared, and each thread numbers names its
/// own way). The serial and the number are one atomic word: no thread
/// reads one's serial with another's number.
#[derive(Debug, Default)]
pub struct IdentAtom(AtomicU64);

impl IdentAtom {
    /// Its number on the thread of serial `thread` (not 0), if that thread
    /// set one.
    #[inline]
    pub fn get(&self, thread: u32) -> Option<u32> {
        let word = self.0.load(Ordering::Relaxed);
        (thread != 0 && word >> 32 == u64::from(thread))
            .then(|| u32::try_from(word & u64::from(u32::MAX)).expect("the low 32 bits"))
    }

    /// `number` is its number on the thread of serial `thread`.
    pub fn set(&self, thread: u32, number: u32) {
        self.0.store(
            (u64::from(thread) << 32) | u64::from(number),
            Ordering::Relaxed,
        );
    }
}

impl Clone for IdentAtom {
    /// The same number on the same thread: a copy of the identifier is it.
    fn clone(&self) -> Self {
        Self(AtomicU64::new(self.0.load(Ordering::Relaxed)))
    }
}

impl ToCss for CssIdent {
    fn to_css<W: fmt::Write>(&self, dest: &mut W) -> fmt::Result {
        cssparser::serialize_identifier(&self.0, dest)
    }
}

impl PrecomputedHash for CssIdent {
    /// What the ancestor bloom filter takes it by (`name_hash`), worked out
    /// when a rule set is made.
    fn precomputed_hash(&self) -> u32 {
        name_hash(&self.0)
    }
}

/// The hash of `name` ASCII lowercase: what an id, a class, an element's
/// local name or a namespace goes by in the ancestor bloom filter and in a
/// rule set's buckets (where Blink has an `AtomicString`'s hash), the same
/// whatever its case: a quirks mode document matches ids and classes
/// ASCII case-insensitively, and one rule set serves both modes. Never 0
/// in the bits the bloom filter uses, which `selectors` takes as no hash.
pub fn name_hash(name: &str) -> u32 {
    use std::hash::Hasher;
    let mut hasher = rustc_hash::FxHasher::default();
    for byte in name.bytes() {
        hasher.write_u8(byte.to_ascii_lowercase());
    }
    let hash = hasher.finish();
    #[expect(
        clippy::cast_possible_truncation,
        reason = "folds the hash's two halves into one"
    )]
    let hash = (hash ^ (hash >> 32)) as u32;
    if hash & selectors::bloom::BLOOM_HASH_MASK == 0 {
        1
    } else {
        hash
    }
}

/// An attribute value in a selector.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CssString(String);

impl From<&str> for CssString {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

impl AsRef<str> for CssString {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl ToCss for CssString {
    fn to_css<W: fmt::Write>(&self, dest: &mut W) -> fmt::Result {
        cssparser::serialize_string(&self.0, dest)
    }
}

/// The non-tree-structural pseudo-classes we parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PseudoClass {
    Link,
    AnyLink,
    Visited,
    Hover,
    Active,
    Focus,
    FocusVisible,
    FocusWithin,
    Checked,
    Indeterminate,
    Disabled,
    Enabled,
    Default,
    PlaceholderShown,
    ReadOnly,
    ReadWrite,
    Required,
    Optional,
    Valid,
    Invalid,
    UserValid,
    UserInvalid,
    InRange,
    OutOfRange,
    Defined,
    Target,
    /// `:open`: an open `<details>`, `<dialog>`, `<select>` dropdown, or popover.
    Open,
    /// `:modal`: a modal `<dialog>` (selectors-4; Blink's `kPseudoModal`).
    Modal,
    /// `:popover-open`: an element showing as a popover (HTML; Blink's
    /// `kPseudoPopoverOpen`).
    PopoverOpen,
    /// `:fullscreen`: an element with its fullscreen flag set (WHATWG
    /// Fullscreen; Blink's `kPseudoFullScreen`).
    Fullscreen,
    /// `:window-inactive`: the page doesn't have the focus. Chrome's, on
    /// any element and after `::selection` (Blink's `kPseudoWindowInactive`).
    WindowInactive,
    /// What only a part of a scrollbar is (`:vertical`, `:no-button`): any
    /// element takes it and is none of them.
    Scrollbar(ScrollbarState),
    /// `:lang()`'s language ranges, as written.
    Lang(Box<[LangRange]>),
    /// `:dir()`'s identifier, as written: `ltr` or `rtl` (ASCII
    /// case-insensitively) matches an element of that directionality, any
    /// other nothing (selectors-4; Blink's `kPseudoDir`).
    Dir(Box<str>),
    /// `:-internal-list-box`: a `<select>` shown as a list box, not a menu
    /// list. The UA stylesheet's only (Blink's `kPseudoListBox`).
    InternalListBox,
    /// `:-internal-multi-select-focus`: the `<option>` of a `multiple`
    /// list box the keys moved to without selecting it. The UA
    /// stylesheet's only (Blink's `kPseudoMultiSelectFocus`).
    InternalMultiSelectFocus,
    /// `:-internal-details-summary`: a `<details>`' main summary. The UA
    /// stylesheet's only. HTML's rules (and the other engines' sheets) say
    /// `details > summary:first-of-type`; a rule by position in the UA's
    /// sheet would have every page's insertions style siblings again.
    InternalDetailsSummary,
    /// `:-internal-shadow-host-has-non-auto-appearance`: a part of a UA shadow
    /// tree whose host has a native look. The UA stylesheet's only (Blink's,
    /// its name too, though what it asks is that the host has one).
    InternalHostHasNativeLook,
    /// `:-internal-image-is-sized` and `:-internal-image-is-broken`: a part
    /// of the UA shadow tree of an `<img>` without its image, which is laid
    /// out in the size its style gives it, or says so by an icon. The UA
    /// stylesheet's only (Blink's adjusts the parts' styles in code,
    /// `HTMLImageFallbackHelper`).
    InternalImageIsSized,
    InternalImageIsBroken,
}

impl PseudoClass {
    const ALL: [(Self, &'static str); 41] = [
        (Self::Link, "link"),
        (Self::AnyLink, "any-link"),
        (Self::Visited, "visited"),
        (Self::Hover, "hover"),
        (Self::Active, "active"),
        (Self::Focus, "focus"),
        (Self::FocusVisible, "focus-visible"),
        (Self::FocusWithin, "focus-within"),
        (Self::Checked, "checked"),
        (Self::Indeterminate, "indeterminate"),
        (Self::Disabled, "disabled"),
        (Self::Enabled, "enabled"),
        (Self::Default, "default"),
        (Self::PlaceholderShown, "placeholder-shown"),
        (Self::ReadOnly, "read-only"),
        (Self::ReadWrite, "read-write"),
        (Self::Required, "required"),
        (Self::Optional, "optional"),
        (Self::Valid, "valid"),
        (Self::Invalid, "invalid"),
        (Self::UserValid, "user-valid"),
        (Self::UserInvalid, "user-invalid"),
        (Self::InRange, "in-range"),
        (Self::OutOfRange, "out-of-range"),
        (Self::Defined, "defined"),
        (Self::Target, "target"),
        (Self::Open, "open"),
        (Self::Modal, "modal"),
        (Self::PopoverOpen, "popover-open"),
        (Self::Fullscreen, "fullscreen"),
        (Self::WindowInactive, "window-inactive"),
        (Self::Scrollbar(ScrollbarState::Horizontal), "horizontal"),
        (Self::Scrollbar(ScrollbarState::Vertical), "vertical"),
        (Self::Scrollbar(ScrollbarState::Start), "start"),
        (Self::Scrollbar(ScrollbarState::End), "end"),
        (Self::Scrollbar(ScrollbarState::Increment), "increment"),
        (Self::Scrollbar(ScrollbarState::Decrement), "decrement"),
        (
            Self::Scrollbar(ScrollbarState::DoubleButton),
            "double-button",
        ),
        (
            Self::Scrollbar(ScrollbarState::SingleButton),
            "single-button",
        ),
        (Self::Scrollbar(ScrollbarState::NoButton), "no-button"),
        (
            Self::Scrollbar(ScrollbarState::CornerPresent),
            "corner-present",
        ),
    ];
}

impl ToCss for PseudoClass {
    fn to_css<W: fmt::Write>(&self, dest: &mut W) -> fmt::Result {
        match self {
            Self::InternalListBox => return dest.write_str(":-internal-list-box"),
            Self::InternalMultiSelectFocus => {
                return dest.write_str(":-internal-multi-select-focus");
            }
            Self::InternalHostHasNativeLook => {
                return dest.write_str(":-internal-shadow-host-has-non-auto-appearance");
            }
            Self::InternalImageIsSized => return dest.write_str(":-internal-image-is-sized"),
            Self::InternalImageIsBroken => return dest.write_str(":-internal-image-is-broken"),
            Self::InternalDetailsSummary => {
                return dest.write_str(":-internal-details-summary");
            }
            _ => {}
        }
        if let Self::Dir(direction) = self {
            dest.write_str(":dir(")?;
            cssparser::serialize_identifier(direction, dest)?;
            return dest.write_str(")");
        }
        if let Self::Lang(ranges) = self {
            dest.write_str(":lang(")?;
            for (i, range) in ranges.iter().enumerate() {
                if i > 0 {
                    dest.write_str(", ")?;
                }
                range.to_css(dest)?;
            }
            return dest.write_str(")");
        }
        let name = Self::ALL.iter().find(|(pc, _)| pc == self).unwrap().1;
        write!(dest, ":{name}")
    }
}

/// A pseudo-class only a part of a scrollbar can be (Blink's
/// `SelectorChecker::CheckScrollbarPseudoClass`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarState {
    Horizontal,
    Vertical,
    /// Before the thumb, and after it.
    Start,
    End,
    /// What a click on scrolls on, and back.
    Increment,
    Decrement,
    /// How many buttons are at its end of the bar.
    DoubleButton,
    SingleButton,
    NoButton,
    /// The bar leaves the corner to the one across it.
    CornerPresent,
}

/// What of a scrollbar a `::-webkit-scrollbar` pseudo-element is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarPart {
    /// `::-webkit-scrollbar`: all of it.
    Bar,
    Button,
    Corner,
    Resizer,
    Thumb,
    Track,
    /// The track on one side of the thumb.
    TrackPiece,
}

/// One of `:lang()`'s language ranges (selectors-4): an identifier or a
/// string, which serializes as it was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LangRange {
    pub range: String,
    pub quoted: bool,
}

impl ToCss for LangRange {
    fn to_css<W: fmt::Write>(&self, dest: &mut W) -> fmt::Result {
        if self.quoted {
            cssparser::serialize_string(&self.range, dest)
        } else {
            cssparser::serialize_identifier(&self.range, dest)
        }
    }
}

impl LangRange {
    /// Whether this range matches the language tag `tag` (RFC 4647's
    /// extended filtering, as selectors-4 has `:lang()` match): subtag by
    /// subtag, ASCII case-insensitively, `*` matching any one, a subtag of
    /// the range missing from the tag skipped over unless a singleton comes
    /// first. The first subtag has to match (or be `*`), so an empty range
    /// matches nothing; nor does anything match a tag that isn't
    /// well-formed (a subtag empty or longer than eight characters, BCP
    /// 47's limit), such as the empty one of an unknown language.
    pub fn matches(&self, tag: &str) -> bool {
        if tag
            .split('-')
            .any(|subtag| subtag.is_empty() || subtag.len() > 8)
        {
            return false;
        }
        let mut range = self.range.split('-');
        let mut tag = tag.split('-').peekable();
        let (Some(first), Some(tag_first)) = (range.next(), tag.next()) else {
            return false;
        };
        if first != "*" && !first.eq_ignore_ascii_case(tag_first) {
            return false;
        }
        for subtag in range {
            if subtag == "*" {
                continue;
            }
            loop {
                let Some(next) = tag.peek() else {
                    return false;
                };
                if next.eq_ignore_ascii_case(subtag) {
                    tag.next();
                    break;
                }
                if next.len() == 1 {
                    return false;
                }
                tag.next();
            }
        }
        true
    }
}

impl selectors::parser::NonTSPseudoClass for PseudoClass {
    type Impl = Impl;

    fn is_active_or_hover(&self) -> bool {
        matches!(self, Self::Active | Self::Hover)
    }

    /// What may follow one pseudo-element or another that takes state
    /// pseudo-classes: the user action ones, `:window-inactive`, a
    /// scrollbar part's, and the UA stylesheet's of a part. Which of them
    /// may follow which, [`may_follow`] says.
    fn is_user_action_state(&self) -> bool {
        matches!(
            self,
            Self::Active
                | Self::Hover
                | Self::Focus
                | Self::FocusVisible
                | Self::FocusWithin
                | Self::WindowInactive
                | Self::Scrollbar(_)
                | Self::Enabled
                | Self::Disabled
                | Self::InternalHostHasNativeLook
                | Self::InternalImageIsSized
                | Self::InternalImageIsBroken
        )
    }
}

/// Pseudo-elements: those whose style is computed with their element's
/// (`computed_style::PseudoId`), `::selection` (a highlight: its style is
/// the element's `HighlightStyle`, with nothing of its own to lay out), and
/// the parts of its scrollbars (`::-webkit-scrollbar-thumb`:
/// [`PseudoElement::scrollbar_part`]), and
/// those that are an element of the element's UA shadow tree (Blink's shadow
/// pseudo id): `::placeholder`, `::details-content` (which may have
/// `::before` and `::after` of its own: css-pseudo-4's element-backed
/// pseudo-elements), any `::-webkit-` one, and in the UA stylesheet any
/// `::-internal-` one
/// (the parts no author's selector names), by its name in ASCII lowercase
/// (Blink's
/// `kPseudoWebKitCustomElement`: `::-webkit-input-placeholder`,
/// `::-webkit-inner-spin-button`; one machopo makes no element for matches
/// nothing, and doesn't make the rule invalid).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PseudoElement {
    Before,
    After,
    Marker,
    Backdrop,
    Selection,
    Placeholder,
    DetailsContent,
    Webkit(Box<str>),
}

impl PseudoElement {
    /// The pseudo-element styled with its element; `None` for one that is
    /// an element of its own.
    pub fn id(&self) -> Option<computed_style::PseudoId> {
        match self {
            Self::Before => Some(computed_style::PseudoId::Before),
            Self::After => Some(computed_style::PseudoId::After),
            Self::Marker => Some(computed_style::PseudoId::Marker),
            Self::Backdrop => Some(computed_style::PseudoId::Backdrop),
            Self::Selection | Self::Placeholder | Self::DetailsContent | Self::Webkit(_) => None,
        }
    }

    /// What of its element's scrollbars it is, if it is: no element, and
    /// nothing with a box of its own.
    pub fn scrollbar_part(&self) -> Option<ScrollbarPart> {
        let Self::Webkit(name) = self else {
            return None;
        };
        Some(match &**name {
            "-webkit-resizer" => ScrollbarPart::Resizer,
            "-webkit-scrollbar" => ScrollbarPart::Bar,
            "-webkit-scrollbar-button" => ScrollbarPart::Button,
            "-webkit-scrollbar-corner" => ScrollbarPart::Corner,
            "-webkit-scrollbar-thumb" => ScrollbarPart::Thumb,
            "-webkit-scrollbar-track" => ScrollbarPart::Track,
            "-webkit-scrollbar-track-piece" => ScrollbarPart::TrackPiece,
            _ => return None,
        })
    }

    /// The shadow pseudo id of the UA shadow tree's element it is (Blink's
    /// `ShadowPseudoId`), which that element has as its `pseudo` attribute.
    pub fn shadow_pseudo_id(&self) -> Option<&str> {
        match self {
            Self::Placeholder => Some(PLACEHOLDER_PSEUDO_ID),
            Self::DetailsContent => Some(DETAILS_CONTENT_PSEUDO_ID),
            Self::Webkit(_) if self.scrollbar_part().is_some() => None,
            Self::Webkit(name) => Some(name),
            Self::Before | Self::After | Self::Marker | Self::Backdrop | Self::Selection => None,
        }
    }
}

/// The placeholder element's shadow pseudo id (Blink's
/// `shadow_element_names::kPseudoInputPlaceholder`).
pub const PLACEHOLDER_PSEUDO_ID: &str = "-webkit-input-placeholder";

/// `::details-content`'s shadow pseudo id: the slot of a `<details>`'
/// content.
pub const DETAILS_CONTENT_PSEUDO_ID: &str = "details-content";

/// The `::-webkit-` pseudo-elements Chrome knows (Blink's
/// `FeatureForWebKitCustomPseudoElement`), in order: `@supports
/// selector()` takes only these, though a style rule takes any.
const KNOWN_WEBKIT_PSEUDO_ELEMENTS: [&str; 59] = [
    "-webkit-calendar-picker-indicator",
    "-webkit-color-swatch",
    "-webkit-color-swatch-wrapper",
    "-webkit-date-and-time-value",
    "-webkit-datetime-edit",
    "-webkit-datetime-edit-ampm-field",
    "-webkit-datetime-edit-day-field",
    "-webkit-datetime-edit-fields-wrapper",
    "-webkit-datetime-edit-hour-field",
    "-webkit-datetime-edit-millisecond-field",
    "-webkit-datetime-edit-minute-field",
    "-webkit-datetime-edit-month-field",
    "-webkit-datetime-edit-second-field",
    "-webkit-datetime-edit-text",
    "-webkit-datetime-edit-week-field",
    "-webkit-datetime-edit-year-field",
    "-webkit-file-upload-button",
    "-webkit-inner-spin-button",
    "-webkit-input-placeholder",
    "-webkit-media-controls",
    "-webkit-media-controls-current-time-display",
    "-webkit-media-controls-enclosure",
    "-webkit-media-controls-fullscreen-button",
    "-webkit-media-controls-mute-button",
    "-webkit-media-controls-overlay-enclosure",
    "-webkit-media-controls-overlay-play-button",
    "-webkit-media-controls-panel",
    "-webkit-media-controls-play-button",
    "-webkit-media-controls-time-remaining-display",
    "-webkit-media-controls-timeline",
    "-webkit-media-controls-timeline-container",
    "-webkit-media-controls-toggle-closed-captions-button",
    "-webkit-media-controls-volume-slider",
    "-webkit-media-slider-container",
    "-webkit-media-slider-thumb",
    "-webkit-media-text-track-container",
    "-webkit-media-text-track-display",
    "-webkit-media-text-track-region",
    "-webkit-media-text-track-region-container",
    "-webkit-meter-bar",
    "-webkit-meter-even-less-good-value",
    "-webkit-meter-inner-element",
    "-webkit-meter-optimum-value",
    "-webkit-meter-suboptimum-value",
    "-webkit-progress-bar",
    "-webkit-progress-inner-element",
    "-webkit-progress-value",
    "-webkit-resizer",
    "-webkit-scrollbar",
    "-webkit-scrollbar-button",
    "-webkit-scrollbar-corner",
    "-webkit-scrollbar-thumb",
    "-webkit-scrollbar-track",
    "-webkit-scrollbar-track-piece",
    "-webkit-search-cancel-button",
    "-webkit-slider-container",
    "-webkit-slider-runnable-track",
    "-webkit-slider-thumb",
    "-webkit-textfield-decoration-container",
];

impl ToCss for PseudoElement {
    fn to_css<W: fmt::Write>(&self, dest: &mut W) -> fmt::Result {
        dest.write_str(match self {
            Self::Before => "::before",
            Self::After => "::after",
            Self::Marker => "::marker",
            Self::Backdrop => "::backdrop",
            Self::Selection => "::selection",
            Self::Placeholder => "::placeholder",
            Self::DetailsContent => "::details-content",
            Self::Webkit(name) => return write!(dest, "::{name}"),
        })
    }
}

impl selectors::parser::PseudoElement for PseudoElement {
    type Impl = Impl;

    fn is_before_or_after(&self) -> bool {
        matches!(self, Self::Before | Self::After)
    }

    /// A UA part (`::-webkit-inner-spin-button:hover`) and a scrollbar's,
    /// as Chrome, and `::selection`; not `::placeholder`. Which,
    /// [`may_follow`] says.
    fn accepts_state_pseudo_classes(&self) -> bool {
        matches!(
            self,
            Self::Webkit(_) | Self::Selection | Self::DetailsContent
        )
    }

    fn parses_as_element_backed(&self) -> bool {
        matches!(self, Self::DetailsContent)
    }

    /// Each of them but `::selection` and a scrollbar's parts, as Chrome
    /// (css-scoping 1: `::slotted()` takes the tree-abiding
    /// pseudo-elements; Chrome takes `::placeholder` too).
    fn valid_after_slotted(&self) -> bool {
        !matches!(self, Self::Selection) && self.scrollbar_part().is_none()
    }
}

/// Parses selectors, with `:is()` / `:where()` / `:has()`, `&` (CSS Nesting
/// parent selector), `of S` in `:nth-child()`, and shadow DOM's `:host`,
/// `:host()` and `::slotted()`; no `::part()` or `:host-context()`. The UA
/// stylesheet's also takes the `:-internal-` pseudo-classes and the `svg|`
/// namespace prefix, and HTML's namespace is its default, which a page's
/// doesn't (Blink's `CSSParserMode` `kUASheetMode`; a page's has no
/// `@namespace`).
pub struct SelectorParser {
    user_agent: bool,
}

impl SelectorParser {
    pub const AUTHOR: Self = Self { user_agent: false };
    pub const USER_AGENT: Self = Self { user_agent: true };
}

impl<'i> selectors::parser::Parser<'i> for SelectorParser {
    type Impl = Impl;
    type Error = SelectorParseErrorKind<'i>;

    fn parse_host(&self) -> bool {
        true
    }

    fn parse_slotted(&self) -> bool {
        true
    }

    fn parse_is_and_where(&self) -> bool {
        true
    }

    fn parse_has(&self) -> bool {
        true
    }

    fn parse_nth_child_of(&self) -> bool {
        true
    }

    fn parse_parent_selector(&self) -> bool {
        true
    }

    /// The UA stylesheet's selectors are HTML's, as Chrome's `html.css`
    /// declares it the default namespace: an element of another with an
    /// HTML element's name (`createElementNS("not-html", "button")`) takes
    /// none of its rules. A page's stylesheet has no `@namespace`, so any.
    fn default_namespace(&self) -> Option<CssIdent> {
        self.user_agent
            .then(|| CssIdent::from("http://www.w3.org/1999/xhtml"))
    }

    /// In the UA stylesheet, `svg|` is SVG's namespace, for the rules of
    /// Chrome's `svg.css` (which declares it the default namespace). A
    /// page's stylesheet has no `@namespace`, so no prefix.
    fn namespace_for_prefix(&self, prefix: &CssIdent) -> Option<CssIdent> {
        (self.user_agent && prefix.0 == "svg").then(|| CssIdent::from("http://www.w3.org/2000/svg"))
    }

    /// `::before`, `::after`, `::marker`, `::selection`, `::placeholder`,
    /// `::details-content`, any `::-webkit-` one, and in the UA stylesheet any `::-internal-`
    /// one; `selectors` sends the CSS 2 single-colon forms of the first two
    /// here too (not `:marker`). Not `::-moz-selection`: as in Chrome, it
    /// makes its rule invalid.
    fn parse_pseudo_element(
        &self,
        location: SourceLocation,
        name: CowRcStr<'i>,
    ) -> Result<PseudoElement, cssparser::ParseError<'i, Self::Error>> {
        if name.eq_ignore_ascii_case("before") {
            Ok(PseudoElement::Before)
        } else if name.eq_ignore_ascii_case("after") {
            Ok(PseudoElement::After)
        } else if name.eq_ignore_ascii_case("marker") {
            Ok(PseudoElement::Marker)
        } else if name.eq_ignore_ascii_case("backdrop") {
            Ok(PseudoElement::Backdrop)
        } else if name.eq_ignore_ascii_case("selection") {
            Ok(PseudoElement::Selection)
        } else if name.eq_ignore_ascii_case("placeholder") {
            Ok(PseudoElement::Placeholder)
        } else if name.eq_ignore_ascii_case("details-content") {
            Ok(PseudoElement::DetailsContent)
        } else if ["-webkit-", "-internal-"]
            .into_iter()
            .filter(|prefix| self.user_agent || *prefix == "-webkit-")
            .any(|prefix| {
                name.len() > prefix.len()
                    && name
                        .get(..prefix.len())
                        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
            })
        {
            Ok(PseudoElement::Webkit(name.to_ascii_lowercase().into()))
        } else {
            Err(
                location.new_custom_error(SelectorParseErrorKind::UnsupportedPseudoClassOrElement(
                    name,
                )),
            )
        }
    }

    fn parse_non_ts_pseudo_class(
        &self,
        location: SourceLocation,
        name: CowRcStr<'i>,
    ) -> Result<PseudoClass, cssparser::ParseError<'i, Self::Error>> {
        if self.user_agent {
            if name.eq_ignore_ascii_case("-internal-list-box") {
                return Ok(PseudoClass::InternalListBox);
            }
            if name.eq_ignore_ascii_case("-internal-multi-select-focus") {
                return Ok(PseudoClass::InternalMultiSelectFocus);
            }
            if name.eq_ignore_ascii_case("-internal-details-summary") {
                return Ok(PseudoClass::InternalDetailsSummary);
            }
            if name.eq_ignore_ascii_case("-internal-shadow-host-has-non-auto-appearance") {
                return Ok(PseudoClass::InternalHostHasNativeLook);
            }
            if name.eq_ignore_ascii_case("-internal-image-is-sized") {
                return Ok(PseudoClass::InternalImageIsSized);
            }
            if name.eq_ignore_ascii_case("-internal-image-is-broken") {
                return Ok(PseudoClass::InternalImageIsBroken);
            }
        }
        PseudoClass::ALL
            .iter()
            .find(|(_, n)| name.eq_ignore_ascii_case(n))
            .map(|(pc, _)| pc.clone())
            .ok_or_else(|| {
                location.new_custom_error(SelectorParseErrorKind::UnsupportedPseudoClassOrElement(
                    name,
                ))
            })
    }

    /// `:dir()`, with an identifier; `:lang()`, with a comma-separated list of identifiers and strings
    /// (selectors-4; Blink's `CSSSelectorParser::ConsumePseudo` takes the
    /// list too).
    fn parse_non_ts_functional_pseudo_class<'t>(
        &self,
        name: CowRcStr<'i>,
        parser: &mut Parser<'i, 't>,
        _after_part: bool,
    ) -> Result<PseudoClass, cssparser::ParseError<'i, Self::Error>> {
        if name.eq_ignore_ascii_case("dir") {
            let direction = parser.expect_ident()?;
            return Ok(PseudoClass::Dir(direction.as_ref().into()));
        }
        if !name.eq_ignore_ascii_case("lang") {
            return Err(parser.new_custom_error(
                SelectorParseErrorKind::UnsupportedPseudoClassOrElement(name),
            ));
        }
        let ranges = parser.parse_comma_separated(|input| {
            let location = input.current_source_location();
            let (range, quoted) = match input.next()? {
                cssparser::Token::Ident(range) => (range, false),
                cssparser::Token::QuotedString(range) => (range, true),
                token => return Err(location.new_unexpected_token_error(token.clone())),
            };
            Ok(LangRange {
                range: range.as_ref().to_owned(),
                quoted,
            })
        })?;
        Ok(PseudoClass::Lang(ranges.into()))
    }
}

/// Whether `text` is one complex selector that `@supports selector()`
/// takes (css-conditional 4): not a list, and none of its own
/// `::-webkit-` pseudo-elements unknown to Chrome (Blink's
/// `CSSSelectorParser::ContainsUnknownWebkitPseudoElements`, which looks
/// past no `:is()`).
pub fn supports_selector(text: &str) -> bool {
    let Some(list) = parse_selector_list(text) else {
        return false;
    };
    let [selector] = list.slice() else {
        return false;
    };
    selector
        .iter_raw_match_order()
        .all(|component| match component {
            Component::PseudoElement(PseudoElement::Webkit(name)) => {
                KNOWN_WEBKIT_PSEUDO_ELEMENTS.binary_search(&&**name).is_ok()
            }
            _ => true,
        })
}

/// A selector list, as `querySelector` and top-level `selectorText` take it:
/// `None` unless all of `text` is a valid selector list (the DOM's
/// `SyntaxError`).
pub fn parse_selector_list(text: &str) -> Option<SelectorList<Impl>> {
    parse_selector_list_relative(text, ParseRelative::No)
}

/// A selector list as a nested style rule's `selectorText` takes it: accepts
/// relative selectors and prepends an implicit `&` where absent
/// (`ParseRelative::ForNesting`).
pub fn parse_nested_selector_list(text: &str) -> Option<SelectorList<Impl>> {
    parse_selector_list_relative(text, ParseRelative::ForNesting)
}

/// A selector list as a style rule directly inside `@scope` takes it: accepts
/// relative selectors and prepends an implicit `:scope` descendant combinator
/// where absent (`ParseRelative::ForScope`, CSSWG #10196).
pub fn parse_scoped_selector_list(text: &str) -> Option<SelectorList<Impl>> {
    parse_selector_list_relative(text, ParseRelative::ForScope)
}

fn parse_selector_list_relative(text: &str, relative: ParseRelative) -> Option<SelectorList<Impl>> {
    let mut input = ParserInput::new(text);
    let mut parser = Parser::new(&mut input);
    let list = parse_list_relative(&SelectorParser::AUTHOR, &mut parser, relative).ok()?;
    parser.expect_exhausted().ok()?;
    Some(list)
}

/// A selector list as `parser` takes it, [`check_list`]ed: what a top-level
/// style rule's prelude and [`parse_selector_list`] parse.
pub fn parse_list<'i>(
    parser: &SelectorParser,
    input: &mut Parser<'i, '_>,
) -> Result<SelectorList<Impl>, cssparser::ParseError<'i, SelectorParseErrorKind<'i>>> {
    parse_list_relative(parser, input, ParseRelative::No)
}

/// A selector list parsed under `relative` (`ParseRelative::No` at top level,
/// `ParseRelative::ForNesting` inside a style rule, `ParseRelative::ForScope`
/// inside `@scope`) and [`check_list`]ed.
pub fn parse_list_relative<'i>(
    parser: &SelectorParser,
    input: &mut Parser<'i, '_>,
    relative: ParseRelative,
) -> Result<SelectorList<Impl>, cssparser::ParseError<'i, SelectorParseErrorKind<'i>>> {
    let location = input.current_source_location();
    let list = SelectorList::parse(parser, input, relative)?;
    if !check_list(&list) {
        return Err(location.new_custom_error(SelectorParseErrorKind::InvalidState));
    }
    Ok(list)
}

/// Parses an unforgiving `<scope-start>` or `<scope-end>` selector list
/// (CSSWG #10042), rejecting empty lists and any pseudo-elements (`::before`,
/// `::slotted()`, etc.).
pub fn parse_scope_prelude_list<'i>(
    parser: &SelectorParser,
    input: &mut Parser<'i, '_>,
    relative: ParseRelative,
) -> Result<SelectorList<Impl>, cssparser::ParseError<'i, SelectorParseErrorKind<'i>>> {
    let location = input.current_source_location();
    let list = parse_list_relative(parser, input, relative)?;
    if list_has_pseudo_element(&list) {
        return Err(location.new_custom_error(SelectorParseErrorKind::InvalidState));
    }
    Ok(list)
}

/// Whether any selector in `list` contains a pseudo-element or `::slotted()`,
/// which are forbidden in `@scope` `<scope-start>` and `<scope-end>` preludes.
fn list_has_pseudo_element(list: &SelectorList<Impl>) -> bool {
    list.slice().iter().any(selector_has_pseudo_element)
}

fn selector_has_pseudo_element(selector: &selectors::parser::Selector<Impl>) -> bool {
    selector
        .iter_raw_match_order()
        .any(|component| match component {
            Component::PseudoElement(_) | Component::Slotted(_) | Component::Part(_) => true,
            Component::Is(inner) | Component::Where(inner) | Component::Negation(inner) => {
                list_has_pseudo_element(inner)
            }
            Component::Host(Some(inner)) => selector_has_pseudo_element(inner),
            _ => false,
        })
}

/// The part of its element's scrollbars `selector` is for, if it is for
/// one, and how many of its components, in match order, say so: the part's
/// own compound and the combinator left of it. The rest is the element's.
pub fn scrollbar_part(selector: &Selector<Impl>) -> Option<(ScrollbarPart, usize)> {
    let part = selector.pseudo_element()?.scrollbar_part()?;
    let combinator = selector.iter_raw_match_order().position(|component| {
        matches!(component, Component::Combinator(Combinator::PseudoElement))
    })?;
    Some((part, combinator.saturating_add(1)))
}

/// `selector`'s components in match order, but for what it says of a part
/// of its element's scrollbars (the `:hover` of `a::-webkit-scrollbar:hover`
/// is the bar's): what a change of an element can change.
pub fn element_components(selector: &Selector<Impl>) -> std::slice::Iter<'_, Component<Impl>> {
    let mut components = selector.iter_raw_match_order();
    if let Some((_, part)) = scrollbar_part(selector) {
        components.by_ref().take(part).for_each(drop);
    }
    components
}

/// Whether a pseudo-class `selectors` takes after any pseudo-element that
/// takes states may follow `pseudo`, as Chrome has it (Blink's
/// `IsPseudoClassValidAfterPseudoElement`): after `::selection`,
/// `:window-inactive` alone; after a scrollbar's part, what a scrollbar can
/// be and neither focus; after another, the user action ones.
fn may_follow(pseudo: &PseudoElement, class: &PseudoClass) -> bool {
    use PseudoClass::{Active, Disabled, Enabled, Hover, Scrollbar, WindowInactive};
    if *pseudo == PseudoElement::Selection {
        return *class == WindowInactive;
    }
    if pseudo.scrollbar_part().is_some() {
        return matches!(
            class,
            Active | Hover | WindowInactive | Enabled | Disabled | Scrollbar(_)
        );
    }
    !matches!(class, Enabled | Disabled | Scrollbar(_))
}

/// What `selectors` takes but Chrome doesn't: a pseudo-class after a
/// pseudo-element that it may not follow ([`may_follow`]), in a `:not()`
/// too, and a pseudo-element after a scrollbar's part.
fn check_list(list: &SelectorList<Impl>) -> bool {
    list.slice().iter().all(|selector| {
        let mut iter = selector.iter();
        loop {
            let compound: Vec<&Component<Impl>> = iter.by_ref().collect();
            let mut pseudos = compound.iter().filter_map(|component| match component {
                Component::PseudoElement(pseudo) => Some(pseudo),
                _ => None,
            });
            if let Some(pseudo) = pseudos.next()
                && !compound.iter().all(|component| follows(component, pseudo))
            {
                return false;
            }
            if iter.next_sequence().is_none() {
                return true;
            }
        }
    })
}

/// Whether `component`, of `pseudo`'s compound, may be there. `:is()` and
/// `:where()` forgive what may not: it stays in them and matches nothing.
fn follows(component: &Component<Impl>, pseudo: &PseudoElement) -> bool {
    match component {
        Component::NonTSPseudoClass(class) => may_follow(pseudo, class),
        Component::Negation(list) => list.slice().iter().all(|selector| {
            selector
                .iter_raw_match_order()
                .all(|component| follows(component, pseudo))
        }),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use cssparser::{Parser, ParserInput, ToCss};

    use super::{CssIdent, IdentAtom, SelectorParser};

    /// The UA stylesheet's own pseudo-classes read back as written, for
    /// DevTools.
    #[test]
    fn the_ua_stylesheets_pseudo_classes_read_back() {
        for text in [
            ":-internal-list-box",
            ":-internal-multi-select-focus",
            ":-internal-details-summary",
            "::-webkit-meter-bar:-internal-shadow-host-has-non-auto-appearance",
            "::-webkit-meter-bar:-internal-image-is-sized:-internal-image-is-broken",
        ] {
            let mut input = ParserInput::new(text);
            let list = super::SelectorList::parse(
                &SelectorParser::USER_AGENT,
                &mut Parser::new(&mut input),
                super::ParseRelative::No,
            )
            .unwrap_or_else(|_| panic!("{text}"));
            assert_eq!(list.to_css_string(), text);
        }
    }

    /// A number is the thread's that set it: another serial (another
    /// thread's) finds none, nor does 0 (no thread), and a copy keeps it.
    #[test]
    fn an_ident_atom_is_one_threads() {
        let atom = IdentAtom::default();
        assert_eq!(atom.get(1), None);
        atom.set(3, 42);
        assert_eq!(atom.get(3), Some(42));
        assert_eq!(atom.get(4), None);
        assert_eq!(atom.get(0), None);
        atom.set(4, 7);
        assert_eq!((atom.get(3), atom.get(4)), (None, Some(7)));
        assert_eq!(atom.clone().get(4), Some(7));
        // Equal by its text alone.
        let numbered = CssIdent::from("a");
        numbered.1.set(1, 5);
        assert_eq!(numbered, CssIdent::from("a"));
    }
}
