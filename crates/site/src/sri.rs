//! Subresource Integrity (W3C SRI; Blink's
//! `third_party/blink/renderer/platform/loader/subresource_integrity.cc`):
//! parsing an `integrity` metadata string into recognized SHA-256 / SHA-384 /
//! SHA-512 hash entries, selecting the strongest algorithm set, comparing a
//! caller-computed digest against it, and formatting Chromium-style console
//! error messages.
//!
//! `site` keeps no cryptography dependency: digest computation stays on the
//! renderer side (`webcrypto::digest`), while this module handles parsing and
//! comparison for both SRI checks and CSP3 external-script hash allowlisting.
//!
//! All non-test code is strictly panic-free (`unwrap_used`, `expect_used`,
//! `indexing_slicing`, `panic`, `unreachable` warned).

#![cfg_attr(
    not(test),
    warn(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unreachable,
    )
)]

use base64::Engine as _;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};

/// A cryptographic hash algorithm recognized by CSP and SRI, ordered from
/// weakest to strongest per W3C SRI §3.3.1 (`Sha256 < Sha384 < Sha512`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HashAlgorithm {
    Sha256,
    Sha384,
    Sha512,
}

impl HashAlgorithm {
    /// Human-readable algorithm label used in Chromium's SRI console messages.
    #[must_use]
    pub const fn sri_name(self) -> &'static str {
        match self {
            Self::Sha256 => "SHA-256",
            Self::Sha384 => "SHA-384",
            Self::Sha512 => "SHA-512",
        }
    }
}

/// A parsed hash expression (`sha256-…`, `sha384-…`, or `sha512-…`): shared
/// between CSP hash sources and SRI metadata entries.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Hash {
    pub algorithm: HashAlgorithm,
    pub digest: Vec<u8>,
}

/// Reason a Subresource Integrity check blocked a response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntegrityFailure {
    /// The response is not CORS-same-origin (opaque or opaque-redirect) or has
    /// a null body, so integrity cannot be enforced without leaking content.
    Ineligible,
    /// None of the strongest-algorithm digests matched the computed digest of
    /// the response bytes.
    Mismatch {
        algorithm: HashAlgorithm,
        actual_base64: String,
    },
}

/// Shared base64/base64url decoder for CSP and SRI digests: accepts URL-safe
/// alphabet (after translating `+`/`/` to `-`/`_`), indifferent padding, and
/// trailing spare bits (matching Chromium's `Base64UrlDecode` with
/// `IGNORE_PADDING`).
pub(crate) const HASH_ENGINE: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// `text` without `prefix` before it, matching ASCII case-insensitively.
pub(crate) fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .and_then(|_| text.get(prefix.len()..))
}

/// Chromium's `IsBase64`: at least one base64 or base64url data character
/// followed by at most two trailing `=` padding characters.
pub(crate) fn is_base64(text: &str) -> bool {
    let data = text.trim_end_matches('=');
    !data.is_empty()
        && text.len().saturating_sub(data.len()) <= 2
        && data
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '_' | '/'))
}

/// Decodes a validated base64 or base64url digest string to raw bytes.
pub(crate) fn decode_base64_digest(text: &str) -> Option<Vec<u8>> {
    if !is_base64(text) {
        return None;
    }
    HASH_ENGINE
        .decode(text.replace('+', "-").replace('/', "_"))
        .ok()
}

/// Parses an SRI `integrity` attribute or `RequestInit.integrity` string per
/// W3C SRI §3.3.2 ("Parse metadata") and Blink's
/// `SubresourceIntegrity::ParseAttribute`:
/// - splits on ASCII whitespace,
/// - strips any `?options` suffix at the first `?`,
/// - matches `sha256-`, `sha384-`, `sha512-` ASCII case-insensitively (without
///   the CSP-only `sha-256-` form),
/// - ignores unknown algorithms and tokens whose digest part fails base64
///   syntax validation, and
/// - retains syntactically valid digests whose length is `1 mod 4` as an
///   unmatchable empty byte vector so they still participate in strongest-
///   algorithm selection and fail verification rather than silently turning
///   into "no metadata".
#[must_use]
pub fn parse_metadata(raw: &str) -> Vec<Hash> {
    const PREFIXES: [(&str, HashAlgorithm); 3] = [
        ("sha256-", HashAlgorithm::Sha256),
        ("sha384-", HashAlgorithm::Sha384),
        ("sha512-", HashAlgorithm::Sha512),
    ];

    let mut parsed = Vec::new();
    for token in raw.split(|c: char| c.is_ascii_whitespace()) {
        if token.is_empty() {
            continue;
        }
        let expr = token.split_once('?').map_or(token, |(head, _)| head);
        let Some((algorithm, digest_str)) = PREFIXES.into_iter().find_map(|(prefix, algorithm)| {
            strip_prefix_ignore_case(expr, prefix).map(|rest| (algorithm, rest))
        }) else {
            continue;
        };
        if !is_base64(digest_str) {
            continue;
        }
        // Standard SHA-256/384/512 digests are 32/48/64 bytes, never 0 bytes;
        // keeping an empty Vec on `len % 4 == 1` preserves the entry so it
        // participates in strongest-algorithm selection and fails matching.
        let digest = HASH_ENGINE
            .decode(digest_str.replace('+', "-").replace('/', "_"))
            .unwrap_or_default();
        parsed.push(Hash { algorithm, digest });
    }
    parsed
}

/// Whether `raw` contains at least one recognized SRI hash expression.
#[must_use]
pub fn has_valid_metadata(raw: &str) -> bool {
    !parse_metadata(raw).is_empty()
}

/// Returns the strongest hash algorithm present in `metadata` (`Sha512 >
/// Sha384 > Sha256`), or `None` when `metadata` is empty.
#[must_use]
pub fn strongest_algorithm(metadata: &[Hash]) -> Option<HashAlgorithm> {
    metadata.iter().map(|entry| entry.algorithm).max()
}

/// Returns whether any entry of `algorithm` in `metadata` has `digest ==
/// actual_digest`.
#[must_use]
pub fn verify_digest(metadata: &[Hash], algorithm: HashAlgorithm, actual_digest: &[u8]) -> bool {
    metadata
        .iter()
        .any(|entry| entry.algorithm == algorithm && entry.digest == actual_digest)
}

/// Runs W3C SRI §3.3.3 ("Do bytes match metadataList?") against `metadata`:
/// - empty `metadata` (no recognized hashes) passes immediately without calling
///   `compute_digest`,
/// - `opaque` responses fail with [`IntegrityFailure::Ineligible`] without
///   hashing,
/// - otherwise computes the digest of the strongest algorithm once via
///   `compute_digest` and succeeds iff any strongest-algorithm entry matches.
pub fn check_integrity(
    metadata: &[Hash],
    opaque: bool,
    compute_digest: impl FnOnce(HashAlgorithm) -> Vec<u8>,
) -> Result<(), IntegrityFailure> {
    let Some(algorithm) = strongest_algorithm(metadata) else {
        return Ok(());
    };
    if opaque {
        return Err(IntegrityFailure::Ineligible);
    }
    let actual = compute_digest(algorithm);
    if verify_digest(metadata, algorithm, &actual) {
        Ok(())
    } else {
        Err(IntegrityFailure::Mismatch {
            algorithm,
            actual_base64: base64::engine::general_purpose::STANDARD.encode(actual),
        })
    }
}

/// Formats a Chromium-style console error message for an SRI failure
/// (Blink's `SubresourceIntegrity::GetErrorMessage`).
#[must_use]
pub fn console_error_message(url: &str, failure: &IntegrityFailure) -> String {
    match failure {
        IntegrityFailure::Ineligible => format!(
            "Subresource Integrity: The resource '{url}' has an integrity attribute, but the resource requires the request to be CORS enabled to check the integrity, and it is not. The resource has been blocked because the integrity cannot be enforced."
        ),
        IntegrityFailure::Mismatch {
            algorithm,
            actual_base64,
        } => format!(
            "Failed to find a valid digest in the 'integrity' attribute for resource '{url}' with computed {} integrity '{actual_base64}'. The resource has been blocked.",
            algorithm.sri_name()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    #[test]
    fn parses_algorithms_case_insensitively_and_rejects_csp_dashed_form() {
        let digest = [0xABu8; 32];
        let encoded = b64(&digest);
        for prefix in ["sha256-", "SHA256-", "ShA256-"] {
            let parsed = parse_metadata(&format!("{prefix}{encoded}"));
            assert_eq!(
                parsed,
                vec![Hash {
                    algorithm: HashAlgorithm::Sha256,
                    digest: digest.to_vec(),
                }]
            );
        }
        assert!(parse_metadata(&format!("sha-256-{encoded}")).is_empty());
        assert!(parse_metadata(&format!("sha-384-{encoded}")).is_empty());
        assert!(parse_metadata(&format!("sha-512-{encoded}")).is_empty());
    }

    #[test]
    fn ignores_malformed_and_unknown_tokens_and_strips_options() {
        for empty in [
            "",
            "   \t\n\x0C\r  ",
            "sha256-...",
            "?-=",
            "-hash",
            "sha256-",
            "sha256",
            "-",
            "-?",
            "foo666-U9WYDtBWkcHx13+9UKk/3Q5eoqDc4YGxYb07EPWzb9E=",
            "sha256-dOxReWMnMSPfUvxEbBqIrjNh8ZN8n05j7h3JmhF8gQc=%",
            "sha256-abc=def",
            "sha256-abc===",
            "sha256-===",
        ] {
            assert!(
                parse_metadata(empty).is_empty(),
                "expected empty metadata for {empty:?}"
            );
            assert!(!has_valid_metadata(empty), "{empty:?}");
        }

        let digest = [0x11u8; 32];
        let token = format!("sha256-{}?foo=bar?spam=eggs", b64(&digest));
        assert_eq!(
            parse_metadata(&token),
            vec![Hash {
                algorithm: HashAlgorithm::Sha256,
                digest: digest.to_vec(),
            }]
        );
    }

    #[test]
    fn accepts_base64url_and_missing_padding() {
        let standard = "sha512-D6yns0qxG0E7+TwkevZ4Jt5t7Iy3ugmAajG/dlf6Pado1JqTyneKXICDiqFIkLMRExgtvg8PlxbKTkYfRejSOg==";
        let no_pad = "sha512-D6yns0qxG0E7+TwkevZ4Jt5t7Iy3ugmAajG/dlf6Pado1JqTyneKXICDiqFIkLMRExgtvg8PlxbKTkYfRejSOg";
        let url_safe = "sha512-D6yns0qxG0E7-TwkevZ4Jt5t7Iy3ugmAajG_dlf6Pado1JqTyneKXICDiqFIkLMRExgtvg8PlxbKTkYfRejSOg==";
        let url_safe_no_pad = "sha512-D6yns0qxG0E7-TwkevZ4Jt5t7Iy3ugmAajG_dlf6Pado1JqTyneKXICDiqFIkLMRExgtvg8PlxbKTkYfRejSOg";

        let expected = parse_metadata(standard);
        assert_eq!(expected.len(), 1);
        assert_eq!(expected[0].digest.len(), 64);
        assert_eq!(parse_metadata(no_pad), expected);
        assert_eq!(parse_metadata(url_safe), expected);
        assert_eq!(parse_metadata(url_safe_no_pad), expected);
    }

    #[test]
    fn retains_short_or_unpadded_mod1_tokens_so_they_fail_verification() {
        let short = parse_metadata("sha384-doesnotmatch");
        assert_eq!(short.len(), 1);
        assert_eq!(short[0].algorithm, HashAlgorithm::Sha384);

        let mod1 = parse_metadata("sha256-a");
        assert_eq!(mod1.len(), 1);
        assert_eq!(mod1[0].algorithm, HashAlgorithm::Sha256);
        assert!(mod1[0].digest.is_empty());

        let result = check_integrity(&mod1, false, |_| vec![0x22; 32]);
        assert!(matches!(result, Err(IntegrityFailure::Mismatch { .. })));
    }

    #[test]
    fn strongest_algorithm_wins_over_weaker_match() {
        let good256 = vec![0x01; 32];
        let good384 = vec![0x02; 48];
        let good512 = vec![0x03; 64];
        let bad256 = vec![0xAA; 32];
        let bad512 = vec![0xBB; 64];

        // Strong valid beats weak invalid.
        let meta = parse_metadata(&format!("sha256-{} sha384-{}", b64(&bad256), b64(&good384)));
        assert_eq!(strongest_algorithm(&meta), Some(HashAlgorithm::Sha384));
        assert!(
            check_integrity(&meta, false, |alg| {
                assert_eq!(alg, HashAlgorithm::Sha384);
                good384.clone()
            })
            .is_ok()
        );

        // Strong invalid beats weak valid.
        let meta = parse_metadata(&format!("sha512-{} sha256-{}", b64(&bad512), b64(&good256)));
        assert_eq!(strongest_algorithm(&meta), Some(HashAlgorithm::Sha512));
        let err = check_integrity(&meta, false, |alg| {
            assert_eq!(alg, HashAlgorithm::Sha512);
            good512.clone()
        })
        .unwrap_err();
        assert_eq!(
            err,
            IntegrityFailure::Mismatch {
                algorithm: HashAlgorithm::Sha512,
                actual_base64: b64(&good512),
            }
        );

        // Any match among equal-strength entries passes.
        let meta = parse_metadata(&format!("sha512-{} sha512-{}", b64(&bad512), b64(&good512)));
        assert!(check_integrity(&meta, false, |_| good512.clone()).is_ok());
    }

    #[test]
    fn opaque_response_fails_for_valid_metadata_and_empty_metadata_skips_hashing() {
        let mut called = false;
        assert!(
            check_integrity(&[], true, |_| {
                called = true;
                Vec::new()
            })
            .is_ok()
        );
        assert!(!called);

        let meta = parse_metadata(&format!("sha256-{}", b64(&[0x55; 32])));
        let err = check_integrity(&meta, true, |_| {
            called = true;
            Vec::new()
        })
        .unwrap_err();
        assert_eq!(err, IntegrityFailure::Ineligible);
        assert!(!called);

        let msg = console_error_message("https://cdn.example/a.js", &err);
        assert!(msg.contains("requires the request to be CORS enabled"));
        assert!(msg.contains("https://cdn.example/a.js"));

        let mismatch = IntegrityFailure::Mismatch {
            algorithm: HashAlgorithm::Sha384,
            actual_base64: "abc".to_owned(),
        };
        let msg = console_error_message("https://cdn.example/a.js", &mismatch);
        assert!(msg.contains("computed SHA-384 integrity 'abc'"));
    }
}
