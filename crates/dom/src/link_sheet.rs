//! The sheets of `<link>`s as their host fetches them (Blink's
//! `LinkStyle`'s resource, and `StyleEngine`'s pending sheets): which
//! `<link>`s asked already, the requests the host sent by number, and
//! what each blocks while it loads: its document's rendering (one not
//! alternate and not in a shadow tree), its document's parser's scripts
//! (one the parser made, of media that matched as it started: HTML's "a
//! style sheet that is blocking scripts"), and its document's `load`
//! (`Cx::add_load_request`). The `<link>`s whose sheets load are kept, in
//! their document's list, till their responses come: each gets its
//! `load` or `error` then, though script let go of it. One whose `<link>`
//! is taken out of its document or made no stylesheet by the end of the
//! task, or whose document is gone, is wanted no more: its host cancels
//! it, and it blocks nothing and fires nothing (Blink's `LinkStyle`
//! letting go of its resource, whose loader cancels with no client left).

use elise::{Gc, HeapVector};

use crate::{ALREADY_STARTED, Cx, Dom, NON_BLOCKING, NodeId, NodeRef};

/// A `<link>`'s: its sheet was asked for in its document (the bit a
/// script's "already started" takes: a `<link>` is no script). Its
/// adoption into another document asks again there.
const SHEET_REQUESTED: u32 = ALREADY_STARTED;

/// A `<link>`'s: HTML's "explicitly enabled" flag (Blink's
/// `HTMLLinkElement::explicitly_enabled_`), set when `link.disabled = false`
/// is assigned so an `alternate stylesheet` applies regardless of the
/// preferred stylesheet set. Reuses `NON_BLOCKING` (`INTEGRATION_POINT`),
/// which `<link>` otherwise never uses.
const LINK_EXPLICITLY_ENABLED: u32 = NON_BLOCKING;

/// A `<link>`'s sheet whose request the host sent (`Cx::sheet_sent`):
/// its element, its document, the URL asked for, and whether it blocks its
/// document's rendering and its parser's scripts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentSheet {
    pub link: NodeId,
    pub document: NodeId,
    pub url: String,
    pub blocks_render: bool,
    pub blocks_scripts: bool,
    /// What its document's policies were asked of besides its URL (its
    /// `<link>`'s nonce), asked again at each redirect.
    pub metadata: site::csp::FetchMetadata,
    /// Snapshotted Subresource Integrity metadata (`<link integrity>`):
    /// verified once the body arrives.
    pub integrity: String,
}

impl Dom {
    /// The `<link>`'s sheet whose request is `request_id`, if one is.
    pub fn sent_sheet(&self, request_id: u64) -> Option<SentSheet> {
        self.changes.sent_sheets.borrow().get(&request_id).cloned()
    }

    /// How many of the `<link>`s' requests sent are `document`'s.
    pub fn sent_sheets_of(&self, document: NodeId) -> usize {
        self.changes
            .sent_sheets
            .borrow()
            .values()
            .filter(|sent| sent.document == document)
            .count()
    }

    /// Whether a `<link>`'s sheet that blocks `document`'s rendering is
    /// loading (Blink's `StyleEngine::HaveRenderBlockingStylesheetsLoaded`).
    pub fn sheets_block_render(&self, document: NodeId) -> bool {
        self.changes
            .sent_sheets
            .borrow()
            .values()
            .any(|sent| sent.document == document && sent.blocks_render)
    }

    /// Whether a `<link>`'s sheet that blocks `document`'s parser's scripts
    /// was asked for and is loading: though script may have taken its
    /// `<link>` away meanwhile (`Cx::sheets_block_scripts`).
    pub fn sheets_pending_for_scripts(&self, document: NodeId) -> bool {
        self.changes
            .sent_sheets
            .borrow()
            .values()
            .any(|sent| sent.document == document && sent.blocks_scripts)
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// Whether `link`'s sheet was asked for in its document.
    pub fn sheet_requested(&self, link: NodeRef<'gc>) -> bool {
        self.is_external_stylesheet_owner(link) && self.flag(link, SHEET_REQUESTED)
    }

    /// `link`'s sheet asked for in its document: asked for once, whether or
    /// not a request went (an `href` that doesn't parse sends none).
    pub fn set_sheet_requested(&self, link: NodeRef<'gc>) {
        if self.is_external_stylesheet_owner(link) {
            self.set_flag(link, SHEET_REQUESTED, true);
        }
    }

    /// Resets the sheet-requested flag (e.g. when a `<?xml-stylesheet?>` PI's
    /// data is mutated by script).
    pub(crate) fn clear_sheet_requested(&self, node: NodeRef<'gc>) {
        self.set_flag(node, SHEET_REQUESTED, false);
    }

    /// Whether `link` was explicitly enabled via `link.disabled = false`
    /// (HTML's "explicitly enabled" flag on `<link>`).
    pub fn link_explicitly_enabled(&self, link: NodeRef<'gc>) -> bool {
        self.is_link_element(link) && self.flag(link, LINK_EXPLICITLY_ENABLED)
    }

    /// Sets HTML's "explicitly enabled" flag on `<link>`, invalidating its
    /// tree scope's collected sheets when the flag changes while connected.
    pub fn set_link_explicitly_enabled(&self, link: NodeRef<'gc>, enabled: bool) {
        if !self.is_link_element(link) {
            return;
        }
        let was = self.flag(link, LINK_EXPLICITLY_ENABLED);
        self.set_flag(link, LINK_EXPLICITLY_ENABLED, enabled);
        if was != enabled && self.is_connected(link) {
            self.owner_sheet_changed(link);
        }
    }

    /// `node`, adopted into another document: a `<link>`'s or
    /// `<?xml-stylesheet?>`'s sheet is asked for there anew.
    pub(crate) fn link_adopted(&self, node: NodeRef<'gc>) {
        if self.flag(node, SHEET_REQUESTED) && self.is_external_stylesheet_owner(node) {
            self.set_flag(node, SHEET_REQUESTED, false);
        }
    }

    /// The host sent `sent`'s request as `request_id`, for `link` of
    /// `document`: kept till its response comes, which `document`'s `load`
    /// waits for.
    pub fn sheet_sent(&self, link: NodeRef<'gc>, request_id: u64, sent: SentSheet) {
        let Some(document) = self.node_by_id(sent.document) else {
            return;
        };
        let data = self.ensure_document_data(document);
        let list = match data.pending_sheet_links.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::new(self.gc, 1);
                data.pending_sheet_links.set(self.gc, Some(list));
                list
            }
        };
        list.push(self.gc, link);
        self.add_load_request(document, request_id);
        self.changes
            .sent_sheets
            .borrow_mut()
            .insert(request_id, sent);
    }

    /// The `<link>`'s sheet whose request is `request_id`, its response
    /// come: no longer kept, and its document's `load` no longer waits
    /// for it. Its `<link>` too, unless it is gone.
    pub fn take_sent_sheet(&self, request_id: u64) -> Option<(SentSheet, Option<NodeRef<'gc>>)> {
        let sent = self.changes.sent_sheets.borrow_mut().remove(&request_id)?;
        let link = self.node_by_id(sent.link);
        if let Some(document) = self.node_by_id(sent.document) {
            self.remove_load_request(document, request_id);
            if let Some(list) = self
                .document_data(document)
                .and_then(|data| data.pending_sheet_links.get(self.gc))
                && let Some(link) = link
                && let Some(at) = (0..list.len()).find(|&at| {
                    list.get(self.gc, at)
                        .is_some_and(|kept| Gc::ptr_eq(kept, link))
                })
            {
                list.remove(self.gc, at);
            }
        }
        Some((sent, link))
    }

    /// The `<link>`s' sheets loading that no one wants any more: of a
    /// document gone or discarded, or whose `<link>` is gone, out of that
    /// document, or no stylesheet now. Each that `ours` says is its
    /// caller's is taken as its response would be (`take_sent_sheet`: its
    /// document's `load` and parser's scripts wait for it no more), no
    /// event fired, and its `<link>` asks again if it is put back. Every
    /// sheet loading is looked at: a page has few at a time. And whether
    /// one taken blocked scripts.
    pub(crate) fn take_unwanted_sheets(
        &self,
        mut ours: impl FnMut(u64) -> bool,
    ) -> (Vec<u64>, bool) {
        let sent: Vec<(u64, SentSheet)> = self
            .changes
            .sent_sheets
            .borrow()
            .iter()
            .map(|(&request_id, sent)| (request_id, sent.clone()))
            .collect();
        let mut taken = Vec::new();
        let mut blocked_scripts = false;
        for (request_id, sent) in sent {
            if self.sheet_wanted(&sent) || !ours(request_id) {
                continue;
            }
            if let Some((_, Some(link))) = self.take_sent_sheet(request_id) {
                self.set_flag(link, SHEET_REQUESTED, false);
            }
            blocked_scripts |= sent.blocks_scripts;
            taken.push(request_id);
        }
        (taken, blocked_scripts)
    }

    /// Whether `sent`'s `<link>` still wants its sheet: its document is
    /// there and not discarded, and it is a stylesheet `<link>` in it.
    fn sheet_wanted(&self, sent: &SentSheet) -> bool {
        let Some(document) = self
            .node_by_id(sent.document)
            .filter(|&document| !self.is_discarded(document))
        else {
            return false;
        };
        self.node_by_id(sent.link).is_some_and(|link| {
            self.is_connected(link)
                && Gc::ptr_eq(self.document_of(link), document)
                && self.stylesheet_link_href(link).is_some()
        })
    }

    /// Whether a `<link>`'s sheet that blocks `document`'s rendering is
    /// loading (`Dom::sheets_block_render`, in an operation).
    pub fn render_blocking_sheet_loading(&self, document: NodeRef<'gc>) -> bool {
        let id = self.node_id(document);
        self.changes
            .sent_sheets
            .borrow()
            .values()
            .any(|sent| sent.document == id && sent.blocks_render)
    }

    /// Whether a `<link>`'s sheet that blocks `document`'s parser's scripts
    /// is loading (HTML's "has a style sheet that is blocking scripts"): one
    /// stops blocking them once script took its `<link>` away from the
    /// document or made it no stylesheet, though it still loads (Blink's
    /// `StyleEngine::RemovePendingBlockingSheet`, as the link goes).
    pub fn sheets_block_scripts(&self, document: NodeRef<'gc>) -> bool {
        let id = self.node_id(document);
        let links: Vec<NodeId> = self
            .changes
            .sent_sheets
            .borrow()
            .values()
            .filter(|sent| sent.document == id && sent.blocks_scripts)
            .map(|sent| sent.link)
            .collect();
        links.into_iter().any(|link| {
            self.node_by_id(link).is_some_and(|link| {
                self.is_connected(link)
                    && self.containing_shadow_root(link).is_none()
                    && self.node_id(self.document_of(link)) == id
                    && self.stylesheet_link_href(link).is_some()
            })
        })
    }
}
