//! Shadow trees (DOM's, Blink's `ShadowRoot` and `TreeScope`): a shadow
//! root is a document fragment whose data is a `ShadowRootData` (its host
//! and settings), its host's element data pointing back at it. A node in a
//! shadow tree has its shadow root as its owner (its tree scope's root,
//! Blink's `tree_scope_`) and `IN_SHADOW_TREE` set; its node document is
//! its shadow root's owner. The tree scope of a node is so one read; a
//! subtree going into or out of a shadow tree has its owners moved
//! (`set_shadow_scope`, Blink's `TreeScopeAdopter`).

use std::cell::Cell;

use elise::{Gc, GcObject, HeapVector, Member};

use crate::{Cx, Node, NodeKind, NodeRareData, NodeRef, names, sites, style};

thread_local! {
    /// How many times, on this thread, a node was retargeted against
    /// another (`Cx::retarget`). Counted in debug builds only.
    static RETARGETS: Cell<u64> = const { Cell::new(0) };
}

/// How many times, on this thread, a node was retargeted against another:
/// what tells a dispatch's path through shadow trees retargets once a
/// tree scope it goes through, not once a node. `None` in release builds.
/// For tests.
pub fn retargets_for_testing() -> Option<u64> {
    cfg!(debug_assertions).then(|| RETARGETS.get())
}

/// `Node::scope`: a node in a shadow tree (its owner is its shadow root);
/// a shadow root; an element hosting one.
pub(crate) const IN_SHADOW_TREE: u8 = 1 << 0;
pub(crate) const SHADOW_ROOT: u8 = 1 << 1;
pub(crate) const SHADOW_HOST: u8 = 1 << 2;

/// A shadow root's data: its host, its settings (`ShadowRootInit`, as
/// bits) and its listeners and observers.
#[derive(GcObject)]
pub struct ShadowRootData {
    host: Member<Node>,
    settings: Cell<u16>,
    pub(crate) rare: Member<NodeRareData>,
    /// Its slots in tree order (`slot`), and which of it and the
    /// assignment are out of date (`slot::SLOTS_STALE`,
    /// `ASSIGNMENT_STALE`).
    pub(crate) slots: Member<HeapVector<Node>>,
    pub(crate) slot_state: Cell<u8>,
    /// It is in the DOM's list of shadow roots whose sheets may have
    /// changed (`take_sheet_changed_roots`).
    pub(crate) sheets_listed: Cell<bool>,
    /// Its adopted sheets (`adoptedStyleSheets`), once it has had some.
    pub(crate) adopted: Member<HeapVector<crate::style_sheet::CssStyleSheet>>,
    /// Its `styleSheets`, once script asked for it.
    pub(crate) style_sheets: Member<crate::StyleSheetList>,
    /// What matching selectors found its children depend on of it as their
    /// parent (`Cx::selector_flags`), only ever added to.
    pub(crate) selector_flags: Cell<u16>,
}

/// `ShadowRootData::settings`: the mode in the low bits.
const MODE_MASK: u16 = 0b11;
const DELEGATES_FOCUS: u16 = 1 << 2;
const MANUAL_SLOTS: u16 = 1 << 3;
const CLONABLE: u16 = 1 << 4;
const SERIALIZABLE: u16 = 1 << 5;
/// DOM's "declarative": the parser attached it (`<template
/// shadowrootmode>`), and no `attachShadow` has taken it over since.
const DECLARATIVE: u16 = 1 << 6;
/// Its host's [`HostLook`].
const HOST_LOOK: u16 = 0b111 << 7;

/// How the host of a UA shadow tree looks, as style last found it on its way
/// into the tree: what the UA's rules for the tree's parts ask (Blink's
/// `StyleUAShadowHostData`, which the host's computed style has).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostLook(u16);

impl HostLook {
    /// It has a native look (`ComputedStyle::effective_appearance`).
    pub const NATIVE: Self = Self(1 << 7);
    /// It is an `<img>` without its image, laid out as if it had one: in the
    /// size its style gives it.
    pub const SIZED_IMAGE: Self = Self(1 << 8);
    /// It is an `<img>` without its image that says so by an icon.
    pub const BROKEN_IMAGE: Self = Self(1 << 9);

    /// This and, if `on`, `other`.
    #[must_use]
    pub fn with(self, other: Self, on: bool) -> Self {
        Self(self.0 | if on { other.0 } else { 0 })
    }

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// The HTML elements DOM's "attach a shadow root" takes besides a valid
/// custom element name's.
const SHADOW_HOSTS: [crate::NameId; 18] = [
    names::local::ARTICLE,
    names::local::ASIDE,
    names::local::BLOCKQUOTE,
    names::local::BODY,
    names::local::DIV,
    names::local::FOOTER,
    names::local::H1,
    names::local::H2,
    names::local::H3,
    names::local::H4,
    names::local::H5,
    names::local::H6,
    names::local::HEADER,
    names::local::MAIN,
    names::local::NAV,
    names::local::P,
    names::local::SECTION,
    names::local::SPAN,
];

/// Why DOM's "attach a shadow root" can't attach one to an element, before
/// it looks at the one it may have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowHostError {
    /// Not an HTML element of the list, nor one with a valid custom
    /// element name.
    NotAHost,
    /// Its name's custom element definition's `disabledFeatures` has
    /// `shadow`.
    Disabled,
}

/// A shadow root's mode (DOM's; `UserAgent` is Blink's, for the form
/// controls' trees: closed to script).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowRootMode {
    Open,
    Closed,
    UserAgent,
}

/// How a shadow root's slots get their nodes (DOM's "slot assignment").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotAssignmentMode {
    Named,
    Manual,
}

/// What a shadow root is made with (`attachShadow`'s `ShadowRootInit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShadowRootInit {
    pub mode: ShadowRootMode,
    pub delegates_focus: bool,
    pub slot_assignment: SlotAssignmentMode,
    pub clonable: bool,
    pub serializable: bool,
}

impl ShadowRootInit {
    fn bits(self) -> u16 {
        let mode = match self.mode {
            ShadowRootMode::Open => 0,
            ShadowRootMode::Closed => 1,
            ShadowRootMode::UserAgent => 2,
        };
        [
            (self.delegates_focus, DELEGATES_FOCUS),
            (
                self.slot_assignment == SlotAssignmentMode::Manual,
                MANUAL_SLOTS,
            ),
            (self.clonable, CLONABLE),
            (self.serializable, SERIALIZABLE),
        ]
        .into_iter()
        .filter(|&(on, _)| on)
        .fold(mode, |bits, (_, bit)| bits | bit)
    }

    fn from_bits(bits: u16) -> Self {
        Self {
            mode: match bits & MODE_MASK {
                0 => ShadowRootMode::Open,
                1 => ShadowRootMode::Closed,
                _ => ShadowRootMode::UserAgent,
            },
            delegates_focus: bits & DELEGATES_FOCUS != 0,
            slot_assignment: if bits & MANUAL_SLOTS != 0 {
                SlotAssignmentMode::Manual
            } else {
                SlotAssignmentMode::Named
            },
            clonable: bits & CLONABLE != 0,
            serializable: bits & SERIALIZABLE != 0,
        }
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// A new shadow root of `host`, an element with none (DOM's "attach a
    /// shadow root", its checks the caller's): in `host`'s document,
    /// connected if `host` is.
    pub fn attach_shadow(&self, host: NodeRef<'gc>, init: ShadowRootInit) -> NodeRef<'gc> {
        debug_assert!(self.kind(host) == NodeKind::Element && self.shadow_root(host).is_none());
        let root = self.create_document_fragment(self.document_of(host));
        let data = self.gc.alloc_in(
            &sites::OTHER,
            ShadowRootDataInit {
                host: Some(host),
                settings: Cell::new(init.bits()),
                rare: None,
                slots: None,
                slot_state: Cell::new(crate::slot::SLOTS_STALE | crate::slot::ASSIGNMENT_STALE),
                sheets_listed: Cell::new(false),
                adopted: None,
                style_sheets: None,
                selector_flags: Cell::new(0),
            },
        );
        root.data.set(self.gc, Some(data.erase()));
        root.scope.set(root.scope.get() | SHADOW_ROOT);
        host.scope.set(host.scope.get() | SHADOW_HOST);
        self.assignment_stale(root);
        self.element_data(host).shadow_root.set(self.gc, Some(root));
        if self.is_connected(host) {
            self.set_flag(root, style::CONNECTED, true);
        }
        self.shadow_attached(host);
        root
    }

    /// DOM's "attach a shadow root"'s checks of `element` itself (an HTML
    /// element of the list or with a valid custom element name, whose
    /// definition, looked up by its name, doesn't disable shadows): the
    /// shadow root it may have is the caller's to look at.
    pub fn shadow_host_check(&self, element: NodeRef<'gc>) -> Result<(), ShadowHostError> {
        let name = self
            .element_name(element)
            .ok_or(ShadowHostError::NotAHost)?;
        if name.namespace != names::HTML_NAMESPACE {
            return Err(ShadowHostError::NotAHost);
        }
        let custom = !SHADOW_HOSTS.contains(&name.local)
            && crate::custom_element::is_valid_custom_element_name(&names::get(name.local));
        if !custom && !SHADOW_HOSTS.contains(&name.local) {
            return Err(ShadowHostError::NotAHost);
        }
        if custom
            && self
                .custom_element_definition_for(element)
                .is_some_and(|definition| self.definition_disabled(definition).1)
        {
            return Err(ShadowHostError::Disabled);
        }
        Ok(())
    }

    /// Whether `root` is declarative (DOM's: the parser attached it and no
    /// `attachShadow` has taken it over).
    pub fn is_declarative_shadow_root(&self, root: NodeRef<'gc>) -> bool {
        self.shadow_data(root)
            .is_some_and(|data| data.settings.get() & DECLARATIVE != 0)
    }

    pub fn set_shadow_root_declarative(&self, root: NodeRef<'gc>, declarative: bool) {
        if let Some(data) = self.shadow_data(root) {
            let settings = data.settings.get() & !DECLARATIVE;
            data.settings.set(if declarative {
                settings | DECLARATIVE
            } else {
                settings
            });
        }
    }

    /// `element`'s shadow root, if it hosts one (whatever its mode).
    pub fn shadow_root(&self, element: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        if element.scope.get() & SHADOW_HOST == 0 {
            return None;
        }
        self.existing_element_data(element)?
            .into_ref()
            .shadow_root
            .get(self.gc)
    }

    pub(crate) fn shadow_data(&self, node: NodeRef<'gc>) -> Option<Gc<'gc, ShadowRootData>> {
        if node.scope.get() & SHADOW_ROOT == 0 {
            return None;
        }
        node.data.get(self.gc)?.downcast::<ShadowRootData>()
    }

    pub(crate) fn shadow_rare(&self, root: NodeRef<'gc>) -> Option<&'gc Member<NodeRareData>> {
        Some(&self.shadow_data(root)?.into_ref().rare)
    }

    /// Whether `node` hosts a shadow root.
    #[inline]
    pub fn is_shadow_host(&self, node: NodeRef<'gc>) -> bool {
        node.scope.get() & SHADOW_HOST != 0
    }

    /// Whether `node` is a shadow root.
    #[inline]
    pub fn is_shadow_root(&self, node: NodeRef<'gc>) -> bool {
        node.scope.get() & SHADOW_ROOT != 0
    }

    /// A shadow root's host; none for another node.
    pub fn shadow_host(&self, root: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.shadow_data(root)?.host.get(self.gc)
    }

    /// A shadow root's settings; none for another node.
    pub fn shadow_root_init(&self, root: NodeRef<'gc>) -> Option<ShadowRootInit> {
        Some(ShadowRootInit::from_bits(
            self.shadow_data(root)?.settings.get(),
        ))
    }

    /// Notes how the host of `root` looks: style's, before it matches what is
    /// in the tree.
    pub fn set_host_look(&self, root: NodeRef<'gc>, look: HostLook) {
        if let Some(data) = self.shadow_data(root) {
            data.settings
                .set((data.settings.get() & !HOST_LOOK) | look.0);
        }
    }

    /// How the host of shadow root `root` looks.
    pub fn host_look(&self, root: NodeRef<'gc>) -> HostLook {
        self.shadow_data(root).map_or(HostLook::default(), |data| {
            HostLook(data.settings.get() & HOST_LOOK)
        })
    }

    /// Whether `node` is in a shadow tree whose host has `look`.
    pub fn is_in_host_with(&self, node: NodeRef<'gc>, look: HostLook) -> bool {
        self.containing_shadow_root(node)
            .is_some_and(|root| self.host_look(root).contains(look))
    }

    /// The shadow root `node` is in, if it is in a shadow tree (a shadow
    /// root itself is in none): its owner, one read.
    #[inline]
    pub fn containing_shadow_root(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        if node.scope.get() & IN_SHADOW_TREE == 0 {
            return None;
        }
        node.owner.get(self.gc)
    }

    /// The shadow root whose tree `node` is in or is, if any.
    #[inline]
    pub fn shadow_scope(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        if node.scope.get() & SHADOW_ROOT != 0 {
            return Some(node);
        }
        self.containing_shadow_root(node)
    }

    /// Whether `ancestor` is `node` or a shadow-including ancestor of `node`
    /// (DOM § 4.2.2: walking parent or shadow host).
    pub fn is_shadow_including_inclusive_ancestor(
        &self,
        ancestor: NodeRef<'gc>,
        node: NodeRef<'gc>,
    ) -> bool {
        let mut at = Some(node);
        while let Some(current) = at {
            if Gc::ptr_eq(current, ancestor) {
                return true;
            }
            at = self.parent_or_shadow_host(current);
        }
        false
    }

    /// Compares boundary points `a` and `b` in shadow-including tree order
    /// (W3C Selection API / DOM § 4.2.2: a shadow root is visited immediately
    /// after its host, before the host's light children).
    ///
    /// Both points must share the same shadow-including root.
    pub fn shadow_including_position(
        &self,
        a: crate::BoundaryPoint<'gc>,
        b: crate::BoundaryPoint<'gc>,
    ) -> std::cmp::Ordering {
        use std::cmp::Ordering;

        if Gc::ptr_eq(a.0, b.0) {
            return a.1.cmp(&b.1);
        }

        // Stack-first ancestor chain (node -> ... -> root): avoids heap
        // allocation for typical DOM depths (<= 16) without needing `smallvec`.
        const INLINE_DEPTH: usize = 16;
        enum Chain<'gc> {
            Inline([NodeRef<'gc>; INLINE_DEPTH], usize),
            Heap(Vec<NodeRef<'gc>>),
        }
        impl<'gc> Chain<'gc> {
            fn collect(cx: &Cx<'_, 'gc>, start: NodeRef<'gc>) -> Self {
                let mut chain = Self::Inline([start; INLINE_DEPTH], 0);
                let mut cur = Some(start);
                while let Some(node) = cur {
                    match &mut chain {
                        Self::Inline(buf, len) => {
                            if *len < INLINE_DEPTH {
                                buf[*len] = node;
                                *len = len.saturating_add(1);
                            } else {
                                let mut vec = Vec::with_capacity(INLINE_DEPTH.saturating_mul(2));
                                vec.extend_from_slice(buf);
                                vec.push(node);
                                chain = Self::Heap(vec);
                            }
                        }
                        Self::Heap(vec) => vec.push(node),
                    }
                    cur = cx.parent_or_shadow_host(node);
                }
                chain
            }

            fn as_slice(&self) -> &[NodeRef<'gc>] {
                match self {
                    Self::Inline(buf, len) => &buf[..*len],
                    Self::Heap(vec) => vec.as_slice(),
                }
            }
        }

        let chain_a = Chain::collect(self, a.0);
        let chain_b = Chain::collect(self, b.0);
        let mut sa = chain_a.as_slice();
        let mut sb = chain_b.as_slice();
        while let (Some((la, ra)), Some((lb, rb))) = (sa.split_last(), sb.split_last()) {
            if Gc::ptr_eq(*la, *lb) {
                sa = ra;
                sb = rb;
            } else {
                break;
            }
        }

        // Checks whether `child`'s sibling index is `< offset` in
        // O(min(index, offset)) time instead of scanning all prior siblings.
        let child_index_less_than = |child: NodeRef<'gc>, offset: u32| -> bool {
            if offset == 0 {
                return false;
            }
            let mut count = 0u32;
            let mut prev = self.previous_sibling(child);
            while let Some(p) = prev {
                count = count.saturating_add(1);
                if count >= offset {
                    return false;
                }
                prev = self.previous_sibling(p);
            }
            true
        };

        match (sa.last().copied(), sb.last().copied()) {
            (None, None) => a.1.cmp(&b.1),
            (None, Some(child_b)) => {
                // `a.0` is a strict shadow-including ancestor of `b.0`.
                if child_b.scope.get() & SHADOW_ROOT != 0 {
                    if a.1 == 0 {
                        Ordering::Less
                    } else {
                        Ordering::Greater
                    }
                } else if child_index_less_than(child_b, a.1) {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
            (Some(child_a), None) => {
                // `b.0` is a strict shadow-including ancestor of `a.0`.
                if child_a.scope.get() & SHADOW_ROOT != 0 {
                    if b.1 == 0 {
                        Ordering::Greater
                    } else {
                        Ordering::Less
                    }
                } else if child_index_less_than(child_a, b.1) {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            (Some(child_a), Some(child_b)) => {
                // Distinct children (or one shadow root) of the same LCA.
                if child_a.scope.get() & SHADOW_ROOT != 0 {
                    return Ordering::Less;
                }
                if child_b.scope.get() & SHADOW_ROOT != 0 {
                    return Ordering::Greater;
                }
                // Alternating lockstep forward scan finishes in
                // O(min(distance(a, b), distance_to_end)) steps.
                let mut na = self.next_sibling(child_a);
                let mut nb = self.next_sibling(child_b);
                loop {
                    match (na, nb) {
                        (Some(n), _) if Gc::ptr_eq(n, child_b) => return Ordering::Less,
                        (_, Some(n)) if Gc::ptr_eq(n, child_a) => return Ordering::Greater,
                        (None, _) => return Ordering::Greater,
                        (_, None) => return Ordering::Less,
                        (Some(a_next), Some(b_next)) => {
                            na = self.next_sibling(a_next);
                            nb = self.next_sibling(b_next);
                        }
                    }
                }
            }
        }
    }

    /// `node`'s parent, or for a shadow root its host (DOM's
    /// "shadow-including" walks).
    pub fn parent_or_shadow_host(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.parent(node).or_else(|| self.shadow_host(node))
    }

    /// `root` and the nodes of its tree (not of the shadow trees in it)
    /// moved into `scope`'s tree (a shadow root's), or out of any shadow
    /// tree, into their document's: their owners and `IN_SHADOW_TREE`
    /// (Blink's `TreeScopeAdopter`). Nothing to do for a subtree already
    /// there.
    #[inline]
    pub(crate) fn set_shadow_scope(&self, root: NodeRef<'gc>, scope: Option<NodeRef<'gc>>) {
        // Into the light tree, from it: nothing (most insertions and
        // removals), inline.
        if scope.is_none() && root.scope.get() & IN_SHADOW_TREE == 0 {
            return;
        }
        self.move_shadow_scope(root, scope);
    }

    #[inline(never)]
    fn move_shadow_scope(&self, root: NodeRef<'gc>, scope: Option<NodeRef<'gc>>) {
        let current = self.containing_shadow_root(root);
        let same = match (current, scope) {
            (Some(a), Some(b)) => Gc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        let owner = match scope {
            Some(scope) => scope,
            None => self.document_of(root),
        };
        self.for_each_inclusive_descendant(root, |at| {
            at.owner.set(self.gc, Some(owner));
            let bits = at.scope.get();
            at.scope.set(if scope.is_some() {
                bits | IN_SHADOW_TREE
            } else {
                bits & !IN_SHADOW_TREE
            });
        });
    }

    /// Whether `node` is `root` (a shadow root) or of its shadow-including
    /// descendants: up the tree scopes from `node`'s, a read each (not
    /// the tree's depth).
    pub fn is_in_shadow_tree_of(&self, root: NodeRef<'gc>, node: NodeRef<'gc>) -> bool {
        let mut scope = self.shadow_scope(node);
        while let Some(at) = scope {
            if Gc::ptr_eq(at, root) {
                return true;
            }
            scope = self
                .shadow_host(at)
                .and_then(|host| self.shadow_scope(host));
        }
        false
    }

    /// DOM's "retarget" `a` against `b` (none: not a node, a window): out
    /// of the shadow trees `b` isn't in, on to their hosts. `a` itself when
    /// it is in no shadow tree, a read.
    pub fn retarget(&self, a: NodeRef<'gc>, b: Option<NodeRef<'gc>>) -> NodeRef<'gc> {
        if cfg!(debug_assertions) {
            RETARGETS.set(RETARGETS.get().wrapping_add(1));
        }
        let mut a = a;
        while let Some(root) = self.shadow_scope(a) {
            if b.is_some_and(|b| self.is_in_shadow_tree_of(root, b)) {
                return a;
            }
            a = self.shadow_host(root).expect("a shadow root has its host");
        }
        a
    }

    /// DOM's "closed-shadow-hidden": whether `a` is in a closed shadow tree
    /// (or one in one) that `b` isn't in. A user agent's tree is closed.
    pub fn is_closed_shadow_hidden(&self, a: NodeRef<'gc>, b: NodeRef<'gc>) -> bool {
        let mut scope = self.shadow_scope(a);
        while let Some(root) = scope {
            if self.is_in_shadow_tree_of(root, b) {
                return false;
            }
            if self
                .shadow_root_init(root)
                .is_some_and(|init| init.mode != ShadowRootMode::Open)
            {
                return true;
            }
            scope = self
                .shadow_host(root)
                .and_then(|host| self.shadow_scope(host));
        }
        false
    }

    /// `getRootNode()`: `node`'s root (DOM's), or with `composed` its
    /// shadow-including root. A read for a node in a shadow tree or a
    /// connected one; else up to the top of its tree.
    pub fn root_node(&self, node: NodeRef<'gc>, composed: bool) -> NodeRef<'gc> {
        let mut node = node;
        if composed {
            while let Some(root) = self.shadow_scope(node) {
                node = self.shadow_host(root).expect("a shadow root has its host");
            }
        } else if let Some(root) = self.shadow_scope(node) {
            return root;
        }
        if self.is_connected(node) {
            return self.document_of(node);
        }
        while let Some(parent) = self.parent(node) {
            node = parent;
        }
        node
    }

    /// `f` of `root` and its shadow-including descendants (DOM's): those of
    /// the shadow trees of the hosts in it too, each tree in order; with
    /// whether the node is in a shadow tree (or is a shadow root), known a
    /// tree at a time (the nodes of one tree share their tree scope). Every
    /// insertion and removal walks this way: the light tree as before, a
    /// bit more read of each node, its hosts' trees out of line.
    #[inline]
    pub(crate) fn for_each_shadow_including_inclusive_descendant(
        &self,
        root: NodeRef<'gc>,
        mut f: impl FnMut(NodeRef<'gc>, bool),
    ) {
        let in_shadow = self.shadow_scope(root).is_some();
        self.for_each_inclusive_descendant(root, |at| {
            f(at, in_shadow);
            if at.scope.get() & SHADOW_HOST != 0 {
                self.for_each_in_shadow_trees(at, &mut f);
            }
        });
    }

    /// As [`Self::for_each_shadow_including_inclusive_descendant`], also
    /// telling whether `at` is in `root`'s own tree scope (`in_root_tree`,
    /// `false` inside any nested shadow tree beneath a host in `root`).
    #[inline]
    pub(crate) fn for_each_shadow_including_inclusive_descendant_with_tree(
        &self,
        root: NodeRef<'gc>,
        mut f: impl FnMut(NodeRef<'gc>, bool, bool),
    ) {
        let in_shadow = self.shadow_scope(root).is_some();
        self.for_each_inclusive_descendant(root, |at| {
            f(at, in_shadow, true);
            if at.scope.get() & SHADOW_HOST != 0 {
                self.for_each_in_shadow_trees(at, &mut |node, _| f(node, true, false));
            }
        });
    }

    /// `f` of the nodes of `host`'s shadow tree and of those in it.
    #[cold]
    #[inline(never)]
    fn for_each_in_shadow_trees(&self, host: NodeRef<'gc>, f: &mut dyn FnMut(NodeRef<'gc>, bool)) {
        let Some(mut root) = self.shadow_root(host) else {
            return;
        };
        let mut current = root;
        let mut stack: Vec<(NodeRef<'gc>, NodeRef<'gc>)> = Vec::new();
        loop {
            f(current, true);
            if current.scope.get() & SHADOW_HOST != 0
                && let Some(nested) = self.shadow_root(current)
            {
                stack.push((root, current));
                root = nested;
                current = nested;
                continue;
            }
            let mut next = self.next_in_subtree(current, root);
            while next.is_none() {
                let Some((parent_root, resumed)) = stack.pop() else {
                    return;
                };
                root = parent_root;
                next = self.next_in_subtree(resumed, root);
            }
            current = next.expect("loop exits on None");
        }
    }
}
