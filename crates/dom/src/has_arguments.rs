//! What the arguments of a document's `:has()`s ask of elements, and
//! whether a change of the DOM may change what one of them matches (Blink's
//! `RuleInvalidationData`, the names in `:has()` arguments, which
//! `StyleEngine` asks as the DOM changes: `NeedsHasInvalidationForClass`,
//! `NeedsHasInvalidationForInsertedOrRemovedElement`...). Style gives them
//! (`StyleNames::has`) as its sheets change.
//!
//! Asked at once, as each change is made: a node taken out is in no tree by
//! the time style looks. So each question is about one change, and an
//! element that lacks a name of a compound other than what changed, or has
//! an attribute with a value it doesn't ask for both before and after,
//! matches it neither before nor after: a change counts only for an element
//! with all of them (Blink's counts for any element, by the one name).
//!
//! From a change that counts, the elements whose `:has()` looked at it are
//! found (`mark_anchors`): matching left on each element it looked at which
//! way they are (`Cx::selector_flags`), as Blink's
//! `StyleEngine::InvalidateAncestorsOrSiblingsAffectedByHas` finds them.
//! Each takes the change as one of a state of its own
//! (`AttributeChanges::HAS`), and style does what it does for `:hover`'s.

use css::selector::{AttrSelectorOperator, CaseSensitivity, ElementSelectorFlags};
use elise::Gc;
use rustc_hash::FxHashMap;

use crate::style::{self, StyleFlags};
use crate::{AttributeChanges, Cx, NameId, NodeKind, NodeRef, QualifiedName, names};

/// How many siblings of a change are looked at for one whose place among
/// them counts: past them, it counts. A list made of appended children asks
/// each time of all before it otherwise.
const SIBLINGS_LOOKED_AT: usize = 32;

/// An attribute a compound asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HasAttribute {
    /// Its local name, as written and ASCII lowercase.
    pub names: [NameId; 2],
    /// What its value must be, if the compound says.
    pub value: Option<HasValue>,
}

/// What an attribute's value must be: compared ASCII case insensitively
/// whatever the selector says, as that takes in every value it matches.
#[derive(Clone, PartialEq, Eq)]
pub struct HasValue {
    pub operator: AttrSelectorOperator,
    pub value: Box<str>,
}

impl std::fmt::Debug for HasValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.value.fmt(f)
    }
}

impl HasAttribute {
    /// Whether `value`, of the attribute, is one the compound asks for.
    fn takes(&self, value: &str) -> bool {
        self.value.as_ref().is_none_or(|asked| {
            asked
                .operator
                .eval_str(value, &asked.value, CaseSensitivity::AsciiCaseInsensitive)
        })
    }
}

/// Where the elements a compound of a `:has()`'s argument matches may be,
/// for what a change of one styles again besides the elements whose
/// `:has()` looked at it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HasAround {
    /// Among those a `:has()` looks at only.
    #[default]
    Within,
    /// It may be the element with the `:has()`, or above it (the `.a` of
    /// `:has(:is(.a .b))`): what is below it is styled again.
    Above,
    /// It may be a sibling of one of those (the `.a` of `:has(:is(.a ~
    /// .b))`), or one the search stopped before (that of
    /// `:has(:nth-last-child(1 of .a))`): what its parent has is.
    Beside,
}

/// What an element must have for a compound of a `:has()`'s argument to
/// match it: what the compound names, and what those it is nested in (in
/// `:is()` or `:not()`) name.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HasCompound {
    pub around: HasAround,
    /// Its local name, as written and ASCII lowercase.
    pub local_name: Option<[NameId; 2]>,
    /// ASCII lowercase.
    pub ids: Vec<Box<str>>,
    /// By their names ASCII lowercase.
    pub classes: Vec<NameId>,
    pub attributes: Vec<HasAttribute>,
    /// The user action states it must be in (`AttributeChanges::
    /// USER_ACTION`'s). None is an element's as it comes into a tree; one
    /// that leaves it takes them along.
    pub states: u32,
}

/// Where the elements are that a node coming or going among siblings may
/// change the match of, with no change of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HasPlace {
    /// The element after it: right of a `+`, `:first-child`.
    Next,
    /// The one before it: `:last-child`.
    Previous,
    /// Those after it: a position counted from the first.
    Later,
    /// Those before it: one counted from the last.
    Earlier,
    /// Its parent: `:empty`.
    Parent,
}

/// What the arguments of some `:has()`s ask of elements.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HasArguments {
    /// The compounds an element may match as it comes or goes, by one name
    /// of theirs (the rarest: an id, then a class, an attribute, a local
    /// name), and those with none.
    elements: Named,
    local_names: FxHashMap<NameId, Vec<HasCompound>>,
    nameless: Vec<HasCompound>,
    /// The compounds a change of a name may change the match of, by it.
    changes: Named,
    /// The same of states (`AttributeChanges`' bits).
    states: Vec<(u32, HasCompound)>,
    places: Vec<(HasPlace, HasCompound)>,
    /// Some compound's element (but `states`' and `places`', which are asked
    /// of whichever element it is) may be elsewhere than among those looked
    /// at (`HasAround`): one no `:has()` looked at may count.
    elsewhere: bool,
}

/// Compounds by an id (ASCII lowercase), a class (its name ASCII
/// lowercase) or an attribute (its local name, both ways).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Named {
    ids: FxHashMap<Box<str>, Vec<HasCompound>>,
    classes: FxHashMap<NameId, Vec<HasCompound>>,
    attributes: FxHashMap<NameId, Vec<HasCompound>>,
}

/// An attribute that changed: its name, and its value before.
type Was<'a> = (QualifiedName, Option<&'a str>);

fn add(to: &mut Vec<HasCompound>, compound: &HasCompound) {
    if !to.contains(compound) {
        to.push(compound.clone());
    }
}

impl Named {
    fn extend(&mut self, other: &Self) {
        for (id, compounds) in &other.ids {
            extend(self.ids.entry(id.clone()).or_default(), compounds);
        }
        for (class, compounds) in &other.classes {
            extend(self.classes.entry(*class).or_default(), compounds);
        }
        for (attribute, compounds) in &other.attributes {
            extend(self.attributes.entry(*attribute).or_default(), compounds);
        }
    }
}

fn extend(to: &mut Vec<HasCompound>, from: &[HasCompound]) {
    for compound in from {
        add(to, compound);
    }
}

impl HasArguments {
    pub fn is_empty(&self) -> bool {
        self.elements == Named::default()
            && self.local_names.is_empty()
            && self.nameless.is_empty()
            && self.changes == Named::default()
            && self.states.is_empty()
            && self.places.is_empty()
    }

    /// An element with what `compound` asks for may match an argument, or
    /// change what one matches, as it comes or goes.
    pub fn add_element(&mut self, compound: &HasCompound) {
        self.elsewhere |= compound.around != HasAround::Within;
        if let Some(id) = compound.ids.first() {
            add(self.elements.ids.entry(id.clone()).or_default(), compound);
        } else if let Some(class) = compound.classes.first() {
            add(self.elements.classes.entry(*class).or_default(), compound);
        } else if let Some(attribute) = compound.attributes.first() {
            for name in &attribute.names {
                add(self.elements.attributes.entry(*name).or_default(), compound);
            }
        } else if let Some(names) = compound.local_name {
            for name in names {
                add(self.local_names.entry(name).or_default(), compound);
            }
        } else {
            add(&mut self.nameless, compound);
        }
    }

    /// `compound`'s match changes with id `id` (ASCII lowercase).
    pub fn add_id(&mut self, id: &str, compound: &HasCompound) {
        self.elsewhere |= compound.around != HasAround::Within;
        add(self.changes.ids.entry(id.into()).or_default(), compound);
    }

    /// `compound`'s match changes with class `class` (its name ASCII
    /// lowercase).
    pub fn add_class(&mut self, class: NameId, compound: &HasCompound) {
        self.elsewhere |= compound.around != HasAround::Within;
        add(self.changes.classes.entry(class).or_default(), compound);
    }

    /// `compound`'s match changes with the attribute of the local name
    /// `name`.
    pub fn add_attribute(&mut self, name: NameId, compound: &HasCompound) {
        self.elsewhere |= compound.around != HasAround::Within;
        add(self.changes.attributes.entry(name).or_default(), compound);
    }

    /// `compound`'s match changes with any of `states`
    /// (`AttributeChanges`' bits).
    pub fn add_states(&mut self, states: u32, compound: &HasCompound) {
        if !self
            .states
            .iter()
            .any(|(known, of)| *known == states && of == compound)
        {
            self.states.push((states, compound.clone()));
        }
    }

    /// `compound`'s match changes as nodes come and go at `place` of its
    /// element.
    pub fn add_place(&mut self, place: HasPlace, compound: &HasCompound) {
        if !self
            .places
            .iter()
            .any(|(known, of)| *known == place && of == compound)
        {
            self.places.push((place, compound.clone()));
        }
    }

    /// Takes on `other`'s.
    pub fn extend(&mut self, other: &Self) {
        self.elsewhere |= other.elsewhere;
        self.elements.extend(&other.elements);
        for (name, compounds) in &other.local_names {
            extend(self.local_names.entry(*name).or_default(), compounds);
        }
        extend(&mut self.nameless, &other.nameless);
        self.changes.extend(&other.changes);
        for (states, compound) in &other.states {
            self.add_states(*states, compound);
        }
        for (place, compound) in &other.places {
            self.add_place(*place, compound);
        }
    }

    /// The states whose changes may count.
    pub(crate) fn states(&self) -> u32 {
        self.states.iter().fold(0, |all, (states, _)| all | states)
    }
}

/// The classes `old` and `new`, values of `class` attributes, don't both
/// have, by their names ASCII lowercase: those some rule may name (one
/// never numbered is in none).
pub(crate) fn changed_classes<'a>(
    old: Option<&'a str>,
    new: Option<&'a str>,
) -> impl Iterator<Item = NameId> {
    fn tokens(value: Option<&str>) -> impl Iterator<Item = &str> {
        value.into_iter().flat_map(str::split_ascii_whitespace)
    }
    let gone = tokens(old).filter(move |class| !tokens(new).any(|other| other == *class));
    let came = tokens(new).filter(move |class| !tokens(old).any(|other| other == *class));
    gone.chain(came)
        .filter_map(|class| names::find(&lowercase(class)))
}

/// `value` ASCII lowercase, a copy only if it isn't already.
pub(crate) fn lowercase(value: &str) -> std::borrow::Cow<'_, str> {
    if value.bytes().any(|byte| byte.is_ascii_uppercase()) {
        value.to_ascii_lowercase().into()
    } else {
        value.into()
    }
}

/// What matching left on an element for those whose `:has()` looked at it
/// (`Cx::selector_flags`): the element has a `:has()` itself, or one that
/// has is before it among its siblings, or above it.
const ANCHOR: u16 = bits(
    ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR
        .union(ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT),
);
const FROM_BEFORE: u16 = bits(ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_SIBLING);
const FROM_ABOVE: u16 = bits(ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR);

#[expect(
    clippy::cast_possible_truncation,
    clippy::as_conversions,
    reason = "each is one of the low 16 bits, which are kept (`Cx::selector_flags`)"
)]
const fn bits(flags: ElementSelectorFlags) -> u16 {
    flags.bits() as u16
}

/// A subtree that comes into a tree some `:has()` looks at, or leaves it:
/// what it styles again of the rest, worked out as the walk over it goes
/// (Blink's `StyleEngine::
/// ScheduleInvalidationsForHasPseudoAffectedByInsertionOrRemoval`).
pub(crate) struct HasMoved<'gc> {
    arguments: &'gc HasArguments,
    parent: NodeRef<'gc>,
    node: NodeRef<'gc>,
    /// `node`'s `FROM_BEFORE` and `FROM_ABOVE`: whether one looked at it, or
    /// would have where it comes to.
    looked_at: u16,
    leaving: bool,
    around: Option<HasAround>,
}

impl<'gc> HasMoved<'gc> {
    /// `at`, of `node`'s subtree and its tree, is passed: before its states
    /// are taken off it, if it leaves.
    #[inline]
    pub(crate) fn visit(&mut self, cx: &Cx<'_, 'gc>, at: NodeRef<'gc>) {
        if self.looked_at & FROM_ABOVE != 0 {
            self.visit_looked_at(cx, at);
        }
    }

    fn visit_looked_at(&mut self, cx: &Cx<'_, 'gc>, at: NodeRef<'gc>) {
        if cx.kind(at) != NodeKind::Element || Gc::ptr_eq(at, self.node) {
            return;
        }
        // Nothing looks at it again if its coming doesn't count: a change
        // of it later is to find its way back all the same.
        if !self.leaving {
            cx.add_selector_flags(at, FROM_ABOVE);
        }
        if self.around.is_none()
            && cx
                .node_counts_for_has(self.arguments, at, true, self.leaving)
                .is_some()
        {
            // Its siblings came with it.
            self.around = Some(HasAround::Within);
        }
    }

    /// The walk is done: marks what is styled again. `previous` and `next`
    /// are or were `node`'s siblings.
    pub(crate) fn finish(
        self,
        cx: &Cx<'_, 'gc>,
        previous: Option<NodeRef<'gc>>,
        next: Option<NodeRef<'gc>>,
    ) {
        cx.places_changed_for_has(self.arguments, self.parent, self.node, previous, next);
        match self.around {
            Some(HasAround::Beside) => cx.siblings_changed_for_has(self.parent),
            // What is below `node`, styled for coming or gone, moved with it.
            Some(_) => cx.mark_anchors(self.looked_at, previous, Some(self.parent)),
            None => {}
        }
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// What the `:has()`s that look at `node`'s tree ask: none if there are
    /// none, or that tree is to be styled again whole already.
    #[inline]
    fn has_arguments_at(&self, node: NodeRef<'gc>) -> Option<&'gc HasArguments> {
        if !self.has_seen(crate::form::HAS_ARGUMENTS_SEEN) {
            return None;
        }
        self.has_arguments_in_tree_of(node)
    }

    #[inline(never)]
    fn has_arguments_in_tree_of(&self, node: NodeRef<'gc>) -> Option<&'gc HasArguments> {
        let names = self.style_names(node)?;
        let (arguments, root) = match self.shadow_scope(node) {
            Some(shadow) => (&names.shadow_has, self.shadow_host(shadow)?),
            None => (&names.has, self.document_element(self.document_of(node))?),
        };
        (!arguments.is_empty()
            && !self
                .style_flags(root)
                .contains(StyleFlags::NEEDS_STYLE_RECALC))
        .then_some(arguments)
    }

    /// `node`, put in `parent`'s children after `previous`, is about to be
    /// walked, if a `:has()` may look at it.
    #[inline]
    pub(crate) fn begin_has_insert(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        previous: Option<NodeRef<'gc>>,
    ) -> Option<HasMoved<'gc>> {
        let arguments = self.has_arguments_at(parent)?;
        let mut looked_at = 0;
        if self.kind(node) == NodeKind::Element {
            // One that looks at an element looks at what comes in it or
            // after it. (Below one that comes after it, once that one
            // matches: which counts itself.)
            if self.kind(parent) == NodeKind::Element {
                looked_at |= self.selector_flags(parent) & FROM_ABOVE;
            }
            if let Some(previous) = self.element_sibling(previous, false) {
                looked_at |= self.selector_flags(previous) & FROM_BEFORE;
            }
            if looked_at != 0 {
                self.add_selector_flags(node, looked_at);
            }
        }
        Some(self.has_moved(arguments, parent, node, looked_at, false))
    }

    /// `node`, taken out of `parent`'s children from before `next`, is about
    /// to be walked, if a `:has()` may have looked at it.
    #[inline]
    pub(crate) fn begin_has_remove(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        next: Option<NodeRef<'gc>>,
    ) -> Option<HasMoved<'gc>> {
        let arguments = self.has_arguments_at(parent)?;
        let looked_at = self.looked_at(node);
        // The search of a `+` ended at it: what comes next now is looked at
        // in its stead, should it match later.
        if looked_at & FROM_BEFORE != 0
            && let Some(next) = self.element_sibling(next, true)
        {
            self.add_selector_flags(next, FROM_BEFORE);
        }
        Some(self.has_moved(arguments, parent, node, looked_at, true))
    }

    fn has_moved(
        &self,
        arguments: &'gc HasArguments,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        looked_at: u16,
        leaving: bool,
    ) -> HasMoved<'gc> {
        HasMoved {
            arguments,
            parent,
            node,
            looked_at,
            leaving,
            around: self.node_counts_for_has(arguments, node, looked_at != 0, leaving),
        }
    }

    /// Which way those whose `:has()` looked at `node` are from it: none, if
    /// none did.
    fn looked_at(&self, node: NodeRef<'gc>) -> u16 {
        if self.kind(node) == NodeKind::Element {
            self.selector_flags(node) & (FROM_BEFORE | FROM_ABOVE)
        } else {
            0
        }
    }

    /// `element`, connected, had its attribute `name` changed from `old` to
    /// `new`: marks what is styled again if a `:has()` may match otherwise.
    #[inline]
    pub(crate) fn has_attribute_changed(
        &self,
        element: NodeRef<'gc>,
        name: QualifiedName,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        if let Some(arguments) = self.has_arguments_at(element) {
            self.attribute_changed_for_has(arguments, element, name, old, new);
        }
    }

    fn attribute_changed_for_has(
        &self,
        arguments: &HasArguments,
        element: NodeRef<'gc>,
        name: QualifiedName,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        if self.looked_at(element) == 0 && !arguments.elsewhere {
            return;
        }
        let changes = &arguments.changes;
        let counts = |compounds: Option<&Vec<HasCompound>>| {
            self.counts_for_has(compounds?, element, Some((name, old)))
        };
        let mut around = counts(changes.attributes.get(&name.local()));
        if name.is(names::NONE, names::CLASS) && !changes.classes.is_empty() {
            for class in changed_classes(old, new) {
                around = around.max(counts(changes.classes.get(&class)));
            }
        } else if name.is(names::NONE, names::ID) && old != new {
            for id in [old, new].into_iter().flatten() {
                around = around.max(counts(changes.ids.get(&*lowercase(id))));
            }
        }
        if let Some(around) = around {
            self.changed_for_has(element, around);
        }
    }

    /// `element`, connected, entered or left `states`
    /// (`AttributeChanges`' bits).
    #[inline]
    pub(crate) fn has_states_changed(&self, element: NodeRef<'gc>, states: u32) {
        if let Some(arguments) = self.has_arguments_at(element)
            && arguments.states() & states != 0
        {
            let compounds = arguments
                .states
                .iter()
                .filter(|(known, _)| known & states != 0)
                .map(|(_, compound)| compound);
            if let Some(around) = self.counts_for_has(compounds, element, None) {
                self.changed_for_has(element, around);
            }
        }
    }

    /// Whether a change of `element` counts for one of `compounds`: it has
    /// what one asks for (before the change, `was`, or after). The farthest
    /// around of those it does for.
    fn counts_for_has<'c>(
        &self,
        compounds: impl IntoIterator<Item = &'c HasCompound>,
        element: NodeRef<'gc>,
        was: Option<Was<'_>>,
    ) -> Option<HasAround> {
        compounds
            .into_iter()
            .filter(|compound| self.has_names_of(element, compound, was))
            .map(|compound| compound.around)
            .max()
    }

    /// Whether an argument may match `node`, which comes into the tree or
    /// (`leaving`; its states still its own) leaves it, as
    /// `counts_for_has`.
    fn node_counts_for_has(
        &self,
        arguments: &HasArguments,
        node: NodeRef<'gc>,
        looked_at: bool,
        leaving: bool,
    ) -> Option<HasAround> {
        if self.kind(node) != NodeKind::Element || (!looked_at && !arguments.elsewhere) {
            return None;
        }
        // DevTools' forced ones aren't in the flags.
        let states = if self.has_forced_pseudo_classes() {
            AttributeChanges::USER_ACTION
        } else if leaving {
            user_action_states(node)
        } else {
            0
        };
        let counts = |compounds: Option<&Vec<HasCompound>>| {
            let compounds = compounds?
                .iter()
                .filter(|compound| compound.states & !states == 0);
            self.counts_for_has(compounds, node, None)
        };
        let elements = &arguments.elements;
        let mut around = counts(Some(&arguments.nameless));
        if !arguments.local_names.is_empty() {
            let name = node.qualified_name().local();
            around = around.max(counts(arguments.local_names.get(&name)));
        }
        if !elements.classes.is_empty() {
            for class in self.class_names(node) {
                around = around.max(counts(elements.classes.get(&class.lower)));
            }
        }
        if !elements.attributes.is_empty() {
            self.for_each_attribute_local(node, |name| {
                around = around.max(counts(elements.attributes.get(&name)));
            });
        }
        if !elements.ids.is_empty()
            && let Some(id) = self.attribute_value_by_id(node, names::ID)
        {
            around = around.max(counts(elements.ids.get(&*lowercase(&id.borrow().to_str()))));
        }
        around
    }

    /// `node`, a text node between `previous` and `next` in `parent`, has
    /// some text now or none any more.
    pub(crate) fn has_emptiness_changed(&self, parent: NodeRef<'gc>, node: NodeRef<'gc>) {
        if let Some(arguments) = self.has_arguments_at(parent) {
            self.places_changed_for_has(
                arguments,
                parent,
                node,
                self.previous_sibling(node),
                self.next_sibling(node),
            );
        }
    }

    /// Marks what is styled again for the elements an argument may match
    /// otherwise for their place: `node` came to be or was between
    /// `previous` and `next`, children of `parent`, or (a text node) has
    /// some text now or none any more.
    fn places_changed_for_has(
        &self,
        arguments: &HasArguments,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        previous: Option<NodeRef<'gc>>,
        next: Option<NodeRef<'gc>>,
    ) {
        if arguments.places.is_empty() {
            return;
        }
        let is_element = self.kind(node) == NodeKind::Element;
        // Whether it was all `parent` had, as far as its neighbors tell.
        let alone = || {
            (is_element || self.kind(node) == NodeKind::Text)
                && ![previous, next]
                    .into_iter()
                    .flatten()
                    .any(|sibling| match self.kind(sibling) {
                        NodeKind::Element => true,
                        NodeKind::Text => self
                            .text_data(sibling)
                            .is_some_and(|data| !data.borrow().to_str().is_empty()),
                        _ => false,
                    })
        };
        for (place, compound) in &arguments.places {
            let changed = |element: NodeRef<'gc>| {
                if self.has_names_of(element, compound, None) {
                    self.changed_for_has(element, compound.around);
                }
            };
            match place {
                HasPlace::Parent => {
                    if self.kind(parent) == NodeKind::Element && alone() {
                        changed(parent);
                    }
                }
                _ if !is_element => {}
                HasPlace::Next => {
                    self.element_sibling(next, true)
                        .into_iter()
                        .for_each(changed);
                }
                HasPlace::Previous => {
                    self.element_sibling(previous, false)
                        .into_iter()
                        .for_each(changed);
                }
                HasPlace::Later | HasPlace::Earlier => {
                    let forward = *place == HasPlace::Later;
                    let first =
                        self.element_sibling(if forward { next } else { previous }, forward);
                    let mut siblings = std::iter::successors(first, |&at| {
                        let after = if forward {
                            self.next_sibling(at)
                        } else {
                            self.previous_sibling(at)
                        };
                        self.element_sibling(after, forward)
                    });
                    siblings.by_ref().take(SIBLINGS_LOOKED_AT).for_each(changed);
                    if siblings.next().is_some() {
                        self.siblings_changed_for_has(parent);
                    }
                }
            }
        }
    }

    /// Marks what a change of `element` that counts, for a compound
    /// `around` it, styles again.
    fn changed_for_has(&self, element: NodeRef<'gc>, around: HasAround) {
        let parent = self.parent(element);
        match around {
            HasAround::Beside
                if let Some(parent) = parent
                    && self.kind(parent) != NodeKind::Document =>
            {
                self.siblings_changed_for_has(parent);
                return;
            }
            HasAround::Above | HasAround::Beside => self.restyle_for_has(element),
            HasAround::Within => {}
        }
        self.mark_anchors(
            self.looked_at(element),
            self.previous_sibling(element),
            parent,
        );
    }

    /// Marks what any of `parent`'s children styles again of what a
    /// `:has()` among them, below them or above them looks at: all of
    /// `parent`'s subtree, and those above.
    fn siblings_changed_for_has(&self, parent: NodeRef<'gc>) {
        self.restyle_for_has(parent);
        self.mark_anchors(
            self.looked_at(parent),
            self.previous_sibling(parent),
            self.parent(parent),
        );
    }

    /// `node` (an element, or a shadow root, for its host) styled again,
    /// with its subtree, and what its own `:has()` styles after it.
    fn restyle_for_has(&self, node: NodeRef<'gc>) {
        self.set_needs_style_recalc(node);
        if self.kind(node) == NodeKind::Element {
            self.mark_anchor(node, self.selector_flags(node));
        }
    }

    /// Marks the elements whose `:has()` looked at one between `previous`
    /// and what comes after it in `parent`, which has `looked_at` of its
    /// flags: those before it, as long as the search came by them, and
    /// those above it, and the same of each of these.
    fn mark_anchors(
        &self,
        looked_at: u16,
        previous: Option<NodeRef<'gc>>,
        parent: Option<NodeRef<'gc>>,
    ) {
        let (mut looked_at, mut previous, mut parent) = (looked_at, previous, parent);
        loop {
            if looked_at & FROM_BEFORE != 0 {
                while let Some(sibling) = self.element_sibling(previous, false) {
                    let flags = self.selector_flags(sibling);
                    if flags & FROM_BEFORE == 0 {
                        break;
                    }
                    self.mark_anchor(sibling, flags);
                    previous = self.previous_sibling(sibling);
                }
            }
            // A `:has()` of a shadow tree's elements looks no farther up
            // than its root.
            let Some(above) = parent.filter(|&parent| {
                looked_at & FROM_ABOVE != 0 && self.kind(parent) == NodeKind::Element
            }) else {
                return;
            };
            let flags = self.selector_flags(above);
            if flags & FROM_ABOVE == 0 {
                return;
            }
            self.mark_anchor(above, flags);
            looked_at = flags;
            previous = self.previous_sibling(above);
            parent = self.parent(above);
        }
    }

    /// `element`, of `flags`, may be matched by its `:has()` otherwise, if
    /// it has one: noted as a state of it that changed, whether or not it is
    /// to be styled again (its siblings aren't).
    fn mark_anchor(&self, element: NodeRef<'gc>, flags: u16) {
        if flags & ANCHOR != 0 {
            self.note_for_style(element, |changes| changes.states |= AttributeChanges::HAS);
        }
    }

    /// Whether `element` has all `compound` asks for but its states, the
    /// attribute that changed (`was`) taken both as it is and as it was.
    fn has_names_of(
        &self,
        element: NodeRef<'gc>,
        compound: &HasCompound,
        was: Option<Was<'_>>,
    ) -> bool {
        if compound
            .local_name
            .is_some_and(|names| !names.contains(&element.qualified_name().local()))
        {
            return false;
        }
        let old = |attribute| {
            was.filter(|(name, _)| name.is(names::NONE, attribute))
                .and_then(|(_, old)| old)
        };
        compound.ids.iter().all(|id| {
            old(names::ID).is_some_and(|old| old.eq_ignore_ascii_case(id))
                || self
                    .attribute_value_by_id(element, names::ID)
                    .is_some_and(|value| value.borrow().to_str().eq_ignore_ascii_case(id))
        }) && compound.classes.iter().all(|class| {
            self.class_names(element)
                .iter()
                .any(|name| name.lower == *class)
                || old(names::CLASS).is_some_and(|old| {
                    old.split_ascii_whitespace()
                        .any(|old| names::find(&lowercase(old)) == Some(*class))
                })
        }) && compound
            .attributes
            .iter()
            .all(|asked| self.has_attribute_of(element, asked, was))
    }

    fn has_attribute_of(
        &self,
        element: NodeRef<'gc>,
        asked: &HasAttribute,
        was: Option<Was<'_>>,
    ) -> bool {
        let was = was.filter(|(name, _)| asked.names.contains(&name.local()));
        // A `style` attribute isn't written out to look at its value, nor
        // is its old one known.
        if asked.value.is_none() || asked.names.contains(&names::local::STYLE) {
            let mut found = was.is_some();
            if !found {
                self.for_each_attribute_local(element, |name| found |= asked.names.contains(&name));
            }
            return found;
        }
        let mut found = was
            .and_then(|(_, old)| old)
            .is_some_and(|old| asked.takes(old));
        if !found {
            self.for_each_attribute_raw(element, false, |name, value| {
                found = found
                    || (asked.names.contains(&name.local())
                        && asked.takes(&value.borrow().to_str()));
            });
        }
        found
    }
}

/// The user action states `element` is in, as `AttributeChanges`' bits.
fn user_action_states(element: NodeRef<'_>) -> u32 {
    let flags = element.flags.get();
    [
        (style::HOVERED, AttributeChanges::HOVER),
        (style::ACTIVE, AttributeChanges::ACTIVE),
        (style::FOCUSED, AttributeChanges::FOCUS),
        (style::FOCUS_WITHIN, AttributeChanges::FOCUS_WITHIN),
        (style::FOCUS_VISIBLE, AttributeChanges::FOCUS_VISIBLE),
    ]
    .into_iter()
    .filter(|(flag, _)| flags & flag != 0)
    .fold(0, |states, (_, state)| states | state)
}
