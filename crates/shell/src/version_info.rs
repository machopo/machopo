//! Which machopo this is (Chromium's `version_info`): its version, and for
//! one built for people to download, the day and the commit, which whoever
//! builds it gives the compiler in `MACHOPO_NIGHTLY` and `MACHOPO_COMMIT`.
//! One that people build themselves has neither: the commit it was built
//! from says nothing of what else was changed.

/// The version alone (`version_info::GetVersionNumber`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const NIGHTLY: Option<&str> = option_env!("MACHOPO_NIGHTLY");
const COMMIT: Option<&str> = option_env!("MACHOPO_COMMIT");

/// What `machopo --version` prints.
pub fn version_line() -> String {
    describe(NIGHTLY, COMMIT)
}

/// The commit as `Browser.getVersion` tells it, after an `@` as in Chrome's
/// (`version_info::GetLastChange`); empty without one.
pub fn revision() -> String {
    revision_of(COMMIT)
}

fn describe(nightly: Option<&'static str>, commit: Option<&'static str>) -> String {
    let nightly = given(nightly).map(|day| format!("nightly {day}"));
    let known: Vec<String> = nightly
        .into_iter()
        .chain(given(commit).map(str::to_owned))
        .collect();
    if known.is_empty() {
        format!("machopo {VERSION}")
    } else {
        format!("machopo {VERSION} ({})", known.join(", "))
    }
}

fn revision_of(commit: Option<&'static str>) -> String {
    given(commit).map_or_else(String::new, |commit| format!("@{commit}"))
}

/// A variable set to nothing is as one not set: a workflow's that has no
/// value is there, empty.
fn given(variable: Option<&'static str>) -> Option<&'static str> {
    variable.filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nightly_says_its_day_and_commit() {
        assert_eq!(
            describe(Some("2026-12-27"), Some("d55b693b")),
            format!("machopo {VERSION} (nightly 2026-12-27, d55b693b)")
        );
        assert_eq!(revision_of(Some("d55b693b")), "@d55b693b");
    }

    #[test]
    fn one_built_by_hand_says_its_version_alone() {
        for (nightly, commit) in [(None, None), (Some(""), Some(""))] {
            assert_eq!(describe(nightly, commit), format!("machopo {VERSION}"));
            assert_eq!(revision_of(commit), "");
        }
    }
}
