//! A page (Blink's `Page`): what the frames of one tab that are in this
//! process share. Whether it has the system's focus and whether it is
//! hidden (the host's, which its documents' `hasFocus` and
//! `visibilityState` go by), its browsing context group (its related
//! pages': Blink's `Page::BrowsingContextGroupToken`), and where its
//! session history is as the browser last said. An object of the heap,
//! which the DOM holds by its number until its host closes it.
//!
//! Blink keeps the session history's index and length outside its `Page`
//! (`WebViewImpl`'s, asked through the frame's client); here they are the
//! page's: there is one per page, script reads it synchronously and
//! `pushState` counts it up synchronously.

use std::cell::Cell;

use elise::{Gc, GcObject, Member, Persistent};

use crate::{Cx, Frame, NodeRef, SessionHistory, Window, sites};

#[derive(GcObject)]
pub struct Page {
    /// What its host knows it by.
    id: Cell<u64>,
    /// Its browsing context group's number: the pages script opened from
    /// one another have the same.
    group: Cell<u64>,
    focused: Cell<bool>,
    hidden: Cell<bool>,
    /// Its session history: the current entry's index, and how many
    /// entries there are (`SessionHistory`).
    history_index: Cell<u32>,
    history_length: Cell<u32>,
    /// Its main frame (Blink's `Page::MainFrame`): of this process or a
    /// remote one, none until its host says which, or once that is out
    /// of the tree.
    main_frame: Member<Frame>,
}

/// The pages of a DOM, in the order they were made, and the numbers the
/// next page and the next group get.
#[derive(Default)]
pub(crate) struct Pages {
    /// Roots: a page lives until its host closes it, whatever frames it
    /// has (it is made before its first, and hears of its session history
    /// with none). `RefCell`: read and changed through `&Cx`, never while
    /// borrowed (no call out while it is).
    open: std::cell::RefCell<Vec<(u64, Persistent<Page>)>>,
    made: Cell<u64>,
    groups_made: Cell<u64>,
}

impl<'gc> Cx<'_, 'gc> {
    /// A new page: of `related`'s browsing context group (a page script
    /// opened from it), or of a new one.
    pub fn create_page(
        &self,
        related: Option<Gc<'gc, Page>>,
        focused: bool,
        hidden: bool,
    ) -> Gc<'gc, Page> {
        let pages = &self.changes.pages;
        let next = |count: &Cell<u64>| {
            let number = count.get().checked_add(1).expect("2^64 pages");
            count.set(number);
            number
        };
        let id = next(&pages.made);
        let group = match related {
            Some(related) => related.group.get(),
            None => next(&pages.groups_made),
        };
        let history = SessionHistory::default();
        let page = self.gc.alloc_in(
            &sites::OTHER,
            PageInit {
                id: Cell::new(id),
                group: Cell::new(group),
                focused: Cell::new(focused),
                hidden: Cell::new(hidden),
                history_index: Cell::new(history.index),
                history_length: Cell::new(history.length),
                main_frame: None,
            },
        );
        pages
            .open
            .borrow_mut()
            .push((id, Persistent::new(self.gc, page)));
        page
    }

    /// The open page with number `id`.
    pub fn page(&self, id: u64) -> Option<Gc<'gc, Page>> {
        self.changes
            .pages
            .open
            .borrow()
            .iter()
            .find(|(open, _)| *open == id)
            .map(|(_, page)| page.get(self.gc))
    }

    /// The open pages, in the order they were made.
    pub fn pages(&self) -> Vec<Gc<'gc, Page>> {
        self.changes
            .pages
            .open
            .borrow()
            .iter()
            .map(|(_, page)| page.get(self.gc))
            .collect()
    }

    /// Page `id` closed: the DOM holds it no longer (a document of it that
    /// script still has keeps it alive, as it was when it closed).
    pub fn close_page(&self, id: u64) {
        self.changes
            .pages
            .open
            .borrow_mut()
            .retain(|(open, _)| *open != id);
    }

    pub fn page_id(&self, page: Gc<'gc, Page>) -> u64 {
        page.id.get()
    }

    /// `page`'s main frame, if it has one in the tree.
    pub fn page_main_frame(&self, page: Gc<'gc, Page>) -> Option<Gc<'gc, Frame>> {
        page.main_frame.get(self.gc)
    }

    /// `page`'s main frame is `frame` (Blink's `Page::SetMainFrame`), or it
    /// has none.
    pub fn set_page_main_frame(&self, page: Gc<'gc, Page>, frame: Option<Gc<'gc, Frame>>) {
        page.main_frame.set(self.gc, frame);
    }

    /// The event of a document of `page` that goes (`pagehide` or
    /// `unload`), while one is being dispatched: the page may open no
    /// dialog, whichever of its frames asks (Blink's
    /// `ChromeClient::CanOpenUIElementIfDuringPageDismissal`).
    pub fn page_dismissal_event(&self, page: Gc<'gc, Page>) -> Option<crate::NameId> {
        let main = self.page_main_frame(page)?;
        std::iter::once(main)
            .chain(self.frame_descendants(main))
            .filter_map(|frame| self.frame_document(frame))
            .find_map(|document| self.document_data(document)?.dismissal_event.get())
    }

    /// Whether `frame` is its page's main frame.
    pub fn frame_is_main_frame(&self, frame: Gc<'gc, Frame>) -> bool {
        self.frame_page(frame)
            .and_then(|page| page.main_frame.get(self.gc))
            .is_some_and(|main| Gc::ptr_eq(main, frame))
    }

    /// `page`'s browsing context group's number (never 0).
    pub fn page_group(&self, page: Gc<'gc, Page>) -> u64 {
        page.group.get()
    }

    /// Whether `page` has the system's focus.
    pub fn page_is_focused(&self, page: Gc<'gc, Page>) -> bool {
        page.focused.get()
    }

    /// `page` took or lost the system's focus; whether that is a change.
    /// The flag alone: its documents' focus states and events are the
    /// caller's, if it is (`page_focus_changed`).
    pub fn set_page_is_focused(&self, page: Gc<'gc, Page>, focused: bool) -> bool {
        page.focused.replace(focused) != focused
    }

    pub fn page_is_hidden(&self, page: Gc<'gc, Page>) -> bool {
        page.hidden.get()
    }

    /// `page` was hidden or shown; whether that is a change. The flag
    /// alone: its documents' events are the caller's, if it is.
    pub fn set_page_is_hidden(&self, page: Gc<'gc, Page>, hidden: bool) -> bool {
        page.hidden.replace(hidden) != hidden
    }

    /// `page`'s session history, as its host last gave it.
    pub fn page_session_history(&self, page: Gc<'gc, Page>) -> SessionHistory {
        SessionHistory {
            index: page.history_index.get(),
            length: page.history_length.get(),
        }
    }

    /// The browser's session history for `page`: `index` of `length` (at
    /// least the entries to it).
    pub fn set_page_session_history(&self, page: Gc<'gc, Page>, history: SessionHistory) {
        page.history_index.set(history.index);
        page.history_length
            .set(history.length.max(history.index.saturating_add(1)));
    }

    /// A document of `page` added an entry after the current one
    /// (`pushState`, a fragment's navigation), which the browser hears of
    /// after: the current one now, those forward of it gone (Blink's
    /// renderer counts it as well, `IncreaseHistoryListFromNavigation`).
    pub fn push_page_session_history_entry(&self, page: Gc<'gc, Page>) {
        let history = self.page_session_history(page).after_new_entries(1);
        page.history_index.set(history.index);
        page.history_length.set(history.length);
    }

    /// The page `document` is of, its frame's: none for a document that
    /// no frame shows (Blink's `Document::GetPage`).
    pub fn document_page(&self, document: NodeRef<'gc>) -> Option<Gc<'gc, Page>> {
        self.frame_page(self.frame_of_document(document)?)
    }

    /// `document`'s page's session history; a new page's for a document of
    /// none.
    pub fn document_session_history(&self, document: NodeRef<'gc>) -> SessionHistory {
        self.document_page(document)
            .map(|page| self.page_session_history(page))
            .unwrap_or_default()
    }

    /// Whether `window`'s page has the system's focus (one of no page
    /// doesn't).
    pub fn page_focused(&self, window: Gc<'gc, Window>) -> bool {
        self.document_page(self.window_document(window))
            .is_some_and(|page| page.focused.get())
    }

    /// Whether `window`'s page is hidden (its document's visibility state
    /// `hidden`): one of no page is (Blink's `Document::IsPageVisible` is
    /// false without a frame).
    pub fn page_hidden(&self, window: Gc<'gc, Window>) -> bool {
        self.document_page(self.window_document(window))
            .is_none_or(|page| page.hidden.get())
    }
}
