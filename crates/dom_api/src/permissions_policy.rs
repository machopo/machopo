//! `PermissionsPolicy` WebIDL implementation and `<iframe allow>` container
//! policy helpers (W3C Permissions Policy §6.4 / §7 / §9.1, Blink's
//! `core/permissions_policy/`).

use dom::{NodeKind, NodeRef, names};
use elise::Gc;
use protocol::permissions_policy::WireContainerPolicy;
use protocol::sandbox::SandboxFlags;
use site::permissions_policy::{
    Allowlist, ParsedDeclaration, PermissionsPolicy as SitePermissionsPolicy,
    PermissionsPolicyFeature, parse_allow_attribute,
};

use crate::{ApiCx, ApiError};

/// Resolves an `<iframe>` element's target origin for container permissions
/// policy evaluation (W3C Permissions Policy §7.3, Blink's
/// `HTMLIFrameElement::GetOriginForFeaturePolicy`).
pub(crate) fn iframe_container_origin<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    owner: NodeRef<'gc>,
) -> url::Origin {
    let parent_doc = cx.document_of(owner);
    let parent_origin = cx
        .document_origin(parent_doc)
        .unwrap_or_else(url::Origin::new_opaque);
    let effective_sandbox =
        crate::iframe_sandbox(cx, owner) | crate::document_sandbox(cx, parent_doc);
    if effective_sandbox.contains(SandboxFlags::ORIGIN) {
        return url::Origin::new_opaque();
    }
    if cx
        .attribute_value_by_id(owner, names::local::SRCDOC)
        .is_some()
    {
        return parent_origin;
    }
    let Some(src) = cx
        .attribute_value_by_id(owner, names::local::SRC)
        .map(|v| v.borrow().to_string())
    else {
        return parent_origin;
    };
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return parent_origin;
    }
    let Some(resolved) = cx.resolve_url(parent_doc, trimmed) else {
        return parent_origin;
    };
    if is_inherited_origin_url(&resolved) {
        return parent_origin;
    }
    resolved.origin()
}

fn is_inherited_origin_url(url: &url::Url) -> bool {
    if url.scheme().eq_ignore_ascii_case("javascript") {
        return true;
    }
    url.scheme() == "about"
        && url.path() == "blank"
        && url.username().is_empty()
        && url.password().is_none()
        && url.host().is_none()
}

/// Parses an `<iframe>` element's `allow` and legacy `allowfullscreen`
/// attributes against its parent document origin and resolved container origin
/// (W3C Permissions Policy §7.3). Returns an empty `Vec` fast when neither
/// attribute grants a declaration.
pub(crate) fn iframe_container_policy<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    owner: NodeRef<'gc>,
) -> Vec<ParsedDeclaration> {
    let mut parsed = match cx
        .attribute_value_by_id(owner, names::local::ALLOW)
        .map(|v| v.borrow().to_string())
    {
        Some(allow) if !allow.trim().is_empty() => {
            let parent_doc = cx.document_of(owner);
            let parent_origin = cx
                .document_origin(parent_doc)
                .unwrap_or_else(url::Origin::new_opaque);
            let container_origin = iframe_container_origin(cx, owner);
            parse_allow_attribute(&allow, &parent_origin, Some(&container_origin))
        }
        _ => Vec::new(),
    };
    // W3C Permissions Policy §7.3: legacy `allowfullscreen` maps to
    // `fullscreen *` only when `allow` did not already declare `fullscreen`.
    if cx
        .attribute_value_by_id(owner, names::local::ALLOWFULLSCREEN)
        .is_some()
        && !parsed
            .iter()
            .any(|decl| decl.feature == PermissionsPolicyFeature::Fullscreen)
    {
        parsed.push(ParsedDeclaration {
            feature: PermissionsPolicyFeature::Fullscreen,
            allowlist: Allowlist::all(),
        });
    }
    parsed
}

/// Encodes an `<iframe>` element's parsed `<iframe allow>` container policy for
/// `DidCreateChildFrame` / `DidChangeFramePolicy`.
pub(crate) fn iframe_wire_container_policy<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    owner: NodeRef<'gc>,
) -> WireContainerPolicy {
    let parsed = iframe_container_policy(cx, owner);
    if parsed.is_empty() {
        WireContainerPolicy::empty()
    } else {
        WireContainerPolicy::from_site(&parsed)
    }
}

/// `Document.permissionsPolicy` (`[SameObject]`).
pub(crate) fn document_permissions_policy<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, dom::PermissionsPolicy>, ApiError> {
    Ok(cx.document_permissions_policy_object(this))
}

/// `HTMLIFrameElement.permissionsPolicy` (`[SameObject]`).
pub(crate) fn iframe_permissions_policy<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<Gc<'gc, dom::PermissionsPolicy>, ApiError> {
    Ok(cx.iframe_permissions_policy_object(this))
}

fn evaluate_policy<'gc>(cx: &dom::Cx<'_, 'gc>, owner: NodeRef<'gc>) -> SitePermissionsPolicy {
    if cx.kind(owner) == NodeKind::Document {
        cx.document_permissions_policy(owner)
    } else {
        let parent_doc = cx.document_of(owner);
        let parent_policy = cx.document_permissions_policy(parent_doc);
        let container_policy = iframe_container_policy(cx, owner);
        let container_origin = iframe_container_origin(cx, owner);
        SitePermissionsPolicy::for_iframe(&parent_policy, &container_policy, container_origin)
    }
}

/// `PermissionsPolicy.allowsFeature(feature, origin?)` (W3C §9.1).
pub(crate) fn allows_feature<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::PermissionsPolicy>,
    feature: &str,
    origin: Option<&str>,
) -> Result<bool, ApiError> {
    let Some(feature) = PermissionsPolicyFeature::from_name(feature) else {
        return Ok(false);
    };
    let owner = cx.permissions_policy_owner(this);
    if cx.kind(owner) == NodeKind::Document {
        let policy = cx.document_permissions_policy(owner);
        return Ok(match origin {
            None => policy.is_feature_enabled(feature),
            Some(raw) => url::Url::parse(raw)
                .is_ok_and(|url| policy.is_feature_enabled_for_origin(feature, &url.origin())),
        });
    }
    let parent_doc = cx.document_of(owner);
    let parent_policy = cx.document_permissions_policy(parent_doc);
    let container_policy = iframe_container_policy(cx, owner);
    Ok(match origin {
        None => {
            let target = iframe_container_origin(cx, owner);
            SitePermissionsPolicy::iframe_allows_feature_for_origin(
                &parent_policy,
                &container_policy,
                feature,
                &target,
            )
        }
        Some(raw) => url::Url::parse(raw).is_ok_and(|url| {
            SitePermissionsPolicy::iframe_allows_feature_for_origin(
                &parent_policy,
                &container_policy,
                feature,
                &url.origin(),
            )
        }),
    })
}

/// `PermissionsPolicy.features()` (W3C §9.1).
pub(crate) fn features<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, dom::PermissionsPolicy>,
) -> Result<Vec<dom::DomString>, ApiError> {
    Ok(PermissionsPolicyFeature::ALL
        .iter()
        .map(|f| dom::DomString::new(f.name()))
        .collect())
}

/// `PermissionsPolicy.allowedFeatures()` (W3C §9.1).
pub(crate) fn allowed_features<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::PermissionsPolicy>,
) -> Result<Vec<dom::DomString>, ApiError> {
    let owner = cx.permissions_policy_owner(this);
    let policy = evaluate_policy(cx, owner);
    Ok(policy
        .allowed_features()
        .into_iter()
        .map(dom::DomString::new)
        .collect())
}

/// `PermissionsPolicy.getAllowlistForFeature(feature)` (W3C §9.1).
pub(crate) fn get_allowlist_for_feature<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::PermissionsPolicy>,
    feature: &str,
) -> Result<Vec<dom::DomString>, ApiError> {
    let Some(feature) = PermissionsPolicyFeature::from_name(feature) else {
        return Ok(Vec::new());
    };
    let owner = cx.permissions_policy_owner(this);
    let policy = evaluate_policy(cx, owner);
    Ok(policy
        .allowed_origins_for_feature(feature)
        .into_iter()
        .map(dom::DomString::from)
        .collect())
}
