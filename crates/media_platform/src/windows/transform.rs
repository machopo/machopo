//! A decoder, by the interface of all that Media Foundation makes one stream of another
//! with (`IMFTransform`).

use std::mem::ManuallyDrop;
use std::ptr::null_mut;

use windows::Win32::Media::MediaFoundation::{
    IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_SUBTYPE, MFSampleExtension_Discontinuity,
    MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_TYPE,
    MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
};
use windows::core::GUID;

use super::library::library;

/// How many forms it is asked for that it can make: they are fewer.
const MOST_TYPES: u32 = 64;

/// How often what comes out may turn out to be of another form before any does.
const MOST_CHANGES: usize = 4;

/// What a decoder is to make.
pub(super) trait Output {
    /// What is known of it before any comes.
    type Shape: Copy;

    /// Where it goes.
    type Room;

    /// `MF_MT_SUBTYPE`'s.
    const SUBTYPE: GUID;

    /// What it is, as `kind` says. None if that isn't what is known here.
    fn shape(&self, kind: &IMFMediaType) -> Option<Self::Shape>;

    /// Where the next one goes, for which the decoder asks for so many bytes, or for none if
    /// it has room of its own. None if it can't be that.
    fn room(&self, asks_for: Option<u32>) -> Option<Self::Room>;
}

/// Where a decoder writes to.
pub(super) struct Room {
    pub(super) sample: IMFSample,
    pub(super) buffer: IMFMediaBuffer,
    /// How many bytes, all of which are always written to: 0s at first.
    pub(super) len: u32,
}

// SAFETY: a sample and its buffer are C++ objects that have nothing of the thread that they
// were made on, and may be used on one thread after another (W3). Whoever has the `Room` is
// the only one with them, once the call has returned that it was given to.
unsafe impl Send for Room {}

impl Room {
    pub(super) fn new(len: u32) -> Option<Self> {
        let (sample, buffer) = library()?.sample(len)?;
        locked(&buffer, |start, most| {
            let len = usize::try_from(len).ok().filter(|_| len <= most)?;
            // SAFETY: until it is unlocked, `most` bytes from there on are the buffer's (W4),
            // and only we have it.
            unsafe { start.write_bytes(0, len) };
            Some(())
        })?;
        Some(Self {
            sample,
            buffer,
            len,
        })
    }
}

/// What `call` makes of the bytes of `buffer`: where they start, and how many there are.
fn locked<T>(buffer: &IMFMediaBuffer, call: impl FnOnce(*mut u8, u32) -> Option<T>) -> Option<T> {
    let (mut start, mut most) = (null_mut(), 0);
    // SAFETY: the two are ours to write to. It is unlocked below.
    unsafe { buffer.Lock(&mut start, Some(&mut most), None) }.ok()?;
    let made = call(start, most);
    // SAFETY: it is locked, and nothing of it is used from here on.
    unsafe { buffer.Unlock() }.ok()?;
    made
}

/// Has `bytes` in `buffer`, which has room for them, and nothing else.
pub(super) fn fill(buffer: &IMFMediaBuffer, bytes: &[u8]) -> Option<()> {
    let len = u32::try_from(bytes.len()).ok()?;
    locked(buffer, |start, most| {
        (len <= most).then(|| {
            // SAFETY: until it is unlocked, `most` bytes from there on are the buffer's (W4),
            // which `bytes` isn't of, and only we have it.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), start, bytes.len()) };
        })
    })?;
    // SAFETY: it only sets a number, which is no more than there is room for.
    unsafe { buffer.SetCurrentLength(len) }.ok()
}

/// One of the system's, that knows what it decodes, and into what.
pub(super) struct Transform<O: Output> {
    pub(super) transform: IMFTransform,
    pub(super) output: O,
    pub(super) shape: O::Shape,
    /// Where the next of what it makes goes, and the last one is until then.
    pub(super) room: O::Room,
    /// The next packet doesn't go on from one before it.
    is_first: bool,
}

// SAFETY: a decoder of the system's is a C++ object that has nothing of the thread it was
// made on, and may be used on one thread after another (W3). Nothing here hands it out, and
// each call to it takes `&mut` of what has it. What is told of its `output` may be moved too.
unsafe impl<O: Output + Send> Send for Transform<O>
where
    O::Shape: Send,
    O::Room: Send,
{
}

/// What a decoder comes to that is to make the next.
enum Made {
    /// It is where it was to go. One of the decoder's own, if that has room for it.
    Next(Option<IMFSample>),
    /// It takes another packet.
    Nothing,
    /// Only as it decodes does it know what it makes, which is another now.
    OtherShape,
}

/// Has it make what is wanted, and says what that is.
fn set_output<O: Output>(transform: &IMFTransform, output: &O) -> Option<O::Shape> {
    for index in 0..MOST_TYPES {
        // SAFETY: it makes one that is ours, or says that there is none that far.
        let kind = unsafe { transform.GetOutputAvailableType(0, index) }.ok()?;
        // SAFETY: it only reads, and what it reads is copied.
        if unsafe { kind.GetGUID(&MF_MT_SUBTYPE) }.ok()? == O::SUBTYPE {
            // SAFETY: the type is one that it has just offered.
            unsafe { transform.SetOutputType(0, &kind, 0) }.ok()?;
            return output.shape(&kind);
        }
    }
    None
}

/// How many bytes it asks for to write the next to: none if it has room of its own.
fn asks_for(transform: &IMFTransform) -> Option<Option<u32>> {
    // SAFETY: it only says something.
    let info = unsafe { transform.GetOutputStreamInfo(0) }.ok()?;
    let own = u32::try_from(MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0).ok()?;
    Some((info.dwFlags & own == 0).then_some(info.cbSize))
}

/// Where it writes to next.
fn room<O: Output>(transform: &IMFTransform, output: &O) -> Option<O::Room> {
    output.room(asks_for(transform)?)
}

impl<O: Output> Transform<O> {
    /// One that makes `output` of what `input` says.
    pub(super) fn open(transform: IMFTransform, input: &IMFMediaType, output: O) -> Option<Self> {
        // SAFETY: both are alive; the type is copied, or kept by a reference of its own.
        unsafe { transform.SetInputType(0, input, 0) }.ok()?;
        let shape = set_output(&transform, &output)?;
        let this = Self {
            room: room(&transform, &output)?,
            transform,
            output,
            shape,
            is_first: true,
        };
        this.tell(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING)?;
        this.tell(MFT_MESSAGE_NOTIFY_START_OF_STREAM)?;
        Some(this)
    }

    fn tell(&self, message: MFT_MESSAGE_TYPE) -> Option<()> {
        // SAFETY: none of the messages that are used here has anything with it.
        unsafe { self.transform.ProcessMessage(message, 0) }.ok()
    }

    /// Whether it took `packet`. What it makes of it has `time`, if there is any.
    pub(super) fn send(&mut self, packet: &[u8], time: Option<i64>) -> bool {
        let is_first = self.is_first;
        let sample = || {
            let len = u32::try_from(packet.len()).ok()?;
            let (sample, buffer) = library()?.sample(len)?;
            fill(&buffer, packet)?;
            if is_first {
                // SAFETY: it only sets a value.
                unsafe { sample.SetUINT32(&MFSampleExtension_Discontinuity, 1) }.ok()?;
            }
            if let Some(time) = time {
                // SAFETY: the same.
                unsafe { sample.SetSampleTime(time) }.ok()?;
            }
            Some(sample)
        };
        let Some(sample) = sample() else {
            return false;
        };
        // SAFETY: both are alive. It only reads the sample, as far as that says that it goes
        // (W6), and keeps a reference of its own to it, which we don't touch after this (W2).
        let took = unsafe { self.transform.ProcessInput(0, &sample, 0) }.is_ok();
        self.is_first &= !took;
        took
    }

    /// Has it make the next: in `sample`, or in one of its own if there is none. None if
    /// something is wrong.
    ///
    /// # Safety
    ///
    /// Nobody else has the `sample` or its buffer, or has that locked.
    unsafe fn make_next(&mut self, sample: Option<IMFSample>) -> Option<Made> {
        let mut output = [MFT_OUTPUT_DATA_BUFFER {
            pSample: ManuallyDrop::new(sample),
            ..Default::default()
        }];
        let mut status = 0;
        // SAFETY: it writes to the sample's buffer, if there is one, as the caller says, no
        // more than there is room for (W5), and to `output` and `status`, which are ours. It
        // keeps nothing of them.
        let result = unsafe { self.transform.ProcessOutput(0, &mut output, &mut status) };
        let [output] = output;
        // The reference that it was given is still ours, or the one that it has put there,
        // and so are the events that it may have made.
        let sample = ManuallyDrop::into_inner(output.pSample);
        drop(ManuallyDrop::into_inner(output.pEvents));
        match result {
            Ok(()) => Some(Made::Next(sample)),
            Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Some(Made::Nothing),
            Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                self.shape = set_output(&self.transform, &self.output)?;
                self.room = room(&self.transform, &self.output)?;
                Some(Made::OtherShape)
            }
            Err(_) => None,
        }
    }

    /// Nothing follows what it was sent: it gives all that it has left. None if it can't. It
    /// takes no packet until a [`reset`](Self::reset).
    pub(super) fn finish(&mut self) -> Option<()> {
        self.tell(MFT_MESSAGE_NOTIFY_END_OF_STREAM)?;
        self.tell(MFT_MESSAGE_COMMAND_DRAIN)
    }

    /// It forgets all that it was sent.
    pub(super) fn flush(&mut self) {
        // If it can't, it still is what it was, which only shows in what it makes.
        let _ = self.tell(MFT_MESSAGE_COMMAND_FLUSH);
        self.is_first = true;
    }

    /// The next packet is from elsewhere.
    pub(super) fn reset(&mut self) {
        self.flush();
        let _ = self.tell(MFT_MESSAGE_NOTIFY_START_OF_STREAM);
    }
}

/// One that writes where it is told to.
impl<O: Output<Room = Room>> Transform<O> {
    /// Has the next that it makes in its room. Whether there was more; none if something is
    /// wrong.
    pub(super) fn receive(&mut self) -> Option<bool> {
        for _ in 0..MOST_CHANGES {
            // What a buffer already has is left there, and there is no room but after it.
            // SAFETY: it only sets a number, which is no more than there is room for.
            unsafe { self.room.buffer.SetCurrentLength(0) }.ok()?;
            let sample = self.room.sample.clone();
            // SAFETY: only the room has them, and only we have that.
            match unsafe { self.make_next(Some(sample)) }? {
                Made::Next(_) => return Some(true),
                Made::Nothing => return Some(false),
                Made::OtherShape => {}
            }
        }
        None
    }

    /// The room with what came last. The next goes to another.
    pub(super) fn take_room(&mut self) -> Option<Room> {
        let next = room(&self.transform, &self.output)?;
        Some(std::mem::replace(&mut self.room, next))
    }
}

/// One that has room of its own.
impl<O: Output<Room = ()>> Transform<O> {
    /// The next that it makes, or that there is none without another packet. None if
    /// something is wrong, or it wants to be given room after all.
    pub(super) fn receive_its_own(&mut self) -> Option<Option<IMFSample>> {
        for _ in 0..MOST_CHANGES {
            if asks_for(&self.transform)?.is_some() {
                return None;
            }
            // SAFETY: there is none.
            match unsafe { self.make_next(None) }? {
                Made::Next(sample) => return sample.map(Some),
                Made::Nothing => return Some(None),
                Made::OtherShape => {}
            }
        }
        None
    }
}
