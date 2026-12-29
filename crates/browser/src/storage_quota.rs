//! What `navigator.storage.estimate()` is told (Chromium's
//! `storage::QuotaManagerImpl`): what a site's databases take, and that with
//! what it may still store, its quota. Nothing holds a site to that: the
//! disk is what ends.

use std::path::Path;

use protocol::StorageEstimate;

const GIB: u64 = 1 << 30;

/// What a site is told it may still store on a disk that big or bigger: the
/// same on each, so that it tells a site nothing of the disk (Chrome's too).
const MOST_LEFT: u64 = 10 * GIB;

/// The estimate of a site whose databases take `indexed_db` bytes, of the
/// profile in `profile_dir` (none: in memory).
pub(crate) fn estimate(indexed_db: u64, profile_dir: Option<&Path>) -> StorageEstimate {
    let disk = profile_dir.and_then(|dir| match ipc::platform::total_disk_space(dir) {
        Ok(size) => Some(size),
        Err(err) => {
            tracing::warn!(%err, "the profile's disk doesn't say its size");
            None
        }
    });
    StorageEstimate {
        indexed_db,
        quota: indexed_db.saturating_add(left_on(disk)),
    }
}

/// What a site is told it may still store on a disk of `size` bytes, or one
/// that doesn't say: of a smaller disk its size, in whole GiB.
fn left_on(size: Option<u64>) -> u64 {
    match size {
        Some(size) if size > 0 => size.div_ceil(GIB).saturating_mul(GIB).min(MOST_LEFT),
        _ => MOST_LEFT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_under_ten_gib_is_told_in_whole_gib() {
        assert_eq!(left_on(Some(1)), GIB);
        assert_eq!(left_on(Some(GIB)), GIB);
        assert_eq!(left_on(Some(GIB + 1)), 2 * GIB);
        assert_eq!(left_on(Some(9 * GIB)), 9 * GIB);
        assert_eq!(left_on(Some(9 * GIB + 1)), 10 * GIB);
        assert_eq!(left_on(Some(10 * GIB - 1)), 10 * GIB);
    }

    #[test]
    fn a_disk_of_ten_gib_or_more_or_unknown_is_told_as_ten() {
        for size in [
            Some(10 * GIB),
            Some(10 * GIB + 1),
            Some(u64::MAX),
            Some(0),
            None,
        ] {
            assert_eq!(left_on(size), 10 * GIB, "{size:?}");
        }
    }

    #[test]
    fn the_quota_is_past_what_is_stored() {
        assert_eq!(
            estimate(5, None),
            StorageEstimate {
                indexed_db: 5,
                quota: 10 * GIB + 5
            }
        );
        assert_eq!(estimate(u64::MAX, None).quota, u64::MAX);
    }

    #[test]
    fn a_profile_on_a_disk_is_told_by_that_disk() {
        let dir = std::env::temp_dir();
        let disk = ipc::platform::total_disk_space(&dir).unwrap();
        assert_eq!(estimate(5, Some(&dir)).quota, 5 + left_on(Some(disk)));
        // A folder that isn't there has none to tell.
        assert_eq!(
            estimate(5, Some(&dir.join("no such folder/of the profile"))).quota,
            5 + 10 * GIB
        );
    }
}
