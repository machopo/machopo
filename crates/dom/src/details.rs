//! `<details>` and its `<summary>` (Blink's `HTMLDetailsElement` and
//! `HTMLSummaryElement`): which summary is its own, what a change of its
//! `open` and `name` does (a `toggle` queued, the others of its name
//! closed), and which slot of its UA shadow tree (`ua_shadow`) each child is
//! in.

use elise::Gc;

use crate::{Cx, NodeKind, NodeRef, QualifiedName, ToggleState, names};

/// The `name` of the slot of a `<details>`' UA shadow tree its main summary is
/// in; its other children are in the one without a name.
pub(crate) const SUMMARY_SLOT: &str = "summary";

const NAME_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::NAME);
const OPEN_ATTRIBUTE: QualifiedName = QualifiedName::plain(names::local::OPEN);

impl<'gc> Cx<'_, 'gc> {
    pub fn is_details(&self, node: NodeRef<'gc>) -> bool {
        self.is_html_named(node, names::local::DETAILS)
    }

    fn is_summary(&self, node: NodeRef<'gc>) -> bool {
        self.is_html_named(node, names::local::SUMMARY)
    }

    /// `details`' main summary: its first `<summary>` child (Blink's
    /// `FindMainSummary`; without one the UA shadow tree's own is shown).
    pub fn main_summary(&self, details: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        std::iter::successors(self.first_child(details), |&child| self.next_sibling(child))
            .find(|&child| self.is_summary(child))
    }

    /// The `<details>` `node` is the summary of, if it is: a `<details>`'
    /// main summary, or the UA shadow tree's own of one without (Blink's
    /// `HTMLSummaryElement::DetailsElement` with `IsMainSummary`).
    pub fn details_of_summary(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        if !self.is_summary(node) {
            return None;
        }
        if let Some(parent) = self.parent(node).filter(|&parent| self.is_details(parent)) {
            return self
                .main_summary(parent)
                .is_some_and(|main| Gc::ptr_eq(main, node))
                .then_some(parent);
        }
        let host = self.shadow_host(self.containing_shadow_root(node)?)?;
        (self.is_details(host) && self.main_summary(host).is_none()).then_some(host)
    }

    /// The `<details>` `node` is one of the contents of: a child of it, other
    /// than its main summary, which shows only while it is open (Blink's
    /// `HTMLDetailsElement::IsAssignedToContentSlot`).
    pub fn details_with_content(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let details = self
            .parent(node)
            .filter(|&parent| self.is_details(parent))?;
        let main = self.main_summary(details);
        main.is_none_or(|main| !Gc::ptr_eq(main, node))
            .then_some(details)
    }

    /// Whether `details` is open.
    pub fn is_open_details(&self, details: NodeRef<'gc>) -> bool {
        self.attribute_value_by_id(details, names::local::OPEN)
            .is_some()
    }

    /// Opens `details` if it is closed, closes it if it is open (HTML's
    /// activation behavior of a summary).
    pub fn toggle_details(&self, details: NodeRef<'gc>) {
        if self.is_open_details(details) {
            self.remove_attribute_numbered(details, names::local::OPEN);
        } else {
            self.set_attribute_numbered(details, names::local::OPEN, "");
        }
    }

    /// The name of the slot `child` of a `<details>` with the main summary
    /// `main` is in: whatever its `slot` says, which is the page's.
    pub(crate) fn details_slot_name(
        &self,
        child: NodeRef<'gc>,
        main: Option<NodeRef<'gc>>,
    ) -> &'static str {
        if main.is_some_and(|main| Gc::ptr_eq(main, child)) {
            SUMMARY_SLOT
        } else {
            ""
        }
    }

    /// Whether `child`, coming to or going from `details`' children, may make
    /// another child its main summary.
    pub(crate) fn may_change_main_summary(
        &self,
        details: NodeRef<'gc>,
        child: NodeRef<'gc>,
    ) -> bool {
        self.is_summary(child) && self.is_details(details)
    }

    /// `details`' attribute `name` changed (HTML's details attribute change
    /// steps): opened or closed, a `toggle` is queued; opened, the open one of
    /// its name group is closed; renamed into a group that has an open one,
    /// it is closed itself.
    pub(crate) fn details_attribute_changed(
        &self,
        details: NodeRef<'gc>,
        name: QualifiedName,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        if name == OPEN_ATTRIBUTE && old.is_some() != new.is_some() {
            let (before, after) = if new.is_some() {
                (ToggleState::Closed, ToggleState::Open)
            } else {
                (ToggleState::Open, ToggleState::Closed)
            };
            self.queue_toggle_event_task(details, before, after, None);
            if new.is_some()
                && let Some(other) = self.other_open_in_name_group(details)
            {
                self.remove_attribute_numbered(other, names::local::OPEN);
            }
        } else if name == NAME_ATTRIBUTE {
            self.close_details_if_group_has_open(details);
        }
    }

    /// `node` was put in a tree: the open ones with a name in its subtree are
    /// closed, in tree order, while their groups have another open one
    /// (HTML's details insertion steps; Blink's `InsertedInto`).
    #[cold]
    #[inline(never)]
    pub(crate) fn details_inserted(&self, node: NodeRef<'gc>) {
        let open = crate::bloom::attribute_bloom(names::local::OPEN);
        // Closed after the walk: an attribute's change runs its own steps.
        let mut found = Vec::new();
        self.for_each_shadow_including_inclusive_descendant(node, |at, _| {
            if at.bloom.get() & open == open
                && self.kind(at) == NodeKind::Element
                && self.is_details(at)
            {
                found.push(at);
            }
        });
        for details in found {
            self.close_details_if_group_has_open(details);
        }
    }

    /// HTML's "ensure details exclusivity by closing the given element if
    /// needed" (Blink's `MaybeCloseForExclusivity`).
    fn close_details_if_group_has_open(&self, details: NodeRef<'gc>) {
        if self.is_open_details(details) && self.other_open_in_name_group(details).is_some() {
            self.remove_attribute_numbered(details, names::local::OPEN);
        }
    }

    /// The other open one of `details`' name group (HTML's: those in its tree
    /// with the same `name`, not empty): there is one at most, as each that
    /// opens, comes or is renamed closes it or itself. The tree is walked
    /// (Blink's `OtherElementsInNameGroup`): one is opened by a click, now
    /// and then.
    fn other_open_in_name_group(&self, details: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let name = self
            .attribute_value_by_id(details, names::NAME)
            .map(|name| name.to_owned())
            .filter(|name| !name.is_empty())?;
        let root = self.tree_root(details);
        std::iter::successors(Some(root), |&node| self.next_in_subtree(node, root)).find(|&node| {
            !Gc::ptr_eq(node, details)
                && self.is_details(node)
                && self.is_open_details(node)
                && self
                    .attribute_value_by_id(node, names::NAME)
                    .is_some_and(|own| *own.borrow() == name)
        })
    }
}
