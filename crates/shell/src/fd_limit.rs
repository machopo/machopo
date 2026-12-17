//! The browser's limit on the files it has open (Chromium's
//! `BrowserMainLoop::IncreaseFdLimit`): its connections, its channels to
//! renderers and their shared memory, and its databases take one each, and
//! the limit it starts with may be low (256 on macOS). Raised before
//! anything is opened, so the renderers it starts have it too.

/// Where the limit goes elsewhere than on Linux, and on Linux when the
/// hard limit is none: Chromium's.
#[cfg(unix)]
const FD_LIMIT: u64 = 8192;

/// Raises the soft limit on open files: on Linux to the hard limit,
/// elsewhere to [`FD_LIMIT`] (or the hard limit, if that is lower). Left
/// as it is if it is higher already; if it can't be raised, the browser
/// starts all the same.
#[cfg(unix)]
pub fn increase_fd_limit() {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let limit = getrlimit(Resource::Nofile);
    let Some(wanted) = wanted(limit.current, limit.maximum) else {
        return;
    };
    let raised = Rlimit {
        current: Some(wanted),
        maximum: limit.maximum,
    };
    if let Err(error) = setrlimit(Resource::Nofile, raised) {
        tracing::warn!(%error, wanted, "can't raise the limit on open files");
    }
}

#[cfg(not(unix))]
pub fn increase_fd_limit() {}

/// The soft limit to set, from the soft and hard ones (`None` is none),
/// unless the soft one is as high already.
#[cfg(unix)]
fn wanted(current: Option<u64>, maximum: Option<u64>) -> Option<u64> {
    let wanted = if cfg!(target_os = "linux") {
        maximum.unwrap_or(FD_LIMIT)
    } else {
        maximum.map_or(FD_LIMIT, |maximum| maximum.min(FD_LIMIT))
    };
    current
        .is_some_and(|current| current < wanted)
        .then_some(wanted)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_soft_limit_goes_up_and_never_down() {
        let linux = cfg!(target_os = "linux");
        let hard = if linux { 524_288 } else { FD_LIMIT };
        assert_eq!(wanted(Some(1024), Some(524_288)), Some(hard));
        assert_eq!(wanted(Some(256), None), Some(FD_LIMIT));
        assert_eq!(wanted(Some(256), Some(4096)), Some(4096));
        assert_eq!(wanted(Some(524_288), Some(524_288)), None);
        assert_eq!(wanted(Some(20_000), None), None);
        assert_eq!(wanted(None, None), None, "none is as high as it goes");
    }
}
