//! The compositor's shared images for tests, with no Viz: what it sent.

use std::sync::{Arc, Mutex};

use protocol::viz::{CompositorFrameSinkMsg, Mailbox};

use crate::SharedImages;

/// A compositor's [`SharedImages`] whose messages are kept, to see which
/// shared images it made and which it has destroyed.
pub(crate) struct FakeGpu {
    pub(crate) images: Arc<SharedImages>,
    sent: Arc<Mutex<Vec<CompositorFrameSinkMsg>>>,
}

impl Default for FakeGpu {
    fn default() -> Self {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let to = sent.clone();
        Self {
            images: SharedImages::new(move |msg| {
                to.lock().unwrap().push(msg);
                Ok(())
            }),
            sent,
        }
    }
}

impl FakeGpu {
    /// Where what is sent is kept.
    pub(crate) fn sent(&self) -> Arc<Mutex<Vec<CompositorFrameSinkMsg>>> {
        self.sent.clone()
    }

    /// What was sent since last asked, which the rest forget.
    pub(crate) fn take_sent(&self) -> Vec<CompositorFrameSinkMsg> {
        std::mem::take(&mut self.sent.lock().unwrap())
    }

    /// The shared images made, in order: each one's mailbox and pixels.
    pub(crate) fn created(&self) -> Vec<(Mailbox, bytes::Bytes)> {
        let sent = self.sent.lock().unwrap();
        sent.iter()
            .filter_map(|msg| match msg {
                CompositorFrameSinkMsg::CreateSharedImage {
                    mailbox, pixels, ..
                } => Some((*mailbox, pixels.as_bytes()?.clone())),
                _ => None,
            })
            .collect()
    }

    /// The pixels of the shared image `mailbox`, as it was made.
    pub(crate) fn pixels(&self, mailbox: Mailbox) -> bytes::Bytes {
        self.created()
            .into_iter()
            .find(|(made, _)| *made == mailbox)
            .map(|(_, pixels)| pixels)
            .expect("a shared image made")
    }

    /// How many were made.
    pub(crate) fn made(&self) -> usize {
        self.created().len()
    }

    pub(crate) fn destroyed(&self) -> Vec<Mailbox> {
        let sent = self.sent.lock().unwrap();
        sent.iter()
            .filter_map(|msg| match msg {
                CompositorFrameSinkMsg::DestroySharedImage { mailbox } => Some(*mailbox),
                _ => None,
            })
            .collect()
    }

    /// How many made and not destroyed.
    pub(crate) fn alive(&self) -> usize {
        self.made() - self.destroyed().len()
    }

    /// The most there were at once, made and not destroyed yet.
    pub(crate) fn most_alive(&self) -> usize {
        let sent = self.sent.lock().unwrap();
        let (mut now, mut most) = (0_usize, 0_usize);
        for msg in sent.iter() {
            match msg {
                CompositorFrameSinkMsg::CreateSharedImage { .. } => now += 1,
                CompositorFrameSinkMsg::DestroySharedImage { .. } => now -= 1,
                _ => {}
            }
            most = most.max(now);
        }
        most
    }
}
