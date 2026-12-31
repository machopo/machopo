//! The page in place of one that didn't load (Chromium's
//! `error_page::LocalizedError` and `neterror.html`): what went wrong as a
//! title, why in a sentence, the error's code, and a button that loads it
//! again if that may help. It is the browser speaking, so it is in the UI's
//! language, and looks as what the UI shows for a renderer that has gone.
//!
//! A child frame's says less: it is in another site's page, which has other
//! things to show.

use l10n::{Locale, UiStrings};
use protocol::network::{NetError, NetErrorCode};

/// Where an error page is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    /// The tab's main frame. `scripts`: its sandbox lets them run, as the
    /// button's has to.
    MainFrame {
        scripts: bool,
    },
    ChildFrame,
}

const MAIN_FRAME_STYLE: &str = "\
body{margin:0;background:#f8f9fa;color:#202124;font:14px/1.4 system-ui,sans-serif}\
main{box-sizing:border-box;max-width:448px;margin:0 auto;padding:25vh 24px 24px;overflow-wrap:anywhere}\
svg{display:block;fill:#5f6368}\
h1{margin:16px 0;font-size:20px;font-weight:400}\
p{margin:16px 0;color:#5f6368}\
.details{font-size:12px}\
button{min-width:88px;height:32px;margin:12px 0 0;padding:0 16px;border:0;border-radius:4px;\
background:#1a73e8;color:#fff;font:inherit}";

/// The sentence shows while the pointer is over the frame. It keeps its place
/// when it doesn't, so the face stays where it is, unless there is no room for
/// both.
const CHILD_FRAME_STYLE: &str = "\
html,body{height:100%}\
body{display:flex;flex-direction:column;align-items:center;justify-content:center;margin:0;\
background:#e8eaed;color:#5f6368;font:14px/1.4 system-ui,sans-serif;text-align:center}\
svg{flex:none;fill:#5f6368}\
p{margin:12px 16px 0;overflow-wrap:anywhere;visibility:hidden}\
body:hover{background:#f8f9fa}\
body:hover p{visibility:visible}\
@media (max-width:200px),(max-height:120px){svg{width:24px;height:24px}p{display:none}}";

/// The face the UI shows for a renderer that has gone too.
const SAD_FACE: &str = "\
<svg width=\"48\" height=\"48\" viewBox=\"-24 -24 48 48\">\
<circle r=\"22\" fill=\"none\" stroke=\"#5f6368\" stroke-width=\"3\"/>\
<path d=\"M-10.5-8.5h5v5h-5zM5.5-8.5h5v5h-5z\"/>\
<path d=\"M-8.1 8.1A10 10 0 0 1 8.1 8.1\" fill=\"none\" stroke=\"#5f6368\" stroke-width=\"3\"/>\
</svg>";

/// The markup of the page for `url`, which failed to load for `error`, in the
/// language of `locale` or English.
pub(crate) fn markup(error: &NetError, url: &str, place: Place, locale: &Locale) -> String {
    let mut strings = UiStrings::new(locale);
    let url = url::Url::parse(url).ok();
    let host = url.as_ref().and_then(url::Url::host_str);
    let title = title(error.code, &mut strings);
    let reason = escape(&reason(error.code, host, &mut strings));
    // The tab is still the site's.
    let tab_title = escape(host.unwrap_or(&title));
    let (style, content) = match place {
        Place::MainFrame { scripts } => {
            let button = if scripts && may_load_the_next_time(error.code) {
                let reload = escape(&strings.reload());
                format!("<button onclick=\"location.reload()\">{reload}</button>")
            } else {
                String::new()
            };
            let content = format!(
                "<main>{SAD_FACE}<h1>{}</h1><p>{reason}</p>\
                 <p class=\"details\">{}<br>{}</p>{button}</main>",
                escape(&title),
                error.code.name(),
                escape(&error.detail),
            );
            (MAIN_FRAME_STYLE, content)
        }
        Place::ChildFrame => (CHILD_FRAME_STYLE, format!("{SAD_FACE}<p>{reason}</p>")),
    };
    // `lang` is also which of the languages' Chinese characters it is drawn
    // with.
    format!(
        "<!DOCTYPE html><html lang=\"{locale}\"><meta charset=\"utf-8\">\
         <title>{tab_title}</title><style>{style}</style><body>{content}"
    )
}

/// What went wrong, told apart by what there is to do about it: the site is
/// away, it doesn't work, it may not be who it says, and so on.
fn title(code: NetErrorCode, strings: &mut UiStrings) -> String {
    match code {
        NetErrorCode::NameNotResolved
        | NetErrorCode::ConnectionRefused
        | NetErrorCode::ConnectionReset
        | NetErrorCode::ConnectionFailed
        | NetErrorCode::TimedOut => strings.load_site_unreachable_title(),
        NetErrorCode::TooManyRedirects
        | NetErrorCode::InvalidRedirect
        | NetErrorCode::UnsafeRedirect
        | NetErrorCode::ContentDecodingFailed => strings.load_not_working_title(),
        NetErrorCode::SslProtocolError
        | NetErrorCode::CertAuthorityInvalid
        | NetErrorCode::CertDateInvalid
        | NetErrorCode::CertCommonNameInvalid
        | NetErrorCode::CertInvalid => strings.load_not_secure_title(),
        NetErrorCode::FileNotFound | NetErrorCode::AccessDenied => strings.load_file_title(),
        NetErrorCode::BlockedByResponse
        | NetErrorCode::BlockedByCsp
        | NetErrorCode::BlockedByClient
        | NetErrorCode::BlockedByMixedContent
        | NetErrorCode::BlockedByOrb
        | NetErrorCode::UnsafePort => strings.load_blocked_title(),
        NetErrorCode::InvalidUrl
        | NetErrorCode::UnknownUrlScheme
        | NetErrorCode::CacheMiss
        | NetErrorCode::InsufficientResources
        | NetErrorCode::Aborted
        | NetErrorCode::Failed => strings.load_not_opened_title(),
    }
}

/// Why, in a sentence. One about the site is only of a URL that has a `host`.
fn reason(code: NetErrorCode, host: Option<&str>, strings: &mut UiStrings) -> String {
    let about_the_site: fn(&mut UiStrings, &str) -> String = match code {
        NetErrorCode::NameNotResolved => UiStrings::load_name_not_resolved_text,
        NetErrorCode::ConnectionRefused => UiStrings::load_connection_refused_text,
        NetErrorCode::ConnectionReset => UiStrings::load_connection_reset_text,
        NetErrorCode::ConnectionFailed => UiStrings::load_connection_failed_text,
        NetErrorCode::TimedOut => UiStrings::load_timed_out_text,
        NetErrorCode::TooManyRedirects => UiStrings::load_too_many_redirects_text,
        NetErrorCode::UnsafeRedirect => UiStrings::load_unsafe_redirect_text,
        NetErrorCode::InvalidRedirect | NetErrorCode::ContentDecodingFailed => {
            UiStrings::load_unreadable_response_text
        }
        NetErrorCode::SslProtocolError => UiStrings::load_no_secure_answer_text,
        NetErrorCode::CertAuthorityInvalid => UiStrings::load_certificate_issuer_text,
        NetErrorCode::CertDateInvalid => UiStrings::load_certificate_date_text,
        NetErrorCode::CertCommonNameInvalid => UiStrings::load_certificate_name_text,
        NetErrorCode::CertInvalid => UiStrings::load_certificate_invalid_text,
        NetErrorCode::BlockedByResponse => UiStrings::load_blocked_by_site_text,
        NetErrorCode::FileNotFound => return strings.load_file_not_found_text(),
        NetErrorCode::AccessDenied => return strings.load_file_access_denied_text(),
        NetErrorCode::BlockedByCsp => return strings.load_blocked_by_page_text(),
        NetErrorCode::BlockedByClient
        | NetErrorCode::BlockedByMixedContent
        | NetErrorCode::BlockedByOrb
        | NetErrorCode::UnsafePort => return strings.load_blocked_for_safety_text(),
        NetErrorCode::InvalidUrl => return strings.load_invalid_address_text(),
        NetErrorCode::UnknownUrlScheme => return strings.load_unknown_address_text(),
        NetErrorCode::CacheMiss
        | NetErrorCode::InsufficientResources
        | NetErrorCode::Aborted
        | NetErrorCode::Failed => return strings.load_failed_text(),
    };
    match host {
        Some(host) => about_the_site(strings, host),
        None => strings.load_failed_text(),
    }
}

/// Whether loading it again, with nothing else done, may go otherwise.
fn may_load_the_next_time(code: NetErrorCode) -> bool {
    match code {
        NetErrorCode::NameNotResolved
        | NetErrorCode::ConnectionRefused
        | NetErrorCode::ConnectionReset
        | NetErrorCode::ConnectionFailed
        | NetErrorCode::TimedOut
        | NetErrorCode::TooManyRedirects
        | NetErrorCode::InvalidRedirect
        | NetErrorCode::ContentDecodingFailed
        | NetErrorCode::SslProtocolError
        | NetErrorCode::CertAuthorityInvalid
        | NetErrorCode::CertDateInvalid
        | NetErrorCode::CertCommonNameInvalid
        | NetErrorCode::CertInvalid
        | NetErrorCode::CacheMiss
        | NetErrorCode::InsufficientResources
        | NetErrorCode::Aborted
        | NetErrorCode::Failed => true,
        NetErrorCode::UnsafeRedirect
        | NetErrorCode::FileNotFound
        | NetErrorCode::AccessDenied
        | NetErrorCode::InvalidUrl
        | NetErrorCode::UnknownUrlScheme
        | NetErrorCode::BlockedByResponse
        | NetErrorCode::BlockedByCsp
        | NetErrorCode::BlockedByClient
        | NetErrorCode::BlockedByMixedContent
        | NetErrorCode::BlockedByOrb
        | NetErrorCode::UnsafePort => false,
    }
}

/// `text` as HTML's: a URL in an error's detail may be anyone's.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN_FRAME: Place = Place::MainFrame { scripts: true };

    /// A code, why it is so for a site called `example.com`, and whether there
    /// is a button to load it again.
    type Reason = (NetErrorCode, &'static str, bool);

    /// The codes with a page's title.
    const PAGES: [(&str, &[Reason]); 6] = [
        (
            "This site can't be reached",
            &[
                (
                    NetErrorCode::NameNotResolved,
                    "example.com could not be found. Check the address for typos.",
                    true,
                ),
                (
                    NetErrorCode::ConnectionRefused,
                    "example.com refused to connect.",
                    true,
                ),
                (
                    NetErrorCode::ConnectionReset,
                    "The connection to example.com was interrupted.",
                    true,
                ),
                (
                    NetErrorCode::ConnectionFailed,
                    "example.com can't be reached right now.",
                    true,
                ),
                (
                    NetErrorCode::TimedOut,
                    "example.com took too long to respond.",
                    true,
                ),
            ],
        ),
        (
            "This page isn't working",
            &[
                (
                    NetErrorCode::TooManyRedirects,
                    "example.com redirected too many times.",
                    true,
                ),
                (
                    NetErrorCode::UnsafeRedirect,
                    "example.com redirected to an address that sites may not open.",
                    false,
                ),
                (
                    NetErrorCode::InvalidRedirect,
                    "example.com sent a response that can't be read.",
                    true,
                ),
                (
                    NetErrorCode::ContentDecodingFailed,
                    "example.com sent a response that can't be read.",
                    true,
                ),
            ],
        ),
        (
            "A secure connection can't be made",
            &[
                (
                    NetErrorCode::SslProtocolError,
                    "example.com didn't answer as a secure site does.",
                    true,
                ),
                (
                    NetErrorCode::CertAuthorityInvalid,
                    "The certificate of example.com isn't from an issuer your computer trusts.",
                    true,
                ),
                (
                    NetErrorCode::CertDateInvalid,
                    "The certificate of example.com has expired or isn't valid yet. \
                     Check that your computer's date is right.",
                    true,
                ),
                (
                    NetErrorCode::CertCommonNameInvalid,
                    "The certificate is another site's, not that of example.com.",
                    true,
                ),
                (
                    NetErrorCode::CertInvalid,
                    "The certificate of example.com isn't valid.",
                    true,
                ),
            ],
        ),
        (
            "This file can't be opened",
            &[
                (
                    NetErrorCode::FileNotFound,
                    "It may have been moved, renamed or deleted.",
                    false,
                ),
                (
                    NetErrorCode::AccessDenied,
                    "You don't have permission to read it.",
                    false,
                ),
            ],
        ),
        (
            "This page is blocked",
            &[
                (
                    NetErrorCode::BlockedByResponse,
                    "example.com doesn't allow its page to be shown here.",
                    false,
                ),
                (
                    NetErrorCode::BlockedByCsp,
                    "The page that led here doesn't allow it.",
                    false,
                ),
                (
                    NetErrorCode::BlockedByClient,
                    "It wasn't loaded, to keep you safe.",
                    false,
                ),
                (
                    NetErrorCode::BlockedByMixedContent,
                    "It wasn't loaded, to keep you safe.",
                    false,
                ),
                (
                    NetErrorCode::BlockedByOrb,
                    "It wasn't loaded, to keep you safe.",
                    false,
                ),
                (
                    NetErrorCode::UnsafePort,
                    "It wasn't loaded, to keep you safe.",
                    false,
                ),
            ],
        ),
        (
            "This page can't be opened",
            &[
                (NetErrorCode::InvalidUrl, "The address isn't valid.", false),
                (
                    NetErrorCode::UnknownUrlScheme,
                    "machopo can't open this kind of address.",
                    false,
                ),
                (
                    NetErrorCode::CacheMiss,
                    "Something went wrong while loading it.",
                    true,
                ),
                (
                    NetErrorCode::InsufficientResources,
                    "Something went wrong while loading it.",
                    true,
                ),
                (
                    NetErrorCode::Aborted,
                    "Something went wrong while loading it.",
                    true,
                ),
                (
                    NetErrorCode::Failed,
                    "Something went wrong while loading it.",
                    true,
                ),
            ],
        ),
    ];

    fn codes() -> impl Iterator<Item = NetErrorCode> {
        PAGES
            .iter()
            .flat_map(|(_, codes)| codes.iter().map(|(code, ..)| *code))
    }

    fn page(code: NetErrorCode, place: Place, locale: &str) -> String {
        let error = NetError::new(code, "42");
        let locale = locale.parse().unwrap();
        markup(&error, "https://example.com/x", place, &locale)
    }

    /// What `tag` encloses, the first time.
    fn inside<'a>(page: &'a str, tag: &str) -> Option<&'a str> {
        let (_, rest) = page.split_once(&format!("<{tag}>"))?;
        rest.split_once(&format!("</{tag}>"))
            .map(|(inside, _)| inside)
    }

    /// What there is to read in the page: between the tags.
    fn words(page: &str) -> Vec<&str> {
        let (_, body) = page.split_once("<body>").unwrap();
        body.split(['<', '>'])
            .step_by(2)
            .filter(|text| !text.is_empty())
            .collect()
    }

    #[test]
    fn a_page_says_what_went_wrong_and_why() {
        for (title, codes) in PAGES {
            for (code, reason, reload) in codes {
                let page = page(*code, MAIN_FRAME, "en-US");
                let mut expected = vec![title, reason, code.name(), "42"];
                expected.extend(reload.then_some("Reload"));
                assert_eq!(words(&page), expected, "{code:?}");
                assert_eq!(inside(&page, "title"), Some("example.com"));
            }
        }
    }

    #[test]
    fn a_child_frames_says_only_why() {
        for (_, codes) in PAGES {
            for (code, reason, _) in codes {
                let page = page(*code, Place::ChildFrame, "en-US");
                assert_eq!(words(&page), [*reason], "{code:?}");
            }
        }
    }

    #[test]
    fn there_is_no_button_where_its_script_would_not_run() {
        let scripts = Place::MainFrame { scripts: false };
        for code in codes() {
            assert!(!page(code, scripts, "en-US").contains("<button"));
        }
    }

    #[test]
    fn all_of_it_is_in_the_uis_language() {
        for locale in l10n::LOCALES_WITH_STRINGS.iter().copied().chain(["en-XA"]) {
            for code in codes() {
                let page = page(code, MAIN_FRAME, locale);
                assert!(page.contains(&format!("<html lang=\"{locale}\">")));
                let english = super::tests::page(code, MAIN_FRAME, "en-US");
                let ours = words(&page);
                for (ours, english) in ours.iter().zip(words(&english)) {
                    let same = ours == &english;
                    let as_it_is = english == code.name() || english == "42";
                    assert_eq!(same, as_it_is || locale == "en-US", "{locale}: {ours}");
                }
                assert_eq!(ours.len(), words(&english).len());
            }
        }
    }

    /// A URL without a site's name may fail in any way, as far as the types
    /// tell.
    #[test]
    fn a_page_of_no_site_says_nothing_about_one() {
        for code in codes() {
            let error = NetError::new(code, "42");
            for url in ["file:///C:/x.html", "blob:https://example.com/1", "no URL"] {
                let page = markup(&error, url, MAIN_FRAME, &l10n::ENGLISH);
                assert!(!page.contains("example.com"), "{code:?}: {page}");
                let words = words(&page);
                assert!(!words[1].contains('$') && !words[1].starts_with(' '));
                // Nothing better to call the tab.
                assert_eq!(inside(&page, "title"), Some(words[0]));
            }
        }
    }

    #[test]
    fn what_a_page_is_filled_with_is_text() {
        let error = NetError::new(NetErrorCode::Failed, "<b onclick=x>&lt;</b>");
        let page = markup(&error, "https://example.com/", MAIN_FRAME, &l10n::ENGLISH);
        assert!(page.contains("<br>&lt;b onclick=x&gt;&amp;lt;&lt;/b&gt;</p>"));
    }
}
