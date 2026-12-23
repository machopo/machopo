//! A video's way to Viz, for its player (Firefox's `ImageContainer`, whose
//! `ImageBridge` goes past the page's compositor the same way): the page
//! says where the video is ([`crate::VideoLayer`]), and its player, from
//! whatever thread it is on, which pictures come next in it and when each
//! is to be seen ([`VideoStream::set_frames`]). Viz shows them as their
//! times come, whatever the main and compositor threads are doing, and what
//! it says of them comes to the player past those two as well.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use base::AtomicSequenceNumber;
use ipc::TimeTicks;
use protocol::BoundedVec;
use protocol::viz::{
    CompositorFrameSinkMsg, MAX_VIDEO_FRAMES, MAX_VIDEO_STREAMS, Mailbox, VIDEO_TIME_BIAS,
    VideoFrame, VideoFramesShown, VideoStreamId,
};

use crate::{ClientSharedImage, SharedImages};

/// What a video's player hears of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoEvent {
    /// Its picture `image` is on the screen from about `at`. One it hears
    /// nothing of before it hears of a later one, no one saw. Told again of
    /// the same one if the video was off the screen meanwhile.
    Shown { image: Mailbox, at: TimeTicks },
    /// Whether the page has it on the screen now: some of it, in the last
    /// frame of the page's. It hasn't till this says so.
    Visible(bool),
    /// The GPU has none of the compositor's images any more
    /// (`CompositorMsg::ContextLost`): the player lets go of the ones it
    /// holds, makes the one the video is at again, and says what comes next
    /// again. The stream has let go of its own.
    ContextLost,
}

/// A video on a page of one compositor's. Dropped, the video shows nothing.
pub struct VideoStream(Arc<Stream>);

struct Stream {
    id: VideoStreamId,
    images: Arc<SharedImages>,
    on_event: Box<dyn Fn(VideoEvent) + Send + Sync>,
    pictures: Mutex<Pictures>,
}

/// A compositor's videos.
pub(crate) struct Videos {
    ids: AtomicSequenceNumber<u64>,
    open: Mutex<HashMap<VideoStreamId, Weak<Stream>>>,
}

impl Default for Videos {
    fn default() -> Self {
        Self {
            ids: AtomicSequenceNumber::<u64>::starting_at(1),
            open: Mutex::default(),
        }
    }
}

impl Videos {
    fn open(&self) -> MutexGuard<'_, HashMap<VideoStreamId, Weak<Stream>>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, id: VideoStreamId) -> Option<Arc<Stream>> {
        self.open().get(&id)?.upgrade()
    }
}

impl SharedImages {
    /// A new video, with no picture yet; none past the most a client of
    /// Viz's has. `on_event` is called on whatever thread hears of it (Viz's
    /// or the IO thread, or the compositor's), which others wait for: it
    /// only posts what it is told to the player's own.
    pub fn open_video(
        self: &Arc<Self>,
        on_event: impl Fn(VideoEvent) + Send + Sync + 'static,
    ) -> Option<VideoStream> {
        let mut open = self.videos.open();
        if open.len() >= MAX_VIDEO_STREAMS {
            return None;
        }
        let id = VideoStreamId(self.videos.ids.get_next());
        let stream = Arc::new(Stream {
            id,
            images: self.clone(),
            on_event: Box::new(on_event),
            pictures: Mutex::default(),
        });
        open.insert(id, Arc::downgrade(&stream));
        Some(VideoStream(stream))
    }

    /// What Viz says its videos show (`CompositorMsg::VideoFramesShown`),
    /// to each one's player.
    pub fn video_frames_shown(&self, shown: &VideoFramesShown) {
        for frame in shown.frames.iter() {
            // One gone since has no one to tell.
            if let Some(stream) = self.videos.get(frame.stream) {
                stream.shown(frame.image, shown.at);
            }
        }
    }

    /// Whether the page has the video `stream` on the screen has changed.
    pub(crate) fn video_visible(&self, stream: VideoStreamId, visible: bool) {
        if let Some(stream) = self.videos.get(stream) {
            (stream.on_event)(VideoEvent::Visible(visible));
        }
    }

    /// Viz has none of its images any more.
    pub(crate) fn videos_lost_context(&self) {
        let open: Vec<_> = self.videos.open().values().cloned().collect();
        for stream in open.iter().filter_map(Weak::upgrade) {
            let lost = std::mem::take(&mut *stream.pictures());
            drop(lost);
            (stream.on_event)(VideoEvent::ContextLost);
        }
    }
}

impl VideoStream {
    /// For the page's [`crate::VideoLayer`].
    pub fn id(&self) -> VideoStreamId {
        self.0.id
    }

    /// The pictures the video shows next, each made by the same
    /// [`SharedImages::create_video`], and when, in the order of their
    /// times, in place of those said before that it hasn't come to: again
    /// whenever there are more, or their times are others (the clock they
    /// follow was off, another speed, another place in the video).
    ///
    /// Till one of them comes the video keeps the picture it has. So with
    /// none it is paused, though it may still come to one or two of those
    /// said before, whose times are about now.
    ///
    /// The stream holds each for as long as Viz may show it, whether the
    /// caller does or not. Past [`MAX_VIDEO_FRAMES`] those that come last
    /// are left out, to be said again later.
    pub fn set_frames(&self, frames: &[(ClientSharedImage, TimeTicks)]) {
        let stream = &*self.0;
        debug_assert!(
            frames.iter().all(|(image, _)| image.is_of(&stream.images)),
            "a picture of another compositor's, which Viz has none of"
        );
        let frames = frames.get(..MAX_VIDEO_FRAMES).unwrap_or(frames);
        let mut pictures = stream.pictures();
        let let_go = pictures.set(frames, TimeTicks::now());
        let next = pictures.listed.iter().map(|(image, show_at)| VideoFrame {
            image: image.mailbox(),
            show_at: *show_at,
        });
        let frames = BoundedVec::try_new(next.collect())
            .expect("no more than a message takes, as cut above");
        // Said in the order they are kept in, whichever threads say it.
        stream.images.send(CompositorFrameSinkMsg::SetVideoFrames {
            stream: stream.id,
            frames,
        });
        drop(pictures);
        // Viz hears what takes their place before they go.
        drop(let_go);
    }
}

impl Drop for VideoStream {
    fn drop(&mut self) {
        let stream = &*self.0;
        // Taken before the message goes, and dropped after it.
        let pictures = std::mem::take(&mut *stream.pictures());
        let stream_id = stream.id;
        stream
            .images
            .send(CompositorFrameSinkMsg::RemoveVideo { stream: stream_id });
        // One that takes its room comes to Viz after it has gone.
        stream.images.videos.open().remove(&stream_id);
        drop(pictures);
    }
}

impl Stream {
    fn pictures(&self) -> MutexGuard<'_, Pictures> {
        self.pictures.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn shown(&self, image: Mailbox, at: TimeTicks) {
        let let_go = self.pictures().shown(image);
        drop(let_go);
        (self.on_event)(VideoEvent::Shown { image, at });
    }
}

/// The pictures of a video that Viz may still show, which are to be there:
/// one let go of while the video shows it leaves it blank.
#[derive(Default)]
struct Pictures {
    /// Those Viz was told of last, from the first it may be at.
    listed: Vec<(ClientSharedImage, TimeTicks)>,
    /// Those it was told of before, which it may be at still, or come to
    /// before it hears of `listed`: in that order, each once.
    before: Vec<ClientSharedImage>,
}

/// How many of `frames` have come, whichever way Viz takes their times to
/// be off: once it has heard of them, it is at the last of these at least.
fn come(frames: &[(ClientSharedImage, TimeTicks)], now: TimeTicks) -> usize {
    frames
        .iter()
        .take_while(|(_, show_at)| {
            show_at
                .checked_add(VIDEO_TIME_BIAS)
                .is_some_and(|come| come <= now)
        })
        .count()
}

impl Pictures {
    /// `next` are the ones Viz is told of from `now` on. Those it doesn't
    /// show once it has heard that.
    fn set(
        &mut self,
        next: &[(ClientSharedImage, TimeTicks)],
        now: TimeTicks,
    ) -> Vec<ClientSharedImage> {
        let mut let_go = Vec::new();
        let mut listed = std::mem::take(&mut self.listed);
        if let Some(passed) = come(&listed, now).checked_sub(1) {
            let_go.append(&mut self.before);
            let_go.extend(listed.drain(..passed).map(|(image, _)| image));
        }
        for (image, _) in listed {
            let has = |held: &ClientSharedImage| held.mailbox() == image.mailbox();
            if self.before.iter().any(has) {
                let_go.push(image);
            } else {
                self.before.push(image);
            }
        }
        let mut from = 0;
        if let Some(passed) = come(next, now).checked_sub(1) {
            let_go.append(&mut self.before);
            from = passed;
        }
        self.listed = next.get(from..).unwrap_or_default().to_vec();
        let_go
    }

    /// Viz shows `image`. Those it doesn't come back to.
    fn shown(&mut self, image: Mailbox) -> Vec<ClientSharedImage> {
        // It may not have heard of `listed` yet, which may have any of
        // those before again.
        if self.before.iter().any(|held| held.mailbox() == image) {
            return Vec::new();
        }
        let at = |(held, _): &(ClientSharedImage, TimeTicks)| held.mailbox() == image;
        let Some(index) = self.listed.iter().position(at) else {
            return Vec::new();
        };
        let mut let_go = std::mem::take(&mut self.before);
        let_go.extend(self.listed.drain(..index).map(|(image, _)| image));
        let_go
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gfx::Size;
    use protocol::viz::{ShownVideoFrame, YuvColorSpace, YuvMatrix, YuvRange};

    use super::*;
    use crate::VideoMemory;
    use crate::fake_gpu::FakeGpu;

    type Heard<T = VideoEvent> = Arc<Mutex<Vec<T>>>;

    fn heard(events: &Heard) -> Vec<VideoEvent> {
        std::mem::take(&mut *events.lock().unwrap())
    }

    /// A video, and what its player hears.
    fn open(gpu: &FakeGpu) -> (VideoStream, Heard) {
        let events = Heard::default();
        let to = events.clone();
        let stream = gpu
            .images
            .open_video(move |event| to.lock().unwrap().push(event))
            .expect("room for one more");
        (stream, events)
    }

    fn picture(gpu: &FakeGpu) -> ClientSharedImage {
        let color_space = YuvColorSpace {
            matrix: YuvMatrix::Bt709,
            range: YuvRange::Limited,
        };
        let sample = [[0_u8].as_slice()];
        let planes = [sample, sample, sample];
        gpu.images
            .create_video(&VideoMemory::new(), Size::new(1, 1), color_space, planes)
            .unwrap()
    }

    fn later(at: TimeTicks, millis: u64) -> TimeTicks {
        at.checked_add(Duration::from_millis(millis)).unwrap()
    }

    fn ago(millis: u64) -> TimeTicks {
        TimeTicks::now()
            .checked_sub(Duration::from_millis(millis))
            .unwrap()
    }

    /// `n` pictures no one but the test has.
    fn pictures<const N: usize>(gpu: &FakeGpu) -> [ClientSharedImage; N] {
        std::array::from_fn(|_| picture(gpu))
    }

    /// Which of `images`, of `gpu`'s, are there still.
    fn alive(gpu: &FakeGpu, images: &[Mailbox]) -> Vec<bool> {
        let gone = gpu.destroyed();
        images.iter().map(|image| !gone.contains(image)).collect()
    }

    /// Viz is told the pictures and their times, no more of them than it
    /// takes at once; and that the video is gone, before its pictures are.
    #[test]
    fn viz_is_told_what_a_video_shows_next_and_that_it_is_gone() {
        let gpu = FakeGpu::default();
        let (stream, _) = open(&gpu);
        let start = later(TimeTicks::now(), 60_000);
        let frames: Vec<_> = (0..40)
            .map(|at| (picture(&gpu), later(start, at)))
            .collect();
        let said: Vec<_> = frames
            .iter()
            .map(|(image, show_at)| VideoFrame {
                image: image.mailbox(),
                show_at: *show_at,
            })
            .collect();
        gpu.take_sent();
        stream.set_frames(&frames);
        stream.set_frames(&[]);
        let [
            CompositorFrameSinkMsg::SetVideoFrames {
                stream: of,
                frames: first,
            },
            CompositorFrameSinkMsg::SetVideoFrames { frames: second, .. },
        ] = &gpu.take_sent()[..]
        else {
            panic!("two messages");
        };
        assert_eq!(*of, stream.id());
        assert_eq!(first.as_slice(), &said[..MAX_VIDEO_FRAMES]);
        assert!(second.is_empty());

        let id = stream.id();
        drop(frames);
        gpu.take_sent();
        drop(stream);
        let sent = gpu.take_sent();
        assert!(
            matches!(sent[0], CompositorFrameSinkMsg::RemoveVideo { stream } if stream == id),
            "{sent:?}"
        );
        let destroyed = |msg: &CompositorFrameSinkMsg| {
            matches!(msg, CompositorFrameSinkMsg::DestroySharedImage { .. })
        };
        assert_eq!(
            sent.iter().filter(|msg| destroyed(msg)).count(),
            MAX_VIDEO_FRAMES
        );
    }

    /// The pictures that take the place of others are said before those go:
    /// between the two the video would show nothing.
    #[test]
    fn what_a_video_shows_next_is_said_before_the_pictures_before_go() {
        let gpu = FakeGpu::default();
        let (stream, _) = open(&gpu);
        let [first, second] = pictures(&gpu);
        stream.set_frames(&[(first, ago(100))]);
        gpu.take_sent();
        stream.set_frames(&[(second, ago(50))]);
        let sent = gpu.take_sent();
        assert!(
            matches!(
                sent[..],
                [
                    CompositorFrameSinkMsg::SetVideoFrames { .. },
                    CompositorFrameSinkMsg::DestroySharedImage { .. },
                ]
            ),
            "{sent:?}"
        );
    }

    /// The stream holds each picture for as long as Viz may show it, and no
    /// longer: till it hears of one that comes after it, or till one of
    /// those said since has surely come.
    #[test]
    fn a_picture_is_held_till_viz_is_past_it() {
        let gpu = FakeGpu::default();
        let now = TimeTicks::now();
        let at = |millis| later(now, millis);
        let made: [ClientSharedImage; 6] = pictures(&gpu);
        let names = made.each_ref().map(ClientSharedImage::mailbox);
        let frame = |n: usize, millis| (made[n].clone(), at(millis));
        let mut held = Pictures::default();
        let first = [frame(0, 0), frame(1, 20), frame(2, 40)];
        let second = [frame(1, 25), frame(2, 45), frame(3, 65)];
        let third = [frame(3, 60), frame(4, 80)];
        let fourth = [frame(4, 70), frame(5, 90)];
        drop(made);
        let of = |frames: &[(ClientSharedImage, TimeTicks)]| frames.to_vec();
        let (one, two) = (of(&first), of(&second));
        let (three, four) = (of(&third), of(&fourth));
        drop((first, second, third, fourth));

        // None has come for sure: each has 1 ms yet to be late.
        drop(held.set(&one, now));
        drop(one);
        assert_eq!(alive(&gpu, &names)[..3], [true; 3]);
        // Told other times at 21 ms, when the second had surely come: the
        // first is past, the second may be what it shows till it comes
        // again.
        drop(held.set(&two, at(21)));
        drop(two);
        assert_eq!(alive(&gpu, &names)[..4], [false, true, true, true]);
        // It shows the third, of the first list or the second: it may come
        // to the second again.
        drop(held.shown(names[2]));
        assert_eq!(alive(&gpu, &names)[..4], [false, true, true, true]);
        // The fourth is of the second alone.
        drop(held.shown(names[3]));
        assert_eq!(alive(&gpu, &names)[..4], [false, false, false, true]);
        // One that has gone says nothing.
        drop(held.shown(names[0]));
        assert_eq!(alive(&gpu, &names)[..5], [false, false, false, true, true]);
        // Paused, it stays at one that was said last, and which isn't known.
        drop(held.set(&three, at(30)));
        drop(three);
        drop(held.set(&[], at(31)));
        assert_eq!(alive(&gpu, &names)[3..], [true, true, true]);
        // One said now that has come surely is past them all.
        drop(held.set(&four, at(92)));
        drop(four);
        assert_eq!(
            alive(&gpu, &names),
            [false, false, false, false, false, true]
        );
        drop(held);
        assert_eq!(alive(&gpu, &names), [false; 6]);
    }

    /// A picture's time has surely come only once it is past by as long as
    /// Viz may move it.
    #[test]
    fn a_picture_just_due_may_not_have_come() {
        let gpu = FakeGpu::default();
        let now = TimeTicks::now();
        let [first, second] = pictures(&gpu);
        let name = first.mailbox();
        let due = later(now, 10);
        let mut held = Pictures::default();
        drop(held.set(&[(first, now)], now));
        let just = due.checked_add(VIDEO_TIME_BIAS / 2).unwrap();
        drop(held.set(&[(second.clone(), due)], just));
        assert_eq!(alive(&gpu, &[name]), [true]);
        let surely = due.checked_add(VIDEO_TIME_BIAS).unwrap();
        drop(held.set(&[(second, due)], surely));
        assert_eq!(alive(&gpu, &[name]), [false]);
    }

    /// Said again and again before any has come, each is held once.
    #[test]
    fn pictures_said_again_are_held_once() {
        let gpu = FakeGpu::default();
        let now = TimeTicks::now();
        let [first, second] = pictures(&gpu);
        let next = [(first, later(now, 100)), (second, later(now, 200))];
        let mut held = Pictures::default();
        for _ in 0..5 {
            drop(held.set(&next, now));
        }
        assert_eq!((held.before.len(), held.listed.len()), (2, 2));
    }

    /// Each player hears of its own video, whichever message says so.
    #[test]
    fn each_player_hears_of_its_own_video() {
        let gpu = FakeGpu::default();
        let (one, of_one) = open(&gpu);
        let (two, of_two) = open(&gpu);
        assert_ne!(one.id(), two.id());
        let at = TimeTicks::now();
        let shown = |frames: &[(VideoStreamId, u64)]| VideoFramesShown {
            frames: BoundedVec::try_new(
                frames
                    .iter()
                    .map(|&(stream, image)| ShownVideoFrame {
                        stream,
                        image: Mailbox(image),
                    })
                    .collect(),
            )
            .unwrap(),
            at,
        };
        let nobodys = VideoStreamId(two.id().0 + 1);
        gpu.images
            .video_frames_shown(&shown(&[(nobodys, 7), (one.id(), 8), (two.id(), 9)]));
        let event = |image| VideoEvent::Shown {
            image: Mailbox(image),
            at,
        };
        assert_eq!(heard(&of_one), [event(8)]);
        assert_eq!(heard(&of_two), [event(9)]);
        gpu.images.video_visible(two.id(), true);
        assert_eq!(heard(&of_one), []);
        assert_eq!(heard(&of_two), [VideoEvent::Visible(true)]);
        let id = one.id();
        drop(one);
        gpu.images.video_frames_shown(&shown(&[(id, 8)]));
        gpu.images.videos_lost_context();
        assert_eq!(heard(&of_one), []);
        assert_eq!(heard(&of_two), [VideoEvent::ContextLost]);
    }

    /// What Viz says it shows lets go of those before it, through the
    /// message; and the GPU lost, a stream has none of its pictures by the
    /// time its player hears.
    #[test]
    fn a_stream_lets_go_as_viz_shows_and_as_the_gpu_is_lost() {
        let gpu = FakeGpu::default();
        let events = Heard::default();
        let (to, sent) = (events.clone(), gpu.sent());
        let stream = gpu
            .images
            .open_video(move |event| {
                let gone = sent
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|msg| matches!(msg, CompositorFrameSinkMsg::DestroySharedImage { .. }))
                    .count();
                to.lock().unwrap().push((event, gone));
            })
            .expect("room for one");
        let [first, second, third] = pictures(&gpu);
        let now = TimeTicks::now();
        let image = second.mailbox();
        stream.set_frames(&[
            (first, now),
            (second, later(now, 60_000)),
            (third, later(now, 120_000)),
        ]);
        gpu.images.video_frames_shown(&VideoFramesShown {
            frames: BoundedVec::try_new(vec![ShownVideoFrame {
                stream: stream.id(),
                image,
            }])
            .unwrap(),
            at: now,
        });
        gpu.images.videos_lost_context();
        assert_eq!(
            *events.lock().unwrap(),
            [
                (VideoEvent::Shown { image, at: now }, 1),
                (VideoEvent::ContextLost, 3)
            ]
        );
    }

    /// A compositor has no more videos than Viz takes of it, and room again
    /// as one goes.
    #[test]
    fn there_are_no_more_videos_than_viz_takes() {
        let gpu = FakeGpu::default();
        let mut open: Vec<_> = (0..MAX_VIDEO_STREAMS)
            .map(|_| gpu.images.open_video(|_| {}).expect("room"))
            .collect();
        assert!(gpu.images.open_video(|_| {}).is_none());
        let last = open.pop().unwrap().id();
        let another = gpu.images.open_video(|_| {}).expect("room again");
        assert!(another.id().0 > last.0, "its number is no other's");
        assert!(gpu.images.open_video(|_| {}).is_none());
    }
}
