//! HTML's ancestor revealing algorithm (Blink's
//! `DisplayLockUtilities::RevealAutoExpandableAncestors`): what hides an
//! element the user is taken to, and may be opened for it, is opened.

use dom::names::{event, local};
use dom::{NodeRef, NodeRoot, QualifiedName, TargetRoot};

use crate::ApiCx;
use crate::event_target::fire_event;
use crate::typed::ScriptHost;

/// What hides the contents of an element, till it is taken away.
#[derive(Clone, Copy)]
enum Hides {
    /// A `<details>` that isn't open.
    Closed,
    /// `hidden=until-found`.
    UntilFound,
}

/// Each `<details>` around `node` that it is in the contents of opened, and
/// each `hidden=until-found` of it and what is around it taken away once
/// `beforematch` has fired there: from `node` outwards, those there were
/// before the first event. It ends at the first that script has taken out of
/// its tree or already changed.
pub(crate) fn reveal_ancestors<H: ScriptHost>(host: &mut H, node: &NodeRoot) {
    let hiding: Vec<_> = host.read(|cx| {
        hiding_ancestors(cx, node.get(cx.gc))
            .into_iter()
            .map(|(element, hides)| (cx.root(element), hides))
            .collect()
    });
    for (element, hides) in hiding {
        if !still_hides(host, &element, hides) {
            return;
        }
        match hides {
            Hides::Closed => host.mutate(|cx| cx.toggle_details(element.get(cx.gc))),
            Hides::UntilFound => {
                let target = TargetRoot::Node(element.clone());
                fire_event(host, &target, event::BEFOREMATCH, true, false);
                if !still_hides(host, &element, hides) {
                    return;
                }
                host.mutate(|cx| {
                    cx.remove_attribute_numbered(element.get(cx.gc), local::HIDDEN);
                });
            }
        }
    }
}

/// Whether `element` is still in its document and `hides` its contents.
fn still_hides<H: ScriptHost>(host: &mut H, element: &NodeRoot, hides: Hides) -> bool {
    host.read(|cx| {
        let element = element.get(cx.gc);
        cx.is_connected(element)
            && match hides {
                Hides::Closed => !cx.is_open_details(element),
                Hides::UntilFound => is_until_found(cx, element),
            }
    })
}

/// What hides `node`, from it outwards in the flat tree. An element's own
/// `hidden=until-found` comes before the `<details>` it is in the contents of.
fn hiding_ancestors<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> Vec<(NodeRef<'gc>, Hides)> {
    let mut hiding = Vec::new();
    for at in std::iter::successors(Some(node), |&at| cx.flat_tree_parent(at)) {
        if is_until_found(cx, at) {
            hiding.push((at, Hides::UntilFound));
        }
        if let Some(details) = cx.details_with_content(at)
            && !cx.is_open_details(details)
        {
            hiding.push((details, Hides::Closed));
        }
    }
    hiding
}

/// Whether `node` is an HTML element whose `hidden` is in the hidden until
/// found state.
pub(crate) fn is_until_found<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    cx.qualified_name(node)
        .is_some_and(|name| name == QualifiedName::html(name.local()))
        && cx
            .attribute_value_by_id(node, local::HIDDEN)
            .is_some_and(|value| value.borrow().to_str().eq_ignore_ascii_case("until-found"))
}
