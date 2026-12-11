//! Finding elements: `getElementById` (NonElementParentNode's,
//! https://dom.spec.whatwg.org/#interface-nonelementparentnode), and by
//! selectors (https://dom.spec.whatwg.org/#scope-match-a-selectors-string):
//! `querySelector`, `querySelectorAll` (ParentNode's), `matches` and
//! `closest` (Element's), each parsing its selectors once a thread
//! (`style::SelectorQuery`, Blink's `SelectorQuery`).

use std::rc::Rc;

use dom::{NodeList, NodeRef, NodeRoot};
use elise::{Gc, Persistent};
use style::SelectorQuery;

use crate::exception::{DomException, ExceptionName};
use crate::typed::ScriptHost;
use crate::{ApiCx, ApiError, validity};

pub(crate) fn get_element_by_id<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    element_id: &str,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    Ok(cx.element_by_id(this, element_id))
}

/// `selectors` parsed: an invalid list is a `SyntaxError`.
fn parse(selectors: &str) -> Result<Rc<SelectorQuery>, ApiError> {
    SelectorQuery::parse(selectors).ok_or_else(|| {
        ApiError::Dom(DomException {
            name: ExceptionName::Syntax,
            message: format!("'{selectors}' is not a valid selector"),
        })
    })
}

/// Whether `query` must exit the single-operation fast path so `ScriptHost`
/// can evaluate queued `<input pattern>` controls before matching.
#[inline(always)]
fn needs_pattern_flush(cx: &ApiCx<'_, '_>, query: &SelectorQuery) -> bool {
    cx.has_pending_patterns() && query.uses_validity()
}

pub(crate) fn query_selector_first<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    selectors: &str,
) -> Result<Option<Option<NodeRef<'gc>>>, ApiError> {
    let query = parse(selectors)?;
    if needs_pattern_flush(cx, &query) {
        return Ok(None);
    }
    Ok(Some(query.query_first(cx, this)))
}

pub(crate) fn query_selector<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    selectors: String,
) -> Result<Option<NodeRoot>, ApiError> {
    let query = parse(&selectors)?;
    if query.uses_validity() {
        validity::flush_pending_validity_patterns(host, false);
    }
    Ok(host.read(|cx| {
        query
            .query_first(cx, this.get(cx.gc))
            .map(|node| Persistent::new(cx.gc, node))
    }))
}

/// What `querySelector` finds inside a single operation (WebDriver probe).
pub(crate) fn select_first<'gc>(
    cx: &ApiCx<'_, 'gc>,
    root: NodeRef<'gc>,
    selectors: &str,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    Ok(parse(selectors)?.query_first(cx, root))
}

/// What `querySelectorAll` finds, in tree order, with no list made
/// (WebDriver's Find Elements).
pub(crate) fn select_all<'gc>(
    cx: &ApiCx<'_, 'gc>,
    root: NodeRef<'gc>,
    selectors: &str,
) -> Result<Vec<NodeRef<'gc>>, ApiError> {
    Ok(parse(selectors)?.query_all(cx, root))
}

pub(crate) fn query_selector_all_first<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    selectors: &str,
) -> Result<Option<Gc<'gc, NodeList>>, ApiError> {
    let query = parse(selectors)?;
    if needs_pattern_flush(cx, &query) {
        return Ok(None);
    }
    let found = query.query_all(cx, this);
    Ok(Some(cx.static_node_list(&found)))
}

/// `querySelectorAll`: a static list, a new one each call.
pub(crate) fn query_selector_all<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    selectors: String,
) -> Result<Persistent<NodeList>, ApiError> {
    let query = parse(&selectors)?;
    if query.uses_validity() {
        validity::flush_pending_validity_patterns(host, false);
    }
    Ok(host.mutate(|cx| {
        let found = query.query_all(cx, this.get(cx.gc));
        Persistent::new(cx.gc, cx.static_node_list(&found))
    }))
}

pub(crate) fn matches_first<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    selectors: &str,
) -> Result<Option<bool>, ApiError> {
    let query = parse(selectors)?;
    if needs_pattern_flush(cx, &query) {
        return Ok(None);
    }
    Ok(Some(query.matches(cx, this)))
}

/// `matches` and `webkitMatchesSelector`.
pub(crate) fn matches<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    selectors: String,
) -> Result<bool, ApiError> {
    let query = parse(&selectors)?;
    if query.uses_validity() {
        validity::flush_pending_validity_patterns(host, false);
    }
    Ok(host.read(|cx| query.matches(cx, this.get(cx.gc))))
}

pub(crate) fn closest_first<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    selectors: &str,
) -> Result<Option<Option<NodeRef<'gc>>>, ApiError> {
    let query = parse(selectors)?;
    if needs_pattern_flush(cx, &query) {
        return Ok(None);
    }
    Ok(Some(query.closest(cx, this)))
}

pub(crate) fn closest<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    selectors: String,
) -> Result<Option<NodeRoot>, ApiError> {
    let query = parse(&selectors)?;
    if query.uses_validity() {
        validity::flush_pending_validity_patterns(host, false);
    }
    Ok(host.read(|cx| {
        query
            .closest(cx, this.get(cx.gc))
            .map(|node| Persistent::new(cx.gc, node))
    }))
}

pub(crate) fn node_list_length<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, NodeList>,
) -> Result<u32, ApiError> {
    Ok(cx.node_list_length(this))
}

/// `item(index)`, and the indexed getter: null past the last.
pub(crate) fn node_list_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, NodeList>,
    index: u32,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    Ok(cx.node_list_item(this, index))
}
