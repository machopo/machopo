//! The sheets of `<link>`s, and those that elements' sheets import
//! (`@import`), as their host fetches them (Blink's `LinkStyle`'s and
//! `StyleRuleImport`'s resources, and `StyleEngine`'s pending sheets):
//! which elements may have one to ask for (`Cx::take_sheets_to_load`), the
//! requests the host sent by number, and what each blocks while it loads:
//! its document's parser's scripts (one of an element that the parser made,
//! of media that matched as it started, not alternate and not in a shadow
//! tree: HTML's "a style sheet that is blocking scripts"), its document's
//! rendering (one of those, asked for while the parser is at work: script's
//! hold no frame, nor do any once the page is parsed, or what is on screen
//! would stop till they came), and its document's `load`
//! (`Cx::add_load_request`). An `@import`'s blocks what the sheet it is in
//! did, or, if script puts it in, what one of its element, its owner here,
//! would. The owners whose sheets load are kept, in their document's list,
//! till their responses come: each gets its `load` or `error` then, though
//! script let go of it, or once all that its sheet imports has come. One
//! whose owner is taken out of its document or made no stylesheet by the
//! end of the task, whose `@import` is gone, or whose document is, is
//! wanted no more: its host cancels it, and it blocks nothing and fires
//! nothing (Blink's `LinkStyle` letting go of its resource, whose loader
//! cancels with no client left).

use std::sync::Arc;

use elise::{Gc, HeapVector, Member};

use crate::names::{self, NameId};
use crate::{
    ALREADY_STARTED, Cx, Dom, NON_BLOCKING, Node, NodeId, NodeRef, PARSER_INSERTED, QualifiedName,
};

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

/// A `<link>`'s sheet, or an `@import`'s, whose request the host sent
/// (`Cx::sheet_sent`): the element whose sheet it is or is imported by, its
/// document, the URL asked for, and whether it blocks its document's
/// rendering and its parser's scripts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentSheet {
    pub owner: NodeId,
    /// The `@import` it is of; none for the `<link>`'s own.
    pub import: Option<SentImport>,
    pub document: NodeId,
    pub url: String,
    pub blocks_render: bool,
    pub blocks_scripts: bool,
    /// What its document's policies were asked of besides its URL (a
    /// `<link>`'s nonce), asked again at each redirect.
    pub metadata: site::csp::FetchMetadata,
    /// Snapshotted Subresource Integrity metadata (`<link integrity>`):
    /// verified once the body arrives.
    pub integrity: String,
}

/// The `@import` a sheet was asked for by: which it is, and the name of the
/// encoding of the sheet it is in, if that is told, which is its sheet's if
/// that declares none.
#[derive(Clone)]
pub struct SentImport {
    pub prelude: Arc<css::ImportPrelude>,
    pub charset: Option<&'static str>,
}

/// Which `@import` it is counts, not what it says: two may say the same.
impl PartialEq for SentImport {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.prelude, &other.prelude) && self.charset == other.charset
    }
}

impl Eq for SentImport {}

impl std::fmt::Debug for SentImport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SentImport")
            .field("href", &self.prelude.href)
            .field("charset", &self.charset)
            .finish()
    }
}

/// An element or a processing instruction that may have a sheet to ask for
/// (`Cx::take_sheets_to_load`), and whether that blocks its document's
/// rendering, if its media match and it is in the document's own tree.
#[derive(Clone, Copy)]
pub struct SheetOwner<'gc> {
    pub node: NodeRef<'gc>,
    pub blocks_render: bool,
}

impl Dom {
    /// The sheet whose request is `request_id`, if one is.
    pub fn sent_sheet(&self, request_id: u64) -> Option<SentSheet> {
        self.changes.sent_sheets.borrow().get(&request_id).cloned()
    }

    /// How many of the sheets' requests sent are `document`'s.
    pub fn sent_sheets_of(&self, document: NodeId) -> usize {
        self.changes
            .sent_sheets
            .borrow()
            .values()
            .filter(|sent| sent.document == document)
            .count()
    }

    /// Whether a sheet that blocks `document`'s rendering is loading
    /// (Blink's `StyleEngine::HaveRenderBlockingStylesheetsLoaded`).
    pub fn sheets_block_render(&self, document: NodeId) -> bool {
        self.changes
            .sent_sheets
            .borrow()
            .values()
            .any(|sent| sent.document == document && sent.blocks_render)
    }

    /// Whether a sheet that blocks `document`'s parser's scripts was asked
    /// for and is loading: though script may have taken its owner away
    /// meanwhile (`Cx::sheets_block_scripts`).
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

    /// `owner`, connected, may have a sheet to ask for now, its own or one
    /// its sheet imports: listed for its document's host, which looks once
    /// the task is over, or before the parser runs a script
    /// (`take_sheets_to_load`). Not found by style's marks instead: script
    /// that has the page laid out in the same task has style take those. A
    /// document no window shows loads no sheets.
    ///
    /// Whether that blocks rendering is settled here, as the parser may be
    /// done by the time it is asked for: that of an element the parser made
    /// does, while it is at work. (Blink's
    /// `ComputePendingSheetTypeAndRenderBlockingBehavior` and
    /// `RenderBlockingResourceManager::AddPendingStylesheet`, by which those
    /// before the `<body>` do, and the parser waits for those after it. Ours
    /// doesn't, so they block rendering too: what follows them would be
    /// drawn without them.)
    pub(crate) fn sheet_may_load(&self, owner: NodeRef<'gc>) {
        if self.is_external_stylesheet_owner(owner) && self.stylesheet_link_href(owner).is_none() {
            // No sheet of it: what makes it one lists it.
            return;
        }
        let document = self.document_of(owner);
        if self.window_of(document).is_none() {
            return;
        }
        let data = self.ensure_document_data(document);
        if self.flag(owner, PARSER_INSERTED)
            && self.load_progress(document) == crate::LoadProgress::Loading
        {
            self.list_sheet_owner(&data.render_blocking_owners, owner);
        }
        self.list_sheet_owner(&data.sheets_to_load, owner);
    }

    /// A sheet of `owner` that blocked its document's rendering came, and
    /// what it imports, if anything, was listed (`set_link_sheet`,
    /// `import_came`): that blocks it too, though the parser may be done by
    /// now.
    pub fn imports_block_render(&self, owner: NodeRef<'gc>) {
        let data = self.ensure_document_data(self.document_of(owner));
        let listed = data.sheets_to_load.get(self.gc).is_some_and(|list| {
            (0..list.len()).any(|index| {
                list.get(self.gc, index)
                    .is_some_and(|listed| Gc::ptr_eq(listed, owner))
            })
        });
        if listed {
            self.list_sheet_owner(&data.render_blocking_owners, owner);
        }
    }

    /// `owner` added to `list`, one of its document's, made at its first.
    fn list_sheet_owner(&self, list: &Member<HeapVector<Node>>, owner: NodeRef<'gc>) {
        let list = match list.get(self.gc) {
            Some(list) => list,
            None => {
                let made = HeapVector::new(self.gc, 1);
                list.set(self.gc, Some(made));
                made
            }
        };
        // Often listed again and again in a row: a `<style>` whose text
        // script puts in piece by piece.
        let last = list.len().checked_sub(1);
        if last
            .and_then(|last| list.get(self.gc, last))
            .is_some_and(|last| Gc::ptr_eq(last, owner))
        {
            return;
        }
        list.push(self.gc, owner);
    }

    /// Whether any is listed (`take_sheets_to_load`).
    pub fn has_sheets_to_load(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .and_then(|data| data.sheets_to_load.get(self.gc))
            .is_some_and(|list| !list.is_empty())
    }

    /// The elements and processing instructions in `document` that may have
    /// a sheet to ask for since this was last asked, each once, in the
    /// order they came or changed.
    pub fn take_sheets_to_load(&self, document: NodeRef<'gc>) -> Vec<SheetOwner<'gc>> {
        let Some((data, list)) = self
            .document_data(document)
            .and_then(|data| Some((data, data.sheets_to_load.get(self.gc)?)))
            .filter(|(_, list)| !list.is_empty())
        else {
            return Vec::new();
        };
        let mut blocking = std::collections::HashSet::new();
        if let Some(list) = data.render_blocking_owners.get(self.gc) {
            blocking.extend(
                (0..list.len())
                    .filter_map(|index| list.get(self.gc, index))
                    .map(|owner| self.node_id(owner)),
            );
            list.clear(self.gc);
        }
        let mut seen = std::collections::HashSet::new();
        let owners = (0..list.len())
            .filter_map(|index| list.get(self.gc, index))
            .filter(|&owner| {
                self.is_connected(owner)
                    && Gc::ptr_eq(self.document_of(owner), document)
                    && seen.insert(self.node_id(owner))
            })
            .map(|node| SheetOwner {
                node,
                blocks_render: blocking.contains(&self.node_id(node)),
            })
            .collect();
        list.clear(self.gc);
        owners
    }

    /// The `@import`s of `owner`'s sheet, at any depth, to ask for now:
    /// those whose sheets are still to come and weren't asked for. What is
    /// never to be fetched is settled here instead: one whose sheet is
    /// itself among those it is in, or too deep, has none; one whose URL
    /// doesn't parse failed. A `<style>` whose text turns out to have none
    /// has loaded.
    pub fn take_imports_to_load(&self, owner: NodeRef<'gc>) -> Vec<css::PendingImport> {
        if self.style_waits_with_no_import(owner) {
            self.style_imports_nothing(owner);
            return Vec::new();
        }
        let Some(sheet) = self.owner_sheet(owner) else {
            return Vec::new();
        };
        let asked = self
            .style_sheet_href(sheet)
            .and_then(|href| url::Url::parse(href).ok());
        let mut imports = self.style_sheet_contents(sheet).pending_imports(asked);
        if imports.is_empty() {
            if self.is_style_element(owner) {
                self.style_imports_nothing(owner);
            }
            return imports;
        }
        self.set_imports_loading(owner, true);
        let id = self.node_id(owner);
        let sent: std::collections::HashSet<*const css::ImportPrelude> = self
            .changes
            .sent_sheets
            .borrow()
            .values()
            .filter(|sent| sent.owner == id)
            .filter_map(|sent| Some(Arc::as_ptr(&sent.import.as_ref()?.prelude)))
            .collect();
        imports.retain(|import| {
            let settled = if import.skipped {
                css::ImportedSheet::Skipped
            } else if import.url.is_none() {
                self.note_load_failed(self.document_of(owner), import.prelude.href.to_string());
                css::ImportedSheet::failed()
            } else {
                return !sent.contains(&Arc::as_ptr(&import.prelude));
            };
            self.set_imported_sheet(sheet, &import.prelude, &settled);
            false
        });
        imports
    }

    /// `style`, a `<style>` listed as it might import something, has nothing
    /// to load: it has loaded, if it is its text that was to be looked at,
    /// not an `@import` that script put in and took out again.
    fn style_imports_nothing(&self, style: NodeRef<'gc>) {
        if self
            .existing_element_data(style)
            .is_some_and(|data| data.imports_loading.replace(false))
        {
            self.style_loaded(style);
        }
    }

    /// The sheet of the `@import` of `prelude`, one of those `owner`'s sheet
    /// has at any depth, is `imported` now, if it is still there; what that
    /// imports is to be asked for.
    pub fn import_came(
        &self,
        owner: NodeRef<'gc>,
        prelude: &Arc<css::ImportPrelude>,
        imported: &css::ImportedSheet,
    ) {
        let Some(sheet) = self.owner_sheet(owner) else {
            return;
        };
        if self.set_imported_sheet(sheet, prelude, imported)
            && let css::ImportedSheet::Loaded(contents) = imported
            && contents.has_pending_imports()
        {
            self.sheet_may_load(owner);
        }
    }

    /// `owner`, whose sheet has `@import`s to load, or may, fires its event
    /// once they have, or (not `loading`) doesn't.
    pub(crate) fn set_imports_loading(&self, owner: NodeRef<'gc>, loading: bool) {
        // A processing instruction has no events.
        if self.kind(owner) != crate::NodeKind::Element {
            return;
        }
        if loading {
            self.element_data(owner).imports_loading.set(true);
        } else if let Some(data) = self.existing_element_data(owner) {
            data.imports_loading.set(false);
        }
    }

    /// The event `owner` is to get if all that its sheet imports has come,
    /// or won't, since it was last asked: `load`, or `error` if any of it
    /// failed. None while some is to come, and of an SVG `<style>`'s only
    /// `error` (as in Blink).
    pub fn take_imports_event(&self, owner: NodeRef<'gc>) -> Option<NameId> {
        if !self
            .existing_element_data(owner)
            .is_some_and(|data| data.imports_loading.get())
        {
            return None;
        }
        let sheet = self.owner_sheet(owner)?;
        let contents = self.style_sheet_contents(sheet);
        if contents.has_pending_imports() {
            return None;
        }
        self.set_imports_loading(owner, false);
        if contents.import_failed() {
            return Some(names::event::ERROR);
        }
        let svg = self.is_style_element(owner)
            && self.qualified_name(owner) != Some(QualifiedName::html(names::local::STYLE));
        (!svg).then_some(names::event::LOAD)
    }

    /// `take_imports_event`'s event queued at `owner`, unless a response to
    /// one of its sheets' requests is being handled, which fires it then
    /// and there (`set_answered_sheet`).
    pub fn queue_imports_event(&self, owner: NodeRef<'gc>) {
        if self.changes.answered_sheet.get() == Some(self.node_id(owner)) {
            return;
        }
        if let Some(event) = self.take_imports_event(owner) {
            self.queue_element_task(owner, event);
        }
    }

    /// A response to a request of a sheet of `owner` is being handled (none:
    /// it was).
    pub fn set_answered_sheet(&self, owner: Option<NodeId>) {
        self.changes.answered_sheet.set(owner);
    }

    /// The host sent `sent`'s request as `request_id`, for `owner` of its
    /// document: kept till its response comes, which the document's `load`
    /// waits for.
    pub fn sheet_sent(&self, owner: NodeRef<'gc>, request_id: u64, sent: SentSheet) {
        let Some(document) = self.node_by_id(sent.document) else {
            return;
        };
        let data = self.ensure_document_data(document);
        let list = match data.pending_sheet_owners.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::new(self.gc, 1);
                data.pending_sheet_owners.set(self.gc, Some(list));
                list
            }
        };
        list.push(self.gc, owner);
        self.add_load_request(document, request_id);
        self.changes
            .sent_sheets
            .borrow_mut()
            .insert(request_id, sent);
    }

    /// The sheet whose request is `request_id`, its response come: no
    /// longer kept, and its document's `load` no longer waits for it. Its
    /// owner too, unless it is gone.
    pub fn take_sent_sheet(&self, request_id: u64) -> Option<(SentSheet, Option<NodeRef<'gc>>)> {
        let sent = self.changes.sent_sheets.borrow_mut().remove(&request_id)?;
        let owner = self.node_by_id(sent.owner);
        if let Some(document) = self.node_by_id(sent.document) {
            self.remove_load_request(document, request_id);
            if let Some(list) = self
                .document_data(document)
                .and_then(|data| data.pending_sheet_owners.get(self.gc))
                && let Some(owner) = owner
                && let Some(at) = (0..list.len()).find(|&at| {
                    list.get(self.gc, at)
                        .is_some_and(|kept| Gc::ptr_eq(kept, owner))
                })
            {
                list.remove(self.gc, at);
            }
        }
        Some((sent, owner))
    }

    /// The sheets loading that no one wants any more (`sheet_wanted`). Each
    /// that `ours` says is its caller's is taken as its response would be
    /// (`take_sent_sheet`: its document's `load` and parser's scripts wait
    /// for it no more), no event fired, and its owner asks again if it is
    /// put back. An element still there whose sheet waits for no `@import`
    /// now, the last that did gone, has its event queued. Every sheet
    /// loading is looked at: a page has few at a time. And whether one taken
    /// blocked scripts.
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
            if let Some((sent, Some(owner))) = self.take_sent_sheet(request_id) {
                if sent.import.is_none() {
                    self.set_flag(owner, SHEET_REQUESTED, false);
                } else {
                    self.queue_imports_event(owner);
                }
            }
            blocked_scripts |= sent.blocks_scripts;
            taken.push(request_id);
        }
        (taken, blocked_scripts)
    }

    /// Whether `sent`'s owner still wants it: its document is there and not
    /// discarded, and its owner, in it, of a stylesheet; an `@import`'s also
    /// that the `@import` is still one of its sheet's, waiting.
    pub fn sheet_wanted(&self, sent: &SentSheet) -> bool {
        let Some(document) = self
            .node_by_id(sent.document)
            .filter(|&document| !self.is_discarded(document))
        else {
            return false;
        };
        self.node_by_id(sent.owner).is_some_and(|owner| {
            self.is_connected(owner)
                && Gc::ptr_eq(self.document_of(owner), document)
                && self.owns_sheet(owner)
                && sent.import.as_ref().is_none_or(|import| {
                    self.owner_sheet(owner).is_some_and(|sheet| {
                        self.style_sheet_contents(sheet)
                            .is_import_pending(&import.prelude)
                    })
                })
        })
    }

    /// Whether a sheet that blocks `document`'s rendering is loading
    /// (`Dom::sheets_block_render`, in an operation).
    pub fn render_blocking_sheet_loading(&self, document: NodeRef<'gc>) -> bool {
        let id = self.node_id(document);
        self.changes
            .sent_sheets
            .borrow()
            .values()
            .any(|sent| sent.document == id && sent.blocks_render)
    }

    /// Whether a sheet that blocks `document`'s parser's scripts is loading
    /// (HTML's "has a style sheet that is blocking scripts"): one stops
    /// blocking them once script took its owner away from the document or
    /// made it of no stylesheet, though it still loads (Blink's
    /// `StyleEngine::RemovePendingBlockingSheet`, as the link goes).
    pub fn sheets_block_scripts(&self, document: NodeRef<'gc>) -> bool {
        let id = self.node_id(document);
        let blocking: Vec<SentSheet> = self
            .changes
            .sent_sheets
            .borrow()
            .values()
            .filter(|sent| sent.document == id && sent.blocks_scripts)
            .cloned()
            .collect();
        blocking.iter().any(|sent| {
            self.sheet_wanted(sent)
                && self
                    .node_by_id(sent.owner)
                    .is_some_and(|owner| self.containing_shadow_root(owner).is_none())
        })
    }
}
