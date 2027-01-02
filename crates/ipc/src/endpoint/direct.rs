//! A direct channel: one between two of a host's peers on which neither
//! trusts the other (a renderer's to the GPU process). Neither end attaches
//! handles, nor takes any; what goes between them is bytes and the numbers
//! of regions, which the core checks. The memory they share is the host's
//! to make: it gives one of the two, the writer, a region to write and the
//! other, the reader, the same one only to read, each over its own channel
//! to that peer, and is in the way of nothing after. (Chromium has the
//! browser duplicate each handle between two children, `NodeController`'s
//! relay by the broker, and a sandboxed process ask it for shared memory,
//! `AllocationDelegate`: here only the latter is needed.)
//!
//! A region's way, which is a lane's ([`super::LaneTo`]) but for the
//! channel its bytes are named on:
//!
//! 1. The writer has no free region: it asks the host
//!    ([`Control::DirectWanted`]).
//! 2. The host makes one, if the writer may have more ([`Ledger`]), and
//!    gives it to the writer ([`Control::DirectGranted`]), which maps it
//!    and says so ([`Control::DirectMapped`]).
//! 3. Only then does the host give it to the reader, sealed where reading
//!    only is the object's and not the handle's. The number is the same at
//!    both ends.
//! 4. The reader maps it and says on the direct channel that it may be
//!    written ([`Control::Released`], as of any region read): to the writer
//!    a region that came is one that is out till then, so no message names
//!    one the reader doesn't have yet, whichever of the three channels is
//!    the slower.
//!
//! In a child, what comes over the host's channel is that channel's
//! endpoint's to take, and what it is for is another's, turned apart from
//! it: it goes by [`Coming`].

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use base::memory_dump::Kind;
use serde::de::{self, Deserialize, Deserializer};
use serde::ser::{self, Serialize, Serializer};

use super::{Config, Endpoint, Inner, Link, Platform, build};
use crate::channel_end::{self, OnlyInAMessage};
use crate::core::control::Control;
use crate::core::direct::Ledger;
use crate::core::frame::BadMessage;
use crate::core::region::Limits;

/// What a direct channel's endpoint is made with: a [`Config`]'s fields
/// that the two ends have a say in.
#[derive(Debug, Clone, Copy)]
pub struct DirectConfig {
    /// [`Config::destinations`].
    pub destinations: u32,
    /// The regions of the channel, which the host said as it made it
    /// ([`Link::direct_channel`]): what the end that writes them may wait
    /// for. The one that reads them has no use for it.
    pub regions: Limits,
    /// [`Config::queue_limit`].
    pub queue_limit: usize,
}

impl DirectConfig {
    pub(super) const fn config(self, writes: bool) -> Config {
        Config {
            destinations: self.destinations,
            may_attach: false,
            peer_may_attach: false,
            child_attaches_platform_handles: false,
            peer_may_open_pipes: false,
            region_limit: if writes { self.regions.bytes } else { 0 },
            ring_limit: 0,
            ring_spare: 0,
            pulled_ring_limit: 0,
            pulled_ring_spare: 0,
            peer_region_limit: 0,
            large_regions: if writes { self.regions.large } else { None },
            queue_limit: self.queue_limit,
        }
    }
}

/// A new direct channel, as [`Link::direct_channel`] makes it.
#[derive(Debug)]
pub struct DirectEnds<P: Platform> {
    /// The end that writes the channel's regions, for the peer of the link
    /// that made it. Not sent before `reader` is: that is refused.
    pub writer: DirectEnd<P>,
    /// The end that reads them, for the other link's peer.
    pub reader: DirectEnd<P>,
    /// Which channel it is, for [`Link::grant_direct`].
    pub channel: DirectChannel,
}

/// Which of the direct channels a link made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectChannel(u32);

/// One end of a direct channel, which a message of the host's takes to the
/// peer it is for, once (as a [`ChannelEnd`](crate::channel_end::ChannelEnd)
/// of a channel one end of which attaches handles; which of the two kinds
/// an end is, its type says, and with it how its peer's bytes are read).
/// There, an endpoint is made of it ([`into_endpoint`](Self::into_endpoint)),
/// which the regions the host makes for the channel come to.
// Behind a lock, as `ChannelEnd`'s: serializing a value borrows it, and
// the end leaves it for the message. Taken once, uncontended.
pub struct DirectEnd<P: Platform>(Mutex<Option<Direct<P>>>);

/// What a [`DirectEnd`] is.
pub(super) struct Direct<P: Platform> {
    end: P::End,
    channel: u32,
    /// It is the end that writes the channel's regions.
    writes: bool,
    whose: Whose<P>,
}

enum Whose<P: Platform> {
    /// A host's, on its way to the peer of its end `link`.
    Peers {
        link: u64,
        /// The reader's end was sent. Shared by the two ends, which are
        /// sent apart, by whichever threads.
        reader_sent: Arc<AtomicBool>,
    },
    /// This process's, whose host sent it.
    Ours(Joined<P>),
}

impl<P: Platform> DirectEnd<P> {
    const fn new(direct: Direct<P>) -> Self {
        Self(Mutex::new(Some(direct)))
    }

    fn take(&self) -> Option<Direct<P>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    fn into_inner(self) -> Option<Direct<P>> {
        self.0.into_inner().unwrap_or_else(PoisonError::into_inner)
    }

    /// The endpoint over this end: its sending side, for any thread, and
    /// its receiving side, for the IO thread (the one that serves the
    /// host's channel, or another). `None` when a message took the end, or
    /// it is a host's own, which hasn't crossed. The channel is over once
    /// the host's is: nobody makes regions for it any more.
    pub fn into_endpoint(self, config: DirectConfig) -> Option<(Link<P>, Endpoint<P>)> {
        let Direct {
            end, writes, whose, ..
        } = self.into_inner()?;
        let Whose::Ours(joined) = whose else {
            return None;
        };
        let coming = Arc::clone(&joined.coming);
        let (link, endpoint) = build(P::channel(end), config.config(writes), Some(joined));
        if !coming.join(&link.0) {
            link.close();
        }
        Some((link, endpoint))
    }

    /// The platform's end of the channel, with no endpoint over it: for
    /// whoever speaks on it by hand, as a peer that isn't ours does. The
    /// regions the host makes for it go nowhere.
    pub fn into_channel(self) -> Option<P> {
        Some(P::channel(self.into_inner()?.end))
    }
}

impl<P: Platform> fmt::Debug for DirectEnd<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectEnd").finish_non_exhaustive()
    }
}

/// What a serializer is told an end of a direct channel is (a newtype
/// struct of this name), as [`channel_end::END_NAME`].
pub(crate) const DIRECT_END_NAME: &str = "$ipc::endpoint::DirectEnd";

/// What is written of an end of a direct channel: which of the message's
/// handles it is (the first, and how many), the channel's number for the
/// peer it is for, and whether that is the end that writes its regions.
pub(crate) type DirectRun = (u32, u32, u32, bool);

/// As a [`ChannelEnd`](crate::channel_end::ChannelEnd)'s.
impl<P: Platform> Serialize for DirectEnd<P> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Some(direct) = self.take() else {
            return Err(ser::Error::custom("a channel's end crosses once"));
        };
        channel_end::set_crossing(Box::new(direct));
        let written = serializer.serialize_newtype_struct(DIRECT_END_NAME, &OnlyInAMessage);
        // Not taken: the serializer wasn't the codec. The end stays the
        // value's (it is the one just put there).
        let left = channel_end::take_crossing().map(|end| end.downcast::<Direct<P>>());
        if let Some(Ok(direct)) = left {
            *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(*direct);
        }
        written
    }
}

/// As a [`ChannelEnd`](crate::channel_end::ChannelEnd)'s.
impl<'de, P: Platform> Deserialize<'de> for DirectEnd<P> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Arrived<P>(std::marker::PhantomData<P>);

        impl<'de, P: Platform> de::Visitor<'de> for Arrived<P> {
            type Value = DirectEnd<P>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a direct channel's end, in an ipc message")
            }

            fn visit_u32<E: de::Error>(self, _first: u32) -> Result<DirectEnd<P>, E> {
                let direct = channel_end::take_crossing().ok_or_else(|| {
                    E::custom("a channel's end is read only out of an ipc message")
                })?;
                // Another platform's: as for a `ChannelEnd`.
                let direct = direct
                    .downcast::<Direct<P>>()
                    .map_err(|_| E::custom("a channel's end of another platform"))?;
                Ok(DirectEnd::new(*direct))
            }
        }

        deserializer.deserialize_newtype_struct(DIRECT_END_NAME, Arrived(std::marker::PhantomData))
    }
}

impl<P: Platform> Direct<P> {
    /// The end, to be sent over `inner`, and what is written of it: `None`
    /// when it isn't that end's to send. Its number is one of that
    /// channel's (to any other peer it would name another), and the
    /// reader's goes before the writer's: the writer's regions are the
    /// reader's as soon as the writer has mapped them, and one that comes
    /// before its channel is let go.
    pub(super) fn send_over(self, inner: &Inner<P>) -> Option<(P::End, u32, bool)> {
        let Whose::Peers { link, reader_sent } = &self.whose else {
            return None;
        };
        if *link != inner.id {
            return None;
        }
        // Both are said with a link's `out` held from here to the message's
        // sending, and so is a region's telling to the reader: whoever finds
        // the reader's end sent finds it before the regions too.
        if !self.writes {
            reader_sent.store(true, Ordering::Release);
        } else if !reader_sent.load(Ordering::Acquire) {
            return None;
        }
        Some((self.end, self.channel, self.writes))
    }

    /// The end `end` that came over `inner`, the host's channel: from now
    /// on the regions the host makes for `channel` are kept for it. `None`
    /// when the host's channel has one of that number already.
    pub(super) fn arrived(
        inner: &Arc<Inner<P>>,
        end: P::End,
        channel: u32,
        writes: bool,
    ) -> Option<Self> {
        let coming = Arc::new(Coming::default());
        let mut out = inner.out();
        // Those let go here since are nobody's.
        out.joined
            .retain(|(_, coming)| coming.upgrade().is_some_and(|coming| !coming.state().over));
        if out.joined.iter().any(|(known, _)| *known == channel) {
            return None;
        }
        out.joined.push((channel, Arc::downgrade(&coming)));
        drop(out);
        Some(Self {
            end,
            channel,
            writes,
            whose: Whose::Ours(Joined {
                host: Arc::downgrade(inner),
                channel,
                writes,
                coming,
            }),
        })
    }
}

/// What an end of a direct channel has of the channel to its host, from
/// its arrival on: let go, the host is told it is over.
pub(super) struct Joined<P: Platform> {
    /// The end of the host's channel. Not kept by this: the host's channel
    /// is over when whoever holds it says.
    host: Weak<Inner<P>>,
    /// The host's number for this channel.
    channel: u32,
    writes: bool,
    // Shared with the endpoint of the host's channel, which finds it by
    // the channel's number.
    coming: Arc<Coming<P>>,
}

impl<P: Platform> Joined<P> {
    /// Asks the host for a region of `len` bytes for this end to write.
    /// `None` when it has nobody to ask, or nothing to ask for: the other
    /// end's regions are the only ones there are.
    pub(super) fn want(&self, len: u32) -> Option<()> {
        if !self.writes {
            return None;
        }
        let wanted = Control::DirectWanted {
            len,
            channel: self.channel,
        };
        self.host.upgrade()?.control(&wanted, Vec::new()).ok()
    }

    /// The channel is over at this end: what comes for it from now on is
    /// let go, and the host makes no more. Told once; to a host that is
    /// gone there is nobody to tell.
    pub(super) fn over(&self) {
        if self.coming.shut()
            && self.writes
            && let Some(host) = self.host.upgrade()
        {
            let closed = Control::DirectClosed {
                channel: self.channel,
            };
            let _ = host.control(&closed, Vec::new());
        }
    }
}

impl<P: Platform> Drop for Joined<P> {
    fn drop(&mut self) {
        self.over();
    }
}

/// The regions the host made for a direct channel, between the endpoint
/// over the host's channel, which maps them, and the one over the direct
/// channel, which takes them at its next turn.
pub(super) struct Coming<P: Platform>(Mutex<ComingState<P>>);

struct ComingState<P: Platform> {
    /// No more than the host made: it holds the channel to its limits.
    regions: Vec<(u32, Arc<P::Memory>)>,
    /// The endpoint over the direct channel, once there is one.
    to: Weak<Inner<P>>,
    /// Nothing takes them any more, or nothing more comes.
    over: bool,
}

impl<P: Platform> Default for Coming<P> {
    fn default() -> Self {
        Self(Mutex::new(ComingState {
            regions: Vec::new(),
            to: Weak::new(),
            over: false,
        }))
    }
}

impl<P: Platform> Coming<P> {
    fn state(&self) -> MutexGuard<'_, ComingState<P>> {
        // Held for a push, a take, or a word: a panic leaves it whole.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `to` takes what comes from now on, and what came before at its first
    /// turn. `false` when the host's channel is over.
    fn join(&self, to: &Arc<Inner<P>>) -> bool {
        let mut state = self.state();
        state.to = Arc::downgrade(to);
        !state.over
    }

    fn push(&self, number: u32, memory: Arc<P::Memory>) {
        let mut state = self.state();
        if state.over {
            return;
        }
        state.regions.push((number, memory));
        let to = state.to.upgrade();
        drop(state);
        if let Some(to) = to {
            to.sender.wake();
        }
    }

    fn take(&self) -> Vec<(u32, Arc<P::Memory>)> {
        std::mem::take(&mut self.state().regions)
    }

    /// Nothing takes them from now on: whether that is news.
    fn shut(&self) -> bool {
        let mut state = self.state();
        let news = !std::mem::replace(&mut state.over, true);
        let regions = std::mem::take(&mut state.regions);
        drop(state);
        drop(regions);
        news
    }

    /// The host's channel is over: so is the direct one.
    pub(super) fn host_gone(&self) {
        self.shut();
        let to = self.state().to.upgrade();
        if let Some(to) = to {
            to.sender.close();
        }
    }
}

/// A direct channel a host's peer writes in, at the host.
pub(super) struct DirectTo<P: Platform> {
    channel: u32,
    /// The host's end whose peer reads it, and the channel's number there.
    /// Not kept by this, as a lane's.
    reader: Weak<Inner<P>>,
    reader_channel: u32,
    ledger: Ledger<P::Lane>,
}

impl<P: Platform> DirectTo<P> {
    /// The end whose peer reads it, unless that peer is gone.
    fn reader(&self) -> Option<Arc<Inner<P>>> {
        self.reader.upgrade().filter(|reader| !reader.out().over)
    }
}

/// What the layer above asks of the direct channels this end's peer writes
/// in.
pub(super) enum DirectOp<P: Platform> {
    Open(DirectTo<P>),
    Grant { channel: u32, len: usize },
}

/// The direct channels an end's peer writes in: the IO thread's.
pub(super) struct Directs<P: Platform>(Vec<DirectTo<P>>);

impl<P: Platform> Directs<P> {
    pub(super) const fn new() -> Self {
        Self(Vec::new())
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    /// Does what the layer above asked.
    pub(super) fn ops(&mut self, inner: &Inner<P>) {
        let ops = std::mem::take(&mut inner.out().direct_ops);
        for op in ops {
            match op {
                DirectOp::Open(direct) => {
                    // Those whose readers went are nobody's: the writer
                    // may not say so.
                    self.0.retain(|direct| direct.reader().is_some());
                    self.0.push(direct);
                }
                DirectOp::Grant { channel, len } => {
                    let _ = self.grant(inner, channel, len);
                }
            }
        }
    }

    /// Makes a region of `len` bytes for `channel` and gives it to its
    /// writer, this end's peer, if the channel is open, its reader there
    /// and the writer may have more. Whoever waits for one waits for one
    /// to be read then, or asks again.
    fn grant(&mut self, inner: &Inner<P>, channel: u32, len: usize) -> Option<()> {
        let direct = self.0.iter_mut().find(|known| known.channel == channel)?;
        direct.reader()?;
        let next = direct.ledger.next(len)?;
        let len = u32::try_from(next.len).ok()?;
        // This end reads none of it: its mapping goes at once.
        let (_, handle, lane) = inner
            .platform()
            .create_lane(next.len, Kind::DirectMessages)?;
        let granted = Control::DirectGranted {
            number: next.number,
            len,
            channel,
            writable: true,
        };
        inner.control(&granted, vec![handle]).ok()?;
        direct.ledger.made(next, lane);
        Some(())
    }

    /// The direct channel the peer names by `channel`. `None` when it is
    /// over at this end (its reader gone, another in its place), which the
    /// peer may not have heard; one this end never made is its mistake.
    fn named(
        &mut self,
        inner: &Inner<P>,
        channel: u32,
    ) -> Result<Option<&mut DirectTo<P>>, BadMessage> {
        // An end that makes none has numbered none.
        if channel >= inner.out().next_direct {
            return Err(BadMessage::Rejected);
        }
        // What was asked before the peer had its end: the channel's
        // opening is there before the peer names it.
        self.ops(inner);
        Ok(self.0.iter_mut().find(|known| known.channel == channel))
    }

    /// The peer asks for a region of `channel`.
    pub(super) fn wanted(
        &mut self,
        inner: &Inner<P>,
        channel: u32,
        len: u32,
    ) -> Result<(), BadMessage> {
        let len = usize::try_from(len).map_err(|_| BadMessage::Rejected)?;
        if self.named(inner, channel)?.is_some() {
            let _ = self.grant(inner, channel, len);
        }
        Ok(())
    }

    /// The peer says it mapped the region `number` of `channel`: it is its
    /// reader's from now.
    pub(super) fn mapped(
        &mut self,
        inner: &Inner<P>,
        channel: u32,
        number: u32,
    ) -> Result<(), BadMessage> {
        let Some(direct) = self.named(inner, channel)? else {
            return Ok(());
        };
        let (len, lane) = direct.ledger.mapped(number)?;
        let reader_channel = direct.reader_channel;
        let (Some(reader), Ok(len)) = (direct.reader(), u32::try_from(len)) else {
            return Ok(());
        };
        // Sealed, where it is, after the peer said it mapped it.
        let Some(handle) = reader.platform().lane_reader(lane) else {
            return Ok(());
        };
        let granted = Control::DirectGranted {
            number,
            len,
            channel: reader_channel,
            writable: false,
        };
        // With the reader's lock held: after the message its end went in
        // (`Direct::send_over`).
        let out = reader.out();
        let _ = reader.control(&granted, vec![handle]);
        drop(out);
        Ok(())
    }

    /// The peer says `channel` is over.
    pub(super) fn closed(&mut self, inner: &Inner<P>, channel: u32) -> Result<(), BadMessage> {
        if self.named(inner, channel)?.is_some() {
            self.0.retain(|known| known.channel != channel);
        }
        Ok(())
    }
}

/// A region of `channel` that came from the host over `inner`: mapped, and
/// kept for the endpoint over the direct channel.
pub(super) fn granted<P: Platform>(
    inner: &Inner<P>,
    handle: P::Handle,
    number: u32,
    len: u32,
    channel: u32,
    writable: bool,
) -> Result<(), BadMessage> {
    let coming = inner
        .out()
        .joined
        .iter()
        .find(|(known, _)| *known == channel)
        .and_then(|(_, coming)| coming.upgrade());
    // The end was let go here, or its channel is over: so is the region.
    let Some(coming) = coming else {
        return Ok(());
    };
    let len = usize::try_from(len).map_err(|_| BadMessage::Rejected)?;
    let memory = inner
        .platform()
        .map(handle, len, writable, Kind::DirectMessages)
        .ok_or(BadMessage::Rejected)?;
    coming.push(number, Arc::new(memory));
    Ok(())
}

impl<P: Platform> Link<P> {
    /// A new channel between this end's peer and `reader`'s, on which
    /// neither trusts the other: its two ends, each to be sent to its peer
    /// in a message, `reader`'s first. This end's peer writes the regions
    /// they share and `reader`'s reads them; this process makes them, no
    /// more than `regions` lets it, as the writer asks or as
    /// [`grant_direct`](Self::grant_direct) does. Only for the end that
    /// makes regions, as `reader` is too. `None` when this platform makes
    /// none, or the numbers are spent.
    pub fn direct_channel(&self, reader: &Self, regions: Limits) -> Option<DirectEnds<P>> {
        if !self.0.config.may_attach || !reader.0.config.may_attach {
            return None;
        }
        let (writes, reads) = self.0.platform().direct_ends()?;
        // One at a time: `reader` may be this end.
        let reader_channel = reader.0.next_direct()?;
        let channel = self.0.next_direct()?;
        self.0.out().direct_ops.push(DirectOp::Open(DirectTo {
            channel,
            reader: Arc::downgrade(&reader.0),
            reader_channel,
            ledger: Ledger::new(regions),
        }));
        self.0.sender.wake();
        let reader_sent = Arc::new(AtomicBool::new(false));
        Some(DirectEnds {
            writer: DirectEnd::new(Direct {
                end: writes,
                channel,
                writes: true,
                whose: Whose::Peers {
                    link: self.0.id,
                    reader_sent: Arc::clone(&reader_sent),
                },
            }),
            reader: DirectEnd::new(Direct {
                end: reads,
                channel: reader_channel,
                writes: false,
                whose: Whose::Peers {
                    link: reader.0.id,
                    reader_sent,
                },
            }),
            channel: DirectChannel(channel),
        })
    }

    /// Makes a region of `len` bytes or more for the direct channel
    /// `channel`, which this link made, before its writer asks for one
    /// ([`grant_to_peer`](Self::grant_to_peer), for such a channel). To be
    /// asked for once the writer was sent its end: one that comes before is
    /// let go. One past what the writer may have isn't made.
    pub fn grant_direct(&self, channel: DirectChannel, len: usize) {
        let DirectChannel(channel) = channel;
        self.0
            .out()
            .direct_ops
            .push(DirectOp::Grant { channel, len });
        self.0.sender.wake();
    }
}

impl<P: Platform> Inner<P> {
    /// The number of the next direct channel this end's peer has an end
    /// of, whichever.
    fn next_direct(&self) -> Option<u32> {
        let mut out = self.out();
        let number = out.next_direct;
        out.next_direct = number.checked_add(1)?;
        Some(number)
    }
}

impl<P: Platform> Endpoint<P> {
    /// How many direct channels the peer writes in, as far as this end has
    /// heard: what it counts for each goes with it.
    pub const fn direct_channels(&self) -> usize {
        self.lanes.directs.0.len()
    }

    /// Over a direct channel: takes what the host made for it since. The
    /// end that writes a region says so to the host, which gives it to the
    /// other; the one that reads it says to the other that it may be
    /// written.
    pub(super) fn take_coming(&mut self) {
        let Some(joined) = &self.inner.direct else {
            return;
        };
        let regions = joined.coming.take();
        if regions.is_empty() {
            return;
        }
        let mut reads = Vec::new();
        for (number, memory) in regions {
            let kept = if joined.writes {
                // Out from the start: it is the reader's to say it has it.
                let kept = self.inner.out().pool.add_out(number, memory).is_ok();
                if kept && let Some(host) = joined.host.upgrade() {
                    let mapped = Control::DirectMapped {
                        number,
                        channel: joined.channel,
                    };
                    let _ = host.control(&mapped, Vec::new());
                }
                kept
            } else {
                reads.push(number);
                self.table.insert(number, memory)
            };
            if !kept {
                // The host's limits aren't this end's, or it named one
                // twice: whoever waits is told, rather than wait for what
                // was let go.
                self.inner.sender.close();
                return;
            }
        }
        if !reads.is_empty() {
            let _ = self.inner.control(&Control::Released(reads), Vec::new());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::channel::MAX_QUEUED_BYTES;
    use crate::core::region::HeapMemory;
    use crate::endpoint::endpoint;
    use crate::local::{self, Local};

    fn child() -> (Link<Local>, Endpoint<Local>) {
        let config = Config {
            peer_may_attach: true,
            ..DirectConfig {
                destinations: 1,
                regions: Limits {
                    bytes: 0,
                    large: None,
                },
                queue_limit: MAX_QUEUED_BYTES,
            }
            .config(false)
        };
        endpoint(local::pair(None).0, config)
    }

    #[test]
    fn an_end_let_go_is_forgotten_as_another_comes() {
        let (host, _endpoint) = child();
        let arrives = |channel| Direct::arrived(&host.0, local::pair(None).0, channel, true);
        let kept = arrives(0).unwrap();
        assert!(arrives(0).is_none(), "two of one number");
        drop(arrives(1).unwrap());
        // One that is over though its link is kept.
        let over = arrives(2).unwrap();
        if let Whose::Ours(joined) = &over.whose {
            joined.over();
        }
        let _another = arrives(3).unwrap();
        let known: Vec<u32> = host
            .0
            .out()
            .joined
            .iter()
            .map(|(known, _)| *known)
            .collect();
        assert_eq!(known, [0, 3]);
        drop((kept, over));
    }

    #[test]
    fn a_region_that_comes_for_a_channel_that_is_over_is_let_go() {
        let coming = Coming::<Local>::default();
        let region = Arc::new(Arc::new(HeapMemory::new(1)));
        coming.push(0, region.clone());
        assert_eq!(Arc::strong_count(&region), 2);
        assert!(coming.shut());
        assert_eq!(Arc::strong_count(&region), 1);
        coming.push(1, region.clone());
        assert_eq!(Arc::strong_count(&region), 1);
        assert!(!coming.shut(), "no news");
    }
}
