//! Where the pictures of the page's videos go (Blink's `VideoFrameCompositor`):
//! each player has a stream of its own to Viz ([`VideoStream`]), into which its
//! pictures are copied once, but for those that Viz's process decoded, which are
//! there. Neither the main thread nor the page's compositor has a part in that: a
//! video goes on whatever they do.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use compositor::{ClientSharedImage, SharedImages, VideoMemory, VideoStream};
use ipc::TimeTicks;
use media::{VideoEvent, VideoFrame, VideoSink, VideoSinkFactory, VideoSource};
use protocol::viz::{MAX_VIDEO_FRAMES, Mailbox, VideoStreamId};

use crate::video_decoder::TrackPicture;

/// The way to the screen for the pictures of one player.
pub(crate) struct VideoOutput {
    /// Those of the compositor of its page; none if it has none, and nobody sees
    /// them.
    pub(crate) images: Option<Arc<SharedImages>>,
    /// What the pictures of all players may take.
    pub(crate) memory: Arc<VideoMemory>,
    /// Told which stream they go to, on the player's own thread.
    pub(crate) on_open: Box<dyn Fn(VideoStreamId) + Send + Sync>,
}

impl VideoSinkFactory for VideoOutput {
    fn create(&self, source: Arc<dyn VideoSource>) -> Option<Box<dyn VideoSink>> {
        let images = Arc::clone(self.images.as_ref()?);
        let are_lost = Arc::new(AtomicBool::new(false));
        let lost = Arc::clone(&are_lost);
        let made_last = Arc::<Numbers>::default();
        let numbers = Arc::clone(&made_last);
        let stream = images.open_video(move |event| match event {
            compositor::VideoEvent::ContextLost => {
                // Before the player tells it pictures again, which it does at once.
                lost.store(true, Ordering::Release);
                source.event(VideoEvent::Lost);
            }
            compositor::VideoEvent::Visible(is_visible) => {
                source.event(VideoEvent::Visible(is_visible));
            }
            compositor::VideoEvent::Shown { image, .. } => {
                if let Some(number) = numbers.of(image) {
                    source.event(VideoEvent::Shown(number));
                }
            }
        })?;
        (self.on_open)(stream.id());
        Some(Box::new(Pictures {
            stream,
            images,
            memory: Arc::clone(&self.memory),
            made: Vec::new(),
            made_last,
            are_lost,
        }))
    }
}

struct Pictures {
    stream: VideoStream,
    images: Arc<SharedImages>,
    memory: Arc<VideoMemory>,
    /// Those it was told last, and the image that was made of each.
    made: Vec<(Arc<VideoFrame>, ClientSharedImage)>,
    /// More of them, as Viz may still say of one that it was seen.
    made_last: Arc<Numbers>,
    /// The GPU has none of these any more. Set by whatever thread hears of it.
    are_lost: Arc<AtomicBool>,
}

/// The images that were made last, and the numbers of the pictures they have.
#[derive(Default)]
struct Numbers(Mutex<VecDeque<(Mailbox, u32)>>);

impl Numbers {
    fn made(&self, image: Mailbox, number: u32) {
        let mut numbers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Viz isn't further behind than what it may be told at once.
        if numbers.len() >= MAX_VIDEO_FRAMES {
            numbers.pop_front();
        }
        numbers.push_back((image, number));
    }

    fn of(&self, image: Mailbox) -> Option<u32> {
        let numbers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (_, number) = numbers.iter().find(|(made, _)| *made == image)?;
        Some(*number)
    }
}

impl Pictures {
    fn image(&self, picture: &VideoFrame) -> Option<ClientSharedImage> {
        let (images, memory) = (&self.images, &self.memory);
        let (size, color_space) = (picture.size, picture.color_space);
        let made = if let Some(picture) = TrackPicture::of(picture) {
            picture.image(images, memory, color_space)
        } else {
            let planes = picture.planes()?.map(|plane| plane.rows());
            images.create_video(memory, size, color_space, planes)
        };
        made.inspect_err(|error| tracing::debug!(?error, "a video's picture can't be shown"))
            .ok()
    }
}

impl VideoSink for Pictures {
    fn show(&mut self, pictures: &[(Arc<VideoFrame>, TimeTicks)]) {
        // One lost from here on is told of again, and made again then.
        if self.are_lost.swap(false, Ordering::Acquire) {
            self.made.clear();
        }
        // The others may go, and make room.
        let is_told =
            |made: &Arc<VideoFrame>| pictures.iter().any(|(one, _)| Arc::ptr_eq(one, made));
        self.made.retain(|(picture, _)| is_told(picture));
        let mut told = Vec::with_capacity(pictures.len());
        for (picture, at) in pictures {
            let made = self
                .made
                .iter()
                .find(|(made, _)| Arc::ptr_eq(made, picture));
            let image = match made {
                Some((_, image)) => image.clone(),
                None => {
                    // Without it, those after it would be seen too soon.
                    let Some(image) = self.image(picture) else {
                        break;
                    };
                    self.made_last.made(image.mailbox(), picture.number);
                    self.made.push((Arc::clone(picture), image.clone()));
                    image
                }
            };
            told.push((image, *at));
        }
        self.stream.set_frames(&told);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Duration;

    use compositor::{
        CompositorHandle, CompositorSender, Layer, LayerId, LayerTreeHost, LayerTreeSettings,
        PropertyTrees, ProxyMain, ToMainThread, VideoLayer, channel,
    };
    use crossbeam_channel::{Receiver, Sender, unbounded};
    use gfx::Size;
    use media::{
        DataSource, DecodedInfo, Jumps, Packet, PictureOnGpu, ReadError, Received, Sent, Tracks,
        VideoConfig, VideoPixels,
    };
    use protocol::LocalFrameToken;
    use protocol::renderer::CompositorMsg;
    use protocol::viz::{
        BeginFrameArgs, CompositorFrameSinkMsg, I420Layout, LocalSurfaceId, MAX_VIDEO_STREAMS,
        Mailbox, SharedImageFormat, ShownVideoFrame, VideoFramesShown,
    };

    use super::*;

    /// How long what should come soon is waited for: much longer than it takes.
    const LONG: Duration = Duration::from_secs(60);

    /// A file of two seconds that has sound and pictures, of a codec that a renderer
    /// decodes by itself on every system.
    pub(crate) fn file() -> Vec<u8> {
        let path = "../media/tests/data/pictures.webm";
        std::fs::read(path).unwrap()
    }

    /// What makes a page's images, and what Viz is told of them.
    pub(crate) struct Images {
        pub(crate) images: Arc<SharedImages>,
        pub(crate) sent: Receiver<CompositorFrameSinkMsg>,
        /// All that were made, one after another.
        made: Vec<Mailbox>,
    }

    /// What Viz was told, with images named by when they were made.
    #[derive(Debug, Default, PartialEq)]
    struct Told {
        made: Vec<usize>,
        /// What each video shows from when on.
        shows: Vec<(VideoStreamId, Vec<(usize, TimeTicks)>)>,
        gone: Vec<usize>,
        closed: Vec<VideoStreamId>,
    }

    impl Images {
        pub(crate) fn new() -> Self {
            let (send, sent) = unbounded();
            let images = SharedImages::new(move |msg| {
                // The test may be over before what it was about.
                let _ = send.send(msg);
                Ok(())
            });
            Self {
                images,
                sent,
                made: Vec::new(),
            }
        }

        /// Waits for what `is_it` looks for.
        pub(crate) fn hear<T>(&self, is_it: impl Fn(&CompositorFrameSinkMsg) -> Option<T>) -> T {
            loop {
                let msg = self.sent.recv_timeout(LONG).expect("it is told");
                if let Some(found) = is_it(&msg) {
                    return found;
                }
            }
        }

        /// What came since the last time.
        fn told(&mut self) -> Told {
            let mut told = Told::default();
            for msg in self.sent.try_iter() {
                let number = |image| self.made.iter().position(|made| *made == image).unwrap();
                match msg {
                    CompositorFrameSinkMsg::CreateSharedImage { mailbox, .. } => {
                        told.made.push(self.made.len());
                        self.made.push(mailbox);
                    }
                    CompositorFrameSinkMsg::SetVideoFrames { stream, frames } => {
                        let frames = frames.iter().map(|one| (number(one.image), one.show_at));
                        told.shows.push((stream, frames.collect()));
                    }
                    CompositorFrameSinkMsg::DestroySharedImage { mailbox } => {
                        told.gone.push(number(mailbox));
                    }
                    CompositorFrameSinkMsg::RemoveVideo { stream } => told.closed.push(stream),
                    msg => panic!("{msg:?}"),
                }
            }
            told.gone.sort_unstable();
            told
        }
    }

    struct Bytes(Vec<u8>);

    impl DataSource for Bytes {
        fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
            let left = self.0.get(position as usize..).unwrap_or_default();
            let count = left.len().min(buffer.len());
            buffer[..count].copy_from_slice(&left[..count]);
            Ok(count)
        }

        fn available(&self, position: u64) -> u64 {
            position.max(self.0.len() as u64)
        }

        fn byte_len(&self) -> Option<u64> {
            Some(self.0.len() as u64)
        }

        fn can_jump(&self) -> Jumps {
            Jumps::Yes
        }

        fn interrupt(&self, _: bool) {}

        fn abort(&self) {}
    }

    /// The first pictures of the file, and what it says of them all.
    pub(crate) fn pictures(count: usize) -> (VideoConfig, Vec<Arc<VideoFrame>>) {
        let mut demuxer = media::open(Arc::new(Bytes(file())), Tracks::SoundAndPictures).unwrap();
        let config = demuxer.video().unwrap().clone();
        let mut decoder = media::video_decoder(&config).unwrap();
        let mut pictures = Vec::new();
        while pictures.len() < count {
            match decoder.receive().unwrap() {
                Received::Picture(picture) => pictures.push(Arc::new(picture)),
                Received::NeedsPacket => {
                    if let Packet::Video(packet) = demuxer.next_packet().unwrap().unwrap() {
                        assert_eq!(decoder.send(&packet), Ok(Sent::Taken));
                    }
                }
                Received::Working => panic!("it does that at once"),
            }
        }
        (config, pictures)
    }

    /// What a sink says of its pictures.
    pub(crate) struct Source(pub(crate) Sender<VideoEvent>);

    impl VideoSource for Source {
        fn event(&self, event: VideoEvent) {
            self.0.send(event).unwrap();
        }
    }

    /// A sink whose pictures `images` makes, its stream, and what its source hears.
    fn open(
        images: &Arc<SharedImages>,
    ) -> Option<(Box<dyn VideoSink>, VideoStreamId, Receiver<VideoEvent>)> {
        let (tell, stream) = unbounded();
        let output = VideoOutput {
            images: Some(Arc::clone(images)),
            memory: VideoMemory::new(),
            on_open: Box::new(move |stream| tell.send(stream).unwrap()),
        };
        let (hear, heard) = unbounded();
        let sink = output.create(Arc::new(Source(hear)));
        assert_eq!(stream.len(), usize::from(sink.is_some()));
        Some((sink?, stream.recv().unwrap(), heard))
    }

    /// Each from so many 25ths of a second after `start` on.
    fn from(start: TimeTicks, number: usize) -> TimeTicks {
        start
            .checked_add(Duration::from_millis(40) * number as u32)
            .unwrap()
    }

    #[test]
    fn each_picture_is_copied_once() {
        let mut viz = Images::new();
        let (mut sink, stream, _heard) = open(&viz.images).unwrap();
        let (_, pictures) = pictures(5);
        // An hour ahead: it comes to none of them.
        let start = from(TimeTicks::now(), 90_000);
        let mut shows = |sink: &mut Box<dyn VideoSink>, numbers: &[usize]| {
            let one = |at: &usize| (Arc::clone(&pictures[*at]), from(start, *at));
            sink.show(&numbers.iter().map(one).collect::<Vec<_>>());
            viz.told()
        };
        let told = |made: &[usize], numbers: &[usize]| Told {
            made: made.to_vec(),
            shows: vec![(
                stream,
                numbers.iter().map(|at| (*at, from(start, *at))).collect(),
            )],
            ..Told::default()
        };
        assert_eq!(shows(&mut sink, &[0, 1, 2]), told(&[0, 1, 2], &[0, 1, 2]));
        assert_eq!(shows(&mut sink, &[1, 2, 3]), told(&[3], &[1, 2, 3]));
        assert_eq!(shows(&mut sink, &[1, 2, 3]), told(&[], &[1, 2, 3]));
        assert_eq!(shows(&mut sink, &[3, 4]), told(&[4], &[3, 4]));
        assert_eq!(shows(&mut sink, &[]), told(&[], &[]));
        // With it all of them go.
        drop(sink);
        let left = Told {
            gone: (0..5).collect(),
            closed: vec![stream],
            ..Told::default()
        };
        assert_eq!(viz.told(), left);
        assert!(pictures.iter().all(|one| Arc::strong_count(one) == 1));
    }

    #[test]
    fn those_that_are_over_make_room() {
        let mut viz = Images::new();
        let (mut sink, ..) = open(&viz.images).unwrap();
        let (_, pictures) = pictures(3);
        let start = TimeTicks::now().checked_sub(LONG).unwrap();
        let all = [0, 1, 2].map(|at| (Arc::clone(&pictures[at]), from(start, at)));
        sink.show(&all[..2]);
        assert!(viz.told().gone.is_empty());
        sink.show(&all[1..]);
        assert_eq!(viz.told().gone, [0]);
        sink.show(&all[2..]);
        assert_eq!(viz.told().gone, [1]);
        // One that comes again is copied again.
        sink.show(&all[..1]);
        let told = viz.told();
        assert_eq!((told.made, told.gone), (vec![3], vec![2]));
    }

    #[test]
    fn what_is_copied_is_what_the_picture_has() {
        let viz = Images::new();
        let (mut sink, ..) = open(&viz.images).unwrap();
        let (_, pictures) = pictures(1);
        let picture = &pictures[0];
        sink.show(&[(Arc::clone(picture), TimeTicks::now())]);
        let CompositorFrameSinkMsg::CreateSharedImage {
            size,
            format: SharedImageFormat::I420(layout),
            pixels,
            ..
        } = viz.sent.recv().unwrap()
        else {
            panic!("not a picture of a video's");
        };
        assert_eq!(size, picture.size);
        let (expected, len) = I420Layout::for_size(size, picture.color_space).unwrap();
        assert_eq!(layout, expected);
        let pixels = pixels.as_bytes().unwrap();
        assert!(pixels.len() >= len);
        let brightness = picture.planes().unwrap()[0].rows().next().unwrap();
        assert_eq!(pixels[..brightness.len()], *brightness);
    }

    /// Those after it would be seen in its place.
    struct Nowhere;

    impl PictureOnGpu for Nowhere {
        fn copy(&self) -> Option<Box<[u8]>> {
            None
        }
    }

    #[test]
    fn one_that_is_only_on_the_gpu_ends_what_is_shown() {
        let mut viz = Images::new();
        let (mut sink, stream, _heard) = open(&viz.images).unwrap();
        let (config, pictures) = pictures(2);
        let info = DecodedInfo {
            size: Size::new(320, 240),
            pixel_aspect: None,
            matrix: 2,
            is_full_range: false,
        };
        let pixels = VideoPixels::OnGpu(Arc::new(Nowhere));
        let other = Arc::new(VideoFrame::new(&config, LONG, &info, pixels));
        let start = TimeTicks::now();
        let [first, last] = [0, 1].map(|at| Arc::clone(&pictures[at]));
        sink.show(&[
            (first, start),
            (other, from(start, 1)),
            (last, from(start, 2)),
        ]);
        let told = viz.told();
        assert_eq!(told.made, [0]);
        assert_eq!(told.shows, [(stream, vec![(0, start)])]);
    }

    const LOCAL_ROOT: LocalFrameToken = LocalFrameToken([1; 16]);

    /// A page whose images these are, how Viz speaks to it, and what its main thread
    /// is asked for.
    fn page(
        images: &Arc<SharedImages>,
    ) -> (
        LayerTreeHost<ProxyMain>,
        CompositorHandle,
        CompositorSender,
        Receiver<ToMainThread>,
    ) {
        let (ask, asked) = unbounded();
        let (to_compositor, receiver) = channel();
        let compositor = CompositorHandle::spawn(receiver, 1, 0).unwrap();
        let settings = LayerTreeSettings {
            shared_images: Arc::clone(images),
            ..LayerTreeSettings::default()
        };
        let host = LayerTreeHost::new_threaded(
            LOCAL_ROOT,
            settings,
            Box::new(|_, _| {}),
            &compositor,
            move |task| {
                // The test may not listen, or be over.
                let _ = ask.send(task);
            },
            unbounded().0.into(),
        );
        (host, compositor, to_compositor, asked)
    }

    #[test]
    fn what_the_gpu_has_lost_is_made_again() {
        let mut viz = Images::new();
        let (host, _compositor, to_compositor, _) = page(&viz.images);
        let (mut sink, stream, heard) = open(host.shared_images()).unwrap();
        let (_, pictures) = pictures(2);
        let start = TimeTicks::now();
        let both = [0, 1].map(|at| (Arc::clone(&pictures[at]), from(start, 90_000 * at)));
        for time in 0..3 {
            sink.show(&both);
            let told = viz.told();
            let images = [2 * time, 2 * time + 1];
            assert_eq!(told.made, images);
            let shows = [(images[0], start), (images[1], both[1].1)];
            assert_eq!(told.shows, [(stream, shows.to_vec())]);
            sink.show(&both);
            assert!(viz.told().made.is_empty(), "they are there");
            assert!(heard.is_empty());
            to_compositor
                .send(Some(LOCAL_ROOT), CompositorMsg::ContextLost)
                .unwrap();
            assert_eq!(heard.recv_timeout(LONG), Ok(VideoEvent::Lost));
        }
    }

    #[test]
    fn it_hears_which_are_on_the_screen() {
        let mut viz = Images::new();
        let (mut sink, stream, heard) = open(&viz.images).unwrap();
        let (_, pictures) = pictures(MAX_VIDEO_FRAMES + 1);
        for (picture, number) in pictures.into_iter().zip(1..) {
            let mut picture = Arc::into_inner(picture).unwrap();
            picture.number = number;
            sink.show(&[(Arc::new(picture), TimeTicks::now())]);
        }
        viz.told();
        let shown = |at: usize| {
            let image = viz.made[at];
            let frames = protocol::BoundedVec::try_new(vec![ShownVideoFrame { stream, image }]);
            viz.images.video_frames_shown(&VideoFramesShown {
                frames: frames.unwrap(),
                at: TimeTicks::now(),
            });
            heard.try_iter().collect::<Vec<_>>()
        };
        assert_eq!(
            shown(MAX_VIDEO_FRAMES),
            [VideoEvent::Shown(MAX_VIDEO_FRAMES as u32 + 1)]
        );
        // Viz may say so of one that it isn't told of any more, unless that is long ago.
        assert_eq!(shown(1), [VideoEvent::Shown(2)]);
        assert_eq!(shown(0), []);
    }

    #[test]
    fn it_hears_whether_it_is_on_the_screen() {
        let viz = Images::new();
        let (mut host, _compositor, to_compositor, asked) = page(&viz.images);
        let (_sink, stream, heard) = open(host.shared_images()).unwrap();
        let bounds = Size::new(64, 32);
        host.set_viewport_rect_and_scale(bounds, 1.0, LocalSurfaceId::default());
        let video = VideoLayer {
            id: LayerId(1),
            bounds: bounds.to_f32(),
            stream,
            rotation: Default::default(),
            properties: Default::default(),
        };
        host.set_layers([Layer::from(video)], PropertyTrees::default());
        host.set_needs_begin_main_frame(true);
        let args = BeginFrameArgs {
            sequence: 1,
            frame_time: 0.0,
            interval_ms: 16.0,
            seen_at: ipc::TimeTicks::now(),
        };
        to_compositor
            .send(Some(LOCAL_ROOT), CompositorMsg::BeginFrame(args))
            .unwrap();
        let frame = asked.recv_timeout(LONG);
        assert!(matches!(frame, Ok(ToMainThread::BeginMainFrame { .. })));
        host.commit(Vec::new());
        assert_eq!(heard.recv_timeout(LONG), Ok(VideoEvent::Visible(true)));
        host.set_visible(false);
        assert_eq!(heard.recv_timeout(LONG), Ok(VideoEvent::Visible(false)));
    }

    #[test]
    fn there_may_be_no_way_to_the_screen() {
        let output = VideoOutput {
            images: None,
            memory: VideoMemory::new(),
            on_open: Box::new(|_| panic!("there is none")),
        };
        assert!(output.create(Arc::new(Source(unbounded().0))).is_none());
        // Or too many are on it.
        let viz = Images::new();
        let others: Vec<_> = (0..MAX_VIDEO_STREAMS)
            .map(|_| viz.images.open_video(|_| {}).unwrap())
            .collect();
        assert!(open(&viz.images).is_none());
        drop(others);
        assert!(open(&viz.images).is_some());
    }
}
