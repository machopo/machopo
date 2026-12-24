//! Content Security Policy (CSP3; Chromium's
//! `services/network/public/cpp/content_security_policy/`): a policy as a
//! header or a `<meta>` delivers it, parsed into its directives and their
//! source lists, and whether a URL matches the list a directive is governed
//! by.
//!
//! One parser for the browser and the renderers: a policy crosses between
//! them as its text, and each side parses it here, so both read the same
//! thing from it.
//!
//! Where Chromium's parser and matching differ from the specification's,
//! this follows Chromium's (`content_security_policy.cc`, `csp_source.cc`,
//! `csp_source_list.cc`).
//!
//! All non-test code is strictly panic-free (`unwrap_used`, `expect_used`,
//! `indexing_slicing`, `panic`, `unreachable` warned): a policy is the
//! network's, parsed in the browser.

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
use url::Url;

pub use crate::sri::{Hash, HashAlgorithm};
use crate::sri::{decode_base64_digest, is_base64, strip_prefix_ignore_case};

/// The most bytes of a policy's text a document carries: each policy
/// crosses between the browser and a renderer as its text, and a message's
/// fields are bounded. The longest the HTTP Archive saw in 2021 was 43,488
/// bytes.
pub const MAX_POLICY_TEXT_BYTES: usize = 64 * 1024;

/// The most policies a document carries, its headers' and its `<meta>`s'
/// together.
pub const MAX_POLICIES: usize = 32;

/// Maximum number of `report-uri` targets retained per CSP policy.
pub const MAX_REPORT_URIS: usize = 32;

/// The most bytes of the scheme and of the host `'self'` is: a longer one
/// is of no URL a response comes from, and `'self'` is then nothing.
pub const MAX_SELF_SCHEME_BYTES: usize = 64;
pub const MAX_SELF_HOST_BYTES: usize = 255;

/// Whether a policy is enforced (`Content-Security-Policy`) or only
/// reported (`Content-Security-Policy-Report-Only`): a report-only one
/// blocks nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    Enforce,
    Report,
}

/// How a policy came (Chromium's `ContentSecurityPolicySource`): a
/// `<meta>`'s takes fewer directives than a header's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Header,
    Meta,
}

/// A directive's name (Chromium's `CSPDirectiveName`): the ones a policy
/// keeps. Any other name is not a directive of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Directive {
    BaseUri,
    BlockAllMixedContent,
    ChildSrc,
    ConnectSrc,
    DefaultSrc,
    FontSrc,
    FormAction,
    FrameAncestors,
    FrameSrc,
    ImgSrc,
    ManifestSrc,
    MediaSrc,
    ObjectSrc,
    ReportTo,
    ReportUri,
    Sandbox,
    ScriptSrc,
    ScriptSrcAttr,
    ScriptSrcElem,
    StyleSrc,
    StyleSrcAttr,
    StyleSrcElem,
    UpgradeInsecureRequests,
    WorkerSrc,
}

impl Directive {
    const ALL: [Self; 24] = [
        Self::BaseUri,
        Self::BlockAllMixedContent,
        Self::ChildSrc,
        Self::ConnectSrc,
        Self::DefaultSrc,
        Self::FontSrc,
        Self::FormAction,
        Self::FrameAncestors,
        Self::FrameSrc,
        Self::ImgSrc,
        Self::ManifestSrc,
        Self::MediaSrc,
        Self::ObjectSrc,
        Self::ReportTo,
        Self::ReportUri,
        Self::Sandbox,
        Self::ScriptSrc,
        Self::ScriptSrcAttr,
        Self::ScriptSrcElem,
        Self::StyleSrc,
        Self::StyleSrcAttr,
        Self::StyleSrcElem,
        Self::UpgradeInsecureRequests,
        Self::WorkerSrc,
    ];

    /// Its name, as a policy and a violation write it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::BaseUri => "base-uri",
            Self::BlockAllMixedContent => "block-all-mixed-content",
            Self::ChildSrc => "child-src",
            Self::ConnectSrc => "connect-src",
            Self::DefaultSrc => "default-src",
            Self::FontSrc => "font-src",
            Self::FormAction => "form-action",
            Self::FrameAncestors => "frame-ancestors",
            Self::FrameSrc => "frame-src",
            Self::ImgSrc => "img-src",
            Self::ManifestSrc => "manifest-src",
            Self::MediaSrc => "media-src",
            Self::ObjectSrc => "object-src",
            Self::ReportTo => "report-to",
            Self::ReportUri => "report-uri",
            Self::Sandbox => "sandbox",
            Self::ScriptSrc => "script-src",
            Self::ScriptSrcAttr => "script-src-attr",
            Self::ScriptSrcElem => "script-src-elem",
            Self::StyleSrc => "style-src",
            Self::StyleSrcAttr => "style-src-attr",
            Self::StyleSrcElem => "style-src-elem",
            Self::UpgradeInsecureRequests => "upgrade-insecure-requests",
            Self::WorkerSrc => "worker-src",
        }
    }

    /// The directive of `name`, any case (Chromium's `ToCSPDirectiveName`).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|directive| directive.name().eq_ignore_ascii_case(name))
    }

    /// Whether its value is a source list.
    const fn takes_sources(self) -> bool {
        !matches!(
            self,
            Self::BlockAllMixedContent
                | Self::ReportTo
                | Self::ReportUri
                | Self::Sandbox
                | Self::UpgradeInsecureRequests
        )
    }

    /// Chromium's `SupportedInReportOnly`.
    const fn counts_in_report_only(self) -> bool {
        !matches!(self, Self::Sandbox | Self::UpgradeInsecureRequests)
    }

    /// Chromium's `SupportedInMeta`.
    const fn counts_in_meta(self) -> bool {
        !matches!(self, Self::FrameAncestors | Self::ReportUri | Self::Sandbox)
    }

    /// The directive that governs in its place when a policy doesn't have
    /// it, `asked` being the one the check began from (Chromium's
    /// `CSPFallbackDirective`): `child-src` falls back to `script-src`
    /// for a worker, to `default-src` for a frame.
    const fn fallback(self, asked: Self) -> Option<Self> {
        match self {
            Self::ConnectSrc
            | Self::FontSrc
            | Self::ImgSrc
            | Self::ManifestSrc
            | Self::MediaSrc
            | Self::ObjectSrc
            | Self::ScriptSrc
            | Self::StyleSrc => Some(Self::DefaultSrc),
            Self::ScriptSrcAttr | Self::ScriptSrcElem => Some(Self::ScriptSrc),
            Self::StyleSrcAttr | Self::StyleSrcElem => Some(Self::StyleSrc),
            Self::FrameSrc | Self::WorkerSrc => Some(Self::ChildSrc),
            Self::ChildSrc => Some(if matches!(asked, Self::WorkerSrc) {
                Self::ScriptSrc
            } else {
                Self::DefaultSrc
            }),
            Self::BaseUri
            | Self::BlockAllMixedContent
            | Self::DefaultSrc
            | Self::FormAction
            | Self::FrameAncestors
            | Self::ReportTo
            | Self::ReportUri
            | Self::Sandbox
            | Self::UpgradeInsecureRequests => None,
        }
    }
}

/// What `'self'` is for a policy (Chromium's `ContentSecurityPolicy::
/// self_origin`, `ComputeSelfOrigin`): the scheme, host and port of the URL
/// its response came from. A policy a document inherits keeps the one it
/// was parsed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfSource {
    /// Empty for none: `'self'` and sources without a scheme match nothing.
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl SelfSource {
    /// `url`'s: its scheme alone for a `file:` one (its host is the
    /// platform's to say), else its scheme, host and port (the scheme's
    /// default without one).
    #[must_use]
    pub fn of_url(url: &Url) -> Self {
        if url.scheme() == "file" {
            return Self::new("file", "", None);
        }
        Self::new(
            url.scheme(),
            url.host_str().unwrap_or_default(),
            url.port_or_known_default(),
        )
    }

    /// A document's, for the policies its `<meta>`s give it: its URL's,
    /// as a response's policies' is; its origin's for a URL that says
    /// nothing of where the document is from (`about:`, `blob:`, `data:`),
    /// as Chromium takes the document's origin. None if that is opaque,
    /// so `'self'` matches nothing there: Chromium has the origin the
    /// opaque one came from (its precursor) and WebKit the owner
    /// document's, which a sandboxed `srcdoc` document's `'self'` then is;
    /// no origin here keeps where it came from, and none is the strict
    /// way to be wrong.
    #[must_use]
    pub fn of_document(url: &Url, origin: &url::Origin) -> Self {
        if !matches!(url.scheme(), "about" | "blob" | "data") {
            return Self::of_url(url);
        }
        Self::of_origin(origin)
    }

    /// `origin`'s: its scheme, host and port; none for an opaque one.
    #[must_use]
    pub fn of_origin(origin: &url::Origin) -> Self {
        match origin {
            url::Origin::Tuple(scheme, host, port) => {
                Self::new(scheme, &host.to_string(), Some(*port))
            }
            url::Origin::Opaque(_) => Self::new("", "", None),
        }
    }

    /// One of these parts, as another process was told them
    /// ([`Self::scheme`], [`Self::host`], [`Self::port`]). A scheme or a
    /// host past its limit makes it none: matching nothing is the strict
    /// way to fail.
    #[must_use]
    pub fn new(scheme: &str, host: &str, port: Option<u16>) -> Self {
        if scheme.len() > MAX_SELF_SCHEME_BYTES || host.len() > MAX_SELF_HOST_BYTES {
            return Self {
                scheme: String::new(),
                host: String::new(),
                port: None,
            };
        }
        Self {
            scheme: scheme.to_owned(),
            host: host.to_owned(),
            port,
        }
    }

    #[must_use]
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    #[must_use]
    pub fn port(&self) -> Option<u16> {
        self.port
    }
}

/// A port of a host source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Port {
    Any,
    /// As written: more than a port can be is a port no URL has (as
    /// Chromium keeps it).
    Number(u32),
}

/// A source expression that names a place (CSP's host-source and
/// scheme-source; Chromium's `CSPSource`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Source {
    /// Lowercase; empty for a host source without one (the policy's
    /// `'self'`'s then).
    scheme: String,
    /// Lowercase, without the `*.` of a wildcard; empty for a scheme
    /// source, or `*` alone.
    host: String,
    /// `*.` before the host: its subdomains, not itself.
    host_wildcard: bool,
    /// None for none given: the scheme's default.
    port: Option<Port>,
    /// Decoded; empty for none given.
    path: String,
}

impl Source {
    /// A scheme source (`https:`): the scheme alone counts (Chromium's
    /// `CSPSourceIsSchemeOnly`).
    fn is_scheme_only(&self) -> bool {
        self.host.is_empty() && !self.host_wildcard
    }
}

impl std::fmt::Display for Source {
    /// As Chromium's `ToString(CSPSource)` writes it, in a violation's
    /// message.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_scheme_only() {
            return write!(f, "{}:", self.scheme);
        }
        if !self.scheme.is_empty() {
            write!(f, "{}://", self.scheme)?;
        }
        match (self.host_wildcard, self.host.is_empty()) {
            (true, true) => f.write_str("*")?,
            (true, false) => write!(f, "*.{}", self.host)?,
            (false, _) => f.write_str(&self.host)?,
        }
        match self.port {
            Some(Port::Any) => f.write_str(":*")?,
            Some(Port::Number(port)) => write!(f, ":{port}")?,
            None => {}
        }
        f.write_str(&self.path)
    }
}

/// A directive's source list (Chromium's `CSPSourceList`): `'self'`, `*`,
/// sources of places, nonces, hashes and keywords; `'none'` is none of
/// them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceList {
    allow_self: bool,
    allow_star: bool,
    sources: Vec<Source>,
    nonces: Vec<String>,
    hashes: Vec<Hash>,
    allow_inline: bool,
    allow_eval: bool,
    allow_wasm_unsafe_eval: bool,
    allow_dynamic: bool,
    allow_unsafe_hashes: bool,
    report_sample: bool,
}

impl SourceList {
    /// `value` as `directive`'s source list (Chromium's `ParseSourceList`),
    /// what is wrong with it told to `errors`. `frame-ancestors` takes
    /// places alone.
    fn parse(directive: Directive, value: &str, errors: &mut Vec<String>) -> Self {
        let mut list = Self::default();
        let name = directive.name();
        let tokens = || value.split(is_whitespace).filter(|token| !token.is_empty());
        let mut has_none = false;
        for token in tokens() {
            // `'none'` is no source: alone it leaves the list empty, with
            // others it counts for nothing.
            if token.eq_ignore_ascii_case("'none'") {
                has_none = true;
                continue;
            }
            if token.eq_ignore_ascii_case("'self'") {
                list.allow_self = true;
                continue;
            }
            if token == "*" {
                list.allow_star = true;
                continue;
            }
            if Directive::from_name(token).is_some() {
                errors.push(format!(
                    "The Content-Security-Policy directive '{name}' contains '{token}' as a source expression. Did you want to add it as a directive and forget a semicolon?"
                ));
            }
            if let Some(source) = parse_source(directive, token, errors) {
                list.sources.push(source);
                continue;
            }
            if directive == Directive::FrameAncestors {
                errors.push(format!(
                    "The Content-Security-Policy directive 'frame-ancestors' does not support the source expression '{token}'"
                ));
                continue;
            }
            let keyword = [
                ("'unsafe-inline'", &mut list.allow_inline),
                ("'unsafe-eval'", &mut list.allow_eval),
                ("'wasm-unsafe-eval'", &mut list.allow_wasm_unsafe_eval),
                ("'strict-dynamic'", &mut list.allow_dynamic),
                ("'unsafe-hashes'", &mut list.allow_unsafe_hashes),
                ("'report-sample'", &mut list.report_sample),
            ]
            .into_iter()
            .find(|(keyword, _)| token.eq_ignore_ascii_case(keyword));
            if let Some((_, flag)) = keyword {
                *flag = true;
                continue;
            }
            if let Some(nonce) = parse_nonce(token) {
                list.nonces.push(nonce.to_owned());
                continue;
            }
            if let Some(hash) = parse_hash(token) {
                list.hashes.push(hash);
                continue;
            }
            errors.push(format!(
                "The source list for the Content Security Policy directive '{name}' contains an invalid source: '{token}'. It will be ignored."
            ));
        }
        if has_none
            && tokens().any(|token| {
                !token.eq_ignore_ascii_case("'none'")
                    && !token.eq_ignore_ascii_case("'report-sample'")
            })
        {
            errors.push(format!(
                "The Content-Security-Policy directive '{name}' contains the keyword 'none' alongside with other source expressions. The keyword 'none' must be the only source expression in the directive value, otherwise it is ignored."
            ));
        }
        list
    }

    /// Whether it has `*`, which a violation's message tells of.
    #[must_use]
    pub fn allows_star(&self) -> bool {
        self.allow_star
    }

    /// `'unsafe-inline'`.
    #[must_use]
    pub fn allows_inline(&self) -> bool {
        self.allow_inline
    }

    /// `'unsafe-eval'`.
    #[must_use]
    pub fn allows_eval(&self) -> bool {
        self.allow_eval
    }

    /// `'wasm-unsafe-eval'`.
    #[must_use]
    pub fn allows_wasm_unsafe_eval(&self) -> bool {
        self.allow_wasm_unsafe_eval
    }

    /// `'strict-dynamic'`.
    #[must_use]
    pub fn allows_dynamic(&self) -> bool {
        self.allow_dynamic
    }

    /// `'unsafe-hashes'`.
    #[must_use]
    pub fn allows_unsafe_hashes(&self) -> bool {
        self.allow_unsafe_hashes
    }

    /// `'report-sample'`.
    #[must_use]
    pub fn reports_sample(&self) -> bool {
        self.report_sample
    }

    /// Its nonce sources' values.
    #[must_use]
    pub fn nonces(&self) -> &[String] {
        &self.nonces
    }

    /// Whether `nonce`, an element's, is one of its nonce sources' (CSP3's
    /// "does nonce match source list"; Chromium's `CSPSourceListAllowNonce`,
    /// which strips the element's of whitespace first). The parser keeps
    /// no empty one, so an element without a nonce matches none.
    #[must_use]
    pub fn allows_nonce(&self, nonce: &str) -> bool {
        let nonce = nonce.trim_matches(is_whitespace);
        self.nonces.iter().any(|own| own == nonce)
    }

    /// Its hash sources.
    #[must_use]
    pub fn hashes(&self) -> &[Hash] {
        &self.hashes
    }

    /// Whether `url` matches (Chromium's `CheckCSPSourceList`), for a
    /// policy whose `'self'` is `self_source`, `redirected` saying the
    /// request got to `url` by a redirect (a source's path doesn't count
    /// then: it would tell the page where a redirect led). `*` is any
    /// HTTP(S) or WebSocket URL and any of the policy's own scheme, no
    /// other (`data:`, `blob:`, `ftp:` are to be named); `'self'` the
    /// policy's origin, or its `https:` upgrade; else one of the sources.
    #[must_use]
    pub fn allows_url(&self, url: &Url, self_source: &SelfSource, redirected: bool) -> bool {
        let self_scheme = self_source.scheme.as_str();
        if self.allow_star
            && (matches!(url.scheme(), "http" | "https" | "ws" | "wss")
                || (!self_scheme.is_empty() && url.scheme() == self_scheme))
        {
            return true;
        }
        if self.allow_self && self_allows(self_source, url) {
            return true;
        }
        self.sources
            .iter()
            .any(|source| source_allows(source, url, self_scheme, redirected))
    }
}

impl std::fmt::Display for SourceList {
    /// As Chromium's `ToString(CSPSourceList)` writes it, in a violation's
    /// message: `'none'` for one with no place, `*` alone for one with it,
    /// else `'self'` first and the sources in order.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.allow_star {
            return f.write_str("*");
        }
        if !self.allow_self && self.sources.is_empty() {
            return f.write_str("'none'");
        }
        let words = self
            .allow_self
            .then(|| "'self'".to_owned())
            .into_iter()
            .chain(self.sources.iter().map(Source::to_string));
        f.write_str(&words.collect::<Vec<_>>().join(" "))
    }
}

/// A directive a policy has.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    directive: Directive,
    /// Its value as written, trimmed.
    value: String,
    /// Its source list, for one that takes one.
    list: Option<SourceList>,
}

/// One policy (Chromium's `network::mojom::ContentSecurityPolicy`): a
/// header value's part between commas, or a `<meta>`'s content's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    text: String,
    disposition: Disposition,
    delivery: Delivery,
    self_source: SelfSource,
    /// In order, the first of a name; without the ones that don't count
    /// as it was delivered.
    directives: Vec<Entry>,
    /// Parsed `report-to` endpoint name (first valid RFC 7230 token, if any).
    report_to: Option<String>,
    /// Parsed `report-uri` URI-references (up to [`MAX_REPORT_URIS`]).
    report_uris: Vec<String>,
    /// Parsed `sandbox` flags from an enforced header `sandbox` directive
    /// (`SandboxFlags::NONE` when absent or ignored in report-only / `<meta>`).
    sandbox: crate::sandbox::SandboxFlags,
    errors: Vec<String>,
}

/// A directive of a policy that a URL doesn't match.
#[derive(Debug, Clone, Copy)]
pub struct Refusal<'a> {
    /// The directive the policy has that governed: the one asked of, or
    /// what it falls back to.
    pub directive: Directive,
    /// Its value as the policy wrote it.
    pub value: &'a str,
    pub list: &'a SourceList,
}

impl Policy {
    /// `text` (no comma in it) as one policy (CSP3's "parse a serialized
    /// CSP", Chromium's `AddContentSecurityPolicyFromHeader`): its
    /// directives between semicolons, a name and a value each; a name
    /// that isn't a directive's, a second of a name, a value with a
    /// character that isn't printable ASCII, and what a report-only
    /// policy or a `<meta>` doesn't take, left out and said so. Also how
    /// a policy another process sent as its text is read again.
    #[must_use]
    pub fn parse(
        text: &str,
        disposition: Disposition,
        delivery: Delivery,
        self_source: &SelfSource,
    ) -> Self {
        let mut policy = Self {
            text: text.to_owned(),
            disposition,
            delivery,
            self_source: self_source.clone(),
            directives: Vec::new(),
            report_to: None,
            report_uris: Vec::new(),
            sandbox: crate::sandbox::SandboxFlags::NONE,
            errors: Vec::new(),
        };
        // A name seen counts as seen even when its directive is then left
        // out: a later one of the name is a duplicate all the same.
        let mut seen: Vec<Directive> = Vec::new();
        for part in text.split(';') {
            let part = part.trim_matches(is_whitespace);
            if part.is_empty() {
                continue;
            }
            let (name, value) = part.split_once(is_whitespace).unwrap_or((part, ""));
            let value = value.trim_matches(is_whitespace);
            if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                policy.errors.push(format!(
                    "The Content-Security-Policy directive name '{name}' contains one or more invalid characters. Only ASCII alphanumeric characters or dashes '-' are allowed in directive names."
                ));
                continue;
            }
            let Some(directive) = Directive::from_name(name) else {
                policy.errors.push(unrecognized(name));
                continue;
            };
            if seen.contains(&directive) {
                policy.errors.push(format!(
                    "Ignoring duplicate Content-Security-Policy directive '{name}'."
                ));
                continue;
            }
            seen.push(directive);
            if !value
                .chars()
                .all(|c| is_whitespace(c) || matches!(c, '\x21'..='\x7E'))
            {
                policy.errors.push(format!(
                    "The value for the Content-Security-Policy directive '{name}' contains one or more invalid characters. In a source expression, non-whitespace characters outside ASCII 0x21-0x7E must be Punycode-encoded, as described in RFC 3492 (https://tools.ietf.org/html/rfc3492), if part of the hostname and percent-encoded, as described in RFC 3986, section 2.1 (http://tools.ietf.org/html/rfc3986#section-2.1), if part of the path."
                ));
                continue;
            }
            if disposition == Disposition::Report && !directive.counts_in_report_only() {
                policy.errors.push(format!(
                    "The Content Security Policy directive '{name}' is ignored when delivered in a report-only policy."
                ));
                continue;
            }
            if delivery == Delivery::Meta && !directive.counts_in_meta() {
                policy.errors.push(format!(
                    "The Content Security Policy directive '{name}' is ignored when delivered via a <meta> element."
                ));
                continue;
            }
            let list = directive
                .takes_sources()
                .then(|| SourceList::parse(directive, value, &mut policy.errors));
            if matches!(
                directive,
                Directive::UpgradeInsecureRequests | Directive::BlockAllMixedContent
            ) && !value.is_empty()
            {
                policy.errors.push(format!(
                    "The Content Security Policy directive '{name}' should be empty, but was delivered with a value of '{value}'. The directive has been applied, and the value ignored."
                ));
            }
            if directive == Directive::ReportTo {
                let mut tokens = value.split(is_whitespace).filter(|t| !t.is_empty());
                match (tokens.next(), tokens.next()) {
                    (None, _) => {
                        policy.errors.push(
                            "The 'report-to' Content Security Policy directive requires a single token."
                                .to_owned(),
                        );
                    }
                    (Some(first), extra) => {
                        if extra.is_some() {
                            policy.errors.push(
                                "The Content Security Policy directive 'report-to' contains more than one endpoint. Only the first one will be used."
                                    .to_owned(),
                            );
                        }
                        if first.len() <= crate::reporting::MAX_ENDPOINT_NAME_BYTES
                            && first.bytes().all(is_http_token_byte)
                        {
                            policy.report_to = Some(first.to_owned());
                        }
                    }
                }
            } else if directive == Directive::ReportUri {
                policy.report_uris = value
                    .split(is_whitespace)
                    .filter(|uri| !uri.is_empty())
                    .take(MAX_REPORT_URIS)
                    .map(str::to_owned)
                    .collect();
            } else if directive == Directive::Sandbox {
                let parsed = crate::sandbox::parse(value);
                policy.sandbox = parsed.flags;
                if let Some(err) = parsed.error {
                    policy.errors.push(format!(
                        "Error while parsing the 'sandbox' Content Security Policy directive: {err}"
                    ));
                }
            }
            policy.directives.push(Entry {
                directive,
                value: value.to_owned(),
                list,
            });
        }
        policy
    }

    /// The policy without what parsing said of it, as the browser keeps
    /// it: the renderer it sends the text to parses it again, and tells
    /// its console. The messages of a long policy are many times its text.
    #[must_use]
    pub fn without_errors(mut self) -> Self {
        self.errors = Vec::new();
        self
    }

    /// The policy as it was delivered (a violation's `originalPolicy`).
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn disposition(&self) -> Disposition {
        self.disposition
    }

    #[must_use]
    pub fn delivery(&self) -> Delivery {
        self.delivery
    }

    #[must_use]
    pub fn self_source(&self) -> &SelfSource {
        &self.self_source
    }

    /// What the parser found wrong with it, each a console message as
    /// Chromium words it.
    #[must_use]
    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    /// `directive`'s value as written, if the policy has it (and it counts
    /// as the policy was delivered): empty for one without a value.
    #[must_use]
    pub fn value(&self, directive: Directive) -> Option<&str> {
        self.directives
            .iter()
            .find(|entry| entry.directive == directive)
            .map(|entry| entry.value.as_str())
    }

    /// The parsed `report-to` endpoint name, if this policy carries a valid
    /// `report-to` directive.
    #[must_use]
    pub fn report_to(&self) -> Option<&str> {
        self.report_to.as_deref()
    }

    /// The parsed `report-uri` URI-references declared on this policy (empty
    /// for `<meta>` policies where `report-uri` is ignored).
    #[must_use]
    pub fn report_uris(&self) -> &[String] {
        &self.report_uris
    }

    /// The parsed `sandbox` flags enforced by this policy (`SandboxFlags::NONE`
    /// when absent or ignored in report-only / `<meta>`).
    #[must_use]
    pub fn sandbox_flags(&self) -> crate::sandbox::SandboxFlags {
        self.sandbox
    }

    /// The effective `report-uri` targets for violation reporting per CSP3
    /// §5.5.2: empty whenever `report-to` is present on the same policy.
    #[must_use]
    pub fn effective_report_uris(&self) -> &[String] {
        if self.report_to.is_some() {
            &[]
        } else {
            &self.report_uris
        }
    }

    /// The directive that governs what `directive` is asked of (Chromium's
    /// `GetSourceList`): itself if the policy has it, else the first it
    /// has of what it falls back to. None for a policy that says nothing
    /// of it: anything is allowed.
    #[must_use]
    pub fn governing(&self, directive: Directive) -> Option<Refusal<'_>> {
        let mut at = Some(directive);
        while let Some(name) = at {
            let found = self.directives.iter().find_map(|entry| {
                (entry.directive == name)
                    .then_some(entry.list.as_ref())
                    .flatten()
                    .map(|list| Refusal {
                        directive: name,
                        value: entry.value.as_str(),
                        list,
                    })
            });
            if found.is_some() {
                return found;
            }
            at = name.fallback(directive);
        }
        None
    }

    /// The directive that refuses `url` for what `directive` is asked of
    /// (Chromium's `CheckContentSecurityPolicy`), if one does; whether
    /// that blocks is the policy's disposition's to say. `redirected` as
    /// in [`SourceList::allows_url`].
    #[must_use]
    pub fn refuses_url(
        &self,
        directive: Directive,
        url: &Url,
        redirected: bool,
    ) -> Option<Refusal<'_>> {
        self.governing(directive).filter(|governing| {
            !governing
                .list
                .allows_url(url, &self.self_source, redirected)
        })
    }
}

/// The policies of `value`, a `Content-Security-Policy` header's or a
/// `<meta>`'s content (CSP3's "parse a serialized CSP list", Chromium's
/// `ParseContentSecurityPolicies`): its parts between commas (headers sent
/// more than once may be joined with them, RFC 7230), a part of nothing
/// but whitespace no policy.
#[must_use]
pub fn parse(
    value: &str,
    disposition: Disposition,
    delivery: Delivery,
    self_source: &SelfSource,
) -> Vec<Policy> {
    value
        .split(',')
        .map(|part| part.trim_matches(is_whitespace))
        .filter(|part| !part.is_empty())
        .map(|part| Policy::parse(part, disposition, delivery, self_source))
        .collect()
}

/// The policies of the response at `url` with `headers` (names lowercase;
/// Chromium's `AddContentSecurityPolicyFromHeaders`): the enforced ones,
/// then the report-only ones.
#[must_use]
pub fn of_response(url: &Url, headers: &[(String, String)]) -> Vec<Policy> {
    of_headers(&SelfSource::of_url(url), headers)
}

/// The policies of a response's `headers`, as [`of_response`] reads them,
/// for one whose `'self'` is `self_source`.
#[must_use]
pub fn of_headers(self_source: &SelfSource, headers: &[(String, String)]) -> Vec<Policy> {
    [
        ("content-security-policy", Disposition::Enforce),
        ("content-security-policy-report-only", Disposition::Report),
    ]
    .into_iter()
    .flat_map(|(header, disposition)| {
        headers
            .iter()
            .filter(move |(name, _)| name == header)
            .map(move |(_, value)| (value, disposition))
    })
    .flat_map(|(value, disposition)| parse(value, disposition, Delivery::Header, self_source))
    .collect()
}

/// Union of the enforced header `sandbox` flags across `policies`
/// (`SandboxFlags::NONE` when none carries a `sandbox` directive).
#[must_use]
pub fn sandbox_flags_of(policies: &[Policy]) -> crate::sandbox::SandboxFlags {
    policies
        .iter()
        .filter(|policy| policy.disposition == Disposition::Enforce)
        .fold(crate::sandbox::SandboxFlags::NONE, |acc, policy| {
            acc | policy.sandbox_flags()
        })
}

/// Union of the enforced [`crate::mixed_content::InsecureRequestPolicy`]
/// directives (`block-all-mixed-content` and `upgrade-insecure-requests`)
/// across `policies`. Report-only policies never alter the enforced bitmask.
#[must_use]
pub fn insecure_requests_policy_of(
    policies: &[Policy],
) -> crate::mixed_content::InsecureRequestPolicy {
    use crate::mixed_content::InsecureRequestPolicy;
    policies
        .iter()
        .filter(|policy| policy.disposition == Disposition::Enforce)
        .fold(
            InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            |mut acc, policy| {
                if policy.value(Directive::BlockAllMixedContent).is_some() {
                    acc |= InsecureRequestPolicy::BLOCK_ALL_MIXED_CONTENT;
                }
                if policy.value(Directive::UpgradeInsecureRequests).is_some() {
                    acc |= InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS;
                }
                acc
            },
        )
}

/// The policy that stands for one a document can't carry: nothing loads,
/// nothing runs, no form is sent. Refusing more than was asked is the one
/// way to fail that lets nothing through.
#[must_use]
pub fn deny_all(self_source: &SelfSource) -> Policy {
    Policy::parse(
        "default-src 'none'; base-uri 'none'; form-action 'none'",
        Disposition::Enforce,
        Delivery::Header,
        self_source,
    )
}

/// Why a response's policies are more than a document carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverLimit {
    /// An enforced policy's text is past [`MAX_POLICY_TEXT_BYTES`].
    PolicyTooLong,
    /// Its enforced policies are more than there is room for.
    TooManyPolicies,
}

/// Policies within the limits, and what to tell the console of those left
/// out.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Fitted {
    pub policies: Vec<Policy>,
    pub left_out: Vec<String>,
}

/// What a document with the policies `current` adds for `given`, its
/// `<meta>`'s (enforced ones): `given`, if the document has room for them;
/// else the policy that refuses everything ([`deny_all`]), once, and what
/// was past the limit. The renderer and the browser both add by this, so
/// their lists of a document's policies stay one.
#[must_use]
pub fn added_by_meta(
    current: &[Policy],
    given: Vec<Policy>,
    self_source: &SelfSource,
) -> (Vec<Policy>, Option<OverLimit>) {
    match fit(given, MAX_POLICIES.saturating_sub(current.len())) {
        Ok(fitted) => (fitted.policies, None),
        Err(over) => (deny_all_once(current, self_source), Some(over)),
    }
}

/// The policy that refuses everything, for a document with the policies
/// `current` to add; nothing if it has it already: its list stays within
/// the limit and this one.
#[must_use]
pub fn deny_all_once(current: &[Policy], self_source: &SelfSource) -> Vec<Policy> {
    let deny_all = deny_all(self_source);
    if current.iter().any(|policy| policy.text == deny_all.text) {
        Vec::new()
    } else {
        vec![deny_all]
    }
}

/// `policies` (a response's, the enforced ones first) as a document with
/// room for `room` more carries them. An enforced policy that doesn't fit
/// is an error, the caller's to fail closed on: leaving it out would allow
/// what it refuses. A report-only one that doesn't fit is left out and
/// said so: it refuses nothing.
pub fn fit(policies: Vec<Policy>, room: usize) -> Result<Fitted, OverLimit> {
    let mut fitted = Fitted::default();
    for policy in policies {
        let enforced = policy.disposition == Disposition::Enforce;
        if policy.text.len() > MAX_POLICY_TEXT_BYTES {
            if enforced {
                return Err(OverLimit::PolicyTooLong);
            }
            fitted.left_out.push(format!(
                "A report-only Content Security Policy is longer than {MAX_POLICY_TEXT_BYTES} bytes and was ignored."
            ));
            continue;
        }
        if fitted.policies.len() >= room {
            if enforced {
                return Err(OverLimit::TooManyPolicies);
            }
            fitted.left_out.push(format!(
                "A document has at most {MAX_POLICIES} Content Security Policies: a report-only one was ignored."
            ));
            continue;
        }
        fitted.policies.push(policy);
    }
    Ok(fitted)
}

/// `url` as a violation's event and report tell of it (CSP3's "strip URL
/// for use in reports"): its scheme alone unless that is `http`, `https`,
/// `ws` or `wss` (as Chromium has it), else without its fragment, username
/// and password.
#[must_use]
pub fn strip_url_for_report(url: &Url) -> String {
    if !matches!(url.scheme(), "http" | "https" | "ws" | "wss") {
        return url.scheme().to_owned();
    }
    let mut stripped = url.clone();
    stripped.set_fragment(None);
    // A URL of these schemes has a host, so both can be set; one that
    // somehow can't tells its scheme alone rather than what it may hide.
    if stripped.set_username("").is_err() || stripped.set_password(None).is_err() {
        return url.scheme().to_owned();
    }
    stripped.into()
}

/// `url`, which a violation of `effective` names, as its event and report
/// tell a document of `origin` (none: one with no URL) of it:
/// [`strip_url_for_report`], but a frame's or an object's of another
/// origin cut to that origin (Blink's `StripURLForUseInReport`, which
/// tells no more of where such a load went: crbug.com/633306).
#[must_use]
pub fn strip_blocked_url_for_report(
    url: &Url,
    effective: Directive,
    origin: Option<&url::Origin>,
) -> String {
    if matches!(url.scheme(), "http" | "https" | "ws" | "wss")
        && matches!(effective, Directive::FrameSrc | Directive::ObjectSrc)
        && origin.is_none_or(|origin| url.origin() != *origin)
    {
        return url.origin().ascii_serialization();
    }
    strip_url_for_report(url)
}

/// What a request is for, of the kinds a fetch directive governs (Fetch's
/// request destination): `Empty` is the empty string, a `fetch()`'s, an
/// XHR's, a beacon's, an `EventSource`'s and a `WebSocket`'s; `Worker` a
/// dedicated or a shared worker's script (`worker` and `sharedworker`,
/// which one directive governs), and `Media` a sound or a video (`audio` and
/// `video`, likewise). A new kind is a row here and where its
/// requests are made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestDestination {
    Empty,
    Font,
    Image,
    Media,
    Script,
    Style,
    Worker,
}

impl RequestDestination {
    /// The directive a request for it is asked of (CSP3's "effective
    /// directive for a request").
    #[must_use]
    pub const fn directive(self) -> Directive {
        match self {
            Self::Empty => Directive::ConnectSrc,
            Self::Font => Directive::FontSrc,
            Self::Image => Directive::ImgSrc,
            Self::Media => Directive::MediaSrc,
            Self::Script => Directive::ScriptSrcElem,
            Self::Style => Directive::StyleSrcElem,
            Self::Worker => Directive::WorkerSrc,
        }
    }
}

/// What a request carries for the policies besides its URL (Fetch's
/// request's cryptographic nonce metadata, integrity metadata and parser
/// metadata): the nonce of the element it is for (empty for none), whether
/// the HTML parser inserted that element, and the parsed SRI hashes of an
/// external script or `modulepreload` element (empty for none, and for a
/// module's descendants and dynamic `import()`). Only a script's and a
/// stylesheet's are asked of; every other request has the default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct FetchMetadata {
    pub nonce: String,
    pub parser_inserted: bool,
    pub integrity: Vec<Hash>,
}

/// What a violation refused (CSP3's violation's resource; Blink's
/// `ContentSecurityPolicyViolationType`): a request's URL, or inline
/// content, which `blockedURI` names `inline`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocked {
    /// The URL asked for before any redirect, so that where a redirect
    /// led isn't told to the page.
    Url(Url),
    Inline,
    /// A string compiled as script (`blockedURI` `eval`).
    Eval,
    /// WebAssembly compiled (`blockedURI` `wasm-eval`).
    WasmEval,
}

impl Blocked {
    /// The URL refused, for a request's violation.
    #[must_use]
    pub fn url(&self) -> Option<&Url> {
        match self {
            Self::Url(url) => Some(url),
            Self::Inline | Self::Eval | Self::WasmEval => None,
        }
    }
}

/// A request or inline content a policy refuses (CSP3's violation): what
/// the console, the `securitypolicyviolation` event and a report say of
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// The directive the request or the content was asked of
    /// (`effectiveDirective`), not the one it fell back to.
    pub effective_directive: Directive,
    /// The policy's text (`originalPolicy`).
    pub original_policy: String,
    /// Whether the policy refuses the request or only tells of it.
    pub disposition: Disposition,
    /// What `blockedURI` is made of.
    pub blocked: Blocked,
    /// The start of the content refused (`sample`), if the directive that
    /// governed has `'report-sample'`; empty otherwise, and for a URL.
    pub sample: String,
    /// What the console is told, as Chromium words it.
    pub message: String,
    /// Parsed `report-to` endpoint name on the triggering policy, if any.
    pub report_to: Option<String>,
    /// Effective `report-uri` URI-references on the triggering policy (empty
    /// when `report_to` is present per CSP3 §5.5.2).
    pub report_uris: Vec<String>,
}

/// Structured CSP violation report fields shared by `CSPViolationReportBody`,
/// Reporting API `report-to` (`application/reports+json` `body`), and legacy
/// `report-uri` (`application/csp-report`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CspViolationReportFields {
    pub document_url: String,
    pub referrer: String,
    pub blocked_url: String,
    pub effective_directive: String,
    pub original_policy: String,
    pub source_file: Option<String>,
    pub sample: String,
    pub disposition: Disposition,
    pub status_code: u16,
    pub line_number: Option<u32>,
    pub column_number: Option<u32>,
}

impl CspViolationReportFields {
    /// Serializes the W3C CSP3 `CSPViolationReportBody` JSON object used as
    /// the `body` member of a Reporting API `csp-violation` report (`report-to`).
    #[must_use]
    pub fn to_reporting_api_json(&self) -> String {
        use std::fmt::Write as _;

        use crate::reporting::push_json_string;

        let mut out = String::with_capacity(256);
        out.push_str(r#"{"documentURL":"#);
        push_json_string(&mut out, &self.document_url);
        out.push_str(r#","referrer":"#);
        push_json_string(&mut out, &self.referrer);
        out.push_str(r#","blockedURL":"#);
        push_json_string(&mut out, &self.blocked_url);
        out.push_str(r#","effectiveDirective":"#);
        push_json_string(&mut out, &self.effective_directive);
        out.push_str(r#","originalPolicy":"#);
        push_json_string(&mut out, &self.original_policy);
        out.push_str(r#","sourceFile":"#);
        match &self.source_file {
            Some(file) => push_json_string(&mut out, file),
            None => out.push_str("null"),
        }
        out.push_str(r#","sample":"#);
        push_json_string(&mut out, &self.sample);
        out.push_str(r#","disposition":"#);
        push_json_string(
            &mut out,
            match self.disposition {
                Disposition::Enforce => "enforce",
                Disposition::Report => "report",
            },
        );
        let _ = write!(out, r#","statusCode":{}"#, self.status_code);
        out.push_str(r#","lineNumber":"#);
        match self.line_number {
            Some(line) => {
                let _ = write!(out, "{line}");
            }
            None => out.push_str("null"),
        }
        out.push_str(r#","columnNumber":"#);
        match self.column_number {
            Some(col) => {
                let _ = write!(out, "{col}");
            }
            None => out.push_str("null"),
        }
        out.push('}');
        out
    }

    /// Serializes the legacy CSP `application/csp-report` JSON payload sent to
    /// `report-uri` endpoints (`{"csp-report": {...}}`).
    #[must_use]
    pub fn to_legacy_csp_report_json(&self) -> String {
        use std::fmt::Write as _;

        use crate::reporting::push_json_string;

        let mut out = String::with_capacity(256);
        out.push_str(r#"{"csp-report":{"document-uri":"#);
        push_json_string(&mut out, &self.document_url);
        out.push_str(r#","referrer":"#);
        push_json_string(&mut out, &self.referrer);
        out.push_str(r#","violated-directive":"#);
        push_json_string(&mut out, &self.effective_directive);
        out.push_str(r#","effective-directive":"#);
        push_json_string(&mut out, &self.effective_directive);
        out.push_str(r#","original-policy":"#);
        push_json_string(&mut out, &self.original_policy);
        out.push_str(r#","disposition":"#);
        push_json_string(
            &mut out,
            match self.disposition {
                Disposition::Enforce => "enforce",
                Disposition::Report => "report",
            },
        );
        out.push_str(r#","blocked-uri":"#);
        push_json_string(&mut out, &self.blocked_url);
        if let Some(line) = self.line_number {
            let _ = write!(out, r#","line-number":{line}"#);
        }
        if let Some(col) = self.column_number {
            let _ = write!(out, r#","column-number":{col}"#);
        }
        if let Some(file) = &self.source_file {
            out.push_str(r#","source-file":"#);
            push_json_string(&mut out, file);
        }
        let _ = write!(out, r#","status-code":{}"#, self.status_code);
        out.push_str(r#","script-sample":"#);
        push_json_string(&mut out, &self.sample);
        out.push_str("}}");
        out
    }
}

impl Violation {
    /// Whether the request is refused: its policy is enforced.
    #[must_use]
    pub fn blocks(&self) -> bool {
        self.disposition == Disposition::Enforce
    }
}

/// The violations of `policies` by a request for `url`, a `destination`'s
/// carrying `metadata`, one for each policy that refuses it (CSP3's "does
/// request violate policy", for each policy of the list).
/// `before_redirects` is the URL first asked for, `url` itself unless
/// `redirected`, which is as in [`SourceList::allows_url`]. The request is
/// refused if one of them [`Violation::blocks`].
#[must_use]
pub fn violations_of_request(
    policies: &[Policy],
    destination: RequestDestination,
    metadata: &FetchMetadata,
    url: &Url,
    before_redirects: &Url,
    redirected: bool,
) -> Vec<Violation> {
    violations_of_request_with_pre_upgrade(
        policies,
        destination,
        metadata,
        url,
        before_redirects,
        None,
        redirected,
    )
}

/// Like [`violations_of_request`], also supporting W3C Upgrade Insecure
/// Requests §3.4 ("Reporting Upgrades"): when `pre_upgrade_url` is `Some`,
/// monitored (`Disposition::Report`) policies evaluate the pre-upgrade URL
/// while enforced (`Disposition::Enforce`) policies evaluate `url`.
#[must_use]
pub fn violations_of_request_with_pre_upgrade(
    policies: &[Policy],
    destination: RequestDestination,
    metadata: &FetchMetadata,
    url: &Url,
    before_redirects: &Url,
    pre_upgrade_url: Option<&Url>,
    redirected: bool,
) -> Vec<Violation> {
    let effective = destination.directive();
    policies
        .iter()
        .filter_map(|policy| {
            let checked_url = match (policy.disposition, pre_upgrade_url) {
                (Disposition::Report, Some(orig)) => orig,
                _ => url,
            };
            let blocked_url = match (policy.disposition, pre_upgrade_url, redirected) {
                (Disposition::Report, Some(orig), false) => orig,
                _ => before_redirects,
            };
            let (refusal, note) =
                refusal_of_request(policy, effective, metadata, checked_url, redirected)?;
            Some(Violation {
                effective_directive: effective,
                original_policy: policy.text.clone(),
                disposition: policy.disposition,
                blocked: Blocked::Url(blocked_url.clone()),
                sample: String::new(),
                message: url_violation_message(policy, effective, &refusal, note, checked_url),
                report_to: policy.report_to().map(str::to_owned),
                report_uris: policy.effective_report_uris().to_vec(),
            })
        })
        .collect()
}

/// What a navigation is asked of, of the two directives the browser asks
/// one of (CSP3's "should navigation request of type be blocked by
/// Content Security Policy?"): `Frame` a child frame's, of its parent's
/// policies; `FormSubmission` a form's, of its initiator's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavigationCheck {
    Frame,
    FormSubmission,
}

impl NavigationCheck {
    /// The directive it is asked of.
    #[must_use]
    pub const fn directive(self) -> Directive {
        match self {
            Self::Frame => Directive::FrameSrc,
            Self::FormSubmission => Directive::FormAction,
        }
    }
}

/// The violations of `policies` by a navigation to `url`, as `check`
/// asks, one for each policy that refuses it, to be told to a document of
/// `receiver` (Chromium's `NavigationRequest::CheckCSPDirectives`, with
/// the violations its network service makes). `before_redirects` and
/// `redirected` are as in [`violations_of_request`]. What a violation
/// names is told to that document's process, as Chromium's
/// `ReportViolation` and `SanitizeDataForUseInCspViolation` have it: a
/// form's, the URL first asked for, which its document had; a frame's,
/// where the navigation is now, its origin alone unless that is
/// `receiver`, its parent's, which may not know where a redirect led.
/// The console is told the same URL.
#[must_use]
pub fn violations_of_navigation(
    policies: &[Policy],
    check: NavigationCheck,
    url: &Url,
    before_redirects: &Url,
    redirected: bool,
    receiver: &url::Origin,
) -> Vec<Violation> {
    violations_of_navigation_with_pre_upgrade(
        policies,
        check,
        url,
        before_redirects,
        None,
        redirected,
        receiver,
    )
}

/// Like [`violations_of_navigation`], supporting W3C Upgrade Insecure Requests
/// §3.4 ("Reporting Upgrades") by evaluating `Disposition::Report` policies
/// against `pre_upgrade_url` when present and `Disposition::Enforce` policies
/// against the upgraded `url`.
#[must_use]
pub fn violations_of_navigation_with_pre_upgrade(
    policies: &[Policy],
    check: NavigationCheck,
    url: &Url,
    before_redirects: &Url,
    pre_upgrade_url: Option<&Url>,
    redirected: bool,
    receiver: &url::Origin,
) -> Vec<Violation> {
    let effective = check.directive();
    policies
        .iter()
        .filter_map(|policy| {
            let checked_url = match (policy.disposition, pre_upgrade_url) {
                (Disposition::Report, Some(orig)) => orig,
                _ => url,
            };
            let refusal = policy.refuses_url(effective, checked_url, redirected)?;
            let blocked_url = match check {
                NavigationCheck::FormSubmission => {
                    match (policy.disposition, pre_upgrade_url, redirected) {
                        (Disposition::Report, Some(orig), false) => orig.clone(),
                        _ => before_redirects.clone(),
                    }
                }
                NavigationCheck::Frame if checked_url.origin() == *receiver => checked_url.clone(),
                NavigationCheck::Frame => origin_as_url(checked_url),
            };
            Some(Violation {
                effective_directive: effective,
                original_policy: policy.text.clone(),
                disposition: policy.disposition,
                message: navigation_violation_message(policy, effective, &refusal, &blocked_url),
                blocked: Blocked::Url(blocked_url),
                sample: String::new(),
                report_to: policy.report_to().map(str::to_owned),
                report_uris: policy.effective_report_uris().to_vec(),
            })
        })
        .collect()
}

/// CSP violations for policies containing `block-all-mixed-content` when a
/// request or subframe navigation is blocked as mixed content (Chromium's
/// `ContentSecurityPolicy::ReportMixedContent` / CSP3 §4.1.2).
///
/// When `redirected` is true, `before_redirects` is reported so redirect
/// targets are never leaked; for frame navigations (`is_frame`), cross-origin
/// URLs relative to `receiver` are stripped to their origin. `message` is left
/// empty because Mixed Content already emits its dedicated security console
/// error.
#[must_use]
pub fn violations_of_block_all_mixed_content(
    policies: &[Policy],
    blocked_url: &Url,
    before_redirects: &Url,
    redirected: bool,
    is_frame: bool,
    receiver: Option<&url::Origin>,
) -> Vec<Violation> {
    let reported = if redirected {
        before_redirects
    } else {
        blocked_url
    };
    let reported_url = if is_frame && receiver.is_none_or(|origin| reported.origin() != *origin) {
        origin_as_url(reported)
    } else {
        reported.clone()
    };
    policies
        .iter()
        .filter(|policy| policy.value(Directive::BlockAllMixedContent).is_some())
        .map(|policy| Violation {
            effective_directive: Directive::BlockAllMixedContent,
            original_policy: policy.text.clone(),
            disposition: policy.disposition,
            blocked: Blocked::Url(reported_url.clone()),
            sample: String::new(),
            message: String::new(),
            report_to: policy.report_to().map(str::to_owned),
            report_uris: policy.effective_report_uris().to_vec(),
        })
        .collect()
}

/// `url` cut to its origin (Chromium's `GURL::DeprecatedGetOriginAsURL`):
/// its scheme, host and port, and `/`. One of an opaque origin (`data:`,
/// `blob:` of one) keeps its scheme alone, all a report tells of it
/// anyway ([`strip_url_for_report`]).
fn origin_as_url(url: &Url) -> Url {
    let origin = url.origin();
    let text = if origin.is_tuple() {
        format!("{}/", origin.ascii_serialization())
    } else {
        format!("{}:", url.scheme())
    };
    // Both are URLs: a tuple origin's serialization is one's start, and a
    // scheme with `:` alone parses. One that somehow doesn't is told as
    // the whole URL rather than as nothing.
    Url::parse(&text).unwrap_or_else(|_| url.clone())
}

/// What Chromium's network service tells the console of a navigation to
/// `blocked_url` that `refusal`, the directive governing `effective` in
/// `policy`, refused (`ReportViolation` with its `ErrorMessage`, the
/// words of the browser's checks, not Blink's).
fn navigation_violation_message(
    policy: &Policy,
    effective: Directive,
    refusal: &Refusal<'_>,
    blocked_url: &Url,
) -> String {
    let action = match effective {
        Directive::FormAction => "Sending form data to '",
        _ => "Framing '",
    };
    let (report_only, outcome) = match policy.disposition {
        Disposition::Enforce => ("", "The request has been blocked."),
        Disposition::Report => (
            "report-only ",
            "The violation has been logged, but no further action has been taken.",
        ),
    };
    let mut message = format!(
        "{action}{blocked_url}' violates the following {report_only}Content Security Policy directive: \"{} {}\". {outcome}",
        refusal.directive.name(),
        refusal.list,
    );
    if refusal.directive != effective {
        message.push_str(&format!(
            " Note that '{}' was not explicitly set, so '{}' is used as a fallback.",
            effective.name(),
            refusal.directive.name(),
        ));
    }
    if refusal.list.allows_star() {
        message.push_str(&format!(
            " Note that '*' matches only URLs with network schemes ('http', 'https', 'ws', 'wss'), or URLs whose scheme matches `self`'s scheme. The scheme '{}:' must be added explicitly.",
            blocked_url.scheme(),
        ));
    }
    message.push('\n');
    message
}

/// The violations of `policies` by a form whose action is `url`, which
/// goes to no browser's check (a `javascript:` URL's): Blink's
/// `ContentSecurityPolicy::AllowFormAction`, with Blink's words.
#[must_use]
pub fn violations_of_form_action(policies: &[Policy], url: &Url) -> Vec<Violation> {
    violations_of_url(policies, Directive::FormAction, url)
}

/// The violations of `policies` by a `<base>` whose URL is `url` (CSP3's
/// "is base allowed for document?", Blink's
/// `ContentSecurityPolicy::AllowBaseURI`): `base-uri` alone, as it has no
/// fallback, told in Blink's words.
#[must_use]
pub fn violations_of_base_url(policies: &[Policy], url: &Url) -> Vec<Violation> {
    violations_of_url(policies, Directive::BaseUri, url)
}

/// The violations of `policies` by `url` asked of `effective` and of no
/// redirect, with no request behind it.
fn violations_of_url(policies: &[Policy], effective: Directive, url: &Url) -> Vec<Violation> {
    policies
        .iter()
        .filter_map(|policy| {
            let refusal = policy.refuses_url(effective, url, false)?;
            Some(Violation {
                effective_directive: effective,
                original_policy: policy.text.clone(),
                disposition: policy.disposition,
                blocked: Blocked::Url(url.clone()),
                sample: String::new(),
                message: url_violation_message(policy, effective, &refusal, None, url),
                report_to: policy.report_to().map(str::to_owned),
                report_uris: policy.effective_report_uris().to_vec(),
            })
        })
        .collect()
}

/// What inline content is (CSP3's type for "should element's inline type
/// behavior be blocked"; Blink's `ContentSecurityPolicy::InlineType`): a
/// `<script>`'s text, classic or module, an event handler attribute's
/// value, a `javascript:` URL navigated to, a `<style>`'s text or a
/// `style` attribute's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineType {
    Script,
    ScriptAttribute,
    Navigation,
    Style,
    StyleAttribute,
}

impl InlineType {
    /// The directive it is asked of (CSP3's "effective directive for
    /// inline checks").
    #[must_use]
    pub const fn directive(self) -> Directive {
        match self {
            Self::Script | Self::Navigation => Directive::ScriptSrcElem,
            Self::ScriptAttribute => Directive::ScriptSrcAttr,
            Self::Style => Directive::StyleSrcElem,
            Self::StyleAttribute => Directive::StyleSrcAttr,
        }
    }

    /// Whether `'strict-dynamic'` makes `'unsafe-inline'` count for nothing
    /// for it (CSP3's "does a source list allow all inline behavior for
    /// type", which looks at the type, not at the directive that governs).
    const fn is_script(self) -> bool {
        matches!(
            self,
            Self::Script | Self::ScriptAttribute | Self::Navigation
        )
    }

    /// Whether an element's nonce can let it be: a `<script>`'s or a
    /// `<style>`'s, not an attribute's or a URL's (CSP3's "does element
    /// match source list for type and source?").
    const fn takes_nonce(self) -> bool {
        matches!(self, Self::Script | Self::Style)
    }

    /// Whether a hash lets it be only with `'unsafe-hashes'` (CSP3's
    /// "unsafe-hashes flag"; Blink's `CheckUnsafeHashesAllowed`).
    const fn needs_unsafe_hashes(self) -> bool {
        matches!(
            self,
            Self::ScriptAttribute | Self::Navigation | Self::StyleAttribute
        )
    }

    /// How Chromium's console message of its violation starts
    /// (`CheckInlineAndReportViolation`).
    const fn console_what(self) -> &'static str {
        match self {
            Self::Script => "Executing inline script",
            Self::ScriptAttribute => "Executing inline event handler",
            Self::Navigation => "Running the JavaScript URL",
            Self::Style | Self::StyleAttribute => "Applying inline style",
        }
    }

    /// Whether the message tells its content's SHA-256 as the hash to add,
    /// not a placeholder: not for an event handler or a URL, whose hash
    /// would also need `'unsafe-hashes'` (Blink's
    /// `CSPDirectiveListAllowInline`).
    const fn tells_its_hash(self) -> bool {
        !matches!(self, Self::ScriptAttribute | Self::Navigation)
    }
}

/// Inline content to be asked of a document's policies, with what its
/// element carries for them.
#[derive(Debug, Clone, Copy)]
pub struct InlineCheck<'a> {
    pub kind: InlineType,
    /// The element's nonce as the check counts it (CSP3's "is element
    /// nonceable?" said yes): empty for none. Only a `<script>`'s and a
    /// `<style>`'s count.
    pub nonce: &'a str,
    /// Whether the HTML parser inserted the element (`'strict-dynamic'`
    /// lets a `<script>` it didn't run, as Blink has it).
    pub parser_inserted: bool,
    /// The content's digests, one of each algorithm
    /// [`inline_hash_algorithms`] named.
    pub digests: &'a [Hash],
    /// The content: what `sample` starts with.
    pub source: &'a str,
}

/// The most characters of the content a violation's `sample` has (CSP3's
/// "obtain the blocked sample"; Blink's `kMaxSampleLength`).
pub const MAX_SAMPLE_CHARS: usize = 40;

/// The algorithms of the hash sources the directives that govern `kind`
/// in `policies` have, in order and once each (Blink's
/// `hash_algorithms_used_`): those of the content's digests the check
/// needs, none if no policy has a hash (that counts: for an attribute or
/// a URL, one with `'unsafe-hashes'`).
#[must_use]
pub fn inline_hash_algorithms(policies: &[Policy], kind: InlineType) -> Vec<HashAlgorithm> {
    let mut algorithms: Vec<HashAlgorithm> = policies
        .iter()
        .filter_map(|policy| policy.governing(kind.directive()))
        .filter(|governing| !kind.needs_unsafe_hashes() || governing.list.allow_unsafe_hashes)
        .flat_map(|governing| governing.list.hashes.iter().map(|hash| hash.algorithm))
        .collect();
    algorithms.sort_unstable();
    algorithms.dedup();
    algorithms
}

/// The violations of `policies` by inline content, one for each policy
/// whose directive that governs it doesn't let it be (CSP3's "should
/// element's inline type behavior be blocked by Content Security Policy?";
/// Blink's `ContentSecurityPolicy::AllowInline`). The content is refused
/// if one of them [`Violation::blocks`]. `sha256` gives its SHA-256
/// digest, for a message to tell, called at most once and only for a
/// violation of a kind whose message tells it when `check.digests` has
/// none.
#[must_use]
pub fn violations_of_inline(
    policies: &[Policy],
    check: &InlineCheck<'_>,
    sha256: impl FnOnce() -> Vec<u8>,
) -> Vec<Violation> {
    let effective = check.kind.directive();
    let mut sha256 = Some(sha256);
    let mut hash_text = None;
    let mut violations = Vec::new();
    for policy in policies {
        let Some(governing) = policy.governing(effective) else {
            continue;
        };
        if inline_allowed(governing.list, check) {
            continue;
        }
        let hash = hash_text.get_or_insert_with(|| {
            if !check.kind.tells_its_hash() {
                return "sha256-...".to_owned();
            }
            let digest = check
                .digests
                .iter()
                .find(|digest| digest.algorithm == HashAlgorithm::Sha256)
                .map(|digest| digest.digest.clone())
                .or_else(|| sha256.take().map(|sha256| sha256()))
                .unwrap_or_default();
            format!(
                "sha256-{}",
                base64::engine::general_purpose::STANDARD.encode(digest)
            )
        });
        violations.push(Violation {
            effective_directive: effective,
            original_policy: policy.text.clone(),
            disposition: policy.disposition,
            blocked: Blocked::Inline,
            sample: if governing.list.reports_sample() {
                blocked_sample(check.source)
            } else {
                String::new()
            },
            message: inline_violation_message(policy, check.kind, &governing, hash),
            report_to: policy.report_to().map(str::to_owned),
            report_uris: policy.effective_report_uris().to_vec(),
        });
    }
    violations
}

/// Whether `list` lets the inline content be (CSP3's "does element match
/// source list for type and source?"; Blink's `CheckHashAgainstPolicy`,
/// then `CSPDirectiveListAllowInline`): a digest of the content its
/// hashes have (for an attribute or a URL, with `'unsafe-hashes'`); a
/// `<script>`'s or a `<style>`'s nonce; for a `<script>` the parser
/// didn't insert, `'strict-dynamic'` (Blink's, not CSP3's);
/// `'unsafe-inline'`, unless the list has a nonce or a hash (or, for a
/// script, `'strict-dynamic'`), which it is the fallback of.
fn inline_allowed(list: &SourceList, check: &InlineCheck<'_>) -> bool {
    if (!check.kind.needs_unsafe_hashes() || list.allow_unsafe_hashes)
        && check
            .digests
            .iter()
            .any(|digest| list.hashes.contains(digest))
    {
        return true;
    }
    if check.kind.takes_nonce() && list.allows_nonce(check.nonce) {
        return true;
    }
    if check.kind == InlineType::Script && list.allow_dynamic && !check.parser_inserted {
        return true;
    }
    list.allow_inline
        && list.nonces.is_empty()
        && list.hashes.is_empty()
        && !(check.kind.is_script() && list.allow_dynamic)
}

/// `source`'s start as a violation's `sample` tells it (CSP3's "obtain the
/// blocked sample"; Blink's `GatherSecurityPolicyViolationEventData`):
/// without its whitespace before and after, its first
/// [`MAX_SAMPLE_CHARS`] characters.
fn blocked_sample(source: &str) -> String {
    source
        .trim_matches(|c: char| c.is_ascii_whitespace())
        .chars()
        .take(MAX_SAMPLE_CHARS)
        .collect()
}

/// What Chromium's `CheckInlineAndReportViolation` tells the console of
/// inline content of `kind` that `refusal`, the directive governing it in
/// `policy`, refused, `hash` being what its digest would be as a source.
fn inline_violation_message(
    policy: &Policy,
    kind: InlineType,
    refusal: &Refusal<'_>,
    hash: &str,
) -> String {
    let list = refusal.list;
    let mut message = format!(
        "{} violates the following Content Security Policy directive '{} {}'.",
        kind.console_what(),
        refusal.directive.name(),
        refusal.value,
    );
    if list.allow_inline && (!list.nonces.is_empty() || !list.hashes.is_empty()) {
        message.push_str(
            " Note that 'unsafe-inline' is ignored if either a hash or nonce value is present in the source list.",
        );
    } else {
        message.push_str(&format!(
            " Either the 'unsafe-inline' keyword, a hash ('{hash}'), or a nonce ('nonce-...') is required to enable inline execution."
        ));
        if kind.needs_unsafe_hashes() && !list.allow_unsafe_hashes {
            message.push_str(
                " Note that hashes do not apply to event handlers, style attributes and javascript: navigations unless the 'unsafe-hashes' keyword is present.",
            );
        }
        if refusal.directive == Directive::DefaultSrc {
            message.push_str(&format!(
                " Note also that '{}-src' was not explicitly set, so 'default-src' is used as a fallback.",
                if kind.is_script() { "script" } else { "style" },
            ));
        }
    }
    message.push_str(match policy.disposition {
        Disposition::Enforce => " The action has been blocked.",
        Disposition::Report => {
            " The policy is report-only, so the violation has been logged but no further action has been taken."
        }
    });
    message
}

/// What is compiled that isn't fetched: a string as script, or
/// WebAssembly, both asked of `script-src` (CSP3's
/// "EnsureCSPDoesNotBlockStringCompilation" and
/// "EnsureCSPDoesNotBlockWasmByteCompilation").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvalKind {
    /// `eval`, `new Function` and the rest of what compiles a string, a
    /// string `setTimeout` or `setInterval`.
    Script,
    /// `WebAssembly`'s compiling or instantiating a module.
    Wasm,
}

impl EvalKind {
    /// Whether `list`, the directive that governs, lets it be (Blink's
    /// `CheckAllowEval`, `CheckWasmEval`): `'unsafe-eval'`, or for
    /// WebAssembly `'wasm-unsafe-eval'` too.
    const fn allowed_by(self, list: &SourceList) -> bool {
        match self {
            Self::Script => list.allow_eval,
            Self::Wasm => list.allow_eval || list.allow_wasm_unsafe_eval,
        }
    }
}

/// Whether one of `policies`, a report-only one too, refuses what `kind`
/// is: a realm's compiling from strings is turned off then, for the
/// engine to ask each time ([`violations_of_eval`]) whether one blocks
/// (Blink's `CSPDirectiveListShouldDisableEval`; report-only ones too, as
/// `ApplyPolicySideEffectsToDelegate` says, for their reports).
#[must_use]
pub fn refuses_eval(policies: &[Policy], kind: EvalKind) -> bool {
    policies.iter().any(|policy| {
        policy
            .governing(Directive::ScriptSrc)
            .is_some_and(|governing| !kind.allowed_by(governing.list))
    })
}

/// The violations of `policies` by `source` compiled as `kind`, one for
/// each policy whose `script-src` (or what it falls back to) refuses it
/// (Blink's `CSPDirectiveListAllowEval`,
/// `CSPDirectiveListAllowWasmCodeGeneration`). It is refused if one of
/// them [`Violation::blocks`].
#[must_use]
pub fn violations_of_eval(policies: &[Policy], kind: EvalKind, source: &str) -> Vec<Violation> {
    let mut violations = Vec::new();
    for policy in policies {
        let Some(governing) = policy.governing(Directive::ScriptSrc) else {
            continue;
        };
        if kind.allowed_by(governing.list) {
            continue;
        }
        violations.push(Violation {
            effective_directive: Directive::ScriptSrc,
            original_policy: policy.text.clone(),
            disposition: policy.disposition,
            blocked: match kind {
                EvalKind::Script => Blocked::Eval,
                EvalKind::Wasm => Blocked::WasmEval,
            },
            sample: if governing.list.reports_sample() {
                blocked_sample(source)
            } else {
                String::new()
            },
            message: eval_violation_message(policy, kind, &governing),
            report_to: policy.report_to().map(str::to_owned),
            report_uris: policy.effective_report_uris().to_vec(),
        });
    }
    violations
}

/// What Chromium's `CheckEvalAndReportViolation` and
/// `CheckWasmEvalAndReportViolation` tell the console of what `kind` is
/// that `refusal`, the directive governing it in `policy`, refused, with
/// `ReportEvalViolation`'s end. A string's message has a line break
/// before that end, a module's none, as Chromium's have.
fn eval_violation_message(policy: &Policy, kind: EvalKind, refusal: &Refusal<'_>) -> String {
    let mut message = format!(
        "{}: \"{} {}\".",
        match kind {
            EvalKind::Script => {
                "Evaluating a string as JavaScript violates the following Content Security Policy directive because 'unsafe-eval' is not an allowed source of script"
            }
            EvalKind::Wasm => {
                "Compiling or instantiating a WebAssembly module violates the following Content Security policy directive because 'unsafe-eval' is not an allowed source of script"
            }
        },
        refusal.directive.name(),
        refusal.value,
    );
    if refusal.directive == Directive::DefaultSrc {
        message.push_str(
            " Note that 'script-src' was not explicitly set, so 'default-src' is used as a fallback.",
        );
    }
    if kind == EvalKind::Script {
        message.push('\n');
    }
    message.push_str(match policy.disposition {
        Disposition::Enforce => " The action has been blocked.",
        Disposition::Report => {
            " The policy is report-only, so the violation has been logged but no further action has been taken."
        }
    });
    message
}

/// What Chromium adds to a violation's message when `'strict-dynamic'`
/// refused a script whose URL its list matches.
const STRICT_DYNAMIC_NOTE: &str =
    " Note that 'strict-dynamic' is present, so host-based allowlisting is disabled.";

/// The directive of `policy` that refuses a request `effective` is asked
/// of, for `url` and carrying `metadata`, with what its message notes, if
/// one does (CSP3's pre-request checks; Chromium's
/// `CSPDirectiveListAllowFromSource`). A script's or a stylesheet's
/// element's nonce the list has allows it whatever its URL; for a script,
/// `'strict-dynamic'` allows one the parser didn't insert and refuses one
/// it did, its URL not counting (the list's places are for browsers
/// without it); a worker's, never the parser's, is allowed by it too
/// (CSP3: a worker's script is script-like; Chromium's
/// `AllowDynamicWorker`).
fn refusal_of_request<'p>(
    policy: &'p Policy,
    effective: Directive,
    metadata: &FetchMetadata,
    url: &Url,
    redirected: bool,
) -> Option<(Refusal<'p>, Option<&'static str>)> {
    let governing = policy.governing(effective)?;
    let list = governing.list;
    if matches!(
        effective,
        Directive::ScriptSrcElem | Directive::StyleSrcElem
    ) && list.allows_nonce(&metadata.nonce)
    {
        return None;
    }
    // CSP3 §6.7.2.1 ("Does request match source list?"; Chromium's
    // `CSPDirectiveListAllowFromSource`): an external script whose parsed SRI
    // integrity metadata is non-empty and whose hashes are all present in the
    // governing source list is allowed, including under `'strict-dynamic'`.
    if effective == Directive::ScriptSrcElem
        && !metadata.integrity.is_empty()
        && metadata
            .integrity
            .iter()
            .all(|hash| list.hashes.contains(hash))
    {
        return None;
    }
    if effective == Directive::WorkerSrc && list.allows_dynamic() {
        return None;
    }
    let url_allowed = list.allows_url(url, &policy.self_source, redirected);
    if effective == Directive::ScriptSrcElem && list.allows_dynamic() {
        return metadata
            .parser_inserted
            .then_some((governing, url_allowed.then_some(STRICT_DYNAMIC_NOTE)));
    }
    (!url_allowed).then_some((governing, None))
}

/// What Chromium's `ReportViolationForCheckSource` tells the console of
/// `url`, which `refusal`, the directive governing `effective` in
/// `policy`, refused, `note` first among what it notes.
fn url_violation_message(
    policy: &Policy,
    effective: Directive,
    refusal: &Refusal<'_>,
    note: Option<&str>,
    url: &Url,
) -> String {
    let mut message = format!(
        "{}{}' violates the following Content Security Policy directive: \"{} {}\".",
        loading_what(effective),
        elided(url.as_str()),
        refusal.directive.name(),
        refusal.value,
    );
    message.push_str(note.unwrap_or_default());
    if refusal.directive != effective {
        message.push_str(&format!(
            " Note that '{}' was not explicitly set, so '{}' is used as a fallback.",
            effective.name(),
            refusal.directive.name(),
        ));
    }
    // What `*` leaves out is the usual surprise: say so.
    if refusal.list.allows_star() {
        message.push_str(&format!(
            " Note that '*' matches only URLs with network schemes ('http', 'https', 'ws', 'wss'), or URLs whose scheme matches `self`'s scheme. The scheme '{}:' must be added explicitly.",
            url.scheme(),
        ));
    }
    message.push_str(match policy.disposition {
        Disposition::Enforce => " The action has been blocked.",
        Disposition::Report => {
            " The policy is report-only, so the violation has been logged but no further action has been taken."
        }
    });
    message
}

/// How Chromium's console message starts for a URL `effective` is asked
/// of, up to the URL's opening quote. The directives no URL is checked
/// against have the words of a load of no kind.
const fn loading_what(effective: Directive) -> &'static str {
    match effective {
        Directive::BaseUri => "Setting the document's base URI to '",
        Directive::ConnectSrc => "Connecting to '",
        Directive::FontSrc => "Loading the font '",
        Directive::FormAction => "Sending form data to '",
        Directive::ImgSrc => "Loading the image '",
        Directive::ManifestSrc => "Loading a manifest from '",
        // Two spaces, as Chromium has it.
        Directive::MediaSrc => "Loading media from  '",
        Directive::ObjectSrc => "Loading plugin data from '",
        Directive::ScriptSrc | Directive::ScriptSrcAttr | Directive::ScriptSrcElem => {
            "Loading the script '"
        }
        Directive::StyleSrc | Directive::StyleSrcAttr | Directive::StyleSrcElem => {
            "Loading the stylesheet '"
        }
        Directive::WorkerSrc => "Creating a worker from '",
        Directive::DefaultSrc
        | Directive::BlockAllMixedContent
        | Directive::ChildSrc
        | Directive::FrameAncestors
        | Directive::FrameSrc
        | Directive::ReportTo
        | Directive::ReportUri
        | Directive::Sandbox
        | Directive::UpgradeInsecureRequests => "Fetching content from '",
    }
}

/// `url` as a console message shows it (Chromium's `KURL::ElidedString`):
/// whole up to 1024 bytes, else its first 511 and last 510 around `...`.
fn elided(url: &str) -> std::borrow::Cow<'_, str> {
    const WHOLE: usize = 1024;
    const HEAD: usize = 511;
    const TAIL: usize = 510;
    if url.len() <= WHOLE {
        return url.into();
    }
    // A serialized URL is ASCII, so these are character boundaries; one
    // that somehow isn't is shown whole.
    match (
        url.get(..HEAD),
        url.len().checked_sub(TAIL).and_then(|at| url.get(at..)),
    ) {
        (Some(head), Some(tail)) => format!("{head}...{tail}").into(),
        _ => url.into(),
    }
}

/// What Chromium's `UnrecognizedDirectiveErrorMessage` says of a name no
/// directive has.
fn unrecognized(name: &str) -> String {
    let replaced = [
        (
            "allow",
            "The 'allow' directive has been replaced with 'default-src'. Please use that directive instead, as 'allow' has no effect.",
        ),
        (
            "options",
            "The 'options' directive has been replaced with the 'unsafe-inline' and 'unsafe-eval' source expressions for the 'script-src' and 'style-src' directives. Please use those directives instead, as 'options' has no effect.",
        ),
        (
            "policy-uri",
            "The 'policy-uri' directive has been removed from the specification. Please specify a complete policy via the Content-Security-Policy header.",
        ),
        (
            "plugin-types",
            "The Content-Security-Policy directive 'plugin-types' has been removed from the specification. If you want to block plugins, consider specifying \"object-src 'none'\" instead.",
        ),
    ];
    replaced
        .into_iter()
        .find(|(old, _)| name.eq_ignore_ascii_case(old))
        .map_or_else(
            || format!("Unrecognized Content-Security-Policy directive '{name}'."),
            |(_, message)| message.to_owned(),
        )
}

/// CSP's (and Infra's) ASCII whitespace.
fn is_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0C' | '\r')
}

/// RFC 7230 HTTP token character (`tchar`), used to validate `report-to`
/// endpoint group tokens.
fn is_http_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// A nonce source's value (`'nonce-…'`; Chromium's `ParseNonce`).
fn parse_nonce(token: &str) -> Option<&str> {
    strip_prefix_ignore_case(token, "'nonce-")?
        .strip_suffix('\'')
        .filter(|nonce| is_base64(nonce))
}

/// A hash source (`'sha256-…'`; Chromium's `ParseHash`): an algorithm,
/// with or without a dash after `sha`, and a digest in base64 or
/// base64url.
fn parse_hash(token: &str) -> Option<Hash> {
    let token = token.strip_prefix('\'')?.strip_suffix('\'')?;
    let (algorithm, digest) = [
        ("sha256-", HashAlgorithm::Sha256),
        ("sha384-", HashAlgorithm::Sha384),
        ("sha512-", HashAlgorithm::Sha512),
        ("sha-256-", HashAlgorithm::Sha256),
        ("sha-384-", HashAlgorithm::Sha384),
        ("sha-512-", HashAlgorithm::Sha512),
    ]
    .into_iter()
    .find_map(|(prefix, algorithm)| {
        strip_prefix_ignore_case(token, prefix).map(|digest| (algorithm, digest))
    })?;
    let digest = decode_base64_digest(digest)?;
    Some(Hash { algorithm, digest })
}

/// A scheme (CSP's `scheme-part`), lowercase; none for what isn't one.
fn parse_scheme(text: &str) -> Option<String> {
    let mut chars = text.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid.then(|| text.to_ascii_lowercase())
}

/// A host (CSP's `host-part`, Chromium's `ParseHost`): `*`, or labels of
/// letters, digits and `-`, `*.` before them for a wildcard, the last one
/// alone empty (a trailing dot); lowercase. The host and whether it is a
/// wildcard, or none for what isn't one (an IPv6 address among them: the
/// grammar has none).
fn parse_host(text: &str) -> Option<(String, bool)> {
    if text == "*" {
        return Some((String::new(), true));
    }
    let (host, wildcard) = match text.strip_prefix("*.") {
        Some(host) => (host, true),
        None => (text, false),
    };
    let labels: Vec<&str> = host.split('.').collect();
    let last = labels.len().saturating_sub(1);
    let valid = !host.is_empty()
        && labels.iter().enumerate().all(|(at, label)| {
            (!label.is_empty() || at == last)
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        });
    valid.then(|| (host.to_ascii_lowercase(), wildcard))
}

/// A port (CSP's `port-part`): `*`, or digits; none for what isn't one,
/// or a number past what Chromium's `StringToInt` takes.
fn parse_port(text: &str) -> Option<Port> {
    if text == "*" {
        return Some(Port::Any);
    }
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse::<i32>()
        .ok()
        .and_then(|port| u32::try_from(port).ok())
        .map(Port::Number)
}

/// `text`'s percent-escapes decoded (Chromium's `DecodeUrlEscapeSequences`
/// with `kUtf8OrIsomorphic`): as UTF-8, or each byte a character when the
/// bytes aren't.
fn decode_path(text: &str) -> String {
    let bytes: Vec<u8> = percent_encoding::percent_decode_str(text).collect();
    String::from_utf8(bytes)
        .unwrap_or_else(|error| error.into_bytes().into_iter().map(char::from).collect())
}

/// A source expression, as Chromium's `ParseSource` takes it: `scheme:`,
/// or `[scheme://]host[:port][path]`, the path's `?` or `#` and what
/// follows left out (and said so), the rest decoded; none for what isn't
/// one.
fn parse_source(directive: Directive, token: &str, errors: &mut Vec<String>) -> Option<Source> {
    let mut source = Source {
        scheme: String::new(),
        host: String::new(),
        host_wildcard: false,
        port: None,
        path: String::new(),
    };
    let mut rest = token;
    if let Some(at) = rest.find([':', '/'])
        && let Some(after) = rest.get(at..).and_then(|after| after.strip_prefix(':'))
    {
        if after.is_empty() {
            source.scheme = parse_scheme(rest.get(..at)?)?;
            return Some(source);
        }
        if let Some(after) = after.strip_prefix('/') {
            source.scheme = parse_scheme(rest.get(..at)?)?;
            rest = after.strip_prefix('/')?;
        }
    }
    let host_end = rest.find([':', '/']).unwrap_or(rest.len());
    (source.host, source.host_wildcard) = parse_host(rest.get(..host_end)?)?;
    rest = rest.get(host_end..)?;
    if let Some(port) = rest.strip_prefix(':') {
        let port_end = port.find('/').unwrap_or(port.len());
        source.port = Some(parse_port(port.get(..port_end)?)?);
        rest = port.get(port_end..)?;
    }
    // What is left starts with `/`: the host and the port end there.
    if !rest.is_empty() {
        let path_end = rest.find(['?', '#']);
        source.path = decode_path(rest.get(..path_end.unwrap_or(rest.len()))?);
        if let Some(end) = path_end {
            let ignoring = if rest.get(end..)?.starts_with('?') {
                "The query component, including the '?', will be ignored."
            } else {
                "The fragment identifier, including the '#', will be ignored."
            };
            errors.push(format!(
                "The source list for Content Security Policy directive '{}' contains a source with an invalid path: '{rest}'. {ignoring}",
                directive.name()
            ));
        }
    }
    Some(source)
}

/// How a source's scheme or port matches a URL's (Chromium's
/// `SchemeMatchingResult`, `PortMatchingResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Matching {
    No,
    Exactly,
    /// `http` to `https`, port 80 to 443: allowed together.
    Upgrade,
    /// `:*`, or no port and the URL's scheme's default: an upgrade's too.
    Wildcard,
}

/// Chromium's `MatchScheme`.
fn scheme_matching(source: &str, url: &str) -> Matching {
    match (source, url) {
        (a, b) if a == b => Matching::Exactly,
        ("http", "https") | ("ws", "wss") => Matching::Upgrade,
        _ => Matching::No,
    }
}

fn default_port(scheme: &str) -> Option<u32> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

/// Chromium's `SourceAllowPort`: `port` the URL's, its scheme's default
/// without one (none for a scheme that has none). A source without a port
/// takes the URL's scheme's default (so `http://b.example` matches
/// `https://b.example`, upgraded).
fn port_matching(source: &Source, port: Option<u32>, scheme: &str) -> Matching {
    let source_port = match source.port {
        Some(Port::Any) => return Matching::Wildcard,
        Some(Port::Number(port)) => Some(port),
        None => None,
    };
    if source_port == port {
        return if source_port.is_none() {
            Matching::Wildcard
        } else {
            Matching::Exactly
        };
    }
    let default = default_port(scheme);
    // One of the two is the scheme's default, unsaid.
    if source_port.or(default) == port.or(default) {
        return Matching::Wildcard;
    }
    if source_port.or_else(|| default_port(&source.scheme)) == Some(80)
        && port.or(default) == Some(443)
    {
        return Matching::Upgrade;
    }
    Matching::No
}

/// Chromium's `SourceAllowHost`: a URL of a scheme that isn't special has
/// no host to it.
fn host_allows(source: &Source, url: &Url) -> bool {
    let host = if matches!(
        url.scheme(),
        "http" | "https" | "ws" | "wss" | "ftp" | "file"
    ) {
        url.host_str().unwrap_or_default()
    } else {
        ""
    };
    if !source.host_wildcard {
        return host == source.host;
    }
    source.host.is_empty()
        || host
            .strip_suffix(source.host.as_str())
            .is_some_and(|subdomains| subdomains.ends_with('.'))
}

/// Chromium's `SourceAllowPath`: a source's path that ends with `/` is
/// every path under it, any other that path alone; the URL's path decoded
/// first.
fn path_allows(source: &Source, url: &Url) -> bool {
    if source.path.is_empty() {
        return true;
    }
    let path = decode_path(url.path());
    if source.path == "/" && path.is_empty() {
        return true;
    }
    if source.path.ends_with('/') {
        path.starts_with(&source.path)
    } else {
        path == source.path
    }
}

/// Whether `source` matches `url` for a policy whose `'self'` is of scheme
/// `self_scheme` (Chromium's `CheckCSPSource`): a scheme source by its
/// scheme alone; a host source by its scheme (the policy's if it has none:
/// an empty one matches none), host, port and path, an upgrade (`http` to
/// `https`) of the scheme only with one of the port, and the other way
/// round; the path not at all after a redirect.
fn source_allows(source: &Source, url: &Url, self_scheme: &str, redirected: bool) -> bool {
    let scheme = if source.scheme.is_empty() {
        self_scheme
    } else {
        source.scheme.as_str()
    };
    let schemes = if scheme.is_empty() {
        Matching::No
    } else {
        scheme_matching(scheme, url.scheme())
    };
    if source.is_scheme_only() || schemes == Matching::No {
        return source.is_scheme_only() && schemes != Matching::No;
    }
    let port = url.port_or_known_default().map(u32::from);
    let ports = port_matching(source, port, url.scheme());
    // An upgraded scheme wants a port that may be upgraded, and an upgraded
    // port an upgraded scheme.
    if ports == Matching::No
        || (schemes == Matching::Upgrade
            && !matches!(ports, Matching::Upgrade | Matching::Wildcard))
        || (ports == Matching::Upgrade && schemes != Matching::Upgrade)
    {
        return false;
    }
    host_allows(source, url) && (redirected || path_allows(source, url))
}

/// Whether `url` matches `'self'`, `own`, by CSP3's rule for it (step 4
/// of "does url match expression in origin with redirect count"; Blink's
/// `CSPSourceMatchesAsSelf`): the same origin; or the same host, on the
/// same port or both schemes' defaults, where `url` is `https:` or `wss:`,
/// or `own` is `http:`. So an `https:` page's `'self'` is its `wss:`
/// sockets' too, and an `http:` page's its `https:`, `ws:` and `wss:`
/// ones'. A `file:` one is any `file:` URL. Its path is never asked of: a
/// redirect changes nothing. (Chromium's browser matches `'self'` as any
/// source, which tells the same of what it is asked of: navigations,
/// never to a socket.)
fn self_allows(own: &SelfSource, url: &Url) -> bool {
    if own.scheme.is_empty() {
        return false;
    }
    if own.scheme == "file" {
        return url.scheme() == "file";
    }
    let host = if matches!(
        url.scheme(),
        "http" | "https" | "ws" | "wss" | "ftp" | "file"
    ) {
        url.host_str().unwrap_or_default()
    } else {
        ""
    };
    if host != own.host {
        return false;
    }
    let port = url.port_or_known_default();
    if url.scheme() == own.scheme && port == own.port {
        return true;
    }
    let own_default = own.port.is_none() || own.port.map(u32::from) == default_port(&own.scheme);
    // `url` keeps no port that is its scheme's default.
    let url_default = url.port().is_none();
    (port == own.port || (own_default && url_default))
        && (matches!(url.scheme(), "https" | "wss") || own.scheme == "http")
}

#[cfg(test)]
mod tests;
