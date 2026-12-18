//! `content::NavigationController`: a tab's session history, the list of
//! entries back and forward go through. Each entry is a tree of its frames'
//! places (Chromium's `NavigationEntryImpl::TreeNode`), a frame's matched by
//! its unique name; what a place has (`FrameNavigationEntry`) is the
//! controller's, by its item sequence number, so entries that have one (a
//! frame that didn't navigate between them) see it change as one. Chromium
//! shares a `FrameNavigationEntry` by `scoped_refptr`; here the controller is
//! its one owner, and drops what no entry has any more (`sweep`).

use std::collections::{BTreeMap, HashMap, HashSet};

use base::SequenceNumber;
use protocol::network::{PostData, ReferrerPolicy};
use protocol::renderer::HistoryEntryParams;

/// Maximum `POST` body size retained per [`FrameNavigationEntry`] for in-memory
/// reload and back/forward replay; larger `POST` submissions still send in full
/// (up to `MAX_FORM_POST_BODY_BYTES`) but downgrade to `GET` on replay.
pub const MAX_HISTORY_POST_BODY_BYTES: usize = 4 << 20;

/// Maximum number of session history entries retained per tab (Chromium's
/// `content::kMaxSessionHistoryEntries`).
pub const MAX_SESSION_HISTORY_ENTRIES: usize = protocol::MAX_SESSION_HISTORY_ENTRIES;

/// Maximum total serialized `history.state` (plus inline resolved blob) bytes
/// retained across all entries in a single tab before evicting saved state
/// from entries farthest from `current`.
pub const MAX_TAB_HISTORY_STATE_BYTES: usize = 64 << 20;

use crate::frame_tree::{FrameTree, FrameTreeNodeId};
use crate::origin_bound::{AccountedBytes, OriginBound};
use crate::site_info::SiteInfo;
use net::policy_container::PolicyContainer;

/// Renderer-authored history entry state stored behind [`OriginBound`] so it
/// cannot be sent over IPC or have its blobs exported to a document of another
/// origin.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SavedHistoryState {
    pub(crate) state: Option<protocol::BoundedHistoryState>,
    pub(crate) blobs: Option<crate::storage_partition::ResolvedBlobs>,
    pub(crate) manual_scroll_restoration: bool,
    pub(crate) scroll_offset: Option<gfx::PointF>,
}

impl SavedHistoryState {
    fn is_empty(&self) -> bool {
        self.state.is_none()
            && self.blobs.is_none()
            && !self.manual_scroll_restoration
            && self.scroll_offset.is_none()
    }
}

impl AccountedBytes for SavedHistoryState {
    fn accounted_bytes(&self) -> usize {
        let state_bytes = self.state.as_ref().map_or(0, |s| s.len());
        let blob_bytes = self.blobs.as_ref().map_or(0, |b| b.inline_bytes());
        state_bytes.saturating_add(blob_bytes)
    }

    fn evict_accounted_bytes(&mut self) -> bool {
        self.state = None;
        self.blobs = None;
        self.is_empty()
    }
}

fn build_saved_history(
    origin: Option<url::Origin>,
    state: Option<protocol::BoundedHistoryState>,
    blobs: Option<crate::storage_partition::ResolvedBlobs>,
    manual_scroll_restoration: bool,
    scroll_offset: Option<gfx::PointF>,
) -> Option<OriginBound<SavedHistoryState>> {
    let saved = SavedHistoryState {
        state,
        blobs,
        manual_scroll_restoration,
        scroll_offset,
    };
    if saved.is_empty() {
        return None;
    }
    origin.map(|origin| OriginBound::new(origin, saved))
}

/// `content::FrameNavigationEntry`: a frame's history item, which the
/// entries it is in share.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameNavigationEntry {
    /// Its item sequence number: the controller's name for it.
    pub item: u64,
    /// The URL committed, after redirects.
    pub url: String,
    /// The document it is an item of: the id of the navigation that
    /// committed that document (Chromium's document sequence number).
    /// Items a document made of itself (a fragment, `pushState`) share it;
    /// back and forward between them don't load anything.
    pub document: u64,
    /// Authoritative origin of the document that last committed into this
    /// item (used to decide whether a reload or back/forward commit stayed
    /// same-origin).
    pub(crate) origin: Option<url::Origin>,
    /// Origin-bound `history.state`, resolved blob side table, and scroll
    /// restoration mode (`PageState`). Kept private behind [`OriginBound`] so
    /// callers must filter against the committing origin before sending.
    saved: Option<OriginBound<SavedHistoryState>>,
    /// A main frame's: the site of the document it committed, which a
    /// reload or a traversal to it goes by while its URL is the same
    /// (Chromium's `NavigationEntry` keeps its `SiteInstance`): a `data:`
    /// URL's opaque site is the same one again.
    pub(crate) site_info: Option<SiteInfo>,
    /// The policy container of a document of a local scheme it committed
    /// (but `about:srcdoc`, whose is its parent's): what a traversal to it
    /// has, its initiator gone by then (HTML's "requires storing the policy
    /// container in history"; Chromium's `FrameNavigationEntry::
    /// policy_container_policies`).
    pub(crate) policy_container: Option<PolicyContainer>,
    /// The effective referrer URL committed for this item (Chromium's
    /// `FrameNavigationEntry::referrer_`), replayed on reload and back/forward
    /// traversal.
    pub(crate) referrer: Option<String>,
    /// The request referrer policy used on the final hop of this item's load.
    pub(crate) referrer_policy: ReferrerPolicy,
    /// Whether the final committed load used HTTP `POST`.
    pub(crate) is_post: bool,
    /// Retained `POST` body for reload / back-forward replay (omitted when
    /// `body.len() > MAX_HISTORY_POST_BODY_BYTES` or after redirect to `GET`).
    pub(crate) post_data: Option<PostData>,
    /// Serialized initiator origin paired with `post_data` for replay `Origin`.
    pub(crate) post_initiator: Option<String>,
}

impl FrameNavigationEntry {
    /// Returns the authoritative origin that last committed into this item.
    pub fn origin(&self) -> Option<&url::Origin> {
        self.origin.as_ref()
    }

    /// Returns the serialized `history.state` iff it was authored by `origin`.
    pub fn state_for(&self, origin: &url::Origin) -> Option<&protocol::BigBuffer> {
        self.saved
            .as_ref()?
            .as_for_origin(origin)?
            .state
            .as_ref()
            .map(protocol::BoundedHistoryState::as_big_buffer)
    }

    /// Returns whether scroll restoration is `"manual"` for `origin`.
    pub fn manual_scroll_restoration_for(&self, origin: &url::Origin) -> bool {
        self.saved
            .as_ref()
            .and_then(|saved| saved.as_for_origin(origin))
            .is_some_and(|saved| saved.manual_scroll_restoration)
    }

    /// Returns the persisted viewport scroll offset iff it was authored by
    /// `origin`.
    pub fn scroll_offset_for(&self, origin: &url::Origin) -> Option<gfx::PointF> {
        self.saved.as_ref()?.as_for_origin(origin)?.scroll_offset
    }

    pub(crate) fn saved_clone(&self) -> Option<OriginBound<SavedHistoryState>> {
        self.saved.clone()
    }

    fn saved_bytes(&self) -> usize {
        self.saved.as_ref().map_or(0, OriginBound::accounted_bytes)
    }
}

/// A frame's place in an entry: its item, and its child frames' places.
#[derive(Debug, Clone)]
struct TreeNode {
    /// The frame's unique name: empty for the main frame.
    unique_name: String,
    item: u64,
    children: Vec<TreeNode>,
}

impl TreeNode {
    fn new(unique_name: String, item: u64) -> Self {
        Self {
            unique_name,
            item,
            children: Vec::new(),
        }
    }

    /// The place `path` (unique names, from this one's children down) leads
    /// to.
    fn find(&self, path: &[&str]) -> Option<&Self> {
        path.iter().try_fold(self, |node, name| {
            node.children
                .iter()
                .find(|child| child.unique_name == *name)
        })
    }

    fn find_mut(&mut self, path: &[&str]) -> Option<&mut Self> {
        path.iter().try_fold(self, |node, name| {
            node.children
                .iter_mut()
                .find(|child| child.unique_name == *name)
        })
    }

    /// The place at `path` is `item`'s, a new document's (its frames'
    /// places go): added under its parent's if there is none. False if its
    /// parent has no place (Chromium's `AddOrUpdateFrameEntry` finding no
    /// parent `TreeNode`).
    fn place(&mut self, path: &[&str], item: u64) -> bool {
        self.place_keeping(path, item, false)
    }

    /// `place`, its frames' places kept if `keep_children` (the same
    /// document's item: Chromium's `clone_children_of_target`).
    fn place_keeping(&mut self, path: &[&str], item: u64, keep_children: bool) -> bool {
        let Some((name, parent)) = path.split_last() else {
            self.item = item;
            if !keep_children {
                self.children.clear();
            }
            return true;
        };
        let Some(parent) = self.find_mut(parent) else {
            return false;
        };
        match parent
            .children
            .iter_mut()
            .find(|child| child.unique_name == *name)
        {
            Some(node) => {
                node.item = item;
                if !keep_children {
                    node.children.clear();
                }
            }
            None => parent.children.push(Self::new((*name).to_owned(), item)),
        }
        true
    }

    /// A copy with only the places of `frame`'s frames there are now, as
    /// `frame` is this one's (Chromium's `CloneAndReplace` leaving out
    /// "subframe history items that do not correspond to frames actually in
    /// the current page").
    fn clone_live(&self, tree: &FrameTree, frame: FrameTreeNodeId) -> Self {
        let children =
            self.children
                .iter()
                .filter_map(|child| {
                    let live = tree.children(frame).iter().find(|live| {
                        tree.unique_name(**live) == Some(child.unique_name.as_str())
                    })?;
                    Some(child.clone_live(tree, *live))
                })
                .collect();
        Self {
            unique_name: self.unique_name.clone(),
            item: self.item,
            children,
        }
    }

    fn items(&self, into: &mut HashSet<u64>) {
        into.insert(self.item);
        for child in &self.children {
            child.items(into);
        }
    }
}

/// One page in the history: its frames' places, and what it has of the
/// main frame's document.
#[derive(Debug, Clone)]
struct Entry {
    /// Its own number, which no other entry has (Chromium's
    /// `NavigationEntry::GetUniqueID`): what a frame's document committed
    /// in (`HistoryPlace::entry`).
    id: u64,
    title: String,
    /// The tab's first document's, which the next new entry takes the
    /// place of (Chromium's `NavigationEntryImpl::IsInitialEntry`: a new
    /// tab's `about:blank` isn't something to go back to).
    initial: bool,
    root: TreeNode,
}

/// `content::NavigationEntry`: one page in the history, as its controller
/// has it.
#[derive(Debug, Clone, Copy)]
pub struct NavigationEntry<'a> {
    controller: &'a NavigationController,
    entry: &'a Entry,
}

impl<'a> NavigationEntry<'a> {
    /// Monotonic unique identifier (Chromium's `NavigationEntry::GetUniqueID`),
    /// stable even when older entries are pruned.
    pub fn id(&self) -> u64 {
        self.entry.id
    }

    /// The main frame's URL.
    pub fn url(&self) -> &'a str {
        &self.root().url
    }

    pub fn title(&self) -> &'a str {
        &self.entry.title
    }

    /// Whether it is the tab's first document's, which the next new entry
    /// takes the place of.
    pub fn is_initial(&self) -> bool {
        self.entry.initial
    }

    /// The main frame's item.
    pub fn root(&self) -> &'a FrameNavigationEntry {
        self.controller.item(self.entry.root.item)
    }

    /// The item of the frame whose unique name is `unique_name` (empty for
    /// the main frame), if the entry has a place for it.
    pub fn frame(&self, unique_name: &str) -> Option<&'a FrameNavigationEntry> {
        let mut nodes = vec![&self.entry.root];
        while let Some(node) = nodes.pop() {
            if node.unique_name == unique_name {
                return Some(self.controller.item(node.item));
            }
            nodes.extend(&node.children);
        }
        None
    }

    /// How many frames it has a place for, the main frame's included.
    pub fn frame_count(&self) -> usize {
        let mut items = HashSet::new();
        self.entry.root.items(&mut items);
        items.len()
    }
}

/// What a navigation does to the history once it commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavigationType {
    /// A new entry after the current one, dropping those forward of it: a
    /// URL typed or given, or a link followed. A child frame's has the
    /// current one's places of the other frames there are.
    NewEntry,
    /// Back or forward to the entry at this index (Chromium's history
    /// navigation): loading it again, or, for an entry of the document
    /// shown, within the document.
    HistoryIndex(usize),
    /// The current entry, loaded again.
    Reload,
    /// A new document in the current entry's place (`location.replace`);
    /// a child frame's, in its place in the current entry.
    Replace,
    /// The tab's first document, as an initial entry.
    Initial,
}

/// Where a frame's document committed in the session history: the entry,
/// and its item there (with its document), as the frame tree keeps it for
/// the frame (Chromium's `RenderFrameHostImpl::nav_entry_id` and
/// `last_committed_frame_entry`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HistoryPlace {
    pub(crate) entry: u64,
    pub(crate) item: u64,
    pub(crate) document: u64,
}

/// What back or forward does to a frame (Chromium's
/// `HistoryNavigationAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HistoryLoad {
    /// A traversal within the document it shows.
    SameDocument,
    /// Its entry's document loaded again.
    DifferentDocument,
}

/// A navigation started and not committed yet: whose, and what it does.
#[derive(Debug, Clone)]
struct Pending {
    frame: FrameTreeNodeId,
    kind: NavigationType,
    /// Authoritative origin resolved when the navigation commits
    /// (`committing_origin`).
    origin: Option<url::Origin>,
    /// A main frame's, as it commits: the site of its document, for the
    /// item it commits to (`committing_site`).
    site: Option<SiteInfo>,
    /// The policy container of its document, if the item it commits to
    /// keeps it (`committing_policy_container`).
    policy_container: Option<PolicyContainer>,
    /// The effective referrer URL and final-hop request referrer policy stored
    /// in the item on commit (`committing_referrer`).
    referrer: Option<String>,
    referrer_policy: ReferrerPolicy,
    /// Committed `POST` state stored in the item on commit (`committing_post_data`).
    is_post: bool,
    post_data: Option<PostData>,
    post_initiator: Option<String>,
}

#[derive(Debug, Default)]
pub struct NavigationController {
    entries: Vec<Entry>,
    entry_ids: SequenceNumber<u64>,
    /// Every item an entry has a place for, by item sequence number.
    items: HashMap<u64, FrameNavigationEntry>,
    item_numbers: SequenceNumber<u64>,
    /// The entry shown; `None` before the first commit.
    current: Option<usize>,
    /// Navigations started and not committed yet, by id (ids grow with
    /// each one started).
    pending: BTreeMap<u64, Pending>,
}

impl NavigationController {
    /// The entries, the first first.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = NavigationEntry<'_>> {
        self.entries.iter().map(|entry| NavigationEntry {
            controller: self,
            entry,
        })
    }

    /// The entry at `index`, if there is one.
    pub fn entry(&self, index: usize) -> Option<NavigationEntry<'_>> {
        self.entries.get(index).map(|entry| NavigationEntry {
            controller: self,
            entry,
        })
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// The index of the entry shown (`GetLastCommittedEntryIndex`).
    pub fn current_index(&self) -> Option<usize> {
        self.current
    }

    /// Whether the entry shown is the tab's first document's, which the
    /// next new entry takes the place of.
    pub(crate) fn is_initial(&self) -> bool {
        self.current
            .and_then(|current| self.entries.get(current))
            .is_some_and(|entry| entry.initial)
    }

    /// An item an entry has a place for: there is one, as `sweep` keeps
    /// every item a place has.
    #[expect(
        clippy::indexing_slicing,
        reason = "every item an entry's place names is in `items` (`new_item` puts it there, \
                  `sweep` drops only those no place names)"
    )]
    fn item(&self, item: u64) -> &FrameNavigationEntry {
        &self.items[&item]
    }

    /// Where back and forward count from (`GetCurrentEntryIndex`): the
    /// entry the latest navigation goes to if that is a history one,
    /// else the one shown. Going back twice quickly goes back two.
    fn base_index(&self) -> Option<usize> {
        match self.pending.last_key_value() {
            Some((
                _,
                Pending {
                    kind: NavigationType::HistoryIndex(index),
                    ..
                },
            )) => Some(*index),
            _ => self.current,
        }
    }

    /// The entry `offset` steps from the current one, if there is one
    /// (`GetIndexForOffset`); -1 is back, 1 forward.
    pub(crate) fn index_for_offset(&self, offset: isize) -> Option<usize> {
        let index = self.base_index()?.checked_add_signed(offset)?;
        (index < self.entries.len()).then_some(index)
    }

    pub fn can_go_back(&self) -> bool {
        self.index_for_offset(-1).is_some()
    }

    pub fn can_go_forward(&self) -> bool {
        self.index_for_offset(1).is_some()
    }

    /// Navigation `navigation_id` stopped: it won't commit.
    pub(crate) fn did_stop(&mut self, navigation_id: u64) {
        self.pending.remove(&navigation_id);
    }

    /// `frame`'s navigation `navigation_id` started, to do `kind` as it
    /// commits.
    pub(crate) fn did_start(
        &mut self,
        navigation_id: u64,
        frame: FrameTreeNodeId,
        kind: NavigationType,
    ) {
        self.pending.insert(
            navigation_id,
            Pending {
                frame,
                kind,
                origin: None,
                site: None,
                policy_container: None,
                referrer: None,
                referrer_policy: ReferrerPolicy::Default,
                is_post: false,
                post_data: None,
                post_initiator: None,
            },
        );
    }

    #[cfg(test)]
    pub(crate) fn entry_params(
        &self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        kind: NavigationType,
    ) -> HistoryEntryParams {
        let (mut params, saved) = self.entry_params_with_saved(tree, frame, kind);
        if let Some(origin) = tree.origin(frame)
            && let Some(saved) = saved.and_then(|bound| bound.into_for_origin(origin))
        {
            params.state = saved.state;
            params.manual_scroll_restoration = saved.manual_scroll_restoration;
            params.scroll_offset = saved.scroll_offset;
        }
        params
    }

    /// What the renderer is told of the item `frame`'s navigation of
    /// `kind` will commit to, as things are now: its entry's place (`index`
    /// and `length`, with empty state/blobs) plus the item's origin-bound
    /// saved history state, which must be filtered against the committing
    /// origin before sending or exporting blobs.
    #[expect(
        clippy::indexing_slicing,
        reason = "`current` is one of `entries`' indices (`push` sets it to the one it pushes and \
                  keeps those up to it; a history navigation sets it to one it checked is there), \
                  and so is a history navigation's checked above"
    )]
    pub(crate) fn entry_params_with_saved(
        &self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        kind: NavigationType,
    ) -> (HistoryEntryParams, Option<OriginBound<SavedHistoryState>>) {
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let len = self.entries.len();
        let item_in = |index: usize| {
            let path = path(tree, frame)?;
            let node = self.entries[index].root.find(&path)?;
            Some(self.item(node.item))
        };
        let item = match (kind, self.current) {
            (NavigationType::HistoryIndex(index), _) if index < len => item_in(index),
            (NavigationType::Reload, Some(current)) => item_in(current),
            _ => None,
        };
        let (index, length) = self.place(kind);
        (
            HistoryEntryParams {
                state: None,
                blobs: protocol::BoundedHistoryBlobs::new(),
                manual_scroll_restoration: false,
                scroll_offset: None,
                index: count(index),
                length: count(length),
                // `WebContents`'s, which goes in as it commits.
                entries_heard: 0,
            },
            item.and_then(FrameNavigationEntry::saved_clone),
        )
    }

    /// Where the entry navigation `navigation_id` commits to will be, and
    /// how many entries there will be, as things are now: for its commit,
    /// what changed since it started counted. None for a navigation not
    /// pending.
    pub(crate) fn commit_place(&self, navigation_id: u64) -> Option<(u32, u32)> {
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let (index, length) = self.place(self.pending.get(&navigation_id)?.kind);
        Some((count(index), count(length)))
    }

    /// The site `frame`'s navigation `navigation_id` commits its document at
    /// `url` as, if it goes to an entry there is (a reload, a traversal) whose
    /// item's document was at `url` too: the site that one committed as. None
    /// for a new entry, another URL (a redirect), or an item of no site.
    pub(crate) fn kept_site(
        &self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        url: &str,
    ) -> Option<SiteInfo> {
        self.kept_item(tree, frame, navigation_id, url)?
            .site_info
            .clone()
    }

    /// The policy container `frame`'s navigation `navigation_id` to `url`
    /// has from its history item, if it goes to one (a reload, a
    /// traversal) whose document was at `url` too and kept it (one of a
    /// local scheme).
    pub(crate) fn kept_policy_container(
        &self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        url: &str,
    ) -> Option<PolicyContainer> {
        self.kept_item(tree, frame, navigation_id, url)?
            .policy_container
            .clone()
    }

    /// The referrer URL and request referrer policy kept by the history item
    /// that `frame`'s reload or traversal `navigation_id` to `url` loads again.
    pub(crate) fn kept_referrer(
        &self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        url: &str,
    ) -> Option<(Option<String>, ReferrerPolicy)> {
        let item = self.kept_item(tree, frame, navigation_id, url)?;
        Some((item.referrer.clone(), item.referrer_policy))
    }

    /// The retained `POST` body and initiator origin kept by the history item
    /// that `frame`'s reload or traversal `navigation_id` to `url` loads again.
    pub(crate) fn kept_post_data(
        &self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        url: &str,
    ) -> Option<(PostData, Option<String>)> {
        let item = self.kept_item(tree, frame, navigation_id, url)?;
        let post_data = item.post_data.clone()?;
        Some((post_data, item.post_initiator.clone()))
    }

    /// The item `frame`'s navigation `navigation_id` to `url` goes to, if
    /// it goes to an entry there is (a reload, a traversal) whose item's
    /// document was at `url` too.
    #[expect(
        clippy::indexing_slicing,
        reason = "`current` is one of `entries`' indices (`push` sets it to the one it pushes and \
                  keeps those up to it), and a history navigation's is checked first"
    )]
    fn kept_item(
        &self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        url: &str,
    ) -> Option<&FrameNavigationEntry> {
        let index = match (self.pending.get(&navigation_id)?.kind, self.current) {
            (NavigationType::HistoryIndex(index), _) if index < self.entries.len() => index,
            (NavigationType::Reload, Some(current)) => current,
            _ => return None,
        };
        let path = path(tree, frame)?;
        let item_id = self.entries[index].root.find(&path)?.item;
        let item = self.items.get(&item_id)?;
        if item.url != url {
            return None;
        }
        Some(item)
    }

    /// Records the authoritative committed origin for `navigation_id` (after
    /// error-page and sandbox adjustments).
    pub(crate) fn committing_origin(&mut self, navigation_id: u64, origin: url::Origin) {
        if let Some(pending) = self.pending.get_mut(&navigation_id) {
            pending.origin = Some(origin);
        }
    }

    /// `frame`'s navigation `navigation_id` commits its document as of `site`:
    /// the item it commits to keeps it.
    pub(crate) fn committing_site(&mut self, navigation_id: u64, site: Option<SiteInfo>) {
        if let Some(pending) = self.pending.get_mut(&navigation_id) {
            pending.site = site;
        }
    }

    /// `frame`'s navigation `navigation_id` commits a document whose
    /// policy container the item it commits to keeps, if `Some` (one of a
    /// local scheme: `kept_policy_container`).
    pub(crate) fn committing_policy_container(
        &mut self,
        navigation_id: u64,
        policy_container: Option<PolicyContainer>,
    ) {
        if let Some(pending) = self.pending.get_mut(&navigation_id) {
            pending.policy_container = policy_container;
        }
    }

    /// Records the committed referrer URL and final-hop request referrer
    /// policy for `navigation_id` so reloads and traversals replay them.
    pub(crate) fn committing_referrer(
        &mut self,
        navigation_id: u64,
        referrer: Option<String>,
        referrer_policy: ReferrerPolicy,
    ) {
        if let Some(pending) = self.pending.get_mut(&navigation_id) {
            pending.referrer = referrer;
            pending.referrer_policy = referrer_policy;
        }
    }

    /// Records the committed `POST` state for `navigation_id`; bodies larger
    /// than [`MAX_HISTORY_POST_BODY_BYTES`] or non-`POST` commits discard the
    /// body so session history memory stays bounded.
    pub(crate) fn committing_post_data(
        &mut self,
        navigation_id: u64,
        is_post: bool,
        post_data: Option<PostData>,
        post_initiator: Option<String>,
    ) {
        if let Some(pending) = self.pending.get_mut(&navigation_id) {
            pending.is_post = is_post;
            if is_post
                && let Some(data) = post_data
                && !data.has_blob_parts()
                && data.body.len() <= MAX_HISTORY_POST_BODY_BYTES
            {
                pending.post_data = Some(data);
                pending.post_initiator = post_initiator;
            } else {
                pending.post_data = None;
                pending.post_initiator = None;
            }
        }
    }

    /// Where the entry a navigation of `kind` commits to will be, and how
    /// many entries there will be then, as things are now.
    fn place(&self, kind: NavigationType) -> (usize, usize) {
        let len = self.entries.len();
        match (kind, self.current) {
            (NavigationType::HistoryIndex(index), _) if index < len => (index, len),
            (NavigationType::Reload | NavigationType::Replace, Some(current)) => (current, len),
            (NavigationType::NewEntry, Some(current))
                if self.entries.get(current).is_some_and(|entry| entry.initial) =>
            {
                (current, len)
            }
            (_, current) => {
                let next_len = current
                    .map_or(1, |current| current.saturating_add(2))
                    .min(MAX_SESSION_HISTORY_ENTRIES);
                (next_len.saturating_sub(1), next_len)
            }
        }
    }

    /// The current entry's index and the number of entries, for the
    /// renderer (`SetHistoryOffsetAndLength`).
    pub(crate) fn offset_and_length(&self) -> (u32, u32) {
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        (count(self.current.unwrap_or(0)), count(self.entries.len()))
    }

    /// `RendererDidNavigate`: `frame` of `tree` committed navigation
    /// `navigation_id` at `url`. The renderer drops commits older than the
    /// document a frame shows, so every navigation of the frame started
    /// before this one is over too; the main frame's, every frame's (they
    /// went with its document).
    pub(crate) fn did_commit(
        &mut self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        url: String,
    ) {
        let main_frame = frame == tree.root();
        let pending = self.pending.remove(&navigation_id);
        let kind = pending.as_ref().map(|p| p.kind);
        let committed_origin = pending
            .as_ref()
            .and_then(|p| p.origin.clone())
            .or_else(|| tree.origin(frame).cloned());
        self.pending
            .retain(|id, pending| *id > navigation_id || !(main_frame || pending.frame == frame));
        if main_frame {
            self.did_commit_main_frame(kind, navigation_id, url, committed_origin);
        } else {
            self.did_commit_child_frame(tree, frame, kind, navigation_id, url, committed_origin);
        }
        if let Some(current) = self.current
            && let Some(path) = path(tree, frame)
            && let Some(item_id) = self
                .entries
                .get(current)
                .and_then(|entry| entry.root.find(&path))
                .map(|node| node.item)
            && let Some(item) = self.items.get_mut(&item_id)
        {
            if let Some(pending) = pending {
                item.site_info = pending.site;
                item.policy_container = pending.policy_container;
                item.referrer = pending.referrer;
                item.referrer_policy = pending.referrer_policy;
                item.is_post = pending.is_post;
                item.post_data = pending.post_data;
                item.post_initiator = pending.post_initiator;
            } else {
                item.site_info = None;
                item.policy_container = None;
                item.referrer = None;
                item.referrer_policy = ReferrerPolicy::Default;
                item.is_post = false;
                item.post_data = None;
                item.post_initiator = None;
            }
        }
        self.sweep();
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "`current` is one of `entries`' indices (`push` sets it to the one it pushes and \
                  keeps those up to it; a history navigation sets it to one it checked is there), \
                  and so is a history navigation's checked above"
    )]
    fn did_commit_main_frame(
        &mut self,
        kind: Option<NavigationType>,
        navigation_id: u64,
        url: String,
        committed_origin: Option<url::Origin>,
    ) {
        // A new document: the entry it commits to is its, keeping its
        // state only when the committed origin matches (a reload, a traversal).
        match (kind, self.current) {
            (Some(NavigationType::HistoryIndex(index)), _) if index < self.entries.len() => {
                // Its frames' places stay: what its new document's frames
                // are restored from.
                let item = self.entries[index].root.item;
                self.loaded_back(item, url, navigation_id, committed_origin);
                self.current = Some(index);
            }
            (Some(NavigationType::Reload), Some(current)) => {
                // Its new document's frames load by their `src`, each
                // taking its place again.
                let root = &mut self.entries[current].root;
                root.children.clear();
                let item = root.item;
                self.loaded_again(item, url, navigation_id, committed_origin);
            }
            (Some(NavigationType::Replace), Some(current)) => {
                self.entries[current] = self.new_entry(url, navigation_id, false, committed_origin);
            }
            (Some(NavigationType::NewEntry), Some(current)) if self.entries[current].initial => {
                self.entries[current] = self.new_entry(url, navigation_id, false, committed_origin);
            }
            (Some(NavigationType::Initial), _) => {
                let entry = self.new_entry(url, navigation_id, true, committed_origin);
                self.push(entry);
            }
            (None, _) => {
                tracing::warn!(navigation_id, %url, "a commit for no navigation the browser started");
                let entry = self.new_entry(url, navigation_id, false, committed_origin);
                self.push(entry);
            }
            _ => {
                let entry = self.new_entry(url, navigation_id, false, committed_origin);
                self.push(entry);
            }
        }
    }

    /// A child frame's new document (Chromium's `NEW_SUBFRAME` and
    /// `AUTO_SUBFRAME`): a new entry, the current one's but for the frame's
    /// place, or the frame's place in the current one. Nothing for a frame
    /// whose parent has no place in it (Chromium's neither), or with no
    /// entry yet.
    #[expect(
        clippy::indexing_slicing,
        clippy::expect_used,
        reason = "`current` is one of `entries`' indices (`push` sets it to the one it pushes and \
                  keeps those up to it; a history navigation sets it to one it checked is there), \
                  and so is a history navigation's checked above every item an entry's place names \
                  is in `items` (`new_item` puts it there, `sweep` drops only those no place \
                  names)"
    )]
    fn did_commit_child_frame(
        &mut self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        kind: Option<NavigationType>,
        navigation_id: u64,
        url: String,
        committed_origin: Option<url::Origin>,
    ) {
        let (Some(current), Some(path)) = (self.current, path(tree, frame)) else {
            return;
        };
        match kind {
            Some(NavigationType::NewEntry) => {
                let item = self.new_item(url, navigation_id, committed_origin);
                let base = &self.entries[current];
                let mut root = base.root.clone_live(tree, tree.root());
                if !root.place(&path, item) {
                    return;
                }
                let entry = Entry {
                    id: self.entry_ids.get_next(),
                    title: base.title.clone(),
                    initial: false,
                    root,
                };
                self.push(entry);
            }
            // Back or forward to its item in the entry at `index`: the
            // current entry now (Chromium's `RendererDidNavigateAutoSubframe`
            // of a history navigation); its frames' places stay, what its
            // new document's frames are restored from.
            Some(NavigationType::HistoryIndex(index))
                if self
                    .entries
                    .get(index)
                    .is_some_and(|entry| entry.root.find(&path).is_some()) =>
            {
                let item = self.entries[index]
                    .root
                    .find(&path)
                    .expect("found above")
                    .item;
                self.loaded_back(item, url, navigation_id, committed_origin);
                self.current = Some(index);
            }
            // Its document loaded again: its item has it.
            Some(NavigationType::Reload) if self.entries[current].root.find(&path).is_some() => {
                let node = self.entries[current]
                    .root
                    .find_mut(&path)
                    .expect("found above");
                node.children.clear();
                let item = node.item;
                self.loaded_again(item, url, navigation_id, committed_origin);
            }
            // A replacement, the frame's first document, its renderer's own
            // (a `javascript:` URL's).
            _ => {
                let item = self.new_item(url, navigation_id, committed_origin);
                self.entries[current].root.place(&path, item);
            }
        }
    }

    /// `RendererDidNavigateToSameDocument`: `frame`'s document navigated
    /// within itself (a fragment, `pushState`), nothing loaded: a new entry,
    /// the current one's but for the frame's item, an item of the same
    /// document with the current one's scroll restoration mode (its frames'
    /// places kept, the entry's title too); or, if `replace`, the current
    /// item's new URL and state. A frame with no place in the current entry
    /// (on its initial `about:blank`, its document the browser's 0: none it
    /// committed) gets one, if its parent has one.
    #[cfg(test)]
    pub(crate) fn did_commit_same_document(
        &mut self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        url: String,
        replace: bool,
        state: Option<protocol::BigBuffer>,
    ) {
        let state =
            state.map(|s| protocol::BoundedHistoryState::try_new(s).expect("test state fits"));
        let _ = self.did_commit_same_document_with_blobs(tree, frame, url, replace, state, None);
    }

    /// Script opened `frame`'s document, which is at `url` now
    /// (`DidOpenDocumentInputStream`): the current entry's item for the
    /// frame takes it, its state kept. Nothing with no entry, or with none
    /// of the frame's in it.
    pub(crate) fn did_open_document(
        &mut self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        url: String,
    ) {
        let Some(path) = path(tree, frame) else {
            return;
        };
        let item = self
            .current
            .and_then(|current| self.entries.get(current))
            .and_then(|entry| entry.root.find(&path))
            .map(|node| node.item);
        if let Some(item) = item.and_then(|item| self.items.get_mut(&item)) {
            item.url = url;
        }
    }

    #[expect(
        clippy::indexing_slicing,
        clippy::expect_used,
        reason = "`current` is one of `entries`' indices (`push` sets it to the one it pushes and \
                  keeps those up to it; a history navigation sets it to one it checked is there), \
                  and so is a history navigation's checked above every item an entry's place names \
                  is in `items` (`new_item` puts it there, `sweep` drops only those no place \
                  names)"
    )]
    pub(crate) fn did_commit_same_document_with_blobs(
        &mut self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        url: String,
        replace: bool,
        state: Option<protocol::BoundedHistoryState>,
        state_blobs: Option<crate::storage_partition::ResolvedBlobs>,
    ) -> usize {
        let Some(path) = path(tree, frame) else {
            return 0;
        };
        let origin = tree.origin(frame).cloned();
        let Some(current) = self.current else {
            if path.is_empty() {
                let entry = self.new_entry(url, 0, false, origin.clone());
                let item = self.items.get_mut(&entry.root.item).expect("just made");
                item.saved = build_saved_history(origin, state, state_blobs, false, None);
                let evicted = self.push(entry);
                self.enforce_state_budget();
                return evicted;
            }
            return 0;
        };
        let base = &self.entries[current];
        let before = base
            .root
            .find(&path)
            .map(|node| self.item(node.item).clone());
        let (prev_manual, prev_scroll_offset) = origin
            .as_ref()
            .and_then(|origin| before.as_ref()?.saved.as_ref()?.as_for_origin(origin))
            .map_or((false, None), |saved| {
                (saved.manual_scroll_restoration, saved.scroll_offset)
            });
        match before {
            Some(before) if replace => {
                let item = self.items.get_mut(&before.item).expect("an entry's");
                item.url = url;
                if origin.is_some() {
                    item.origin = origin.clone();
                }
                item.saved = build_saved_history(
                    origin,
                    state,
                    state_blobs,
                    prev_manual,
                    prev_scroll_offset,
                );
                self.enforce_state_budget();
                return 0;
            }
            None if replace => {
                let item = self.new_item(url, 0, origin.clone());
                let entry_item = self.items.get_mut(&item).expect("just made");
                entry_item.saved = build_saved_history(origin, state, state_blobs, false, None);
                self.entries[current].root.place(&path, item);
                self.sweep();
                self.enforce_state_budget();
                return 0;
            }
            _ => {}
        }
        let before = before.unwrap_or_default();
        let mut root = base.root.clone_live(tree, tree.root());
        let title = base.title.clone();
        let item = self.item_numbers.get_next();
        let saved = build_saved_history(origin.clone(), state, state_blobs, prev_manual, None);
        self.items.insert(
            item,
            FrameNavigationEntry {
                item,
                url,
                document: before.document,
                origin: origin.or(before.origin),
                saved,
                // The same document's.
                site_info: before.site_info,
                policy_container: before.policy_container,
                referrer: before.referrer,
                referrer_policy: before.referrer_policy,
                is_post: before.is_post,
                post_data: before.post_data,
                post_initiator: before.post_initiator,
            },
        );
        if !root.place_keeping(&path, item, true) {
            self.sweep();
            return 0;
        }
        let id = self.entry_ids.get_next();
        let evicted = self.push(Entry {
            id,
            title,
            initial: false,
            root,
        });
        self.sweep();
        self.enforce_state_budget();
        evicted
    }

    /// The traversal `navigation_id` within `frame`'s document committed
    /// at `url` (`DidCommitSameDocumentNavigation` of a history
    /// navigation): its entry is the current one, the frame's item there
    /// at `url`.
    #[expect(
        clippy::indexing_slicing,
        clippy::expect_used,
        reason = "`current` is one of `entries`' indices (`push` sets it to the one it pushes and \
                  keeps those up to it; a history navigation sets it to one it checked is there), \
                  and so is a history navigation's checked above every item an entry's place names \
                  is in `items` (`new_item` puts it there, `sweep` drops only those no place \
                  names)"
    )]
    pub(crate) fn did_commit_history_same_document(
        &mut self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        url: String,
    ) {
        if !self
            .pending
            .get(&navigation_id)
            .is_some_and(|pending| pending.frame == frame)
        {
            tracing::warn!(
                navigation_id,
                ?frame,
                "a traversal within the document for another frame or no entry"
            );
            return;
        }
        match self
            .pending
            .remove(&navigation_id)
            .map(|pending| pending.kind)
        {
            Some(NavigationType::HistoryIndex(index)) if index < self.entries.len() => {
                let node = path(tree, frame)
                    .and_then(|path| self.entries[index].root.find(&path).map(|node| node.item));
                if let Some(item) = node {
                    self.items.get_mut(&item).expect("an entry's").url = url;
                }
                self.current = Some(index);
            }
            other => {
                tracing::warn!(
                    navigation_id,
                    ?other,
                    "a traversal within the document for no entry"
                );
            }
        }
    }

    /// The renderer showed another document than the traversal
    /// `navigation_id` was for: the frame, and the entry whose item it
    /// loads instead, if it is still there.
    pub(crate) fn did_fail_same_document(
        &mut self,
        navigation_id: u64,
    ) -> Option<(FrameTreeNodeId, usize)> {
        match self.pending.remove(&navigation_id) {
            Some(Pending {
                frame,
                kind: NavigationType::HistoryIndex(index),
                ..
            }) if index < self.entries.len() => Some((frame, index)),
            _ => None,
        }
    }

    /// `frame`'s item in the entry at `index`, if it has a place there.
    pub(crate) fn item_at(
        &self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        index: usize,
    ) -> Option<&FrameNavigationEntry> {
        let path = path(tree, frame)?;
        let node = self.entries.get(index)?.root.find(&path)?;
        Some(self.item(node.item))
    }

    /// Where `frame`'s document is in the current entry, for its node to
    /// keep as what it committed: none for a frame with no place there.
    pub(crate) fn current_place(
        &self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
    ) -> Option<HistoryPlace> {
        let entry = self.entries.get(self.current?)?;
        let path = path(tree, frame)?;
        let item = self.item(entry.root.find(&path)?.item);
        Some(HistoryPlace {
            entry: entry.id,
            item: item.item,
            document: item.document,
        })
    }

    /// A new child frame `frame`'s document as the session history has it
    /// (Chromium's `StartHistoryNavigationInNewSubframe`): its item in the
    /// entry `entry` its parent's document committed in, and that entry's
    /// index, if that is still there and has a place for it.
    pub(crate) fn item_for_new_child_frame(
        &self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        entry: u64,
    ) -> Option<(usize, &FrameNavigationEntry)> {
        let index = self.entries.iter().position(|it| it.id == entry)?;
        Some((index, self.item_at(tree, frame, index)?))
    }

    /// Back or forward to the entry at `index`: the frames of `tree` it
    /// moves and how (Chromium's `FindFramesToNavigate` and
    /// `DetermineActionForHistoryNavigation`), each frame's own item as
    /// `committed` has it (else the current entry's). From the main frame
    /// down: a frame the entry has no place for stays as it is, and the
    /// frames in it; one at the same item, its frames looked at; one at an
    /// item of the same document traverses within it, its frames looked at
    /// too; one at another document loads it again, the frames in it going
    /// with the one it shows. An item of no document the browser committed
    /// (an initial `about:blank`'s, a `javascript:` URL's: 0) is loaded
    /// again. None at all (the entry's frames that differ gone:
    /// crbug.com/705550, or the current entry itself) is
    /// for the entry to be the current one, nothing loaded
    /// (`go_to_entry_in_place`).
    pub(crate) fn frames_to_navigate(
        &self,
        tree: &FrameTree,
        index: usize,
        committed: impl Fn(FrameTreeNodeId) -> Option<HistoryPlace>,
    ) -> Vec<(FrameTreeNodeId, HistoryLoad)> {
        let mut loads = Vec::new();
        let mut frames = vec![tree.root()];
        while let Some(frame) = frames.pop() {
            let Some(new) = self.item_at(tree, frame, index) else {
                continue;
            };
            let old = committed(frame)
                .map(|place| (place.item, place.document))
                .or_else(|| {
                    let item = self.item_at(tree, frame, self.current?)?;
                    Some((item.item, item.document))
                });
            match old {
                Some((item, _)) if item == new.item => {
                    frames.extend(tree.children(frame).iter().rev());
                }
                Some((_, document)) if document == new.document && document != 0 => {
                    loads.push((frame, HistoryLoad::SameDocument));
                    frames.extend(tree.children(frame).iter().rev());
                }
                _ => loads.push((frame, HistoryLoad::DifferentDocument)),
            }
        }
        loads
    }

    /// Back or forward to the entry at `index` with no frame to move
    /// (`frames_to_navigate` found none): it is the current one, the
    /// documents shown kept (Chromium's "redundant" same-document
    /// navigation of the main frame, which fires nothing).
    pub(crate) fn go_to_entry_in_place(&mut self, index: usize) {
        if index < self.entries.len() {
            self.current = Some(index);
        }
    }

    /// `frame`'s scroll restoration mode and optional persisted viewport scroll
    /// offset in the current entry (`UpdateState`): nothing for a frame with no
    /// place there (one showing its initial `about:blank`). When `scroll_offset`
    /// is `None`, any previously stored scroll offset is preserved.
    #[expect(
        clippy::indexing_slicing,
        clippy::expect_used,
        reason = "`current` is one of `entries`' indices (`push` sets it to the one it pushes and \
                  keeps those up to it; a history navigation sets it to one it checked is there), \
                  and so is a history navigation's checked above every item an entry's place names \
                  is in `items` (`new_item` puts it there, `sweep` drops only those no place \
                  names)"
    )]
    pub(crate) fn update_state(
        &mut self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        manual: bool,
        scroll_offset: Option<gfx::PointF>,
    ) {
        let Some(current) = self.current else {
            return;
        };
        let Some(origin) = tree.origin(frame).cloned() else {
            return;
        };
        let Some(node) = path(tree, frame)
            .and_then(|path| self.entries[current].root.find(&path).map(|node| node.item))
        else {
            return;
        };
        let item = self.items.get_mut(&node).expect("an entry's");
        match item
            .saved
            .as_mut()
            .and_then(|saved| saved.as_mut_for_origin(&origin))
        {
            Some(saved) => {
                saved.manual_scroll_restoration = manual;
                if let Some(offset) = scroll_offset {
                    saved.scroll_offset = Some(offset);
                }
                if saved.is_empty() {
                    item.saved = None;
                }
            }
            None if manual || scroll_offset.is_some() => {
                item.saved = Some(OriginBound::new(
                    origin,
                    SavedHistoryState {
                        state: None,
                        blobs: None,
                        manual_scroll_restoration: manual,
                        scroll_offset,
                    },
                ));
            }
            None => {}
        }
    }

    #[cfg(test)]
    pub(crate) fn set_manual_scroll_restoration(
        &mut self,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        manual: bool,
    ) {
        self.update_state(tree, frame, manual, None);
    }

    /// The title of the entry shown.
    pub(crate) fn set_title(&mut self, title: String) {
        if let Some(entry) = self
            .current
            .and_then(|current| self.entries.get_mut(current))
        {
            entry.title = title;
        }
    }

    /// A new item of a new document.
    fn new_item(&mut self, url: String, document: u64, origin: Option<url::Origin>) -> u64 {
        let item = self.item_numbers.get_next();
        self.items.insert(
            item,
            FrameNavigationEntry {
                item,
                url,
                document,
                origin,
                ..FrameNavigationEntry::default()
            },
        );
        item
    }

    /// An entry of the main frame's new document alone.
    fn new_entry(
        &mut self,
        url: String,
        document: u64,
        initial: bool,
        origin: Option<url::Origin>,
    ) -> Entry {
        let item = self.new_item(url, document, origin);
        Entry {
            id: self.entry_ids.get_next(),
            title: String::new(),
            initial,
            root: TreeNode::new(String::new(), item),
        }
    }

    /// `item`'s document loaded back or forward, as `document`: what Blink
    /// has of its item (its document sequence number) is the new one's, so
    /// the items of the document it was are of this one, traversals within
    /// it (Chromium's history load restoring the `HistoryItem`). Not those
    /// of no document the browser committed (0), which are no one document,
    /// and never when the committed origin changed (a cross-origin redirect,
    /// error page, or newly sandboxed opaque origin must not stitch prior
    /// origin sibling entries onto the new document).
    fn loaded_back(
        &mut self,
        item: u64,
        url: String,
        document: u64,
        committed_origin: Option<url::Origin>,
    ) {
        let (before_document, same_origin) = {
            let entry = self.item(item);
            let same = entry
                .origin
                .as_ref()
                .zip(committed_origin.as_ref())
                .is_some_and(|(previous, current)| previous == current);
            (entry.document, same)
        };
        if same_origin && before_document != 0 {
            for other in self.items.values_mut() {
                if other.document == before_document {
                    other.document = document;
                }
            }
        }
        self.loaded_again(item, url, document, committed_origin);
    }

    /// `item`'s frame has its document again, a new one: the entries that
    /// have it have it. When the committed origin changed, prior
    /// origin-bound history state is cleared and the item adopts the new
    /// authoritative origin.
    #[expect(
        clippy::expect_used,
        reason = "every item an entry's place names is in `items` (`new_item` puts it there, \
                  `sweep` drops only those no place names)"
    )]
    fn loaded_again(
        &mut self,
        item: u64,
        url: String,
        document: u64,
        committed_origin: Option<url::Origin>,
    ) {
        let item = self.items.get_mut(&item).expect("an entry's");
        let same_origin = item
            .origin
            .as_ref()
            .zip(committed_origin.as_ref())
            .is_some_and(|(previous, current)| previous == current);
        item.url = url;
        item.document = document;
        if !same_origin {
            item.saved = None;
            item.origin = committed_origin;
        }
    }

    /// A new entry after the current one; the ones forward of it go.
    /// If appending exceeds [`MAX_SESSION_HISTORY_ENTRIES`], the oldest entries
    /// are pruned and pending `HistoryIndex` navigations shift accordingly
    /// (dropping any whose target was evicted). Returns how many oldest entries
    /// were pruned.
    fn push(&mut self, entry: Entry) -> usize {
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "the current entry's index, one of a Vec's: one past it fits"
        )]
        let keep = self.current.map_or(0, |current| current + 1);
        self.entries.truncate(keep);
        // A history navigation pending to an entry that just went can't
        // commit as one any more.
        for pending in self.pending.values_mut() {
            if matches!(pending.kind, NavigationType::HistoryIndex(index) if index >= keep) {
                pending.kind = NavigationType::NewEntry;
            }
        }
        self.entries.push(entry);
        let evicted = self
            .entries
            .len()
            .saturating_sub(MAX_SESSION_HISTORY_ENTRIES);
        if evicted > 0 {
            self.entries.drain(..evicted);
            self.pending.retain(|_, pending| match &mut pending.kind {
                NavigationType::HistoryIndex(index) => match index.checked_sub(evicted) {
                    Some(shifted) => {
                        *index = shifted;
                        true
                    }
                    None => false,
                },
                _ => true,
            });
        }
        self.current = Some(self.entries.len().saturating_sub(1));
        evicted
    }

    /// Evicts `saved` history state (and any resolved blobs it retains) from
    /// entries farthest from `current` (oldest first, never evicting items
    /// referenced by `current`) until the tab's total saved state bytes fit
    /// within [`MAX_TAB_HISTORY_STATE_BYTES`].
    fn enforce_state_budget(&mut self) {
        self.enforce_state_budget_to(MAX_TAB_HISTORY_STATE_BYTES);
    }

    fn enforce_state_budget_to(&mut self, limit: usize) {
        let mut total: usize = self
            .items
            .values()
            .fold(0usize, |acc, item| acc.saturating_add(item.saved_bytes()));
        if total <= limit {
            return;
        }
        let Some(current) = self.current else {
            return;
        };
        let mut protected = HashSet::new();
        if let Some(entry) = self.entries.get(current) {
            entry.root.items(&mut protected);
        }
        let mut candidates: Vec<usize> = (0..self.entries.len())
            .filter(|&idx| idx != current)
            .collect();
        candidates.sort_by(|&a, &b| {
            b.abs_diff(current)
                .cmp(&a.abs_diff(current))
                .then_with(|| a.cmp(&b))
        });
        for idx in candidates {
            if total <= limit {
                break;
            }
            let mut entry_items = HashSet::new();
            if let Some(entry) = self.entries.get(idx) {
                entry.root.items(&mut entry_items);
            }
            let mut item_ids: Vec<u64> = entry_items
                .into_iter()
                .filter(|id| !protected.contains(id))
                .collect();
            item_ids.sort_unstable();
            for item_id in item_ids {
                if total <= limit {
                    break;
                }
                if let Some(item) = self.items.get_mut(&item_id) {
                    let bytes = item.saved_bytes();
                    if bytes > 0 {
                        if item
                            .saved
                            .as_mut()
                            .is_some_and(OriginBound::evict_accounted_bytes)
                        {
                            item.saved = None;
                        }
                        total = total.saturating_sub(bytes);
                    }
                }
            }
        }
    }

    /// Drops the items no entry has a place for any more (an entry gone,
    /// a place another item took): what Chromium's `scoped_refptr`s do as
    /// the last goes. Once a commit, through every entry's places.
    fn sweep(&mut self) {
        let mut kept = HashSet::new();
        for entry in &self.entries {
            entry.root.items(&mut kept);
        }
        self.items.retain(|item, _| kept.contains(item));
    }
}

/// `frame`'s place in `tree`: the unique names from the main frame's
/// children down to it (none for the main frame). None for a frame not in
/// it.
fn path(tree: &FrameTree, frame: FrameTreeNodeId) -> Option<Vec<&str>> {
    let mut path = Vec::new();
    let mut at = frame;
    while let Some(parent) = tree.parent(at) {
        path.push(tree.unique_name(at)?);
        at = parent;
    }
    (at == tree.root()).then(|| {
        path.reverse();
        path
    })
}

#[cfg(test)]
mod tests {
    use protocol::{DevToolsFrameToken, LocalFrameToken};

    use super::*;

    const MAIN_LOCAL: LocalFrameToken = LocalFrameToken([0; 16]);

    fn local(n: u8) -> LocalFrameToken {
        LocalFrameToken([n; 16])
    }

    fn new_tree() -> FrameTree {
        FrameTree::new(DevToolsFrameToken([0; 16]), MAIN_LOCAL)
    }

    fn node(tree: &FrameTree, n: u8) -> FrameTreeNodeId {
        tree.node_of_local(local(n)).expect("frame in tree")
    }

    /// The main frame's document in the entry at `index`.
    fn document(controller: &NavigationController, index: usize) -> u64 {
        controller.entry(index).expect("an entry").root().document
    }

    fn urls(controller: &NavigationController) -> Vec<&str> {
        controller.entries().map(|entry| entry.url()).collect()
    }

    /// The main frame's navigation `id`, of `kind`, committed at `url`.
    fn commit(
        controller: &mut NavigationController,
        tree: &FrameTree,
        id: u64,
        kind: NavigationType,
        url: &str,
    ) {
        let root = tree.root();
        controller.did_start(id, root, kind);
        controller.did_commit(tree, root, id, url.into());
    }

    /// `a`, `b`, `c` committed in turn, as navigations 1 to 3.
    fn three() -> (NavigationController, FrameTree) {
        let tree = new_tree();
        let mut controller = NavigationController::default();
        for (id, url) in [(1, "a"), (2, "b"), (3, "c")] {
            commit(&mut controller, &tree, id, NavigationType::NewEntry, url);
        }
        (controller, tree)
    }

    #[test]
    fn new_entries_go_after_the_current_one() {
        let tree = new_tree();
        let root = tree.root();
        let mut controller = NavigationController::default();
        assert!(!controller.can_go_back() && !controller.can_go_forward());
        controller.did_start(1, root, NavigationType::NewEntry);
        assert_eq!(controller.current_index(), None);
        controller.did_commit(&tree, root, 1, "a".into());
        controller.set_title("A".into());
        assert_eq!(controller.entries().next().map(|e| e.title()), Some("A"));
        let (mut controller, tree) = three();
        assert_eq!(urls(&controller), ["a", "b", "c"]);
        assert_eq!(controller.current_index(), Some(2));
        assert!(controller.can_go_back() && !controller.can_go_forward());
        // Back to `b`, then a new page: `c` goes.
        commit(
            &mut controller,
            &tree,
            4,
            NavigationType::HistoryIndex(1),
            "b",
        );
        assert!(controller.can_go_forward());
        commit(&mut controller, &tree, 5, NavigationType::NewEntry, "d");
        assert_eq!(urls(&controller), ["a", "b", "d"]);
        assert!(!controller.can_go_forward());
        // `c`'s item went with it.
        assert_eq!(controller.items.len(), 3);
    }

    #[test]
    fn back_and_forward_move_through_the_entries() {
        let (mut controller, tree) = three();
        let root = tree.root();
        assert_eq!(controller.index_for_offset(-1), Some(1));
        controller.did_start(4, root, NavigationType::HistoryIndex(1));
        // Pending: a second back counts from where the first goes.
        assert_eq!(controller.index_for_offset(-1), Some(0));
        controller.did_start(5, root, NavigationType::HistoryIndex(0));
        assert_eq!(controller.index_for_offset(-1), None);
        // The later one commits; the earlier one never will.
        controller.did_commit(&tree, root, 5, "a".into());
        assert_eq!(controller.current_index(), Some(0));
        assert_eq!(urls(&controller), ["a", "b", "c"]);
        assert_eq!(controller.index_for_offset(2), Some(2));
        // A redirect on the way changes the entry's URL.
        commit(
            &mut controller,
            &tree,
            6,
            NavigationType::HistoryIndex(2),
            "c2",
        );
        assert_eq!(urls(&controller), ["a", "b", "c2"]);
        assert_eq!(controller.current_index(), Some(2));
    }

    #[test]
    fn reload_keeps_the_entry_and_same_document_adds_one() {
        let (mut controller, tree) = three();
        let root = tree.root();
        commit(&mut controller, &tree, 4, NavigationType::Reload, "c");
        assert_eq!(urls(&controller), ["a", "b", "c"]);
        controller.did_commit_same_document(&tree, root, "c#x".into(), false, None);
        assert_eq!(urls(&controller), ["a", "b", "c", "c#x"]);
        assert_eq!(controller.current_index(), Some(3));
    }

    /// `location.replace`: the new document, or the fragment, takes the
    /// current entry's place; the ones forward of it stay. With no entry
    /// yet, it is the first.
    #[test]
    fn replace_takes_the_current_entry_s_place() {
        let (mut controller, tree) = three();
        let root = tree.root();
        commit(
            &mut controller,
            &tree,
            4,
            NavigationType::HistoryIndex(1),
            "b",
        );
        controller.set_title("B".into());
        commit(&mut controller, &tree, 5, NavigationType::Replace, "r");
        assert_eq!(urls(&controller), ["a", "r", "c"]);
        assert_eq!(controller.current_index(), Some(1));
        assert_eq!(controller.entry(1).map(|e| e.title()), Some(""));
        controller.did_commit_same_document(&tree, root, "r#x".into(), true, None);
        assert_eq!(urls(&controller), ["a", "r#x", "c"]);
        assert_eq!(controller.current_index(), Some(1));
        let mut empty = NavigationController::default();
        commit(&mut empty, &tree, 1, NavigationType::Replace, "a");
        assert_eq!(urls(&empty), ["a"]);
    }

    /// The initial entry is there until the next new entry takes its
    /// place; another kind of navigation keeps it.
    #[test]
    fn a_new_entry_takes_the_initial_entry_s_place() {
        let tree = new_tree();
        let root = tree.root();
        let mut controller = NavigationController::default();
        controller.did_start(1, root, NavigationType::Initial);
        assert_eq!(
            controller
                .entry_params(&tree, root, NavigationType::Initial)
                .index,
            0
        );
        controller.did_commit(&tree, root, 1, "about:blank".into());
        assert_eq!(urls(&controller), ["about:blank"]);
        assert!(controller.is_initial());
        commit(
            &mut controller,
            &tree,
            2,
            NavigationType::Reload,
            "about:blank",
        );
        assert!(controller.is_initial());
        let params = controller.entry_params(&tree, root, NavigationType::NewEntry);
        assert_eq!((params.index, params.length), (0, 1));
        commit(&mut controller, &tree, 3, NavigationType::NewEntry, "a");
        assert_eq!(urls(&controller), ["a"]);
        assert!(!controller.is_initial());
        commit(&mut controller, &tree, 4, NavigationType::NewEntry, "b");
        assert_eq!(urls(&controller), ["a", "b"]);
    }

    /// Each commit is a new document; entries a document made of itself
    /// share it, with their own state and the current one's scroll
    /// restoration mode. A reload is a new document: its siblings keep the
    /// old one, so they are loaded again.
    #[test]
    fn entries_know_their_document_and_state() {
        let tree = new_tree();
        let root_node = tree.root();
        let mut controller = NavigationController::default();
        commit(&mut controller, &tree, 1, NavigationType::NewEntry, "a");
        controller.set_manual_scroll_restoration(&tree, root_node, true);
        controller.did_commit_same_document(
            &tree,
            root_node,
            "a#x".into(),
            false,
            Some(vec![1].into()),
        );
        let root_origin = tree.origin(root_node).cloned().expect("root origin");
        let root = |controller: &NavigationController, index| {
            controller.entry(index).expect("an entry").root().clone()
        };
        assert_eq!(
            (root(&controller, 0).document, root(&controller, 1).document),
            (1, 1)
        );
        assert_eq!(
            root(&controller, 1).state_for(&root_origin),
            Some(&vec![1].into())
        );
        assert!(root(&controller, 1).manual_scroll_restoration_for(&root_origin));
        assert_eq!(document(&controller, 0), document(&controller, 1));
        controller.did_commit_same_document(
            &tree,
            root_node,
            "a#y".into(),
            true,
            Some(vec![2].into()),
        );
        assert_eq!(urls(&controller), ["a", "a#y"]);
        assert_eq!(
            root(&controller, 1).state_for(&root_origin),
            Some(&vec![2].into())
        );
        commit(&mut controller, &tree, 2, NavigationType::Reload, "a#y");
        assert_eq!(root(&controller, 1).document, 2);
        assert_eq!(
            root(&controller, 1).state_for(&root_origin),
            Some(&vec![2].into())
        );
        assert_ne!(document(&controller, 0), document(&controller, 1));
        assert_eq!(document(&controller, 1), 2);
        assert_eq!(controller.offset_and_length(), (1, 2));
        let params = |kind| {
            let p = controller.entry_params(&tree, root_node, kind);
            (p.state, p.manual_scroll_restoration, p.index, p.length)
        };
        assert_eq!(
            params(NavigationType::Reload),
            (
                Some(protocol::BoundedHistoryState::try_new(vec![2]).unwrap()),
                true,
                1,
                2
            )
        );
        assert_eq!(params(NavigationType::HistoryIndex(0)), (None, true, 0, 2));
        assert_eq!(params(NavigationType::NewEntry), (None, false, 2, 3));
        assert_eq!(params(NavigationType::Replace), (None, false, 1, 2));
        // A new document's entry has no state.
        commit(&mut controller, &tree, 3, NavigationType::NewEntry, "b");
        let b = root(&controller, 2);
        assert_eq!(
            (
                b.document,
                b.state_for(&root_origin).cloned(),
                b.manual_scroll_restoration_for(&root_origin)
            ),
            (3, None, false)
        );
    }

    /// A traversal within the document: its entry is the current one once
    /// the renderer says it committed. One the renderer couldn't do gives
    /// back its entry, to load instead.
    #[test]
    fn traversals_within_the_document() {
        let tree = new_tree();
        let root = tree.root();
        let mut controller = NavigationController::default();
        commit(&mut controller, &tree, 1, NavigationType::NewEntry, "a");
        controller.did_commit_same_document(&tree, root, "a#x".into(), false, None);
        controller.did_start(2, root, NavigationType::HistoryIndex(0));
        assert_eq!(controller.index_for_offset(1), Some(1));
        controller.did_commit_history_same_document(&tree, root, 2, "a".into());
        assert_eq!(controller.current_index(), Some(0));
        controller.did_start(3, root, NavigationType::HistoryIndex(1));
        assert_eq!(controller.did_fail_same_document(3), Some((root, 1)));
        assert_eq!(controller.current_index(), Some(0));
        assert_eq!(controller.did_fail_same_document(3), None);
        // Loaded instead: the new document is the one its items were of,
        // the other entry's too (Blink restores the item's document
        // sequence number); a reload's isn't.
        commit(
            &mut controller,
            &tree,
            4,
            NavigationType::HistoryIndex(1),
            "a#x",
        );
        assert_eq!((document(&controller, 0), document(&controller, 1)), (4, 4));
        commit(&mut controller, &tree, 5, NavigationType::Reload, "a#x");
        assert_eq!((document(&controller, 0), document(&controller, 1)), (4, 5));
    }

    #[test]
    fn a_history_navigation_to_a_dropped_entry_becomes_a_new_one() {
        let (mut controller, tree) = three();
        let root = tree.root();
        // Forward is pending when a same-document navigation drops that
        // entry: it commits as a new one instead of an index that's gone.
        commit(
            &mut controller,
            &tree,
            4,
            NavigationType::HistoryIndex(1),
            "b",
        );
        controller.did_start(5, root, NavigationType::HistoryIndex(2));
        controller.did_commit_same_document(&tree, root, "b#x".into(), false, None);
        controller.did_commit(&tree, root, 5, "c".into());
        assert_eq!(urls(&controller), ["a", "b", "b#x", "c"]);
    }

    /// A tree of the main frame with child frames 1 and 2, and 3 in 1.
    fn frames() -> FrameTree {
        let mut tree = new_tree();
        tree.add_child(
            MAIN_LOCAL,
            local(1),
            "one",
            false,
            protocol::sandbox::SandboxFlags::NONE,
        )
        .expect("made");
        tree.add_child(
            MAIN_LOCAL,
            local(2),
            "two",
            false,
            protocol::sandbox::SandboxFlags::NONE,
        )
        .expect("made");
        tree.add_child(
            local(1),
            local(3),
            "three",
            false,
            protocol::sandbox::SandboxFlags::NONE,
        )
        .expect("made");
        tree
    }

    /// Child frame `frame`'s navigation `id`, of `kind`, committed at `url`.
    fn commit_child(
        controller: &mut NavigationController,
        tree: &FrameTree,
        frame: FrameTreeNodeId,
        id: u64,
        kind: NavigationType,
        url: &str,
    ) {
        controller.did_start(id, frame, kind);
        controller.did_commit(tree, frame, id, url.into());
    }

    fn child_url<'a>(
        controller: &'a NavigationController,
        index: usize,
        name: &str,
    ) -> Option<&'a str> {
        let entry = controller.entry(index)?;
        entry.frame(name).map(|item| item.url.as_str())
    }

    /// A child frame's first document is a place in the current entry; a
    /// later one is a new entry, the current one's but for its place (and
    /// its frames'), its other frames' items shared with it; a replacement
    /// or a reload stays in its place.
    #[test]
    fn a_child_frame_s_documents_are_in_the_history() {
        let mut tree = frames();
        let mut controller = NavigationController::default();
        commit(&mut controller, &tree, 1, NavigationType::NewEntry, "a");
        // Its parent's first, then its own, as Chromium's `AUTO_SUBFRAME`s.
        for (id, frame, url) in [(2, 1, "one"), (3, 2, "two"), (4, 3, "three")] {
            commit_child(
                &mut controller,
                &tree,
                node(&tree, frame),
                id,
                NavigationType::Replace,
                url,
            );
        }
        assert_eq!(controller.entry_count(), 1);
        assert_eq!(controller.entry(0).map(|e| e.frame_count()), Some(4));
        assert_eq!(child_url(&controller, 0, "three"), Some("three"));
        // A frame whose parent has no place: none.
        tree.add_child(
            local(2),
            local(4),
            "four",
            false,
            protocol::sandbox::SandboxFlags::NONE,
        )
        .expect("made");
        let n5 = tree
            .add_child(
                local(4),
                local(5),
                "five",
                false,
                protocol::sandbox::SandboxFlags::NONE,
            )
            .expect("made");
        commit_child(
            &mut controller,
            &tree,
            n5,
            5,
            NavigationType::Replace,
            "five",
        );
        assert_eq!(child_url(&controller, 0, "five"), None);
        commit_child(
            &mut controller,
            &tree,
            n5,
            50,
            NavigationType::NewEntry,
            "five",
        );
        assert_eq!(controller.entry_count(), 1);
        // Frame 1's next document: a new entry; frame 3's place went with
        // its document, frame 2's is the one before's.
        let n1 = node(&tree, 1);
        let n2 = node(&tree, 2);
        let n3 = node(&tree, 3);
        commit_child(
            &mut controller,
            &tree,
            n1,
            6,
            NavigationType::NewEntry,
            "one2",
        );
        assert_eq!(controller.entry_count(), 2);
        assert_eq!(controller.offset_and_length(), (1, 2));
        assert_eq!(urls(&controller), ["a", "a"]);
        assert_eq!(child_url(&controller, 0, "one"), Some("one"));
        assert_eq!(child_url(&controller, 1, "one"), Some("one2"));
        assert_eq!(child_url(&controller, 1, "three"), None);
        let item = |controller: &NavigationController, index: usize, name| {
            controller
                .entry(index)
                .and_then(|e| e.frame(name))
                .map(|i| i.item)
        };
        assert_eq!(item(&controller, 0, "two"), item(&controller, 1, "two"));
        assert_eq!(item(&controller, 0, ""), item(&controller, 1, ""));
        // Frame 2's state changes in both.
        let n2_origin = tree.origin(n2).cloned().expect("n2 origin");
        let root_origin = tree.origin(tree.root()).cloned().expect("root origin");
        controller.set_manual_scroll_restoration(&tree, n2, true);
        let manual =
            |controller: &NavigationController, index: usize, name, origin: &url::Origin| {
                controller
                    .entry(index)
                    .and_then(|e| e.frame(name))
                    .is_some_and(|i| i.manual_scroll_restoration_for(origin))
            };
        assert!(
            manual(&controller, 0, "two", &n2_origin) && manual(&controller, 1, "two", &n2_origin)
        );
        assert!(!manual(&controller, 1, "", &root_origin));
        // A replacement, and a reload: the place, the entry kept. A reload
        // keeps the item and its state.
        commit_child(&mut controller, &tree, n2, 7, NavigationType::Reload, "two");
        assert_eq!(item(&controller, 1, "two"), item(&controller, 0, "two"));
        assert!(manual(&controller, 1, "two", &n2_origin));
        // Frame 1's reload: frame 3's place goes with its document.
        commit_child(
            &mut controller,
            &tree,
            n3,
            70,
            NavigationType::Replace,
            "three2",
        );
        assert_eq!(child_url(&controller, 1, "three"), Some("three2"));
        commit_child(
            &mut controller,
            &tree,
            n1,
            71,
            NavigationType::Reload,
            "one2",
        );
        assert_eq!(child_url(&controller, 1, "three"), None);
        assert_eq!(child_url(&controller, 1, "one"), Some("one2"));
        commit_child(
            &mut controller,
            &tree,
            n2,
            8,
            NavigationType::Replace,
            "two2",
        );
        assert_eq!(controller.entry_count(), 2);
        assert_eq!(child_url(&controller, 1, "two"), Some("two2"));
        assert_eq!(child_url(&controller, 0, "two"), Some("two"));
        let params = controller.entry_params(&tree, n2, NavigationType::NewEntry);
        assert_eq!((params.index, params.length), (2, 3));
        // A frame gone: a new entry has no place for it.
        tree.remove(n2).expect("there");
        commit_child(
            &mut controller,
            &tree,
            n1,
            9,
            NavigationType::NewEntry,
            "one3",
        );
        assert_eq!(child_url(&controller, 2, "two"), None);
        assert_eq!(child_url(&controller, 1, "two"), Some("two2"));
        // The main frame's reload: its new document's frames take their
        // places again.
        commit(&mut controller, &tree, 10, NavigationType::Reload, "a");
        assert_eq!(controller.entry(2).map(|e| e.frame_count()), Some(1));
        assert_eq!(controller.entry(1).map(|e| e.frame_count()), Some(3));
    }

    /// A child frame's navigation within its document: a new entry, the
    /// current one's but for its item (of the same document, with its
    /// mode; its frames' places kept), or, replacing, its item changed in
    /// every entry that has it. One with no place gets one.
    #[test]
    fn a_child_frame_s_navigations_within_its_document() {
        let tree = frames();
        let (n1, n2, n3) = (node(&tree, 1), node(&tree, 2), node(&tree, 3));
        let mut controller = NavigationController::default();
        commit(&mut controller, &tree, 1, NavigationType::NewEntry, "a");
        controller.did_commit_same_document(
            &tree,
            n2,
            "about:blank#x".into(),
            true,
            Some(vec![2].into()),
        );
        assert_eq!(controller.entry_count(), 1);
        let frame = |controller: &NavigationController, index: usize, name: &str| {
            controller.entry(index).and_then(|e| e.frame(name).cloned())
        };
        let n1_origin = tree.origin(n1).cloned().expect("n1 origin");
        let n2_origin = tree.origin(n2).cloned().expect("n2 origin");
        let two = frame(&controller, 0, "two").expect("placed");
        assert_eq!(
            (
                two.url.as_str(),
                two.document,
                two.state_for(&n2_origin).cloned()
            ),
            ("about:blank#x", 0, Some(vec![2].into()))
        );
        commit_child(
            &mut controller,
            &tree,
            n1,
            2,
            NavigationType::Replace,
            "one",
        );
        commit_child(
            &mut controller,
            &tree,
            n3,
            3,
            NavigationType::Replace,
            "three",
        );
        controller.set_manual_scroll_restoration(&tree, n1, true);
        controller.did_commit_same_document(&tree, n1, "one#y".into(), false, Some(vec![1].into()));
        assert_eq!(controller.entry_count(), 2);
        assert_eq!(controller.current_index(), Some(1));
        let one = frame(&controller, 1, "one").expect("there");
        assert_eq!(
            (
                one.url.as_str(),
                one.document,
                one.state_for(&n1_origin).cloned(),
                one.manual_scroll_restoration_for(&n1_origin)
            ),
            ("one#y", 2, Some(vec![1].into()), true)
        );
        assert_eq!(child_url(&controller, 0, "one"), Some("one"));
        assert_eq!(child_url(&controller, 1, "three"), Some("three"));
        assert_eq!(
            frame(&controller, 1, "two").map(|i| i.item),
            frame(&controller, 0, "two").map(|i| i.item)
        );
        // Frame 2's `replaceState`: both entries' item.
        controller.did_commit_same_document(&tree, n2, "about:blank#z".into(), true, None);
        assert_eq!(child_url(&controller, 0, "two"), Some("about:blank#z"));
        assert_eq!(controller.entry_count(), 2);
        // Back, then a child frame's new entry: the one forward goes, and
        // its items.
        commit(
            &mut controller,
            &tree,
            4,
            NavigationType::HistoryIndex(0),
            "a",
        );
        controller.did_commit_same_document(&tree, n3, "three#w".into(), false, None);
        assert_eq!(controller.entry_count(), 2);
        assert_eq!(child_url(&controller, 1, "one"), Some("one"));
        assert_eq!(controller.items.len(), 5);
    }

    /// Back or forward: the frames at another item than the entry's, from
    /// the main frame down, each by the item it committed last; a frame's
    /// commit of its item there makes that entry the current one. A new
    /// child frame's item is its parent's entry's.
    #[test]
    fn back_and_forward_move_the_frames_at_another_item() {
        let tree = frames();
        let root = tree.root();
        let (n1, n2, n3) = (node(&tree, 1), node(&tree, 2), node(&tree, 3));
        let mut controller = NavigationController::default();
        commit(&mut controller, &tree, 1, NavigationType::NewEntry, "a");
        for (id, frame, url) in [(2, n1, "one"), (3, n2, "two"), (4, n3, "three")] {
            commit_child(
                &mut controller,
                &tree,
                frame,
                id,
                NavigationType::Replace,
                url,
            );
        }
        commit_child(
            &mut controller,
            &tree,
            n1,
            5,
            NavigationType::NewEntry,
            "one2",
        );
        controller.did_commit_same_document(&tree, n2, "two#x".into(), false, None);
        let current =
            |controller: &NavigationController, frame| controller.current_place(&tree, frame);
        let none = |_| None;
        // Entry 1 from 2: frame 2 within its document.
        assert_eq!(
            controller.frames_to_navigate(&tree, 1, none),
            [(n2, HistoryLoad::SameDocument)]
        );
        // Entry 0 from 2: frame 1 loads again (frame 3 with it), frame 2
        // within its document.
        assert_eq!(
            controller.frames_to_navigate(&tree, 0, none),
            [
                (n1, HistoryLoad::DifferentDocument),
                (n2, HistoryLoad::SameDocument)
            ]
        );
        // Frame 2 at entry 0's item already (a traversal half done): frame
        // 1 alone.
        let entry_0 = controller.entry(0).map(|e| e.entry.id).expect("there");
        let two = controller.item_at(&tree, n2, 0).expect("there").clone();
        let committed = |frame| {
            (frame == n2).then_some(HistoryPlace {
                entry: entry_0,
                item: two.item,
                document: two.document,
            })
        };
        assert_eq!(
            controller.frames_to_navigate(&tree, 0, committed),
            [(n1, HistoryLoad::DifferentDocument)]
        );
        // Frame 1's load of its item there: entry 0 the current one, its
        // item kept, the place of frame 3 under it too.
        controller.did_start(6, n1, NavigationType::HistoryIndex(0));
        controller.did_commit(&tree, n1, 6, "one".into());
        assert_eq!(controller.current_index(), Some(0));
        assert_eq!(controller.entry_count(), 3);
        assert_eq!(child_url(&controller, 0, "three"), Some("three"));
        assert_eq!(current(&controller, n1).map(|p| p.document), Some(6));
        // The main frame at another item: it alone.
        commit(&mut controller, &tree, 7, NavigationType::NewEntry, "b");
        assert_eq!(
            controller.frames_to_navigate(&tree, 0, none),
            [(root, HistoryLoad::DifferentDocument)]
        );
        // The current entry: nothing to move.
        assert_eq!(controller.frames_to_navigate(&tree, 1, none), []);
        // A new child frame's item: in its parent's entry, if that is
        // there and has one.
        let entry_0_place = controller.item_for_new_child_frame(&tree, n3, entry_0);
        assert_eq!(
            entry_0_place.map(|(index, item)| (index, item.url.as_str())),
            Some((0, "three"))
        );
        let entry_1 = controller.entry(1).map(|e| e.entry.id).expect("there");
        assert_eq!(
            controller.item_for_new_child_frame(&tree, n3, entry_1),
            None
        );
        assert_eq!(controller.item_for_new_child_frame(&tree, n3, 999), None);
    }

    /// A frame traversing within its document has its frames looked at
    /// too: the main frame and a child frame both within theirs.
    #[test]
    fn back_and_forward_move_the_frames_in_one_traversing() {
        let tree = frames();
        let root = tree.root();
        let n1 = node(&tree, 1);
        let mut controller = NavigationController::default();
        commit(&mut controller, &tree, 1, NavigationType::NewEntry, "a");
        commit_child(
            &mut controller,
            &tree,
            n1,
            2,
            NavigationType::Replace,
            "one",
        );
        controller.did_commit_same_document(&tree, root, "a#x".into(), false, None);
        controller.did_commit_same_document(&tree, n1, "one#y".into(), false, None);
        assert_eq!(
            controller.frames_to_navigate(&tree, 0, |_| None),
            [
                (root, HistoryLoad::SameDocument),
                (n1, HistoryLoad::SameDocument)
            ]
        );
    }

    /// An entry whose frames that differ are gone moves nothing: it is the
    /// current one, nothing loaded.
    #[test]
    fn back_and_forward_to_an_entry_of_frames_gone_move_nothing() {
        let mut tree = frames();
        let n2 = node(&tree, 2);
        let mut controller = NavigationController::default();
        commit(&mut controller, &tree, 1, NavigationType::NewEntry, "a");
        commit_child(
            &mut controller,
            &tree,
            n2,
            2,
            NavigationType::Replace,
            "two",
        );
        commit_child(
            &mut controller,
            &tree,
            n2,
            3,
            NavigationType::NewEntry,
            "two2",
        );
        tree.remove(n2).expect("there");
        assert_eq!(controller.frames_to_navigate(&tree, 0, |_| None), []);
        controller.go_to_entry_in_place(0);
        assert_eq!(controller.current_index(), Some(0));
        assert_eq!(controller.entry_count(), 2);
    }

    /// An item of no document the browser committed (an initial
    /// `about:blank`'s) is loaded again; a frame the entry has no place
    /// for stays.
    #[test]
    fn back_and_forward_load_a_document_of_no_number_again() {
        let tree = frames();
        let (n1, n2) = (node(&tree, 1), node(&tree, 2));
        let mut controller = NavigationController::default();
        commit(&mut controller, &tree, 1, NavigationType::NewEntry, "a");
        controller.did_commit_same_document(&tree, n2, "about:blank#x".into(), true, None);
        controller.did_commit_same_document(&tree, n2, "about:blank#y".into(), false, None);
        controller.did_commit_same_document(&tree, n1, "about:blank#z".into(), true, None);
        assert_eq!(
            controller.frames_to_navigate(&tree, 0, |_| None),
            [(n2, HistoryLoad::DifferentDocument)]
        );
        // Its load: the other frames' items of no number stay so.
        controller.did_start(4, n2, NavigationType::HistoryIndex(0));
        controller.did_commit(&tree, n2, 4, "about:blank#x".into());
        let document = |index: usize, name| {
            controller
                .entry(index)
                .and_then(|e| e.frame(name))
                .map(|i| i.document)
        };
        assert_eq!(document(0, "two"), Some(4));
        assert_eq!(document(1, "one"), Some(0));
        assert_eq!(document(1, "two"), Some(0));
    }

    /// What no entry has a place for goes: an entry gone, a place another
    /// item took.
    #[test]
    fn items_go_with_their_last_place() {
        let tree = frames();
        let root = tree.root();
        let n1 = node(&tree, 1);
        let mut controller = NavigationController::default();
        commit(&mut controller, &tree, 1, NavigationType::NewEntry, "a");
        commit_child(
            &mut controller,
            &tree,
            n1,
            2,
            NavigationType::Replace,
            "one",
        );
        commit_child(
            &mut controller,
            &tree,
            n1,
            3,
            NavigationType::Replace,
            "one2",
        );
        assert_eq!(controller.items.len(), 2);
        commit_child(
            &mut controller,
            &tree,
            n1,
            4,
            NavigationType::NewEntry,
            "one3",
        );
        assert_eq!(controller.items.len(), 3);
        // Back to the first: its frames' places stay, to restore them from.
        commit(
            &mut controller,
            &tree,
            5,
            NavigationType::HistoryIndex(0),
            "a",
        );
        assert_eq!(child_url(&controller, 0, "one"), Some("one2"));
        commit(&mut controller, &tree, 6, NavigationType::NewEntry, "b");
        // `one3`'s entry went; `a` and `one2` are the first entry's.
        assert_eq!(controller.items.len(), 3);
        assert_eq!(urls(&controller), ["a", "b"]);
        // The main frame's new entry within its document keeps its frames'
        // places.
        commit_child(
            &mut controller,
            &tree,
            n1,
            7,
            NavigationType::Replace,
            "one4",
        );
        controller.did_commit_same_document(&tree, root, "b#x".into(), false, None);
        assert_eq!(urls(&controller), ["a", "b", "b#x"]);
        assert_eq!(child_url(&controller, 2, "one"), Some("one4"));
    }

    /// A commit's place is as things are as it is sent: a child frame's
    /// new entry after the one the main frame's `pushState` made since its
    /// navigation started.
    #[test]
    fn a_commit_s_place_is_as_it_commits() {
        let tree = frames();
        let root = tree.root();
        let (n1, n2) = (node(&tree, 1), node(&tree, 2));
        let mut controller = NavigationController::default();
        commit(&mut controller, &tree, 1, NavigationType::NewEntry, "a");
        controller.did_start(2, n1, NavigationType::NewEntry);
        controller.did_start(3, n2, NavigationType::Replace);
        assert_eq!(controller.commit_place(2), Some((1, 2)));
        controller.did_commit_same_document(&tree, root, "a#x".into(), false, None);
        assert_eq!(controller.commit_place(2), Some((2, 3)));
        assert_eq!(controller.commit_place(3), Some((1, 2)));
        assert_eq!(controller.commit_place(4), None);
    }

    /// A commit is the end of its frame's navigations started before it,
    /// not another frame's; the main frame's, of every frame's.
    #[test]
    fn a_commit_ends_its_frame_s_older_navigations() {
        let tree = frames();
        let root = tree.root();
        let (n1, n2) = (node(&tree, 1), node(&tree, 2));
        let mut controller = NavigationController::default();
        commit(&mut controller, &tree, 1, NavigationType::NewEntry, "a");
        controller.did_start(2, n1, NavigationType::Replace);
        controller.did_start(3, n2, NavigationType::Replace);
        controller.did_start(4, n1, NavigationType::Replace);
        controller.did_commit(&tree, n1, 4, "one".into());
        assert_eq!(controller.pending.keys().copied().collect::<Vec<_>>(), [3]);
        controller.did_start(5, n2, NavigationType::Replace);
        controller.did_start(6, root, NavigationType::NewEntry);
        controller.did_start(7, n2, NavigationType::Replace);
        controller.did_commit(&tree, root, 6, "b".into());
        assert_eq!(controller.pending.keys().copied().collect::<Vec<_>>(), [7]);
    }

    #[test]
    fn child_frame_keeps_its_own_site_info_across_history_traversal() {
        let tree = frames();
        let root = tree.root();
        let n1 = node(&tree, 1);
        let site_of = |url: &str| SiteInfo::for_origin(url::Url::parse(url).unwrap().origin());
        let site_a = site_of("https://a.test/");
        let site_b = site_of("https://b.test/1");
        let site_c = site_of("https://c.test/2");
        let mut controller = NavigationController::default();

        controller.did_start(1, root, NavigationType::NewEntry);
        controller.committing_site(1, Some(site_a.clone()));
        controller.did_commit(&tree, root, 1, "https://a.test/".into());

        controller.did_start(2, n1, NavigationType::Replace);
        controller.committing_site(2, Some(site_b.clone()));
        controller.did_commit(&tree, n1, 2, "https://b.test/1".into());

        controller.did_start(3, n1, NavigationType::NewEntry);
        controller.committing_site(3, Some(site_c.clone()));
        controller.did_commit(&tree, n1, 3, "https://c.test/2".into());

        // Traversing child back to entry 0 keeps `site_b` (not root's `site_a`).
        controller.did_start(4, n1, NavigationType::HistoryIndex(0));
        assert_eq!(
            controller.kept_site(&tree, n1, 4, "https://b.test/1"),
            Some(site_b)
        );
        assert_eq!(
            controller.kept_site(&tree, n1, 4, "https://other.test/"),
            None
        );

        // Reloading child at entry 1 keeps `site_c`.
        controller.did_start(5, n1, NavigationType::Reload);
        assert_eq!(
            controller.kept_site(&tree, n1, 5, "https://c.test/2"),
            Some(site_c)
        );
    }

    #[test]
    fn post_data_retention_cap_redirect_clear_and_same_document_clone() {
        let tree = frames();
        let root = tree.root();
        let mut controller = NavigationController::default();
        let small = PostData::inline(
            "application/x-www-form-urlencoded".to_owned(),
            protocol::BigBuffer::copy_from_slice(b"a=1"),
        );

        // 1. Committed POST within 4 MiB cap is retained across reload and traversal.
        controller.did_start(1, root, NavigationType::NewEntry);
        controller.committing_post_data(
            1,
            true,
            Some(small.clone()),
            Some("https://a.test".to_owned()),
        );
        controller.did_commit(&tree, root, 1, "https://a.test/post".into());

        controller.did_start(2, root, NavigationType::Reload);
        assert_eq!(
            controller.kept_post_data(&tree, root, 2, "https://a.test/post"),
            Some((small.clone(), Some("https://a.test".to_owned())))
        );

        // 2. Same-document commit inherits `is_post`, `post_data`, and `post_initiator`.
        controller.did_commit_same_document(
            &tree,
            root,
            "https://a.test/post#h".into(),
            false,
            None,
        );
        controller.did_start(3, root, NavigationType::Reload);
        assert_eq!(
            controller.kept_post_data(&tree, root, 3, "https://a.test/post#h"),
            Some((small.clone(), Some("https://a.test".to_owned())))
        );

        // 3. Body exceeding `MAX_HISTORY_POST_BODY_BYTES` is dropped while `is_post` stays true.
        let oversized = PostData::inline(
            "text/plain".to_owned(),
            protocol::BigBuffer::from(vec![b'x'; MAX_HISTORY_POST_BODY_BYTES + 1]),
        );
        controller.did_start(4, root, NavigationType::NewEntry);
        controller.committing_post_data(
            4,
            true,
            Some(oversized),
            Some("https://a.test".to_owned()),
        );
        controller.did_commit(&tree, root, 4, "https://a.test/big".into());
        controller.did_start(5, root, NavigationType::Reload);
        assert_eq!(
            controller.kept_post_data(&tree, root, 5, "https://a.test/big"),
            None
        );
        assert!(
            controller
                .item_at(&tree, root, 2)
                .is_some_and(|i| i.is_post)
        );

        // 3b. Even a small POST containing structured remote blob parts is
        // discarded from session history so entries never pin blob leases.
        let with_blob = PostData {
            content_type: "multipart/form-data; boundary=b".to_owned(),
            body: protocol::BigBuffer::default(),
            parts: vec![protocol::network::RequestBodyPart::Blob {
                id: protocol::blob::WireBlobId::Host(1),
                offset: 0,
                len: 4,
            }],
            resolved_token: Some(1),
        };
        controller.did_start(40, root, NavigationType::NewEntry);
        controller.committing_post_data(
            40,
            true,
            Some(with_blob),
            Some("https://a.test".to_owned()),
        );
        controller.did_commit(&tree, root, 40, "https://a.test/blob".into());
        controller.did_start(41, root, NavigationType::Reload);
        assert_eq!(
            controller.kept_post_data(&tree, root, 41, "https://a.test/blob"),
            None
        );
        assert!(
            controller
                .item_at(&tree, root, 3)
                .is_some_and(|i| i.is_post)
        );

        // 4. Non-POST commit (e.g. after 301/302/303 downgrade) discards `post_data`.
        controller.did_start(6, root, NavigationType::NewEntry);
        controller.committing_post_data(
            6,
            false,
            Some(small.clone()),
            Some("https://a.test".to_owned()),
        );
        controller.did_commit(&tree, root, 6, "https://a.test/get".into());
        controller.did_start(7, root, NavigationType::Reload);
        assert_eq!(
            controller.kept_post_data(&tree, root, 7, "https://a.test/get"),
            None
        );

        // 5. Back traversal to entry 0 still replays `small` POST.
        controller.did_start(8, root, NavigationType::HistoryIndex(0));
        assert_eq!(
            controller.kept_post_data(&tree, root, 8, "https://a.test/post"),
            Some((small, Some("https://a.test".to_owned())))
        );
    }

    fn commit_origin(
        controller: &mut NavigationController,
        tree: &mut FrameTree,
        frame: FrameTreeNodeId,
        id: u64,
        kind: NavigationType,
        url: &str,
        origin: url::Origin,
    ) {
        let local = tree.host(frame).expect("host").local_token;
        tree.committing_on(
            frame,
            local,
            id,
            url,
            crate::frame_tree::CommittedOrigin {
                origin: origin.clone(),
                local: false,
            },
            protocol::sandbox::SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        let _ = tree.did_commit(frame, id, url);
        controller.did_start(id, frame, kind);
        controller.committing_origin(id, origin);
        controller.did_commit(tree, frame, id, url.into());
    }

    #[test]
    fn cross_origin_redirect_on_back_and_reload_clears_state_and_splits_siblings() {
        let mut tree = new_tree();
        let root = tree.root();
        let mut controller = NavigationController::default();
        let origin_a = url::Url::parse("https://a.test/").unwrap().origin();
        let origin_b = url::Url::parse("https://b.test/").unwrap().origin();
        let origin_c = url::Url::parse("https://c.test/").unwrap().origin();

        // Site A commits entry 0, sets manual scroll restoration and state,
        // then pushes a sibling same-document entry 1 with secret state.
        commit_origin(
            &mut controller,
            &mut tree,
            root,
            1,
            NavigationType::NewEntry,
            "https://a.test/start",
            origin_a.clone(),
        );
        controller.set_manual_scroll_restoration(&tree, root, true);
        controller.did_commit_same_document(
            &tree,
            root,
            "https://a.test/start".into(),
            true,
            Some(vec![10].into()),
        );
        controller.did_commit_same_document(
            &tree,
            root,
            "https://a.test/pushed".into(),
            false,
            Some(vec![20].into()),
        );
        assert_eq!(document(&controller, 0), 1);
        assert_eq!(document(&controller, 1), 1);

        // Navigate away to Site C (entry 2).
        commit_origin(
            &mut controller,
            &mut tree,
            root,
            2,
            NavigationType::NewEntry,
            "https://c.test/",
            origin_c,
        );

        // Starting history.go(-2) to entry 0 wraps state inside OriginBound(A):
        // HistoryEntryParams itself carries no state, and unwrapping for B yields None.
        let (wire_params, saved) =
            controller.entry_params_with_saved(&tree, root, NavigationType::HistoryIndex(0));
        assert_eq!(wire_params.state, None);
        assert!(!wire_params.manual_scroll_restoration);
        let saved = saved.expect("entry 0 has origin-bound state");
        assert!(saved.as_for_origin(&origin_b).is_none());
        assert_eq!(
            saved.as_for_origin(&origin_a).and_then(|s| s.state.clone()),
            Some(protocol::BoundedHistoryState::try_new(vec![10]).unwrap())
        );

        // Entry 0 redirects cross-origin to Site B on back traversal.
        commit_origin(
            &mut controller,
            &mut tree,
            root,
            3,
            NavigationType::HistoryIndex(0),
            "https://b.test/landed",
            origin_b.clone(),
        );
        // Entry 0's old state is cleared and its origin becomes B.
        let entry0 = controller.entry(0).expect("entry 0").root();
        assert_eq!(entry0.origin(), Some(&origin_b));
        assert_eq!(entry0.state_for(&origin_a), None);
        assert_eq!(entry0.state_for(&origin_b), None);
        assert!(!entry0.manual_scroll_restoration_for(&origin_a));
        assert!(!entry0.manual_scroll_restoration_for(&origin_b));
        // Sibling entry 1 MUST keep its old document sequence number (1), NOT
        // be rewritten to B's document (3), so forward() cannot run as
        // CommitSameDocumentNavigation inside B's renderer.
        assert_eq!(document(&controller, 0), 3);
        assert_eq!(document(&controller, 1), 1);
        assert_eq!(
            controller.frames_to_navigate(&tree, 1, |_| None),
            vec![(root, HistoryLoad::DifferentDocument)]
        );
        // Reloading Site B at entry 0 sees no state.
        let (_, reload_saved) =
            controller.entry_params_with_saved(&tree, root, NavigationType::Reload);
        assert!(reload_saved.is_none());

        // Also test direct reload redirecting cross-origin (entry 1 -> origin B).
        commit_origin(
            &mut controller,
            &mut tree,
            root,
            4,
            NavigationType::HistoryIndex(1),
            "https://a.test/pushed",
            origin_a.clone(),
        );
        assert_eq!(
            controller
                .entry(1)
                .unwrap()
                .root()
                .state_for(&origin_a)
                .cloned(),
            Some(vec![20].into())
        );
        commit_origin(
            &mut controller,
            &mut tree,
            root,
            5,
            NavigationType::Reload,
            "https://b.test/reloaded",
            origin_b.clone(),
        );
        let entry1 = controller.entry(1).expect("entry 1").root();
        assert_eq!(entry1.origin(), Some(&origin_b));
        assert_eq!(entry1.state_for(&origin_a), None);
        assert_eq!(entry1.state_for(&origin_b), None);
        assert!(!entry1.manual_scroll_restoration_for(&origin_b));

        // Reloading into a fresh opaque origin (error page / sandboxed frame)
        // also clears prior state.
        commit_origin(
            &mut controller,
            &mut tree,
            root,
            6,
            NavigationType::NewEntry,
            "https://a.test/err",
            origin_a.clone(),
        );
        controller.did_commit_same_document(
            &tree,
            root,
            "https://a.test/err".into(),
            true,
            Some(vec![30].into()),
        );
        let opaque = url::Origin::new_opaque();
        commit_origin(
            &mut controller,
            &mut tree,
            root,
            7,
            NavigationType::Reload,
            "https://a.test/err",
            opaque.clone(),
        );
        let err_entry = controller.entry(2).expect("entry 2").root();
        assert_eq!(err_entry.origin(), Some(&opaque));
        assert_eq!(err_entry.state_for(&origin_a), None);
        assert_eq!(err_entry.state_for(&opaque), None);
    }

    #[test]
    fn session_history_prunes_oldest_entries_at_50_shifts_pending_and_keeps_stable_ids() {
        let mut tree = new_tree();
        let root = tree.root();
        let origin = url::Url::parse("https://a.test/").unwrap().origin();
        let mut controller = NavigationController::default();

        for i in 1..=MAX_SESSION_HISTORY_ENTRIES {
            let nav_id = u64::try_from(i).unwrap();
            commit_origin(
                &mut controller,
                &mut tree,
                root,
                nav_id,
                NavigationType::NewEntry,
                &format!("https://a.test/p{i}"),
                origin.clone(),
            );
        }
        assert_eq!(controller.entry_count(), MAX_SESSION_HISTORY_ENTRIES);
        assert_eq!(
            controller.current_index(),
            Some(MAX_SESSION_HISTORY_ENTRIES - 1)
        );
        // `place` at capacity predicts the pruned position (49, 50), not (50, 51).
        assert_eq!(
            controller.place(NavigationType::NewEntry),
            (MAX_SESSION_HISTORY_ENTRIES - 1, MAX_SESSION_HISTORY_ENTRIES)
        );

        let id_0 = controller.entry(0).unwrap().id();
        let id_1 = controller.entry(1).unwrap().id();
        let id_10 = controller.entry(10).unwrap().id();
        assert!(id_0 < id_1 && id_1 < id_10);

        // Two pending history traversals: one to entry 0 (will be evicted), one to entry 10 (will shift to 9).
        controller.did_start(1000, root, NavigationType::HistoryIndex(0));
        controller.did_start(1001, root, NavigationType::HistoryIndex(10));

        // Same-document push at 50 entries prunes entry 0, shifts pending, and sweeps entry 0's item.
        let evicted = controller.did_commit_same_document_with_blobs(
            &tree,
            root,
            "https://a.test/p50#pushed".into(),
            false,
            None,
            None,
        );
        assert_eq!(evicted, 1);
        assert_eq!(controller.entry_count(), MAX_SESSION_HISTORY_ENTRIES);
        assert_eq!(
            controller.current_index(),
            Some(MAX_SESSION_HISTORY_ENTRIES - 1)
        );
        assert_eq!(controller.entry(0).unwrap().id(), id_1);
        assert_eq!(controller.entry(0).unwrap().url(), "https://a.test/p2");
        assert_eq!(controller.entry(9).unwrap().id(), id_10);
        assert_eq!(controller.items.len(), MAX_SESSION_HISTORY_ENTRIES);

        // Pending traversal to evicted index 0 was cancelled; pending traversal to index 10 shifted to 9.
        assert_eq!(controller.commit_place(1000), None);
        assert_eq!(controller.did_fail_same_document(1000), None);
        assert_eq!(
            controller.commit_place(1001),
            Some((9, u32::try_from(MAX_SESSION_HISTORY_ENTRIES).unwrap()))
        );
        assert_eq!(controller.did_fail_same_document(1001), Some((root, 9)));
    }

    #[test]
    fn tab_history_state_budget_evicts_farthest_first_and_protects_current() {
        let mut tree = new_tree();
        let root = tree.root();
        let origin = url::Url::parse("https://a.test/").unwrap().origin();
        let mut controller = NavigationController::default();

        commit_origin(
            &mut controller,
            &mut tree,
            root,
            1,
            NavigationType::NewEntry,
            "https://a.test/0",
            origin.clone(),
        );

        let chunk = protocol::MAX_HISTORY_STATE_BYTES; // 16 MiB
        let mk_state = |tag: u8, len: usize| {
            let mut buf = vec![tag; len];
            if let Some(first) = buf.first_mut() {
                *first = tag;
            }
            Some(protocol::BoundedHistoryState::try_new(buf).unwrap())
        };

        // 4 entries * 16 MiB = exactly 64 MiB (MAX_TAB_HISTORY_STATE_BYTES): none evicted.
        controller.did_commit_same_document_with_blobs(
            &tree,
            root,
            "https://a.test/0".into(),
            true,
            mk_state(0, chunk),
            None,
        );
        for i in 1u8..=3 {
            controller.did_commit_same_document_with_blobs(
                &tree,
                root,
                format!("https://a.test/{i}"),
                false,
                mk_state(i, chunk),
                None,
            );
        }
        for i in 0..4 {
            assert!(
                controller
                    .entry(i)
                    .unwrap()
                    .root()
                    .state_for(&origin)
                    .is_some(),
                "entry {i} must remain within exact 64 MiB budget"
            );
        }

        // Adding a 5th entry with 1 byte pushes total to 64 MiB + 1 -> evicts entry 0 (farthest/oldest).
        controller.did_commit_same_document_with_blobs(
            &tree,
            root,
            "https://a.test/4".into(),
            false,
            mk_state(4, 1),
            None,
        );
        assert_eq!(controller.entry(0).unwrap().root().state_for(&origin), None);
        for i in 1..=4 {
            assert!(
                controller
                    .entry(i)
                    .unwrap()
                    .root()
                    .state_for(&origin)
                    .is_some(),
                "entry {i} must stay after evicting entry 0"
            );
        }

        // Navigate back to middle (index 2, entries 0..=4) and test tie-breaking + current protection:
        // entries 0 and 4 are both distance 2 from current=2 -> oldest (0) evicted before 4,
        // and current (2) is never evicted even if its own state is large.
        controller.did_commit_same_document_with_blobs(
            &tree,
            root,
            "https://a.test/4".into(),
            true,
            mk_state(4, chunk),
            None,
        );
        // Entry 1 (16 MiB), 2 (16 MiB), 3 (16 MiB), 4 (16 MiB) = 64 MiB; go back to entry 2.
        controller.go_to_entry_in_place(2);
        // Give entry 0 some state via enforce_state_budget_to with a tight limit:
        // distances from current=2: 0 (dist 2), 4 (dist 2), 1 (dist 1), 3 (dist 1).
        // Put 10 bytes on entry 0, then enforce limit = 32 MiB:
        // 0 (10 B) + 1 (16 MiB) + 2 (16 MiB) + 3 (16 MiB) + 4 (16 MiB) = 64 MiB + 10 B.
        // Eviction order: 0 (dist 2, oldest) -> 4 (dist 2, newer) -> 1 (dist 1, oldest) -> total 32 MiB <= 32 MiB!
        // Entries 2 (current) and 3 remain!
        let item0 = controller.entry(0).unwrap().root().item;
        controller.items.get_mut(&item0).unwrap().saved =
            build_saved_history(Some(origin.clone()), mk_state(9, 10), None, false, None);
        controller.enforce_state_budget_to(2 * chunk);
        assert_eq!(controller.entry(0).unwrap().root().state_for(&origin), None);
        assert_eq!(controller.entry(4).unwrap().root().state_for(&origin), None);
        assert_eq!(controller.entry(1).unwrap().root().state_for(&origin), None);
        assert!(
            controller
                .entry(2)
                .unwrap()
                .root()
                .state_for(&origin)
                .is_some()
        );
        assert!(
            controller
                .entry(3)
                .unwrap()
                .root()
                .state_for(&origin)
                .is_some()
        );

        // Even with limit = 0, current entry (2) is never evicted.
        controller.enforce_state_budget_to(0);
        assert_eq!(controller.entry(3).unwrap().root().state_for(&origin), None);
        assert!(
            controller
                .entry(2)
                .unwrap()
                .root()
                .state_for(&origin)
                .is_some()
        );
    }

    #[test]
    fn did_commit_history_same_document_rejects_wrong_frame_without_consuming_pending() {
        let mut tree = new_tree();
        let root = tree.root();
        let child = tree
            .add_child(
                MAIN_LOCAL,
                local(1),
                "sub",
                false,
                protocol::sandbox::SandboxFlags::NONE,
            )
            .expect("child added");
        let mut controller = NavigationController::default();

        controller.did_start(1, root, NavigationType::NewEntry);
        controller.did_commit(&tree, root, 1, "https://a.test/one".into());
        controller.did_commit_same_document(&tree, root, "https://a.test/two".into(), false, None);
        assert_eq!(controller.current_index(), Some(1));

        // Pending same-document history traversal back to entry 0 belongs to `root`.
        controller.did_start(9, root, NavigationType::HistoryIndex(0));

        // A spoofed commit from `child` naming `root`'s `navigation_id` must NOT
        // consume `pending`, advance `current`, or overwrite entry 0's URL.
        controller.did_commit_history_same_document(
            &tree,
            child,
            9,
            "https://evil.test/spoof".into(),
        );
        assert_eq!(controller.current_index(), Some(1));
        assert_eq!(
            controller
                .item_at(&tree, root, 0)
                .map(|item| item.url.as_str()),
            Some("https://a.test/one")
        );

        // The real `root` frame can still commit its pending traversal afterwards.
        controller.did_commit_history_same_document(
            &tree,
            root,
            9,
            "https://a.test/one#restored".into(),
        );
        assert_eq!(controller.current_index(), Some(0));
        assert_eq!(
            controller
                .item_at(&tree, root, 0)
                .map(|item| item.url.as_str()),
            Some("https://a.test/one#restored")
        );
    }

    #[test]
    fn scroll_offset_persists_survives_state_budget_eviction_and_isolates_origins() {
        let mut tree = new_tree();
        let root = tree.root();
        let origin_a = url::Url::parse("https://a.test/").unwrap().origin();
        let origin_b = url::Url::parse("https://b.test/").unwrap().origin();
        let mut controller = NavigationController::default();

        commit_origin(
            &mut controller,
            &mut tree,
            root,
            1,
            NavigationType::NewEntry,
            "https://a.test/one",
            origin_a.clone(),
        );

        // Persist scroll offset on entry 0 and verify Reload & BackForward see it.
        let pos0 = gfx::PointF::new(12.0, 340.0);
        controller.update_state(&tree, root, false, Some(pos0));
        assert_eq!(
            controller
                .entry_params(&tree, root, NavigationType::Reload)
                .scroll_offset,
            Some(pos0)
        );
        assert_eq!(
            controller
                .entry_params(&tree, root, NavigationType::HistoryIndex(0))
                .scroll_offset,
            Some(pos0)
        );
        // Fresh navigations never carry a previous entry's scroll offset.
        assert_eq!(
            controller
                .entry_params(&tree, root, NavigationType::NewEntry)
                .scroll_offset,
            None
        );

        // Changing scrollRestoration with scroll_offset=None preserves stored offset.
        controller.update_state(&tree, root, true, None);
        assert!(
            controller
                .entry(0)
                .unwrap()
                .root()
                .manual_scroll_restoration_for(&origin_a)
        );
        assert_eq!(
            controller
                .entry(0)
                .unwrap()
                .root()
                .scroll_offset_for(&origin_a),
            Some(pos0)
        );

        // replaceState preserves both manual_scroll_restoration and scroll_offset.
        let big = Some(protocol::BoundedHistoryState::try_new(vec![b'x'; 2048]).unwrap());
        controller.did_commit_same_document_with_blobs(
            &tree,
            root,
            "https://a.test/one#r".into(),
            true,
            big.clone(),
            None,
        );
        assert!(
            controller
                .entry(0)
                .unwrap()
                .root()
                .manual_scroll_restoration_for(&origin_a)
        );
        assert_eq!(
            controller
                .entry(0)
                .unwrap()
                .root()
                .scroll_offset_for(&origin_a),
            Some(pos0)
        );

        // pushState keeps entry 0's scroll_offset and starts entry 1 with scroll_offset=None.
        controller.did_commit_same_document_with_blobs(
            &tree,
            root,
            "https://a.test/one#2".into(),
            false,
            big,
            None,
        );
        assert_eq!(
            controller
                .entry(0)
                .unwrap()
                .root()
                .scroll_offset_for(&origin_a),
            Some(pos0)
        );
        assert!(
            controller
                .entry(1)
                .unwrap()
                .root()
                .manual_scroll_restoration_for(&origin_a)
        );
        assert_eq!(
            controller
                .entry(1)
                .unwrap()
                .root()
                .scroll_offset_for(&origin_a),
            None
        );

        // 64 MiB state budget eviction clears entry 0's bulky `state` while
        // preserving its `manual_scroll_restoration` and `scroll_offset`.
        controller.enforce_state_budget_to(0);
        assert_eq!(
            controller.entry(0).unwrap().root().state_for(&origin_a),
            None
        );
        assert!(
            controller
                .entry(0)
                .unwrap()
                .root()
                .manual_scroll_restoration_for(&origin_a)
        );
        assert_eq!(
            controller
                .entry(0)
                .unwrap()
                .root()
                .scroll_offset_for(&origin_a),
            Some(pos0)
        );

        // Cross-origin unwrapping sees neither state nor scroll_offset.
        let (wire, bound) =
            controller.entry_params_with_saved(&tree, root, NavigationType::HistoryIndex(0));
        assert_eq!(wire.scroll_offset, None);
        assert!(
            bound
                .clone()
                .and_then(|b| b.into_for_origin(&origin_b))
                .is_none()
        );
        assert_eq!(
            bound
                .and_then(|b| b.into_for_origin(&origin_a))
                .unwrap()
                .scroll_offset,
            Some(pos0)
        );

        // Cross-origin reuse on BackForward wipes origin-bound saved metadata.
        commit_origin(
            &mut controller,
            &mut tree,
            root,
            2,
            NavigationType::HistoryIndex(0),
            "https://b.test/redirected",
            origin_b.clone(),
        );
        assert_eq!(
            controller
                .entry(0)
                .unwrap()
                .root()
                .scroll_offset_for(&origin_a),
            None
        );
        assert_eq!(
            controller
                .entry(0)
                .unwrap()
                .root()
                .scroll_offset_for(&origin_b),
            None
        );
    }
}
