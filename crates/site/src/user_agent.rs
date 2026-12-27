//! Single-source User-Agent string, structured User-Agent Client Hints
//! metadata, RFC 8941 `Accept-CH` parsing, and `Accept-Language` formatting
//! (Chromium's `components/embedder_support/user_agent_utils.cc`,
//! `third_party/blink/common/user_agent/user_agent_metadata.cc`, and
//! `net::HttpUtil::GenerateAcceptLanguageHeader`).
//!
//! Shared across `site`, `net`, `browser`, `dom_api`, and `dom_js` so HTTP
//! headers (`User-Agent`, `Sec-CH-UA*`, `Accept-Language`) and DOM getters
//! (`navigator.userAgent`, `navigator.languages`, `navigator.userAgentData`)
//! always report identical values.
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

use crate::permissions_policy::PermissionsPolicyFeature;
use crate::structured_headers::{self, Member};

/// Product brand reported in the `User-Agent` string and UA Client Hints
/// (`Sec-CH-UA`, `Sec-CH-UA-Full-Version-List`, `navigator.userAgentData`).
pub const PRODUCT_BRAND: &str = "Machopo";

/// Product version reported alongside [`PRODUCT_BRAND`] in the `User-Agent`
/// string, kept in sync with the workspace `Cargo.toml`.
pub const PRODUCT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The Chrome milestone of the V8 machopo links: V8 `M.m` ships in Chrome
/// `M m`. A test of `dom_js`'s holds this constant to the version V8 says it
/// is.
pub const CHROME_MAJOR: u32 = 160;

/// Default language preference list shared by `navigator.language`,
/// `navigator.languages`, and HTTP `Accept-Language`.
pub const DEFAULT_LANGUAGES: &[&str] = &["en-US", "en"];

/// Hybrid reduced `User-Agent` string for this build target (Chromium's
/// `embedder_support::GetUserAgent`).
///
/// Identifies machopo explicitly (`Machopo/<version>`) while keeping the
/// standard `AppleWebKit`/`Chrome`/`Safari` compatibility tokens so sites do
/// not serve degraded pages or reject machopo as a spoofed Google Chrome.
#[must_use]
pub fn user_agent() -> String {
    format!(
        "Mozilla/5.0 ({}) {PRODUCT_BRAND}/{PRODUCT_VERSION} AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{CHROME_MAJOR}.0.0.0 Safari/537.36",
        reduced_ua_platform()
    )
}

/// The reduced UA's frozen platform token (Chromium's `GetUnifiedPlatform`).
#[must_use]
const fn reduced_ua_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "Macintosh; Intel Mac OS X 10_15_7"
    } else if cfg!(target_os = "windows") {
        "Windows NT 10.0; Win64; x64"
    } else {
        "X11; Linux x86_64"
    }
}

/// Formats an ordered language list into an HTTP `Accept-Language` header
/// value with Chromium-style q-values (Chromium's
/// `net::HttpUtil::GenerateAcceptLanguageHeader`), e.g.
/// `["en-US", "en"]` -> `"en-US,en;q=0.9"`.
#[must_use]
pub fn format_accept_language(languages: &[&str]) -> String {
    let mut out = String::new();
    let mut written: u8 = 0;
    for raw in languages {
        let lang = raw.trim();
        if lang.is_empty() {
            continue;
        }
        // Chromium stops after 10 entries (q = 1.0 down to 0.1).
        if written >= 10 {
            break;
        }
        if written > 0 {
            out.push(',');
        }
        out.push_str(lang);
        if written > 0 {
            let tenths = 10_u8.saturating_sub(written);
            out.push_str(";q=0.");
            out.push(char::from(b'0'.saturating_add(tenths)));
        }
        written = written.saturating_add(1);
    }
    out
}

/// Default `Accept-Language` header value (`"en-US,en;q=0.9"`).
#[must_use]
pub fn default_accept_language() -> String {
    format_accept_language(DEFAULT_LANGUAGES)
}

/// One `(brand, version)` pair in `Sec-CH-UA` / `Sec-CH-UA-Full-Version-List`
/// and `NavigatorUAData.brands` (Chromium's `blink::UserAgentBrandVersion`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrandVersion {
    pub brand: String,
    pub version: String,
}

/// Structured User-Agent metadata backing both HTTP `Sec-CH-UA*` headers and
/// `navigator.userAgentData` (Chromium's `blink::UserAgentMetadata`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserAgentMetadata {
    pub brands: Vec<BrandVersion>,
    pub full_version_list: Vec<BrandVersion>,
    pub full_version: String,
    pub platform: String,
    pub platform_version: String,
    pub architecture: String,
    pub bitness: String,
    pub model: String,
    pub mobile: bool,
    pub wow64: bool,
    pub form_factors: Vec<String>,
}

impl UserAgentMetadata {
    /// Default metadata for the current compilation target, aligned with
    /// [`user_agent`] and pure-safe constant platform versions (Windows
    /// `"15.0.0"`, macOS `"15.0.0"`, Linux `""`).
    #[must_use]
    pub fn default_for_platform() -> Self {
        let major = CHROME_MAJOR.to_string();
        let full_version = format!("{CHROME_MAJOR}.0.0.0");
        let brands = generate_brand_version_list(CHROME_MAJOR, PRODUCT_BRAND, &major, false);
        let full_version_list =
            generate_brand_version_list(CHROME_MAJOR, PRODUCT_BRAND, &full_version, true);
        Self {
            brands,
            full_version_list,
            full_version,
            platform: ch_platform().to_owned(),
            platform_version: ch_platform_version().to_owned(),
            architecture: ch_architecture().to_owned(),
            bitness: ch_bitness().to_owned(),
            model: String::new(),
            mobile: false,
            wow64: false,
            form_factors: vec!["Desktop".to_owned()],
        }
    }

    /// Serializes `hint` into its RFC 8941 Structured Field header value.
    #[must_use]
    pub fn format_header(&self, hint: ClientHint) -> String {
        match hint {
            ClientHint::Ua => format_brand_list(&self.brands),
            ClientHint::UaMobile => format_sf_bool(self.mobile),
            ClientHint::UaPlatform => format_sf_string(&self.platform),
            ClientHint::UaArch => format_sf_string(&self.architecture),
            ClientHint::UaBitness => format_sf_string(&self.bitness),
            ClientHint::UaFullVersion => format_sf_string(&self.full_version),
            ClientHint::UaFullVersionList => format_brand_list(&self.full_version_list),
            ClientHint::UaModel => format_sf_string(&self.model),
            ClientHint::UaPlatformVersion => format_sf_string(&self.platform_version),
            ClientHint::UaWow64 => format_sf_bool(self.wow64),
            ClientHint::UaFormFactors => format_sf_string_list(&self.form_factors),
        }
    }
}

#[must_use]
const fn ch_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "windows") {
        "Windows"
    } else {
        "Linux"
    }
}

#[must_use]
const fn ch_platform_version() -> &'static str {
    if cfg!(target_os = "windows") || cfg!(target_os = "macos") {
        "15.0.0"
    } else {
        ""
    }
}

#[must_use]
const fn ch_architecture() -> &'static str {
    if cfg!(any(target_arch = "x86", target_arch = "x86_64")) {
        "x86"
    } else if cfg!(any(target_arch = "arm", target_arch = "aarch64")) {
        "arm"
    } else {
        ""
    }
}

#[must_use]
const fn ch_bitness() -> &'static str {
    if cfg!(target_pointer_width = "64") {
        "64"
    } else if cfg!(target_pointer_width = "32") {
        "32"
    } else {
        ""
    }
}

/// Chromium's official GREASE algorithm (`GenerateBrandVersionList` in
/// `components/embedder_support/user_agent_utils.cc`): deterministically
/// permutes the GREASE brand, `"Chromium"`, and `product_brand` from `seed`.
#[must_use]
pub fn generate_brand_version_list(
    seed: u32,
    product_brand: &str,
    version: &str,
    full_version: bool,
) -> Vec<BrandVersion> {
    let char1 = grease_char(seed % 11);
    let char2 = grease_char((seed.wrapping_add(1)) % 11);
    let grease_ver = match seed % 3 {
        0 => "8",
        1 => "99",
        _ => "24",
    };
    let grease = BrandVersion {
        brand: format!("Not{char1}A{char2}Brand"),
        version: if full_version {
            format!("{grease_ver}.0.0.0")
        } else {
            grease_ver.to_owned()
        },
    };
    let chromium = BrandVersion {
        brand: "Chromium".to_owned(),
        version: version.to_owned(),
    };
    let product = BrandVersion {
        brand: product_brand.to_owned(),
        version: version.to_owned(),
    };

    // Chromium `kOrders` mapping: `order[0]` is grease's slot, `order[1]` is
    // Chromium's slot, `order[2]` is product's slot.
    match seed % 6 {
        0 => vec![grease, chromium, product],
        1 => vec![grease, product, chromium],
        2 => vec![chromium, grease, product],
        3 => vec![product, grease, chromium],
        4 => vec![chromium, product, grease],
        _ => vec![product, chromium, grease],
    }
}

#[must_use]
const fn grease_char(index: u32) -> char {
    match index {
        0 => ' ',
        1 => '(',
        2 => ':',
        3 => '-',
        4 => '.',
        5 => '/',
        6 => ')',
        7 => ';',
        8 => '=',
        9 => '?',
        _ => '_',
    }
}

fn format_sf_bool(value: bool) -> String {
    if value {
        "?1".to_owned()
    } else {
        "?0".to_owned()
    }
}

/// Serializes `value` as an RFC 8941 String (`"..."`), escaping `\` and `"`
/// and stripping non-printable/non-ASCII bytes that violate RFC 8941 §3.3.3.
fn format_sf_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len().saturating_add(2));
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\x20'..='\x7e' => out.push(ch),
            _ => {}
        }
    }
    out.push('"');
    out
}

fn format_sf_string_list(values: &[String]) -> String {
    let mut out = String::new();
    for (i, value) in values.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&format_sf_string(value));
    }
    out
}

fn format_brand_list(brands: &[BrandVersion]) -> String {
    let mut out = String::new();
    for (i, entry) in brands.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&format_sf_string(&entry.brand));
        out.push_str(";v=");
        out.push_str(&format_sf_string(&entry.version));
    }
    out
}

/// Supported User-Agent Client Hint HTTP request headers (WICG UA-CH,
/// Chromium's `network::mojom::WebClientHintsType` UA subset).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ClientHint {
    Ua = 0,
    UaMobile = 1,
    UaPlatform = 2,
    UaArch = 3,
    UaBitness = 4,
    UaFullVersion = 5,
    UaFullVersionList = 6,
    UaModel = 7,
    UaPlatformVersion = 8,
    UaWow64 = 9,
    UaFormFactors = 10,
}

impl ClientHint {
    /// All 11 supported UA Client Hints in canonical order.
    pub const ALL: &'static [Self] = &[
        Self::Ua,
        Self::UaMobile,
        Self::UaPlatform,
        Self::UaArch,
        Self::UaBitness,
        Self::UaFullVersion,
        Self::UaFullVersionList,
        Self::UaModel,
        Self::UaPlatformVersion,
        Self::UaWow64,
        Self::UaFormFactors,
    ];

    /// The 3 low-entropy UA Client Hints sent by default on trustworthy URLs.
    pub const LOW_ENTROPY: &'static [Self] = &[Self::Ua, Self::UaMobile, Self::UaPlatform];

    /// The 8 high-entropy UA Client Hints sent only after `Accept-CH` opt-in
    /// and (cross-origin) Permissions Policy delegation.
    pub const HIGH_ENTROPY: &'static [Self] = &[
        Self::UaArch,
        Self::UaBitness,
        Self::UaFullVersion,
        Self::UaFullVersionList,
        Self::UaModel,
        Self::UaPlatformVersion,
        Self::UaWow64,
        Self::UaFormFactors,
    ];

    /// Lowercase HTTP request header name.
    #[must_use]
    pub const fn header_name(self) -> &'static str {
        match self {
            Self::Ua => "sec-ch-ua",
            Self::UaMobile => "sec-ch-ua-mobile",
            Self::UaPlatform => "sec-ch-ua-platform",
            Self::UaArch => "sec-ch-ua-arch",
            Self::UaBitness => "sec-ch-ua-bitness",
            Self::UaFullVersion => "sec-ch-ua-full-version",
            Self::UaFullVersionList => "sec-ch-ua-full-version-list",
            Self::UaModel => "sec-ch-ua-model",
            Self::UaPlatformVersion => "sec-ch-ua-platform-version",
            Self::UaWow64 => "sec-ch-ua-wow64",
            Self::UaFormFactors => "sec-ch-ua-form-factors",
        }
    }

    /// Parses an `Accept-CH` token ASCII case-insensitively.
    #[must_use]
    pub fn from_header_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("sec-ch-ua") {
            Some(Self::Ua)
        } else if name.eq_ignore_ascii_case("sec-ch-ua-mobile") {
            Some(Self::UaMobile)
        } else if name.eq_ignore_ascii_case("sec-ch-ua-platform") {
            Some(Self::UaPlatform)
        } else if name.eq_ignore_ascii_case("sec-ch-ua-arch") {
            Some(Self::UaArch)
        } else if name.eq_ignore_ascii_case("sec-ch-ua-bitness") {
            Some(Self::UaBitness)
        } else if name.eq_ignore_ascii_case("sec-ch-ua-full-version") {
            Some(Self::UaFullVersion)
        } else if name.eq_ignore_ascii_case("sec-ch-ua-full-version-list") {
            Some(Self::UaFullVersionList)
        } else if name.eq_ignore_ascii_case("sec-ch-ua-model") {
            Some(Self::UaModel)
        } else if name.eq_ignore_ascii_case("sec-ch-ua-platform-version") {
            Some(Self::UaPlatformVersion)
        } else if name.eq_ignore_ascii_case("sec-ch-ua-wow64") {
            Some(Self::UaWow64)
        } else if name.eq_ignore_ascii_case("sec-ch-ua-form-factors") {
            Some(Self::UaFormFactors)
        } else {
            None
        }
    }

    /// Corresponding Permissions Policy feature governing delegation of this hint.
    #[must_use]
    pub const fn permissions_policy_feature(self) -> PermissionsPolicyFeature {
        match self {
            Self::Ua => PermissionsPolicyFeature::ChUa,
            Self::UaMobile => PermissionsPolicyFeature::ChUaMobile,
            Self::UaPlatform => PermissionsPolicyFeature::ChUaPlatform,
            Self::UaArch => PermissionsPolicyFeature::ChUaArch,
            Self::UaBitness => PermissionsPolicyFeature::ChUaBitness,
            Self::UaFullVersion => PermissionsPolicyFeature::ChUaFullVersion,
            Self::UaFullVersionList => PermissionsPolicyFeature::ChUaFullVersionList,
            Self::UaModel => PermissionsPolicyFeature::ChUaModel,
            Self::UaPlatformVersion => PermissionsPolicyFeature::ChUaPlatformVersion,
            Self::UaWow64 => PermissionsPolicyFeature::ChUaWow64,
            Self::UaFormFactors => PermissionsPolicyFeature::ChUaFormFactors,
        }
    }

    /// Whether this hint is a low-entropy hint sent by default.
    #[must_use]
    pub const fn is_low_entropy(self) -> bool {
        matches!(self, Self::Ua | Self::UaMobile | Self::UaPlatform)
    }

    /// Bit position inside [`ClientHintMask`].
    #[must_use]
    pub const fn bit(self) -> u16 {
        1_u16 << (self as u8)
    }
}

/// Compact 11-bit set of [`ClientHint`] values (used for `Accept-CH` storage).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ClientHintMask(u16);

impl ClientHintMask {
    pub const EMPTY: Self = Self(0);
    pub const LOW_ENTROPY: Self =
        Self(ClientHint::Ua.bit() | ClientHint::UaMobile.bit() | ClientHint::UaPlatform.bit());
    const HIGH_ENTROPY_BITS: u16 = ClientHint::UaArch.bit()
        | ClientHint::UaBitness.bit()
        | ClientHint::UaFullVersion.bit()
        | ClientHint::UaFullVersionList.bit()
        | ClientHint::UaModel.bit()
        | ClientHint::UaPlatformVersion.bit()
        | ClientHint::UaWow64.bit()
        | ClientHint::UaFormFactors.bit();

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[must_use]
    pub const fn contains(self, hint: ClientHint) -> bool {
        (self.0 & hint.bit()) != 0
    }

    pub fn insert(&mut self, hint: ClientHint) {
        self.0 |= hint.bit();
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Retains only the 8 high-entropy hint bits.
    #[must_use]
    pub const fn high_entropy_only(self) -> Self {
        Self(self.0 & Self::HIGH_ENTROPY_BITS)
    }
}

/// Parses one combined RFC 8941 Structured List `Accept-CH` header value into
/// a [`ClientHintMask`].
///
/// Returns `Some(ClientHintMask::EMPTY)` for an empty list, `Some(mask)` for
/// a syntactically valid list (ignoring unknown tokens and non-token items),
/// and `None` when the input violates RFC 8941 List syntax.
#[must_use]
pub fn parse_accept_ch_value(value: &str) -> Option<ClientHintMask> {
    let members = structured_headers::parse_list(value)?;
    let mut mask = ClientHintMask::EMPTY;
    for member in members {
        if let Member::Item(item) = member
            && let Some(token) = item.item.as_token()
            && let Some(hint) = ClientHint::from_header_name(token)
        {
            mask.insert(hint);
        }
    }
    Some(mask)
}

/// Inspects HTTP response `headers` for `Accept-CH` header lines (RFC 8942,
/// Chromium's `ParseClientHintsHeader`):
/// - Returns `None` when no `Accept-CH` header is present (existing persisted
///   hints for the origin must be left untouched).
/// - Returns `Some(mask)` when at least one `Accept-CH` header is present,
///   joining all values per RFC 9110 §5.3 (preserving empty field lines so a
///   mix of empty and non-empty `Accept-CH` headers fails RFC 8941 parsing and
///   yields `Some(ClientHintMask::EMPTY)` to clear stored hints).
#[must_use]
pub fn parse_accept_ch_response(headers: &[(String, String)]) -> Option<ClientHintMask> {
    let mut found = false;
    let combined = structured_headers::join_header_values(headers.iter().filter_map(|(n, v)| {
        if n.eq_ignore_ascii_case("accept-ch") {
            found = true;
            Some(v.trim_matches(|c| matches!(c, ' ' | '\t')))
        } else {
            None
        }
    }));
    if !found {
        return None;
    }
    Some(parse_accept_ch_value(&combined).unwrap_or(ClientHintMask::EMPTY))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_agent_names_machopo_and_the_chrome_of_its_v8() {
        let agent = user_agent();
        assert!(agent.starts_with("Mozilla/5.0 ("), "{agent}");
        assert!(
            agent.ends_with(&format!(
                ") {PRODUCT_BRAND}/{PRODUCT_VERSION} AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{CHROME_MAJOR}.0.0.0 Safari/537.36"
            )),
            "{agent}"
        );
    }

    #[test]
    fn grease_brand_generation_matches_chromium_algorithm() {
        // Seed 152: 152%11=9 ('?'), 153%11=10 ('_'), 152%3=2 ("24"), 152%6=2 -> [Chromium, Grease, Product]
        let list = generate_brand_version_list(152, "Google Chrome", "152", false);
        assert_eq!(
            list,
            vec![
                BrandVersion {
                    brand: "Chromium".to_owned(),
                    version: "152".to_owned(),
                },
                BrandVersion {
                    brand: "Not?A_Brand".to_owned(),
                    version: "24".to_owned(),
                },
                BrandVersion {
                    brand: "Google Chrome".to_owned(),
                    version: "152".to_owned(),
                },
            ]
        );
        // Full version appends `.0.0.0` to GREASE version too.
        let full = generate_brand_version_list(152, "Google Chrome", "152.0.0.0", true);
        assert_eq!(full[1].version, "24.0.0.0");

        // Chrome for Testing 160's `navigator.userAgentData` has this one.
        let grease = &generate_brand_version_list(160, "Google Chrome", "160", false)[2];
        assert_eq!(
            (grease.brand.as_str(), grease.version.as_str()),
            ("Not)A;Brand", "99")
        );

        // All 6 permutations & 11 char slots remain distinct, non-empty, and < 32 chars.
        for seed in 0..66_u32 {
            let entries = generate_brand_version_list(seed, "Google Chrome", "152", false);
            assert_eq!(entries.len(), 3);
            assert!(entries.iter().any(|b| b.brand == "Chromium"));
            assert!(entries.iter().any(|b| b.brand == "Google Chrome"));
            assert!(entries.iter().all(|b| b.brand.len() < 32));
        }
    }

    #[test]
    fn format_all_eleven_client_hint_headers() {
        // A given version's: the brands' order and the made-up one among them
        // go by the version.
        let meta = UserAgentMetadata {
            brands: generate_brand_version_list(152, PRODUCT_BRAND, "152", false),
            full_version_list: generate_brand_version_list(152, PRODUCT_BRAND, "152.0.0.0", true),
            full_version: "152.0.0.0".to_owned(),
            ..UserAgentMetadata::default_for_platform()
        };
        assert_eq!(
            meta.format_header(ClientHint::Ua),
            "\"Chromium\";v=\"152\", \"Not?A_Brand\";v=\"24\", \"Machopo\";v=\"152\""
        );
        assert_eq!(
            meta.format_header(ClientHint::UaFullVersionList),
            "\"Chromium\";v=\"152.0.0.0\", \"Not?A_Brand\";v=\"24.0.0.0\", \"Machopo\";v=\"152.0.0.0\""
        );
        assert_eq!(meta.format_header(ClientHint::UaMobile), "?0");
        assert_eq!(meta.format_header(ClientHint::UaWow64), "?0");
        assert_eq!(
            meta.format_header(ClientHint::UaFullVersion),
            "\"152.0.0.0\""
        );
        assert_eq!(meta.format_header(ClientHint::UaModel), "\"\"");
        assert_eq!(meta.format_header(ClientHint::UaFormFactors), "\"Desktop\"");
        assert!(matches!(
            meta.format_header(ClientHint::UaPlatform).as_str(),
            "\"Windows\"" | "\"macOS\"" | "\"Linux\""
        ));
        if cfg!(any(target_os = "windows", target_os = "macos")) {
            assert_eq!(
                meta.format_header(ClientHint::UaPlatformVersion),
                "\"15.0.0\""
            );
        } else {
            assert_eq!(meta.format_header(ClientHint::UaPlatformVersion), "\"\"");
        }
        assert!(matches!(
            meta.format_header(ClientHint::UaArch).as_str(),
            "\"x86\"" | "\"arm\"" | "\"\""
        ));
        assert!(matches!(
            meta.format_header(ClientHint::UaBitness).as_str(),
            "\"64\"" | "\"32\"" | "\"\""
        ));

        // Escaping in custom metadata strings.
        let mut custom = meta;
        custom.platform = "Win\"\\Test\n".to_owned();
        custom.mobile = true;
        custom.wow64 = true;
        custom.form_factors = vec!["Desktop".to_owned(), "Automotive".to_owned()];
        assert_eq!(
            custom.format_header(ClientHint::UaPlatform),
            "\"Win\\\"\\\\Test\""
        );
        assert_eq!(custom.format_header(ClientHint::UaMobile), "?1");
        assert_eq!(custom.format_header(ClientHint::UaWow64), "?1");
        assert_eq!(
            custom.format_header(ClientHint::UaFormFactors),
            "\"Desktop\", \"Automotive\""
        );
    }

    #[test]
    fn format_accept_language_q_values() {
        assert_eq!(default_accept_language(), "en-US,en;q=0.9");
        assert_eq!(format_accept_language(&[]), "");
        assert_eq!(format_accept_language(&["en-US"]), "en-US");
        assert_eq!(
            format_accept_language(&["en-US", " ", "en", "zh-TW", "ja"]),
            "en-US,en;q=0.9,zh-TW;q=0.8,ja;q=0.7"
        );
        // Caps at 10 languages (q down to 0.1).
        let twelve = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"];
        assert_eq!(
            format_accept_language(&twelve),
            "a,b;q=0.9,c;q=0.8,d;q=0.7,e;q=0.6,f;q=0.5,g;q=0.4,h;q=0.3,i;q=0.2,j;q=0.1"
        );
    }

    #[test]
    fn parse_accept_ch_response_handles_valid_split_empty_and_malformed() {
        // Absent header -> None (do not modify stored opt-in).
        assert_eq!(
            parse_accept_ch_response(&[("content-type".into(), "text/html".into())]),
            None
        );

        // Single header with mixed case and unknown hints.
        let mask = parse_accept_ch_response(&[(
            "Accept-CH".into(),
            "Sec-CH-UA-Arch, unknown-hint, sec-ch-ua-platform-version, \"quoted\"".into(),
        )])
        .unwrap();
        assert!(mask.contains(ClientHint::UaArch));
        assert!(mask.contains(ClientHint::UaPlatformVersion));
        assert!(!mask.contains(ClientHint::UaBitness));

        // Multiple split Accept-CH headers merge via RFC 9110.
        let split = parse_accept_ch_response(&[
            ("accept-ch".into(), "sec-ch-ua-bitness".into()),
            (
                "accept-ch".into(),
                "sec-ch-ua-wow64, sec-ch-ua-form-factors".into(),
            ),
        ])
        .unwrap();
        assert!(split.contains(ClientHint::UaBitness));
        assert!(split.contains(ClientHint::UaWow64));
        assert!(split.contains(ClientHint::UaFormFactors));

        // Empty Accept-CH header clears stored hints.
        assert_eq!(
            parse_accept_ch_response(&[("accept-ch".into(), "  \t ".into())]),
            Some(ClientHintMask::EMPTY)
        );

        // Mixed empty + non-empty headers fail RFC 8941 List syntax -> clears.
        assert_eq!(
            parse_accept_ch_response(&[
                ("accept-ch".into(), "".into()),
                ("accept-ch".into(), "sec-ch-ua-arch".into()),
                ("accept-ch".into(), "".into()),
            ]),
            Some(ClientHintMask::EMPTY)
        );

        // Space-separated malformed header -> clears.
        assert_eq!(
            parse_accept_ch_response(&[(
                "accept-ch".into(),
                "sec-ch-ua-arch sec-ch-ua-bitness".into(),
            )]),
            Some(ClientHintMask::EMPTY)
        );
    }

    #[test]
    fn client_hint_round_trip_and_feature_mapping() {
        assert_eq!(ClientHint::ALL.len(), 11);
        assert_eq!(ClientHint::LOW_ENTROPY.len(), 3);
        assert_eq!(ClientHint::HIGH_ENTROPY.len(), 8);
        for &hint in ClientHint::ALL {
            assert_eq!(ClientHint::from_header_name(hint.header_name()), Some(hint));
            assert_eq!(
                ClientHint::from_header_name(&hint.header_name().to_ascii_uppercase()),
                Some(hint)
            );
            let feature = hint.permissions_policy_feature();
            assert_eq!(
                feature.default_allowlist(),
                if hint.is_low_entropy() {
                    crate::permissions_policy::DefaultAllowlist::All
                } else {
                    crate::permissions_policy::DefaultAllowlist::SelfOnly
                }
            );
        }
    }
}
