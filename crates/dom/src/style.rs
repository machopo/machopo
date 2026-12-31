//! What the DOM keeps for style and layout (Blink's `Node`'s style and
//! layout flags, `Element`'s computed style and `ElementData`,
//! `DOMNodeIds`): what changed since they last looked, set as the tree
//! changes and marked up the ancestors to the first marked already, so
//! that style and layout go down only where something did; each element's
//! style, which the style phase writes and layout reads; and the ids that
//! code off the heap names nodes by.
//!
//! Only a connected node (one in a document's tree, Blink's
//! `kIsConnectedFlag`) is marked: a tree built apart is styled whole as it
//! is inserted (its root needs its style computed again, with its
//! subtree), so building one marks nothing. Inserting into a connected
//! tree walks the inserted subtree (Blink's `InsertedInto`), to set it
//! connected and find the stylesheets that came; removing walks it again.
//!
//! An element's style is in a `TokenCell` (the thread's `LocalToken`):
//! read as a reference with the token shared, written with it exclusive,
//! so that no write overlaps a read, with no count and no flag a borrow.

use std::cell::Cell;
use std::num::NonZeroU64;
use std::ops::BitOr;
use std::sync::Arc;

use computed_style::{ComputedStyle, Display, PseudoStyles};
use css::CssPropertyValueSet;
use elise::{External, Gc, GcObject, HeapVector, LocalToken, Member, TokenCell};
use gfx::NodeId;

use crate::has_arguments::{HasArguments, changed_classes, lowercase};
use crate::{
    CssStyleDeclaration, Cx, DomStringMap, DomTokenList, NameId, Node, NodeKind, NodeRareData,
    NodeRef, QualifiedName, SlotData, names, sites,
};

/// A node's: it is in a document's tree (DOM's "connected").
pub(crate) const CONNECTED: u32 = 1 << 11;
/// An element's: its `class` attribute changed since its classes were made
/// (`Cx::class_names` makes them again).
const CLASSES_STALE: u32 = 1 << 25;
/// An element's: it has had an `id` attribute (Blink's `ElementData`'s
/// `HasID`), so that a subtree coming and going looks for ids only on
/// elements that may have one. Set as one is added, not cleared: changing
/// an attribute of an element out of a document's tree (most) then does
/// nothing more for ids.
pub(crate) const HAS_ID: u32 = 1 << 26;

const AUTOFOCUS_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::local::AUTOFOCUS);
const NONCE_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::local::NONCE);
/// An element's: its data holds its `style` attribute's declarations
/// (`ElementData::inline_style`), so that a change of the attribute
/// clears them. Changing an attribute of any other element looks at this
/// bit alone.
const HAS_INLINE_STYLE: u32 = 1 << 27;
/// An element's: its declarations changed through CSSOM since its `style`
/// attribute was last written (Blink's `style_attribute_is_dirty_`): the
/// attribute is serialized from them when it is next read.
pub(crate) const STYLE_ATTRIBUTE_DIRTY: u32 = 1 << 28;
/// An element's: it is in its document's `:hover` chain, the hover element
/// or an ancestor of it; in its `:active` chain (Blink's `IsHovered`,
/// `IsActive`). Selector matching reads them.
pub(crate) const HOVERED: u32 = 1 << 30;
pub(crate) const ACTIVE: u32 = 1 << 31;
/// An element's (a document's own bits there are for documents only): it
/// is its document's focused element or an ancestor of it (`FOCUS_CHAIN`,
/// whatever the page's focus); and what matches while the page has the
/// system's focus: `:focus` (`FOCUSED`), `:focus-within` (`FOCUS_WITHIN`),
/// `:focus-visible` (`FOCUS_VISIBLE`) (Blink's `IsFocused`,
/// `HasFocusWithin`).
pub(crate) const FOCUS_CHAIN: u32 = 1 << 3;
pub(crate) const FOCUSED: u32 = 1 << 4;
pub(crate) const FOCUS_WITHIN: u32 = 1 << 5;
pub(crate) const FOCUS_VISIBLE: u32 = 1 << 6;
pub(crate) const FOCUS_BITS: u32 = FOCUS_CHAIN | FOCUSED | FOCUS_WITHIN | FOCUS_VISIBLE;
/// Where a node's `StyleFlags` and `LayoutTreeFlags` are in its flags.
/// `LayoutTreeFlags::CONTROL_STATE_CHANGED`, in `Node::more`.
const CONTROL_STATE: u8 = 1;
/// An element's (in `Node::more`): it has had a `style` attribute or CSSOM
/// inline style. Set monotonically so `Cx::inline_style` skips both
/// `ElementData` and attribute scans on elements without one.
const HAS_STYLE_ATTRIBUTE: u8 = 1 << 3;
/// An element's (in `Node::more`): `ElementStyle::presentation` holds its
/// current presentational hints (Blink's inverted
/// `presentation_attribute_style_is_dirty_`). Cleared whenever a non-`id`/
/// `class`/`style` attribute changes or its directionality flips.
pub(crate) const PRESENTATION_VALID: u8 = 1 << 4;
/// An element's (in `Node::more`): it currently has at least one active
/// animation target (`ElementAnimationsData::targets[0..4]`) or `moved_on`
/// set (`animations`). Lets style skip `NodeRareData` lookups on the vast
/// majority of elements that have no active animations.
pub(crate) const HAS_ANIMATIONS: u8 = 1 << 5;
/// An element's (in `Node::more`): at least one of its pseudo-elements
/// (`::before`, `::after`, `::marker`, `targets[1..4]`) has active
/// animations. Lets style skip canceling absent pseudo-element animations.
pub(crate) const HAS_PSEUDO_ANIMATIONS: u8 = 1 << 6;
/// An element's (in `Node::more`): at least one styled child took a
/// non-inherited property via explicit `inherit` (Blink's
/// `ChildHasExplicitInheritance`). Cleared lazily if a scan finds none.
const CHILD_HAS_EXPLICIT_INHERITANCE: u8 = 1 << 7;

/// An element's (in `Node::recalc`): Pass 1 invalidation marked this node
/// alone for restyle (`StyleFlags::LOCAL_STYLE_RECALC`, Blink's
/// `StyleChangeType::kLocalStyleChange`).
const LOCAL_RECALC: u8 = 1 << 0;

const STYLE_SHIFT: u32 = 12;
const LAYOUT_SHIFT: u32 = 20;
/// A new node's: it was never styled.
pub(crate) const NEW: u32 = StyleFlags::NEEDS_STYLE_RECALC.0 << STYLE_SHIFT;
/// Own style dirty bits (everything in `StyleFlags` except
/// `CHILD_NEEDS_STYLE_RECALC`). A connected node that already carries one of
/// these and whose immediate `style_parent` already carries
/// `CHILD_NEEDS_STYLE_RECALC` is already covered by its document's
/// `style_recalc_root`.
const OWN_DIRTY_STYLE_MASK: u32 =
    (StyleFlags::ALL & !StyleFlags::CHILD_NEEDS_STYLE_RECALC.0) << STYLE_SHIFT;

/// The `class` attribute (no namespace, no prefix).
const CLASS_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::CLASS);
const ID_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::ID);
pub(crate) const STYLE_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::local::STYLE);
const CONTENTEDITABLE_ATTRIBUTE: QualifiedName =
    QualifiedName::plain(names::local::CONTENTEDITABLE);
const DIR_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::local::DIR);
const VALUE_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::local::VALUE);
const TYPE_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::local::TYPE);
const LINK_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::local::LINK);
const ALINK_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::local::ALINK);
const INERT_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::local::INERT);
const OPEN_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::local::OPEN);
const CLOSEDBY_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::local::CLOSEDBY);
const POPOVER_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::local::POPOVER);
const POPOVERTARGET_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::local::POPOVERTARGET);

/// The elements whose sheets are their document's: HTML's and SVG's
/// `<style>`, and `<link>`.
const STYLE_ELEMENT: QualifiedName = QualifiedName::html(names::local::STYLE);
const SVG_STYLE_ELEMENT: QualifiedName = QualifiedName::svg(names::local::STYLE);
const LINK_ELEMENT: QualifiedName = QualifiedName::html(names::local::LINK);
const HTML_DIALOG: QualifiedName = QualifiedName::html(names::local::DIALOG);
const HTML_DETAILS: QualifiedName = QualifiedName::html(names::local::DETAILS);

/// What changed of a node for style since the style phase last looked
/// (Blink's `NodeFlags` for style recalc), a bit each. A node whose flags
/// are clear, and whose ancestors' are too, needs no style recalc.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StyleFlags(u32);

impl StyleFlags {
    pub const CLEAN: Self = Self(0);
    /// This node and its subtree need their style computed again
    /// (`kNeedsStyleRecalc` with `kSubtreeStyleChange`): new, or inserted.
    pub const NEEDS_STYLE_RECALC: Self = Self(1);
    /// Something below has a flag set (`kChildNeedsStyleRecalc`): the
    /// style phase goes down this way. Every ancestor of a marked node has
    /// it.
    pub const CHILD_NEEDS_STYLE_RECALC: Self = Self(1 << 1);
    /// Children were inserted or removed: what structural selectors
    /// (siblings, `:nth-child`, `:empty`) match below or on it may have
    /// changed.
    pub const CHILDREN_CHANGED: Self = Self(1 << 2);
    /// A child text node switched between empty and non-empty: affects
    /// `:empty` (and `:empty + ...` siblings) on this element without
    /// invalidating element-index structural selectors (`:nth-child`, etc.).
    pub const EMPTY_CHANGED: Self = Self(1 << 3);
    /// A document's: its stylesheets may have changed (a `<style>` or a
    /// `<link>` came, went or changed), so the style phase collects them
    /// again (Blink's `StyleEngine::MarkTreeScopeDirty`).
    pub const STYLE_SHEETS_CHANGED: Self = Self(1 << 4);
    /// This element's attributes changed, which in its `AttributeChanges`
    /// (`Cx::take_attribute_changes`): styled again, its subtree only if a
    /// rule for elements below uses one of them or what they inherit
    /// changed.
    pub const ATTRIBUTES_CHANGED: Self = Self(1 << 5);
    /// A sibling before it came or went, or the one just before changed
    /// its attributes (Blink's `CheckForSiblingStyleChanges`' node after
    /// the change): what matches it by position (`+`, `~`, `:nth-child`)
    /// may change.
    pub const FOLLOWS_CHANGE: Self = Self(1 << 6);
    /// A sibling after it came or went: `:last-child` and the like may
    /// match it otherwise.
    pub const PRECEDES_CHANGE: Self = Self(1 << 7);
    /// This node alone needs its style computed again (`kLocalStyleChange`),
    /// written by Pass 1 invalidation and consumed by Pass 2 restyle: stored
    /// in `Node::recalc` (`LOCAL_RECALC`), not the flag word.
    pub const LOCAL_STYLE_RECALC: Self = Self(1 << 8);
    /// Input flags that require Pass 1 invalidation expansion before Pass 2.
    pub const INVALIDATION_MASK: Self = Self(
        Self::CHILDREN_CHANGED.0
            | Self::EMPTY_CHANGED.0
            | Self::ATTRIBUTES_CHANGED.0
            | Self::FOLLOWS_CHANGE.0
            | Self::PRECEDES_CHANGE.0,
    );
    /// The 8 bits packed into `Node::flags` at `STYLE_SHIFT`.
    const ALL: u32 = (1 << 8) - 1;

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub fn is_clean(self) -> bool {
        self.0 == 0
    }
}

impl BitOr for StyleFlags {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// What changed of a node for its boxes since layout last looked (Blink's
/// `NeedsReattachLayoutTree` and the like), a bit each: set as the tree
/// changes and by the style phase, read and cleared by layout.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LayoutTreeFlags(u32);

impl LayoutTreeFlags {
    pub const CLEAN: Self = Self(0);
    /// Its boxes, and its subtree's, are built again (inserted, or a text
    /// whose data changed).
    pub const NEEDS_REATTACH: Self = Self(1);
    /// Children were inserted or removed.
    pub const CHILDREN_CHANGED: Self = Self(1 << 1);
    /// Its computed style changed (`Cx::set_style_changed`).
    pub const STYLE_CHANGED: Self = Self(1 << 2);
    /// Its pseudo-elements' styles changed.
    pub const PSEUDO_STYLES_CHANGED: Self = Self(1 << 3);
    /// Something below has a flag set: layout goes down this way.
    pub const CHILD_NEEDS_UPDATE: Self = Self(1 << 4);
    /// A state its native look shows changed (checked, disabled,
    /// hovered...: `AttributeChanges::LOOK`): painted again (Blink's
    /// `LayoutTheme::ControlStateChanged`). In `Node::more`
    /// (`CONTROL_STATE`), not the flag word.
    pub const CONTROL_STATE_CHANGED: Self = Self(1 << 5);
    /// Those in the flag word.
    const ALL: u32 = (1 << 5) - 1;

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn is_clean(self) -> bool {
        self.0 == 0
    }
}

impl BitOr for LayoutTreeFlags {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// What changed of an element's attributes since the style phase last
/// looked (`StyleFlags::ATTRIBUTES_CHANGED`): each attribute's local name
/// set or removed, each class added or removed, and the ids it had and
/// has; and the user action states (`:hover`, `:active`) it entered or
/// left. The style phase reads it to tell whether rules for elements below
/// may match otherwise (Blink's `ClassChangedForElement`,
/// `IdChangedForElement`, `AttributeChangedForElement` and
/// `PseudoStateChanged` ask the rules at once, but the DOM doesn't know
/// them).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AttributeChanges {
    pub attributes: Vec<NameId>,
    pub classes: Vec<Box<str>>,
    pub ids: Vec<Box<str>>,
    /// The states (`HOVER`, `CHECKED`...), a bit each.
    pub states: u32,
}

impl AttributeChanges {
    /// `states`' bits.
    pub const HOVER: u32 = 1 << 0;
    pub const ACTIVE: u32 = 1 << 1;
    pub const FOCUS: u32 = 1 << 2;
    pub const FOCUS_WITHIN: u32 = 1 << 3;
    pub const FOCUS_VISIBLE: u32 = 1 << 4;
    /// `:defined`: its custom element state came to be, or stopped being,
    /// uncustomized or custom.
    pub const DEFINED: u32 = 1 << 5;
    /// The form's (what an attribute's change doesn't say): `:checked`, an
    /// input's checkedness; `:indeterminate`, a checkbox's indeterminate or
    /// a radio button's group's checkedness; `:disabled`, `:enabled` and
    /// `:read-write`, a fieldset ancestor's disabling; `:placeholder-shown`,
    /// an input's value; `:default`, a form's default button.
    pub const CHECKED: u32 = 1 << 6;
    pub const INDETERMINATE: u32 = 1 << 7;
    pub const DISABLED: u32 = 1 << 8;
    pub const VALUE: u32 = 1 << 9;
    pub const DEFAULT: u32 = 1 << 10;
    /// `:open`: a select's popup opened or closed.
    pub const OPEN: u32 = 1 << 11;
    /// `:-internal-multi-select-focus`: the option the keys moved a list
    /// box's end to without selecting it.
    pub const MULTI_SELECT_FOCUS: u32 = 1 << 12;
    /// `:target`: its document's target element changed.
    pub const TARGET: u32 = 1 << 13;
    /// `:required`, `:optional`: DevTools forced one or stopped (the DOM's
    /// changes of them are of attributes).
    pub const REQUIRED: u32 = 1 << 14;
    /// `:dir()`: its directionality changed other than by its own `dir`
    /// (an `auto` element's text, a parent's, its value).
    pub const DIRECTIONALITY: u32 = 1 << 15;
    /// `:valid`, `:invalid`: a candidate control's validity (or candidacy), or
    /// a `<form>` / `<fieldset>`'s descendant validity, may have changed.
    pub const VALIDITY: u32 = 1 << 16;
    /// `:in-range`, `:out-of-range`: a candidate numeric `<input>`'s range
    /// limitations, candidacy, or bounds check may have changed.
    pub const RANGE: u32 = 1 << 17;
    /// `:user-valid`, `:user-invalid`: a candidate control's user validity
    /// flag flipped, or its validity (or candidacy) changed while interacted.
    pub const USER_VALIDITY: u32 = 1 << 18;
    /// `:modal`: a `<dialog>` or fullscreen element entered or left modal
    /// top-layer state.
    pub const MODAL: u32 = 1 << 19;
    /// `:popover-open`: an element opened or closed as a popover.
    pub const POPOVER_OPEN: u32 = 1 << 20;
    /// `:fullscreen`: an element entered or left fullscreen top-layer state.
    pub const FULLSCREEN: u32 = 1 << 21;
    /// `:has()`: something one of the element's own looked at changed (for
    /// Blink, a change of `kPseudoHas`).
    pub const HAS: u32 = 1 << 22;
    /// The user action pseudo-classes': none is an element's as it comes
    /// into a tree.
    pub const USER_ACTION: u32 =
        Self::HOVER | Self::ACTIVE | Self::FOCUS | Self::FOCUS_WITHIN | Self::FOCUS_VISIBLE;
    /// The states a form control's native look shows (`ControlState`'s:
    /// hovered, pressed and focused as itself, checked, indeterminate,
    /// disabled as its control).
    pub(crate) const LOOK: u32 = Self::HOVER
        | Self::ACTIVE
        | Self::FOCUS
        | Self::CHECKED
        | Self::INDETERMINATE
        | Self::DISABLED;

    /// Attribute `name` changed from `old` to `new` (none: there was none,
    /// or is none now).
    fn note(&mut self, name: QualifiedName, old: Option<&str>, new: Option<&str>) {
        fn add(list: &mut Vec<Box<str>>, value: &str) {
            if !list.iter().any(|v| &**v == value) {
                list.push(value.into());
            }
        }
        let local = name.local();
        if !self.attributes.contains(&local) {
            self.attributes.push(local);
        }
        if name.is(names::NONE, names::ID) && old != new {
            for id in [old, new].into_iter().flatten() {
                add(&mut self.ids, id);
            }
        }
        if name.is(names::NONE, names::CLASS) {
            fn classes(value: Option<&str>) -> Vec<&str> {
                value.map_or_else(Vec::new, |value| value.split_ascii_whitespace().collect())
            }
            let (old, new) = (classes(old), classes(new));
            for class in old.iter().filter(|c| !new.contains(c)) {
                add(&mut self.classes, class);
            }
            for class in new.iter().filter(|c| !old.contains(c)) {
                add(&mut self.classes, class);
            }
        }
    }
}

/// An element's style, as the style phase worked it out (Blink's
/// `Element::computed_style_` and `ElementData`'s inline and presentation
/// attribute styles): written by it, read by layout and paint.
#[derive(Default)]
pub struct ElementStyle {
    pub computed: Option<Arc<ComputedStyle>>,
    /// Its pseudo-elements' styles; none while it has none.
    pub pseudo: Option<Box<PseudoStyles>>,
    /// Its `style` attribute's declarations, as the style phase parsed them
    /// (`AttributeChanges` says when it changed).
    pub inline: Option<Arc<CssPropertyValueSet>>,
    /// Its presentation attributes' declarations and a digest of the
    /// attributes they are of (`None` when omitted from MPC, e.g. long
    /// `<path d>`).
    pub presentation: Option<(Arc<CssPropertyValueSet>, Option<NonZeroU64>)>,
}

/// A class of an element's `class` attribute (Blink's `SpaceSplitString`
/// of `AtomicString`s): its name's number as written, and ASCII
/// lowercase (a quirks mode document matches classes ASCII
/// case-insensitively, and a rule index buckets by the lowercase one),
/// and its `css::selector::name_hash` (what the ancestor bloom filter
/// takes it by).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassName {
    pub name: NameId,
    pub lower: NameId,
    pub hash: u32,
}

/// What style reads of a document's elements (Blink's `RuleFeatureSet`, as
/// `StyleEngine::AttributeChangedForElement`, `ClassChangedForElement` and
/// `PseudoStateChanged` ask it at once): the names some rule of its sheets
/// uses of an element, anywhere in a selector, and those style reads
/// besides (presentational hints, `style`, `attr()`, `lang`). A change of
/// none of them is neither noted nor marked for the style phase. Style
/// gives them (`Cx::set_style_names`) as its sheets change; a document with
/// none hasn't been styled, and is styled whole when it is: no change of
/// it is noted.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StyleNames {
    /// Attributes' local names, as written and ASCII lowercase.
    pub attributes: rustc_hash::FxHashSet<NameId>,
    /// Classes, by their names ASCII lowercase.
    pub classes: rustc_hash::FxHashSet<NameId>,
    /// Ids, ASCII lowercase.
    pub ids: rustc_hash::FxHashSet<Box<str>>,
    /// `AttributeChanges`' state bits.
    pub states: u32,
    /// What the arguments of the `:has()`s that look at the document's own
    /// tree ask of elements, those of its shadow trees' too
    /// (`:host(:has(...))`). The names above aren't theirs: a change that
    /// counts for one isn't noted of its element, but of those whose
    /// `:has()` looked at it.
    pub has: HasArguments,
    /// The same of those that look at its shadow trees, whichever's sheet
    /// they are in.
    pub shadow_has: HasArguments,
}

impl StyleNames {
    /// Whether attribute `name`'s change from `old` to `new` is one style
    /// reads: its name, a class that came or went, an old or new id.
    fn uses(&self, name: QualifiedName, old: Option<&str>, new: Option<&str>) -> bool {
        if self.attributes.contains(&name.local()) {
            return true;
        }
        if name.is(names::NONE, names::CLASS) {
            return !self.classes.is_empty()
                && changed_classes(old, new).any(|class| self.classes.contains(&class));
        }
        name.is(names::NONE, names::ID)
            && old != new
            && [old, new]
                .into_iter()
                .flatten()
                .any(|id| self.ids.contains(&*lowercase(id)))
    }

    /// Whether some rule asks for one of `states` (`AttributeChanges`'
    /// bits) of an element, in a `:has()` too.
    pub(crate) fn uses_state(&self, states: u32) -> bool {
        (self.states | self.has.states() | self.shadow_has.states()) & states != 0
    }
}

/// A document's `StyleNames`, never changed after (another replaces it), so
/// that each change reads them with no borrow.
#[derive(GcObject)]
pub struct StyleNamesData {
    names: External<StyleNames>,
}

#[cfg(debug_assertions)]
thread_local! {
    /// The changes of a styled document the style names passed over, with
    /// the document and the element (the debug build's: style checks at its
    /// next recalc that it reads none of them).
    static PASSED_OVER: std::cell::RefCell<Vec<(NodeId, NodeId, AttributeChanges)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// An element's classes, in order, each once: made as its `class`
/// attribute changes, never changed after (another list replaces it), so
/// that style reads them with no borrow.
#[derive(GcObject)]
pub struct ClassList {
    names: External<Box<[ClassName]>>,
}

/// An element's data besides its name and attributes (Blink's
/// `ElementRareData` and the style fields of `Element`): a template's
/// contents, its listeners, and what style keeps on it. Made at the first
/// of them.
#[derive(GcObject)]
pub struct ElementData {
    pub(crate) template_content: Member<Node>,
    /// The shadow root it hosts (`attach_shadow`), never taken away.
    pub(crate) shadow_root: Member<Node>,
    /// Its custom element definition, once constructed or upgraded, and
    /// its custom element reaction queue, once it has had one.
    pub(crate) custom_definition: Member<crate::CustomElementDefinition>,
    pub(crate) reactions: Member<HeapVector<crate::Reaction>>,
    /// A slot's assigned and manually assigned nodes (`slot`).
    pub(crate) slot: Member<SlotData>,
    /// A listed element's form owner, a form's elements (`form`).
    pub(crate) form: Member<crate::FormAssociation>,
    /// An `<input>`'s type and state (`input`), made with the element:
    /// here, not its form association's, which an input in no form, with
    /// no label asked for, never has.
    pub(crate) input: Member<crate::InputType>,
    /// An `<img>`'s requests, from its first update (`image`).
    pub(crate) image: Member<crate::ImageLoader>,
    /// A media element's own, from its first use (`media`).
    pub(crate) media: Member<crate::media::MediaData>,
    /// A `<track>`'s, from its first use (`text_track`).
    pub(crate) text_track: Member<crate::EventTargetImpl>,
    /// Its intersection observations, from the first (`intersection`).
    pub(crate) intersections: Member<HeapVector<crate::intersection::IntersectionObservation>>,
    /// Its resize observations, from the first (`resize`).
    pub(crate) resize_observations: Member<HeapVector<crate::resize::ResizeObservation>>,
    /// A `<canvas>`'s 2D context, from `getContext("2d")` (`canvas`).
    pub(crate) canvas_context: Member<crate::CanvasRenderingContext2d>,
    /// A `<canvas>`'s bitmaprenderer context, from `getContext("bitmaprenderer")` (`canvas`).
    pub(crate) bitmap_renderer: Member<crate::ImageBitmapRenderingContext>,
    /// A `<canvas>`'s WebGL context, from `getContext("webgl")` (`webgl`).
    pub(crate) webgl_context: Member<crate::WebGlRenderingContext>,
    /// A `<canvas>`'s placeholder receiver, from `transferControlToOffscreen()` (`canvas`).
    pub(crate) canvas_placeholder: Member<crate::CanvasPlaceholder>,
    /// Its listeners and observers', made at the first.
    pub(crate) rare: Member<NodeRareData>,
    /// Its classes; none without any.
    classes: Member<ClassList>,
    /// Its `classList`, `dataset` and `style`, once script asked for
    /// them.
    pub(crate) class_list: Member<DomTokenList>,
    pub(crate) dataset: Member<DomStringMap>,
    pub(crate) style_declaration: Member<CssStyleDeclaration>,
    /// An SVG element's `className` and `href` tear-offs, once script asked
    /// for them (`[SameObject]`).
    pub(crate) svg_class_name: Member<crate::SvgAnimatedString>,
    pub(crate) svg_href: Member<crate::SvgAnimatedString>,
    /// An `<iframe>`'s frame (`frame_tree`): where its content document
    /// is read from, or, while its document is in another process, its
    /// browsing context's window (`contentDocument` is null then, while
    /// attribute changes and removal still tell the frame client).
    pub(crate) content_frame: Member<crate::frame_tree::Frame>,
    /// An `<iframe>`'s `[SameObject]` `permissionsPolicy` JS reflector, lazily
    /// allocated on first access.
    pub(crate) permissions_policy: Member<crate::PermissionsPolicy>,
    /// A script element's external script waiting for its turn, if it
    /// waits for no parser (`script`).
    pub(crate) script: Member<crate::script::PendingScript>,
    /// A `<style>`'s or `<link>`'s sheet, the one made for it last
    /// (`cssom`).
    pub(crate) sheet: Member<crate::CssStyleSheet>,
    /// Lazy per-element top layer / dialog / popover state (`top_layer`).
    pub(crate) top_layer: Member<crate::top_layer::TopLayerData>,
    /// The `Attr`s made for its attributes, and its `attributes`, once
    /// script asked for them (`attr`).
    pub(crate) attr_nodes: Member<HeapVector<Node>>,
    pub(crate) attribute_map: Member<crate::NamedNodeMap>,
    /// Its `style` attribute's declarations, the one copy (Blink's
    /// `ElementData::inline_style_`): parsed from the attribute when first
    /// asked for, or CSSOM's. In a `Cell`, taken and put back (a move, no
    /// borrow); copy on write, the style phase holding a clone.
    inline_style: External<Cell<Option<Arc<CssPropertyValueSet>>>>,
    /// What matching selectors found it depends on (`selectors`'
    /// `ElementSelectorFlags`, as bits), only ever added to.
    selector_flags: Cell<u16>,
    /// A `<style>`'s: it is among those whose `load` is to fire
    /// (`DocumentData::loaded_styles`).
    pub(crate) load_due: Cell<bool>,
    /// Its sheet has `@import`s to load, or its text may have some, and it
    /// gets its `load` or `error` once they have (`link_sheet`'s
    /// `take_imports_event`).
    pub(crate) imports_loading: Cell<bool>,
    /// The states (`AttributeChanges`' bits) matching looked at of it,
    /// only ever added to: a change of another doesn't change what its
    /// own rules match.
    state_dependencies: Cell<u32>,
    /// The line its start tag ends on in its document's markup, where its
    /// text starts, for a `<script>` or a `<style>` the parser made (0:
    /// none): where DevTools tells a sheet's text is, and a violation of
    /// its document's policies by the text.
    pub(crate) parser_line: Cell<u32>,
    /// The line it starts on, for an element the document's parser made
    /// that loads something (0: none), till its load takes it: where
    /// DevTools says the parser asked for it (`cssom`'s
    /// `take_parser_load_line`).
    pub(crate) load_line: Cell<u32>,
    /// What changed of its attributes since the style phase last looked:
    /// written by the DOM's operations, taken by the style phase (a
    /// `Cell`: a move, no borrow).
    changes: External<Cell<Option<Box<AttributeChanges>>>>,
    style: External<TokenCell<ElementStyle>>,
}

impl<'gc> Cx<'_, 'gc> {
    /// `element`'s data, made if it has none.
    pub(crate) fn element_data(&self, element: NodeRef<'gc>) -> Gc<'gc, ElementData> {
        if let Some(data) = element
            .data
            .get(self.gc)
            .and_then(|data| data.downcast::<ElementData>())
        {
            return data;
        }
        debug_assert_eq!(self.kind(element), NodeKind::Element);
        let data = self.gc.alloc_beside(
            element,
            &sites::OTHER,
            ElementDataInit {
                template_content: None,
                shadow_root: None,
                custom_definition: None,
                reactions: None,
                slot: None,
                form: None,
                input: None,
                image: None,
                media: None,
                text_track: None,
                intersections: None,
                resize_observations: None,
                canvas_context: None,
                bitmap_renderer: None,
                webgl_context: None,
                canvas_placeholder: None,
                script: None,
                sheet: None,
                top_layer: None,
                rare: None,
                classes: None,
                class_list: None,
                dataset: None,
                style_declaration: None,
                svg_class_name: None,
                svg_href: None,
                content_frame: None,
                permissions_policy: None,
                attr_nodes: None,
                attribute_map: None,
                inline_style: External::new(Cell::new(None)),
                selector_flags: Cell::new(0),
                load_due: Cell::new(false),
                imports_loading: Cell::new(false),
                state_dependencies: Cell::new(0),
                parser_line: Cell::new(0),
                load_line: Cell::new(0),
                changes: External::new(Cell::new(None)),
                style: External::new(TokenCell::default()),
            },
        );
        element.data.set(self.gc, Some(data.erase()));
        data
    }

    pub(crate) fn existing_element_data(&self, node: NodeRef<'gc>) -> Option<Gc<'gc, ElementData>> {
        node.data.get(self.gc)?.downcast::<ElementData>()
    }

    /// A list of `names` (`getElementsByClassName`'s too).
    pub(crate) fn new_class_list(&self, names: Box<[ClassName]>) -> Gc<'gc, ClassList> {
        self.gc.alloc_in(
            &sites::OTHER,
            ClassListInit {
                names: External::new(names),
            },
        )
    }

    pub(crate) fn class_list_names(&self, list: Gc<'gc, ClassList>) -> &'gc [ClassName] {
        list.into_ref().names.get()
    }

    /// `element`'s classes, in order (none for another kind of node).
    pub fn class_names(&self, element: NodeRef<'gc>) -> &'gc [ClassName] {
        if self.flag(element, CLASSES_STALE) {
            self.make_class_list(element);
        }
        self.existing_element_data(element)
            .and_then(|data| data.into_ref().classes.get(self.gc))
            .map_or(&[], |list| list.into_ref().names.get())
    }

    /// Whether `element` has the class `(exact, lower)` without materializing a
    /// `ClassList` when `CLASSES_STALE` is set (for `SelectorQuery` over freshly
    /// created or mutated DOM elements that haven't been styled yet).
    ///
    /// When `exact_addr != 0` and `!ascii_ci`, the caller guarantees the class
    /// name contains no ASCII whitespace so a lone-token interned `class`
    /// attribute matches in O(1) by pointer address.
    #[inline]
    pub fn has_class_without_alloc(
        &self,
        element: NodeRef<'gc>,
        exact: NameId,
        lower: NameId,
        text: Option<&str>,
        exact_addr: usize,
        ascii_ci: bool,
    ) -> bool {
        if !self.flag(element, CLASSES_STALE) {
            let classes = self
                .existing_element_data(element)
                .and_then(|data| data.into_ref().classes.get(self.gc))
                .map_or(&[][..], |list| list.into_ref().names.get());
            return if ascii_ci {
                classes.iter().any(|c| c.lower == lower)
            } else {
                classes.iter().any(|c| c.name == exact)
            };
        }
        self.has_class_from_attr(element, exact, text, exact_addr, ascii_ci)
    }

    fn has_class_from_attr(
        &self,
        element: NodeRef<'gc>,
        exact: NameId,
        text: Option<&str>,
        exact_addr: usize,
        ascii_ci: bool,
    ) -> bool {
        let Some(value) = self.attribute_value_by_id(element, names::CLASS) else {
            return false;
        };
        let borrowed = value.borrow();
        if !ascii_ci && exact_addr != 0 && borrowed.addr() == exact_addr {
            return true;
        }
        let raw = borrowed.to_str();
        if raw.is_empty() {
            return false;
        }
        let looked_up;
        let wanted = match text {
            Some(t) => t,
            None => {
                looked_up = names::get(exact);
                &looked_up
            }
        };
        if ascii_ci {
            raw.split_ascii_whitespace()
                .any(|tok| tok.eq_ignore_ascii_case(wanted))
        } else {
            raw.split_ascii_whitespace().any(|tok| tok == wanted)
        }
    }

    /// Whether `element` has a form association (for tests: what tells an
    /// input is made without one).
    #[doc(hidden)]
    pub fn has_form_association_for_testing(&self, element: NodeRef<'gc>) -> bool {
        self.association(element).is_some()
    }

    /// Whether `element`'s cached `ClassList` is currently stale (for tests).
    #[doc(hidden)]
    pub fn classes_are_stale_for_testing(&self, element: NodeRef<'gc>) -> bool {
        self.flag(element, CLASSES_STALE)
    }

    /// `element`'s `class` attribute changed: its classes are made again
    /// the next time they are asked for (style's), not now, so that a page
    /// that sets `className` and never styles makes none (Blink shares a
    /// `SpaceSplitString` between equal values instead).
    fn class_changed(&self, element: NodeRef<'gc>) {
        self.set_flags(element, CLASSES_STALE);
    }

    /// `element`'s classes made from its `class` attribute as it is, each
    /// name interned.
    fn make_class_list(&self, element: NodeRef<'gc>) {
        element.flags.set(element.flags.get() & !CLASSES_STALE);
        let value = self.attribute_value_by_id(element, names::CLASS);
        let value = value
            .as_ref()
            .map(|value| value.borrow().to_str().into_owned());
        let mut names: Vec<ClassName> = Vec::new();
        for token in value
            .as_deref()
            .into_iter()
            .flat_map(str::split_ascii_whitespace)
        {
            let name = names::intern(token);
            if names.iter().any(|class| class.name == name) {
                continue;
            }
            let lower = if token.bytes().any(|byte| byte.is_ascii_uppercase()) {
                names::intern(&token.to_ascii_lowercase())
            } else {
                name
            };
            names.push(ClassName {
                name,
                lower,
                hash: names::lower_hash(lower),
            });
        }
        if names.is_empty() && self.existing_element_data(element).is_none() {
            return;
        }
        let list = (!names.is_empty()).then(|| {
            self.gc.alloc_beside(
                element,
                &sites::OTHER,
                ClassListInit {
                    names: External::new(names.into_boxed_slice()),
                },
            )
        });
        self.element_data(element).classes.set(self.gc, list);
    }

    /// `node`'s id (its number in the heap's id table: `node_by_id` finds
    /// it while it lives), given the first time it is asked for.
    pub fn node_id(&self, node: NodeRef<'gc>) -> NodeId {
        match node.id.get() {
            0 => {
                let id = self.gc.new_id(node).get();
                node.id.set(id);
                NodeId::from_raw(id)
            }
            id => NodeId::from_raw(id),
        }
    }

    /// The node `id` was given to, if it lives.
    pub fn node_by_id(&self, id: NodeId) -> Option<NodeRef<'gc>> {
        self.gc.by_id(elise::Id::from_raw(id.get()))
    }

    /// DOM's "connected": `node` is in a document's tree.
    pub fn is_connected(&self, node: NodeRef<'gc>) -> bool {
        self.flag(node, CONNECTED)
    }

    /// Whether `object` is a node out of every document's tree (Blink's
    /// detachedness of a node's wrapper in a heap snapshot): none if it
    /// isn't a node.
    pub fn is_detached(&self, object: Gc<'gc, elise::Erased>) -> Option<bool> {
        object
            .downcast::<Node>()
            .map(|node| !self.is_connected(node))
    }

    /// How many times the DOM's trees changed (insertions, removals,
    /// attributes, text): what a cache of them checks.
    pub fn tree_version(&self) -> u64 {
        self.changes.version.get()
    }

    pub(crate) fn tree_changed(&self) {
        self.changes.version.set(
            self.changes
                .version
                .get()
                .checked_add(1)
                .expect("fewer than 2^64 changes"),
        );
    }

    pub fn style_flags(&self, node: NodeRef<'gc>) -> StyleFlags {
        StyleFlags(
            ((node.flags.get() >> STYLE_SHIFT) & StyleFlags::ALL)
                | (u32::from(node.recalc.get() & LOCAL_RECALC) << 8),
        )
    }

    /// `node`'s style flags cleared, and what changed of its attributes
    /// dropped: the style phase looked.
    #[inline]
    pub fn clear_style_flags(&self, node: NodeRef<'gc>) {
        let flags = node.flags.get();
        let style = flags & (StyleFlags::ALL << STYLE_SHIFT);
        let recalc = node.recalc.get();
        if style == 0 && (recalc & LOCAL_RECALC) == 0 {
            debug_assert!(
                self.existing_element_data(node).is_none_or(|data| {
                    let changes = data.changes.get().take();
                    let none = changes.is_none();
                    data.changes.get().set(changes);
                    none
                }),
                "clean node must not have pending AttributeChanges"
            );
            return;
        }
        if style != 0 {
            node.flags.set(flags & !(StyleFlags::ALL << STYLE_SHIFT));
            if style & (StyleFlags::ATTRIBUTES_CHANGED.0 << STYLE_SHIFT) != 0
                && let Some(data) = self.existing_element_data(node)
            {
                data.changes.get().set(None);
            }
        }
        if recalc & LOCAL_RECALC != 0 {
            node.recalc.set(recalc & !LOCAL_RECALC);
        }
    }

    /// Clears Pass 1 invalidation-input flags (`StyleFlags::INVALIDATION_MASK`)
    /// and any pending `AttributeChanges` on `node`, leaving restyle marks
    /// (`NEEDS_STYLE_RECALC`, `LOCAL_STYLE_RECALC`, `CHILD_NEEDS_STYLE_RECALC`)
    /// intact for Pass 2.
    #[inline]
    pub fn clear_invalidation_flags(&self, node: NodeRef<'gc>) {
        let flags = node.flags.get();
        let mask = StyleFlags::INVALIDATION_MASK.0 << STYLE_SHIFT;
        let inv = flags & mask;
        if inv == 0 {
            return;
        }
        node.flags.set(flags & !mask);
        if inv & (StyleFlags::ATTRIBUTES_CHANGED.0 << STYLE_SHIFT) != 0
            && let Some(data) = self.existing_element_data(node)
        {
            data.changes.get().set(None);
        }
    }

    /// Pass 1 helper: marks `node` itself for local restyle (`LOCAL_STYLE_RECALC`,
    /// Blink's `kLocalStyleChange`) and ensures its element `style_parent`
    /// chain carries `CHILD_NEEDS_STYLE_RECALC` (stopping before `Document`,
    /// without mutating `Document`'s `style_recalc_root` or flags).
    #[inline]
    pub fn mark_style_recalc_local(&self, node: NodeRef<'gc>) {
        let node = self.flagged_for(node);
        node.recalc.set(node.recalc.get() | LOCAL_RECALC);
        self.mark_element_style_ancestors(node);
    }

    /// Pass 1 helper: marks `node` and its subtree for restyle
    /// (`NEEDS_STYLE_RECALC`, Blink's `kSubtreeStyleChange`) and ensures its
    /// element `style_parent` chain carries `CHILD_NEEDS_STYLE_RECALC`
    /// (stopping before `Document`, without mutating `Document`'s
    /// `style_recalc_root` or flags).
    #[inline]
    pub fn mark_style_recalc_subtree(&self, node: NodeRef<'gc>) {
        let node = self.flagged_for(node);
        self.set_flags(node, StyleFlags::NEEDS_STYLE_RECALC.0 << STYLE_SHIFT);
        self.mark_element_style_ancestors(node);
    }

    #[inline]
    fn mark_element_style_ancestors(&self, node: NodeRef<'gc>) {
        let child_needs = StyleFlags::CHILD_NEEDS_STYLE_RECALC.0 << STYLE_SHIFT;
        let mut at = self.style_parent(node);
        while let Some(ancestor) = at {
            if self.kind(ancestor) == NodeKind::Document || ancestor.flags.get() & child_needs != 0
            {
                break;
            }
            self.set_flags(ancestor, child_needs);
            at = self.style_parent(ancestor);
        }
    }

    pub fn layout_tree_flags(&self, node: NodeRef<'gc>) -> LayoutTreeFlags {
        LayoutTreeFlags(
            ((node.flags.get() >> LAYOUT_SHIFT) & LayoutTreeFlags::ALL)
                | (u32::from(node.more.get() & CONTROL_STATE) << 5),
        )
    }

    pub fn clear_layout_tree_flags(&self, node: NodeRef<'gc>) {
        node.flags
            .set(node.flags.get() & !(LayoutTreeFlags::ALL << LAYOUT_SHIFT));
        node.more.set(node.more.get() & !CONTROL_STATE);
    }

    /// The style phase's: `node`'s computed style changed, for layout.
    pub fn set_style_changed(&self, node: NodeRef<'gc>) {
        self.mark_layout(node, LayoutTreeFlags::STYLE_CHANGED);
    }

    /// The style phase's: `node`'s pseudo-elements' styles changed (one may
    /// have come or gone: DevTools' `DOM` is told).
    pub fn set_pseudo_styles_changed(&self, node: NodeRef<'gc>) {
        self.mark_layout(node, LayoutTreeFlags::PSEUDO_STYLES_CHANGED);
        if self.dom_changes_wanted() {
            self.note_pseudo_elements(node);
        }
    }

    /// The style phase's: `node` and its subtree styled again (Blink's
    /// `SetNeedsStyleRecalc`), later in this recalc if the walk hasn't
    /// passed it yet, or in a walk after it.
    pub fn set_needs_style_recalc(&self, node: NodeRef<'gc>) {
        self.mark_style(node, StyleFlags::NEEDS_STYLE_RECALC);
    }

    /// `node`'s boxes are built again.
    pub fn set_needs_reattach(&self, node: NodeRef<'gc>) {
        self.mark_layout(node, LayoutTreeFlags::NEEDS_REATTACH);
    }

    /// What changed of `element`'s attributes since the style phase last
    /// looked, taken; none for another kind of node.
    pub fn take_attribute_changes(&self, element: NodeRef<'gc>) -> Option<Box<AttributeChanges>> {
        self.existing_element_data(element)?.changes.get().take()
    }

    /// What matching selectors found `node` depends on: a shadow root's,
    /// what they found its children depend on of it. Another node that
    /// isn't an element has every bit: none was kept (a document's only
    /// element child doesn't move).
    pub fn selector_flags(&self, node: NodeRef<'gc>) -> u16 {
        match self.kind(node) {
            NodeKind::Element => self
                .existing_element_data(node)
                .map_or(0, |data| data.selector_flags.get()),
            _ => self
                .shadow_data(node)
                .map_or(u16::MAX, |data| data.selector_flags.get()),
        }
    }

    /// The states matching looked at of `element` (`AttributeChanges`'
    /// bits): those whose change may change what its own rules match.
    pub fn state_dependencies(&self, element: NodeRef<'gc>) -> u32 {
        self.existing_element_data(element)
            .map_or(0, |data| data.state_dependencies.get())
    }

    /// `states` added to `element`'s state dependencies (an element's).
    pub fn add_state_dependencies(&self, element: NodeRef<'gc>, states: u32) {
        if self.kind(element) == NodeKind::Element
            && self.state_dependencies(element) & states != states
        {
            let data = self.element_data(element);
            data.state_dependencies
                .set(data.state_dependencies.get() | states);
        }
    }

    /// `flags` added to `node`'s selector flags (an element's; nothing for
    /// another kind).
    pub fn add_selector_flags(&self, node: NodeRef<'gc>, flags: u16) {
        if self.selector_flags(node) & flags == flags {
            return;
        }
        if self.kind(node) == NodeKind::Element {
            let data = self.element_data(node);
            data.selector_flags.set(data.selector_flags.get() | flags);
        } else if let Some(data) = self.shadow_data(node) {
            // A shadow root's children's, as their parent's.
            data.selector_flags.set(data.selector_flags.get() | flags);
        }
    }

    /// `element`'s style, as the style phase left it, read while `token`
    /// is; none for an element never styled, or another kind of node.
    pub fn element_style<'t>(
        &self,
        element: NodeRef<'gc>,
        token: &'t LocalToken,
    ) -> Option<&'t ElementStyle>
    where
        'gc: 't,
    {
        Some(
            self.existing_element_data(element)?
                .into_ref()
                .style
                .get()
                .get(token),
        )
    }

    /// Whether the box of `element`, in `style`, skips its contents
    /// (`ComputedStyle::skips_contents`). An `inline` one has a box of its own
    /// only if it is replaced, and of those only these have anything in them
    /// in the flat tree that shows: a non-atomic inline box skips nothing.
    pub fn skips_contents(&self, element: NodeRef<'gc>, style: &ComputedStyle) -> bool {
        style.skips_contents()
            && (style.display != Display::Inline
                || self.is_video(element)
                || self.is_svg_root(element))
    }

    /// `element`'s computed style, read while `token` is.
    pub fn computed_style<'t>(
        &self,
        element: NodeRef<'gc>,
        token: &'t LocalToken,
    ) -> Option<&'t Arc<ComputedStyle>>
    where
        'gc: 't,
    {
        self.element_style(element, token)?.computed.as_ref()
    }

    /// Whether `ElementStyle::presentation` holds `element`'s current
    /// presentational hints (cleared on non-`id`/`class`/`style` attribute
    /// mutations and directionality flips).
    #[inline]
    pub fn has_valid_presentation(&self, element: NodeRef<'gc>) -> bool {
        element.more.get() & PRESENTATION_VALID != 0
    }

    /// Marks `ElementStyle::presentation` as up to date for `element`.
    #[inline]
    pub fn set_presentation_valid(&self, element: NodeRef<'gc>) {
        element.more.set(element.more.get() | PRESENTATION_VALID);
    }

    /// Whether any direct child of `element` may have explicit `inherit`
    /// (`ComputedStyle::explicit_inheritance`).
    #[inline]
    pub fn child_has_explicit_inheritance(&self, element: NodeRef<'gc>) -> bool {
        element.more.get() & CHILD_HAS_EXPLICIT_INHERITANCE != 0
    }

    /// Records that a direct child of `element` used explicit `inherit`.
    #[inline]
    pub fn set_child_has_explicit_inheritance(&self, element: NodeRef<'gc>) {
        element
            .more
            .set(element.more.get() | CHILD_HAS_EXPLICIT_INHERITANCE);
    }

    /// Clears `CHILD_HAS_EXPLICIT_INHERITANCE` on `element` after a scan
    /// confirms no child currently uses explicit `inherit`.
    #[inline]
    pub fn clear_child_has_explicit_inheritance(&self, element: NodeRef<'gc>) {
        element
            .more
            .set(element.more.get() & !CHILD_HAS_EXPLICIT_INHERITANCE);
    }

    /// `document`'s current style recalc root (Blink's `StyleRecalcRoot`),
    /// if any connected node has pending style work.
    #[inline]
    pub fn style_recalc_root(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.document_data(document)?.style_recalc_root.get(self.gc)
    }

    /// Takes and clears `document`'s current style recalc root at the start
    /// of style recalc.
    #[inline]
    pub fn take_style_recalc_root(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let data = self.document_data(document)?;
        let root = data.style_recalc_root.get(self.gc);
        if root.is_some() {
            data.style_recalc_root.set(self.gc, None);
        }
        root
    }

    /// Conservatively widens `document`'s style recalc root to `document`
    /// itself if any style work is already tracked (used when tree or slot
    /// topology changes invalidate an existing root or its ancestor chain).
    pub(crate) fn fallback_style_recalc_root(&self, document: NodeRef<'gc>) {
        let Some(data) = self.document_data(document) else {
            return;
        };
        if data.style_recalc_root.get(self.gc).is_some() {
            data.style_recalc_root.set(self.gc, Some(document));
        }
    }

    /// Merges newly style-dirty connected `node` into `document`'s
    /// `style_recalc_root` (Blink's `StyleTraversalRoot::Update`). `stop` is
    /// the first strict `style_parent` ancestor of `node` that already had
    /// `CHILD_NEEDS_STYLE_RECALC` set before this mutation's ancestor walk.
    fn update_style_recalc_root(
        &self,
        document: NodeRef<'gc>,
        node: NodeRef<'gc>,
        stop: Option<NodeRef<'gc>>,
    ) {
        let data = self.ensure_document_data(document);
        let current = data.style_recalc_root.get(self.gc);
        if let Some(current) = current
            && (Gc::ptr_eq(current, document)
                || Gc::ptr_eq(current, node)
                || stop.is_some_and(|stop_node| Gc::ptr_eq(stop_node, current)))
        {
            return;
        }
        if Gc::ptr_eq(node, document) {
            data.style_recalc_root.set(self.gc, Some(document));
            return;
        }
        // Promote an unassigned light-DOM child of a shadow host to its host
        // so the recalc root always lies in the flat tree.
        let target = if self.flat_tree_parent(node).is_none() {
            self.style_parent(node).unwrap_or(document)
        } else {
            node
        };
        let Some(current) = current else {
            data.style_recalc_root.set(self.gc, Some(target));
            return;
        };
        if Gc::ptr_eq(target, document) {
            data.style_recalc_root.set(self.gc, Some(document));
            return;
        }
        if Gc::ptr_eq(current, target) {
            return;
        }
        let Some(stop_node) = stop else {
            data.style_recalc_root.set(self.gc, Some(document));
            return;
        };
        // Walk strict `style_parent` ancestors of `current`:
        // - hitting `target` means `target` is a strict ancestor of `current`
        //   (so `target` is the new LCA);
        // - hitting `stop_node` means `target` is in a sibling branch under
        //   `stop_node` (so `stop_node` is the exact LCA);
        // - hitting neither means `stop_node` (which already had
        //   `CHILD_NEEDS_STYLE_RECALC`) lies inside `current`'s subtree, so
        //   `target` is already under `current`.
        let mut at = self.style_parent(current);
        while let Some(ancestor) = at {
            if Gc::ptr_eq(ancestor, target) {
                data.style_recalc_root.set(self.gc, Some(target));
                return;
            }
            if Gc::ptr_eq(ancestor, stop_node) {
                let lca = if !Gc::ptr_eq(stop_node, document)
                    && self.flat_tree_parent(stop_node).is_none()
                {
                    self.style_parent(stop_node).unwrap_or(document)
                } else {
                    stop_node
                };
                data.style_recalc_root.set(self.gc, Some(lca));
                return;
            }
            at = self.style_parent(ancestor);
        }
    }

    /// `element`'s style, written while `token` is: the style phase's.
    ///
    /// # Panics
    ///
    /// If `element` isn't an element.
    pub fn element_style_mut<'t>(
        &self,
        element: NodeRef<'gc>,
        token: &'t mut LocalToken,
    ) -> &'t mut ElementStyle
    where
        'gc: 't,
    {
        assert_eq!(
            self.kind(element),
            NodeKind::Element,
            "only an element has a style of its own"
        );
        self.element_data(element)
            .into_ref()
            .style
            .get()
            .get_mut(token)
    }

    fn set_flags(&self, node: NodeRef<'gc>, bits: u32) {
        node.flags.set(node.flags.get() | bits);
    }

    /// `flags` set on `node`, its ancestors in the flat tree (what style
    /// walks) marked to the first marked.
    /// The style phase goes down to `element` (its flat-tree ancestors
    /// marked), which looks at what changed of it there (its animations
    /// moved on), without a flag of its own.
    pub(crate) fn mark_style_path(&self, element: NodeRef<'gc>) {
        let child_needs = StyleFlags::CHILD_NEEDS_STYLE_RECALC.0 << STYLE_SHIFT;
        let mut at = self.style_parent(element);
        while let Some(ancestor) = at.filter(|ancestor| ancestor.flags.get() & child_needs == 0) {
            self.set_flags(ancestor, child_needs);
            at = self.style_parent(ancestor);
        }
        if self.is_connected(element) {
            self.update_style_recalc_root(self.document_of(element), element, at);
        }
    }

    /// Marks `node` for a local style recalculation (`LOCAL_STYLE_RECALC`,
    /// Blink's `kLocalStyleChange`) and marks its `style_parent` ancestor
    /// chain up to `Document`, updating `style_recalc_root`.
    pub(crate) fn mark_local_style_recalc(&self, node: NodeRef<'gc>) {
        let node = self.flagged_for(node);
        node.recalc.set(node.recalc.get() | LOCAL_RECALC);
        self.mark_style_path(node);
    }

    pub(crate) fn mark_style(&self, node: NodeRef<'gc>, flags: StyleFlags) {
        let node = self.flagged_for(node);
        let had_own_dirty = node.flags.get() & OWN_DIRTY_STYLE_MASK != 0;
        self.set_flags(node, flags.0 << STYLE_SHIFT);
        let child_needs = StyleFlags::CHILD_NEEDS_STYLE_RECALC.0 << STYLE_SHIFT;
        let first = self.style_parent(node);
        let mut at = first;
        while let Some(ancestor) = at.filter(|ancestor| ancestor.flags.get() & child_needs == 0) {
            self.set_flags(ancestor, child_needs);
            at = self.style_parent(ancestor);
        }
        // If `node` already had an own dirty style bit and its immediate
        // `style_parent` already had `CHILD_NEEDS_STYLE_RECALC`, `node` is
        // already covered by `document`'s `style_recalc_root`.
        if had_own_dirty
            && let (Some(first), Some(stop)) = (first, at)
            && Gc::ptr_eq(first, stop)
        {
            return;
        }
        if self.is_connected(node) {
            self.update_style_recalc_root(self.document_of(node), node, at);
        }
    }

    /// The node style walks down to `node` from: its flat-tree parent, or
    /// for a host's child assigned to no slot (none), the host, which
    /// styles it after its flat-tree children.
    #[inline]
    pub fn style_parent(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.flat_tree_parent(node).or_else(|| {
            self.parent(node)
                .filter(|&parent| parent.scope.get() & crate::shadow::SHADOW_HOST != 0)
        })
    }

    pub(crate) fn mark_layout(&self, node: NodeRef<'gc>, flags: LayoutTreeFlags) {
        let node = self.flagged_for(node);
        if flags.0 & LayoutTreeFlags::CONTROL_STATE_CHANGED.0 != 0 {
            node.more.set(node.more.get() | CONTROL_STATE);
        }
        self.set_flags(node, (flags.0 & LayoutTreeFlags::ALL) << LAYOUT_SHIFT);
        let child_needs = LayoutTreeFlags::CHILD_NEEDS_UPDATE.0 << LAYOUT_SHIFT;
        let mut at = self.flat_tree_parent(node);
        while let Some(ancestor) = at.filter(|ancestor| ancestor.flags.get() & child_needs == 0) {
            self.set_flags(ancestor, child_needs);
            at = self.flat_tree_parent(ancestor);
        }
    }

    /// The node a flag of `node` goes on: a shadow root's on its host (whose
    /// children in the flat tree are the root's: style and layout don't
    /// walk the root itself).
    #[inline]
    fn flagged_for(&self, node: NodeRef<'gc>) -> NodeRef<'gc> {
        if node.scope.get() & crate::shadow::SHADOW_ROOT != 0 {
            return self.shadow_host(node).expect("a shadow root's host");
        }
        node
    }

    /// The nearest element before `node` among its siblings, `forward`
    /// false; after it, true.
    pub(crate) fn element_sibling(
        &self,
        node: Option<NodeRef<'gc>>,
        forward: bool,
    ) -> Option<NodeRef<'gc>> {
        let mut at = node;
        while let Some(sibling) = at {
            if self.kind(sibling) == NodeKind::Element {
                return Some(sibling);
            }
            at = if forward {
                self.next_sibling(sibling)
            } else {
                self.previous_sibling(sibling)
            };
        }
        None
    }

    /// Shadow root `root`'s children came or went: its own flag says so,
    /// for what matches them by position (its host's says its light
    /// children's); `host` is walked down to, and takes `layout`'s flags.
    #[cold]
    fn shadow_root_children_changed(&self, root: NodeRef<'gc>, host: NodeRef<'gc>, layout: u32) {
        self.set_flags(root, StyleFlags::CHILDREN_CHANGED.0 << STYLE_SHIFT);
        self.set_flags(
            host,
            (StyleFlags::CHILD_NEEDS_STYLE_RECALC.0 << STYLE_SHIFT) | layout,
        );
    }

    /// The siblings around where a node came or went (`previous` and
    /// `next` of it): what they match by position may change.
    fn siblings_changed(&self, previous: Option<NodeRef<'gc>>, next: Option<NodeRef<'gc>>) {
        if let Some(previous) = self.element_sibling(previous, false) {
            self.mark_style(previous, StyleFlags::PRECEDES_CHANGE);
        }
        if let Some(next) = self.element_sibling(next, true) {
            self.mark_style(next, StyleFlags::FOLLOWS_CHANGE);
        }
    }

    /// Marks the element siblings around a child insertion or removal under
    /// `parent` (`flagged == flagged_for(parent)`). For a plain light-DOM
    /// parent (neither a shadow root nor a shadow host), `flagged` is already
    /// their `style_parent` and already merged into `style_recalc_root`, so
    /// setting the sibling flags directly skips redundant ancestor walks and
    /// recalc-root updates.
    fn siblings_changed_under(
        &self,
        parent: NodeRef<'gc>,
        flagged: NodeRef<'gc>,
        previous: Option<NodeRef<'gc>>,
        next: Option<NodeRef<'gc>>,
    ) {
        if Gc::ptr_eq(flagged, parent) && parent.scope.get() & crate::shadow::SHADOW_HOST == 0 {
            let mut marked = false;
            if let Some(previous) = self.element_sibling(previous, false) {
                self.set_flags(previous, StyleFlags::PRECEDES_CHANGE.0 << STYLE_SHIFT);
                marked = true;
            }
            if let Some(next) = self.element_sibling(next, true) {
                self.set_flags(next, StyleFlags::FOLLOWS_CHANGE.0 << STYLE_SHIFT);
                marked = true;
            }
            if marked {
                self.set_flags(
                    flagged,
                    StyleFlags::CHILD_NEEDS_STYLE_RECALC.0 << STYLE_SHIFT,
                );
            }
            return;
        }
        self.siblings_changed(previous, next);
    }

    /// Whether `node` is an HTML or SVG `<style>`, an HTML `<link>`, or an
    /// `<?xml-stylesheet?>` processing instruction: its sheets are its
    /// document's.
    #[inline]
    fn owns_style_sheets(&self, node: NodeRef<'gc>) -> bool {
        if self.kind(node) == NodeKind::ProcessingInstruction {
            return self
                .target(node)
                .is_some_and(|t| &*t.to_str() == "xml-stylesheet");
        }
        matches!(
            node.qualified_name(),
            STYLE_ELEMENT | SVG_STYLE_ELEMENT | LINK_ELEMENT
        )
    }

    /// An element's sheet changed (its rules, media or `disabled`, by
    /// CSSOM): its tree scope's sheets are collected again.
    pub(crate) fn owner_sheet_changed(&self, owner: NodeRef<'gc>) {
        self.tree_changed();
        self.style_sheets_changed(owner);
    }

    /// The sheets of `node`'s tree scope may have changed: its document's,
    /// or its shadow root's (`shadow_sheets_changed`).
    fn style_sheets_changed(&self, node: NodeRef<'gc>) {
        match self.containing_shadow_root(node) {
            Some(root) => self.shadow_sheets_changed(root),
            None => self.mark_document_sheets_changed(self.document_of(node)),
        }
    }

    /// `document`'s sheets may have changed.
    pub(crate) fn mark_document_sheets_changed(&self, document: NodeRef<'gc>) {
        self.mark_style(document, StyleFlags::STYLE_SHEETS_CHANGED);
        self.schedule_pending_patterns_flush();
    }

    /// `root`'s sheets may have changed (style's too: an adopted sheet's
    /// contents changed, which the sheet doesn't tell the scopes of).
    pub fn mark_shadow_sheets_changed(&self, root: NodeRef<'gc>) {
        self.shadow_sheets_changed(root);
    }

    /// `root`'s sheets may have changed: its host marked (Blink's
    /// `StyleEngine::SetNeedsActiveStyleUpdate` for the tree scope), and
    /// it in its document's list style takes before it walks (once).
    #[cold]
    #[inline(never)]
    fn shadow_sheets_changed(&self, root: NodeRef<'gc>) {
        self.mark_style(root, StyleFlags::STYLE_SHEETS_CHANGED);
        self.schedule_pending_patterns_flush();
        let Some(data) = self.shadow_data(root) else {
            return;
        };
        if data.sheets_listed.replace(true) {
            return;
        }
        let data = self.ensure_document_data(self.document_of(root));
        let list = match data.sheet_changed_roots.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::new(self.gc, 1);
                data.sheet_changed_roots.set(self.gc, Some(list));
                list
            }
        };
        list.push(self.gc, root);
    }

    /// `document`'s shadow roots whose sheets may have changed since style
    /// last took them, left for it.
    pub fn sheet_changed_roots(&self, document: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
        self.listed_sheet_changed_roots(document, false)
    }

    /// `document`'s shadow roots whose sheets may have changed since the
    /// last time, taken (its style's, before it walks: their sheets are
    /// collected again).
    pub fn take_sheet_changed_roots(&self, document: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
        self.listed_sheet_changed_roots(document, true)
    }

    /// `document`'s list's roots still in it: one adopted into another
    /// document meanwhile is in that one's list (`shadow_root_adopted`).
    fn listed_sheet_changed_roots(&self, document: NodeRef<'gc>, take: bool) -> Vec<NodeRef<'gc>> {
        let Some(list) = self
            .document_data(document)
            .and_then(|data| data.sheet_changed_roots.get(self.gc))
        else {
            return Vec::new();
        };
        if list.is_empty() {
            return Vec::new();
        }
        let found: Vec<NodeRef<'gc>> = (0..list.len())
            .filter_map(|index| list.get(self.gc, index))
            .filter(|root| Gc::ptr_eq(self.document_of(*root), document))
            .collect();
        if take {
            list.clear(self.gc);
            for root in &found {
                if let Some(data) = self.shadow_data(*root) {
                    data.sheets_listed.set(false);
                }
            }
        }
        found
    }

    /// A sheet's owner `at` came or went (`removed`) with a subtree: its
    /// shadow root's sheets may have changed, or (`document`) its
    /// document's; one gone has its sheet no more. On every node of a
    /// subtree coming or going: inline, the owner's part cold.
    #[inline]
    fn sheet_owner_moved(&self, at: NodeRef<'gc>, document: &mut bool, removed: bool) {
        if !self.owns_style_sheets(at) {
            return;
        }
        if removed {
            self.sheet_owner_removed(at);
        } else if self.kind(at) == NodeKind::ProcessingInstruction {
            self.sheet_may_load(at);
        } else if at.qualified_name() == LINK_ELEMENT {
            // Script that connected a `<link>` asked for its sheet.
            self.element_asked_for_load(at, false);
            self.sheet_may_load(at);
        } else {
            self.style_block_updated(at);
        }
        match self.containing_shadow_root(at) {
            Some(root) => self.shadow_sheets_changed(root),
            None => *document = true,
        }
    }

    /// `node`'s ancestors marked for both style and layout (something below
    /// needs each), to the first marked for both already. Updates the
    /// document's style recalc root with `node` unless `already_own_dirty`
    /// shows `node` was already covered via an existing own dirty bit and an
    /// already-marked `flat_tree_parent`.
    fn mark_ancestors(&self, node: NodeRef<'gc>, already_own_dirty: bool) {
        let style_bit = StyleFlags::CHILD_NEEDS_STYLE_RECALC.0 << STYLE_SHIFT;
        let both = style_bit | (LayoutTreeFlags::CHILD_NEEDS_UPDATE.0 << LAYOUT_SHIFT);
        let first = self.flat_tree_parent(node);
        if already_own_dirty
            && let Some(parent) = first
            && parent.flags.get() & both == both
        {
            return;
        }
        let mut stop = None;
        let mut cur = node;
        let mut at = first;
        while let Some(ancestor) = at {
            let flags = ancestor.flags.get();
            if stop.is_none() && flags & style_bit != 0 {
                stop = Some(ancestor);
            }
            if flags & both == both {
                break;
            }
            self.set_flags(ancestor, both);
            cur = ancestor;
            at = self.flat_tree_parent(cur);
        }
        // If `cur` is an unassigned light-DOM child of a shadow host, layout
        // stops here (no boxes), but style still walks unassigned children via
        // the host: finish marking style ancestors up to `document`.
        if at.is_none() && self.style_parent(cur).is_some() {
            let mut style_at = self.style_parent(cur);
            while let Some(ancestor) =
                style_at.filter(|ancestor| ancestor.flags.get() & style_bit == 0)
            {
                self.set_flags(ancestor, style_bit);
                style_at = self.style_parent(ancestor);
            }
            if stop.is_none() {
                stop = style_at;
            }
            if self.is_connected(cur) {
                self.update_style_recalc_root(self.document_of(cur), cur, stop);
            }
            return;
        }
        if already_own_dirty
            && let (Some(parent), Some(stop_node)) = (first, stop)
            && Gc::ptr_eq(parent, stop_node)
        {
            return;
        }
        if self.is_connected(node) {
            self.update_style_recalc_root(self.document_of(node), node, stop);
        }
    }

    /// `node` was put in `parent`'s children (`link`), between `previous`
    /// and `next`: if `parent` is connected, `node`'s subtree is connected
    /// now, styled again and its boxes built again, with its new siblings'
    /// positions; a stylesheet that came, or text into a `<style>`, is its
    /// document's.
    #[inline]
    pub(crate) fn inserted(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        previous: Option<NodeRef<'gc>>,
        next: Option<NodeRef<'gc>>,
    ) {
        self.tree_changed();
        self.document_changed(parent);
        self.collections_children_changed();
        if self.dom_changes_wanted() {
            self.note_inserted(parent, node, previous);
        }
        let connected = self.is_connected(parent);
        let form_handled = if connected {
            self.inserted_connected(parent, node, previous, next)
        } else {
            false
        };
        if !form_handled {
            self.form_inserted(parent, node, next);
        }
        self.directionality_inserted(parent, node);
        // Last: what it closes runs an attribute change's steps.
        if self.has_seen(crate::form::OPEN_DETAILS_SEEN) {
            self.details_inserted(node);
        }
    }

    fn inserted_connected(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        previous: Option<NodeRef<'gc>>,
        next: Option<NodeRef<'gc>>,
    ) -> bool {
        let mut sheets = self.owns_style_sheets(parent);
        if sheets {
            self.style_children_changed(parent);
        }
        let mut has = self.begin_has_insert(parent, node, previous);
        // From the first input or textarea on, those connected now get
        // their UA shadow trees before the next style update.
        let controls = self.has_seen(crate::form::CONTROLS_SEEN);
        // From the first `<use>` on, those connected now are copied before
        // the next style update, and ids looked at.
        let uses = self.has_seen_uses();
        // From the first iframe, or script element that may run, on: those
        // connected now recorded in tree order, and a script that had a
        // node inserted before them.
        let steps = self.has_seen_connection_steps();
        if steps {
            self.script_children_changed(parent);
        }
        let autofocus = self.autofocus_bloom();
        let names = self.has_seen(crate::form::NAMES_SEEN);
        let top_layer = self.has_seen_top_layer();
        let mut inline_form = self.begin_inline_form_insert();
        let form_attr_bloom = self
            .has_seen(crate::form::FORM_ATTR_SEEN)
            .then(|| crate::bloom::attribute_bloom(names::local::FORM));
        // From the first `nonce` attribute on, in a document with a policy
        // from its response: the elements with one, their attributes
        // emptied after the walk (setting one runs its own steps).
        let nonces = self
            .hides_nonces(self.document_of(parent))
            .then(|| crate::bloom::attribute_bloom(names::local::NONCE));
        let mut hide = Vec::new();
        // Through its hosts' shadow trees too (DOM's "shadow-including"):
        // they are connected; their ids and sheets are their shadow
        // roots', not the document's.
        self.for_each_shadow_including_inclusive_descendant_with_tree(
            node,
            |at, in_shadow, in_root_tree| {
                self.set_flags(at, CONNECTED);
                // A shadow tree below comes whole: styled with its host.
                if in_root_tree && let Some(has) = &mut has {
                    has.visit(self, at);
                }
                if top_layer
                    && self.kind(at) == NodeKind::Element
                    && self.qualified_name(at) == Some(HTML_DIALOG)
                    && self.attribute_value_by_id(at, names::local::OPEN).is_some()
                {
                    self.ensure_dialog_close_watcher(at);
                }
                if controls {
                    self.schedule_control_tree(at);
                }
                if uses {
                    self.svg_use_node_moved(at, true);
                }
                if steps && self.has_connection_steps(at, autofocus) {
                    self.connection_steps(at);
                }
                if let Some(bits) = nonces
                    && at.bloom.get() & bits == bits
                    && self.kind(at) == NodeKind::Element
                {
                    hide.push(at);
                }
                self.sheet_owner_moved(at, &mut sheets, false);
                // A shadow root connected again: its sheets may have changed
                // while it wasn't (a `<style>` taken out then marked nothing),
                // collected again (Blink's `ShadowRootInsertedToDocument`).
                if at.scope.get() & crate::shadow::SHADOW_ROOT != 0 {
                    self.shadow_sheets_changed(at);
                }
                if self.may_have_reactions(at) {
                    self.custom_element_connected(at);
                }
                if in_root_tree && let Some(form) = &mut inline_form {
                    form.visit(self, parent, at);
                } else if let Some(bits) = form_attr_bloom
                    && at.bloom.get() & bits == bits
                    && self.is_listed(at)
                    && self.attribute_value_by_id(at, names::local::FORM).is_some()
                {
                    self.note_connected_attributed(at);
                }
                if in_shadow {
                    return;
                }
                if at.flags.get() & HAS_ID != 0 {
                    self.id_added(self.document_of(parent), at);
                }
                if names {
                    self.name_added(self.document_of(parent), at);
                }
            },
        );
        if let Some(has) = has {
            has.finish(self, previous, next);
        }
        self.set_flags(
            node,
            (StyleFlags::NEEDS_STYLE_RECALC.0 << STYLE_SHIFT)
                | (LayoutTreeFlags::NEEDS_REATTACH.0 << LAYOUT_SHIFT),
        );
        let flagged = self.flagged_for(parent);
        let layout = LayoutTreeFlags::CHILD_NEEDS_UPDATE.0 << LAYOUT_SHIFT;
        let had_own_dirty =
            Gc::ptr_eq(flagged, parent) && flagged.flags.get() & OWN_DIRTY_STYLE_MASK != 0;
        if Gc::ptr_eq(flagged, parent) {
            self.set_flags(
                flagged,
                ((StyleFlags::CHILDREN_CHANGED.0 | StyleFlags::CHILD_NEEDS_STYLE_RECALC.0)
                    << STYLE_SHIFT)
                    | layout,
            );
        } else {
            self.shadow_root_children_changed(parent, flagged, layout);
        }
        self.mark_ancestors(flagged, had_own_dirty);
        self.siblings_changed_under(parent, flagged, previous, next);
        if sheets {
            self.style_sheets_changed(parent);
        }
        if uses {
            self.svg_use_subtree_changed(parent);
        }
        for element in hide {
            self.hide_nonce(element);
        }
        if let Some(form) = inline_form {
            form.finish(self, parent, node, next);
            true
        } else {
            false
        }
    }

    /// `node` was taken out of `parent`'s children (`remove`), from
    /// between `previous` and `next`: if it was connected, its subtree
    /// isn't now; `parent`'s children and boxes change.
    #[inline]
    pub(crate) fn removed(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        previous: Option<NodeRef<'gc>>,
        next: Option<NodeRef<'gc>>,
        user_action_parent: Option<NodeRef<'gc>>,
    ) {
        self.tree_changed();
        self.document_changed(parent);
        self.collections_children_changed();
        if self.dom_changes_wanted() {
            self.note_removed(parent, node);
        }
        self.animations_removed(node);
        let connected = self.is_connected(node);
        let form_handled = if connected {
            self.removed_connected(parent, node, previous, next, user_action_parent)
        } else {
            false
        };
        if !form_handled {
            self.form_removed(parent, node, next, connected);
        }
        self.directionality_removed(parent, node);
    }

    fn removed_connected(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        previous: Option<NodeRef<'gc>>,
        next: Option<NodeRef<'gc>>,
        user_action_parent: Option<NodeRef<'gc>>,
    ) -> bool {
        let mut sheets = self.owns_style_sheets(parent);
        if sheets {
            self.style_children_changed(parent);
        }
        let mut has = self.begin_has_remove(parent, node, next);
        // The `:hover` or `:active` chain goes through it: the states move
        // to `parent` (below).
        let node_flags = node.flags.get();
        let states = node_flags & (HOVERED | ACTIVE | FOCUS_CHAIN);
        let maybe_recalc_root = (node_flags & (StyleFlags::ALL << STYLE_SHIFT)) != 0
            || (node.recalc.get() & LOCAL_RECALC) != 0
            || self.element_has_animations(node);
        let uses = self.has_seen_uses();
        let iframes = self.has_seen_removal_steps();
        let names = self.has_seen(crate::form::NAMES_SEEN);
        let top_layer = self.has_seen_top_layer();
        let forced = self.has_forced_pseudo_classes();
        let mut forced_focus = false;
        let mut inline_form = self.begin_inline_form_remove(parent, node);
        self.for_each_shadow_including_inclusive_descendant_with_tree(
            node,
            |at, in_shadow, in_root_tree| {
                // Before its states are taken off, just below.
                if in_root_tree && let Some(has) = &mut has {
                    has.visit(self, at);
                }
                if top_layer {
                    self.top_layer_node_removed(self.document_of(parent), at);
                }
                if forced {
                    forced_focus |= self.forced_pseudo_classes_removed(at);
                }
                if uses {
                    self.svg_use_node_moved(at, false);
                }
                if iframes {
                    self.frame_owner_removed(at);
                }
                at.flags
                    .set(at.flags.get() & !(CONNECTED | HOVERED | ACTIVE | FOCUS_BITS));
                if self.may_have_reactions(at) {
                    self.custom_element_disconnected(at);
                }
                // Before its tree scope is moved: its shadow root's still.
                self.sheet_owner_moved(at, &mut sheets, true);
                if in_root_tree && let Some(form) = &mut inline_form {
                    form.visit(self, node, at);
                }
                if in_shadow {
                    return;
                }
                if at.flags.get() & HAS_ID != 0
                    && let Some(key) = self.id_key_of(at)
                {
                    self.id_removed(self.document_of(parent), at, key);
                }
                if names {
                    self.name_removed(self.document_of(parent), at);
                }
            },
        );
        self.pointer_capture_subtree_removed(parent);
        if maybe_recalc_root {
            let document = self.document_of(parent);
            if self
                .style_recalc_root(document)
                .is_some_and(|root| !self.is_connected(root))
            {
                // The previous recalc root was inside the removed subtree; its
                // remaining connected ancestors may still hold
                // `CHILD_NEEDS_STYLE_RECALC`, so fall back to `document`.
                self.fallback_style_recalc_root(document);
            }
        }
        if let Some(has) = has {
            has.finish(self, previous, next);
        }
        let flagged = self.flagged_for(parent);
        let layout = LayoutTreeFlags::CHILDREN_CHANGED.0 << LAYOUT_SHIFT;
        let had_own_dirty =
            Gc::ptr_eq(flagged, parent) && flagged.flags.get() & OWN_DIRTY_STYLE_MASK != 0;
        if Gc::ptr_eq(flagged, parent) {
            self.set_flags(
                flagged,
                (StyleFlags::CHILDREN_CHANGED.0 << STYLE_SHIFT) | layout,
            );
        } else {
            self.shadow_root_children_changed(parent, flagged, layout);
        }
        self.mark_ancestors(flagged, had_own_dirty);
        self.siblings_changed_under(parent, flagged, previous, next);
        if sheets {
            // The document `node` was in, `parent`'s.
            self.style_sheets_changed(parent);
        }
        if forced_focus {
            self.forced_focus_left(parent);
        }
        if states != 0 {
            self.user_action_element_removed(parent, user_action_parent.unwrap_or(parent), states);
        }
        self.clear_disconnected_focus_starting_point(self.document_of(parent));
        if uses {
            self.svg_use_subtree_changed(parent);
        }
        if let Some(form) = inline_form {
            form.finish(self, parent, node, next);
            true
        } else {
            false
        }
    }

    /// `element`'s attribute `name` changed from `old` to `new`: if it is
    /// connected and not to be styled whole anyway, what changed is noted
    /// for the style phase, and its next sibling and parent marked (Blink's
    /// `StyleEngine::AttributeChangedForElement` skips such an element
    /// too).
    #[inline]
    pub(crate) fn attribute_changed(
        &self,
        element: NodeRef<'gc>,
        name: QualifiedName,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        if let Some(new) = new {
            self.attribute_bloomed(element, name, new);
        }
        if self.observed() {
            self.queue_attribute_record(element, name, old);
        }
        if self.dom_changes_wanted() {
            self.note_attribute(element, name);
        }
        if self.is_custom_element(element) {
            self.custom_element_attribute_changed(element, name, old, new);
        }
        self.tree_changed();
        self.document_changed(element);
        self.collections_attribute_changed(name);
        if name == CLASS_ATTRIBUTE {
            self.class_changed(element);
        }
        if name == STYLE_ATTRIBUTE {
            self.style_attribute_changed(element, new);
            if element.flags.get() & HAS_INLINE_STYLE != 0 {
                self.inline_style_attribute_changed(element);
            }
        }
        if element.more.get() & PRESENTATION_VALID != 0
            && name != CLASS_ATTRIBUTE
            && name != ID_ATTRIBUTE
            && name != STYLE_ATTRIBUTE
        {
            element.more.set(element.more.get() & !PRESENTATION_VALID);
        }
        // A plain name's number is its local name's: one read of a table.
        if names::handler_entry(name.raw()) != 0 {
            self.handler_attribute_changed(element, name.raw());
        }
        if name == crate::slot::SLOT_ATTRIBUTE || name == crate::slot::NAME_ATTRIBUTE {
            self.slot_name_changed(element, name, old, new);
        }
        if name == NONCE_ATTRIBUTE {
            self.nonce_attribute_changed(element, new);
        }
        if name == crate::slot::NAME_ATTRIBUTE {
            self.name_attribute_changed(element, old);
        }
        if (name == QualifiedName::plain(names::local::HTTP_EQUIV) && new.is_some())
            || (name == crate::slot::NAME_ATTRIBUTE
                && new.is_some_and(|value| value.eq_ignore_ascii_case("referrer"))
                && element.qualified_name() == QualifiedName::html(names::META))
        {
            self.see(crate::form::PRAGMAS_SEEN);
        }
        if name == AUTOFOCUS_ATTRIBUTE && new.is_some() {
            self.see(crate::form::AUTOFOCUS_SEEN);
        }
        if name == INERT_ATTRIBUTE && new.is_some() {
            self.see(crate::form::INERT_SEEN);
        }
        if element.qualified_name() == HTML_DIALOG {
            if name == OPEN_ATTRIBUTE {
                if old.is_some() && new.is_none() {
                    self.dialog_open_attribute_removed(element);
                } else if old.is_none() && new.is_some() {
                    self.see(crate::form::TOP_LAYER_SEEN);
                    if self.is_connected(element) {
                        self.ensure_dialog_close_watcher(element);
                    }
                }
            } else if name == CLOSEDBY_ATTRIBUTE
                && self.is_connected(element)
                && self
                    .attribute_value_by_id(element, names::local::OPEN)
                    .is_some()
            {
                self.sync_dialog_close_watcher_enabled(element);
            }
        }
        if name == POPOVER_ATTRIBUTE
            && element.qualified_name().namespace() == names::HTML_NAMESPACE
        {
            self.popover_attribute_changed(element, old, new);
        }
        if name == POPOVERTARGET_ATTRIBUTE {
            self.popovertarget_attribute_changed(element);
        }
        if name == DIR_ATTRIBUTE {
            self.dir_changed(element, new);
        }
        // A plain name's number is its local name's: one read of a table.
        if names::form_kind(name.raw()) & crate::form::CONTROL_ATTRIBUTE != 0 {
            self.control_attribute_changed(element, name.raw(), old, new);
        }
        // After the input's type above: an input's value and type decide
        // its directionality if `auto`.
        if name == VALUE_ATTRIBUTE {
            self.directionality_value_changed(element);
        }
        if name == TYPE_ATTRIBUTE {
            self.directionality_type_changed(element);
        }
        if self.is_connected(element) {
            // The same id set again leaves the tables as they are (Blink's
            // `Element::AttributeChanged` compares the old and new ids'
            // atoms before `UpdateId`).
            if name == ID_ATTRIBUTE && old != new {
                self.connected_id_changed(element, old);
                self.form_id_changed();
            }
            // An SVG element's attributes are its geometry (`x1`, `points`,
            // `viewBox`): what layout captured of its `<svg>` is out of date.
            if element.qualified_name().namespace() == names::SVG_NAMESPACE {
                self.set_needs_reattach(element);
                if new.is_some()
                    && self.has_seen(crate::form::SCRIPTS_SEEN)
                    && self.is_svg_script(element)
                    && name.local() == names::local::HREF
                    && (name.namespace() == names::NONE
                        || name.namespace() == names::XLINK_NAMESPACE)
                {
                    self.record_script(element);
                }
            }
            if self.has_seen_uses() {
                self.svg_use_attribute_changed(element, name);
            }
            if self.has_seen(
                crate::form::IFRAMES_SEEN
                    | crate::form::PRELOADS_SEEN
                    | crate::form::BASES_SEEN
                    | crate::form::PRAGMAS_SEEN,
            ) {
                self.frame_owner_attribute_changed(element, name, old, new);
            }
            self.connected_attribute_changed(element, name, old, new);
        }
        // Last: what it closes, `element` itself among it, runs these steps
        // of its own.
        if element.qualified_name() == HTML_DETAILS {
            self.details_attribute_changed(element, name, old, new);
        }
    }

    /// `element`'s `style` attribute's declarations, the one copy: parsed
    /// from the attribute the first time (and kept), none without one.
    pub fn inline_style(&self, element: NodeRef<'gc>) -> Option<Arc<CssPropertyValueSet>> {
        if element.flags.get() & HAS_INLINE_STYLE != 0 {
            if let Some(data) = self.existing_element_data(element) {
                let cell = data.into_ref().inline_style.get();
                if let Some(block) = cell.take() {
                    cell.set(Some(block.clone()));
                    return Some(block);
                }
            }
        } else if element.more.get() & HAS_STYLE_ATTRIBUTE == 0 {
            debug_assert!(
                self.existing_element_data(element).is_none_or(|data| {
                    let cell = data.into_ref().inline_style.get();
                    let block = cell.take();
                    let none = block.is_none();
                    cell.set(block);
                    none
                }) && self
                    .attribute_value_by_id(element, names::local::STYLE)
                    .is_none(),
                "element with inline style or `style` attribute must have HAS_INLINE_STYLE or HAS_STYLE_ATTRIBUTE set"
            );
            return None;
        }
        let value = self.attribute_value_by_id(element, names::local::STYLE)?;
        // Its document's policies refused it: none. Not kept, so a refused
        // one is looked at each time (they are few).
        if self.style_attribute_blocked(element) {
            return None;
        }
        let mut block = CssPropertyValueSet::parse(&value.borrow().to_str());
        // Its `url()`s against its document's base URL, its document's URL
        // the referrer.
        if block.has_unresolved_urls()
            && let Some(url) = self.document_url(self.document_of(element))
            && let Some(base) = self.document_base_url(self.document_of(element))
        {
            block.resolve_urls(&css::UrlContext::new(base, &url.to_str()));
        }
        let block = Arc::new(block);
        self.element_data(element)
            .inline_style
            .get()
            .set(Some(block.clone()));
        element.flags.set(element.flags.get() | HAS_INLINE_STYLE);
        Some(block)
    }

    /// `element`'s declarations taken out to change (`set_inline_style`
    /// puts them back): its own if no one else holds them (copy on write).
    pub fn take_inline_style(&self, element: NodeRef<'gc>) -> Arc<CssPropertyValueSet> {
        if self.observed() || self.is_custom_element(element) {
            // The attribute as it is before the change: its record's and
            // reaction's old value (`set_inline_style`).
            self.synchronize_attributes(element);
        }
        let block = self.inline_style(element).unwrap_or_default();
        if let Some(data) = self.existing_element_data(element) {
            drop(data.into_ref().inline_style.get().take());
        }
        block
    }

    /// `element`'s declarations put back as they were taken
    /// (`take_inline_style`), unchanged: no notice, the attribute as it is.
    pub fn restore_inline_style(&self, element: NodeRef<'gc>, block: Arc<CssPropertyValueSet>) {
        self.element_data(element)
            .inline_style
            .get()
            .set(Some(block));
        element.flags.set(element.flags.get() | HAS_INLINE_STYLE);
        element.more.set(element.more.get() | HAS_STYLE_ATTRIBUTE);
    }

    /// CSSOM's "update style attribute for": `block` is `element`'s
    /// declarations now, its `style` attribute serialized from them when it
    /// is next read; style is worked out again as for the attribute's
    /// change.
    pub fn set_inline_style(&self, element: NodeRef<'gc>, block: Arc<CssPropertyValueSet>) {
        if self.dom_changes_wanted() {
            self.note_inline_style(element);
        }
        let custom = self.is_custom_element(element);
        if self.observed() || custom {
            // The attribute as it was (written from the declarations
            // first, if `cssText` replaces ones not taken out).
            let old = self
                .attribute_value_by_id(element, names::local::STYLE)
                .map(|value| value.borrow().to_str().into_owned());
            if self.observed() {
                self.queue_attribute_record(element, STYLE_ATTRIBUTE, old.as_deref());
            }
            if custom {
                // Its `attributeChangedCallback` with the attribute as it
                // will be written (Blink's `StyleAttributeMutationScope`).
                self.custom_element_attribute_changed(
                    element,
                    STYLE_ATTRIBUTE,
                    old.as_deref(),
                    Some(&block.css_text()),
                );
            }
        }
        self.element_data(element)
            .inline_style
            .get()
            .set(Some(block));
        // What CSSOM writes isn't asked of the policies: the attribute
        // written from it isn't refused.
        self.set_style_attribute_blocked(element, false);
        element
            .flags
            .set(element.flags.get() | HAS_INLINE_STYLE | STYLE_ATTRIBUTE_DIRTY);
        element.more.set(element.more.get() | HAS_STYLE_ATTRIBUTE);
        self.tree_changed();
        if self.is_connected(element) {
            self.connected_attribute_changed(element, STYLE_ATTRIBUTE, None, None);
        }
    }

    /// `element`'s `style` attribute written from its declarations, with no
    /// notice (the change was noticed as CSSOM made it): before any of its
    /// attributes is read (Blink's `SynchronizeStyleAttributeInternal`).
    #[cold]
    #[inline(never)]
    pub(crate) fn synchronize_style_attribute(&self, element: NodeRef<'gc>) {
        element
            .flags
            .set(element.flags.get() & !STYLE_ATTRIBUTE_DIRTY);
        let text = self
            .existing_element_data(element)
            .and_then(|data| {
                let cell = data.into_ref().inline_style.get();
                let block = cell.take()?;
                let text = block.css_text();
                cell.set(Some(block));
                Some(text)
            })
            .unwrap_or_default();
        self.write_attribute_quietly(element, STYLE_ATTRIBUTE, &text);
    }

    /// `element`'s `style` attribute changed (`setAttribute`, the parser,
    /// removed): its declarations are parsed from it again when asked for.
    #[cold]
    #[inline(never)]
    fn inline_style_attribute_changed(&self, element: NodeRef<'gc>) {
        element
            .flags
            .set(element.flags.get() & !(HAS_INLINE_STYLE | STYLE_ATTRIBUTE_DIRTY));
        if let Some(data) = self.existing_element_data(element) {
            drop(data.into_ref().inline_style.get().take());
        }
    }

    /// `element`'s blocking wheel listeners (its own, or the document's and
    /// window's of the root) may have changed: styled again, if connected
    /// (what is below it follows if its `inside_blocking_wheel_event_handler`
    /// changes: inherited).
    pub(crate) fn wheel_listener_styled(&self, element: NodeRef<'gc>) {
        self.tree_changed();
        if self.is_connected(element) {
            self.mark_style(element, StyleFlags::ATTRIBUTES_CHANGED);
        }
    }

    /// `host` got a shadow root: its tree changed, and its boxes are built
    /// again (as its flat tree's children are its shadow tree's).
    pub(crate) fn shadow_attached(&self, host: NodeRef<'gc>) {
        self.tree_changed();
        if self.dom_changes_wanted() {
            self.note_shadow_attached(host);
        }
        // Its children in the flat tree are its shadow root's now, none
        // yet (each marks itself as it comes): its boxes made again.
        if self.is_connected(host) {
            self.fallback_style_recalc_root(self.document_of(host));
            self.set_needs_reattach(host);
        }
    }

    /// `slot`'s children in the flat tree changed (its assigned nodes, or
    /// its fallback while it has none): styled and laid out again below.
    pub(crate) fn flat_tree_children_changed(&self, slot: NodeRef<'gc>) {
        self.tree_changed();
        if self.is_connected(slot) {
            // Style: what moved between slots is marked as the assignment
            // is worked out (`assign_slottables`); the slot's own style
            // doesn't change. Its fallback may come into the flat tree,
            // never styled there: styled, the slot walked down to.
            let needs = StyleFlags::NEEDS_STYLE_RECALC.0 << STYLE_SHIFT;
            let mut child = self.first_child(slot);
            while let Some(at) = child {
                if self.kind(at) == NodeKind::Element {
                    self.set_flags(at, needs);
                }
                child = self.next_sibling(at);
            }
            self.set_flags(slot, StyleFlags::CHILD_NEEDS_STYLE_RECALC.0 << STYLE_SHIFT);
            self.mark_style_path(slot);
            // A node that comes into the flat tree may have flags of its own
            // that went up no further (it had no parent in it): the slot's
            // child bit has the build clear them.
            self.mark_layout(
                slot,
                LayoutTreeFlags(
                    LayoutTreeFlags::NEEDS_REATTACH.0 | LayoutTreeFlags::CHILD_NEEDS_UPDATE.0,
                ),
            );
        }
    }

    /// An attribute named `name` was added to `element`: an `id`, `style`,
    /// `contenteditable`, `link`, or `alink`, or a `<dialog>`'s or
    /// `<details>`' `open`, sets its monotonic fast-check flag.
    #[inline]
    pub(crate) fn attribute_added(&self, element: NodeRef<'gc>, name: QualifiedName) {
        if name == ID_ATTRIBUTE {
            element.flags.set(element.flags.get() | HAS_ID);
        } else if name == STYLE_ATTRIBUTE {
            element.more.set(element.more.get() | HAS_STYLE_ATTRIBUTE);
        } else if name == CONTENTEDITABLE_ATTRIBUTE {
            self.see(crate::form::EDITING_SEEN);
        } else if name == LINK_ATTRIBUTE || name == ALINK_ATTRIBUTE {
            self.see(crate::form::LINK_COLORS_SEEN);
        } else if name == INERT_ATTRIBUTE {
            self.see(crate::form::INERT_SEEN);
        } else if name == OPEN_ATTRIBUTE {
            if element.qualified_name() == HTML_DIALOG {
                self.see(crate::form::TOP_LAYER_SEEN);
            } else if element.qualified_name() == HTML_DETAILS {
                self.see(crate::form::OPEN_DETAILS_SEEN);
            }
        }
    }

    /// Whether any element in this DOM has ever had a `link` or `alink`
    /// attribute: until then a document's text link colors are the defaults.
    #[inline]
    pub fn has_seen_link_colors(&self) -> bool {
        self.has_seen(crate::form::LINK_COLORS_SEEN)
    }

    /// `element`'s id changed from `old` in its document's tree: its
    /// document's table follows. The old value is still the values table's
    /// (the caller holds it). Out of line: most attributes aren't ids.
    #[inline(never)]
    fn connected_id_changed(&self, element: NodeRef<'gc>, old: Option<&str>) {
        // One in a shadow tree is its shadow root's, not its document's.
        if self.shadow_scope(element).is_some() {
            return;
        }
        let document = self.document_of(element);
        if let Some(old) = old.filter(|old| !old.is_empty())
            && let Some(old) = crate::find_value(old)
        {
            self.id_removed(document, element, old.addr());
        }
        self.id_added(document, element);
    }

    /// `element`'s `name` changed from `old`: if it is one whose name the
    /// window's named access finds (`ids::name_table`), the names are
    /// looked at from now on, and its document's table follows if it is in
    /// its tree. Out of line: most elements' names aren't these.
    #[inline(never)]
    fn name_attribute_changed(&self, element: NodeRef<'gc>, old: Option<&str>) {
        let Some(table) = self.name_table(element) else {
            return;
        };
        self.see(crate::form::NAMES_SEEN);
        // One in a shadow tree is its shadow root's, not its document's.
        if self.is_connected(element) && self.shadow_scope(element).is_none() {
            self.connected_name_changed(self.document_of(element), element, table, old);
        }
    }

    /// Whether `name` is an attribute `element`'s box takes when it is
    /// built (`connected_attribute_changed`).
    fn is_box_attribute(&self, element: NodeRef<'gc>, name: QualifiedName) -> bool {
        use names::local;
        if name == CONTENTEDITABLE_ATTRIBUTE
            && self
                .qualified_name(element)
                .is_some_and(|qn| qn.namespace() == names::HTML_NAMESPACE)
        {
            return true;
        }
        let is = |local| self.qualified_name(element) == Some(QualifiedName::html(local));
        if is(local::TD) || is(local::TH) {
            name == QualifiedName::plain(local::COLSPAN)
                || name == QualifiedName::plain(local::ROWSPAN)
        } else if is(local::COL) || is(local::COLGROUP) {
            name == QualifiedName::plain(local::SPAN)
        } else if is(local::INPUT) || is(local::SELECT) {
            name == QualifiedName::plain(local::SIZE)
        } else if is(local::TEXTAREA) {
            name == QualifiedName::plain(local::ROWS) || name == QualifiedName::plain(local::COLS)
        } else {
            false
        }
    }

    fn connected_attribute_changed(
        &self,
        element: NodeRef<'gc>,
        name: QualifiedName,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        if self.owns_style_sheets(element) {
            if name == QualifiedName::plain(names::local::MEDIA) {
                self.sheet_owner_media_changed(element, new.unwrap_or_default());
            }
            // A `<style>` of another type now, or of CSS's again: asked of
            // its document's policies again (Blink's
            // `HTMLStyleElement::ParseAttribute`).
            if name == QualifiedName::plain(names::local::TYPE)
                && element.qualified_name() != LINK_ELEMENT
            {
                self.style_block_updated(element);
            }
            if element.qualified_name() == LINK_ELEMENT {
                self.element_asked_for_load(element, false);
                self.sheet_may_load(element);
            }
            self.style_sheets_changed(element);
        }
        // Attributes its box takes when it is built: a table cell's
        // `colspan` and `rowspan`, and a column's or column group's `span`
        // (Blink's `HTMLTableCellElement::ParseAttribute` and
        // `HTMLTableColElement::ParseAttribute` lay the table out again); a
        // text field's or list box's `size`, a text area's `rows` and `cols`
        // (its intrinsic size: `SetNeedsLayoutAndIntrinsicWidthsRecalc`).
        if self.is_box_attribute(element, name) {
            self.set_needs_reattach(element);
        }
        // Whether or not it is to be styled whole: what is above it isn't.
        self.has_attribute_changed(element, name, old, new);
        if self
            .style_flags(element)
            .contains(StyleFlags::NEEDS_STYLE_RECALC)
        {
            return;
        }
        match self.style_names(element) {
            Some(names) if names.uses(name, old, new) => {
                self.note_for_style(element, |changes| changes.note(name, old, new));
            }
            Some(_) => {
                #[cfg(debug_assertions)]
                self.passed_over(element, |changes| changes.note(name, old, new));
            }
            None => {}
        }
    }

    /// The names style reads of `document`'s elements, from now on: style's,
    /// as its sheets change.
    pub fn set_style_names(&self, document: NodeRef<'gc>, names: StyleNames) {
        if !names.has.is_empty() || !names.shadow_has.is_empty() {
            self.see(crate::form::HAS_ARGUMENTS_SEEN);
        }
        let data = self.ensure_document_data(document);
        let names = self.gc.alloc_in(
            &sites::OTHER,
            StyleNamesDataInit {
                names: External::new(names),
            },
        );
        data.style_names.set(self.gc, Some(names));
    }

    /// What style reads of `element`'s document's elements, none if it
    /// hasn't been styled.
    #[inline]
    pub(crate) fn style_names(&self, element: NodeRef<'gc>) -> Option<&'gc StyleNames> {
        let data = self.document_data(self.document_of(element))?;
        Some(
            data.into_ref()
                .style_names
                .get(self.gc)?
                .into_ref()
                .names
                .get(),
        )
    }

    /// The debug build's: `note` notes a change of `element` the style
    /// names passed over, for style to check.
    #[cfg(debug_assertions)]
    fn passed_over(&self, element: NodeRef<'gc>, note: impl FnOnce(&mut AttributeChanges)) {
        let mut changes = AttributeChanges::default();
        note(&mut changes);
        let document = self.node_id(self.document_of(element));
        let element = self.node_id(element);
        PASSED_OVER.with(|passed| passed.borrow_mut().push((document, element, changes)));
    }

    /// Whether any changes of `document`'s elements were passed over by
    /// `style_names` since the last recalc (the debug build's).
    #[cfg(debug_assertions)]
    pub fn has_passed_over_changes(&self, document: NodeRef<'gc>) -> bool {
        let document = self.node_id(document);
        PASSED_OVER.with(|passed| passed.borrow().iter().any(|(of, ..)| *of == document))
    }

    /// The changes of `document`'s elements the style names passed over
    /// since the last time, with the element, taken (the debug build's, for
    /// style to check that it reads none of them).
    #[cfg(debug_assertions)]
    pub fn take_passed_over_changes(
        &self,
        document: NodeRef<'gc>,
    ) -> Vec<(NodeId, AttributeChanges)> {
        let document = self.node_id(document);
        PASSED_OVER.with(|passed| {
            let mut passed = passed.borrow_mut();
            let (taken, kept) = std::mem::take(&mut *passed)
                .into_iter()
                .partition::<Vec<_>, _>(|(of, ..)| *of == document);
            *passed = kept;
            taken
                .into_iter()
                .map(|(_, element, changes)| (element, changes))
                .collect()
        })
    }

    /// `element`'s `:hover`, `:active`, a form state... (`state`,
    /// `AttributeChanges` bits) changed: noted for the style phase as an attribute's change is
    /// (Blink's `PseudoStateChanged`), if it is connected and not to be
    /// styled whole anyway.
    pub(crate) fn state_changed(&self, element: NodeRef<'gc>, state: u32) {
        self.tree_changed();
        if state & AttributeChanges::VALUE != 0 {
            self.directionality_value_changed(element);
        }
        if !self.is_connected(element) {
            return;
        }
        if state & AttributeChanges::LOOK != 0 {
            self.control_look_changed(element);
        }
        self.has_states_changed(element, state);
        if self
            .style_flags(element)
            .contains(StyleFlags::NEEDS_STYLE_RECALC)
        {
            return;
        }
        match self.style_names(element) {
            Some(names) if names.states & state != 0 => {
                self.note_for_style(element, |changes| changes.states |= state);
            }
            Some(_) => {
                #[cfg(debug_assertions)]
                self.passed_over(element, |changes| changes.states |= state);
            }
            None => {}
        }
    }

    /// A state a control's native look shows changed (`AttributeChanges::
    /// LOOK`): flagged for layout (`LayoutTreeFlags::
    /// CONTROL_STATE_CHANGED`) if it is a form control, a `<progress>` or a
    /// `<meter>`, or a part of one's UA shadow tree (Blink's `LayoutTheme::ControlStateChanged` marks
    /// the layout object of one with a native look; the DOM doesn't know
    /// the style).
    pub(crate) fn control_look_changed(&self, element: NodeRef<'gc>) {
        let control = self.form_kind(element) & (crate::form::LISTED | crate::form::LABELABLE) != 0
            || (element.scope.get() & crate::shadow::IN_SHADOW_TREE != 0
                && self.shadow_pseudo_id(element).is_some());
        if control {
            self.mark_layout(element, LayoutTreeFlags::CONTROL_STATE_CHANGED);
        }
    }

    /// What `note` notes of `element`'s change kept for the style phase,
    /// and it marked.
    pub(crate) fn note_for_style(
        &self,
        element: NodeRef<'gc>,
        note: impl FnOnce(&mut AttributeChanges),
    ) {
        let data = self.element_data(element);
        let mut changes = data.changes.get().take().unwrap_or_default();
        note(&mut changes);
        data.changes.get().set(Some(changes));
        // Its later siblings: what the style's sibling invalidation sets
        // find of them as the walk passes it (no mark here).
        self.mark_style(element, StyleFlags::ATTRIBUTES_CHANGED);
    }

    /// A character data node's data changed: if a text node toggled between
    /// empty and non-empty (`emptiness_changed`), its parent's `:empty` state
    /// may have changed; its boxes are built again, a `<style>`'s text is a
    /// new sheet, a textarea's may be a new value, an option's a new label.
    pub(crate) fn data_changed(&self, node: NodeRef<'gc>, emptiness_changed: bool) {
        self.tree_changed();
        self.document_changed(node);
        if self.dom_changes_wanted() {
            self.note_character_data(node);
        }
        if self.kind(node) == NodeKind::Text {
            self.directionality_data_changed(node);
            if let Some(parent) = self.parent(node) {
                if parent.scope.get() & crate::text_control::TEXTAREA_CHILDREN != 0 {
                    self.textarea_children_changed(parent);
                }
                self.option_text_changed(parent);
            }
        }
        if !self.is_connected(node) {
            return;
        }
        if self.kind(node) != NodeKind::Text {
            self.other_data_changed(node);
            return;
        }
        self.mark_layout(node, LayoutTreeFlags::NEEDS_REATTACH);
        let Some(parent) = self.parent(node) else {
            return;
        };
        if emptiness_changed {
            self.mark_style(parent, StyleFlags::EMPTY_CHANGED);
            self.has_emptiness_changed(parent, node);
        }
        if self.owns_style_sheets(parent) {
            self.style_children_changed(parent);
            self.style_sheets_changed(parent);
        }
        if self.has_seen_uses() {
            self.svg_use_subtree_changed(parent);
        }
    }

    /// A comment's or processing instruction's data changed: its parent's
    /// children changed steps that see it (DOM's "replace data" runs them
    /// for any character data, as Blink's `CharacterData::DidModifyData`
    /// does): a `<style>`'s sheet made again, a `<use>`'s copy. No boxes,
    /// `:empty` or text reads it.
    #[cold]
    #[inline(never)]
    fn other_data_changed(&self, node: NodeRef<'gc>) {
        if self.kind(node) == NodeKind::ProcessingInstruction && self.owns_style_sheets(node) {
            self.clear_sheet_requested(node);
            self.sheet_owner_removed(node);
            self.style_sheets_changed(node);
            if self.is_connected(node) {
                self.sheet_may_load(node);
            }
        }
        let Some(parent) = self.parent(node) else {
            return;
        };
        if self.owns_style_sheets(parent) {
            self.style_children_changed(parent);
            self.style_sheets_changed(parent);
        }
        if self.has_seen_uses() {
            self.svg_use_subtree_changed(parent);
        }
    }
}
