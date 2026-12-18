//! A renderer's `window.name` changes on their way from its IO thread to
//! the UI thread, which copies each to the frame's proxies in other
//! renderers: a frame that renames itself faster than that would have its
//! names wait in the browser, as many as it made. Only the newest one of a
//! frame waits: the IO thread forwards a frame's change only when none of
//! its is on the way, and keeps the newer ones in its place, which the UI
//! thread takes as it routes the one on the way. Chromium (and Firefox,
//! and WebKit) forward every change.
//!
//! The names in between are seen by no one: no other origin reads a
//! frame's name, which the others only find the frame by, and every other
//! renderer hears of it later anyway. And nothing else the renderer sends sets the
//! name (a new browsing instance clears it, in another renderer, with
//! other tokens), so the newest name taken early overwrites nothing that
//! came after it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use protocol::{BoundedFrameName, LocalFrameToken};

/// Shared by the renderer's IO thread, which puts what arrives, and its
/// host on the UI thread, which takes it: an `Arc`, as each thread owns
/// its side. Taken once for each name change, under a lock no other
/// message takes.
#[derive(Clone, Default)]
pub(crate) struct NameChanges(Arc<Mutex<HashMap<LocalFrameToken, Option<BoundedFrameName>>>>);

impl NameChanges {
    /// `frame` was renamed `name`, as the IO thread reads it: the name to
    /// forward, when none of the frame's is on the way; else kept, in
    /// place of a newer one kept before (which goes as the lock does).
    pub(crate) fn arrived(
        &self,
        frame: LocalFrameToken,
        name: BoundedFrameName,
    ) -> Option<BoundedFrameName> {
        let mut changes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match changes.get_mut(&frame) {
            Some(newer) => {
                let _older = newer.replace(name);
                None
            }
            None => {
                changes.insert(frame, None);
                Some(name)
            }
        }
    }

    /// The change of `frame` on the way is routed: the newest name since,
    /// if there is one, to be set in its place. The next change is
    /// forwarded.
    pub(crate) fn taken(&self, frame: LocalFrameToken) -> Option<BoundedFrameName> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&frame)
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(n: u8) -> LocalFrameToken {
        LocalFrameToken([n; 16])
    }

    fn name(text: &str) -> BoundedFrameName {
        protocol::bounded_frame_name(text)
    }

    #[test]
    fn a_change_with_none_on_the_way_is_forwarded() {
        let changes = NameChanges::default();
        assert_eq!(changes.arrived(token(1), name("a")), Some(name("a")));
        assert_eq!(changes.taken(token(1)), None);
        assert_eq!(changes.arrived(token(1), name("b")), Some(name("b")));
    }

    #[test]
    fn only_the_newest_change_waits_behind_the_one_on_the_way() {
        let changes = NameChanges::default();
        assert_eq!(changes.arrived(token(1), name("a")), Some(name("a")));
        assert_eq!(changes.arrived(token(1), name("b")), None);
        assert_eq!(changes.arrived(token(1), name("c")), None);
        assert_eq!(changes.taken(token(1)), Some(name("c")));
        // Taken: the next is forwarded, and nothing more is set.
        assert_eq!(changes.taken(token(1)), None);
        assert_eq!(changes.arrived(token(1), name("d")), Some(name("d")));
    }

    #[test]
    fn each_frame_has_its_own() {
        let changes = NameChanges::default();
        assert_eq!(changes.arrived(token(1), name("a")), Some(name("a")));
        assert_eq!(changes.arrived(token(2), name("x")), Some(name("x")));
        assert_eq!(changes.arrived(token(1), name("b")), None);
        assert_eq!(changes.taken(token(2)), None);
        assert_eq!(changes.taken(token(1)), Some(name("b")));
    }
}
