//! The user agent string (Chromium's `embedder_support::GetUserAgent`):
//! Chrome's reduced UA, exactly, so that what tells
//! browsers apart by it takes Chrome's path. Its version is the milestone
//! of the V8 machopo links (the `v8` crate's major version, 152 for V8
//! 15.2: Chrome 152); the platform is the one machopo was built for, frozen
//! as Chrome's is.
//! The one source: HTTP requests send it, and renderers answer
//! `navigator.userAgent` with it.

/// The Chrome milestone of the V8 machopo links: V8 `M.m` ships in Chrome
/// `M m`, which is the `v8` crate's major version. The Browser doesn't link
/// V8, so it is written here; a test holds it to the workspace's `v8`.
const CHROME_MAJOR: &str = "152";

/// The user agent, as Chrome's on this platform.
pub fn user_agent() -> String {
    format!(
        "Mozilla/5.0 ({}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{}.0.0.0 Safari/537.36",
        platform(),
        CHROME_MAJOR
    )
}

/// The reduced UA's platform (Chromium's `GetUnifiedPlatform`): fixed
/// values, not the machine's OS version.
fn platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "Macintosh; Intel Mac OS X 10_15_7"
    } else if cfg!(target_os = "windows") {
        "Windows NT 10.0; Win64; x64"
    } else {
        "X11; Linux x86_64"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_agent_is_chrome_s_at_v8_s_milestone() {
        let manifest = include_str!("../../../Cargo.toml");
        let v8 = manifest
            .lines()
            .find_map(|line| line.strip_prefix("v8 = { version = \"="))
            .expect("the workspace depends on v8 at one version");
        assert_eq!(v8.split('.').next(), Some(CHROME_MAJOR), "{v8}");
        let agent = user_agent();
        assert!(agent.starts_with("Mozilla/5.0 ("), "{agent}");
        assert!(
            agent.ends_with(&format!(
                ") AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{CHROME_MAJOR}.0.0.0 Safari/537.36"
            )),
            "{agent}"
        );
        if cfg!(target_os = "macos") {
            assert!(agent.contains("(Macintosh; Intel Mac OS X 10_15_7)"));
        }
    }
}
