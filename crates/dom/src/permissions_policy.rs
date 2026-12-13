//! `PermissionsPolicy` GC backing object for `Document.permissionsPolicy` and
//! `HTMLIFrameElement.permissionsPolicy` (W3C Permissions Policy §9.1, Blink's
//! `DOMFeaturePolicy` / `DocumentPolicy` / `IFramePolicy`).
//!
//! Each object holds a single reference to its owner node (`Document` or
//! `HTMLIFrameElement`) and is lazily allocated and cached on `DocumentData`
//! or `ElementData` so repeated reads return `[SameObject]`.

use elise::{Gc, GcObject, JsEdge, Member};

use crate::{Cx, Node, NodeRef, sites};

/// Backing GC object for the WebIDL `PermissionsPolicy` interface.
#[derive(GcObject)]
pub struct PermissionsPolicy {
    owner: Member<Node>,
    wrapper: JsEdge,
}

impl<'gc> Cx<'_, 'gc> {
    /// `document.permissionsPolicy`, lazily allocated and cached on
    /// `DocumentData` (`[SameObject]`).
    pub fn document_permissions_policy_object(
        &self,
        document: NodeRef<'gc>,
    ) -> Gc<'gc, PermissionsPolicy> {
        let data = self.ensure_document_data(document);
        if let Some(object) = data.permissions_policy_object.get(self.gc) {
            return object;
        }
        let object = self.gc.alloc_in(
            &sites::OTHER,
            PermissionsPolicyInit {
                owner: Some(document),
                wrapper: (),
            },
        );
        data.permissions_policy_object.set(self.gc, Some(object));
        object
    }

    /// `iframe.permissionsPolicy`, lazily allocated and cached on
    /// `ElementData` (`[SameObject]`).
    pub fn iframe_permissions_policy_object(
        &self,
        element: NodeRef<'gc>,
    ) -> Gc<'gc, PermissionsPolicy> {
        let data = self.element_data(element);
        if let Some(object) = data.permissions_policy.get(self.gc) {
            return object;
        }
        let object = self.gc.alloc_in(
            &sites::OTHER,
            PermissionsPolicyInit {
                owner: Some(element),
                wrapper: (),
            },
        );
        data.permissions_policy.set(self.gc, Some(object));
        object
    }

    /// The owning `Document` or `HTMLIFrameElement` node of `policy`.
    pub fn permissions_policy_owner(&self, policy: Gc<'gc, PermissionsPolicy>) -> NodeRef<'gc> {
        policy
            .owner
            .get(self.gc)
            .expect("a PermissionsPolicy belongs to a Document or HTMLIFrameElement")
    }

    pub(crate) fn permissions_policy_wrapper_edge(
        &self,
        policy: Gc<'gc, PermissionsPolicy>,
    ) -> &'gc JsEdge {
        &policy.into_ref().wrapper
    }
}
