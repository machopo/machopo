//! The sheets a document has loaded, kept for whoever of it asks for the
//! same one after that (Blink's `MemoryCache`, as `ResourceFetcher::
//! DetermineRevalidationPolicy` has a document use it): each of a
//! component's shadow trees has the same, and they come one after another.
//! Before the document's `load`, one is used again whatever its server said
//! of how long it may be, as if all had asked at once; after it, while it is
//! fresh. One its server wants kept nowhere (`no-store`) isn't. One asked
//! for again that comes the same is of the same contents, so that it is
//! parsed, and indexed, once.
//!
//! They are kept though no element has them any more, as Blink's are
//! (`MemoryCache::SaveStrongReference`): a dialog closed and opened again
//! would be drawn without its sheet till that came. Up to a limit, and only
//! as long as their document: Blink's are shared by those of a process.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::Arc;

use css::{StyleSheetContents, UrlContext};

use crate::{Cx, NodeRef, SentSheet};

/// How long the texts of the sheets that no element has may be, in all, for
/// them to be kept, in bytes. What they are parsed into takes eight to
/// sixteen times that. Looked at as another sheet comes.
const MAX_UNUSED_TEXT: usize = 2 * 1024 * 1024;

/// A document's, the one asked for last at the end.
#[derive(Default)]
pub(crate) struct LoadedSheets {
    sheets: Vec<LoadedSheet>,
    /// Of texts: random, so that no page finds two of the same hash.
    hasher: RandomState,
}

struct LoadedSheet {
    /// What asked for it.
    sent: SentSheet,
    /// As parsed: with none of the sheets it imports, which are asked for
    /// by each that has it.
    contents: Arc<StyleSheetContents>,
    /// How long its text is, and its hash.
    text: (usize, u64),
    /// `protocol::network::ResponseHead::fresh_until`.
    fresh_until: i64,
    /// How many policies its document had.
    policies: usize,
}

impl LoadedSheet {
    /// Whether it came from elsewhere than where it was asked for.
    fn is_redirected(&self) -> bool {
        self.contents
            .base_url()
            .is_none_or(|url| url.as_str() != self.sent.url)
    }

    fn is_unused(&self) -> bool {
        Arc::strong_count(&self.contents) == 1
    }
}

impl LoadedSheets {
    /// Lets go of those no element has, the ones asked for longest ago
    /// first, till the rest are within the limit.
    fn prune(&mut self) {
        let mut unused = self
            .sheets
            .iter()
            .filter(|sheet| sheet.is_unused())
            .fold(0usize, |sum, sheet| sum.saturating_add(sheet.text.0));
        self.sheets.retain(|sheet| {
            let goes = unused > MAX_UNUSED_TEXT && sheet.is_unused();
            if goes {
                unused = unused.saturating_sub(sheet.text.0);
            }
            !goes
        });
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// `f` of `document`'s.
    fn with_loaded_sheets<R>(
        &self,
        document: NodeRef<'gc>,
        f: impl FnOnce(&mut LoadedSheets) -> R,
    ) -> R {
        let data = self.ensure_document_data(document);
        let kept = data.loaded_sheets.get();
        let mut sheets = kept.take().unwrap_or_default();
        let result = f(&mut sheets);
        kept.set(Some(sheets));
        result
    }

    /// The contents of a sheet that `document` loaded and that does for
    /// `sheet`, about to be asked for, at `now` (microseconds since the Unix
    /// epoch), if there is one. Its document's policies were asked of its
    /// URL; of those a redirect led to they were asked as it loaded, so one
    /// that was redirected does only while there are no more of them.
    pub fn loaded_sheet(
        &self,
        document: NodeRef<'gc>,
        sheet: &SentSheet,
        now: i64,
    ) -> Option<Arc<StyleSheetContents>> {
        let loading = !self.is_completely_loaded(document);
        let policies = self.document_content_security_policies(document).len();
        self.with_loaded_sheets(document, |loaded| {
            let at = loaded
                .sheets
                .iter()
                .position(|kept| kept.sent.asks_as(sheet))?;
            let kept = &loaded.sheets[at];
            if !loading && kept.fresh_until <= now
                || kept.policies != policies && kept.is_redirected()
            {
                return None;
            }
            let kept = loaded.sheets.remove(at);
            let contents = kept.contents.clone();
            loaded.sheets.push(kept);
            Some(contents)
        })
    }

    /// The contents of the sheet that `sent`, of `document`, asked for,
    /// whose text came, parsed against `context`: those it had when it last
    /// came if that is all the same. Kept if it may be used again
    /// (`fresh_until`).
    pub fn sheet_loaded(
        &self,
        document: NodeRef<'gc>,
        sent: &SentSheet,
        text: &str,
        context: UrlContext,
        fresh_until: Option<i64>,
    ) -> Arc<StyleSheetContents> {
        let policies = self.document_content_security_policies(document).len();
        self.with_loaded_sheets(document, |loaded| {
            let hash = (text.len(), loaded.hasher.hash_one(text));
            let before = loaded
                .sheets
                .iter()
                .position(|kept| kept.sent.asks_as(sent))
                .map(|at| loaded.sheets.remove(at))
                .filter(|kept| kept.text == hash && kept.contents.url_context() == Some(&context));
            let contents = match before {
                Some(kept) => kept.contents,
                None => Arc::new(StyleSheetContents::parse(text, Some(context))),
            };
            if let Some(fresh_until) = fresh_until {
                loaded.sheets.push(LoadedSheet {
                    sent: sent.clone(),
                    contents: contents.clone(),
                    text: hash,
                    fresh_until,
                    policies,
                });
                loaded.prune();
            }
            contents
        })
    }

    /// The sheets that `document` loaded from `origin` are kept no more:
    /// its server wants what is cached of it cleared (`Clear-Site-Data`).
    pub fn forget_loaded_sheets(&self, document: NodeRef<'gc>, origin: &url::Origin) {
        self.with_loaded_sheets(document, |loaded| {
            loaded.sheets.retain(|kept| {
                url::Url::parse(&kept.sent.url).is_ok_and(|url| url.origin() != *origin)
            });
        });
    }
}
