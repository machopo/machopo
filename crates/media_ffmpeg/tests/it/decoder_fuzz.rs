//! What the fuzzers run on a decoder (`fuzz/fuzz_targets/` include this
//! file): any extradata and any packets, with whatever its user may do in
//! between. Nothing crashes or goes on forever, what is given out is within
//! the limits and can all be read, and a picture given out stays as it was,
//! but for the bug of FFmpeg's that `soundness.md` tells of.
//!
//! An input is a `.packets` file (`tests/samples/README.md`), so that the
//! clips are what the fuzzers start from, with the bytes that are zero in
//! those telling what else to do (`Input`). The tests here replay
//! `fuzz/regressions/`.

use std::collections::VecDeque;

use media_ffmpeg::{
    AudioCodec, AudioDecoder, AudioFrame, Error, VideoCodec, VideoDecoder, VideoFrame, VideoLimits,
};

/// Room for the clips and little more: a large picture only takes longer.
const LIMITS: VideoLimits = VideoLimits {
    max_side: 512,
    max_pixels: 512 * 256,
};
const MAX_PACKETS: usize = 64;
/// A user keeps some pictures while the decoder goes on.
const KEPT: usize = 6;
/// More than any packet has: past it `receive` never says there is no more.
const MANY: usize = 1 << 16;

/// What came of an input.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    pub frames: usize,
    pub errors: usize,
}

struct Input<'a> {
    threads: u32,
    extradata: &'a [u8],
    rest: &'a [u8],
}

struct Step<'a> {
    packet: &'a [u8],
    /// Before the packet: `flush`, as a seek does.
    flush: bool,
    /// Before the packet: `finish`, after which it isn't taken.
    finish: bool,
    /// Before the packet: let go of the pictures kept.
    let_go: bool,
    /// After the packet: leave what came of it in the decoder.
    leave: bool,
}

impl<'a> Input<'a> {
    fn new(mut data: &'a [u8]) -> Self {
        let codec = number(&mut data).unwrap_or(0);
        let _rate_and_channels = (number(&mut data), number(&mut data));
        let extradata = number(&mut data).unwrap_or(0);
        // How many packets there are is seen from what is left.
        let _count = number(&mut data);
        Self {
            threads: 1 + (codec >> 8) % 4,
            extradata: take(&mut data, extradata & 0xffff),
            rest: data,
        }
    }
}

impl<'a> Iterator for Input<'a> {
    type Item = Step<'a>;

    fn next(&mut self) -> Option<Step<'a>> {
        let word = number(&mut self.rest)?;
        let bit = |at: u32| word & (1 << at) != 0;
        Some(Step {
            packet: take(&mut self.rest, word & 0xffff),
            flush: bit(16),
            finish: bit(17),
            let_go: bit(18),
            leave: bit(19),
        })
    }
}

fn number(data: &mut &[u8]) -> Option<u32> {
    let (number, rest) = data.split_first_chunk()?;
    *data = rest;
    Some(u32::from_le_bytes(*number))
}

/// As much of `len` bytes as there is.
fn take<'a>(data: &mut &'a [u8], len: u32) -> &'a [u8] {
    let (taken, rest) = data.split_at(data.len().min(len as usize));
    *data = rest;
    taken
}

/// What the two decoders have in common.
trait Decoder {
    type Frame: Frame;
    fn send(&mut self, packet: &[u8], timestamp: i64) -> Result<(), Error>;
    fn receive(&mut self) -> Result<Option<Self::Frame>, Error>;
    fn finish(&mut self);
    fn flush(&mut self);
}

macro_rules! decoder {
    ($decoder:ty, $frame:ty) => {
        impl Decoder for $decoder {
            type Frame = $frame;
            fn send(&mut self, packet: &[u8], timestamp: i64) -> Result<(), Error> {
                self.send(packet, timestamp)
            }
            fn receive(&mut self) -> Result<Option<$frame>, Error> {
                self.receive()
            }
            fn finish(&mut self) {
                self.finish();
            }
            fn flush(&mut self) {
                self.flush();
            }
        }
    };
}
decoder!(VideoDecoder, VideoFrame);
decoder!(AudioDecoder, AudioFrame);

trait Frame {
    /// All there is in it, which is as much as it says.
    fn read(&self) -> Vec<u8>;
    /// Whether it is still what it `was`; with `fields`, but for every other
    /// row, those of the other field of an H.264 picture.
    fn stayed(&self, was: &[u8], fields: bool) -> bool;
}

impl Frame for VideoFrame {
    fn read(&self) -> Vec<u8> {
        let (width, height) = (self.width(), self.height());
        assert!(width.max(height) <= LIMITS.max_side && width * height <= LIMITS.max_pixels);
        let mut all = Vec::new();
        for (plane, by) in [(self.y(), 1), (self.u(), 2), (self.v(), 2)] {
            assert_eq!(plane.width(), width.div_ceil(by) as usize);
            assert_eq!(plane.height(), height.div_ceil(by) as usize);
            assert!(plane.row(plane.height()).is_none());
            for at in 0..plane.height() {
                all.extend_from_slice(plane.row(at).expect("a row"));
            }
        }
        all
    }

    fn stayed(&self, mut was: &[u8], fields: bool) -> bool {
        [self.y(), self.u(), self.v()].into_iter().all(|plane| {
            // By plane: cropping may leave the same field on the even rows of
            // one and the odd rows of another.
            let mut changed = [false; 2];
            for (at, row) in plane.rows().enumerate() {
                changed[at % 2] |= was.split_off(..row.len()) != Some(row);
            }
            changed == [false; 2] || (fields && changed != [true; 2])
        })
    }
}

impl Frame for AudioFrame {
    fn read(&self) -> Vec<u8> {
        assert!(self.channels() > 0 && self.sample_rate() > 0);
        assert!(self.samples(self.channels()).is_none());
        let mut all = Vec::new();
        for channel in 0..self.channels() {
            let samples = self.samples(channel).expect("a channel");
            assert_eq!(samples.len(), self.len());
            all.extend(samples.iter().flat_map(|sample| sample.to_ne_bytes()));
        }
        all
    }

    fn stayed(&self, was: &[u8], _fields: bool) -> bool {
        self.read() == was
    }
}

/// The frames a user holds, each with what was in it when it came.
struct Kept<F> {
    frames: VecDeque<(Vec<u8>, F)>,
    fields: bool,
}

impl<F: Frame> Kept<F> {
    fn keep(&mut self, frame: F) {
        self.frames.push_back((frame.read(), frame));
        self.let_go(KEPT);
    }

    /// Down to the newest `left`.
    fn let_go(&mut self, left: usize) {
        while self.frames.len() > left {
            let (was, frame) = self.frames.pop_front().expect("one more");
            assert!(frame.stayed(&was, self.fields), "a frame given out changed");
        }
    }
}

fn run<D: Decoder>(mut decoder: D, input: Input<'_>, fields: bool) -> Outcome {
    let mut outcome = Outcome::default();
    let mut kept = Kept {
        frames: VecDeque::new(),
        fields,
    };
    let receive = |decoder: &mut D, outcome: &mut Outcome, kept: &mut Kept<D::Frame>| {
        for _ in 0..MANY {
            match decoder.receive() {
                Ok(Some(frame)) => {
                    outcome.frames += 1;
                    kept.keep(frame);
                }
                Ok(None) => return,
                Err(_) => outcome.errors += 1,
            }
        }
        panic!("it never says there is no more");
    };
    for (at, step) in input.take(MAX_PACKETS).enumerate() {
        if step.flush {
            decoder.flush();
        }
        if step.finish {
            decoder.finish();
        }
        if step.let_go {
            kept.let_go(0);
        }
        if decoder.send(step.packet, at as i64).is_err() {
            outcome.errors += 1;
        }
        if !step.leave {
            receive(&mut decoder, &mut outcome, &mut kept);
        }
    }
    decoder.finish();
    receive(&mut decoder, &mut outcome, &mut kept);
    // They outlive it.
    drop(decoder);
    kept.let_go(0);
    outcome
}

pub fn video(codec: VideoCodec, data: &[u8]) -> Outcome {
    let input = Input::new(data);
    match VideoDecoder::new(codec, input.extradata, LIMITS, input.threads) {
        Ok(decoder) => run(decoder, input, codec == VideoCodec::H264),
        Err(_) => Outcome {
            frames: 0,
            errors: 1,
        },
    }
}

pub fn audio(codec: AudioCodec, data: &[u8]) -> Outcome {
    let input = Input::new(data);
    match AudioDecoder::new(codec, input.extradata) {
        Ok(decoder) => run(decoder, input, false),
        Err(_) => Outcome {
            frames: 0,
            errors: 1,
        },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::RecvTimeoutError;

    use super::*;
    use crate::clip::Clip;

    fn sample(name: &str) -> Vec<u8> {
        let samples = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/samples");
        std::fs::read(format!("{samples}/{name}.packets")).unwrap()
    }

    /// The word before packet `at` of a clip.
    fn word(clip: &[u8], at: usize) -> usize {
        let packets = Clip::parse(clip);
        let before = packets.packets[..at].iter().map(|packet| 4 + packet.len());
        20 + packets.extradata.len() + before.sum::<usize>()
    }

    #[test]
    fn the_clips_are_inputs() {
        let frames = |frames| Outcome { frames, errors: 0 };
        for name in ["h264", "h264_cropped", "h264_interlaced"] {
            let clip = sample(name);
            let count = Clip::parse(&clip).packets.len();
            assert_eq!(video(VideoCodec::H264, &clip), frames(count), "{name}");
        }
        assert_eq!(video(VideoCodec::Vp9, &sample("vp9")), frames(24));
        for name in ["aac", "he_aac"] {
            let outcome = audio(AudioCodec::Aac, &sample(name));
            assert!(outcome.frames > 10 && outcome.errors == 0, "{outcome:?}");
        }
        assert_eq!(audio(AudioCodec::Opus, &sample("opus")), frames(21));
    }

    #[test]
    fn an_input_says_what_its_user_does() {
        let clip = sample("vp9");
        let with = |bit: u32, packets: std::ops::Range<usize>| {
            let mut input = clip.clone();
            for at in packets {
                input[word(&clip, at) + 2] = 1 << (bit - 16);
            }
            video(VideoCodec::Vp9, &input)
        };
        // Until the next key picture there is nothing to show.
        let flushed = with(16, 8..9);
        assert!(flushed.frames < 24, "{flushed:?}");
        // What comes after the end isn't taken.
        assert_eq!(
            with(17, 8..9),
            Outcome {
                frames: 8,
                errors: 16
            }
        );
        assert_eq!(with(18, 8..9).frames, 24);
        // It holds a picture and a packet, and no packet more.
        assert_eq!(with(19, 8..10).errors, 1);
        let mut threaded = clip.clone();
        threaded[1] = 3;
        assert_eq!(Input::new(&threaded).threads, 4);
        assert_eq!(video(VideoCodec::Vp9, &threaded).frames, 24);
    }

    #[test]
    fn half_an_input_is_one() {
        let clip = sample("h264");
        for len in 0..200 {
            video(VideoCodec::H264, &clip[..len]);
        }
    }

    struct Still(Vec<u8>);

    impl Frame for std::rc::Rc<std::cell::RefCell<Still>> {
        fn read(&self) -> Vec<u8> {
            self.borrow().0.clone()
        }
        fn stayed(&self, was: &[u8], _fields: bool) -> bool {
            self.borrow().0 == was
        }
    }

    #[test]
    #[should_panic = "a frame given out changed"]
    fn a_frame_that_changes_is_found() {
        let frame = std::rc::Rc::new(std::cell::RefCell::new(Still(vec![1])));
        let mut kept = Kept {
            frames: VecDeque::new(),
            fields: false,
        };
        kept.keep(frame.clone());
        frame.borrow_mut().0[0] = 2;
        kept.let_go(0);
    }

    type Run = fn(&[u8]) -> Outcome;

    /// Runs the inputs in `folder`, and says how many there were. Each one's
    /// name is said first: it is the last thing said when it crashes.
    fn replay(folder: &std::path::Path, run: Run) -> usize {
        let mut inputs: Vec<_> = std::fs::read_dir(folder)
            .unwrap_or_else(|error| panic!("{}: {error}", folder.display()))
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_none_or(|extension| extension != "md"))
            .collect();
        inputs.sort();
        let count = inputs.len();
        let (done, each_done) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            for path in inputs {
                eprintln!("{}", path.display());
                run(&std::fs::read(&path).unwrap());
                done.send(()).unwrap();
            }
        });
        // A decoder whose threads wait for each other never comes back.
        let each = std::time::Duration::from_mins(1);
        let why = loop {
            if let Err(why) = each_done.recv_timeout(each) {
                break why;
            }
        };
        assert_eq!(why, RecvTimeoutError::Disconnected, "it hangs");
        if let Err(panic) = worker.join() {
            std::panic::resume_unwind(panic);
        }
        count
    }

    const TARGETS: [(&str, Run); 4] = [
        ("h264", |input| video(VideoCodec::H264, input)),
        ("vp9", |input| video(VideoCodec::Vp9, input)),
        ("aac", |input| audio(AudioCodec::Aac, input)),
        ("opus", |input| audio(AudioCodec::Opus, input)),
    ];

    #[test]
    fn regressions_run() {
        let regressions = concat!(env!("CARGO_MANIFEST_DIR"), "/fuzz/regressions");
        for (target, run) in TARGETS {
            replay(&std::path::Path::new(regressions).join(target), run);
        }
    }

    /// The bug of FFmpeg's we live with is an input that passes, and only as
    /// the pictures are of fields.
    #[test]
    #[should_panic = "a frame given out changed"]
    fn a_field_drawn_later_is_seen() {
        let input = include_bytes!("../../fuzz/regressions/h264/a_field_given_out_alone.bin");
        assert_eq!(video(VideoCodec::H264, input).frames, 3);
        let input = Input::new(input);
        let decoder = VideoDecoder::new(VideoCodec::H264, input.extradata, LIMITS, 1).unwrap();
        run(decoder, input, false);
    }

    /// The fuzzers run an FFmpeg with checks and without assembly: what they
    /// found their way with runs here on the one machopo links
    /// (`scripts/test.py media_ffmpeg fuzz` says where it is).
    #[test]
    fn the_fuzzers_corpora_run() {
        let Some(folder) = std::env::var_os("MEDIA_FFMPEG_CORPORA") else {
            return;
        };
        for (target, run) in TARGETS {
            let corpus = std::path::Path::new(&folder).join(target).join("corpus");
            let inputs = replay(&corpus, run);
            assert!(inputs > 0, "{} is empty", corpus.display());
        }
    }
}
