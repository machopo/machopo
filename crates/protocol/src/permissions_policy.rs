//! Bounded wire types for Permissions Policy IPC (Chromium's
//! `network::mojom::ParsedPermissionsPolicyDeclaration` /
//! `blink::mojom::FramePolicy::container_policy`).
//!
//! All types implement [`MaxWireLen`] with zero `legacy_unbounded` exemptions
//! and validate untrusted renderer container policies strictly on receipt.

use serde::{Deserialize, Serialize};
use site::permissions_policy::{
    Allowlist, MAX_ALLOWLIST_ORIGINS, MAX_ORIGIN_PATTERN_BYTES, MAX_POLICY_DECLARATIONS, Origin,
    OriginWithPossibleWildcards, ParsedDeclaration, PermissionsPolicy, PermissionsPolicyFeature,
};

use crate::{BoundedString, BoundedVec, MaxWireLen};

/// Why a renderer-supplied [`WireContainerPolicy`] failed validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidContainerPolicy {
    /// Feature wire discriminant does not match any registered feature.
    UnknownFeature(u8),
    /// The same feature appeared more than once in one container policy.
    DuplicateFeature(PermissionsPolicyFeature),
    /// An origin string was malformed or carried a subdomain wildcard (forbidden
    /// in `<iframe allow>`).
    InvalidOrigin,
    /// `matches_all == true` was paired with redundant flags or origins.
    NonCanonicalMatchesAll,
}

/// Wire representation of one feature's allowlist declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct WirePolicyDeclaration {
    /// Wire discriminant of [`PermissionsPolicyFeature`].
    pub feature: u8,
    /// `*`: matches every origin including opaque origins.
    pub matches_all: bool,
    /// Container-policy `'src'` shorthand targeting an opaque origin.
    pub matches_opaque_src: bool,
    /// `self` token bound to the declaring document's origin.
    pub matches_self: bool,
    /// Serialized tuple origins (and, in HTTP header policies only, `*.`
    /// subdomain wildcard patterns).
    pub allowed_origins: BoundedVec<BoundedString<MAX_ORIGIN_PATTERN_BYTES>, MAX_ALLOWLIST_ORIGINS>,
}

impl WirePolicyDeclaration {
    /// Encodes a validated [`ParsedDeclaration`] into canonical wire form.
    ///
    /// When `allow_wildcards` is `false` (container policy), any wildcard
    /// pattern is omitted so a well-behaved sender never emits a rejected wire
    /// entry.
    pub fn from_site(decl: &ParsedDeclaration, allow_wildcards: bool) -> Self {
        let feature = decl.feature as u8;
        if decl.allowlist.matches_all {
            return Self {
                feature,
                matches_all: true,
                matches_opaque_src: false,
                matches_self: false,
                allowed_origins: BoundedVec::new(),
            };
        }
        let mut allowed_origins = BoundedVec::new();
        for pattern in &decl.allowlist.allowed_origins {
            if !allow_wildcards && pattern.has_subdomain_wildcard() {
                continue;
            }
            if let Ok(bounded) = BoundedString::try_new(pattern.serialize())
                && allowed_origins.try_push(bounded).is_err()
            {
                break;
            }
        }
        Self {
            feature,
            matches_all: false,
            matches_opaque_src: decl.allowlist.matches_opaque_src,
            matches_self: decl.allowlist.self_if_matches.is_some(),
            allowed_origins,
        }
    }

    /// Validates and decodes this declaration against `self_origin`.
    pub fn to_site(
        &self,
        self_origin: &Origin,
        allow_wildcards: bool,
    ) -> Result<ParsedDeclaration, InvalidContainerPolicy> {
        let feature = PermissionsPolicyFeature::from_u8(self.feature)
            .ok_or(InvalidContainerPolicy::UnknownFeature(self.feature))?;
        if self.matches_all {
            if self.matches_opaque_src || self.matches_self || !self.allowed_origins.is_empty() {
                return Err(InvalidContainerPolicy::NonCanonicalMatchesAll);
            }
            return Ok(ParsedDeclaration {
                feature,
                allowlist: Allowlist::all(),
            });
        }
        let mut allowlist = Allowlist {
            matches_all: false,
            matches_opaque_src: self.matches_opaque_src,
            self_if_matches: self.matches_self.then(|| self_origin.clone()),
            allowed_origins: Vec::new(),
        };
        for raw in &self.allowed_origins {
            let pattern = OriginWithPossibleWildcards::parse(raw.as_str(), allow_wildcards)
                .ok_or(InvalidContainerPolicy::InvalidOrigin)?;
            allowlist.push_origin(pattern);
        }
        Ok(ParsedDeclaration { feature, allowlist })
    }
}

/// Renderer -> Browser bounded container policy parsed from `<iframe allow>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct WireContainerPolicy {
    pub declarations: BoundedVec<WirePolicyDeclaration, MAX_POLICY_DECLARATIONS>,
}

impl WireContainerPolicy {
    /// Empty container policy (zero declarations; 1 byte on the wire).
    pub const fn empty() -> Self {
        Self {
            declarations: BoundedVec::new(),
        }
    }

    /// Whether no feature declarations are present.
    pub fn is_empty(&self) -> bool {
        self.declarations.is_empty()
    }

    /// Encodes parsed `<iframe allow>` declarations into canonical bounded wire
    /// form (first occurrence wins on duplicate feature, wildcards omitted).
    pub fn from_site(declarations: &[ParsedDeclaration]) -> Self {
        let mut out = BoundedVec::new();
        let mut seen_bits: u64 = 0;
        for decl in declarations {
            let bit = decl.feature.bit();
            if (seen_bits & bit) != 0 {
                continue;
            }
            seen_bits |= bit;
            if out
                .try_push(WirePolicyDeclaration::from_site(decl, false))
                .is_err()
            {
                break;
            }
        }
        Self { declarations: out }
    }

    /// Validates an untrusted renderer container policy against `parent_origin`.
    pub fn to_site(
        &self,
        parent_origin: &Origin,
    ) -> Result<Vec<ParsedDeclaration>, InvalidContainerPolicy> {
        let mut parsed = Vec::with_capacity(self.declarations.len());
        let mut seen_bits: u64 = 0;
        for wire in &self.declarations {
            let decl = wire.to_site(parent_origin, false)?;
            let bit = decl.feature.bit();
            if (seen_bits & bit) != 0 {
                return Err(InvalidContainerPolicy::DuplicateFeature(decl.feature));
            }
            seen_bits |= bit;
            parsed.push(decl);
        }
        Ok(parsed)
    }
}

/// Browser -> Renderer bounded Permissions Policy committed with a document:
/// carries the browser-computed `inherited_bits` plus only the document's own
/// parsed HTTP `Permissions-Policy` header declarations (never any ancestor's
/// origin or header allowlist).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct WirePermissionsPolicy {
    pub inherited_bits: u64,
    pub header_policy: BoundedVec<WirePolicyDeclaration, MAX_POLICY_DECLARATIONS>,
}

impl Default for WirePermissionsPolicy {
    fn default() -> Self {
        Self {
            inherited_bits: PermissionsPolicyFeature::ALL_BITS,
            header_policy: BoundedVec::new(),
        }
    }
}

impl WirePermissionsPolicy {
    /// Encodes a browser-authoritative [`PermissionsPolicy`] for `CommitNavigation`.
    pub fn from_site(policy: &PermissionsPolicy) -> Self {
        let mut header_policy = BoundedVec::new();
        for decl in policy.header_policy() {
            if header_policy
                .try_push(WirePolicyDeclaration::from_site(decl, true))
                .is_err()
            {
                break;
            }
        }
        Self {
            inherited_bits: policy.inherited_bits(),
            header_policy,
        }
    }

    /// Reconstructs the document's [`PermissionsPolicy`] in the renderer for
    /// `document_origin`.
    pub fn to_site(&self, document_origin: Origin) -> PermissionsPolicy {
        let mut header_policy = Vec::with_capacity(self.header_policy.len());
        for wire in &self.header_policy {
            if let Ok(decl) = wire.to_site(&document_origin, true) {
                header_policy.push(decl);
            }
        }
        PermissionsPolicy::from_parts(document_origin, self.inherited_bits, header_policy)
    }
}

const _: () = assert!(WireContainerPolicy::IS_FULLY_BOUNDED);
const _: () = assert!(WirePermissionsPolicy::IS_FULLY_BOUNDED);
const _: () = assert!(WireContainerPolicy::MAX_WIRE_LEN < crate::bounded::MAX_MESSAGE_WIRE_LEN);
const _: () = assert!(WirePermissionsPolicy::MAX_WIRE_LEN < crate::bounded::MAX_MESSAGE_WIRE_LEN);

#[cfg(test)]
mod tests {
    use site::permissions_policy::{parse_allow_attribute, parse_header_value};

    use super::*;

    #[test]
    fn container_policy_validates_and_rejects_malformed_wire_inputs() {
        let opaque_parent = Origin::new_opaque();
        let parsed = parse_allow_attribute(
            "geolocation 'self' https://b.test; sync-xhr 'none'; screen-wake-lock *",
            &opaque_parent,
            None,
        );
        let wire = WireContainerPolicy::from_site(&parsed);
        let decoded = wire.to_site(&opaque_parent).unwrap();
        assert_eq!(decoded.len(), 3);
        assert_eq!(decoded[0].feature, PermissionsPolicyFeature::Geolocation);
        assert!(decoded[0].allowlist.self_if_matches == Some(opaque_parent.clone()));
        assert_eq!(decoded[0].allowlist.allowed_origins.len(), 1);
        assert_eq!(decoded[1].feature, PermissionsPolicyFeature::SyncXhr);
        assert!(!decoded[1].allowlist.matches_all);
        assert_eq!(decoded[2].feature, PermissionsPolicyFeature::ScreenWakeLock);
        assert!(decoded[2].allowlist.matches_all);

        // Unknown feature discriminant rejected.
        let mut bad_feature = WireContainerPolicy::empty();
        bad_feature
            .declarations
            .try_push(WirePolicyDeclaration {
                feature: 255,
                matches_all: false,
                matches_opaque_src: false,
                matches_self: false,
                allowed_origins: BoundedVec::new(),
            })
            .unwrap();
        assert_eq!(
            bad_feature.to_site(&opaque_parent),
            Err(InvalidContainerPolicy::UnknownFeature(255))
        );

        // Duplicate feature rejected.
        let mut dup_feature = WireContainerPolicy::empty();
        for _ in 0..2 {
            dup_feature
                .declarations
                .try_push(WirePolicyDeclaration {
                    feature: PermissionsPolicyFeature::Geolocation as u8,
                    matches_all: false,
                    matches_opaque_src: false,
                    matches_self: false,
                    allowed_origins: BoundedVec::new(),
                })
                .unwrap();
        }
        assert_eq!(
            dup_feature.to_site(&opaque_parent),
            Err(InvalidContainerPolicy::DuplicateFeature(
                PermissionsPolicyFeature::Geolocation
            ))
        );

        // Wildcard origin rejected in container policy.
        let mut bad_wild = WireContainerPolicy::empty();
        let mut origins = BoundedVec::new();
        origins
            .try_push(BoundedString::try_new("https://*.example.com".to_owned()).unwrap())
            .unwrap();
        bad_wild
            .declarations
            .try_push(WirePolicyDeclaration {
                feature: PermissionsPolicyFeature::Geolocation as u8,
                matches_all: false,
                matches_opaque_src: false,
                matches_self: false,
                allowed_origins: origins,
            })
            .unwrap();
        assert_eq!(
            bad_wild.to_site(&opaque_parent),
            Err(InvalidContainerPolicy::InvalidOrigin)
        );

        // Non-canonical `matches_all` rejected.
        let mut bad_canon = WireContainerPolicy::empty();
        bad_canon
            .declarations
            .try_push(WirePolicyDeclaration {
                feature: PermissionsPolicyFeature::Geolocation as u8,
                matches_all: true,
                matches_opaque_src: true,
                matches_self: false,
                allowed_origins: BoundedVec::new(),
            })
            .unwrap();
        assert_eq!(
            bad_canon.to_site(&opaque_parent),
            Err(InvalidContainerPolicy::NonCanonicalMatchesAll)
        );
    }

    #[test]
    fn permissions_policy_wire_round_trip_preserves_wildcards_and_bits() {
        let doc_origin = Origin::new_opaque();
        let header = parse_header_value(
            r#"geolocation=(self "https://*.example.com"), sync-xhr=()"#,
            &doc_origin,
        );
        let policy = PermissionsPolicy::from_parts(
            doc_origin.clone(),
            PermissionsPolicyFeature::Geolocation.bit()
                | PermissionsPolicyFeature::ScreenWakeLock.bit(),
            header,
        );
        let wire = WirePermissionsPolicy::from_site(&policy);
        let mut encoded = Vec::new();
        ipc::codec::encode(&wire, &mut ipc::codec::NoRegions, &mut encoded).unwrap();
        let decoded_wire: WirePermissionsPolicy =
            ipc::codec::decode(&encoded, &mut ipc::codec::NoRegions).unwrap();
        let restored = decoded_wire.to_site(doc_origin);
        assert_eq!(restored, policy);
        assert!(restored.is_feature_enabled(PermissionsPolicyFeature::Geolocation));
        assert!(restored.is_feature_enabled(PermissionsPolicyFeature::ScreenWakeLock));
        assert!(!restored.is_feature_enabled(PermissionsPolicyFeature::SyncXhr));
        assert!(!restored.is_feature_enabled(PermissionsPolicyFeature::CrossOriginIsolated));
    }
}
