//! What is recorded of a local root's tiles and sent the GPU process, with none
//! there: what it draws of that is Viz's to test. The batches are held to
//! those of a recorder that is given the same tiles.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use compositor_paint::{
    ColorInterpolation, DisplayItemList, FilterQuality, GradientShader, GradientShaderKind,
    GradientStop, PaintFlags, PaintOp, ShaderImage, TileMode, TiledShader,
};
use crossbeam_channel::{Receiver, Sender};
use gfx::{Affine, Color, ImageData, PointF, RRectF, RectF, SizeF, Vector2dF};
use ipc::core::channel::Gone;
use ipc::core::frame::BadMessage;
use ipc::endpoint::{Handler, IoLoop, Received};
use ipc::local::{self, Local};
use protocol::frame_sink_channel::{self, VizChannel, to_gpu};
use protocol::gpu_raster::{LentPicture, TilePart};
use protocol::renderer::CompositorMsg;
use protocol::viz::{
    BeginFrameArgs, CompositorFrame, CompositorFrameSinkClientMsg, CompositorFrameSinkMsg,
    DEFAULT_BEGIN_FRAME_INTERVAL_MS, LocalSurfaceId, Mailbox, ToSink,
};
use protocol::{LocalFrameToken, SharedBuffer};
use raster::PlaybackParams;

use super::*;
use crate::fake_gpu::FakeGpu;
use crate::layer_tree_host_impl::LayerTreeHostImpl;
use crate::proxy_impl::tests::large_test_png;
use crate::{
    ClientSharedImage, CompositorHandle, CompositorSender, Layer, LayerId, LayerTreeFrameSink,
    LayerTreeHost, LayerTreeSettings, PictureLayer, ProxyMain, Texture, TextureLayer,
};

const SINK: FrameSinkId = FrameSinkId {
    client_id: 3,
    sink_id: 1,
};

const ON: GpuRasterClientMsg = GpuRasterClientMsg::On {
    image_bytes: 0,
    canvas_bytes: 0,
};

/// Longer than anything here takes on a machine as busy as it gets.
const TIMEOUT: Duration = Duration::from_secs(30);

/// The GPU process's end of the channel: `None` for a message of a sink's, which
/// says that what was sent before it has come.
struct GpuEnd(RasterRecorder, Sender<Option<GpuRasterMsg>>);

impl Handler<Local> for GpuEnd {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        let msg = match message.destination() {
            to_gpu::GPU_RASTER => {
                let ToGpuRaster { recorder, msg } = message.decode()?;
                assert_eq!(recorder, self.0);
                Some(msg)
            }
            _ => None,
        };
        self.1.send(msg).unwrap();
        Ok(())
    }

    fn gone(&mut self, _: Gone) {}
}

/// The renderer's IO thread, which hears nothing.
struct Deaf;

impl Handler<Local> for Deaf {
    fn message(&mut self, _: Received<'_, Local>) -> Result<(), BadMessage> {
        Ok(())
    }

    fn gone(&mut self, _: Gone) {}
}

/// The renderer's channel to a GPU process, which keeps what it is sent.
#[derive(Clone)]
pub(crate) struct Gpu {
    viz: VizChannel<Local>,
    received: Receiver<Option<GpuRasterMsg>>,
    /// The next messages aren't sent: the GPU process has gone, as far as the
    /// renderer knows.
    refused: Arc<AtomicUsize>,
    /// But for this many, which come before them.
    before_refused: Arc<AtomicUsize>,
    /// The channel is over: there are no regions.
    pub(crate) over: Arc<AtomicBool>,
    /// The canvases' pictures that were let go of, as [`Gpu::take`] came on that.
    destroyed: Arc<Mutex<Vec<Mailbox>>>,
}

impl Gpu {
    pub(crate) fn new() -> Self {
        Self::of(RasterRecorder::Tiles)
    }

    /// Nothing comes there but `recorder`'s.
    pub(crate) fn of(recorder: RasterRecorder) -> Self {
        let (io, handle) = IoLoop::<Local>::new().unwrap();
        std::thread::spawn(move || io.run());
        let (gpu, renderer) = (
            local::Child::new(&handle, None),
            local::Child::new(&handle, None),
        );
        let regions = frame_sink_channel::REGIONS;
        let ends = renderer.host().direct_channel(gpu.host(), regions).unwrap();
        let end = gpu.given(ends.reader).unwrap();
        let (_, endpoint) = end.into_endpoint(frame_sink_channel::config(true)).unwrap();
        let (told, received) = crossbeam_channel::unbounded();
        handle.serve(endpoint, GpuEnd(recorder, told));
        let end = renderer.given(ends.writer).unwrap();
        let (link, endpoint) = end
            .into_endpoint(frame_sink_channel::config(false))
            .unwrap();
        handle.serve(endpoint, Deaf);
        let viz = VizChannel::new();
        viz.connect(link, 0, false);
        Self {
            viz,
            received,
            refused: Arc::default(),
            before_refused: Arc::default(),
            over: Arc::default(),
            destroyed: Arc::default(),
        }
    }

    pub(crate) fn link(&self) -> GpuRasterLink {
        let (to, from) = (self.clone(), self.clone());
        GpuRasterLink::new(
            move |msg| {
                let gone = |left: usize| left.checked_sub(1);
                let relaxed = Ordering::Relaxed;
                let is_before = to.before_refused.try_update(relaxed, relaxed, gone);
                if is_before.is_err() && to.refused.try_update(relaxed, relaxed, gone).is_ok() {
                    return Err(SendError::Gone);
                }
                to.viz.send_gpu_raster(msg)
            },
            move |len| {
                if from.over.load(Ordering::Relaxed) {
                    return Err(NoRegion::Gone);
                }
                let mut region = from.viz.wait_region(len).unwrap();
                // What was there before.
                region.bytes_mut().fill(0xA5);
                Ok(region)
            },
        )
    }

    /// The message after the next `count` isn't sent.
    pub(crate) fn sent_before_refused(&self, count: usize) {
        self.before_refused.store(count, Ordering::Relaxed);
        self.refused.store(1, Ordering::Relaxed);
    }

    /// All that was sent since last asked.
    pub(crate) fn take_all(&self) -> Vec<GpuRasterMsg> {
        let to_sink = ToSink {
            frame_sink_id: SINK,
            msg: CompositorFrameSinkMsg::DidNotProduceFrame,
        };
        self.viz.send_sink(to_sink).unwrap();
        let next = || self.received.recv_timeout(TIMEOUT).unwrap();
        std::iter::from_fn(next).collect()
    }

    /// What was sent since last asked, but for which canvases' pictures were let go of:
    /// nothing was drawn with one after that.
    pub(crate) fn take(&self) -> Vec<GpuRasterMsg> {
        let mut destroyed = self.destroyed.lock().unwrap();
        let keep = |msg: &GpuRasterMsg| {
            match msg {
                GpuRasterMsg::DestroyPicture(picture) => {
                    destroyed.push(*picture);
                    return false;
                }
                GpuRasterMsg::Draw(batch) => {
                    let under = batch.tiles.iter().filter_map(|tile| match tile.over {
                        DrawnOver::Picture(under) => Some(under),
                        _ => None,
                    });
                    for LentPicture { picture, .. } in under.chain(batch.lent.iter().copied()) {
                        assert!(!destroyed.contains(&picture), "{picture:?} is gone");
                    }
                }
                _ => {}
            }
            true
        };
        self.take_all().into_iter().filter(keep).collect()
    }

    /// The pictures of canvases that were let go of since last asked.
    pub(crate) fn destroyed(&self) -> Vec<Mailbox> {
        let others = self.take();
        assert!(others.is_empty(), "{others:?}");
        std::mem::take(&mut self.destroyed.lock().unwrap())
    }

    /// The batches sent since last asked, and nothing else was.
    pub(crate) fn batches(&self) -> Vec<Batch> {
        Self::batches_of(self.take())
    }

    /// The batches sent since last asked, and the pixels of each image that was.
    pub(crate) fn batches_and_images(&self) -> (Vec<Batch>, Vec<Vec<u8>>) {
        let (mut kept, mut images, mut others) = (Kept::default(), Vec::new(), Vec::new());
        for msg in self.take() {
            match msg {
                GpuRasterMsg::LetGoOfImages(_) => {}
                GpuRasterMsg::Images(_) => {
                    kept.take(vec![msg]);
                    if kept.coming.is_none() {
                        let came = std::mem::take(&mut kept.images);
                        images.extend(came.into_values().map(|(_, pixels)| pixels));
                    }
                }
                msg => others.push(msg),
            }
        }
        (Self::batches_of(others), images)
    }

    fn batches_of(messages: Vec<GpuRasterMsg>) -> Vec<Batch> {
        let mut first = false;
        let batch = |msg| match msg {
            GpuRasterMsg::Begin => {
                assert!(!std::mem::replace(&mut first, true), "begun twice");
                None
            }
            GpuRasterMsg::Draw(batch) => Some(Batch {
                first: std::mem::take(&mut first),
                batch,
            }),
            msg => panic!("{msg:?}"),
        };
        messages.into_iter().filter_map(batch).collect()
    }

    /// Since last asked, all it was told is that what it has is let go of.
    pub(crate) fn lets_go(&self) -> bool {
        matches!(self.take()[..], [GpuRasterMsg::LetGo])
    }

    /// And so are all the pictures of its canvases, as they were lost: perhaps again.
    pub(crate) fn loses_all(&self) -> bool {
        let sent = self.take();
        let [GpuRasterMsg::LetGo, lost @ ..] = &sent[..] else {
            return false;
        };
        let is_it = |msg| matches!(msg, &GpuRasterMsg::DestroyPictures(_));
        !lost.is_empty() && lost.iter().all(is_it)
    }
}

/// A batch as it was sent.
#[derive(Debug)]
pub(crate) struct Batch {
    /// It begins anew.
    pub(crate) first: bool,
    batch: TileBatch,
}

impl Batch {
    pub(crate) fn into_batch(self) -> TileBatch {
        self.batch
    }
}

impl std::ops::Deref for Batch {
    type Target = TileBatch;

    fn deref(&self) -> &TileBatch {
        &self.batch
    }
}

/// A process's compositor.
struct Compositor {
    gpu: GpuRaster,
    sent: Gpu,
    viz: FakeGpu,
    cache: RasterCache,
}

impl Compositor {
    /// With a GPU process that draws its tiles.
    fn new() -> Self {
        let sent = Gpu::new();
        let mut gpu = GpuRaster::new(Some(sent.link()), None);
        assert!(gpu.told(ON));
        Self {
            gpu,
            sent,
            viz: FakeGpu::default(),
            cache: RasterCache::default(),
        }
    }

    /// With one that keeps `image_bytes` of images as well.
    fn with_images(image_bytes: usize) -> Self {
        let mut page = Self::new();
        let image_bytes = image_bytes as u64;
        page.gpu.told(GpuRasterClientMsg::On {
            image_bytes,
            canvas_bytes: 0,
        });
        page
    }

    fn raster(&mut self, jobs: &[RasterJob]) -> Vec<Option<Rastered>> {
        self.raster_for(Some(SINK), jobs)
    }

    fn raster_for(
        &mut self,
        sink: Option<FrameSinkId>,
        jobs: &[RasterJob],
    ) -> Vec<Option<Rastered>> {
        let (images, options) = (&self.viz.images, PlaybackOptions::default());
        self.gpu.raster(sink, images, &self.cache, jobs, options)
    }

    /// Of `jobs`, the images of those that the GPU process draws.
    fn drawn(&mut self, jobs: &[RasterJob]) -> Vec<Option<ClientSharedImage>> {
        let image = |rastered| match rastered {
            Some(Rastered::Pixels { image, .. }) => Some(image),
            None => None,
            Some(Rastered::Solid { .. } | Rastered::Gone) => panic!("neither is drawn there"),
        };
        self.raster(jobs).into_iter().map(image).collect()
    }
}

fn job(ops: Vec<PaintOp>) -> RasterJob {
    let mut list = DisplayItemList::new();
    for op in ops {
        list.push_op(op);
    }
    list.finalize();
    let params = PlaybackParams {
        content_rect: RectF::new(0.0, 0.0, 64.0, 64.0),
        contents_scale: Vector2dF::new(1.0, 1.0),
        clear_color: Color::WHITE,
    };
    RasterJob {
        layer: 0,
        tile: (0, 0),
        ops: raster::ops_for(&list, &params),
        list: Arc::new(list),
        params,
        expect: None,
        part: None,
    }
}

/// A tile no other is as.
fn square(at: usize) -> RasterJob {
    let at = (at % 40) as f32;
    job(vec![PaintOp::DrawRect {
        rect: RectF::new(at, 3.0, 10.0, 10.0),
        flags: PaintFlags::fill(Color::BLACK),
    }])
}

fn picture() -> RasterJob {
    pictures(&[image(1, 1)])
}

/// A tile that draws each of `images` as large as it is.
fn pictures(images: &[ImageData]) -> RasterJob {
    let draw = |image: &ImageData| {
        let size = image.decoded.unwrap_or(Size::new(64, 64));
        PaintOp::DrawImage {
            image: image.clone(),
            src: None,
            dst: RectF::from_size(size.to_f32()),
            filter: FilterQuality::Low,
            flags: None,
        }
    };
    job(images.iter().map(draw).collect())
}

/// An image no pixel of which is as the one before.
fn image(width: u32, height: u32) -> ImageData {
    let pixels = (0..width * height).flat_map(|at| [at as u8, (at >> 8) as u8, 7, 255]);
    ImageData::decoded(Size::new(width, height), pixels.collect())
}

/// What the GPU process has of the images it is sent, held to what it takes.
#[derive(Default)]
struct Kept {
    images: BTreeMap<u64, (Size, Vec<u8>)>,
    coming: Option<ImagePart>,
    /// Those that the batches drew themselves.
    drawn: Vec<BatchImage>,
    /// The most bytes there were at once.
    most: usize,
}

impl Kept {
    /// Does as `messages` say: how many regions of images came, and how many
    /// batches.
    fn take(&mut self, messages: Vec<GpuRasterMsg>) -> (usize, usize) {
        let (mut regions, mut batches) = (0, 0);
        for msg in messages {
            let recorder = RasterRecorder::Tiles;
            let sent = ToGpuRaster { recorder, msg };
            assert_eq!(sent.check(), Ok(()));
            match sent.msg {
                GpuRasterMsg::Begin | GpuRasterMsg::LetGo => *self = Self::default(),
                GpuRasterMsg::LetGoOfImages(gone) => {
                    assert!(!gone.is_empty());
                    for image in gone {
                        self.images.remove(&image).expect("one that is there");
                    }
                }
                GpuRasterMsg::Images(ImagePixels { parts, pixels }) => {
                    regions += 1;
                    assert_eq!(pixels.len(), TILE_REGION_LEN);
                    let mut at = 0;
                    for part in parts {
                        self.take_part(part, pixels.as_buffer(), &mut at);
                    }
                }
                GpuRasterMsg::Draw(batch) => {
                    assert!(self.coming.is_none());
                    batches += 1;
                    for image in batch.images {
                        let pixels = vec![0; image.size.checked_byte_size().unwrap()];
                        let last = self.images.insert(image.image, (image.size, pixels));
                        assert!(last.is_none());
                        self.drawn.push(image);
                    }
                    self.count();
                }
                msg @ (GpuRasterMsg::Read(_)
                | GpuRasterMsg::DestroyPicture(_)
                | GpuRasterMsg::WebGl(_)
                | GpuRasterMsg::Present(_)
                | GpuRasterMsg::ForWebGl(_)
                | GpuRasterMsg::DestroyPictures(_)) => panic!("{msg:?} of tiles"),
            }
        }
        (regions, batches)
    }

    fn take_part(&mut self, part: ImagePart, pixels: &SharedBuffer, at: &mut usize) {
        let ImagePart { image, size, rows } = part;
        let left = match self.coming.take() {
            Some(coming) => {
                assert_eq!((coming.image, coming.size), (image, size));
                assert_eq!(*at, 0, "it goes on in the next region");
                coming.rows
            }
            None => {
                let last = self.images.insert(image, (size, Vec::new()));
                assert!(last.is_none());
                size.height
            }
        };
        let left = left.checked_sub(rows).expect("no more than it has");
        self.coming = (left > 0).then_some(ImagePart { rows: left, ..part });
        let mut row = vec![0; part.bytes().unwrap()];
        assert!(pixels.copy_to(*at, &mut row));
        *at += row.len();
        self.images.get_mut(&image).unwrap().1.extend(row);
        self.count();
    }

    fn count(&mut self) {
        let bytes = self.images.values().map(|(_, pixels)| pixels.len()).sum();
        self.most = self.most.max(bytes);
    }

    /// Its images are these, as they were decoded.
    fn is(&self, images: &[&ImageData]) -> bool {
        let decoded = |image: &&ImageData| (image.decoded.unwrap(), image.as_bytes().to_vec());
        let mut left: Vec<_> = images.iter().map(decoded).collect();
        let all = self.images.values().all(|image| {
            let at = left.iter().position(|one| one == image);
            at.map(|at| left.swap_remove(at)).is_some()
        });
        all && left.is_empty()
    }
}

/// One that takes about a third of what a batch is ended at.
fn intricate() -> RasterJob {
    let dot = |at: usize| PaintOp::DrawRRect {
        rrect: RRectF::new(
            RectF::new(
                (at % 60) as f32 + 0.3,
                (at / 60 % 60) as f32 + 0.4,
                3.1,
                3.2,
            ),
            [SizeF::new(1.5, 1.5); 4],
        ),
        flags: PaintFlags::fill(Color::rgb(at as u8, 0, 0)),
    };
    job((0..12_000).map(dot).collect())
}

/// One of `count` gradients that none of another `first` has, each of which
/// takes a ramp of colors, 4 KiB of the batch.
fn gradients(first: usize, count: usize) -> RasterJob {
    job(gradient_ops(first, count))
}

pub(crate) fn gradient_ops(first: usize, count: usize) -> Vec<PaintOp> {
    let strip = |at: usize| {
        let [.., r, g, b] = (first * count + at).to_be_bytes();
        let color = Color::rgb(r, g, b);
        let colors = [color, Color::WHITE, color, Color::BLACK, color];
        let stop = |(at, &color): (usize, &Color)| GradientStop {
            offset: at as f32 / 4.0,
            color,
        };
        let shader = GradientShader {
            kind: GradientShaderKind::Linear {
                start: PointF::new(0.0, 0.0),
                end: PointF::new(64.0, 0.0),
            },
            stops: colors.iter().enumerate().map(stop).collect(),
            tile_mode: TileMode::Clamp,
            transform: Affine::IDENTITY,
            interpolation: ColorInterpolation::Premultiplied,
        };
        PaintOp::DrawRect {
            rect: RectF::new(0.0, (at % 64) as f32, 64.0, 1.0),
            flags: PaintFlags {
                shader: Some(Arc::new(shader.into())),
                ..PaintFlags::fill(Color::BLACK)
            },
        }
    };
    (0..count).map(strip).collect()
}

/// One that breaks the recorder: it has no such op.
fn breaking() -> RasterJob {
    RasterJob {
        ops: vec![usize::MAX],
        ..square(0)
    }
}

/// The words of `batch`, out of its regions, each of which but the last is
/// full.
pub(crate) fn words(batch: &TileBatch) -> Vec<u32> {
    let mut words = vec![0_u32; batch.words as usize];
    let mut left: &mut [u8] = bytemuck::cast_slice_mut(&mut words);
    for region in batch.commands.iter() {
        assert_eq!(region.len(), TILE_REGION_LEN);
        let (into, after) = left.split_at_mut(left.len().min(TILE_REGION_LEN));
        assert!(!into.is_empty(), "a region with nothing in it");
        assert!(region.as_buffer().copy_to(0, into));
        left = after;
    }
    assert!(left.is_empty());
    words
}

/// What `recorder` makes of `jobs`, as a batch.
fn recorded(recorder: &mut TileRecorder, jobs: &[&RasterJob]) -> Vec<u32> {
    let cache = RasterCache::default();
    for (target, job) in (0..).zip(jobs) {
        recorder
            .record(
                target,
                &job.list,
                &job.ops,
                &job.params,
                &cache,
                PlaybackOptions::default(),
            )
            .unwrap();
    }
    let mut words = Vec::new();
    recorder.finish(&mut words);
    words
}

/// The tiles are drawn in the GPU process from when it says so till it says
/// not, and nowhere else but there: by a compositor with no way to one, and
/// for a local root whose sink has no name there, they are the CPU's.
#[test]
fn tiles_are_the_gpu_processs_while_it_says_so() {
    let mut page = Compositor::new();
    assert!(page.drawn(&[square(0)])[0].is_some());
    assert_eq!(page.sent.batches().len(), 1);

    assert!(!page.gpu.told(ON), "it did already");
    assert!(!page.gpu.told(GpuRasterClientMsg::Off));
    assert!(page.sent.lets_go());
    assert!(page.drawn(&[square(0)])[0].is_none());
    assert!(page.gpu.told(ON));
    assert!(page.drawn(&[square(0)])[0].is_some());
    assert_eq!(page.sent.batches().len(), 1);

    assert!(page.gpu.draws_for(Some(SINK)) && !page.gpu.draws_for(None));
    assert!(page.raster_for(None, &[square(0)])[0].is_none());
    assert!(page.sent.take().is_empty());

    page.gpu = GpuRaster::default();
    assert!(!page.gpu.told(ON));
    assert!(page.raster(&[square(0)])[0].is_none());
}

/// A batch has the tiles in their order, under the numbers of the images that
/// they come out as, with what a recorder says of them; and the next goes on
/// from it.
#[test]
fn a_batch_is_what_its_tiles_are_recorded_as() {
    let mut page = Compositor::new();
    let mut recorder = TileRecorder::new(&limits(RasterRecorder::Tiles, 0));
    let mut one = job(vec![PaintOp::DrawRect {
        rect: RectF::new(1.0, 2.0, 30.0, 40.0),
        flags: PaintFlags::fill(Color::BLACK),
    }]);
    one.params.content_rect = RectF::new(0.0, 0.0, 50.0, 60.0);
    for (first, jobs) in [(true, vec![one, square(1)]), (false, vec![square(2)])] {
        let images = page.drawn(&jobs);
        let batches = page.sent.batches();
        let [batch] = &batches[..] else {
            panic!("{batches:?}");
        };
        assert_eq!((batch.sink, batch.first), (Some(SINK), first));
        let tiles: Vec<_> = images
            .iter()
            .zip(&jobs)
            .map(|(image, job)| BatchTile {
                mailbox: image.as_ref().unwrap().mailbox(),
                size: raster::playback_size(&job.params),
                over: DrawnOver::Nothing,
            })
            .collect();
        assert_eq!(batch.tiles[..], tiles);
        let jobs: Vec<_> = jobs.iter().collect();
        assert_eq!(words(batch), recorded(&mut recorder, &jobs));
        // They come with no pixels, and go as any other.
        assert!(page.viz.take_sent().is_empty());
        let mailboxes: Vec<_> = tiles.iter().map(|tile| tile.mailbox).collect();
        drop(images);
        assert_eq!(page.viz.destroyed(), mailboxes);
        page.viz.take_sent();
    }
}

/// One tile that only the CPU draws leaves the others to the GPU, and so does
/// one whose color is known, which is drawn to check it.
#[test]
fn what_only_the_cpu_draws_is_left_to_it() {
    let mut page = Compositor::new();
    let mut known = square(1);
    known.expect = Some(Color::WHITE);
    let jobs = [square(0), picture(), known, square(2)];
    let drawn = page.drawn(&jobs);
    let is_drawn: Vec<_> = drawn.iter().map(Option::is_some).collect();
    assert_eq!(is_drawn, [true, false, false, true]);
    let batches = page.sent.batches();
    assert_eq!(batches.len(), 1);
    let mut recorder = TileRecorder::new(&limits(RasterRecorder::Tiles, 0));
    let theirs = recorded(&mut recorder, &[&jobs[0], &jobs[3]]);
    assert_eq!(words(&batches[0]), theirs);

    assert!(page.drawn(&[picture()])[0].is_none());
    assert!(page.sent.take().is_empty(), "a batch of no tiles");
}

/// More tiles than a batch has, and more commands than one is ended at, go in
/// several, each as the GPU process takes them.
#[test]
fn what_a_batch_has_no_room_for_goes_in_the_next() {
    let mut page = Compositor::new();
    let many: Vec<_> = (0..=MAX_BATCH_TILES).map(square).collect();
    let much: Vec<_> = (0..5).map(|_| intricate()).collect();
    for (jobs, more) in [(many, false), (much, true)] {
        let images = page.drawn(&jobs);
        let batches = page.sent.batches();
        assert!(batches.len() > 1);
        assert_eq!(batches[0].tiles.len() < MAX_BATCH_TILES, more);
        let first: Vec<_> = batches.iter().map(|batch| batch.first).collect();
        assert_eq!(
            first.iter().filter(|first| **first).count(),
            usize::from(!more)
        );
        assert!(first[0] || more);
        let sent = batches.iter().flat_map(|batch| batch.tiles.iter());
        let sent: Vec<_> = sent.map(|tile| tile.mailbox).collect();
        let shown: Vec<_> = images
            .iter()
            .map(|image| image.as_ref().unwrap().mailbox())
            .collect();
        assert_eq!(sent, shown);
        assert_eq!(batches[0].commands.len() > 1, more);
        for batch in batches {
            words(&batch);
            let sent = ToGpuRaster {
                recorder: RasterRecorder::Tiles,
                msg: GpuRasterMsg::Draw(batch.batch),
            };
            assert_eq!(sent.check(), Ok(()));
        }
    }
}

/// A page whose gradients change with every frame sends no more with each: the
/// ramps of those it had are let go of.
#[test]
fn batches_stay_small_however_many_gradients_a_page_had() {
    /// All of them together are more than a batch has room for.
    const FRAMES: usize = 50;
    const GRADIENTS: usize = MAX_BATCH_BYTES / 4096 / 40;
    let mut page = Compositor::new();
    let regions = (0..FRAMES).map(|frame| {
        assert!(page.drawn(&[gradients(frame, GRADIENTS)])[0].is_some());
        let batches = page.sent.batches();
        assert_eq!(batches.len(), 1);
        batches[0].commands.len()
    });
    let regions: Vec<_> = regions.collect();
    assert!(
        regions.iter().all(|&len| len <= MAX_BATCH_REGIONS / 8),
        "{regions:?}"
    );
}

/// A tile with more gradients than a batch has room for is the CPU's, and goes
/// as an image with those around it.
#[test]
fn a_tile_with_more_gradients_than_a_batch_takes_is_the_cpus() {
    let mut page = Compositor::with_images(64 * 64 * 4);
    let many = gradients(0, MAX_BATCH_BYTES / 4096 + 1);
    let mut rastered = page.raster(&[square(0), many, square(1)]);
    let is_drawn: Vec<_> = rastered.iter().map(Option::is_some).collect();
    assert_eq!(is_drawn, [true, false, true]);
    let drawn = vec![(1, drawn_here(64, 1))];
    page.gpu
        .raster_pixels(Some(SINK), &page.viz.images, drawn, &mut rastered);
    assert!(matches!(rastered[1], Some(Rastered::Pixels { .. })));
    let sent = page.sent.take().into_iter();
    let regions = sent.filter_map(|msg| match msg {
        GpuRasterMsg::Draw(batch) => Some(batch.commands.len()),
        _ => None,
    });
    // That before it, that after it, and the image.
    assert_eq!(regions.collect::<Vec<_>>(), [1, 1, 1]);
    assert!(page.gpu.draws_for(Some(SINK)));
}

/// A recorder whose batch is longer than the GPU process takes is as one that
/// broke: nothing of the batch goes, and the CPU draws its tiles.
#[test]
fn tiles_of_a_batch_that_is_too_long_are_the_cpus() {
    let mut page = Compositor::with_images(64 * 64 * 4);
    let too_long = |page: &mut Compositor| {
        let limits = GpuRasterLimits {
            batch_bytes: 8 * MAX_BATCH_BYTES,
            ..limits(RasterRecorder::Tiles, 64 * 64 * 4)
        };
        page.gpu.recording = Some(Recording {
            recorder: TileRecorder::new(&limits),
            ..Recording::new(RasterRecorder::Tiles, 0)
        });
        gradients(0, MAX_BATCH_BYTES / 4096 + 1)
    };
    let jobs = [square(0), too_long(&mut page)];
    assert!(page.drawn(&jobs).iter().all(Option::is_none));
    assert!(matches!(
        page.sent.take()[..],
        [GpuRasterMsg::Begin, GpuRasterMsg::LetGo]
    ));
    // What comes after is another recorder's.
    assert!(page.drawn(&[square(0)])[0].is_some());
    assert!(page.sent.batches()[0].first);

    // What the CPU drew has nowhere else to go.
    let many = too_long(&mut page);
    let recorder = &mut page.gpu.recording.as_mut().unwrap().recorder;
    let options = PlaybackOptions::default();
    recorder
        .record(0, &many.list, &many.ops, &many.params, &page.cache, options)
        .unwrap();
    let mut rastered = vec![None];
    let drawn = vec![(0, drawn_here(64, 1))];
    page.gpu
        .raster_pixels(Some(SINK), &page.viz.images, drawn, &mut rastered);
    assert!(rastered[0].is_none());
    assert!(!page.gpu.draws_for(Some(SINK)));
    assert!(matches!(
        page.sent.take()[..],
        [
            GpuRasterMsg::Begin,
            GpuRasterMsg::Images(_),
            GpuRasterMsg::LetGo
        ]
    ));
}

/// However many tiles there are at once, a batch has few: the GPU process keeps memory for
/// as many as its largest had.
#[test]
fn many_tiles_go_a_few_at_a_time() {
    let mut page = Compositor::new();
    let many: Vec<_> = (0..20).map(square).collect();
    page.drawn(&many);
    let batches = page.sent.batches();
    let tiles: Vec<_> = batches.iter().map(|batch| batch.tiles.len()).collect();
    assert_eq!(tiles, [8, 8, 4]);
}

/// What the CPU drew of a batch's tiles.
fn drawn_here(side: u32, first: u8) -> DrawnHere {
    let mut pixels = raster::TilePixels::new(Size::new(side, side)).unwrap();
    pixels.bytes_mut().fill(255);
    pixels.bytes_mut()[0] = first;
    DrawnHere {
        pixels,
        part: None,
        cpu_only: true,
        skipped: Vec::new(),
    }
}

/// What the CPU drew goes as images that are drawn as the tiles they are, in as
/// many batches as there is room for them in; but for a tile of one color, which
/// isn't sent.
#[test]
fn what_the_cpu_drew_goes_as_images() {
    let mut page = Compositor::with_images(64 * 64 * 4);
    let drawn = vec![
        (2, drawn_here(64, 1)),
        (0, drawn_here(64, 255)),
        (3, drawn_here(60, 2)),
    ];
    let mut rastered: Vec<_> = (0..4).map(|_| None).collect();
    let images = &page.viz.images;
    page.gpu
        .raster_pixels(Some(SINK), images, drawn, &mut rastered);
    let Some(Rastered::Solid {
        color, cpu_only, ..
    }) = &rastered[0]
    else {
        panic!("of one color");
    };
    assert!(*color == Color::WHITE && *cpu_only);
    assert!(rastered[1].is_none());
    let tiles: Vec<_> = rastered[2..]
        .iter()
        .map(|rastered| match rastered {
            Some(Rastered::Pixels {
                size,
                image,
                cpu_only: true,
                ..
            }) => BatchTile {
                mailbox: image.mailbox(),
                size: *size,
                over: DrawnOver::Nothing,
            },
            _ => panic!("drawn there"),
        })
        .collect();
    let sizes: Vec<_> = tiles.iter().map(|tile| tile.size.width).collect();
    assert_eq!(sizes, [64, 60]);
    assert!(page.viz.take_sent().is_empty());

    let mut kept = Kept::default();
    let mut batches = Vec::new();
    for msg in page.sent.take() {
        if let GpuRasterMsg::Draw(batch) = &msg {
            let (size, pixels) = kept.images.values().next().unwrap();
            let first = batches.len() as u8 + 1;
            assert_eq!(batch.tiles[..], [tiles[batches.len()]]);
            assert_eq!((*size, pixels[0]), (batch.tiles[0].size, first));
            assert!(pixels[1..].iter().all(|byte| *byte == 255));
            assert_eq!(kept.images.len(), 1);
            batches.push(words(batch));
        }
        kept.take(vec![msg]);
    }
    assert_eq!(batches.len(), 2);
}

/// A part of a tile that the CPU drew goes as one, even if it is of one color.
#[test]
fn what_the_cpu_drew_of_a_part_goes_whatever_it_is() {
    let mut page = Compositor::with_images(64 * 64 * 4);
    let part = TilePart {
        of: Mailbox(77),
        rect: gfx::Rect::new(0, 64, 64, 64),
    };
    let tile_size = Size::new(200, 128);
    let drawn = DrawnHere {
        part: Some(PartOfTile { part, tile_size }),
        ..drawn_here(64, 255)
    };
    let mut rastered = vec![None];
    let images = &page.viz.images;
    page.gpu
        .raster_pixels(Some(SINK), images, vec![(0, drawn)], &mut rastered);
    let Some(Rastered::Pixels { size, image, .. }) = &rastered[0] else {
        panic!("not drawn there");
    };
    assert_eq!(*size, tile_size);
    let tiles = page.sent.take().into_iter().find_map(|msg| match msg {
        GpuRasterMsg::Draw(batch) => Some(batch.tiles.to_vec()),
        _ => None,
    });
    let tile = BatchTile {
        mailbox: image.mailbox(),
        size: tile_size,
        over: DrawnOver::Part(part),
    };
    assert_eq!(tiles, Some(vec![tile]));
}

/// If they can't be sent, the GPU process draws no more tiles.
#[test]
fn a_tile_that_cant_be_sent_ends_it() {
    let mut page = Compositor::with_images(64 * 64 * 4);
    page.drawn(&[square(0)]);
    page.sent.take();
    let drawn = vec![(0, drawn_here(65, 1)), (1, drawn_here(64, 1))];
    let mut rastered = vec![None, None];
    let images = &page.viz.images;
    page.gpu
        .raster_pixels(Some(SINK), images, drawn, &mut rastered);
    assert!(rastered.iter().all(Option::is_none));
    assert!(!page.gpu.draws_for(Some(SINK)));
    assert!(page.sent.lets_go());
}

/// The next batch is the first of another recorder's once what was before may
/// not have been drawn: the glyphs it had are recorded again.
#[test]
fn a_batch_after_one_that_may_be_lost_is_the_first_of_another() {
    let mut page = Compositor::new();
    let lost: [fn(&mut GpuRaster); 3] = [
        |_| {},
        GpuRaster::lost_context,
        |gpu| {
            gpu.told(GpuRasterClientMsg::Off);
            gpu.told(ON);
        },
    ];
    for (n, then) in lost.into_iter().enumerate() {
        page.drawn(&[square(0)]);
        page.sent.take();
        then(&mut page.gpu);
        assert_eq!(page.sent.lets_go(), n > 0);
        page.drawn(&[square(0)]);
        assert_eq!(page.sent.batches()[0].first, n > 0);
    }
    // Nothing went: the GPU process has gone, and its context with it.
    page.sent.refused.store(1, Ordering::Relaxed);
    page.drawn(&[square(0)]);
    assert!(page.sent.take().is_empty());
    page.drawn(&[square(0)]);
    assert!(page.sent.batches()[0].first);
}

/// The glyph cache goes, here and there, when it is let go of: once, and the
/// next batch is the first of another.
#[test]
fn the_glyphs_are_let_go_of_once() {
    let mut page = Compositor::new();
    assert!(!page.gpu.has_glyphs());
    page.gpu.let_go();
    assert!(page.sent.take().is_empty(), "there were none");
    page.drawn(&[square(0)]);
    assert!(page.gpu.has_glyphs());
    page.sent.take();
    page.gpu.let_go();
    assert!(!page.gpu.has_glyphs());
    page.gpu.let_go();
    assert!(page.sent.lets_go());
    page.drawn(&[square(0)]);
    assert!(page.sent.batches()[0].first);
}

/// A recorder that breaks takes with it what it recorded since its last batch:
/// that is drawn by the CPU. What comes after is another's, but not time and
/// again: then the process draws its tiles itself, for good.
#[test]
fn a_page_that_breaks_its_recorders_is_the_cpus() {
    let mut page = Compositor::new();
    // Panics are caught, as in a release build.
    page.cache.fail_next_for_testing(0);
    for _ in 1..MAX_BROKEN {
        let jobs = [square(0), breaking(), square(1)];
        let drawn = page.drawn(&jobs);
        let is_drawn: Vec<_> = drawn.iter().map(Option::is_some).collect();
        assert_eq!(is_drawn, [false, false, true]);
        let batches = page.sent.batches();
        assert!(batches.len() == 1 && batches[0].first);
        let theirs = recorded(
            &mut TileRecorder::new(&limits(RasterRecorder::Tiles, 0)),
            &[&jobs[2]],
        );
        assert_eq!(words(&batches[0]), theirs);
        page.gpu.let_go();
        assert!(page.sent.lets_go());
    }
    page.drawn(&[square(0)]);
    page.sent.take();
    let drawn = page.drawn(&[square(0), breaking(), square(1)]);
    assert!(drawn.iter().all(Option::is_none));
    assert!(page.sent.lets_go());
    assert!(!page.gpu.told(ON), "for good");
    assert!(page.drawn(&[square(0)])[0].is_none());
    assert!(!page.gpu.has_glyphs() && page.sent.take().is_empty());
}

/// With the channel over (the renderer is ending) the tiles are nowhere, and
/// no more are recorded.
#[test]
fn with_the_channel_over_nothing_is_drawn() {
    let mut page = Compositor::new();
    page.sent.over.store(true, Ordering::Relaxed);
    let rastered = page.raster(&[square(0), picture(), square(1)]);
    assert!(matches!(
        rastered[..],
        [Some(Rastered::Gone), None, Some(Rastered::Gone)]
    ));
    assert!(page.raster(&[square(0)])[0].is_none());
    assert!(page.sent.batches().is_empty() && page.viz.take_sent().is_empty());
}

/// The images that a batch's tiles draw go before it, whole, in as many regions
/// as they fill; and only once, till nobody has them.
#[test]
fn images_go_before_the_tiles_that_draw_them() {
    let mut page = Compositor::with_images(16 << 20);
    let mut kept = Kept::default();
    // Over a region, a few rows, and as many as one region has no names for.
    let large = image(300, 400);
    let small = image(20, 30);
    let tiny: Vec<_> = (0..MAX_IMAGE_PARTS as u32).map(|_| image(1, 1)).collect();
    let jobs = [
        pictures(&[large.clone(), small.clone()]),
        square(0),
        pictures(&tiny),
    ];
    assert!(page.drawn(&jobs).iter().all(Option::is_some));
    assert_eq!(kept.take(page.sent.take()), (3, 1));
    let mut all: Vec<_> = tiny.iter().chain([&large, &small]).collect();
    assert!(kept.is(&all));

    assert!(page.drawn(&jobs).iter().all(Option::is_some));
    assert_eq!(kept.take(page.sent.take()), (0, 1));

    all.pop();
    drop((jobs, all));
    drop(tiny);
    page.drawn(&[square(1), pictures(std::slice::from_ref(&small))]);
    assert_eq!(kept.take(page.sent.take()), (0, 1));
    assert!(kept.is(&[&large, &small]));

    // Anew, it has none.
    page.gpu.let_go();
    page.drawn(&[pictures(std::slice::from_ref(&small))]);
    assert_eq!(kept.take(page.sent.take()), (1, 1));
    assert!(kept.is(&[&small]));
}

/// The pixels of an image go once the tiles that draw it did, in however many
/// batches; and stay where they weren't sent, for the CPU to draw.
#[test]
fn the_pixels_of_an_image_go_once_it_is_sent() {
    let mut page = Compositor::with_images(16 << 20);
    let picture = image(20, 30);
    let mut jobs: Vec<_> = (0..MAX_BATCH_TILES).map(square).collect();
    jobs.push(pictures(std::slice::from_ref(&picture)));
    jobs.insert(0, pictures(&[image(9, 9)]));
    assert!(page.drawn(&jobs).iter().all(Option::is_some));
    assert_eq!(Kept::default().take(page.sent.take()), (2, 2));
    assert_eq!(page.cache.image_cache_bytes(), 0);

    page.gpu.let_go();
    page.sent.take();
    page.sent.sent_before_refused(1);
    page.drawn(&[pictures(&[picture])]);
    assert_eq!(page.cache.image_cache_bytes(), 20 * 30 * 4);
}

/// The images stay within what the GPU process said that it keeps: others go
/// before those that take their place come, and a tile whose own don't fit is
/// the CPU's.
#[test]
fn images_stay_within_what_the_gpu_process_keeps() {
    let most = 2 * 100 * 100 * 4;
    let mut page = Compositor::with_images(most);
    let mut kept = Kept::default();
    let images: Vec<_> = (0..3).map(|_| image(100, 100)).collect();
    let picture = |at: usize| pictures(&images[at..=at]);
    assert!(page.drawn(&[picture(0), picture(1)])[1].is_some());
    kept.take(page.sent.take());
    assert!(kept.is(&[&images[0], &images[1]]));

    page.drawn(&[picture(1)]);
    page.drawn(&[picture(2)]);
    let sent = page.sent.take();
    assert!(matches!(
        sent[..],
        [
            GpuRasterMsg::Draw(_),
            GpuRasterMsg::LetGoOfImages(_),
            GpuRasterMsg::Images(_),
            GpuRasterMsg::Draw(_),
        ]
    ));
    kept.take(sent);
    assert!(kept.is(&[&images[1], &images[2]]));

    // No tile draws all three.
    let drawn = page.drawn(&[picture(0), picture(1), picture(2), pictures(&images)]);
    let is_drawn: Vec<_> = drawn.iter().map(Option::is_some).collect();
    assert_eq!(is_drawn, [true, true, true, false]);
    kept.take(page.sent.take());
    assert_eq!(kept.most, most);
}

/// Nothing builds on what the GPU process had, if it has gone as it is to let go of an image.
#[test]
fn what_lets_go_of_an_image_may_find_the_gpu_process_gone() {
    let mut page = Compositor::with_images(16 << 20);
    page.drawn(&[pictures(&[image(20, 30)])]);
    page.gpu.let_go_of_gone_images();
    assert!(page.gpu.has_glyphs());
    page.drawn(&[pictures(&[image(20, 30)])]);
    page.sent.take();
    page.sent.sent_before_refused(0);
    page.gpu.let_go_of_gone_images();
    assert!(!page.gpu.has_glyphs());
}

/// A tile with patterns, each so wide.
fn patterned(sides: impl IntoIterator<Item = usize>) -> RasterJob {
    let pattern = |side: usize| {
        let mut record = DisplayItemList::record();
        let flags = PaintFlags::fill(Color::BLACK);
        let rect = RectF::new(0.0, 0.0, 2.0, 2.0);
        record.push(PaintOp::DrawRect { rect, flags }, None);
        record.finalize();
        let size = SizeF::new(side as f32, side as f32);
        let shader = TiledShader {
            image: ShaderImage::Record {
                record: Arc::new(record),
                size,
            },
            tile: RectF::from_size(size),
            spacing: SizeF::new(0.0, 0.0),
            repeat_x: true,
            repeat_y: true,
            transform: gfx::Affine::IDENTITY,
            filter: FilterQuality::Low,
            decal: false,
        };
        PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 64.0, 64.0),
            flags: PaintFlags::shader(shader),
        }
    };
    job(sides.into_iter().map(pattern).collect())
}

/// What a tile's patterns repeat, its batch draws, and says where among its tiles;
/// more of them than a batch draws go in the one before it, which has no tile.
#[test]
fn a_batch_draws_what_its_patterns_repeat() {
    let mut page = Compositor::with_images(1 << 20);
    let mut kept = Kept::default();
    let jobs = [square(0), patterned([8, 9]), square(1), patterned([10])];
    assert!(page.drawn(&jobs).iter().all(Option::is_some));
    assert_eq!(kept.take(page.sent.take()), (0, 1));
    let drawn = std::mem::take(&mut kept.drawn);
    let drawn = drawn.iter().map(|image| (image.size.width, image.after));
    assert_eq!(drawn.collect::<Vec<_>>(), [(8, 1), (9, 1), (10, 3)]);
    assert!(page.drawn(&jobs).iter().all(Option::is_some));
    assert_eq!(kept.take(page.sent.take()), (0, 1));
    assert!(kept.drawn.is_empty());

    let many = patterned(1..=MAX_BATCH_IMAGES + 1);
    assert!(page.drawn(&[square(0), many])[1].is_some());
    let sent = page.sent.take();
    let batches = sent.iter().filter_map(|msg| match msg {
        GpuRasterMsg::Draw(batch) => Some((batch.tiles.len(), batch.images.len())),
        _ => None,
    });
    let batches: Vec<_> = batches.collect();
    assert_eq!(batches, [(1, MAX_BATCH_IMAGES), (1, 1)]);
    kept.take(sent);

    // Those that only the CPU has room for leave nothing behind but what is drawn.
    let far_too_many = patterned(1..=2 * MAX_BATCH_IMAGES + 1);
    assert!(page.drawn(&[far_too_many])[0].is_none());
    kept.take(page.sent.take());
    assert!(page.drawn(&[square(0)])[0].is_some());
    kept.take(page.sent.take());
}

/// An image that is yet to be decoded is left out of its tile, which says so.
#[test]
fn an_image_left_out_of_a_tile_is_told_of() {
    let mut page = Compositor::with_images(1 << 20);
    let coming = large_test_png(1);
    let jobs = [square(0), pictures(&[image(9, 9), coming.clone()])];
    let options = PlaybackOptions {
        skip_uncached_images: true,
    };
    let (images, cache) = (&page.viz.images, &page.cache);
    let rastered = page.gpu.raster(Some(SINK), images, cache, &jobs, options);
    let left_out = rastered.iter().map(|rastered| match rastered {
        Some(Rastered::Pixels { skipped, .. }) => {
            skipped.iter().map(|request| request.image.id).collect()
        }
        _ => panic!("drawn there"),
    });
    let left_out: Vec<Vec<_>> = left_out.collect();
    assert_eq!(left_out, [vec![], vec![coming.id]]);
    assert_eq!(Kept::default().take(page.sent.take()), (1, 1));

    assert!(page.drawn(&jobs[1..])[0].is_some());
    assert!(matches!(
        page.sent.take()[..],
        [GpuRasterMsg::Images(_), GpuRasterMsg::Draw(_)]
    ));
}

/// Once something isn't sent, as the GPU process has gone, nothing is that
/// builds on it, and the next batch begins anew.
#[test]
fn nothing_follows_what_the_gpu_process_wasnt_sent() {
    let mut page = Compositor::with_images(100 * 100 * 4);
    let picture = || pictures(&[image(100, 100)]);
    // What begins, what lets go of the image before, an image, a batch.
    for sent_before in 0..4 {
        page.gpu.let_go();
        if sent_before > 0 {
            page.drawn(&[picture()]);
        }
        page.sent.take();
        page.sent.sent_before_refused(sent_before.max(1) - 1);
        assert!(page.drawn(&[picture()])[0].is_some(), "nowhere, but drawn");
        assert_eq!(page.sent.take().len(), sent_before.max(1) - 1);
        assert_eq!(page.sent.refused.load(Ordering::Relaxed), 0);
        page.drawn(&[square(0)]);
        assert!(page.sent.batches()[0].first);
    }
}

/// Where a local root's frames go: the images each shows, or whether it asks for
/// one.
#[derive(Debug, PartialEq)]
enum ToViz {
    Frame(Vec<Mailbox>),
    Needs(bool),
}

struct Sink(FrameSinkId, Sender<ToViz>);

impl LayerTreeFrameSink for Sink {
    fn submit_compositor_frame(&mut self, _: LocalSurfaceId, frame: CompositorFrame) -> bool {
        let shown = frame.resource_list.iter();
        let shown = shown.map(|resource| resource.shared_image.mailbox);
        self.1.send(ToViz::Frame(shown.collect())).unwrap();
        true
    }

    fn set_needs_begin_frame(&mut self, needs: bool) {
        self.1.send(ToViz::Needs(needs)).unwrap();
    }

    fn frame_sink_id(&self) -> Option<FrameSinkId> {
        Some(self.0)
    }
}

/// A renderer process with a compositor thread.
struct Process {
    to_compositor: CompositorSender,
    gpu: Gpu,
    canvases: Arc<GpuCanvases>,
    /// What is sent for those.
    of_canvases: Gpu,
    pages: Vec<Page>,
    /// After the pages, whose last tasks are posted as they go.
    compositor: CompositorHandle,
}

struct Page {
    host: LayerTreeHost<ProxyMain>,
    sink: FrameSinkId,
    viz: FakeGpu,
    to_viz: Receiver<ToViz>,
}

/// How many tiles of a page are seen, of those that the CPU draws and of the
/// GPU process's.
const TILES: usize = 4;
const GPU_TILES: usize = 3;

/// A page that is as tall as is seen, or `height`.
fn page(height: f32) -> PictureLayer {
    let mut list = DisplayItemList::new();
    for at in 0..(height / 10.0) as u32 {
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(3.0, at as f32 * 10.0, 90.0, 5.0),
            flags: PaintFlags::fill(Color::BLACK),
        });
    }
    list.finalize();
    PictureLayer {
        id: LayerId(1),
        bounds: SizeF::new(100.0, height),
        display_list: Arc::new(list),
        contents_opaque: true,
        background_color: Color::WHITE,
        invalidation: None,
        properties: Default::default(),
    }
}

impl Process {
    fn new() -> Self {
        let gpu = Gpu::new();
        let (to_compositor, compositor) = crate::channel();
        let of_canvases = Gpu::of(RasterRecorder::Canvases);
        let canvases = GpuCanvases::new(of_canvases.link(), |_, _| None, |_| None, || ());
        let compositor = compositor
            .draw_tiles_by(gpu.link())
            .draw_canvases_by(canvases.clone());
        Self {
            to_compositor,
            gpu,
            canvases,
            of_canvases,
            pages: Vec::new(),
            compositor: CompositorHandle::spawn(compositor, 1, 0).unwrap(),
        }
    }

    /// Opens a page, and has it draw its first frame.
    fn open(&mut self) -> Vec<Mailbox> {
        self.open_with(page(100.0), true)
    }

    /// As [`Self::open`], of `layer`: with all of its tiles drawn before that
    /// frame, or only those that are seen.
    fn open_with(&mut self, layer: PictureLayer, waits_for_all: bool) -> Vec<Mailbox> {
        let number = u8::try_from(self.pages.len()).unwrap();
        let sink = FrameSinkId {
            sink_id: u32::from(number) + 1,
            ..SINK
        };
        let (told, to_viz) = crossbeam_channel::unbounded();
        let viz = FakeGpu::default();
        let mut host = LayerTreeHost::new_threaded(
            LocalFrameToken([number; 16]),
            LayerTreeSettings {
                default_tile_size: 64,
                gpu_tile_size: Size::new(120, 40),
                shared_images: viz.images.clone(),
                wait_for_all_pipeline_stages_before_draw: waits_for_all,
                ..LayerTreeSettings::default()
            },
            Box::new(Sink(sink, told)),
            &self.compositor,
            |_| {},
            crossbeam_channel::unbounded().0.into(),
        );
        host.set_viewport_rect_and_scale(Size::new(100, 100), 1.0, LocalSurfaceId::default());
        host.set_root_layer(layer);
        host.set_needs_begin_main_frame(true);
        let mut page = Page {
            host,
            sink,
            viz,
            to_viz,
        };
        assert_eq!(page.to_viz.recv_timeout(TIMEOUT), Ok(ToViz::Needs(true)));
        self.begin_frame(&page);
        page.host.commit(Vec::new());
        page.host.set_needs_begin_main_frame(false);
        self.settle();
        if page.to_viz.is_empty() {
            // It came past the time that the frame had for it: the next shows it.
            self.begin_frame(&page);
        }
        let shown = page.frame();
        self.pages.push(page);
        shown
    }

    fn begin_frame(&self, page: &Page) {
        let args = BeginFrameArgs {
            sequence: 1,
            frame_time: 16.0,
            interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
            seen_at: ipc::TimeTicks::now(),
        };
        let msg = CompositorFrameSinkClientMsg::OnBeginFrame(args);
        self.to_compositor.deliver_to_sink(page.sink, msg).unwrap();
    }

    /// The page asks to draw again, and does: what it shows.
    fn draws_again(&self, page: usize) -> Vec<Mailbox> {
        let page = &self.pages[page];
        assert_eq!(page.to_viz.recv_timeout(TIMEOUT), Ok(ToViz::Needs(true)));
        self.begin_frame(page);
        page.frame()
    }

    fn says(&self, msg: GpuRasterClientMsg) {
        self.to_compositor.deliver_gpu_raster(msg).unwrap();
    }

    /// Once all that the compositor thread was told is done.
    fn settle(&self) {
        let (done, is_done) = crossbeam_channel::bounded(1);
        let done = move || done.send(()).unwrap();
        assert!(self.compositor.post_barrier(done));
        is_done.recv_timeout(TIMEOUT).unwrap();
    }
}

impl Page {
    /// The images of the frame it draws, after which it wants no other.
    fn frame(&self) -> Vec<Mailbox> {
        let shown = match self.to_viz.recv_timeout(TIMEOUT) {
            Ok(ToViz::Frame(shown)) => shown,
            other => panic!("no frame, but {other:?}"),
        };
        assert_eq!(self.to_viz.recv_timeout(TIMEOUT), Ok(ToViz::Needs(false)));
        shown
    }
}

/// A page of tiles of 512 by 128 of the GPU process's, or of the CPU's of as
/// many, one below another and as wide as it is: two are seen, and one is near.
struct Tall {
    host: LayerTreeHost<()>,
    compositor: LayerTreeHostImpl,
    gpu: GpuRaster,
    sent: Gpu,
    viz: FakeGpu,
}

/// How far apart its rows start, but for the first.
const ROW: f32 = 126.0;

/// What it is to draw a tile with, and what of it: all, or where of which
/// before.
type Drawn = (Mailbox, Option<(gfx::Rect, Mailbox)>);

impl Tall {
    fn new(gpu_draws: bool) -> Self {
        let (sent, viz) = (Gpu::new(), FakeGpu::default());
        let mut gpu = GpuRaster::new(Some(sent.link()), None);
        gpu.told(ON);
        if !gpu_draws {
            gpu.told(GpuRasterClientMsg::Off);
        }
        let tile_size = Size::new(512, 128);
        let settings = LayerTreeSettings {
            default_tile_size: 128,
            gpu_tile_size: tile_size,
            shared_images: viz.images.clone(),
            ..LayerTreeSettings::default()
        };
        let sink = Box::new(Sink(SINK, crossbeam_channel::unbounded().0));
        let mut host = LayerTreeHost::with_proxy(());
        host.set_viewport_rect_and_scale(Size::new(500, 200), 1.0, LocalSurfaceId::default());
        Self {
            host,
            compositor: LayerTreeHostImpl::new(settings, sink),
            gpu,
            sent,
            viz,
        }
    }

    /// It is this now, what changed of it being `changed`.
    fn commit(&mut self, list: &Arc<DisplayItemList>, changed: Option<&[RectF]>) {
        self.host.set_root_layer(PictureLayer {
            bounds: SizeF::new(500.0, 370.0),
            display_list: list.clone(),
            invalidation: changed.map(Arc::from),
            ..page(0.0)
        });
        let state = self.host.take_commit_state().unwrap();
        self.compositor.commit(state);
    }

    /// Draws the tiles that are seen, and then the others: what the GPU process
    /// is sent of each.
    fn draw(&mut self) -> [Vec<Drawn>; 2] {
        self.compositor.prepare_tiles_visible(&mut self.gpu);
        self.compositor.activate();
        let seen = self.drawn();
        self.compositor.prepare_tiles(&mut self.gpu);
        [seen, self.drawn()]
    }

    fn drawn(&self) -> Vec<Drawn> {
        let batches = self.sent.batches();
        let tiles = batches.iter().flat_map(|batch| batch.tiles.iter());
        let drawn = |tile: &BatchTile| {
            assert_eq!(tile.size.width, 500);
            (tile.mailbox, part_of(tile).map(|part| (part.rect, part.of)))
        };
        tiles.map(drawn).collect()
    }

    /// All of it is drawn: its three tiles.
    fn draw_whole(&mut self) -> [Mailbox; 3] {
        let [seen, near] = self.draw();
        let drawn: Vec<_> = seen.into_iter().chain(near).collect();
        let drawn: [_; 3] = drawn.try_into().unwrap();
        drawn.map(|(tile, part)| {
            assert_eq!(part, None);
            tile
        })
    }
}

/// Lines across it, and a square where it is said.
fn lines(square: (f32, f32)) -> Arc<DisplayItemList> {
    let mut list = DisplayItemList::new();
    let lines = (0..37).map(|at| RectF::new(3.0, at as f32 * 10.0, 490.0, 5.0));
    let square = RectF::new(square.0, square.1, 10.0, 10.0);
    for rect in lines.chain([square]) {
        list.push_op(PaintOp::DrawRect {
            rect,
            flags: PaintFlags::fill(Color::BLACK),
        });
    }
    list.finalize();
    Arc::new(list)
}

/// [`lines`], and `image` over them at `dst`.
fn lines_and(image: ImageData, dst: RectF) -> Arc<DisplayItemList> {
    let mut list = DisplayItemList::new();
    for op in lines((20.0, 20.0)).ops() {
        list.push_op(op.clone());
    }
    list.push_op(PaintOp::DrawImage {
        image,
        src: None,
        dst,
        filter: FilterQuality::Low,
        flags: None,
    });
    list.finalize();
    Arc::new(list)
}

/// Of a tile only what changed is drawn again, a texel around it as well, in steps
/// of 64: the rest is what the tile was, which is let go of once that is sent. The
/// words are for no more than that.
#[test]
fn only_what_changed_of_a_tile_is_drawn_again() {
    let mut page = Tall::new(true);
    page.commit(&lines((20.0, 20.0)), None);
    let before = page.draw_whole();
    // In the first two, over an edge of a step in the one: the second starts a
    // texel above its first row.
    let after = lines((190.0, 150.0));
    let changed = [
        RectF::new(20.0, 20.0, 10.0, 10.0),
        RectF::new(190.0, 150.0, 10.0, 10.0),
    ];
    page.commit(&after, Some(&changed));
    assert!(page.viz.destroyed().is_empty());
    page.compositor.prepare_tiles_visible(&mut page.gpu);
    assert_eq!(page.viz.destroyed(), before[..2]);
    let batches = page.sent.batches();
    let [batch] = &batches[..] else {
        panic!("{batches:?}");
    };
    let rects = [
        gfx::Rect::new(0, 0, 64, 64),
        gfx::Rect::new(128, 0, 128, 64),
    ];
    let tiles = [0, 1].map(|at| (Size::new(500, 128), rects[at], before[at]));
    let of = |tile: &BatchTile| {
        let TilePart { of, rect } = part_of(tile).unwrap();
        (tile.size, rect, of)
    };
    assert!(batch.tiles.iter().map(of).eq(tiles));

    let whole = job(Vec::new());
    let jobs = [0, 1].map(|at| {
        let params = PlaybackParams {
            content_rect: rects[at].to_f32().offset(0.0, at as f32 * ROW),
            ..whole.params
        };
        RasterJob {
            ops: raster::ops_for(&after, &params),
            list: after.clone(),
            params,
            ..job(Vec::new())
        }
    });
    let mut recorder = TileRecorder::new(&limits(RasterRecorder::Tiles, 0));
    recorded(&mut recorder, &[&whole]);
    let expected = recorded(&mut recorder, &[&jobs[0], &jobs[1]]);
    assert_eq!(words(batch).len(), expected.len());
    assert_eq!(words(batch), expected);

    page.compositor.activate();
    // Nothing is left to draw, and nothing changes what they are.
    page.compositor.prepare_tiles(&mut page.gpu);
    assert!(page.drawn().is_empty());
    page.commit(&after, Some(&changed));
    assert_eq!(page.draw(), [Vec::new(), Vec::new()], "the same list");
}

/// What changed of a tile that isn't drawn yet since it did is drawn with what
/// changed first, over what it was before that. Till then that is held.
#[test]
fn what_changed_before_a_tile_is_drawn_is_drawn_at_once() {
    let mut page = Tall::new(true);
    page.commit(&lines((20.0, 20.0)), None);
    let before = page.draw_whole();
    let held = page.compositor.tile_memory();
    let first = [100.0, 20.0].map(|x| RectF::new(x, 20.0, 10.0, 10.0));
    page.commit(&lines((100.0, 20.0)), Some(&first));
    let second = RectF::new(20.0, 100.0, 10.0, 10.0);
    page.commit(&lines((200.0, 20.0)), Some(&[second]));
    // This doesn't touch it.
    let below = RectF::new(20.0, ROW * 2.0 + 20.0, 10.0, 10.0);
    page.commit(&lines((300.0, 20.0)), Some(&[below]));
    page.compositor.prepare_tiles_visible(&mut page.gpu);
    assert_eq!(page.compositor.tiles_prepared().parts, 1);
    page.compositor.activate();
    let drawn = page.drawn();
    let rect = gfx::Rect::new(0, 0, 128, 128);
    assert!(matches!(drawn[..], [(_, Some(part))] if part == (rect, before[0])));
    // The one that isn't seen is as it was yet.
    assert_eq!(page.viz.destroyed(), [before[0]]);
    assert_eq!(page.compositor.tile_memory(), held);

    // Nor is it lost as another commit comes by.
    page.commit(&lines((310.0, 20.0)), Some(&[]));
    let [seen, near] = page.draw();
    assert!(seen.is_empty());
    let rect = gfx::Rect::new(0, 0, 64, 64);
    assert!(matches!(near[..], [(_, Some(part))] if part == (rect, before[2])));
    assert_eq!(page.viz.destroyed(), [before[0], before[2]]);
}

/// All of a tile is drawn where most of it changed, where it is of another size,
/// and where what it was is gone.
#[test]
fn all_of_a_tile_is_drawn_where_little_of_it_would_stay() {
    let changed = RectF::new(20.0, 20.0, 10.0, 10.0);
    let is_whole = |drawn: [Vec<Drawn>; 2]| {
        let [seen, near] = drawn;
        assert!(near.is_empty());
        matches!(seen[..], [(_, None)])
    };
    let mut page = Tall::new(true);
    page.commit(&lines((20.0, 20.0)), None);
    let before = page.draw_whole();
    let most = RectF::new(20.0, 20.0, 300.0, 10.0);
    page.commit(&lines((30.0, 20.0)), Some(&[most]));
    assert!(!is_whole(page.draw()), "320 of 500 by a half");
    let most = RectF::new(20.0, ROW + 20.0, 300.0, 60.0);
    page.commit(&lines((40.0, 20.0)), Some(&[changed, most]));
    let [seen, _] = page.draw();
    let [(first, Some((_, was))), (_, None)] = seen[..] else {
        panic!("{seen:?}");
    };
    // What isn't needed goes before they are drawn.
    assert_eq!(page.viz.destroyed(), [before[0], before[1], was]);
    let below = RectF::new(20.0, ROW * 2.0 + 20.0, 10.0, 10.0);
    page.commit(&Arc::default(), Some(&[below]));
    assert_eq!(page.draw(), [Vec::new(), Vec::new()], "of one color");
    assert_eq!(page.viz.destroyed()[3..], [before[2]]);
    page.commit(&lines((40.0, 20.0)), Some(&[below]));
    let [_, near] = page.draw();
    assert!(matches!(near[..], [(_, None)]), "nothing is under it");
    assert!(!page.viz.destroyed().contains(&first));

    page.commit(&lines((50.0, 20.0)), Some(&[changed]));
    page.compositor.release_tile_resources();
    page.gpu.lost_context();
    page.sent.take();
    let [seen, near] = page.draw();
    assert!(seen.iter().chain(&near).all(|(_, part)| part.is_none()));
    assert_eq!((seen.len(), near.len()), (2, 1));

    page.commit(&Arc::default(), Some(&[changed]));
    assert_eq!(page.draw(), [Vec::new(), Vec::new()], "of one color");
    let alive = page.compositor.tile_memory().total().images;
    assert_eq!(alive, 2, "what it was goes");
}

/// Where a tile and what it was don't both fit, all of it is drawn, once that is
/// gone.
#[test]
fn a_whole_tile_is_drawn_where_there_is_no_room_for_two() {
    let changed = [0.0, ROW].map(|y| RectF::new(20.0, y + 20.0, 10.0, 10.0));
    for (images, wholes) in [(5, [false, false]), (4, [false, true]), (3, [true, true])] {
        let mut page = Tall::new(true);
        page.commit(&lines((20.0, 20.0)), None);
        let before = page.draw_whole();
        page.compositor.set_tile_image_limit(images);
        page.commit(&lines((30.0, 20.0)), Some(&changed));
        let [seen, near] = page.draw();
        let drawn: Vec<_> = seen.iter().map(|(_, part)| part.is_none()).collect();
        assert_eq!(drawn, wholes, "{images}");
        assert!(near.is_empty());
        // Those drawn whole went before the others.
        let gone = page.viz.destroyed();
        let first = if wholes == [false, true] {
            before[1]
        } else {
            before[0]
        };
        assert_eq!((gone[0], gone.len()), (first, 2));
    }
}

/// What a tile that isn't seen was goes with the first that there is no room for.
#[test]
fn what_a_tile_was_goes_where_there_is_no_room() {
    let mut page = Tall::new(true);
    page.commit(&lines((20.0, 20.0)), None);
    let before = page.draw_whole();
    page.compositor.set_tile_image_limit(2);
    let below = RectF::new(20.0, ROW * 2.0 + 20.0, 10.0, 10.0);
    page.commit(&lines((30.0, 20.0)), Some(&[below]));
    assert_eq!(page.draw(), [Vec::new(), Vec::new()]);
    assert_eq!(page.viz.destroyed(), [before[2]]);
    page.compositor.set_tile_image_limit(3);
    page.commit(&lines((40.0, 20.0)), Some(&[]));
    let [_, near] = page.draw();
    assert!(matches!(near[..], [(_, None)]));
}

/// The CPU draws all of its tiles, and nothing of a tile that the other drew is
/// kept as it begins to, nor the other way about.
#[test]
fn the_cpu_draws_whole_tiles() {
    let changed = RectF::new(20.0, 20.0, 10.0, 10.0);
    let mut page = Tall::new(false);
    page.commit(&lines((20.0, 20.0)), None);
    assert_eq!(page.draw(), [Vec::new(), Vec::new()]);
    let made = page.viz.made();
    page.commit(&lines((30.0, 20.0)), Some(&[changed]));
    page.compositor.prepare_tiles_visible(&mut page.gpu);
    assert_eq!(page.viz.made(), made + 1);
    assert_eq!(page.compositor.tiles_prepared().parts, 0);
    page.gpu.told(ON);
    page.commit(&lines((40.0, 20.0)), Some(&[changed]));
    let before = page.draw_whole();
    assert_eq!(page.viz.made(), made + 1);

    page.commit(&lines((50.0, 20.0)), Some(&[changed]));
    page.gpu.told(GpuRasterClientMsg::Off);
    assert!(page.sent.take().len() == 1, "it lets go");
    assert_eq!(page.draw(), [Vec::new(), Vec::new()]);
    let destroyed = page.viz.destroyed();
    assert!(before.iter().all(|tile| destroyed.contains(tile)));
}

/// For a part of a tile the images that are drawn there are decoded, not those of
/// the rest; and what the tile was is held as they are.
#[test]
fn a_part_needs_no_more_than_its_own_images() {
    let mut page = Tall::new(true);
    page.commit(&lines((20.0, 20.0)), None);
    let before = page.draw_whole();
    let held = page.compositor.tile_memory();
    let below = |x: f32| RectF::new(x, ROW * 2.0 + 20.0, 64.0, 64.0);
    let png = large_test_png(1);
    let mut idle = |changed: f32| {
        let list = lines_and(png.clone(), below(400.0));
        page.commit(&list, Some(&[below(changed)]));
        page.compositor.prepare_tiles_visible(&mut page.gpu);
        page.compositor.activate();
        assert!(page.drawn().is_empty());
        let none = HashSet::new();
        let images = (page.compositor).prepare_prepaint_chunk_or_collect_images(
            4,
            Some(&none),
            &mut page.gpu,
        );
        (
            images.len(),
            page.drawn().len(),
            page.compositor.tile_memory(),
        )
    };
    assert_eq!(idle(100.0), (0, 1, held));
    assert_eq!(idle(400.0), (1, 0, held));
    assert_eq!(page.viz.destroyed(), [before[2]]);
}

/// What only the CPU draws of a part is the image of that part.
#[test]
fn the_cpu_draws_no_more_of_a_tile_than_the_part() {
    let mut page = Tall::new(true);
    page.gpu.told(GpuRasterClientMsg::On {
        image_bytes: 64 * 64 * 4,
        canvas_bytes: 0,
    });
    page.commit(&lines((20.0, 20.0)), None);
    let before = page.draw_whole();
    // Larger than all that the GPU process keeps.
    let list = lines_and(image(100, 100), RectF::new(0.0, 0.0, 100.0, 100.0));
    let changed = RectF::new(5.0, 5.0, 40.0, 40.0);
    page.commit(&list, Some(&[changed]));
    page.compositor.prepare_tiles_visible(&mut page.gpu);
    let sent = page.sent.take();
    let [GpuRasterMsg::Images(images), GpuRasterMsg::Draw(batch)] = &sent[..] else {
        panic!("{sent:?}");
    };
    let sizes: Vec<_> = images.parts.iter().map(|part| part.size).collect();
    assert_eq!(sizes, [Size::new(64, 64)]);
    let rect = gfx::Rect::new(0, 0, 64, 64);
    let of = before[0];
    let part = Some(TilePart { of, rect });
    assert!(batch.tiles.iter().map(part_of).eq([part]));
}

/// What is drawn of `tile`, if it isn't all of it.
fn part_of(tile: &BatchTile) -> Option<TilePart> {
    match tile.over {
        DrawnOver::Nothing => None,
        DrawnOver::Part(part) => Some(part),
        DrawnOver::Picture(_) => panic!("a tile over a canvas's picture"),
    }
}

fn mailboxes(batches: &[Batch]) -> Vec<Mailbox> {
    let tiles = batches.iter().flat_map(|batch| batch.tiles.iter());
    tiles.map(|tile| tile.mailbox).collect()
}

/// The CPU draws a page till the GPU process says that it does; then its next
/// frame has every tile drawn by it, and those after a GPU process has gone have
/// them drawn by the CPU, till the next says so.
#[test]
fn a_page_is_drawn_again_at_once_as_the_gpu_process_begins_to() {
    let mut process = Process::new();
    process.says(GpuRasterClientMsg::Off);
    let by_cpu = process.open();
    assert_eq!((by_cpu.len(), process.pages[0].viz.made()), (TILES, TILES));
    assert!(process.gpu.take().is_empty());

    process.says(ON);
    let by_gpu = process.draws_again(0);
    let batches = process.gpu.batches();
    assert!(batches.len() == 1 && batches[0].first);
    assert_eq!(batches[0].sink, Some(process.pages[0].sink));
    assert_eq!(mailboxes(&batches), by_gpu);
    // As wide as the page, and one row of each beside the next's.
    let sizes: Vec<_> = batches[0].tiles.iter().map(|tile| tile.size).collect();
    let sizes_are = [40, 40, 24].map(|height| Size::new(100, height));
    assert_eq!(sizes, sizes_are);
    assert_eq!(process.pages[0].viz.made(), TILES, "none by the CPU");
    assert_eq!(process.pages[0].viz.destroyed(), by_cpu);

    let lost = CompositorMsg::ContextLost;
    process.to_compositor.deliver(None, lost).unwrap();
    process.draws_again(0);
    assert_eq!(process.pages[0].viz.made(), 2 * TILES);
    assert!(process.gpu.lets_go());

    process.says(ON);
    let by_gpu = process.draws_again(0);
    let batches = process.gpu.batches();
    assert!(batches[0].first);
    assert_eq!(mailboxes(&batches), by_gpu);

    // The device was lost: it says so of all, and each is told.
    process.says(GpuRasterClientMsg::Off);
    process.settle();
    assert!(process.pages[0].to_viz.is_empty(), "till it is told");
}

/// The tiles that aren't seen yet are drawn by the GPU process as well, once
/// those that are have been.
#[test]
fn what_isnt_seen_yet_is_drawn_by_the_gpu_process_too() {
    let mut process = Process::new();
    process.says(ON);
    let shown = process.open_with(page(200.0), false);
    assert_eq!(shown.len(), GPU_TILES);
    let mut drawn = Vec::new();
    let start = Instant::now();
    // Rows of 40.
    while drawn.len() < 6 {
        assert!(start.elapsed() < TIMEOUT, "{drawn:?}");
        process.settle();
        drawn.extend(mailboxes(&process.gpu.batches()));
    }
    assert_eq!(drawn[..GPU_TILES], shown);
    assert_eq!(process.pages[0].viz.made(), 0);
}

/// A page with a picture in its first two tiles that is larger than all that
/// the GPU process keeps, though a tile isn't.
fn page_of_a_large_picture() -> (PictureLayer, GpuRasterClientMsg) {
    let mut layer = page(100.0);
    let mut list = DisplayItemList::new();
    list.push_op(PaintOp::DrawImage {
        image: image(100, 100),
        src: None,
        dst: RectF::new(0.0, 0.0, 100.0, 60.0),
        filter: FilterQuality::Low,
        flags: None,
    });
    for op in layer.display_list.ops() {
        list.push_op(op.clone());
    }
    list.finalize();
    layer.display_list = Arc::new(list);
    let image_bytes = 100 * 100 * 4 - 1;
    (
        layer,
        GpuRasterClientMsg::On {
            image_bytes,
            canvas_bytes: 0,
        },
    )
}

/// Tiles that only the CPU draws are drawn by it, and shown as the others are. What they
/// were sent as is let go of with the next, and the last's as the frame is drawn.
#[test]
fn tiles_of_the_cpus_are_the_gpu_processs_to_show() {
    let mut process = Process::new();
    let (layer, on) = page_of_a_large_picture();
    process.says(on);
    let shown = process.open_with(layer, true);
    let sent = process.gpu.take();
    let mut drawn = Vec::new();
    let mut kept = Kept::default();
    for msg in sent {
        if let GpuRasterMsg::Draw(batch) = &msg {
            drawn.push((batch.tiles.len(), kept.images.len()));
            let size = Size::new(100, 40);
            assert!(kept.images.values().all(|image| image.0 == size));
        }
        kept.take(vec![msg]);
    }
    // As many at a time as there are threads to draw them on.
    assert_eq!(drawn, [(1, 0), (1, 1), (1, 1)]);
    assert!(kept.images.is_empty());
    assert_eq!(shown.len(), GPU_TILES);
    assert_eq!(process.pages[0].viz.made(), 0);
}

/// Where not even that can be, all of the page is drawn by the CPU, in tiles of
/// its size: in the frame that was to show the others.
#[test]
fn a_page_is_the_cpus_at_once_when_the_gpu_process_draws_no_more() {
    let mut process = Process::new();
    process.says(ON);
    let (layer, _) = page_of_a_large_picture();
    let shown = process.open_with(layer, true);
    assert_eq!((shown.len(), process.pages[0].viz.made()), (TILES, TILES));
    let made: Vec<_> = process.pages[0].viz.created();
    assert!(made.iter().map(|(mailbox, _)| *mailbox).eq(shown));
    // What was drawn before that is let go of.
    let sent = process.gpu.take();
    assert!(matches!(sent.last(), Some(GpuRasterMsg::LetGo)));
}

/// Nothing is drawn again of a page that has no tiles but of one color.
#[test]
fn a_page_of_one_color_stays_as_it_is() {
    let mut process = Process::new();
    let mut plain = page(100.0);
    plain.display_list = Arc::default();
    assert!(process.open_with(plain, true).is_empty());
    process.says(ON);
    process.settle();
    assert!(process.pages[0].to_viz.is_empty());
    assert!(process.gpu.take().is_empty());
}

/// A page that has drawn nothing yet has nothing to draw again: its first frame
/// is by the GPU process.
#[test]
fn the_first_frame_is_the_gpu_processs_if_it_draws_already() {
    let mut process = Process::new();
    process.says(ON);
    let shown = process.open();
    assert_eq!(mailboxes(&process.gpu.batches()), shown);
    assert_eq!(process.pages[0].viz.made(), 0);
}

/// An image goes in the GPU process with the frame after the last that shows it, though no
/// tile is drawn for that: a canvas that the CPU drew at first is the GPU process's then.
#[test]
fn an_image_nobody_has_goes_though_no_tile_is_drawn() {
    let mut process = Process::new();
    process.says(GpuRasterClientMsg::On {
        image_bytes: 16 << 20,
        canvas_bytes: 0,
    });
    let picture = || PictureLayer {
        id: LayerId(2),
        display_list: lines_and(image(30, 30), RectF::new(0.0, 0.0, 30.0, 30.0)),
        contents_opaque: false,
        background_color: Color::TRANSPARENT,
        ..page(40.0)
    };
    // The same each time, so that its tiles stay as they are.
    let below = page(100.0);
    process.open_with(below.clone(), true);
    let mut kept = Kept::default();
    kept.take(process.gpu.take());
    assert!(kept.images.is_empty());

    let show = |process: &mut Process, layers: Vec<PictureLayer>| {
        let page = &mut process.pages[0];
        page.host
            .set_layers(layers, crate::PropertyTrees::default());
        page.host.set_needs_begin_main_frame(true);
        assert_eq!(page.to_viz.recv_timeout(TIMEOUT), Ok(ToViz::Needs(true)));
        process.begin_frame(&process.pages[0]);
        let page = &mut process.pages[0];
        page.host.commit(Vec::new());
        page.host.set_needs_begin_main_frame(false);
        process.settle();
        let page = &process.pages[0];
        if page.to_viz.is_empty() {
            // As in `open_with`.
            process.begin_frame(page);
        }
        page.frame();
        process.settle();
        process.gpu.take()
    };
    kept.take(show(&mut process, vec![below.clone(), picture()]));
    assert_eq!(kept.images.len(), 1);
    let sent = show(&mut process, vec![below.clone()]);
    assert!(
        matches!(sent[..], [GpuRasterMsg::LetGoOfImages(_)]),
        "{sent:?}"
    );
    kept.take(sent);
    assert!(kept.images.is_empty());
    assert!(show(&mut process, vec![below.clone()]).is_empty());
}

/// The pages of a process have one glyph cache: a batch of one builds on
/// another's. It is let go of when none of them is shown, or there. A page whose
/// context is lost draws with a new one.
#[test]
fn the_pages_of_a_process_share_its_glyph_cache_while_one_is_shown() {
    let mut process = Process::new();
    process.says(ON);
    process.open();
    process.open();
    let batches = process.gpu.batches();
    let of: Vec<_> = batches
        .iter()
        .map(|batch| (batch.sink, batch.first))
        .collect();
    let sinks = [process.pages[0].sink, process.pages[1].sink];
    assert_eq!(of, [(Some(sinks[0]), true), (Some(sinks[1]), false)]);

    let lost = CompositorFrameSinkClientMsg::ContextLost;
    process
        .to_compositor
        .deliver_to_sink(sinks[1], lost)
        .unwrap();
    process.settle();
    assert!(process.gpu.lets_go());
    process.draws_again(1);
    assert!(process.gpu.batches()[0].first);

    process.pages[0].host.set_visible(false);
    process.settle();
    assert!(process.gpu.take().is_empty(), "the other is shown");
    process.pages[1].host.set_visible(false);
    process.settle();
    assert!(process.gpu.lets_go());

    process.pages[0].host.set_visible(true);
    process.draws_again(0);
    assert!(process.gpu.batches()[0].first);
    process.pages.clear();
    process.settle();
    assert!(process.gpu.lets_go());
}

/// What the canvases of a process are drawn with goes too as none of its pages is shown any
/// more, and their pictures stay. One that is drawn on all the same begins anew, and keeps
/// that.
#[test]
fn what_canvases_are_drawn_with_goes_as_the_last_page_is_hidden() {
    let mut process = Process::new();
    process.says(GpuRasterClientMsg::On {
        image_bytes: 0,
        canvas_bytes: 1 << 30,
    });
    process.open();
    process.open();
    let canvas = process.canvases.canvas(Size::new(128, 128)).unwrap();
    let draws = || {
        let (image, picture) = canvas.next_picture();
        let canvas = crate::CanvasToDraw {
            picture,
            over: None,
            ops: vec![PaintOp::DrawRect {
                rect: RectF::new(3.0, 3.0, 90.0, 5.0),
                flags: PaintFlags::fill(Color::BLACK),
            }],
            opaque: true,
        };
        let cache = RasterCache::default();
        process.canvases.draw(vec![canvas], &cache);
        image
    };
    let _shown = draws();
    assert!(process.of_canvases.batches()[0].first);
    process.pages[0].host.set_visible(false);
    process.settle();
    assert!(process.of_canvases.take().is_empty(), "the other is shown");
    process.pages[1].host.set_visible(false);
    process.settle();
    assert!(process.of_canvases.lets_go());

    let _drawn = draws();
    assert!(process.of_canvases.batches()[0].first);
    process.pages[0].host.set_needs_begin_main_frame(true);
    process.settle();
    assert!(process.of_canvases.take().is_empty());
}

/// And as the last is hidden later, since a canvas of its is on its way.
#[test]
fn what_canvases_are_drawn_with_goes_as_the_last_page_is_hidden_late() {
    let mut process = Process::new();
    process.says(GpuRasterClientMsg::On {
        image_bytes: 0,
        canvas_bytes: 1 << 30,
    });
    process.open_with(page(100.0), false);
    let size = Size::new(128, 128);
    let canvas = process.canvases.canvas(size).unwrap();
    let (_shown, picture) = canvas.next_picture();
    let drawn = crate::CanvasToDraw {
        picture,
        over: None,
        ops: Vec::new(),
        opaque: true,
    };
    process.canvases.draw(vec![drawn], &RasterCache::default());
    assert_eq!(process.of_canvases.batches().len(), 1);

    let (image, to_come) = process.canvases.to_come(());
    let texture = TextureLayer {
        id: LayerId(2),
        bounds: size.to_f32(),
        texture: Some(Texture::Image { image, size }),
        nearest_neighbor: false,
        properties: Default::default(),
    };
    let shown = &mut process.pages[0];
    let layers = [Layer::from(page(100.0)), Layer::Texture(texture)];
    shown.host.set_layers(layers, Default::default());
    shown.host.set_needs_begin_main_frame(true);
    assert_eq!(shown.to_viz.recv_timeout(TIMEOUT), Ok(ToViz::Needs(true)));
    process.begin_frame(&process.pages[0]);
    process.pages[0].host.commit(Vec::new());
    process.pages[0].host.set_visible(false);
    process.settle();
    assert!(process.of_canvases.take().is_empty(), "it is shown yet");
    drop(to_come);
    process.settle();
    assert!(process.of_canvases.lets_go());
}
