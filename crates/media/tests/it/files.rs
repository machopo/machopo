//! Files for the tests, and what they are decoded to.

use std::ops::AddAssign;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use media::{
    AudioCodec, AudioDecoder, AudioPacket, AudioTrack, DataSource, Demuxer, Error, Jumps, Packet,
    ReadError, Sought, Tracks,
};

pub(crate) fn data(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// `media_ffmpeg`'s clip `name`: what a decoder is told of it, and its packets.
pub(crate) fn clip(name: &str) -> (Vec<u8>, Vec<Vec<u8>>) {
    sample(&format!("{name}.packets"))
}

/// What `media_ffmpeg`'s clip `name` of H.264 decodes to: the place among them of each
/// packet's picture, and all of them as VP9, which loses nothing.
pub(crate) fn decoded_clip(name: &str) -> (Vec<u8>, Vec<Vec<u8>>) {
    sample(&format!("{name}.pictures"))
}

fn sample(name: &str) -> (Vec<u8>, Vec<Vec<u8>>) {
    let clip = data(&format!("../../../media_ffmpeg/tests/samples/{name}"));
    let mut rest = &clip[..];
    let mut take = |len: usize| rest.split_off(..len).unwrap();
    let number = |four: &[u8]| u32::from_le_bytes(four.try_into().unwrap()) as usize;
    let head = take(20);
    let said = take(number(&head[12..16])).to_vec();
    let packet = |_| {
        let len = number(take(4));
        take(len).to_vec()
    };
    let packets = (0..number(&head[16..])).map(packet).collect();
    (said, packets)
}

pub(crate) fn jumps_if(it_can: bool) -> Jumps {
    if it_can { Jumps::Yes } else { Jumps::No }
}

/// A file that comes a piece at a time.
pub(crate) struct File {
    pub(crate) bytes: Vec<u8>,
    /// The most bytes a read gives.
    pub(crate) piece: usize,
    pub(crate) says_len: bool,
    /// Where it breaks off. What is after that is there, for who jumps over it.
    pub(crate) fails: Option<(u64, ReadError)>,
    /// Any part of it may be asked for next.
    pub(crate) jumps: Jumps,
    /// How many of its bytes are there without waiting.
    pub(crate) come: u64,
    /// Only what follows is asked for: nothing is left out, or read twice.
    pub(crate) in_order: bool,
    next: AtomicU64,
    /// It is interrupted after so many reads, until this says no more.
    pub(crate) interrupted_after: Mutex<Option<u32>>,
    /// How often its start was read.
    pub(crate) starts: Mutex<u32>,
    /// How many bytes were read, and where the last of them is.
    pub(crate) read: Mutex<u64>,
    pub(crate) farthest: Mutex<u64>,
}

impl File {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            piece: usize::MAX,
            says_len: true,
            fails: None,
            jumps: Jumps::No,
            come: 0,
            in_order: true,
            next: AtomicU64::new(0),
            interrupted_after: Mutex::new(None),
            starts: Mutex::new(0),
            read: Mutex::new(0),
            farthest: Mutex::new(0),
        }
    }
}

impl DataSource for File {
    fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
        if self.in_order {
            assert_eq!(position, self.next.load(Ordering::Relaxed), "out of order");
        }
        assert!(!buffer.is_empty());
        let mut after = self.interrupted_after.lock().unwrap();
        match &mut *after {
            Some(0) => return Err(ReadError::Interrupted),
            Some(left) => *left -= 1,
            None => {}
        }
        let mut most = buffer.len().min(self.piece);
        if let Some((at, error)) = self.fails {
            if position == at {
                return Err(error);
            }
            if position < at {
                most = most.min((at - position) as usize);
            }
        }
        let rest = &self.bytes[(position as usize).min(self.bytes.len())..];
        let read = most.min(rest.len());
        buffer[..read].copy_from_slice(&rest[..read]);
        self.next.store(position + read as u64, Ordering::Relaxed);
        self.read.lock().unwrap().add_assign(read as u64);
        let mut farthest = self.farthest.lock().unwrap();
        *farthest = (*farthest).max(position + read as u64);
        self.starts
            .lock()
            .unwrap()
            .add_assign(u32::from(position == 0));
        Ok(read)
    }

    fn available(&self, position: u64) -> u64 {
        position.max(self.come)
    }

    fn byte_len(&self) -> Option<u64> {
        self.says_len.then_some(self.bytes.len() as u64)
    }

    fn can_jump(&self) -> Jumps {
        self.jumps
    }

    fn interrupt(&self, _: bool) {}

    fn abort(&self) {}
}

pub(crate) fn open_sound(file: Arc<dyn DataSource>) -> Result<Box<dyn Demuxer>, Error> {
    media::open(file, Tracks::Sound)
}

/// What a file has that is opened for its sound alone.
pub(crate) trait Sound {
    fn sound(&self) -> &AudioTrack;
    fn next_sound(&mut self) -> Result<Option<AudioPacket>, Error>;
}

impl<T: Demuxer + ?Sized> Sound for T {
    fn sound(&self) -> &AudioTrack {
        self.audio().unwrap()
    }

    fn next_sound(&mut self) -> Result<Option<AudioPacket>, Error> {
        Ok(self.next_packet()?.map(|packet| match packet {
            Packet::Audio(packet) => packet,
            Packet::Video(packet) => panic!("a picture at {:?}", packet.time),
            Packet::AudioConfig(_) | Packet::VideoConfig(_) => panic!("a file has none"),
        }))
    }
}

pub(crate) struct Decoded {
    pub(crate) track: AudioTrack,
    /// The track, with silence where nothing was decoded.
    pub(crate) samples: Vec<f32>,
    /// How much of that silence there is, in frames.
    pub(crate) silent: usize,
    /// Why it ended.
    pub(crate) end: Result<(), Error>,
}

impl Decoded {
    pub(crate) fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.track.config.channels)
    }
}

/// How far a sample of AAC may be from what the same packets were decoded to before:
/// some decoders round the last bit by where they happen to be in memory.
const ROUNDED: f32 = 1e-5;

/// Whether two sounds of AAC are the same, as far as its decoder is with itself.
pub(crate) fn is_same_aac(one: &[f32], other: &[f32]) -> bool {
    let mut both = one.iter().zip(other);
    one.len() == other.len() && both.all(|(one, other)| (one - other).abs() <= ROUNDED)
}

/// Sends `packet`, or that there is no more.
pub(crate) fn send(
    decoder: &mut dyn AudioDecoder,
    packet: Option<&AudioPacket>,
) -> Result<(), Error> {
    match packet {
        Some(packet) => decoder.send(packet),
        None => decoder.finish().map(|_| ()),
    }
}

/// All there is in `file`.
pub(crate) fn decode(file: File) -> Result<Decoded, Error> {
    let mut demuxer = open_sound(Arc::new(file))?;
    let track = demuxer.sound().clone();
    let channels = usize::from(track.config.channels);
    let mut decoder = media::audio_decoder(&track.config)?;
    let mut decoded = Decoded {
        track,
        samples: Vec::new(),
        silent: 0,
        end: Ok(()),
    };
    let mut has_more = true;
    while has_more {
        let packet = demuxer.next_sound().unwrap_or_else(|error| {
            decoded.end = Err(error);
            None
        });
        if let Err(error) = send(&mut *decoder, packet.as_ref()) {
            decoded.end = Err(error);
            break;
        }
        has_more = packet.is_some();
        while let Some(buffer) = decoder.receive()? {
            assert_eq!(buffer.samples.len() % channels, 0);
            assert!(!buffer.samples.is_empty());
            let start = buffer.start as usize;
            let known = decoded.frames();
            assert!(start >= known, "frame {start} after {known} frames");
            decoded.silent += start - known;
            decoded.samples.resize(start * channels, 0.0);
            decoded.samples.extend(buffer.samples);
        }
    }
    Ok(decoded)
}

/// A file that is played from here and there.
pub(crate) struct Seeking {
    pub(crate) demuxer: Box<dyn Demuxer>,
    decoder: Box<dyn AudioDecoder>,
    /// How far a sample may be from what it is without a seek: some decoders
    /// take a while to come as near to it as can't be heard.
    pub(crate) apart: f32,
}

impl Seeking {
    pub(crate) fn new(file: File) -> Self {
        Self::of(Arc::new(file))
    }

    pub(crate) fn of(file: Arc<File>) -> Self {
        let demuxer = open_sound(file).unwrap();
        let config = &demuxer.sound().config;
        let decoder = media::audio_decoder(config).unwrap();
        let apart = match config.codec {
            AudioCodec::Aac => ROUNDED,
            _ => 0.0,
        };
        Self {
            demuxer,
            decoder,
            apart,
        }
    }

    /// It finds frame `to`, and what is decoded there is what `all` has.
    pub(crate) fn assert_found(&mut self, what: &str, to: u64, all: &Decoded) {
        let what = format!("{what}, frame {to}");
        assert_eq!(self.demuxer.seek(to), Ok(Sought::Exactly), "{what}");
        self.decoder.reset();
        assert_eq!(self.decoder.receive(), Ok(None));
        let channels = usize::from(all.track.config.channels);
        let mut next = to as usize;
        while next < (to as usize + 6_000).min(all.frames()) {
            let packet = self.demuxer.next_sound().unwrap();
            let before = next;
            send(&mut *self.decoder, packet.as_ref()).unwrap();
            while let Some(buffer) = self.decoder.receive().unwrap() {
                let start = buffer.start as usize;
                let end = start + buffer.samples.len() / channels;
                if end <= next {
                    continue;
                }
                assert!(start <= next, "{what}: {start} after {next}");
                let found = &buffer.samples[(next - start) * channels..];
                let expected = &all.samples[next * channels..end * channels];
                let mut both = found.iter().zip(expected);
                assert!(
                    found.len() == expected.len()
                        && both.all(|(found, was)| (found - was).abs() <= self.apart),
                    "{what}: other sound at {next}"
                );
                next = end;
            }
            assert!(packet.is_some() || next > before, "{what}: no more");
        }
        // Something that is left, for the next one to be without.
        if let Some(packet) = self.demuxer.next_sound().unwrap() {
            self.decoder.send(&packet).unwrap();
        }
    }
}

pub(crate) fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut chunk = id.to_vec();
    chunk.extend((body.len() as u32).to_le_bytes());
    chunk.extend(body);
    if body.len() % 2 == 1 {
        chunk.push(0);
    }
    chunk
}

pub(crate) fn format(tag: u16, channels: u16, sample_rate: u32, bits: u16) -> Vec<u8> {
    let frame = channels * bits.div_ceil(8);
    let mut format = Vec::new();
    format.extend(tag.to_le_bytes());
    format.extend(channels.to_le_bytes());
    format.extend(sample_rate.to_le_bytes());
    format.extend((sample_rate * u32::from(frame)).to_le_bytes());
    format.extend(frame.to_le_bytes());
    format.extend(bits.to_le_bytes());
    if tag != 1 {
        // How much more there is.
        format.extend([0, 0]);
    }
    chunk(b"fmt ", &format)
}

pub(crate) fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut body = b"WAVE".to_vec();
    body.extend(chunks.concat());
    chunk(b"RIFF", &body)
}

/// What `values` are as samples of 16 bits.
pub(crate) fn s16(values: &[i16]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

/// One channel at `rate`, whose samples are 0, 1, 2... of 32,768.
pub(crate) fn counting(rate: u32, frames: u32) -> Vec<u8> {
    let values: Vec<i16> = (0..frames).map(|frame| frame as i16).collect();
    riff(&[format(1, 1, rate, 16), chunk(b"data", &s16(&values))])
}
