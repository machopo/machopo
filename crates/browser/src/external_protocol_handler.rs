//! URLs that other programs open (`mailto:`, `slack:`), which a page's
//! navigation is handed over to the system for (Chromium's
//! `ExternalProtocolHandler`). Whatever such a program does wrong with a URL
//! any page can reach, so a page has to get past all of these:
//!
//! 1. the schemes no page may launch ([`block_state`]);
//! 2. its frame's sandbox (`WebContents::hand_over`);
//! 3. the user having done something in a page since the last one, so that a
//!    page can't flood them;
//! 4. a program that opens the URL, which the [`ExternalProtocolDelegate`]
//!    looks up;
//! 5. the user saying so, except for `mailto:`, and unless they said once that
//!    the site always may ([`ExternalProtocolPermission`]).
//!
//! The navigation goes nowhere, whatever becomes of it: the page stays.
//!
//! [`ExternalProtocolPermission`]: crate::ExternalProtocolPermission

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use base::SequenceNumber;
use base::memory::{self, Part};

use crate::navigation_request::CspReporter;

/// The system that URLs are handed over to. Both are called on a thread of
/// their own, and may block it.
pub trait ExternalProtocolDelegate: Send + Sync {
    /// The name of the program that opens `url`, as the user knows it; none
    /// if no program does.
    fn application_name(&self, url: &str) -> Option<String>;
    /// Has that program open `url`.
    fn open(&self, url: &str);
}

/// Hands URLs over for every tab that has it: an embedder gives all its tabs
/// the same one ([`WebContents::set_external_protocol_handler`]), as a page in
/// one tab isn't to go on where a page in another was stopped.
///
/// [`WebContents::set_external_protocol_handler`]: crate::WebContents::set_external_protocol_handler
// Shared with the threads that ask the system, which may outlive the tab.
#[derive(Clone)]
pub struct ExternalProtocolHandler(Arc<Shared>);

struct Shared {
    delegate: Box<dyn ExternalProtocolDelegate>,
    /// Off from one request until the user next does something in a page
    /// (Chromium's `g_accept_requests`). Only the UI thread's: atomic for
    /// what it is shared with, not for what it says.
    accepts_requests: AtomicBool,
}

impl ExternalProtocolHandler {
    pub fn new(delegate: Box<dyn ExternalProtocolDelegate>) -> Self {
        Self(Arc::new(Shared {
            delegate,
            accepts_requests: AtomicBool::new(true),
        }))
    }

    /// The user did something in a page (`PermitLaunchUrl`): the next
    /// request may go on.
    pub(crate) fn permit_launch(&self) {
        self.0.accepts_requests.store(true, Ordering::Relaxed);
    }

    /// Whether a request may go on; no other may after it.
    pub(crate) fn take_permit(&self) -> bool {
        self.0.accepts_requests.swap(false, Ordering::Relaxed)
    }

    /// Asks which program opens `url`, and tells `done`, on another thread.
    fn look_up(&self, url: String, done: impl FnOnce(Option<String>) + Send + 'static) {
        self.on_a_thread(move |delegate| done(delegate.application_name(&url)));
    }

    /// Has the program that opens `url`, escaped, do so.
    pub(crate) fn open(&self, url: String) {
        self.on_a_thread(move |delegate| delegate.open(&url));
    }

    fn on_a_thread(&self, ask: impl FnOnce(&dyn ExternalProtocolDelegate) + Send + 'static) {
        let shared = Arc::clone(&self.0);
        // One at a time, as each takes the user's doing something: no pool.
        let started = std::thread::Builder::new()
            .name("ExternalProtocol".to_owned())
            .spawn(move || {
                let _part = memory::part(Part::Ui);
                ask(&*shared.delegate)
            });
        if let Err(error) = started {
            tracing::warn!(%error, "no thread to ask the system for another program");
        }
    }
}

/// The same one, that is, with what it allows shared.
impl PartialEq for ExternalProtocolHandler {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Default for ExternalProtocolHandler {
    /// One that no program opens anything for.
    fn default() -> Self {
        struct NoPrograms;
        impl ExternalProtocolDelegate for NoPrograms {
            fn application_name(&self, _: &str) -> Option<String> {
                None
            }
            fn open(&self, _: &str) {}
        }
        Self::new(Box::new(NoPrograms))
    }
}

/// Whether a page may launch a scheme (Chromium's
/// `ExternalProtocolHandler::BlockState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockState {
    Block,
    /// Without asking the user.
    DontBlock,
    Ask,
}

/// The schemes no page may launch (`kDeniedSchemes`): what the system does
/// with them is run a file, run a script, or show what is on this machine.
const DENIED_SCHEMES: [&str; 17] = [
    "afp",
    "applescript",
    "data",
    "disk",
    "disks",
    "file",
    "hcp",
    "ie.http",
    "javascript",
    "mk",
    "ms-help",
    "nntp",
    "res",
    "shell",
    "vbscript",
    "view-source",
    "vnd.ms.radio",
];

/// Whether a page may launch `scheme`, in lower case (`GetBlockState`, but
/// for the flood protection, which is [`ExternalProtocolHandler`]'s).
pub(crate) fn block_state(scheme: &str) -> BlockState {
    // `C:/WINDOWS/system32/notepad.exe` is a URL too, and a program to run.
    let is_drive = scheme.len() == 1;
    // What a program that wants no page to reach it names its scheme.
    let is_local_only = scheme.starts_with("local+");
    if is_drive || is_local_only || DENIED_SCHEMES.contains(&scheme) {
        BlockState::Block
    } else if scheme == "mailto" {
        // Every system has a program for it, and it only starts a letter.
        BlockState::DontBlock
    } else {
        BlockState::Ask
    }
}

/// `url` parsed, if it isn't one of the browser's own schemes. As parsed: what
/// a renderer sends may read as another scheme until its tabs, line ends and
/// leading spaces are out of it.
pub(crate) fn external_url(url: &str) -> Option<url::Url> {
    url::Url::parse(url).ok().filter(is_external)
}

/// Whether `url` isn't one of the browser's own schemes: those it loads,
/// those it leaves alone, and `javascript:`, which a document runs. A server
/// may redirect a navigation to it then, too (`IsSafeRedirectTarget`).
pub(crate) fn is_external(url: &url::Url) -> bool {
    !matches!(
        url.scheme(),
        "about"
            | "blob"
            | "data"
            | "file"
            | "filesystem"
            | "http"
            | "https"
            | "javascript"
            | "ws"
            | "wss"
    )
}

/// `url` with everything escaped that could be more than a URL to a program
/// (Chromium's `EscapeExternalHandlerValue`): all but letters, digits,
/// `!#$&'()*+,-./:;=?@[]_~`, and escapes that are there already.
fn escape_external_handler_value(url: &str) -> String {
    let mut escaped = String::with_capacity(url.len());
    let mut rest = url.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        let is_escape = byte == b'%'
            && after
                .get(..2)
                .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit));
        if is_escape || byte.is_ascii_alphanumeric() || b"!#$&'()*+,-./:;=?@[]_~".contains(&byte) {
            escaped.push(char::from(byte));
        } else {
            escaped.push_str(&format!("%{byte:02X}"));
        }
        rest = after;
    }
    escaped
}

/// What the user is asked before a page has another program open a URL
/// ([`WebContents::external_protocol_dialog`]).
///
/// [`WebContents::external_protocol_dialog`]: crate::WebContents::external_protocol_dialog
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalProtocolDialog {
    /// Which of the tab's it is: its answer names it.
    pub id: u64,
    /// The program's name.
    pub application: String,
    /// The site that asks; none if there is no telling.
    pub origin: Option<url::Origin>,
    /// Whether the user may have it asked no more
    /// ([`ExternalProtocolReply::Open::always`]).
    pub can_be_remembered: bool,
}

/// The user's answer to an [`ExternalProtocolDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalProtocolReply {
    /// The program is to open the URL; `always`, too, whenever the site has
    /// another of its scheme.
    Open { always: bool },
    /// It isn't. That is never remembered.
    Cancel,
}

/// Who asks for another program to open a URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExternalProtocolInitiator {
    /// The site to name to the user.
    pub(crate) origin: Option<url::Origin>,
    /// The site that what the user says is remembered of, if it can be: the
    /// document's own origin. That isn't always the one to name: a sandboxed
    /// frame is named for the site it was loaded from, whose permissions it
    /// hasn't got.
    pub(crate) remembered_of: Option<url::Origin>,
    /// The document whose console hears what comes of it.
    pub(crate) reporter: Option<CspReporter>,
}

impl ExternalProtocolInitiator {
    /// A document of `origin`, at `url`. An opaque origin (of a sandboxed
    /// frame) says nothing to the user, the site it was loaded from does
    /// (Chromium's precursor origin).
    pub(crate) fn document(
        origin: Option<&url::Origin>,
        url: Option<&str>,
        reporter: Option<CspReporter>,
    ) -> Self {
        Self {
            origin: origin
                .filter(|origin| origin.is_tuple())
                .cloned()
                .or_else(|| Some(url::Url::parse(url?).ok()?.origin()))
                .filter(url::Origin::is_tuple),
            remembered_of: origin
                .filter(|origin| site::is_potentially_trustworthy_origin(origin))
                .cloned(),
            reporter,
        }
    }

    /// The server that redirected a navigation from `url`, whoever asked for
    /// it (`NavigationURLLoaderImpl::MaybeStartLoader`, by the last but one of
    /// the URLs it went through): only what that server sends is up to it.
    pub(crate) fn redirect(url: &str, reporter: Option<CspReporter>) -> Self {
        let origin = url::Url::parse(url).ok().map(|url| url.origin());
        Self::document(origin.as_ref(), None, reporter)
    }
}

/// A page's request that another program open a URL.
pub(crate) struct ExternalProtocolRequest {
    /// Escaped.
    pub(crate) url: String,
    /// All the console is told of the URL (`ElideUrlForConsole`): the
    /// document may be another site's than what a redirect put in it (a
    /// sign-in's authorization code).
    pub(crate) scheme: String,
    /// The user is asked first.
    pub(crate) asks: bool,
    pub(crate) initiator: ExternalProtocolInitiator,
    /// The main frame's as it asked.
    pub(crate) main_frame_origin: Option<url::Origin>,
}

impl ExternalProtocolRequest {
    pub(crate) fn new(
        url: &url::Url,
        asks: bool,
        initiator: ExternalProtocolInitiator,
        main_frame_origin: Option<url::Origin>,
    ) -> Self {
        Self {
            url: escape_external_handler_value(url.as_str()),
            scheme: url.scheme().to_owned(),
            asks,
            initiator,
            main_frame_origin,
        }
    }
}

/// A tab's requests: one at a time.
pub(crate) struct ExternalProtocolRequests {
    pub(crate) handler: ExternalProtocolHandler,
    ids: SequenceNumber<u64>,
    /// The one whose program is being looked up, by its id. A later one takes
    /// its place: the answer to it is nothing's then.
    looking_up: Option<(u64, ExternalProtocolRequest)>,
    /// The one the user is asked about.
    asking: Option<(ExternalProtocolDialog, ExternalProtocolRequest)>,
    /// The sites that had a program open a URL since the page was loaded, of
    /// those that can be remembered: no frame of it need be theirs, as a
    /// page of another tab may have navigated this one.
    pub(crate) launched_for: HashSet<url::Origin>,
}

impl ExternalProtocolRequests {
    pub(crate) fn new() -> Self {
        Self {
            handler: ExternalProtocolHandler::default(),
            ids: SequenceNumber::starting_at(1),
            looking_up: None,
            asking: None,
            launched_for: HashSet::new(),
        }
    }

    /// Has the program that opens `request`'s URL looked up: `done` is told
    /// its name, with the id to give [`Self::looked_up`], on another thread.
    pub(crate) fn look_up(
        &mut self,
        request: ExternalProtocolRequest,
        done: impl FnOnce(u64, Option<String>) + Send + 'static,
    ) {
        let id = self.ids.get_next();
        self.handler
            .look_up(request.url.clone(), move |application| {
                done(id, application);
            });
        self.looking_up = Some((id, request));
    }

    /// The request whose program was looked up as `id`, unless another took
    /// its place.
    pub(crate) fn looked_up(&mut self, id: u64) -> Option<ExternalProtocolRequest> {
        self.looking_up
            .take_if(|(looking_up, _)| *looking_up == id)
            .map(|(_, request)| request)
    }

    /// The user is asked about `request` from now on, which was looked up as
    /// `id`, for `application` to open it.
    pub(crate) fn ask(&mut self, id: u64, application: String, request: ExternalProtocolRequest) {
        let dialog = ExternalProtocolDialog {
            id,
            application,
            origin: request.initiator.origin.clone(),
            can_be_remembered: request.initiator.remembered_of.is_some(),
        };
        self.asking = Some((dialog, request));
    }

    /// Whether there is none: neither is a program being looked up, nor the
    /// user asked.
    pub(crate) fn is_empty(&self) -> bool {
        self.looking_up.is_none() && self.asking.is_none()
    }

    pub(crate) fn dialog(&self) -> Option<&ExternalProtocolDialog> {
        self.asking.as_ref().map(|(dialog, _)| dialog)
    }

    /// The user answered dialog `id`: what it was about, if it is still the
    /// one shown.
    pub(crate) fn answered(&mut self, id: u64) -> Option<ExternalProtocolRequest> {
        self.asking
            .take_if(|(dialog, _)| dialog.id == id)
            .map(|(_, request)| request)
    }

    /// The user isn't asked any more, as if they had said no. Whether they
    /// were.
    pub(crate) fn close(&mut self) -> bool {
        self.asking.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn some_schemes_are_never_launched() {
        for scheme in DENIED_SCHEMES {
            assert_eq!(block_state(scheme), BlockState::Block, "{scheme}");
        }
        for scheme in ["c", "z", "local+app"] {
            assert_eq!(block_state(scheme), BlockState::Block, "{scheme}");
        }
        assert_eq!(block_state("mailto"), BlockState::DontBlock);
        for scheme in ["slack", "tel", "ftp", "mailto2", "local", "localapp", "cc"] {
            assert_eq!(block_state(scheme), BlockState::Ask, "{scheme}");
        }
    }

    #[test]
    fn a_url_of_the_browsers_own_is_no_other_programs() {
        let scheme = |url: &str| external_url(url).map(|url| url.scheme().to_owned());
        for url in [
            "about:blank",
            "blob:https://a.example/1",
            "data:,a",
            "file:///a",
            "filesystem:https://a.example/temporary/b",
            "http://a.example/",
            "https://a.example/",
            "java\nscript:1",
            "ws://a.example/",
            "wss://a.example/",
            // As a renderer taken over might write them.
            " https://a.example/",
            "ht\ntps://a.example/",
            "\u{1}FILE:///a",
            "no scheme",
            "",
        ] {
            assert_eq!(scheme(url), None, "{url:?}");
        }
        assert_eq!(scheme("slack://a").as_deref(), Some("slack"));
        assert_eq!(scheme("MailTo:a@b.example").as_deref(), Some("mailto"));
        // Denied as what it is.
        assert_eq!(scheme("vb\nscript:1").as_deref(), Some("vbscript"));
    }

    #[test]
    fn a_program_gets_an_escaped_url() {
        let same = |url: &str| assert_eq!(escape_external_handler_value(url), url);
        same("slack://a.b/c?d=e&f=(g)*h+i,j;k@l!m$n'o~p_q-r#s[t]");
        same("mailto:a%20b%c3%BC@c.example");
        assert_eq!(
            escape_external_handler_value("a:\" `<>\\^{|}\u{7f}\n\u{0}ü"),
            "a:%22%20%60%3C%3E%5C%5E%7B%7C%7D%7F%0A%00%C3%BC"
        );
        // Not escapes.
        assert_eq!(escape_external_handler_value("a:%"), "a:%25");
        assert_eq!(escape_external_handler_value("a:%2"), "a:%252");
        assert_eq!(escape_external_handler_value("a:%g0%0g"), "a:%25g0%250g");
        // Doing it again changes nothing.
        let once = escape_external_handler_value("a:%zz \u{fc}");
        assert_eq!(escape_external_handler_value(&once), once);
    }

    #[test]
    fn a_request_needs_the_user_to_have_done_something_since_the_last() {
        let handler = ExternalProtocolHandler::default();
        let another_tabs = handler.clone();
        assert!(handler.take_permit());
        assert!(!handler.take_permit());
        assert!(!another_tabs.take_permit());
        another_tabs.permit_launch();
        assert!(handler.take_permit());
    }
}
