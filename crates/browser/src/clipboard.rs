//! The browser's side of the asynchronous Clipboard API (Chromium's
//! `ClipboardHostImpl`): a read or write a page's script asked for with no
//! shortcut behind it, on its way to the embedder, which has the clipboard,
//! and back; and which of a profile's origins wrote what is on it.

use std::hash::{BuildHasher as _, RandomState};
use std::sync::{Arc, Mutex};

use protocol::LocalFrameToken;

use crate::frame_tree::FrameTreeNodeId;

/// How many of a document's reads may wait for one answer. Each is sent the
/// clipboard's text.
pub(crate) const MAX_WAITING_CLIPBOARD_READS: usize = 8;

/// The document a clipboard request is of, and the number its renderer gave
/// the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardWriteRequest {
    pub(crate) node: FrameTreeNodeId,
    pub(crate) frame: LocalFrameToken,
    pub(crate) request_id: u64,
}

/// Which read an answer is to: one that comes after its document has gone is
/// of none, not of another document's that waits by then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardReadId(pub(crate) u64);

impl ClipboardReadId {
    pub fn for_testing(id: u64) -> Self {
        Self(id)
    }
}

/// A document's script wants the clipboard's text.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipboardRead {
    pub id: ClipboardReadId,
    pub origin: url::Origin,
    /// Automation has allowed it: the user isn't asked.
    pub granted: bool,
    /// Where to ask, in the tab's viewport's CSS px, if the user got here by
    /// the keyboard: beside what has the focus. None: where the pointer is.
    pub anchor: Option<gfx::RectF>,
}

/// What became of a [`ClipboardRead`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardReadAnswer {
    /// The clipboard's text: empty if it has none.
    Text(String),
    /// The user didn't give it.
    Denied,
    /// The operating system doesn't let the browser have it.
    DeniedBySystem,
}

/// The reads of one document's waiting for an answer.
#[derive(Debug)]
pub(crate) struct PendingClipboardRead {
    pub(crate) id: ClipboardReadId,
    pub(crate) node: FrameTreeNodeId,
    pub(crate) frame: LocalFrameToken,
    pub(crate) request_ids: Vec<u64>,
}

/// Which of a profile's origins wrote what is on the clipboard: its pages may
/// have that back unasked (as in Firefox and WebKit). A handle, shared by the
/// profile's tabs.
#[derive(Debug, Clone, Default)]
pub struct ClipboardSource(Arc<Shared>);

#[derive(Debug, Default)]
struct Shared {
    /// The hashes' key, this process's own: nobody can look for another text
    /// with the hash of one of theirs.
    hash_key: RandomState,
    last: Mutex<Option<LastWrite>>,
}

#[derive(Debug)]
struct LastWrite {
    origin: url::Origin,
    /// How often the clipboard had changed after it, where the platform
    /// counts that.
    change_count: Option<u64>,
    text_hash: u64,
}

impl ClipboardSource {
    /// `text` was put on the clipboard by a document of `origin`, or by its
    /// user from there; `change_count` is the clipboard's since.
    pub fn wrote(&self, origin: &url::Origin, text: &str, change_count: Option<u64>) {
        // An opaque origin is one document's: nobody else is it.
        let last = origin.is_tuple().then(|| LastWrite {
            origin: origin.clone(),
            change_count,
            text_hash: self.0.hash_key.hash_one(text),
        });
        *self.0.last.lock().unwrap_or_else(|e| e.into_inner()) = last;
    }

    /// The clipboard's text, if it is still what `origin` wrote last. It is
    /// `read` only if nothing else says that it isn't: another program's
    /// text isn't looked at, which some systems tell the user of.
    ///
    /// That the text is the same is always looked at too: something else may
    /// have written between `origin`'s write and the count, or between the
    /// count and `read`. It is all there is to go by where the platform
    /// doesn't count.
    pub fn read_if_own(
        &self,
        origin: &url::Origin,
        change_count: Option<u64>,
        read: impl FnOnce() -> Option<String>,
    ) -> Option<String> {
        let text_hash = {
            let last = self.0.last.lock().unwrap_or_else(|e| e.into_inner());
            let last = last.as_ref()?;
            if last.origin != *origin || last.change_count != change_count {
                return None;
            }
            last.text_hash
        };
        read().filter(|text| self.0.hash_key.hash_one(text.as_str()) == text_hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(url: &str) -> url::Origin {
        url::Url::parse(url).unwrap().origin()
    }

    #[test]
    fn only_its_writer_reads_it_unasked() {
        let source = ClipboardSource::default();
        let a = origin("https://a.example/");
        let read = |origin: &url::Origin, count| {
            source.read_if_own(origin, count, || Some("mine".to_owned()))
        };
        assert_eq!(read(&a, Some(1)), None);
        source.wrote(&a, "mine", Some(1));
        assert_eq!(read(&a, Some(1)).as_deref(), Some("mine"));
        // As often as it asks.
        assert_eq!(read(&a, Some(1)).as_deref(), Some("mine"));
        for other in [
            "https://b.example/",
            "http://a.example/",
            "https://a.example:1/",
        ] {
            assert_eq!(read(&origin(other), Some(1)), None);
        }
        source.wrote(&origin("https://b.example/"), "mine", Some(2));
        assert_eq!(read(&a, Some(2)), None);
    }

    #[test]
    fn what_another_program_wrote_since_is_not_read() {
        let source = ClipboardSource::default();
        let a = origin("https://a.example/");
        source.wrote(&a, "mine", Some(1));
        let looked_at = || panic!("another program's text was looked at");
        assert_eq!(source.read_if_own(&a, Some(2), looked_at), None);
        assert_eq!(source.read_if_own(&a, None, looked_at), None);
        assert_eq!(
            source.read_if_own(&origin("https://b.example/"), Some(1), looked_at),
            None
        );
    }

    #[test]
    fn another_text_is_not_given_whatever_the_count_says() {
        for count in [Some(1), None] {
            let source = ClipboardSource::default();
            let a = origin("https://a.example/");
            source.wrote(&a, "mine", count);
            let read =
                |text: Option<&str>| source.read_if_own(&a, count, || text.map(str::to_owned));
            assert_eq!(read(Some("another's")), None);
            assert_eq!(read(None), None);
            assert_eq!(read(Some("mine")).as_deref(), Some("mine"));
        }
    }

    #[test]
    fn an_opaque_origin_is_no_writer() {
        let source = ClipboardSource::default();
        let a = origin("https://a.example/");
        source.wrote(&a, "mine", None);
        let opaque = url::Origin::new_opaque();
        source.wrote(&opaque, "sandboxed", None);
        for origin in [&opaque, &a] {
            assert_eq!(
                source.read_if_own(origin, None, || Some("sandboxed".to_owned())),
                None
            );
        }
    }
}
