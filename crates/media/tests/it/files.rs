//! Files for the tests, and what they are decoded to.

use std::path::Path;

use media::{AudioTrack, DataSource, Error, ReadError};

pub(crate) fn data(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// A file that comes a piece at a time.
#[derive(Clone)]
pub(crate) struct File {
    pub(crate) bytes: Vec<u8>,
    /// The most bytes a read gives.
    pub(crate) piece: usize,
    pub(crate) says_len: bool,
    /// Where it breaks off.
    pub(crate) fails: Option<(u64, ReadError)>,
    next: u64,
}

impl File {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            piece: usize::MAX,
            says_len: true,
            fails: None,
            next: 0,
        }
    }
}

impl DataSource for File {
    fn read(&mut self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
        assert_eq!(position, self.next, "out of order");
        assert!(!buffer.is_empty());
        let mut most = buffer.len().min(self.piece);
        if let Some((at, error)) = self.fails {
            if position == at {
                return Err(error);
            }
            most = most.min((at - position) as usize);
        }
        let rest = &self.bytes[(position as usize).min(self.bytes.len())..];
        let read = most.min(rest.len());
        buffer[..read].copy_from_slice(&rest[..read]);
        self.next += read as u64;
        Ok(read)
    }

    fn byte_len(&self) -> Option<u64> {
        self.says_len.then_some(self.bytes.len() as u64)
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

/// All there is in `file`.
pub(crate) fn decode(file: File) -> Result<Decoded, Error> {
    let mut demuxer = media::open(Box::new(file))?;
    let track = demuxer.audio();
    let channels = usize::from(track.config.channels);
    let mut decoder = media::audio_decoder(track.config)?;
    let mut decoded = Decoded {
        track,
        samples: Vec::new(),
        silent: 0,
        end: Ok(()),
    };
    loop {
        let packet = match demuxer.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(error) => {
                decoded.end = Err(error);
                break;
            }
        };
        if let Err(error) = decoder.send(&packet) {
            decoded.end = Err(error);
            break;
        }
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
