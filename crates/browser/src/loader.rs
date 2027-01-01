//! What a navigation commits besides a network response
//! (`//content/browser/loader`): the built-in `about:` pages (a failed load's
//! page is `error_page`'s). Everything else is loaded by `net`.
//!
//! The renderer never touches the file system or the network: the browser
//! fetches the body and hands it over with `CommitNavigation`, and
//! subresources go through the browser's IO thread to `net` too. A
//! sandboxed renderer process then needs no change.

pub use net::{file_path, file_url};

/// The built-in demo page, shown by `machopo` without arguments.
const DEMO_HTML: &str = include_str!("../../../resources/demo.html");

/// The path of `about:memory`, whose markup is made as it is navigated to
/// (`about_memory`).
pub(crate) const MEMORY: &str = "memory";

/// The markup of a built-in page, or `None` if `url` isn't one: by its
/// path, a query or fragment after it (`about:blank#top` is `about:blank`).
pub fn about_page(url: &str) -> Option<&'static str> {
    match about_path(url)? {
        "blank" => Some(""),
        "demo" => Some(DEMO_HTML),
        _ => None,
    }
}

/// An `about:` URL's path (HTML's "matches about:blank" and
/// "about:srcdoc" look at it alone): what comes before a query or a
/// fragment. `None` for a URL of another scheme.
pub fn about_path(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("about") {
        return None;
    }
    rest.split(['?', '#']).next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_pages() {
        assert_eq!(about_page("about:blank"), Some(""));
        assert!(about_page("about:demo").unwrap().contains("<title>"));
        assert_eq!(about_page("about:nothing"), None);
        assert_eq!(about_page("https://example.com/"), None);
        assert_eq!(about_page("about:blank#top"), Some(""));
        assert_eq!(about_page("about:blank?q"), Some(""));
        assert_eq!(about_path("ABOUT:srcdoc#x"), Some("srcdoc"));
        assert_eq!(about_path("about:BLANK"), Some("BLANK"));
    }
}
