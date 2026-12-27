//! The decoder of H.264.

use std::ptr::{NonNull, null_mut};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVDecNumWorkerThreads, CODECAPI_AVDecVideoAcceleration_H264,
    CODECAPI_AVLowLatencyMode, IMFMediaType, IMFTransform, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MFMediaType_Video, MFVideoFormat_H264,
    MFVideoFormat_I420, MFVideoInterlace_MixedInterlaceOrProgressive,
};
use windows::core::GUID;

use super::library::library;
use super::transform::{Output, Room, Transform};
use crate::Error;

/// How large a picture is, in pixels: whole blocks of 16 by 16.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Shape {
    pub(super) width: u32,
    pub(super) height: u32,
}

impl Shape {
    /// Of the pictures that `kind` says.
    pub(super) fn of(kind: &IMFMediaType) -> Option<Self> {
        // SAFETY: it only reads, and what it reads is copied.
        let size = unsafe { kind.GetUINT64(&MF_MT_FRAME_SIZE) }.ok()?;
        Some(Self {
            width: u32::try_from(size >> 32).ok()?,
            height: u32::try_from(size & u64::from(u32::MAX)).ok()?,
        })
    }

    /// How many bytes a picture has, and how many of them are Y's, which are first. Those
    /// of U and then of V follow, one for each two by two of the pixels, nothing between
    /// them. None if it isn't of whole blocks.
    fn bytes(self) -> Option<(u32, u32)> {
        let Self { width, height } = self;
        let is_whole = |side: u32| side > 0 && side.is_multiple_of(16);
        if !is_whole(width) || !is_whole(height) {
            return None;
        }
        let y = width.checked_mul(height)?;
        Some((y.checked_add(y / 2)?, y))
    }
}

/// Pictures of no more than so many bytes.
struct Pictures {
    rooms: Arc<Rooms>,
    most_bytes: u32,
}

/// Those that pictures were in which nobody has any more (Chromium's
/// `media::FrameBufferPool`): it takes the system longer to find as much memory again.
#[derive(Default)]
struct Rooms(Mutex<Vec<Room>>);

impl Rooms {
    /// One for `len` bytes.
    fn take(&self, len: u32) -> Option<Room> {
        let mut free = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Those for pictures of another size aren't of use any more.
        free.retain(|room| room.len == len);
        let room = free.pop();
        drop(free);
        room.or_else(|| Room::new(len))
    }

    fn give_back(&self, room: Room) {
        let mut free = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        free.push(room);
    }
}

impl Output for Pictures {
    type Shape = Shape;
    type Room = Room;

    const SUBTYPE: GUID = MFVideoFormat_I420;

    fn shape(&self, kind: &IMFMediaType) -> Option<Shape> {
        let shape = Shape::of(kind)?;
        // SAFETY: it only reads, and what it reads is copied.
        let stride = unsafe { kind.GetUINT32(&MF_MT_DEFAULT_STRIDE) }.ok();
        // Nothing is known of rows with something between them.
        stride
            .is_none_or(|stride| stride == shape.width)
            .then_some(shape)
    }

    fn room(&self, asks_for: Option<u32>) -> Option<Room> {
        let len = asks_for?;
        (len <= self.most_bytes).then(|| self.rooms.take(len))?
    }
}

/// Decodes a video of H.264, 8 bits of 4:2:0 or without colors, on the CPU. It may be moved
/// between threads.
///
/// It gives no picture of those that are less than 48 pixels across or 32 down, and says
/// nothing of that.
pub struct H264Decoder {
    transform: Transform<Pictures>,
}

/// A picture. It may be kept for as long as it takes, on any thread, and after its decoder
/// is gone.
pub struct VideoFrame {
    time: i64,
    shape: Shape,
    /// Its bytes: so many, of which so many are Y's.
    start: NonNull<u8>,
    len: usize,
    y_len: usize,
    /// What has them, locked for as long as this is there. Always there till then.
    room: Option<Room>,
    /// Where that goes then, if the decoder is still there.
    rooms: Weak<Rooms>,
}

// SAFETY: it only reads memory that nobody writes to while it is there, and belongs to no
// thread. What it drops may be dropped, and unlocked, on any (W3).
unsafe impl Send for VideoFrame {}
// SAFETY: as above; `&VideoFrame` calls nothing of the system's.
unsafe impl Sync for VideoFrame {}

/// What a decoder is told of a video.
pub(super) fn input_type(width: u32, height: u32) -> Option<IMFMediaType> {
    let kind = library()?.media_type()?;
    let mixed = u32::try_from(MFVideoInterlace_MixedInterlaceOrProgressive.0).ok()?;
    let size = u64::from(width) << 32 | u64::from(height);
    // SAFETY: it only copies what it is given, during the calls.
    let set = || unsafe {
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        kind.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        kind.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        kind.SetUINT32(&MF_MT_INTERLACE_MODE, mixed)
    };
    set().ok()?;
    Some(kind)
}

/// Has `decoder` be one on the CPU, of `threads`, that holds back no picture that needn't
/// wait for another.
fn set_up(decoder: &IMFTransform, threads: u32) -> Option<()> {
    // SAFETY: it only sets values, of attributes that are the decoder's for that.
    let set = || unsafe {
        let attributes = decoder.GetAttributes()?;
        attributes.SetUINT32(&CODECAPI_AVDecVideoAcceleration_H264, 0)?;
        attributes.SetUINT32(&CODECAPI_AVLowLatencyMode, 1)?;
        attributes.SetUINT32(&CODECAPI_AVDecNumWorkerThreads, threads)
    };
    set().ok()
}

impl H264Decoder {
    /// One for pictures of `size`, across and down, that has decoded nothing. They may turn
    /// out to be of another, but not of more than `most_pixels`, all that is coded.
    /// `threads` is how many decode them.
    pub fn new((width, height): (u32, u32), most_pixels: u32, threads: u32) -> Result<Self, Error> {
        let open = || {
            let decoder = library()?.h264_decoder()?;
            set_up(&decoder, threads)?;
            let pictures = Pictures {
                rooms: Arc::default(),
                // It asks for more room than it needs.
                most_bytes: most_pixels.checked_mul(2)?,
            };
            let input = input_type(width, height)?;
            Transform::open(decoder, &input, pictures)
        };
        let transform = open().ok_or(Error::NotSupported)?;
        Ok(Self { transform })
    }

    /// Takes the next packet: a picture, whose units have the marks of annex B before them.
    /// `time` comes back with it, and is any number.
    ///
    /// It takes none while it has pictures to give: [`receive`](Self::receive) is to give
    /// none first. [`Error::InvalidData`] if it does and it still doesn't take it.
    pub fn send(&mut self, packet: &[u8], time: i64) -> Result<(), Error> {
        let took = !packet.is_empty() && self.transform.send(packet, Some(time));
        took.then_some(()).ok_or(Error::InvalidData)
    }

    /// The next picture, in the order that they are shown in. None if it takes another
    /// packet to give one.
    pub fn receive(&mut self) -> Result<Option<VideoFrame>, Error> {
        if !self.transform.receive().ok_or(Error::InvalidData)? {
            return Ok(None);
        }
        let shape = self.transform.shape;
        let rooms = Arc::downgrade(&self.transform.output.rooms);
        let room = self.transform.take_room().ok_or(Error::InvalidData)?;
        let frame = VideoFrame::new(room, shape, rooms).ok_or(Error::InvalidData)?;
        Ok(Some(frame))
    }

    /// There are no more packets: [`receive`](Self::receive) gives the pictures that it has
    /// left. It takes no packet until a [`reset`](Self::reset).
    pub fn finish(&mut self) -> Result<(), Error> {
        self.transform.finish().ok_or(Error::InvalidData)
    }

    /// What it was sent is forgotten: the next packet is from elsewhere, and is to have the
    /// sets of parameters.
    pub fn reset(&mut self) {
        self.transform.reset();
    }
}

impl VideoFrame {
    /// The one of that `shape` that was written to `room`. None if it isn't all there.
    fn new(room: Room, shape: Shape, rooms: Weak<Rooms>) -> Option<Self> {
        let (all, y) = shape.bytes()?;
        // SAFETY: it only says something.
        let time = unsafe { room.sample.GetSampleTime() }.ok()?;
        let (mut start, mut len) = (null_mut(), 0);
        // SAFETY: the two are ours to write to. It is unlocked as the frame is dropped, or
        // else below.
        unsafe { room.buffer.Lock(&mut start, None, Some(&mut len)) }.ok()?;
        let mut frame = Self {
            time,
            shape,
            start: NonNull::dangling(),
            len: 0,
            y_len: 0,
            room: Some(room),
            rooms,
        };
        let is_there = frame.room.as_ref().is_some_and(|room| all <= room.len) && all <= len;
        if !is_there {
            return None;
        }
        frame.start = NonNull::new(start)?;
        frame.len = usize::try_from(all).ok()?;
        frame.y_len = usize::try_from(y).ok()?;
        Some(frame)
    }

    /// Its packet's.
    pub fn time(&self) -> i64 {
        self.time
    }

    /// In pixels, with what the stream says to crop: a multiple of 16.
    pub fn width(&self) -> u32 {
        self.shape.width
    }

    pub fn height(&self) -> u32 {
        self.shape.height
    }

    /// Its Y, U and V, row by row: of each pixel, and of each two by two.
    pub fn planes(&self) -> [&[u8]; 3] {
        // SAFETY: `new` found so many bytes to be the buffer's, which is locked for as long as
        // `self` is there (W4). All were written to as it was made (`Room::new`), and nobody
        // writes to them: the decoder has another room by now (W5).
        let all = unsafe { std::slice::from_raw_parts(self.start.as_ptr(), self.len) };
        let (y, colors) = all.split_at(self.y_len);
        let (u, v) = colors.split_at(colors.len() / 2);
        [y, u, v]
    }
}

impl Drop for VideoFrame {
    fn drop(&mut self) {
        let Some(room) = self.room.take() else {
            return;
        };
        // SAFETY: `new` locked it, and nothing of it is used from here on.
        let is_unlocked = unsafe { room.buffer.Unlock() }.is_ok();
        if let Some(rooms) = self.rooms.upgrade()
            && is_unlocked
        {
            rooms.give_back(room);
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use media_base::h264::{ParameterSets, length_bytes, to_annex_b};

    use super::*;
    use crate::windows::transform::fill;

    const MARK: u8 = 0xc7;
    /// Of `h264_large`.
    const SIZE: Shape = Shape {
        width: 640,
        height: 368,
    };

    #[test]
    fn a_picture_is_of_whole_blocks() {
        let bytes = |width, height| Shape { width, height }.bytes();
        assert_eq!(bytes(48, 32), Some((2_304, 1_536)));
        for (width, height) in [(0, 32), (48, 0), (47, 32), (48, 40), (65_536, 65_536)] {
            assert_eq!(bytes(width, height), None, "{width} by {height}");
        }
    }

    /// Nobody is to read what isn't there.
    #[test]
    fn a_picture_that_isnt_all_there_is_none() {
        let shape = Shape {
            width: 48,
            height: 32,
        };
        let (all, _) = shape.bytes().unwrap();
        for (room, written, is_there) in [
            (all, all, true),
            (all + 16, all, true),
            (all, all - 1, false),
            (all, 0, false),
            (all - 1, all - 1, false),
        ] {
            let room = Room::new(room).unwrap();
            fill(&room.buffer, &vec![MARK; written as usize]).unwrap();
            // SAFETY: it only sets a value.
            unsafe { room.sample.SetSampleTime(7) }.unwrap();
            let frame = VideoFrame::new(room, shape, Weak::new());
            assert_eq!(frame.is_some(), is_there, "{written}");
            if let Some(frame) = frame {
                assert_eq!(frame.time(), 7);
                assert_eq!(frame.planes().map(<[u8]>::len), [1_536, 384, 384]);
            }
        }
    }

    /// The packets of `h264_large`, the first with what is known of them all.
    pub(in crate::windows) fn packets() -> Vec<Vec<u8>> {
        let mut clip =
            &include_bytes!("../../../media_ffmpeg/tests/samples/h264_large.packets")[12..];
        let mut take = |len: usize| clip.split_off(..len).unwrap();
        let mut number = || u32::from_le_bytes(take(4).try_into().unwrap()) as usize;
        let (len, count) = (number(), number());
        let record = take(len);
        let mut packets = Vec::new();
        for _ in 0..count {
            let len = u32::from_le_bytes(take(4).try_into().unwrap());
            packets.push(to_annex_b(take(len as usize), length_bytes(record)));
        }
        let sets = ParameterSets::of_record(record).unwrap();
        packets[0].splice(0..0, sets.to_annex_b());
        packets
    }

    fn open() -> Transform<Pictures> {
        let decoder = H264Decoder::new((SIZE.width, SIZE.height), 1 << 20, 3).unwrap();
        decoder.transform
    }

    /// All that there is room for in `room`, whatever is said of how much there is.
    fn all_of(room: &Room) -> Vec<u8> {
        let mut start = null_mut();
        // SAFETY: it is unlocked below; nobody else has the buffer, whose `len` bytes were all
        // written to.
        unsafe {
            room.buffer.Lock(&mut start, None, None).unwrap();
            let all = std::slice::from_raw_parts(start.cast_const(), room.len as usize).to_vec();
            room.buffer.Unlock().unwrap();
            all
        }
    }

    /// What `soundness.md` relies on: a decoder writes no more than a picture has, whatever
    /// the packets have.
    #[test]
    fn nothing_is_written_but_the_picture() {
        let packets = packets();
        let mut transform = open();
        let (picture, _) = SIZE.bytes().unwrap();
        let (mut came, mut random) = (0, 1_u32);
        for (at, packet) in packets.iter().cycle().take(20 * packets.len()).enumerate() {
            // Most with a byte or two that are others, but for the first ones.
            let mut packet = packet.clone();
            for _ in 0..if at % packets.len() == 0 { 0 } else { 2 } {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let at = (random >> 8) as usize % (2 * packet.len());
                if let Some(byte) = packet.get_mut(at) {
                    *byte = (random >> 24) as u8;
                }
            }
            transform.send(&packet, Some(0));
            loop {
                let marks = vec![MARK; transform.room.len as usize];
                fill(&transform.room.buffer, &marks).unwrap();
                let marked = transform.room.buffer.clone();
                match transform.receive() {
                    Some(true) => {}
                    Some(false) => break,
                    None => panic!("{at}"),
                }
                if transform.room.buffer != marked {
                    continue;
                }
                let shape = transform.shape;
                assert_eq!((shape.width, shape.height), (SIZE.width, SIZE.height));
                let all = all_of(&transform.room);
                let (written, rest) = all.split_at(picture as usize);
                assert!(written.iter().any(|byte| *byte != MARK), "{at}");
                assert!(rest.iter().all(|byte| *byte == MARK), "{at}");
                came += 1;
            }
        }
        assert!(came > 300, "{came}");
    }

    /// It looks at how much room there is.
    #[test]
    fn nothing_is_written_where_there_is_no_room() {
        let packets = packets();
        for less in [1, 640, 100_000] {
            let mut transform = open();
            let (picture, _) = SIZE.bytes().unwrap();
            assert!(transform.send(&packets[0], Some(0)));
            let len = picture - less;
            transform.room = Room::new(len).unwrap();
            fill(&transform.room.buffer, &vec![MARK; len as usize]).unwrap();
            let marked = transform.room.buffer.clone();
            let came = transform.receive();
            assert!(transform.room.buffer == marked);
            assert_ne!(came, Some(true), "{len}");
            assert!(
                all_of(&transform.room).iter().all(|byte| *byte == MARK),
                "{len}"
            );
        }
    }
}
