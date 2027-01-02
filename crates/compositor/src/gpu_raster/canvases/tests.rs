//! What canvases are recorded as and the GPU process is sent, with none there: what it
//! draws of that is Viz's to test, and what a recording says is `raster`'s.

use std::sync::Weak;

use compositor_paint::{BlendMode, PaintFlags};
use gfx::{Color, ImageGenerator, RRectF, RectF, SizeF};
use protocol::gpu_raster::{
    GpuRasterMsg, MAX_BATCH_BYTES, MAX_BATCH_LENT, MAX_BATCH_REGIONS, MAX_BATCH_VIDEOS, ToGpuRaster,
};
use protocol::viz::{
    Mailbox, SharedImage, SharedImageOf, VideoDecoderId, YuvColorSpace, YuvMatrix, YuvRange,
};
use raster::{GpuRasterLimits, TileRecorder};

use super::*;
use crate::SharedImages;
use crate::gpu_raster::limits;
use crate::gpu_raster::tests::{Batch, Gpu, gradient_ops, words};
use protocol::webgl::{WebGlContextId, WebGlPictureId};

const IMAGE_BYTES: u64 = 1 << 20;

const ON: GpuRasterClientMsg = GpuRasterClientMsg::On {
    image_bytes: IMAGE_BYTES,
    canvas_bytes: 1 << 30,
};

/// The least that is drawn there.
const LEAST: Size = Size::new(128, 128);

/// The canvases of a page, with a GPU process that draws them.
struct Page {
    canvases: Arc<GpuCanvases>,
    /// One that it has.
    webgl: CanvasesOfWebGl,
    sent: Gpu,
    cache: RasterCache,
}

impl Page {
    fn new() -> Self {
        Self::told(ON)
    }

    fn told(msg: GpuRasterClientMsg) -> Self {
        Self::that_reads(msg, |_, _| None)
    }

    fn that_reads(
        msg: GpuRasterClientMsg,
        read: impl Fn(CanvasRead, Size) -> Option<Vec<u8>> + Send + Sync + 'static,
    ) -> Self {
        Self::with(msg, read, |_| None)
    }

    fn with(
        msg: GpuRasterClientMsg,
        read: impl Fn(CanvasRead, Size) -> Option<Vec<u8>> + Send + Sync + 'static,
        video: impl Fn(&ImageData) -> Option<VideoOnGpu> + Send + Sync + 'static,
    ) -> Self {
        let sent = Gpu::of(RasterRecorder::Canvases);
        let canvases = GpuCanvases::new(sent.link(), read, video, || ());
        canvases.told(msg);
        Self {
            webgl: CanvasesOfWebGl::new(Arc::clone(&canvases)),
            canvases,
            sent,
            cache: RasterCache::default(),
        }
    }

    fn canvas(&self, size: Size) -> Canvas {
        Canvas {
            gpu: self.canvases.canvas(size).expect("one for the GPU"),
            picture: None,
        }
    }

    fn draw(&self, canvases: Vec<CanvasToDraw>) {
        self.canvases.draw(canvases, &self.cache);
    }

    /// The batches sent since last asked, each as the GPU process takes it.
    fn batches(&self) -> Vec<Batch> {
        self.sent.batches()
    }
}

struct Canvas {
    gpu: GpuCanvas,
    picture: Option<ClientSharedImage>,
}

impl Canvas {
    /// What `ops` draw on it.
    fn drawn(&mut self, ops: Vec<PaintOp>) -> CanvasToDraw {
        let (image, picture) = self.gpu.next_picture();
        CanvasToDraw {
            picture,
            over: self.picture.replace(image),
            ops,
            opaque: false,
        }
    }

    fn picture(&self) -> &ClientSharedImage {
        self.picture.as_ref().expect("drawn")
    }

    /// Whether what it shows was sent, or never will be.
    fn is_settled(&self) -> bool {
        !self.picture().when_sent(|| ())
    }
}

/// A square no other is as.
fn square(at: u8) -> Vec<PaintOp> {
    vec![PaintOp::DrawRect {
        rect: RectF::new(at.into(), 3.0, 10.0, 10.0),
        flags: PaintFlags::fill(Color::rgb(at, 0, 0)),
    }]
}

/// Many round things: about 160,000 are as much as a batch has room for.
fn dots(count: usize) -> Vec<PaintOp> {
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
    (0..count).map(dot).collect()
}

/// What a recorder of canvases makes of each of `drawings`, one after the other, as a batch
/// of its own: nothing of what is too much for one.
fn recorded(drawings: &[CanvasDrawing<'_>]) -> Vec<Vec<u32>> {
    let limits = limits(RasterRecorder::Canvases, IMAGE_BYTES as usize);
    let (mut recorder, cache) = (TileRecorder::new(&limits), RasterCache::default());
    let mut batch = |drawing| {
        if let Err(why) = recorder.record_canvas(0, drawing, &cache) {
            assert_ne!(why, NotRecorded::Broken);
            return Vec::new();
        }
        let mut words = Vec::new();
        recorder.finish(&mut words);
        words
    };
    drawings.iter().map(&mut batch).collect()
}

/// What `batch`'s only canvas is drawn over.
fn over(batch: &Batch) -> Option<LentPicture> {
    match batch.tiles[..] {
        [
            BatchTile {
                over: DrawnOver::Picture(under),
                ..
            },
        ] => Some(under),
        [
            BatchTile {
                over: DrawnOver::Nothing,
                ..
            },
        ] => None,
        _ => panic!("{batch:?}"),
    }
}

/// What is read is the picture as the GPU process has it, all of it.
#[test]
fn a_canvas_is_read_by_its_picture() {
    let page = Page::that_reads(ON, |read, size| {
        let CanvasRead {
            picture: Mailbox(picture),
            from,
        } = read;
        assert_eq!((from, size), (0, LEAST));
        Some(picture.to_le_bytes().to_vec())
    });
    let canvas = page.canvas(LEAST);
    for _ in 0..2 {
        let (image, _) = canvas.gpu.next_picture();
        let Mailbox(number) = image.mailbox();
        let pixels = page.canvases.read(&image, LEAST).unwrap();
        assert_eq!(pixels, number.to_le_bytes());
    }
}

/// What no batch has room for is drawn here over what there was, with all that comes after,
/// and goes there as rows of pixels, no more at a time than the images may have: by nobody,
/// if what there was can't be read.
#[test]
fn what_the_gpu_process_has_no_room_for_is_drawn_here() {
    const WIDTH: u32 = 600;
    const SIZE: Size = Size::new(WIDTH, WIDTH);
    let pixels = |pixel: [u8; 4], rows: u32| pixel.repeat((WIDTH * rows) as usize);
    let was = pixels([1, 2, 3, 200], WIDTH);
    // More than `IMAGE_BYTES`, but for the last row, which stays as it was.
    let image = PaintOp::WritePixels {
        x: 0,
        y: 0,
        size: Size::new(WIDTH, WIDTH - 1),
        pixels: pixels([0, 9, 0, 200], WIDTH - 1).into(),
    };
    let large = vec![square(1).remove(0), image, square(7).remove(0)];
    // All but the first is one thing, and more than a batch has room for.
    let layer = PaintOp::SaveLayerAlpha {
        bounds: None,
        alpha: 0.5,
    };
    let mut much = vec![square(200).remove(0), layer];
    much.extend(dots(200_000));
    much.extend([PaintOp::Restore, square(7).remove(0)]);

    for (ops, apart, opaque, is_read) in [
        (&large, 0, false, true),
        (&large, 0, true, true),
        (&large, 0, false, false),
        (&much, 1, false, true),
    ] {
        let (reads, read) = std::sync::mpsc::sync_channel(2);
        let there = is_read.then(|| was.clone());
        let page = Page::that_reads(ON, move |read, size| {
            assert_eq!(size, SIZE);
            reads.send(read.picture).unwrap();
            there.clone()
        });
        let mut canvas = page.canvas(SIZE);
        page.draw(vec![canvas.drawn(square(3))]);
        assert_eq!(page.batches().len(), 1);
        let before = canvas.picture().mailbox();
        page.draw(vec![CanvasToDraw {
            opaque,
            ..canvas.drawn(ops.clone())
        }]);
        let (mut batches, images) = page.sent.batches_and_images();
        let drawn: Vec<_> = batches.iter().map(|batch| batch.tiles[0].mailbox).collect();
        let under: Vec<_> = batches
            .iter()
            .map(|it| over(it).map(|it| it.picture))
            .collect();
        assert_eq!(drawn.last(), Some(&canvas.picture().mailbox()));
        // Once, as the last of what was drawn there.
        let at = drawn[..apart].last().copied().unwrap_or(before);
        assert_eq!(read.try_iter().collect::<Vec<_>>(), [at]);
        if !is_read {
            assert_eq!((under, images.len()), (vec![Some(before)], 0));
            continue;
        }
        assert_eq!(under[..apart], vec![Some(before); apart]);
        assert_eq!(under[apart..], [None, Some(drawn[apart])]);

        let mut by_cpu = was.clone();
        let rest = CanvasDrawing {
            ops,
            part: apart..ops.len(),
            size: SIZE,
            opaque,
            has_picture: true,
            on_gpu: &[],
            videos: &[],
        };
        rest.draw_into(&page.cache, &mut by_cpu);
        let row = WIDTH as usize * 4;
        let rows = IMAGE_BYTES as usize / row;
        let (high, low) = by_cpu.split_at(rows * row);
        assert!(images == [high, low], "other pixels, {opaque}");
        if apart > 0 {
            continue;
        }
        // Below each other: the last two that a recorder has that tried them all before.
        let written = |y, height, pixels: &[u8]| PaintOp::WritePixels {
            x: 0,
            y,
            size: Size::new(WIDTH, height),
            pixels: pixels.into(),
        };
        let rows = rows as u32;
        let all = [written(0, rows, high), written(rows, WIDTH - rows, low)];
        let (first, whole) = (square(3), 0..ops.len());
        let drawing = |ops, part, opaque, has_picture| CanvasDrawing {
            ops,
            part,
            size: SIZE,
            opaque,
            has_picture,
            on_gpu: &[],
            videos: &[],
        };
        let recorded = recorded(&[
            drawing(&first, 0..1, false, false),
            drawing(ops, whole, opaque, true),
            drawing(&all, 0..2, opaque, false),
            drawing(&all, 0..1, opaque, false),
            drawing(&all, 1..2, opaque, true),
        ]);
        let low = batches.pop().unwrap();
        assert_eq!([words(&batches.pop().unwrap()), words(&low)], recorded[3..]);
    }
}

/// Not even a row has room: it is given up, and there is nothing on it.
#[test]
fn a_canvas_that_nothing_has_room_for_is_blank() {
    let on = GpuRasterClientMsg::On {
        image_bytes: 1000,
        canvas_bytes: 1 << 30,
    };
    let page = Page::that_reads(on, |read, _| panic!("{read:?}"));
    let size = Size::new(8192, 2);
    let mut canvas = page.canvas(size);
    page.draw(vec![canvas.drawn(vec![PaintOp::WritePixels {
        x: 0,
        y: 0,
        size,
        pixels: vec![255; 8192 * 2 * 4].into(),
    }])]);
    let (batches, images) = page.sent.batches_and_images();
    assert_eq!((batches.len(), images.len()), (1, 0));
    assert!(over(&batches[0]).is_none() && canvas.is_settled());
}

/// What nothing was drawn on before needs no reading, and is black if it has no alpha.
#[test]
fn a_new_canvas_that_is_drawn_here_isnt_read() {
    let size = Size::new(8192, 200);
    for (opaque, below) in [(false, [255; 4]), (true, [0, 0, 0, 255])] {
        let page = Page::that_reads(ON, |read, _| panic!("{read:?}"));
        let mut canvas = page.canvas(size);
        // White, where there is nothing yet.
        let under = PaintOp::DrawColor {
            color: Color::WHITE,
            blend_mode: BlendMode::DstOver,
        };
        let written = PaintOp::WritePixels {
            x: 0,
            y: 0,
            size: Size::new(size.width, 100),
            pixels: [7, 7, 7, 255].repeat(8192 * 100).into(),
        };
        page.draw(vec![CanvasToDraw {
            opaque,
            ..canvas.drawn(vec![written, under.clone()])
        }]);
        let (_, images) = page.sent.batches_and_images();
        let pixels = images.concat();
        let (high, low) = pixels.split_at(8192 * 100 * 4);
        assert_eq!(high.len(), low.len());
        let all = |pixels: &[u8], pixel| pixels.as_chunks::<4>().0.iter().all(|it| *it == pixel);
        assert!(all(high, [7, 7, 7, 255]) && all(low, below), "{opaque}");
    }
}

/// Till it says so there is none, nor if it has no room for any.
#[test]
fn canvases_are_the_gpu_processs_while_it_draws_them() {
    let sent = Gpu::of(RasterRecorder::Canvases);
    let canvases = GpuCanvases::new(sent.link(), |_, _| None, |_| None, || ());
    assert!(canvases.canvas(LEAST).is_none());
    canvases.told(ON);
    assert!(canvases.canvas(LEAST).is_some());
    canvases.told(GpuRasterClientMsg::Off);
    assert!(canvases.canvas(LEAST).is_none());
    canvases.told(GpuRasterClientMsg::On {
        image_bytes: IMAGE_BYTES,
        canvas_bytes: 0,
    });
    assert!(canvases.canvas(LEAST).is_none());
}

/// One so small is less to draw than to have a layer for, however long, and no texture
/// is as large as the largest canvases.
#[test]
fn a_canvas_of_some_size_is_the_gpu_processs() {
    let page = Page::new();
    let is_there = |width, height| page.canvases.canvas(Size::new(width, height)).is_some();
    assert!(is_there(128, 128) && is_there(8192, 2));
    assert!(!is_there(128, 127) && !is_there(8191, 2));
    assert!(is_there(8192, 8192));
    assert!(!is_there(8193, 128) && !is_there(128, 8193) && !is_there(0, 8000));
}

/// One to draw with what the GPU process has is, however small it is, if it is a canvas that
/// it can draw.
#[test]
fn a_small_canvas_is_the_gpu_processs_for_its_images() {
    let page = Page::new();
    let is_there = |width, height| {
        let canvas = page
            .canvases
            .canvas_for_its_images(Size::new(width, height));
        canvas.is_some()
    };
    assert!(is_there(1, 1) && is_there(128, 127) && is_there(8192, 8192));
    assert!(!is_there(8193, 1) && !is_there(1, 8193) && !is_there(0, 8000));
    page.canvases.told(GpuRasterClientMsg::Off);
    assert!(!is_there(1, 1));
}

/// A canvas takes as much as the pictures of it that there may be at once, till the last
/// that shows it is gone.
#[test]
fn a_canvas_has_its_room_till_its_last_picture_is_gone() {
    let of = |size: Size| (size.checked_byte_size().unwrap() * CANVAS_PICTURES) as u64;
    let larger = Size::new(256, 128);
    let page = Page::told(GpuRasterClientMsg::On {
        image_bytes: 0,
        canvas_bytes: of(LEAST) + of(larger),
    });
    let one = page.canvas(LEAST);
    let mut other = page.canvas(larger);
    assert!(page.canvases.canvas(LEAST).is_none());
    drop(one);
    assert!(page.canvases.canvas(larger).is_none());
    drop(page.canvas(LEAST));

    page.draw(vec![other.drawn(square(1))]);
    let Canvas { gpu, picture } = other;
    drop(gpu);
    assert!(page.canvases.canvas(larger).is_none());
    drop(picture);
    assert!(page.canvases.canvas(larger).is_some());
}

/// However small they are, there are no more than Viz takes the pictures of.
#[test]
fn a_process_has_only_so_many_canvases() {
    const CANVASES: usize = CANVAS_IMAGES_PER_PROCESS / CANVAS_PICTURES;
    let page = Page::told(GpuRasterClientMsg::On {
        image_bytes: 0,
        canvas_bytes: u64::MAX,
    });
    let canvas = |_| page.canvases.canvas(LEAST);
    let mut canvases: Vec<_> = (0..CANVASES).map_while(canvas).collect();
    assert_eq!(canvases.len(), CANVASES);
    assert!(page.canvases.canvas(LEAST).is_none());
    canvases.pop();
    assert!(page.canvases.canvas(LEAST).is_some());
}

/// Each is drawn as its recording says, over what it was, which goes once that is on its
/// way; and those of one time are in one batch.
#[test]
fn a_canvas_is_drawn_over_what_it_was() {
    let page = Page::new();
    let (mut one, mut other) = (page.canvas(LEAST), page.canvas(Size::new(300, 200)));
    page.draw(vec![one.drawn(square(1)), other.drawn(square(2))]);
    let first = one.picture().mailbox();
    let batches = page.batches();
    let [batch] = &batches[..] else {
        panic!("{batches:?}");
    };
    assert_eq!((batch.sink, batch.first), (None, true));
    let drawn = |canvas: &Canvas, size| BatchTile {
        mailbox: canvas.picture().mailbox(),
        size,
        over: DrawnOver::Nothing,
    };
    assert_eq!(
        batch.tiles[..],
        [drawn(&one, LEAST), drawn(&other, Size::new(300, 200))]
    );
    assert!(page.sent.destroyed().is_empty());

    let ops = square(3);
    page.draw(vec![one.drawn(ops.clone())]);
    let batches = page.batches();
    let [batch] = &batches[..] else {
        panic!("{batches:?}");
    };
    assert!(!batch.first);
    assert_eq!(over(batch).unwrap().picture, first);
    assert_eq!(batch.tiles[0].mailbox, one.picture().mailbox());
    assert_eq!(page.sent.destroyed(), [first]);

    // Alone, and as large, it is what a recorder says.
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    for ops in [square(1), ops.clone()] {
        page.draw(vec![canvas.drawn(ops)]);
    }
    let drawing = |ops, has_picture| CanvasDrawing {
        ops,
        part: 0..1,
        size: LEAST,
        opaque: false,
        has_picture,
        on_gpu: &[],
        videos: &[],
    };
    let sent: Vec<_> = page.batches().iter().map(|batch| words(batch)).collect();
    let first = square(1);
    let drawings = [drawing(&first[..], false), drawing(&ops[..], true)];
    assert_eq!(sent, recorded(&drawings));
}

/// One with nothing of what it was in it is drawn over nothing.
#[test]
fn a_canvas_begun_anew_is_over_nothing() {
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    page.draw(vec![canvas.drawn(square(1))]);
    let all = RectF::new(0.0, 0.0, 128.0, 128.0);
    page.draw(vec![canvas.drawn(vec![PaintOp::ClearRect { rect: all }])]);
    assert!(page.batches().iter().all(|batch| over(batch).is_none()));
}

/// What a canvas is drawn over is there before: one that is drawn again is in the next
/// batch.
#[test]
fn a_canvas_drawn_twice_at_once_is_in_two_batches() {
    let page = Page::new();
    let (mut canvas, mut other) = (page.canvas(LEAST), page.canvas(LEAST));
    let first = canvas.drawn(square(1));
    let was = canvas.picture().mailbox();
    page.draw(vec![first, canvas.drawn(square(2)), other.drawn(square(3))]);
    let batches = page.batches();
    let tiles: Vec<_> = batches.iter().map(|batch| &batch.tiles[..]).collect();
    let [[first], [second, third]] = tiles[..] else {
        panic!("{tiles:?}");
    };
    assert_eq!((first.mailbox, first.over), (was, DrawnOver::Nothing));
    let DrawnOver::Picture(under) = second.over else {
        panic!("{second:?}");
    };
    assert_eq!(under.picture, was);
    assert_eq!(third.mailbox, other.picture().mailbox());
}

/// More canvases than a batch has room for go in several, each as the GPU process takes
/// it.
#[test]
fn what_a_batch_has_no_room_for_goes_in_the_next() {
    let page = Page::new();
    let mut many: Vec<_> = (0..=MAX_BATCH_TILES).map(|_| page.canvas(LEAST)).collect();
    page.draw(many.iter_mut().map(|one| one.drawn(square(1))).collect());
    let tiles = |batches: Vec<Batch>| -> Vec<_> {
        let count = |batch: &Batch| batch.tiles.len();
        batches.iter().map(count).collect()
    };
    assert_eq!(tiles(page.batches()), [MAX_BATCH_TILES, 1]);
    assert!(many.iter().all(Canvas::is_settled));
    drop(many);

    let page = Page::told(GpuRasterClientMsg::On {
        image_bytes: 0,
        canvas_bytes: u64::MAX,
    });
    let mut large: Vec<_> = (0..3).map(|_| page.canvas(Size::new(8192, 4096))).collect();
    page.draw(large.iter_mut().map(|one| one.drawn(square(1))).collect());
    assert_eq!(tiles(page.batches()), [2, 1]);

    // And more of what is drawn.
    let mut much: Vec<_> = (0..4).map(|_| page.canvas(LEAST)).collect();
    page.draw(much.iter_mut().map(|one| one.drawn(dots(40_000))).collect());
    let batches = page.batches();
    assert!(batches.len() > 1);
    let sent = batches.iter().flat_map(|batch| batch.tiles.iter());
    let sent: Vec<_> = sent.map(|tile| tile.mailbox).collect();
    let shown: Vec<_> = much.iter().map(|one| one.picture().mailbox()).collect();
    assert_eq!(sent, shown);
}

/// However many canvases are drawn at once, a batch has few, as it has of tiles: all are
/// drawn, each once.
#[test]
fn many_canvases_go_a_few_at_a_time() {
    let page = Page::new();
    let mut many: Vec<_> = (0..20).map(|_| page.canvas(LEAST)).collect();
    page.draw(many.iter_mut().map(|one| one.drawn(square(1))).collect());
    let batches = page.batches();
    let canvases: Vec<_> = batches.iter().map(|batch| batch.tiles.len()).collect();
    assert_eq!(canvases, [8, 8, 4]);
    let sent = batches.iter().flat_map(|batch| batch.tiles.iter());
    let shown = many.iter().map(|one| one.picture().mailbox());
    assert!(sent.map(|tile| tile.mailbox).eq(shown));
}

/// More than a batch has room for on one canvas is drawn a part after the other, each over
/// the last, none of which stays but what is shown.
#[test]
fn a_picture_too_much_for_a_batch_is_drawn_in_parts() {
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    page.draw(vec![canvas.drawn(square(1))]);
    let was = canvas.picture().mailbox();
    page.batches();
    page.sent.destroyed();

    let ops = dots(200_000);
    let much = canvas.drawn(ops.clone());
    let done = canvas.picture().mailbox();
    page.draw(vec![much, canvas.drawn(square(2))]);
    let batches = page.batches();
    let [first, second, last] = &batches[..] else {
        panic!("{} batches", batches.len());
    };
    assert_eq!(over(first).unwrap().picture, was);
    let between = first.tiles[0].mailbox;
    assert_eq!(over(second).unwrap().picture, between);
    assert_eq!(second.tiles[0].mailbox, done);
    assert_eq!(over(last).unwrap().picture, done);
    assert_eq!(last.tiles[0].mailbox, canvas.picture().mailbox());
    assert_eq!(page.sent.destroyed(), [was, between, done]);
    assert!(canvas.is_settled());

    let middle = ops.len() / 2;
    let part = |part| CanvasDrawing {
        ops: &ops,
        part,
        size: LEAST,
        opaque: false,
        has_picture: true,
        on_gpu: &[],
        videos: &[],
    };
    let parts = [part(0..middle), part(middle..ops.len())];
    // As the recorder has them that drew the one before, and first tried it whole.
    let before = square(1);
    let first_of_all = CanvasDrawing {
        ops: &before,
        part: 0..1,
        has_picture: false,
        ..part(0..0)
    };
    let [one, other] = parts;
    let theirs = recorded(&[first_of_all, part(0..ops.len()), one, other]);
    // Too much to print.
    assert!(theirs[1].is_empty() && words(first) == theirs[2] && words(second) == theirs[3]);
    for batch in batches {
        let msg = GpuRasterMsg::Draw(batch.into_batch());
        let recorder = RasterRecorder::Canvases;
        assert_eq!(ToGpuRaster { recorder, msg }.check(), Ok(()));
    }
}

/// What is after such a one is drawn once that is done, whatever room there was before.
#[test]
fn what_is_after_a_picture_drawn_in_parts_waits_for_all_of_it() {
    let page = Page::new();
    let (mut one, mut other) = (page.canvas(LEAST), page.canvas(LEAST));
    // The first part of it is next to nothing.
    let nowhere = PaintOp::DrawRect {
        rect: RectF::new(-20.0, 0.0, 10.0, 10.0),
        flags: PaintFlags::fill(Color::BLACK),
    };
    let mut ops = vec![nowhere; 200_000];
    ops.extend(dots(200_000));
    page.draw(vec![one.drawn(ops), other.drawn(square(1))]);
    let batches = page.batches();
    let sent: Vec<_> = batches
        .iter()
        .flat_map(|batch| batch.tiles.iter().map(|tile| tile.mailbox))
        .collect();
    let [_, _, last, after] = sent[..] else {
        panic!("{sent:?}");
    };
    assert_eq!(
        [last, after],
        [&one, &other].map(|it| it.picture().mailbox())
    );
}

/// A canvas's background is as it has alpha or not, and what is composited with what it
/// has may be as large as that is.
#[test]
fn a_canvas_is_recorded_as_what_it_is() {
    let mut flags = PaintFlags::fill(Color::rgb(1, 2, 3));
    flags.blend_mode = compositor_paint::BlendMode::Multiply;
    let rect = RectF::new(0.0, 0.0, 8192.0, 4096.0);
    let ops = vec![PaintOp::DrawRect { rect, flags }];
    for (size, opaque) in [
        (LEAST, false),
        (LEAST, true),
        (Size::new(8192, 4096), false),
    ] {
        let page = Page::new();
        let mut canvas = page.canvas(size);
        page.draw(vec![CanvasToDraw {
            opaque,
            ..canvas.drawn(ops.clone())
        }]);
        let theirs = recorded(&[CanvasDrawing {
            ops: &ops,
            part: 0..1,
            size,
            opaque,
            has_picture: false,
            on_gpu: &[],
            videos: &[],
        }]);
        assert_eq!(words(&page.batches()[0]), theirs[0], "{size:?} {opaque}");
    }
}

/// What the recorder breaks by is left out, and the rest is drawn by another.
#[test]
fn what_breaks_the_recorder_is_left_out() {
    for fails in [1, 2] {
        let page = Page::new();
        let (mut one, mut other) = (page.canvas(LEAST), page.canvas(LEAST));
        page.draw(vec![one.drawn(square(1)), other.drawn(square(2))]);
        let was = one.picture().mailbox();
        page.batches();
        page.cache.fail_next_for_testing(fails);
        page.draw(vec![one.drawn(square(3)), other.drawn(square(4))]);
        assert!(one.is_settled() && other.is_settled());
        let sent = page.sent.take();
        let [
            GpuRasterMsg::LetGo,
            GpuRasterMsg::Begin,
            GpuRasterMsg::Draw(batch),
        ] = &sent[..]
        else {
            panic!("{sent:?}");
        };
        let drawn: Vec<_> = batch.tiles.iter().map(|tile| tile.mailbox).collect();
        let (one, other) = (one.picture().mailbox(), other.picture().mailbox());
        if fails == 1 {
            // As it was.
            assert_eq!(drawn, [one, other]);
            let DrawnOver::Picture(under) = batch.tiles[0].over else {
                panic!("{batch:?}");
            };
            assert_eq!(under.picture, was);
        } else {
            assert_eq!(drawn, [other]);
        }
    }
}

/// A canvas whose gradients change with every frame sends no more with each.
#[test]
fn batches_stay_small_however_many_gradients_a_canvas_had() {
    /// All of them together are more than a batch has room for.
    const FRAMES: usize = 50;
    const GRADIENTS: usize = MAX_BATCH_BYTES / 4096 / 40;
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    for frame in 0..FRAMES {
        page.draw(vec![canvas.drawn(gradient_ops(frame, GRADIENTS))]);
        let batches = page.batches();
        assert_eq!(batches.len(), 1, "{frame}");
        let regions = batches[0].commands.len();
        assert!(regions <= MAX_BATCH_REGIONS / 8, "{frame}: {regions}");
    }
}

/// A recorder whose batch is longer than the GPU process takes is as one that broke:
/// nothing of the batch goes, nor is waited for, and what comes after is another's.
#[test]
fn a_batch_of_canvases_that_is_too_long_is_left_out() {
    let page = Page::new();
    let (mut one, mut other) = (page.canvas(LEAST), page.canvas(LEAST));
    let limits = GpuRasterLimits {
        batch_bytes: 8 * MAX_BATCH_BYTES,
        ..limits(RasterRecorder::Canvases, 0)
    };
    page.canvases.there().recording = Some(Recording {
        recorder: TileRecorder::new(&limits),
        ..Recording::new(RasterRecorder::Canvases, 0)
    });
    page.draw(vec![
        one.drawn(gradient_ops(0, MAX_BATCH_BYTES / 4096 + 1)),
        other.drawn(square(1)),
        one.drawn(square(2)),
    ]);
    assert!(one.is_settled() && other.is_settled());
    let sent = page.sent.take();
    let [
        GpuRasterMsg::Begin,
        GpuRasterMsg::LetGo,
        GpuRasterMsg::Begin,
        GpuRasterMsg::Draw(batch),
    ] = &sent[..]
    else {
        panic!("{sent:?}");
    };
    let drawn: Vec<_> = batch.tiles.iter().map(|tile| tile.mailbox).collect();
    assert_eq!(drawn, [one.picture().mailbox()]);
}

/// What a canvas had is lost with the GPU process, or what draws in it: nothing is drawn
/// over that, nor waited for. Another begins there anew.
#[test]
fn nothing_goes_on_over_what_was_lost() {
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    page.draw(vec![canvas.drawn(square(1))]);
    assert_eq!(page.batches().len(), 1);

    let mut lose = |lose: &dyn Fn()| {
        assert!(!canvas.gpu.is_lost());
        let to_draw = canvas.drawn(square(2));
        assert!(!canvas.is_settled());
        lose();
        assert!(canvas.gpu.is_lost());
        assert!(page.sent.loses_all());
        page.draw(vec![to_draw]);
        assert!(canvas.is_settled());
        assert!(page.sent.take().is_empty());

        canvas = page.canvas(LEAST);
        assert!(!canvas.gpu.is_lost());
        page.draw(vec![canvas.drawn(square(1))]);
        let batches = page.batches();
        assert!(batches.len() == 1 && batches[0].first);
    };
    lose(&|| page.canvases.lost_context());
    lose(&|| {
        page.canvases.told(GpuRasterClientMsg::Off);
        page.canvases.told(ON);
    });
}

/// If what they were recorded with was lost while another had it, who comes next begins
/// anew.
#[test]
fn nothing_is_recorded_with_what_was_lost() {
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    page.draw(vec![canvas.drawn(square(1))]);
    page.batches();
    let others = page.canvases.there();
    page.canvases.lost_context();
    drop(others);
    page.draw(vec![page.canvas(LEAST).drawn(square(2))]);
    let sent = page.sent.take();
    let [
        GpuRasterMsg::LetGo,
        GpuRasterMsg::DestroyPictures(_),
        GpuRasterMsg::Begin,
        GpuRasterMsg::Draw(_),
    ] = &sent[..]
    else {
        panic!("{sent:?}");
    };
}

/// A picture that another thread is to have drawn is waited for till that did, or never
/// will; one that is drawn never is.
#[test]
fn a_picture_to_come_is_waited_for() {
    let page = Page::new();
    let (tell, told) = std::sync::mpsc::channel();
    let tells = |image: &ClientSharedImage| {
        let tell = tell.clone();
        image.when_sent(move || tell.send(()).unwrap())
    };
    let told = || told.try_iter().count();
    let held = Arc::new(());
    let (image, to_come) = page.canvases.to_come(held.clone());
    assert!(tells(&image) && tells(&image.clone()));
    assert_eq!(told(), 0);
    std::thread::scope(|scope| {
        let waits = scope.spawn(|| image.wait_until_sent());
        // The two above, and that thread's.
        while image.waiting() < 3 {
            std::thread::yield_now();
        }
        assert!(!waits.is_finished());
        drop(to_come);
    });
    assert_eq!(told(), 2);
    assert!(!tells(&image));
    image.wait_until_sent();
    assert_eq!(told(), 0);
    let drawn = ClientSharedImage::of_canvas(&page.canvases, Mailbox(7));
    assert!(!tells(&drawn));
    drop(drawn);
    assert_eq!(page.sent.destroyed(), [Mailbox(7)]);

    // Viz is told it is gone, as of any other, and what it held goes.
    assert!(page.sent.destroyed().is_empty() && Arc::strong_count(&held) == 2);
    let mailbox = image.mailbox();
    drop(image);
    assert_eq!(page.sent.destroyed(), [mailbox]);
    assert_eq!(Arc::strong_count(&held), 1);
}

/// What is lost goes from the GPU process, once nobody builds on it: the pictures too,
/// though some are held yet, and whether or not there is a canvas. Not if there are none.
#[test]
fn what_is_lost_goes_from_there() {
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    page.draw(vec![canvas.drawn(square(1))]);
    let snapshot = canvas.gpu.snapshot(canvas.picture());
    page.sent.take();

    let others = page.canvases.there();
    page.canvases.lost_context();
    assert!(page.sent.take().is_empty());
    drop(others);
    page.canvases.let_go_if_unused();
    assert!(page.sent.loses_all());

    drop(canvas);
    assert!(page.sent.take().is_empty());
    page.canvases.lost_context();
    assert!(matches!(
        page.sent.take()[..],
        [GpuRasterMsg::DestroyPictures(_)]
    ));
    drop(snapshot);
    page.canvases.lost_context();
    assert!(page.sent.take().is_empty());
}

/// They hear what the compositor does of the GPU process.
#[test]
fn canvases_are_told_what_tiles_are() {
    let page = Page::told(GpuRasterClientMsg::Off);
    let mut tiles = crate::gpu_raster::GpuRaster::new(None, Some(page.canvases.clone()));
    assert!(page.canvases.canvas(LEAST).is_none());
    tiles.told(ON);
    let canvas = page.canvas(LEAST);
    tiles.lost_context();
    assert!(canvas.gpu.is_lost());
    assert!(page.canvases.canvas(LEAST).is_some());
    tiles.told(GpuRasterClientMsg::Off);
    assert!(page.canvases.canvas(LEAST).is_none());
}

/// While it draws none, what was still to be drawn goes nowhere.
#[test]
fn nothing_is_drawn_by_a_gpu_process_that_draws_none() {
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    let to_draw = canvas.drawn(square(1));
    page.canvases.told(GpuRasterClientMsg::Off);
    page.draw(vec![to_draw]);
    assert!(canvas.is_settled());
    assert!(matches!(
        page.sent.take()[..],
        [GpuRasterMsg::DestroyPictures(_)]
    ));
}

/// With no GPU process there, nobody waits for what it would draw; the next begins anew.
#[test]
fn what_cannot_be_sent_is_not_waited_for() {
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    page.sent
        .over
        .store(true, std::sync::atomic::Ordering::Relaxed);
    page.draw(vec![canvas.drawn(square(1))]);
    assert!(canvas.is_settled());
    page.sent
        .over
        .store(false, std::sync::atomic::Ordering::Relaxed);
    page.sent.take();

    let mut other = page.canvas(LEAST);
    page.sent.sent_before_refused(1);
    page.draw(vec![canvas.drawn(square(2)), other.drawn(square(3))]);
    assert!(canvas.is_settled() && other.is_settled());
    assert!(matches!(page.sent.take()[..], [GpuRasterMsg::Begin]));

    page.draw(vec![page.canvas(LEAST).drawn(square(4))]);
    assert!(page.batches()[0].first);
}

/// What they are recorded with, which has its glyphs and images there, goes with the last
/// canvas: also if that was let go of while it was being drawn.
#[test]
fn what_canvases_are_recorded_with_goes_with_the_last() {
    let page = Page::new();
    let (mut one, mut other) = (page.canvas(LEAST), page.canvas(LEAST));
    page.draw(vec![one.drawn(square(1)), other.drawn(square(1))]);
    page.batches();
    drop(one);
    assert!(page.sent.take().is_empty());
    let picture = other.picture().clone();
    drop(other);
    assert!(page.sent.take().is_empty());
    drop(picture);
    assert!(page.sent.lets_go());

    let mut last = page.canvas(LEAST);
    let to_draw = last.drawn(square(1));
    drop(last);
    page.draw(vec![to_draw]);
    let sent = page.sent.take();
    assert!(
        matches!(
            sent[..],
            [
                GpuRasterMsg::Begin,
                GpuRasterMsg::Draw(_),
                GpuRasterMsg::LetGo
            ]
        ),
        "{sent:?}"
    );
}

/// So it does as their pages are hidden, if they are being drawn by then once they are; not
/// what begins after that, if there was none.
#[test]
fn what_canvases_are_recorded_with_goes_as_they_are_hidden() {
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    page.canvases.hidden();
    page.draw(vec![canvas.drawn(square(1))]);
    assert!(page.batches()[0].first);
    page.canvases.hidden();
    assert!(page.sent.lets_go());
    assert!(!canvas.gpu.is_lost());

    page.draw(vec![canvas.drawn(square(1))]);
    assert!(page.batches()[0].first);
    let drawing = page.canvases.there();
    page.canvases.hidden();
    drop(drawing);
    assert!(page.sent.take().is_empty());
    page.draw(vec![canvas.drawn(square(1))]);
    let sent = page.sent.take();
    assert!(
        matches!(sent[..], [GpuRasterMsg::Draw(_), GpuRasterMsg::LetGo]),
        "{sent:?}"
    );
}

/// An image that canvases draw is sent once, for all of them, and isn't kept here.
#[test]
fn an_image_is_sent_once_for_all_canvases() {
    let page = Page::new();
    let pixels = (0..20 * 10).flat_map(|at| [at as u8, 1, 2, 255]).collect();
    let image = gfx::ImageData::decoded(Size::new(20, 10), pixels);
    let draw = || {
        vec![PaintOp::DrawImage {
            image: image.clone(),
            src: None,
            dst: RectF::new(5.0, 5.0, 20.0, 10.0),
            filter: compositor_paint::FilterQuality::Low,
            flags: None,
        }]
    };
    let (mut one, mut other) = (page.canvas(LEAST), page.canvas(LEAST));
    page.draw(vec![one.drawn(draw())]);
    let sent = page.sent.take();
    assert!(
        matches!(
            sent[..],
            [
                GpuRasterMsg::Begin,
                GpuRasterMsg::Images(_),
                GpuRasterMsg::Draw(_)
            ]
        ),
        "{sent:?}"
    );
    assert_eq!(
        format!("{:?}", page.cache),
        "RasterCache { fonts: 0, images: 0 }"
    );
    page.draw(vec![one.drawn(draw()), other.drawn(draw())]);
    assert_eq!(page.batches().len(), 1);
}

/// `image` as large as it is.
fn shown(image: &ImageData) -> PaintOp {
    let size = image.decoded.unwrap();
    PaintOp::DrawImage {
        image: image.clone(),
        src: None,
        dst: RectF::new(5.0, 5.0, size.width as f32, size.height as f32),
        filter: compositor_paint::FilterQuality::Low,
        flags: None,
    }
}

/// What `batch` is lent, but for what it calls that.
fn lent(batch: &Batch) -> Vec<Mailbox> {
    batch.lent.iter().map(|lent| lent.picture).collect()
}

/// A canvas is drawn on another by its picture, which is there for as long as that is to be
/// drawn or held: none of its pixels are read or sent. It is in a batch before that.
#[test]
fn a_canvas_is_drawn_with_anothers_picture() {
    let page = Page::that_reads(ON, |read, _| panic!("{read:?}"));
    let (mut one, mut other) = (page.canvas(LEAST), page.canvas(LEAST));
    let first = one.drawn(square(1));
    let was = one.picture().mailbox();
    let snapshot = one.gpu.snapshot(one.picture()).unwrap();
    assert_eq!(snapshot.decoded, Some(LEAST));
    let mut smaller = shown(&snapshot);
    if let PaintOp::DrawImage { dst, filter, .. } = &mut smaller {
        (dst.width, dst.height) = (30.0, 30.0);
        *filter = compositor_paint::FilterQuality::Medium;
    }
    let twice = vec![shown(&snapshot), smaller];
    page.draw(vec![first, other.drawn(twice.clone())]);
    let batches = page.batches();
    let [first, second] = &batches[..] else {
        panic!("{batches:?}");
    };
    assert_eq!((lent(first), lent(second)), (vec![], vec![was]));
    let drawing = |ops, on_gpu| CanvasDrawing {
        ops,
        part: 0..ops.len(),
        size: LEAST,
        opaque: false,
        has_picture: false,
        on_gpu,
        videos: &[],
    };
    let (drawn, kept) = (square(1), [snapshot.clone()]);
    let theirs = recorded(&[drawing(&drawn, &[]), drawing(&twice, &kept)]);
    assert_eq!([words(first), words(second)], theirs[..]);

    drop((twice, kept));
    page.sent.destroyed();
    page.draw(vec![
        one.drawn(square(2)),
        other.drawn(vec![shown(&snapshot)]),
    ]);
    let batches = page.batches();
    assert_eq!((batches.len(), lent(&batches[0])), (1, vec![was]));
    assert!(!page.sent.destroyed().contains(&was));
    drop(snapshot);
    assert_eq!(page.sent.destroyed(), [was]);
}

/// What is drawn with more pictures than a batch is lent is drawn in parts, with no part
/// of it lent more, and none read.
#[test]
fn a_canvas_drawn_with_many_pictures_is_drawn_in_parts() {
    let page = Page::that_reads(ON, |read, _| panic!("{read:?}"));
    let mut others = page.canvas(LEAST);
    page.draw(vec![others.drawn(square(1))]);
    let snapshots: Vec<_> = (0..=MAX_BATCH_LENT)
        .map(|_| others.gpu.snapshot(others.picture()).unwrap())
        .collect();
    page.batches();

    let mut canvas = page.canvas(LEAST);
    page.draw(vec![canvas.drawn(snapshots.iter().map(shown).collect())]);
    let batches = page.batches();
    let lent: Vec<_> = batches.iter().map(|batch| batch.lent.len()).collect();
    assert!(lent.len() > 1 && lent.iter().all(|lent| *lent <= MAX_BATCH_LENT));
    assert_eq!(lent.iter().sum::<usize>(), snapshots.len());
    assert_eq!(
        batches.last().unwrap().tiles[0].mailbox,
        canvas.picture().mailbox()
    );
}

/// A video's picture that isn't made here as long as nobody asks for that.
struct OfVideo(Mutex<usize>);

impl ImageGenerator for OfVideo {
    fn pixels(&self) -> Option<Vec<u8>> {
        *self.0.lock().unwrap() += 1;
        Some(vec![9; 20 * 10 * 4])
    }
}

/// For each time that a video's picture was held, what is gone once it no longer is.
type Holds = Arc<Mutex<Vec<Weak<()>>>>;

/// A page, and `count` videos' pictures that are on the GPU, one that isn't after them.
fn with_videos(count: u64) -> (Page, Vec<(ImageData, Arc<OfVideo>)>, Holds) {
    let videos: Vec<_> = (0..count + 1)
        .map(|_| {
            let made = Arc::new(OfVideo(Mutex::new(0)));
            let size = Size::new(20, 10);
            let image = ImageData::generated(size, ImageData::next_id(), made.clone());
            (image, made)
        })
        .collect();
    let on_gpu: Vec<_> = videos[..videos.len() - 1]
        .iter()
        .map(|(image, _)| image.id)
        .collect();
    let held = Arc::new(Mutex::new(Vec::new()));
    let holds = held.clone();
    let video = move |image: &ImageData| {
        let number = on_gpu.iter().position(|id| *id == image.id)?;
        let held = Arc::new(());
        holds.lock().unwrap().push(Arc::downgrade(&held));
        Some(VideoOnGpu {
            picture: nth(number as u64),
            conversion: TURNED,
            held: Box::new(held),
        })
    };
    let page = Page::with(ON, |read, _| panic!("{read:?}"), video);
    (page, videos, held)
}

fn nth(number: u64) -> DecodedPictureId {
    let decoder = VideoDecoderId(3);
    DecodedPictureId { decoder, number }
}

const TURNED: VideoConversion = VideoConversion {
    color_space: YuvColorSpace {
        matrix: YuvMatrix::Bt709,
        range: YuvRange::Limited,
    },
    rotation: gfx::VideoRotation::Quarter,
    is_flipped: false,
};

/// A video's picture that the GPU process has is lent to each batch that is drawn with it,
/// once, and its decoder may have it back when that is sent, not before. One that it doesn't
/// have is made here, and sent.
#[test]
fn a_canvas_is_drawn_with_a_videos_picture_there() {
    let (page, videos, held) = with_videos(2);
    let [(one_video, _), (other_video, _), (here, made_here)] = &videos[..] else {
        unreachable!()
    };
    let are_held = || held.lock().unwrap().iter().any(|it| it.strong_count() > 0);
    let (mut one, mut other) = (page.canvas(LEAST), page.canvas(LEAST));
    let job = one.drawn(vec![shown(one_video)]);
    let job = Job::new(job, &page.canvases.video);
    assert!(are_held());
    drop(job);
    assert!(!are_held());
    for _ in 0..2 {
        page.draw(vec![
            one.drawn(vec![shown(one_video), shown(one_video)]),
            other.drawn(vec![shown(other_video)]),
        ]);
        assert!(!are_held());
        let (batches, images) = page.sent.batches_and_images();
        assert_eq!((batches.len(), images.len()), (1, 0));
        let mut lent = batches[0].videos.to_vec();
        lent.sort_by_key(|video| video.picture.number);
        let its: Vec<_> = lent.iter().map(|it| (it.picture, it.conversion)).collect();
        assert_eq!(its, [(nth(0), TURNED), (nth(1), TURNED)]);
        assert!(batches[0].lent.is_empty());
        let over = batches[0].tiles.iter().filter_map(|tile| match tile.over {
            DrawnOver::Picture(under) => Some(under.image),
            _ => None,
        });
        let mut called: Vec<_> = lent.iter().map(|video| video.image).chain(over).collect();
        called.sort_unstable();
        assert!(called.windows(2).all(|two| two[0] != two[1]), "{called:?}");
    }
    let made = |of: &OfVideo| *of.0.lock().unwrap();
    assert!(videos.iter().all(|(_, of)| made(of) == 0));
    page.draw(vec![one.drawn(vec![shown(here)])]);
    let (batches, images) = page.sent.batches_and_images();
    assert!(batches.iter().all(|batch| batch.videos.is_empty()));
    assert_eq!((images.len(), made(made_here)), (1, 1));
}

/// What a video's picture is lent as is what the commands call it.
#[test]
fn a_video_is_called_as_it_was_recorded() {
    let (page, videos, _) = with_videos(1);
    let mut canvas = page.canvas(LEAST);
    let ops = vec![shown(&videos[0].0)];
    page.draw(vec![canvas.drawn(ops.clone())]);
    let batches = page.batches();
    let drawing = CanvasDrawing {
        ops: &ops,
        part: 0..1,
        size: LEAST,
        opaque: false,
        has_picture: false,
        on_gpu: &[],
        videos: std::slice::from_ref(&videos[0].0),
    };
    let mut recorder = TileRecorder::new(&limits(RasterRecorder::Canvases, 1 << 20));
    let recorded = recorder.record_canvas(0, &drawing, &RasterCache::default());
    assert_eq!(recorded, Ok(None));
    let mut theirs = Vec::new();
    let changes = recorder.finish(&mut theirs);
    assert_eq!(words(&batches[0]), theirs);
    assert_eq!(batches[0].videos[0].image, changes.videos[0].id);
}

/// What is drawn with more videos than a batch has room for is drawn in parts.
#[test]
fn a_canvas_drawn_with_many_videos_is_drawn_in_parts() {
    let (page, videos, _) = with_videos(MAX_BATCH_VIDEOS as u64 + 1);
    let (_, on_gpu) = videos.split_last().unwrap();
    let mut canvas = page.canvas(LEAST);
    page.draw(vec![
        canvas.drawn(on_gpu.iter().map(|(image, _)| shown(image)).collect()),
    ]);
    let batches = page.batches();
    let mut pictures = Vec::new();
    for batch in &batches {
        assert!(batch.videos.len() <= MAX_BATCH_VIDEOS);
        pictures.extend(batch.videos.iter().map(|video| video.picture.number));
    }
    assert!(pictures.is_sorted() && pictures.len() == on_gpu.len());
    let last = batches.last().unwrap().tiles[0].mailbox;
    assert_eq!(last, canvas.picture().mailbox());
}

/// What of it is needed here is read from there, once it was sent: nothing, if it is lost.
#[test]
fn a_snapshots_pixels_are_read_when_they_are_needed() {
    let (told, read) = std::sync::mpsc::channel();
    let page = Page::that_reads(ON, move |read, size| {
        told.send(read.picture).unwrap();
        Some(vec![7; size.checked_byte_size().unwrap()])
    });
    let mut canvas = page.canvas(LEAST);
    let to_draw = canvas.drawn(square(1));
    let snapshot = canvas.gpu.snapshot(canvas.picture()).unwrap();
    std::thread::scope(|threads| {
        let reader = threads.spawn(|| snapshot.wait_ready());
        while canvas.picture().waiting() == 0 {
            assert!(!reader.is_finished(), "it is read before it is sent");
            std::thread::yield_now();
        }
        assert!(read.try_recv().is_err());
        page.draw(vec![to_draw]);
        assert!(reader.join().unwrap());
    });
    assert!(snapshot.wait_ready());
    assert_eq!(snapshot.as_bytes(), [7; 128 * 128 * 4]);
    assert_eq!(
        read.try_iter().collect::<Vec<_>>(),
        [canvas.picture().mailbox()]
    );

    let another = canvas.gpu.snapshot(canvas.picture()).unwrap();
    page.canvases.lost_context();
    assert!(!another.wait_ready() && read.try_recv().is_err());
    assert!(canvas.gpu.snapshot(canvas.picture()).is_none());
}

/// A thread that draws what another is yet to draw waits for that, while the other may draw.
#[test]
fn what_another_thread_is_to_draw_is_waited_for() {
    let page = Page::that_reads(ON, |read, _| panic!("{read:?}"));
    let mut others = page.canvas(LEAST);
    let to_draw = others.drawn(square(1));
    let was = others.picture().mailbox();
    let snapshot = others.gpu.snapshot(others.picture()).unwrap();
    let mut canvas = page.canvas(LEAST);
    let ours = canvas.drawn(vec![shown(&snapshot)]);
    std::thread::scope(|threads| {
        let drawer = threads.spawn(|| page.draw(vec![ours]));
        while others.picture().waiting() == 0 {
            assert!(!drawer.is_finished(), "it is drawn before the other's");
            std::thread::yield_now();
        }
        page.draw(vec![to_draw]);
    });
    let batches = page.batches();
    let drew: Vec<_> = batches
        .iter()
        .map(|it| (it.tiles[0].mailbox, lent(it)))
        .collect();
    let ours = canvas.picture().mailbox();
    assert_eq!(drew, [(was, vec![]), (ours, vec![was])]);
}

/// Of what was lost nothing is drawn, nor lent: what another GPU process has may be called
/// so.
#[test]
fn what_was_lost_isnt_lent() {
    let page = Page::that_reads(ON, |read, _| panic!("{read:?}"));
    let mut lost = page.canvas(LEAST);
    page.draw(vec![lost.drawn(square(1))]);
    let snapshot = lost.gpu.snapshot(lost.picture()).unwrap();
    page.sent.take();
    page.canvases.lost_context();
    assert!(page.sent.loses_all());
    let mut canvas = page.canvas(LEAST);
    page.draw(vec![canvas.drawn(vec![shown(&snapshot)])]);
    let (batches, images) = page.sent.batches_and_images();
    assert_eq!((batches.len(), images.len()), (1, 0));
    assert!(lent(&batches[0]).is_empty());
}

/// A frame names a canvas's picture as the process's, whichever sink it is for: it isn't of
/// those that a compositor has made for one.
#[test]
fn a_frame_names_a_picture_as_the_processs() {
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    page.draw(vec![canvas.drawn(square(1))]);
    let named = canvas.picture().shared_image();
    let of = SharedImageOf::Canvases;
    let mailbox = canvas.picture().mailbox();
    assert_eq!(named, SharedImage { mailbox, of });
    assert!(!canvas.picture().is_of(&SharedImages::new(|_| Ok(()))));
}

/// What is lent is called what the commands call it.
#[test]
fn what_is_lent_is_called_as_it_was_recorded() {
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    page.draw(vec![canvas.drawn(square(1))]);
    let image = canvas.gpu.snapshot(canvas.picture()).unwrap();
    let lent = lent_pictures(&[LentImage { id: 7, image }]);
    let picture = canvas.picture().mailbox();
    assert_eq!(lent, [LentPicture { picture, image: 7 }]);
}

/// What the GPU process has no room for, and is drawn here, is drawn with the pixels of what
/// it has of others: read once those are there.
#[test]
fn what_is_drawn_here_has_anothers_pixels() {
    const WIDE: Size = Size::new(8192, 200);
    let page = Page::that_reads(ON, |_, size| {
        Some([9, 9, 9, 255].repeat(size.checked_byte_size().unwrap() / 4))
    });
    let (mut one, mut other) = (page.canvas(LEAST), page.canvas(WIDE));
    let first = one.drawn(square(1));
    let snapshot = one.gpu.snapshot(one.picture()).unwrap();
    let written = PaintOp::WritePixels {
        x: 0,
        y: 0,
        size: WIDE,
        pixels: [7, 7, 7, 255].repeat(8192 * 200).into(),
    };
    page.draw(vec![first, other.drawn(vec![written, shown(&snapshot)])]);
    let (batches, images) = page.sent.batches_and_images();
    assert!(batches.iter().all(|it| it.lent.is_empty()));
    let pixels = images.concat();
    let at = |x: usize, y: usize| &pixels[(y * 8192 + x) * 4..][..4];
    assert_eq!(
        (at(4, 4), at(5, 5), at(132, 132), at(133, 133)),
        (
            &[7, 7, 7, 255][..],
            &[9, 9, 9, 255][..],
            &[9, 9, 9, 255][..],
            &[7, 7, 7, 255][..],
        )
    );
}

/// A snapshot has room of its own, for as long as it is held, for its one picture: there is
/// none where there is no more, in bytes or in pictures. It is no canvas.
#[test]
fn a_snapshot_has_room_of_its_own() {
    let bytes = LEAST.checked_byte_size().unwrap() as u64;
    let page = Page::told(GpuRasterClientMsg::On {
        image_bytes: 0,
        canvas_bytes: bytes * (CANVAS_PICTURES as u64 + 2),
    });
    let mut canvas = page.canvas(LEAST);
    page.draw(vec![canvas.drawn(square(1))]);
    page.batches();
    let take = || canvas.gpu.snapshot(canvas.picture());
    let two = [take(), take()];
    assert!(two.iter().all(Option::is_some) && take().is_none());
    drop(two);
    let last = take().unwrap();
    drop(canvas);
    // Nor is the picture any: what they are recorded with goes with the canvas's room.
    assert!(page.sent.take().is_empty());
    drop(last);
    assert!(page.sent.lets_go());

    let page = Page::told(GpuRasterClientMsg::On {
        image_bytes: 0,
        canvas_bytes: u64::MAX,
    });
    let mut canvas = page.canvas(LEAST);
    page.draw(vec![canvas.drawn(square(1))]);
    let take = |_| canvas.gpu.snapshot(canvas.picture());
    let all = CANVAS_IMAGES_PER_PROCESS - CANVAS_PICTURES;
    let kept: Vec<_> = (0..=all).map_while(take).collect();
    assert_eq!(kept.len(), all);
}

/// Viz hears that a canvas that is shown past its page has another picture once that is sent,
/// and lets go of the one before only then. The same isn't told of twice, and another canvas
/// has a number of its own.
#[test]
fn what_is_presented_is_there_till_the_next_is() {
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    let presents = |canvas: &Canvas, on| {
        let on = canvas.gpu.present(canvas.picture(), on);
        let msg = PresentedPicture {
            canvas: on.id(),
            mailbox: canvas.picture().mailbox(),
            size: LEAST,
        };
        (on, msg)
    };
    let first = canvas.drawn(square(1));
    let (on, msg) = presents(&canvas, None);
    assert!(page.sent.take_all().is_empty());
    page.draw(vec![first]);
    match &page.sent.take_all()[..] {
        [
            GpuRasterMsg::Begin,
            GpuRasterMsg::Draw(_),
            GpuRasterMsg::Present(it),
        ] => assert_eq!(*it, msg),
        sent => panic!("{sent:?}"),
    }
    let (on, _) = presents(&canvas, Some(on));
    assert!(page.sent.take_all().is_empty());

    let second = canvas.drawn(square(2));
    let (on, next) = presents(&canvas, Some(on));
    assert_eq!(next.canvas, msg.canvas);
    assert!(page.sent.take_all().is_empty());
    page.draw(vec![second]);
    match &page.sent.take_all()[..] {
        [
            GpuRasterMsg::Draw(_),
            GpuRasterMsg::Present(it),
            GpuRasterMsg::DestroyPicture(gone),
        ] => assert_eq!((*it, *gone), (next, msg.mailbox)),
        sent => panic!("{sent:?}"),
    }

    // One of another size, once it was sent: the canvas that it takes the place of may go.
    let larger = Size::new(200, 128);
    let mut another = page.canvas(larger);
    page.draw(vec![another.drawn(square(3))]);
    page.sent.take_all();
    drop(canvas);
    let on = another.gpu.present(another.picture(), Some(on));
    match &page.sent.take_all()[..] {
        [
            GpuRasterMsg::Present(it),
            GpuRasterMsg::DestroyPicture(gone),
        ] => {
            assert_eq!((it.canvas, it.size), (msg.canvas, larger));
            assert_eq!(it.mailbox, another.picture().mailbox());
            assert_eq!(*gone, next.mailbox);
        }
        sent => panic!("{sent:?}"),
    }
    assert_ne!(another.gpu.present(another.picture(), None).id(), on.id());
    page.sent.take_all();
    // It goes with the last that has it.
    let last = another.picture().mailbox();
    drop(another);
    assert!(page.sent.take_all().is_empty());
    drop(on);
    match &page.sent.take_all()[..] {
        [GpuRasterMsg::DestroyPicture(gone), GpuRasterMsg::LetGo] => assert_eq!(*gone, last),
        sent => panic!("{sent:?}"),
    }
}

/// A picture that nobody draws on any more is shown past its page as it is, and so is what
/// WebGL drew: it is there as long as it is shown, and is the image that it was. What isn't
/// there is none.
#[test]
fn an_image_is_presented_as_it_is() {
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    let to_draw = canvas.drawn(square(1));
    let image = canvas.gpu.snapshot(canvas.picture()).unwrap();
    let picture = canvas.picture().mailbox();
    drop(canvas);
    let on = page.canvases.present(&image, None).unwrap();
    assert_eq!(on.image().as_ref(), Some(&image));
    drop(image);
    assert!(page.sent.take_all().is_empty());
    page.draw(vec![to_draw]);
    let shown = |mailbox, size| PresentedPicture {
        canvas: on.id(),
        mailbox,
        size,
    };
    match &page.sent.take_all()[..] {
        [
            GpuRasterMsg::Begin,
            GpuRasterMsg::Draw(_),
            GpuRasterMsg::Present(it),
        ] => assert_eq!(*it, shown(picture, LEAST)),
        sent => panic!("{sent:?}"),
    }

    let size = Size::new(3, 2);
    let drawn = page.webgl.picture(size, || Some(of_webgl(7))).unwrap();
    for _ in 0..2 {
        let again = page.canvases.present(&drawn, Some(on.clone())).unwrap();
        assert!(Arc::ptr_eq(&again, &on));
    }
    match &page.sent.take_all()[..] {
        [
            GpuRasterMsg::WebGl(made),
            GpuRasterMsg::Present(it),
            GpuRasterMsg::DestroyPicture(gone),
        ] => assert_eq!((*it, *gone), (shown(made.mailbox, size), picture)),
        sent => panic!("{sent:?}"),
    }

    let in_memory = ImageData::decoded(Size::new(1, 1), vec![0; 4]);
    assert!(page.canvases.present(&in_memory, None).is_none());
    page.canvases.lost_context();
    assert!(page.canvases.present(&drawn, Some(on.clone())).is_none());
    assert!(on.image().is_none());
}

/// A layer shows an image by what the GPU process has it as, if that is there, and has it
/// keep that: what WebGL drew takes up room as long.
#[test]
fn a_layer_shows_an_image_that_is_there() {
    let bytes = LEAST.checked_byte_size().unwrap() as u64;
    let page = Page::told(GpuRasterClientMsg::On {
        image_bytes: 0,
        canvas_bytes: bytes,
    });
    let in_memory = ImageData::decoded(Size::new(1, 1), vec![0; 4]);
    assert!(texture_of(&in_memory).is_none());
    let asks = || page.webgl.picture(LEAST, || Some(of_webgl(7)));
    let image = asks().unwrap();
    let mailbox = match &page.sent.take_all()[..] {
        [GpuRasterMsg::WebGl(made)] => made.mailbox,
        sent => panic!("{sent:?}"),
    };
    let Some(Texture::Image { image: shown, size }) = texture_of(&image) else {
        panic!("it is there");
    };
    assert_eq!((shown.mailbox(), size), (mailbox, LEAST));
    drop(image);
    assert!(page.sent.take_all().is_empty() && asks().is_none());
    drop(shown);
    assert!(matches!(
        page.sent.take_all()[..],
        [GpuRasterMsg::DestroyPicture(gone)] if gone == mailbox
    ));
    let image = asks().unwrap();
    page.canvases.lost_context();
    assert!(texture_of(&image).is_none());
}

/// Another thread draws what a canvas shows with what the GPU process has of it; where there is
/// no room to keep that, it is read, once it is sent. There is nothing once it is lost.
#[test]
fn what_is_presented_is_an_image_to_draw() {
    let bytes = LEAST.checked_byte_size().unwrap() as u64;
    let (told, read) = std::sync::mpsc::channel();
    let on = GpuRasterClientMsg::On {
        image_bytes: 0,
        canvas_bytes: bytes * (CANVAS_PICTURES as u64 + 1),
    };
    let page = Page::that_reads(on, move |read, size| {
        told.send(read.picture).unwrap();
        Some(vec![7; size.checked_byte_size().unwrap()])
    });
    let mut canvas = page.canvas(LEAST);
    let to_draw = canvas.drawn(square(1));
    let presented = canvas.gpu.present(canvas.picture(), None);
    let image = presented.image().unwrap();
    assert!(image.is_on_gpu() && read.try_recv().is_err());
    std::thread::scope(|threads| {
        let reader = threads.spawn(|| presented.image().unwrap());
        while canvas.picture().waiting() < 2 {
            assert!(!reader.is_finished(), "it is read before it is sent");
            std::thread::yield_now();
        }
        page.draw(vec![to_draw]);
        let image = reader.join().unwrap();
        assert!(!image.is_on_gpu());
        assert_eq!(image.as_bytes(), [7; 128 * 128 * 4]);
    });
    assert_eq!(read.try_iter().count(), 1);
    page.canvases.lost_context();
    assert!(presented.image().is_none() && read.try_recv().is_err());
}

const fn of_webgl(number: u64) -> WebGlPictureId {
    let context = WebGlContextId(4);
    WebGlPictureId { context, number }
}

/// What `msg` is to be a picture of canvases, and of what.
fn made(msg: &GpuRasterMsg) -> PictureOfWebGl {
    match msg {
        GpuRasterMsg::WebGl(made) => *made,
        _ => panic!("{msg:?}"),
    }
}

/// What WebGL drew is a picture of canvases as soon as it is asked for, which is drawn with and
/// read as any other, and is there as long as the image of it is.
#[test]
fn what_webgl_drew_is_drawn_with_as_a_canvas_is() {
    let page = Page::that_reads(ON, |read, size| {
        let Mailbox(picture) = read.picture;
        Some(vec![picture as u8; size.checked_byte_size().unwrap()])
    });
    // As small as no canvas is that is drawn there.
    let size = Size::new(3, 2);
    let image = page.webgl.picture(size, || Some(of_webgl(7))).unwrap();
    let sent = page.sent.take();
    let [sent] = &sent[..] else {
        panic!("{sent:?}");
    };
    let PictureOfWebGl { mailbox, .. } = made(sent);
    let wanted = PictureOfWebGl {
        mailbox,
        picture: of_webgl(7),
        size,
    };
    assert_eq!(made(sent), wanted);
    assert_eq!(image.decoded, Some(size));
    assert!(image.is_on_gpu() && !image.is_lost());

    let mut canvas = page.canvas(LEAST);
    page.draw(vec![canvas.drawn(vec![shown(&image)])]);
    let batches = page.batches();
    assert_eq!((batches.len(), lent(&batches[0])), (1, vec![mailbox]));
    assert!(image.wait_ready());
    assert_eq!(image.as_bytes(), [mailbox.0 as u8; 3 * 2 * 4]);
    assert!(page.sent.destroyed().is_empty());
    drop(image);
    assert_eq!(page.sent.destroyed(), [mailbox]);
}

/// WebGL isn't asked for what there is no room for, or what no texture is as large as: nor is
/// there any if it has none to give, and its room is free again.
#[test]
fn webgl_is_asked_for_what_there_is_room_for() {
    let bytes = LEAST.checked_byte_size().unwrap() as u64;
    let page = Page::told(GpuRasterClientMsg::On {
        image_bytes: 0,
        canvas_bytes: bytes * 2,
    });
    let not_asked = || panic!("there is no room");
    let (none, large) = (Size::new(0, 1), Size::new(1, MAX_TEXTURE_SIZE + 1));
    for size in [none, large, Size::new(1, 0), Size::new(257, 128)] {
        assert!(page.webgl.picture(size, not_asked).is_none(), "{size:?}");
    }
    let largest = Size::new(MAX_TEXTURE_SIZE, 1);
    let asks = |size, number| page.webgl.picture(size, || Some(of_webgl(number)));
    assert!(asks(largest, 1).is_some());
    for _ in 0..3 {
        assert!(page.webgl.picture(LEAST, || None).is_none());
    }
    let one = asks(LEAST, 2).unwrap();
    let other = asks(LEAST, 3).unwrap();
    assert!(page.webgl.picture(LEAST, not_asked).is_none());
    drop(one);
    assert!(asks(LEAST, 4).is_some());
    drop(other);
    page.sent.take();

    page.sent.sent_before_refused(0);
    assert!(asks(LEAST, 5).is_none(), "the GPU process has gone");
    page.canvases.told(GpuRasterClientMsg::Off);
    assert!(page.webgl.picture(LEAST, not_asked).is_none());
}

/// Once canvases are lost, so is what WebGL drew for them before, and what it draws after
/// stays, though those that were lost go from the GPU process later than that is made.
#[test]
fn what_webgl_drew_after_others_were_lost_is_there() {
    let page = Page::that_reads(ON, |read, _| panic!("{read:?}"));
    let asks = |number| {
        let image = page.webgl.picture(LEAST, || Some(of_webgl(number)));
        image.unwrap()
    };
    let before = asks(1);
    let Mailbox(lost) = made(&page.sent.take()[0]).mailbox;
    page.canvases.lost_context();
    assert!(before.is_lost() && !before.wait_ready());
    // Another thread has what they are recorded with.
    let others = page.canvases.there();
    let after = asks(2);
    page.canvases.lost_context();
    assert!(after.is_lost());
    let after = asks(3);
    drop(others);
    let mut canvas = page.canvas(LEAST);
    let draws = vec![shown(&before), shown(&after)];
    page.draw(vec![canvas.drawn(draws)]);
    let sent = page.sent.take();
    let mut there = Vec::new();
    for msg in &sent {
        match msg {
            GpuRasterMsg::WebGl(made) => there.push(made.mailbox),
            GpuRasterMsg::DestroyPictures(Mailbox(before)) => {
                assert!(lost < *before);
                there.retain(|Mailbox(number)| number >= before);
            }
            GpuRasterMsg::Draw(batch) => {
                let lent: Vec<_> = batch.lent.iter().map(|lent| lent.picture).collect();
                assert_eq!(lent, there);
                there.extend(batch.tiles.iter().map(|tile| tile.mailbox));
            }
            _ => {}
        }
    }
    assert_eq!(there.len(), 2, "{sent:?}");
    assert!(!after.is_lost());
}

/// A WebGL context hears that it is to wait for a canvas's picture at once, and the GPU
/// process that the context is to have it after that is sent; each time by another number. What
/// WebGL drew is such a picture too.
#[test]
fn webgl_has_textures_made_of_what_a_canvas_has() {
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    let drawn = canvas.drawn(square(1));
    let image = canvas.gpu.snapshot(canvas.picture()).unwrap();
    let gives = |image, is_told| {
        let mut heard = None;
        let is_there = page.webgl.give(image, |number, size| {
            heard = Some((number, size));
            is_told
        });
        assert!(is_there);
        heard.unwrap()
    };
    let given = |image: &ClientSharedImage, picture| PictureForWebGl {
        mailbox: image.mailbox(),
        picture,
    };
    let (number, size) = gives(&image, true);
    assert_eq!(size, LEAST);
    assert!(page.sent.take().is_empty());
    page.draw(vec![drawn]);
    let first = given(canvas.picture(), number);
    match &page.sent.take()[..] {
        [
            GpuRasterMsg::Begin,
            GpuRasterMsg::Draw(_),
            GpuRasterMsg::ForWebGl(it),
        ] => assert_eq!(*it, first),
        sent => panic!("{sent:?}"),
    }
    let (again, _) = gives(&image, true);
    assert_ne!(again, number);
    let second = given(canvas.picture(), again);
    match &page.sent.take()[..] {
        [GpuRasterMsg::ForWebGl(it)] => assert_eq!(*it, second),
        sent => panic!("{sent:?}"),
    }
    // A context that is lost waits for nothing.
    gives(&image, false);
    assert!(page.sent.take().is_empty());

    let size = Size::new(3, 2);
    let of_webgl = page.webgl.picture(size, || Some(of_webgl(7))).unwrap();
    assert_eq!(gives(&of_webgl, true).1, size);
}

/// What WebGL draws for canvases may be of what contexts wait for: that is sent first, as the
/// GPU process waits for the one before it does what comes after. One that is never drawn is
/// waited for by nobody.
#[test]
fn what_webgl_waits_for_is_sent_before_what_it_draws() {
    let page = Page::new();
    let (mut one, mut other) = (page.canvas(LEAST), page.canvas(LEAST));
    let drawn = [one.drawn(square(1)), other.drawn(square(2))];
    for canvas in [&one, &other] {
        let image = canvas.gpu.snapshot(canvas.picture()).unwrap();
        assert!(page.webgl.give(&image, |_, _| true));
    }
    let [first, last] = drawn;
    let given = |sent: &[GpuRasterMsg]| {
        let given = |msg: &&GpuRasterMsg| matches!(msg, GpuRasterMsg::ForWebGl(_));
        sent.iter().filter(given).count()
    };
    std::thread::scope(|scope| {
        let copies = scope.spawn(|| {
            let copy = || {
                let sent = page.sent.take();
                assert_eq!(given(&sent), 1, "{sent:?}");
                Some(of_webgl(7))
            };
            page.webgl.picture(LEAST, copy).is_some()
        });
        page.draw(vec![first]);
        assert_eq!(*page.webgl.to_give.count(), 1);
        // Nobody else does, who waits for none.
        let another = CanvasesOfWebGl::new(Arc::clone(&page.canvases));
        assert!(another.picture(LEAST, || Some(of_webgl(8))).is_some());
        let sent = page.sent.take();
        assert_eq!(given(&sent), 1, "{sent:?}");
        assert!(matches!(sent.last(), Some(GpuRasterMsg::WebGl(_))));
        // As long as the other is to come, it waits: nothing says that it does but this.
        for _ in 0..100 {
            assert!(!copies.is_finished());
            std::thread::yield_now();
        }
        drop(last);
        assert!(copies.join().unwrap());
    });
    assert!(matches!(&page.sent.take()[..], [GpuRasterMsg::WebGl(_)]));
}

/// What is in memory is none of its, nor what is lost.
#[test]
fn webgl_has_no_textures_made_of_what_isnt_there() {
    let page = Page::new();
    let mut canvas = page.canvas(LEAST);
    page.draw(vec![canvas.drawn(square(1))]);
    let image = canvas.gpu.snapshot(canvas.picture()).unwrap();
    page.sent.take();
    let is_there = |image: &ImageData| {
        let not_told = |_, _| panic!("there is nothing to wait for");
        page.webgl.give(image, not_told)
    };
    assert!(!is_there(&ImageData::decoded(Size::new(1, 1), vec![0; 4])));
    page.canvases.lost_context();
    assert!(!is_there(&image));
}

/// Whoever is to hear that canvases are lost does as some are: not if there are none, or
/// only what is shown of them yet.
#[test]
fn it_is_told_that_canvases_are_lost() {
    let sent = Gpu::of(RasterRecorder::Canvases);
    let (lost, losses) = crossbeam_channel::unbounded();
    let canvases = GpuCanvases::new(
        sent.link(),
        |_, _| None,
        |_| None,
        move || lost.send(()).unwrap(),
    );
    let times = || losses.try_iter().count();
    canvases.told(ON);
    assert_eq!(times(), 0);
    let canvas = canvases.canvas(LEAST).unwrap();
    assert!(!canvas.is_lost());
    for lose in [|| GpuRasterClientMsg::Off, || ON] {
        canvases.told(lose());
        assert_eq!((canvas.is_lost(), times()), (true, 1));
    }
    canvases.lost_context();
    assert_eq!(times(), 1);
    drop(canvas);
    canvases.lost_context();
    assert_eq!(times(), 0);
}
