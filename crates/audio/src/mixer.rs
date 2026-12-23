//! Every renderer's streams, mixed into one output (Chromium's
//! `audio::MixingGraph`).
//!
//! One mixer is one group of streams that come out of one output, as the
//! system's volume settings show them; there is one group now, all of the
//! browser's.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use base::budget::Budget;
use ipc::TimeTicks;
use media_base::SincKernel;
use protocol::audio::{
    AudioClientEvent, AudioFormat, AudioHostRequest, AudioStreamId, MAX_OPEN_STREAMS,
};

use crate::output_stream::{OutputStream, Place, Tail};
use crate::{ClientId, StereoFrame};

/// How many streams of one renderer play at once: each takes the mixing thread
/// some time, which they share.
pub const MAX_PLAYING_OF_CLIENT: u64 = 64;

/// And of all.
const MAX_PLAYING: u64 = 256;

/// A renderer, as its requests come with it.
#[derive(Debug, Clone)]
pub(crate) struct Client {
    pub(crate) id: ClientId,
    /// How many of its streams play; its limit is how many may.
    pub(crate) playing: Arc<Budget>,
}

/// Why a renderer's request is one no renderer makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadAudioRequest {
    /// Its format or its volume is out of range.
    OutOfRange,
    /// It opens a stream with the number of an open one.
    StreamOpen,
    /// It opens more streams than it may have.
    TooManyStreams,
    /// It is about a stream that isn't open.
    NoStream,
    /// It has sound that wasn't asked for, or not in its turn.
    DataNotAskedFor,
    /// The sound isn't as long as was asked for.
    DataLength,
}

impl fmt::Display for BadAudioRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OutOfRange => "a format or a volume out of range",
            Self::StreamOpen => "an open stream opened again",
            Self::TooManyStreams => "too many streams",
            Self::NoStream => "a stream that isn't open",
            Self::DataNotAskedFor => "sound that wasn't asked for",
            Self::DataLength => "sound of another length than asked for",
        })
    }
}

impl std::error::Error for BadAudioRequest {}

/// What there is to tell the renderers.
pub(crate) type Events = Vec<(ClientId, AudioClientEvent)>;

#[derive(Debug)]
pub(crate) struct AudioMixer {
    output_rate: u32,
    /// The one of the streams at a lower rate than the output's, most of
    /// what there is. The others share theirs with each other.
    kernel_up: Arc<SincKernel>,
    streams: BTreeMap<(ClientId, AudioStreamId), OutputStream>,
    /// How many of them play.
    playing: Arc<Budget>,
    /// Of the streams that broke off since the last mix.
    tail: Tail,
    /// The next stream's to wait for a place.
    turn: u64,
}

impl AudioMixer {
    pub(crate) fn new(output_rate: u32) -> Self {
        Self {
            output_rate,
            kernel_up: Arc::new(SincKernel::new(output_rate, output_rate)),
            streams: BTreeMap::new(),
            playing: Arc::new(Budget::new(MAX_PLAYING)),
            tail: Tail::default(),
            turn: 0,
        }
    }

    /// Whether there is a stream that plays, or is to once more of it comes.
    pub(crate) fn is_playing(&self) -> bool {
        self.streams.values().any(|stream| stream.place.is_taken())
    }

    /// What a renderer asks for. What comes of it is told by the next mix.
    pub(crate) fn request(
        &mut self,
        client: &Client,
        request: AudioHostRequest,
    ) -> Result<(), BadAudioRequest> {
        if !request.check() {
            return Err(BadAudioRequest::OutOfRange);
        }
        if let AudioHostRequest::Open { stream, format } = request {
            return self.open(client, stream, format);
        }
        let key = (client.id, request.stream());
        let stream = self
            .streams
            .get_mut(&key)
            .ok_or(BadAudioRequest::NoStream)?;
        let turn = self.turn;
        self.turn = self.turn.saturating_add(1);
        match request {
            AudioHostRequest::Open { .. } => {}
            AudioHostRequest::Play { .. } => stream.play(turn),
            AudioHostRequest::Pause { .. } => stream.pause(&mut self.tail),
            AudioHostRequest::Flush { .. } => stream.flush(turn, &mut self.tail),
            AudioHostRequest::SetVolume { volume, .. } => stream.set_volume(volume),
            AudioHostRequest::Data {
                piece,
                samples,
                last,
                ..
            } => stream.data(piece, &samples, last)?,
            AudioHostRequest::Close { .. } => {
                stream.break_off(&mut self.tail);
                self.streams.remove(&key);
            }
        }
        Ok(())
    }

    fn open(
        &mut self,
        client: &Client,
        id: AudioStreamId,
        format: AudioFormat,
    ) -> Result<(), BadAudioRequest> {
        if self.streams.contains_key(&(client.id, id)) {
            return Err(BadAudioRequest::StreamOpen);
        }
        if self.of_client(client.id).count() >= MAX_OPEN_STREAMS {
            return Err(BadAudioRequest::TooManyStreams);
        }
        let kernel = self.kernel(format.sample_rate);
        let playing = Arc::clone(&client.playing);
        let stream = OutputStream::new(id, format, self.output_rate, kernel, playing);
        self.streams.insert((client.id, id), stream);
        Ok(())
    }

    fn of_client(&self, client: ClientId) -> impl Iterator<Item = (ClientId, AudioStreamId)> {
        let all = (client, AudioStreamId(u32::MIN))..=(client, AudioStreamId(u32::MAX));
        self.streams.range(all).map(|(&key, _)| key)
    }

    /// The one for a stream at `sample_rate`; none if that is the output's.
    fn kernel(&self, sample_rate: u32) -> Option<Arc<SincKernel>> {
        if sample_rate == self.output_rate {
            return None;
        }
        let made = std::iter::once(&self.kernel_up)
            .chain(self.streams.values().filter_map(OutputStream::kernel))
            .find(|kernel| kernel.is_for(sample_rate, self.output_rate));
        Some(match made {
            Some(kernel) => Arc::clone(kernel),
            None => Arc::new(SincKernel::new(sample_rate, self.output_rate)),
        })
    }

    /// How many kernels the streams have between them.
    #[cfg(test)]
    pub(crate) fn kernels(&self) -> usize {
        let of_streams = self.streams.values().filter_map(OutputStream::kernel);
        let made: std::collections::BTreeSet<_> = of_streams.map(Arc::as_ptr).collect();
        made.len()
    }

    /// The renderer is gone, and its streams with it.
    pub(crate) fn forget_client(&mut self, client: ClientId) {
        let keys: Vec<_> = self.of_client(client).collect();
        for key in keys {
            if let Some(mut stream) = self.streams.remove(&key) {
                stream.break_off(&mut self.tail);
            }
        }
    }

    /// What is mixed next is for another device, at `output_rate`.
    pub(crate) fn set_output(&mut self, output_rate: u32) {
        self.output_rate = output_rate;
        // It broke off with the device before.
        self.tail = Tail::default();
        let rates: Vec<_> = self
            .streams
            .iter()
            .map(|(&key, stream)| (key, stream.sample_rate()))
            .collect();
        for (key, sample_rate) in rates {
            let kernel = self.kernel(sample_rate);
            if let Some(stream) = self.streams.get_mut(&key) {
                stream.set_output(output_rate, kernel);
            }
        }
    }

    /// Gives the streams that wait the places there are, and asks for what
    /// those that have one are about to need.
    pub(crate) fn ask(&mut self, events: &mut Events) {
        self.give_places(events);
        for (&(client, _), stream) in &mut self.streams {
            stream.ask(&mut |event| events.push((client, event)));
        }
    }

    fn give_places(&mut self, events: &mut Events) {
        let mut waiting: Vec<_> = self
            .streams
            .iter()
            .filter_map(|(&key, stream)| match stream.place {
                Place::Waiting { turn, told } => Some((turn, key, told)),
                Place::None | Place::Taken { .. } => None,
            })
            .collect();
        waiting.sort_unstable();
        for (turn, key, told) in waiting {
            let Some(stream) = self.streams.get_mut(&key) else {
                continue;
            };
            let (client, stream_id) = key;
            if stream.take_place(&self.playing) {
                if told {
                    events.push((client, AudioClientEvent::Room { stream: stream_id }));
                }
            } else if !told {
                stream.place = Place::Waiting { turn, told: true };
                events.push((client, AudioClientEvent::NoRoom { stream: stream_id }));
            }
        }
    }

    /// The next of the output, whose first frame comes out at `at`.
    pub(crate) fn mix(&mut self, mixed: &mut [StereoFrame], at: TimeTicks, events: &mut Events) {
        mixed.fill([0.0; 2]);
        self.tail.mix(mixed);
        for (&(client, _), stream) in &mut self.streams {
            stream.mix(mixed, at, &mut |event| events.push((client, event)));
        }
        // All of them together may be louder than there is.
        for sample in mixed.as_flattened_mut() {
            *sample = sample.clamp(-1.0, 1.0);
        }
    }
}
