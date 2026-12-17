//! A directory of its own under the system's temporary one, removed with
//! all in it when its owner drops it (Chromium's `base::ScopedTempDir`):
//! what a test writes goes with the test, a failing one's too, as its
//! panic unwinds.

use std::io;
use std::path::{Path, PathBuf};

use crate::AtomicSequenceNumber;

/// A new, empty directory, removed with all in it when this is dropped.
#[derive(Debug)]
pub struct ScopedTempDir {
    path: PathBuf,
}

impl ScopedTempDir {
    /// A new directory under the system's temporary one (Chromium's
    /// `CreateUniqueTempDir`), named for `label`, this process, and a
    /// number no other directory of this process's has.
    pub fn new(label: &str) -> io::Result<Self> {
        static NEXT: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::new();
        Self::new_under(&std::env::temp_dir(), label, &NEXT)
    }

    /// One under `parent`, numbered from `next`. A name that is there
    /// already (a killed process with this one's id left it) is passed
    /// over: what is in it isn't this one's to reuse or remove.
    fn new_under(parent: &Path, label: &str, next: &AtomicSequenceNumber<u64>) -> io::Result<Self> {
        let process = std::process::id();
        loop {
            let path = parent.join(format!("machopo-{label}-{process}-{}", next.get_next()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScopedTempDir {
    fn drop(&mut self) {
        // As Chromium's, as much as can be: what another process still has
        // open on Windows stays.
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each is new, empty and under the system's temporary directory, and
    /// goes with all in it, a file inside a folder too.
    #[test]
    fn a_directory_of_its_own_goes_with_what_is_in_it() {
        let one = ScopedTempDir::new("base-test").unwrap();
        let two = ScopedTempDir::new("base-test").unwrap();
        assert_ne!(one.path(), two.path());
        assert_eq!(one.path().parent(), Some(std::env::temp_dir().as_path()));
        assert_eq!(std::fs::read_dir(one.path()).unwrap().count(), 0);
        let path = one.path().to_owned();
        std::fs::create_dir(path.join("folder")).unwrap();
        std::fs::write(path.join("folder/file"), b"bytes").unwrap();
        drop(one);
        assert!(!path.exists());
        assert!(two.path().is_dir());
    }

    /// A test that fails removes it as it unwinds.
    #[test]
    fn a_panic_removes_it() {
        let mut path = None;
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let dir = ScopedTempDir::new("base-test").unwrap();
            std::fs::write(dir.path().join("file"), b"bytes").unwrap();
            path = Some(dir.path().to_owned());
            panic!("a failing test");
        }));
        assert!(unwound.is_err());
        assert!(!path.unwrap().exists());
    }

    /// A name a killed process left is passed over, with what is in it.
    #[test]
    fn one_left_by_another_process_is_passed_over() {
        let parent = ScopedTempDir::new("base-test").unwrap();
        let left = parent
            .path()
            .join(format!("machopo-left-{}-0", std::process::id()));
        std::fs::create_dir(&left).unwrap();
        std::fs::write(left.join("file"), b"theirs").unwrap();
        let next = AtomicSequenceNumber::<u64>::new();
        let dir = ScopedTempDir::new_under(parent.path(), "left", &next).unwrap();
        assert_eq!(
            dir.path(),
            parent
                .path()
                .join(format!("machopo-left-{}-1", std::process::id()))
        );
        drop(dir);
        assert_eq!(std::fs::read(left.join("file")).unwrap(), b"theirs");
    }

    /// Nowhere to make it is an error, not a panic.
    #[test]
    fn nowhere_to_make_it_is_an_error() {
        let parent = ScopedTempDir::new("base-test").unwrap();
        let next = AtomicSequenceNumber::<u64>::new();
        let error =
            ScopedTempDir::new_under(&parent.path().join("not-there"), "x", &next).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}
