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
//! A change that counts has its whole tree styled again: what is above it
//! that has a `:has()` isn't looked for.

use css::selector::{AttrSelectorOperator, CaseSensitivity};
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

/// What an element must have for a compound of a `:has()`'s argument to
/// match it: what the compound names, and what those it is nested in (in
/// `:is()` or `:not()`) name.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HasCompound {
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
        add(self.changes.ids.entry(id.into()).or_default(), compound);
    }

    /// `compound`'s match changes with class `class` (its name ASCII
    /// lowercase).
    pub fn add_class(&mut self, class: NameId, compound: &HasCompound) {
        add(self.changes.classes.entry(class).or_default(), compound);
    }

    /// `compound`'s match changes with the attribute of the local name
    /// `name`.
    pub fn add_attribute(&mut self, name: NameId, compound: &HasCompound) {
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

impl<'gc> Cx<'_, 'gc> {
    /// What the `:has()`s that look at `node`'s tree ask, and the element
    /// to be styled again, with its subtree, if a change there counts (the
    /// tree's root, or its host): none if there are none, or that element
    /// is to be styled again already.
    #[inline]
    pub(crate) fn has_arguments_at(
        &self,
        node: NodeRef<'gc>,
    ) -> Option<(&'gc HasArguments, NodeRef<'gc>)> {
        if !self.has_seen(crate::form::HAS_ARGUMENTS_SEEN) {
            return None;
        }
        self.has_arguments_in_tree_of(node)
    }

    #[inline(never)]
    fn has_arguments_in_tree_of(
        &self,
        node: NodeRef<'gc>,
    ) -> Option<(&'gc HasArguments, NodeRef<'gc>)> {
        let names = self.style_names(node)?;
        let (arguments, root) = match self.shadow_scope(node) {
            Some(shadow) => (&names.shadow_has, self.shadow_host(shadow)?),
            None => (&names.has, self.document_element(self.document_of(node))?),
        };
        (!arguments.is_empty()
            && !self
                .style_flags(root)
                .contains(StyleFlags::NEEDS_STYLE_RECALC))
        .then_some((arguments, root))
    }

    /// `element`, connected, had its attribute `name` changed from `old` to
    /// `new`: styled again if a `:has()` may match otherwise.
    #[inline]
    pub(crate) fn has_attribute_changed(
        &self,
        element: NodeRef<'gc>,
        name: QualifiedName,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        if let Some((arguments, root)) = self.has_arguments_at(element)
            && self.attribute_counts_for_has(arguments, element, name, old, new)
        {
            self.set_needs_style_recalc(root);
        }
    }

    fn attribute_counts_for_has(
        &self,
        arguments: &HasArguments,
        element: NodeRef<'gc>,
        name: QualifiedName,
        old: Option<&str>,
        new: Option<&str>,
    ) -> bool {
        let changes = &arguments.changes;
        let counts = |compounds: Option<&Vec<HasCompound>>| {
            compounds.is_some_and(|compounds| {
                compounds
                    .iter()
                    .any(|compound| self.has_names_of(element, compound, Some((name, old))))
            })
        };
        if counts(changes.attributes.get(&name.local())) {
            return true;
        }
        if name.is(names::NONE, names::CLASS) {
            return !changes.classes.is_empty()
                && changed_classes(old, new).any(|class| counts(changes.classes.get(&class)));
        }
        name.is(names::NONE, names::ID)
            && old != new
            && [old, new]
                .into_iter()
                .flatten()
                .any(|id| counts(changes.ids.get(&*lowercase(id))))
    }

    /// `element`, connected, entered or left `states`
    /// (`AttributeChanges`' bits).
    #[inline]
    pub(crate) fn has_states_changed(&self, element: NodeRef<'gc>, states: u32) {
        if let Some((arguments, root)) = self.has_arguments_at(element)
            && arguments.states.iter().any(|(known, compound)| {
                known & states != 0 && self.has_names_of(element, compound, None)
            })
        {
            self.set_needs_style_recalc(root);
        }
    }

    /// Whether an argument may match `node`, which comes into the tree or
    /// (`leaving`; its states still its own) leaves it.
    pub(crate) fn node_counts_for_has(
        &self,
        arguments: &HasArguments,
        node: NodeRef<'gc>,
        leaving: bool,
    ) -> bool {
        if self.kind(node) != NodeKind::Element {
            return false;
        }
        // DevTools' forced ones aren't in the flags.
        let states = if self.has_forced_pseudo_classes() {
            AttributeChanges::USER_ACTION
        } else if leaving {
            user_action_states(node)
        } else {
            0
        };
        let counts = |compounds: &[HasCompound]| {
            compounds.iter().any(|compound| {
                compound.states & !states == 0 && self.has_names_of(node, compound, None)
            })
        };
        if counts(&arguments.nameless) {
            return true;
        }
        let of_name = |by: &FxHashMap<NameId, Vec<HasCompound>>, name: NameId| {
            by.get(&name).is_some_and(|compounds| counts(compounds))
        };
        let elements = &arguments.elements;
        if !arguments.local_names.is_empty()
            && of_name(&arguments.local_names, node.qualified_name().local())
        {
            return true;
        }
        if !elements.classes.is_empty()
            && self
                .class_names(node)
                .iter()
                .any(|class| of_name(&elements.classes, class.lower))
        {
            return true;
        }
        if !elements.attributes.is_empty() {
            let mut found = false;
            self.for_each_attribute_local(node, |name| {
                found = found || of_name(&elements.attributes, name);
            });
            if found {
                return true;
            }
        }
        !elements.ids.is_empty()
            && self
                .attribute_value_by_id(node, names::ID)
                .is_some_and(|id| {
                    elements
                        .ids
                        .get(&*lowercase(&id.borrow().to_str()))
                        .is_some_and(|compounds| counts(compounds))
                })
    }

    /// Whether an argument may match an element otherwise for its place:
    /// `node` came to be or was between `previous` and `next`, children of
    /// `parent`, or (a text node) has some text now or none any more.
    pub(crate) fn place_counts_for_has(
        &self,
        arguments: &HasArguments,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        previous: Option<NodeRef<'gc>>,
        next: Option<NodeRef<'gc>>,
    ) -> bool {
        if arguments.places.is_empty() {
            return false;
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
        arguments.places.iter().any(|(place, compound)| {
            let fits = |element: NodeRef<'gc>| self.has_names_of(element, compound, None);
            match place {
                HasPlace::Parent => {
                    self.kind(parent) == NodeKind::Element && fits(parent) && alone()
                }
                _ if !is_element => false,
                HasPlace::Next => self.element_sibling(next, true).is_some_and(fits),
                HasPlace::Previous => self.element_sibling(previous, false).is_some_and(fits),
                HasPlace::Later | HasPlace::Earlier => {
                    let forward = *place == HasPlace::Later;
                    let first =
                        self.element_sibling(if forward { next } else { previous }, forward);
                    std::iter::successors(first, |&at| {
                        let after = if forward {
                            self.next_sibling(at)
                        } else {
                            self.previous_sibling(at)
                        };
                        self.element_sibling(after, forward)
                    })
                    .enumerate()
                    .any(|(looked_at, sibling)| looked_at >= SIBLINGS_LOOKED_AT || fits(sibling))
                }
            }
        })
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
