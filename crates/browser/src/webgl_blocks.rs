//! Which sites may have no WebGL for a while, as the GPU keeps breaking under them (Chromium's
//! `GpuDataManagerImplPrivate`, with its `BlockDomainsFrom3DAPIs`): a page whose drawing
//! breaks the GPU would do so again each time that it is given another context.

use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant};

/// How long it counts that the GPU broke under a site (Chromium's
/// `kBlockedDomainExpirationPeriod`).
const COUNTS_FOR: Duration = Duration::from_secs(2 * 60);

/// How often it may break under one site: a driver errs now and then, and a page that is
/// open may go on after that.
const MOST_OF_ONE: usize = 1;

/// How often it may under all of them: sites take turns, or nobody can tell which one it is.
const MOST_OF_ALL: usize = 2;

/// The times of late that the GPU broke.
#[derive(Debug, Default)]
pub struct WebGlBlocks {
    /// When, and the sites that had WebGL then: one of them may be why, and mostly nobody knows
    /// which. The oldest first. No longer than it takes to block all of them, but for those
    /// that had contexts already.
    broken: VecDeque<(Instant, BTreeSet<String>)>,
}

impl WebGlBlocks {
    /// The GPU broke `now` while `sites` had WebGL.
    pub fn gpu_broke(&mut self, sites: BTreeSet<String>, now: Instant) {
        self.forget_old(now);
        if !sites.is_empty() {
            tracing::warn!(?sites, "the GPU broke while these sites had WebGL");
            self.broken.push_back((now, sites));
        }
    }

    /// Whether `site` may have WebGL `now`.
    pub fn allows(&mut self, site: &str, now: Instant) -> bool {
        self.forget_old(now);
        let of_site = self.broken.iter().filter(|(_, sites)| sites.contains(site));
        of_site.count() <= MOST_OF_ONE && self.broken.len() <= MOST_OF_ALL
    }

    /// The user went to a page of `site` themselves, or had it load again: it has another
    /// chance, as they want it. (Chromium's `UnblockDomainFrom3DAPIs`.)
    pub fn user_went_to(&mut self, site: &str) {
        self.broken.retain_mut(|(_, sites)| {
            sites.remove(site);
            !sites.is_empty()
        });
    }

    fn forget_old(&mut self, now: Instant) {
        self.broken
            .retain(|(at, _)| now.saturating_duration_since(*at) < COUNTS_FOR);
    }
}

/// The site that a page at `url` counts for: its host, whatever the scheme and the port are,
/// and one for all pages that have none (as Chromium's).
pub(crate) fn site_of(url: &str) -> String {
    let url = url::Url::parse(url).ok();
    let host = url.as_ref().and_then(url::Url::host_str);
    host.unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn sites<const N: usize>(sites: [&str; N]) -> BTreeSet<String> {
        sites.map(str::to_owned).into()
    }

    #[test]
    fn a_site_that_breaks_the_gpu_twice_has_no_webgl_for_a_while() {
        let start = Instant::now();
        let mut blocks = WebGlBlocks::default();
        assert!(blocks.allows("a", start));
        blocks.gpu_broke(sites(["a", "b"]), start);
        assert!(blocks.allows("a", start));
        blocks.gpu_broke(sites(["a"]), start + 60 * SECOND);
        assert!(!blocks.allows("a", start + 60 * SECOND));
        assert!(blocks.allows("b", start + 60 * SECOND));
        assert!(blocks.allows("c", start + 60 * SECOND));

        // The first counts till just before two minutes are over.
        assert!(!blocks.allows("a", start + 120 * SECOND - Duration::from_nanos(1)));
        assert!(blocks.allows("a", start + 120 * SECOND));
        // And so does the second, by its own time.
        blocks.gpu_broke(sites(["a"]), start + 170 * SECOND);
        assert!(!blocks.allows("a", start + 179 * SECOND));
        assert!(blocks.allows("a", start + 180 * SECOND));
    }

    #[test]
    fn nobody_has_webgl_once_the_gpu_breaks_three_times() {
        let start = Instant::now();
        let mut blocks = WebGlBlocks::default();
        blocks.gpu_broke(sites(["a"]), start);
        blocks.gpu_broke(sites(["b"]), start + SECOND);
        assert!(blocks.allows("c", start + SECOND));
        // Nobody had any: that is another matter.
        blocks.gpu_broke(sites([]), start + SECOND);
        assert!(blocks.allows("c", start + SECOND));
        blocks.gpu_broke(sites(["c"]), start + 2 * SECOND);
        for site in ["a", "b", "c", "d"] {
            assert!(!blocks.allows(site, start + 3 * SECOND), "{site}");
        }
        assert!(blocks.allows("d", start + 120 * SECOND));
    }

    #[test]
    fn who_goes_to_a_site_gives_it_another_chance() {
        let now = Instant::now();
        let mut blocks = WebGlBlocks::default();
        blocks.gpu_broke(sites(["a", "b"]), now);
        blocks.gpu_broke(sites(["a", "b"]), now);
        blocks.gpu_broke(sites(["a"]), now);
        blocks.user_went_to("c");
        assert!(!blocks.allows("a", now) && !blocks.allows("c", now));
        // What broke under it alone counts for nobody any more, and the rest for the others.
        blocks.user_went_to("a");
        assert!(blocks.allows("a", now) && blocks.allows("c", now));
        assert!(!blocks.allows("b", now));
        blocks.gpu_broke(sites(["a"]), now);
        assert!(!blocks.allows("a", now), "with those of the others");
    }

    #[test]
    fn a_site_is_a_host() {
        for (url, site) in [
            ("https://a.example:81/b?c", "a.example"),
            ("http://a.example", "a.example"),
            ("https://b.a.example/", "b.a.example"),
            ("file:///home/a.html", ""),
            ("about:blank", ""),
            ("data:text/html,a", ""),
            ("", ""),
        ] {
            assert_eq!(site_of(url), site, "{url}");
        }
    }
}
