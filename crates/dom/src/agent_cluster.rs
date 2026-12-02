//! The agent cluster a realm is in, as this renderer tells them apart
//! (HTML's agent clusters; Blink's `WindowAgentFactory`, one per group of
//! documents that reach each other, and its `AgentClusterKey`): a window's,
//! its page's browsing context group here (its related pages: `window.opener`
//! joins a popup to its opener's) together with either its document's tuple
//! origin (origin-keyed), its document's site (site-keyed), or its
//! `origin_document`'s `NodeId` (opaque origin); a dedicated worker's, its
//! owner's. Memory (`SharedArrayBuffer`) and `WebAssembly.Module` are shared
//! within one agent cluster alone.

use elise::Gc;
use site::Site;

use crate::{Cx, ExecutionContext, NodeId};

/// What keys an [`AgentCluster`] inside its browsing context group (HTML's
/// agent cluster key; Blink's `AgentClusterKey`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentClusterKey {
    /// Origin-keyed agent cluster (`window.originAgentCluster == true`,
    /// including cross-origin isolated groups).
    Origin(url::Origin),
    /// Site-keyed agent cluster (`window.originAgentCluster == false`:
    /// explicit `?0` opt-out or non-potentially-trustworthy `http:`).
    Site(Site),
    /// Opaque-origin document's agent cluster, keyed by its
    /// `origin_document`'s [`NodeId`] so the document, inherited `about:blank`
    /// / `srcdoc` frames, and dedicated workers share one cluster while
    /// distinct opaque documents stay separate.
    Opaque(NodeId),
    /// A unique cluster equal to no other (for cross-process messages marked
    /// `locked_to_agent_cluster`, or realms without a document).
    Unique(url::Origin),
}

/// An agent cluster (`Cx::context_agent_cluster`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentCluster {
    /// The browsing context group's number (`Cx::set_page_group`); 0 for a
    /// page given none.
    group: u64,
    key: AgentClusterKey,
}

impl AgentCluster {
    /// An origin-keyed agent cluster for `origin` in browsing context group
    /// `group` (falls back to a unique cluster if `origin` is opaque).
    pub fn origin_keyed(group: u64, origin: url::Origin) -> Self {
        let key = if origin.is_tuple() {
            AgentClusterKey::Origin(origin)
        } else {
            AgentClusterKey::Unique(origin)
        };
        Self { group, key }
    }

    /// A site-keyed agent cluster for `site` in browsing context group
    /// `group`.
    pub fn site_keyed(group: u64, site: Site) -> Self {
        Self {
            group,
            key: AgentClusterKey::Site(site),
        }
    }

    /// An opaque-origin agent cluster identified by `origin_document` in
    /// browsing context group `group`.
    pub fn opaque(group: u64, origin_document: NodeId) -> Self {
        Self {
            group,
            key: AgentClusterKey::Opaque(origin_document),
        }
    }

    /// A unique agent cluster equal to no other.
    pub fn unique() -> Self {
        Self {
            group: 0,
            key: AgentClusterKey::Unique(url::Origin::new_opaque()),
        }
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// `page` is of browsing context group `group`: its related pages'.
    pub fn set_page_group(&self, page: u64, group: u64) {
        self.changes.page_groups.borrow_mut().insert(page, group);
    }

    /// Forgets `page`'s group as it closes.
    pub fn remove_page_group(&self, page: u64) {
        self.changes.page_groups.borrow_mut().remove(&page);
    }

    /// The agent cluster `context`'s realm is in: a dedicated worker's
    /// owner's, as it was given; a window's, its page's group and its
    /// document's origin/site/opaque key as they are now.
    pub fn context_agent_cluster(&self, context: Gc<'gc, ExecutionContext>) -> AgentCluster {
        if let Some(cluster) = context.agent_cluster.take() {
            context.agent_cluster.set(Some(cluster.clone()));
            return cluster;
        }
        let Some(document) = self.context_document(context) else {
            return AgentCluster::unique();
        };
        let group = {
            let page = self.document_page(document);
            self.changes
                .page_groups
                .borrow()
                .get(&page)
                .copied()
                .unwrap_or(0)
        };
        let origin_doc = self.origin_document(document);
        match self.document_origin(origin_doc) {
            Some(origin @ url::Origin::Tuple(..)) => {
                if self.document_origin_agent_cluster(document) {
                    AgentCluster::origin_keyed(group, origin)
                } else {
                    AgentCluster::site_keyed(group, Site::of(&origin))
                }
            }
            _ => AgentCluster::opaque(group, self.node_id(origin_doc)),
        }
    }

    /// A dedicated worker's realm is in `cluster`, its owner's (HTML: a
    /// dedicated worker's agent is in its owner's agent cluster, whatever
    /// its own origin, a `data:` URL's included).
    pub fn set_context_agent_cluster(
        &self,
        context: Gc<'gc, ExecutionContext>,
        cluster: AgentCluster,
    ) {
        context.agent_cluster.set(Some(cluster));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Dom;

    #[test]
    fn context_agent_cluster_distinguishes_origin_site_and_opaque_keys() {
        let mut dom = Dom::new();
        dom.mutate(|cx| {
            let make_window = |url: &str, page: u64, origin_keyed: bool, opaque: bool| {
                let doc = cx.create_document(true);
                cx.set_document_url(doc, url);
                cx.set_document_page(doc, page);
                cx.set_document_origin_agent_cluster(doc, origin_keyed);
                if opaque {
                    cx.set_sandbox(doc, 1, true, false);
                }
                let win = cx.create_window(doc);
                (doc, cx.window_context(win))
            };

            cx.set_page_group(1, 10);
            cx.set_page_group(2, 10);
            cx.set_page_group(3, 20);

            // Origin-keyed: same origin in same group matches; different subdomain does not.
            let (_, a_ok) = make_window("https://a.example.com/", 1, true, false);
            let (_, a_ok_p2) = make_window("https://a.example.com/other", 2, true, false);
            let (_, b_ok) = make_window("https://b.example.com/", 1, true, false);
            let (_, a_ok_other_group) = make_window("https://a.example.com/", 3, true, false);
            assert_eq!(
                cx.context_agent_cluster(a_ok),
                cx.context_agent_cluster(a_ok_p2)
            );
            assert_ne!(
                cx.context_agent_cluster(a_ok),
                cx.context_agent_cluster(b_ok)
            );
            assert_ne!(
                cx.context_agent_cluster(a_ok),
                cx.context_agent_cluster(a_ok_other_group)
            );

            // Site-keyed: different subdomains of the same site share an agent cluster,
            // and never match an origin-keyed cluster of the same origin or another site.
            let (_, a_sk) = make_window("https://a.example.com/", 1, false, false);
            let (_, b_sk) = make_window("https://b.example.com/", 2, false, false);
            let (_, other_sk) = make_window("https://other.test/", 1, false, false);
            assert_eq!(
                cx.context_agent_cluster(a_sk),
                cx.context_agent_cluster(b_sk)
            );
            assert_ne!(
                cx.context_agent_cluster(a_sk),
                cx.context_agent_cluster(a_ok)
            );
            assert_ne!(
                cx.context_agent_cluster(a_sk),
                cx.context_agent_cluster(other_sk)
            );

            // Opaque origins: a document matches itself and an inherited about:blank,
            // but not a second distinct opaque document; and `document_origin_agent_cluster`
            // always returns `true` for an opaque-origin document even if set to `false`.
            let (op1_doc, op1_ctx) = make_window("https://a.example.com/", 1, false, true);
            let (_, op2_ctx) = make_window("https://a.example.com/", 1, false, true);
            assert!(cx.document_origin_agent_cluster(op1_doc));
            assert_eq!(
                cx.context_agent_cluster(op1_ctx),
                cx.context_agent_cluster(op1_ctx)
            );
            assert_ne!(
                cx.context_agent_cluster(op1_ctx),
                cx.context_agent_cluster(op2_ctx)
            );

            let child_blank = cx.create_document(true);
            cx.set_document_url(child_blank, "about:blank");
            cx.set_document_page(child_blank, 1);
            cx.set_origin_source(child_blank, op1_doc);
            let child_win = cx.create_window(child_blank);
            assert_eq!(
                cx.context_agent_cluster(op1_ctx),
                cx.context_agent_cluster(cx.window_context(child_win))
            );

            // Unique clusters never equal each other or any document cluster.
            assert_ne!(AgentCluster::unique(), AgentCluster::unique());
            assert_ne!(AgentCluster::unique(), cx.context_agent_cluster(op1_ctx));
        });
    }
}
