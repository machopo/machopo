//! The agent cluster a realm is in, as this renderer tells them apart
//! (HTML's agent clusters, origin-keyed as a cross-origin isolated
//! group's are; Blink's `WindowAgentFactory`, one per group of documents
//! that reach each other, and its `Agent`'s cluster id): a window's, its
//! page's browsing context group here (its related pages: `window.opener`
//! joins a popup to its opener's) and its document's origin; a dedicated
//! worker's, its owner's. Memory (a `SharedArrayBuffer`'s) is shared within
//! one alone.

use elise::Gc;

use crate::{Cx, ExecutionContext};

/// An agent cluster (`Cx::context_agent_cluster`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentCluster {
    /// The browsing context group's number (`Cx::set_page_group`); 0 for a
    /// page given none.
    group: u64,
    /// Its realms' origin; a new opaque one for a document with none,
    /// equal to no other.
    origin: url::Origin,
}

impl AgentCluster {
    /// The agent cluster of `origin`'s realms in browsing context group
    /// `group`.
    pub fn new(group: u64, origin: url::Origin) -> Self {
        Self { group, origin }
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
    /// document's origin as they are now.
    pub fn context_agent_cluster(&self, context: Gc<'gc, ExecutionContext>) -> AgentCluster {
        if let Some(cluster) = context.agent_cluster.take() {
            context.agent_cluster.set(Some(cluster.clone()));
            return cluster;
        }
        let document = self.context_document(context);
        let group = document.map_or(0, |document| {
            let page = self.document_page(document);
            self.changes
                .page_groups
                .borrow()
                .get(&page)
                .copied()
                .unwrap_or(0)
        });
        let origin = document
            .and_then(|document| self.document_origin(document))
            .unwrap_or_else(url::Origin::new_opaque);
        AgentCluster::new(group, origin)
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
